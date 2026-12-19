use anyhow::{bail, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::time::Duration;
use tracing::{debug, warn};

use skein_core::config::MemoryConfig;
use skein_core::guardrails::{count_tokens, is_ignored_path, redact_sensitive};
use skein_core::types::{HookEventPayload, Observation, SessionSummary, UserPrompt};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExtractedObservation {
    #[serde(default = "default_obs_type")]
    pub r#type: String,
    pub title: String,
    #[serde(default)]
    pub subtitle: Option<String>,
    #[serde(default)]
    pub facts: Vec<String>,
    #[serde(default)]
    pub narrative: String,
    #[serde(default)]
    pub concepts: Vec<String>,
}

fn default_obs_type() -> String {
    "discovery".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExtractedSummary {
    #[serde(default)]
    pub request: String,
    #[serde(default)]
    pub investigated: String,
    #[serde(default)]
    pub learned: String,
    #[serde(default)]
    pub completed: String,
    #[serde(default)]
    pub next_steps: String,
}

pub struct ByomWorker {
    http: reqwest::Client,
}

impl Default for ByomWorker {
    fn default() -> Self {
        Self::new()
    }
}

impl ByomWorker {
    pub fn new() -> Self {
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(30))
            .build()
            .unwrap_or_default();
        Self { http }
    }

    pub fn should_ignore_tool(cfg: &MemoryConfig, payload: &HookEventPayload) -> bool {
        if let Some(tool) = payload.tool_name.as_deref() {
            if cfg
                .ignore_tools
                .iter()
                .any(|t| t.eq_ignore_ascii_case(tool.trim()))
            {
                return true;
            }
        }
        let all_files = payload
            .files_read
            .iter()
            .chain(payload.files_modified.iter());
        let mut saw_any = false;
        let mut all_ignored = true;
        for f in all_files {
            saw_any = true;
            if !is_ignored_path(f, &cfg.ignore_globs) {
                all_ignored = false;
                break;
            }
        }
        saw_any && all_ignored
    }

    /// Distills a PostToolUse / PostToolUseFailure hook event into a structured claude-mem Observation.
    /// Returns `(observation, byom_tokens_processed, primary_quota_tokens_used)`.
    pub async fn extract_observation(
        &self,
        cfg: &MemoryConfig,
        payload: &HookEventPayload,
    ) -> (ExtractedObservation, u64, u64) {
        let tool = payload.tool_name.as_deref().unwrap_or("tool");
        let input_str = payload
            .tool_input
            .as_ref()
            .map(|v| redact_sensitive(&v.to_string()))
            .unwrap_or_default();
        let output_str = payload
            .tool_output
            .as_deref()
            .map(redact_sensitive)
            .unwrap_or_default();
        let input_clip: String = input_str.chars().take(1500).collect();
        let output_clip: String = output_str.chars().take(2500).collect();

        let prompt = format!(
            "Extract a concise structured coding observation from this tool event.\n\
             Tool: {tool}\nError: {}\nFiles read: {:?}\nFiles modified: {:?}\n\
             Input: {input_clip}\nOutput: {output_clip}\n\
             Return strict JSON matching the schema with keys: type (bugfix|feature|refactor|discovery|decision|change), title (<=100 chars), subtitle, facts (array of <=5 concrete strings), narrative (<=2 sentences), concepts (array from how-it-works|gotcha|pattern|trade-off|contract).",
            payload.is_error, payload.files_read, payload.files_modified
        );
        let input_tokens = count_tokens(&prompt);

        let schema = json!({
            "type": "object",
            "properties": {
                "type": {"type": "string", "enum": ["bugfix", "feature", "refactor", "discovery", "decision", "change"]},
                "title": {"type": "string"},
                "subtitle": {"type": "string"},
                "facts": {"type": "array", "items": {"type": "string"}},
                "narrative": {"type": "string"},
                "concepts": {"type": "array", "items": {"type": "string"}}
            },
            "required": ["type", "title", "facts", "narrative", "concepts"]
        });

        if cfg.provider != "deterministic" {
            match self.call_json_provider(cfg, &prompt, &schema).await {
                Ok(raw_json) => {
                    let out_tokens = count_tokens(&raw_json);
                    if let Ok(parsed) = parse_json_loose::<ExtractedObservation>(&raw_json) {
                        let primary = if cfg.provider == "oauth_bridge" {
                            input_tokens + out_tokens
                        } else {
                            0
                        };
                        return (parsed, input_tokens + out_tokens, primary);
                    }
                }
                Err(err) => {
                    debug!("BYOM observation call failed ({err}); falling back to deterministic extractor");
                }
            }
        }

        // Deterministic Tier-0 fallback (0 LLM tokens, guarantees memory is NEVER lost!)
        let obs = deterministic_observation(tool, payload, &output_clip);
        let processed = input_tokens.max(120);
        (obs, processed, 0)
    }

    /// Synthesizes a session's prompts & observations into a 5-part claude-mem SessionSummary.
    pub async fn synthesize_summary(
        &self,
        cfg: &MemoryConfig,
        prompts: &[UserPrompt],
        observations: &[Observation],
    ) -> (ExtractedSummary, u64, u64) {
        let prompt_lines: Vec<String> = prompts
            .iter()
            .map(|p| format!("#{}: {}", p.prompt_number, p.prompt_text))
            .collect();
        let obs_lines: Vec<String> = observations
            .iter()
            .map(|o| {
                format!(
                    "[{}] {} (files_mod={:?}) — {}",
                    o.obs_type, o.title, o.files_modified, o.narrative
                )
            })
            .collect();

        let prompt = format!(
            "Synthesize this coding session into a structured 5-part summary (claude-mem format).\n\
             User Prompts:\n{}\n\nObservations:\n{}\n\n\
             Return strict JSON with keys: request, investigated, learned, completed, next_steps.",
            prompt_lines.join("\n"),
            obs_lines.join("\n")
        );
        let input_tokens = count_tokens(&prompt);

        let schema = json!({
            "type": "object",
            "properties": {
                "request": {"type": "string"},
                "investigated": {"type": "string"},
                "learned": {"type": "string"},
                "completed": {"type": "string"},
                "next_steps": {"type": "string"}
            },
            "required": ["request", "investigated", "learned", "completed", "next_steps"]
        });

        if cfg.provider != "deterministic" {
            match self.call_json_provider(cfg, &prompt, &schema).await {
                Ok(raw_json) => {
                    let out_tokens = count_tokens(&raw_json);
                    if let Ok(parsed) = parse_json_loose::<ExtractedSummary>(&raw_json) {
                        let primary = if cfg.provider == "oauth_bridge" {
                            input_tokens + out_tokens
                        } else {
                            0
                        };
                        return (parsed, input_tokens + out_tokens, primary);
                    }
                }
                Err(err) => {
                    debug!("BYOM summary call failed ({err}); falling back to deterministic summarizer");
                }
            }
        }

        let summary = deterministic_summary(prompts, observations);
        let processed = input_tokens.max(180);
        (summary, processed, 0)
    }

    /// Optional embedding vector via Ollama `/api/embeddings` (`nomic-embed-text`) when `enable_vectors=true`.
    pub async fn embed_text(&self, cfg: &MemoryConfig, text: &str) -> Option<Vec<f32>> {
        if !cfg.enable_vectors || cfg.provider != "ollama" {
            return None;
        }
        let url = format!("{}/api/embeddings", cfg.base_url.trim_end_matches('/'));
        let resp = self
            .http
            .post(&url)
            .json(&json!({
                "model": cfg.embedding_model,
                "prompt": text.chars().take(2000).collect::<String>()
            }))
            .send()
            .await
            .ok()?;
        let val: Value = resp.json().await.ok()?;
        let arr = val.get("embedding")?.as_array()?;
        let vec: Vec<f32> = arr
            .iter()
            .filter_map(|v| v.as_f64().map(|f| f as f32))
            .collect();
        if vec.is_empty() {
            None
        } else {
            Some(vec)
        }
    }

    async fn call_json_provider(
        &self,
        cfg: &MemoryConfig,
        prompt: &str,
        schema: &Value,
    ) -> Result<String> {
        let sys = "You are Skein's memory distillation engine. Return ONLY valid raw JSON matching the schema with zero markdown fences or chatter.";
        match cfg.provider.to_ascii_lowercase().as_str() {
            "ollama" => {
                let url = format!("{}/api/chat", cfg.base_url.trim_end_matches('/'));
                let mut body = json!({
                    "model": cfg.model,
                    "stream": false,
                    "format": schema,
                    "options": {
                        "temperature": cfg.temperature,
                        "num_ctx": cfg.num_ctx
                    },
                    "messages": [
                        {"role": "system", "content": sys},
                        {"role": "user", "content": prompt}
                    ]
                });
                if cfg.disable_thinking {
                    body["think"] = json!(false);
                }
                let resp = self.http.post(&url).json(&body).send().await?;
                if !resp.status().is_success() {
                    bail!("ollama status {}", resp.status());
                }
                let val: Value = resp.json().await?;
                val["message"]["content"]
                    .as_str()
                    .map(str::to_string)
                    .ok_or_else(|| anyhow::anyhow!("missing ollama message.content"))
            }
            "lmstudio" | "openai" | "openrouter" => {
                let base = cfg.base_url.trim_end_matches('/');
                let url = if base.ends_with("/v1") {
                    format!("{base}/chat/completions")
                } else {
                    format!("{base}/v1/chat/completions")
                };
                let mut req = self.http.post(&url).json(&json!({
                    "model": cfg.model,
                    "temperature": cfg.temperature,
                    "response_format": { "type": "json_object" },
                    "messages": [
                        {"role": "system", "content": sys},
                        {"role": "user", "content": prompt}
                    ]
                }));
                if let Some(key) = resolve_provider_key(cfg) {
                    req = req.bearer_auth(key);
                }
                let resp = req.send().await?;
                if !resp.status().is_success() {
                    bail!("openai-compat status {}", resp.status());
                }
                let val: Value = resp.json().await?;
                val["choices"][0]["message"]["content"]
                    .as_str()
                    .map(str::to_string)
                    .ok_or_else(|| anyhow::anyhow!("missing choices[0].message.content"))
            }
            "gemini" => {
                let key = resolve_provider_key(cfg)
                    .ok_or_else(|| anyhow::anyhow!("missing GEMINI_API_KEY"))?;
                let base = if cfg.base_url.is_empty() || cfg.base_url.contains("11434") {
                    "https://generativelanguage.googleapis.com"
                } else {
                    cfg.base_url.trim_end_matches('/')
                };
                let url = format!(
                    "{base}/v1beta/models/{}:generateContent?key={key}",
                    cfg.model
                );
                let resp = self
                    .http
                    .post(&url)
                    .json(&json!({
                        "contents": [{"parts": [{"text": format!("{sys}\n\n{prompt}")}]}],
                        "generationConfig": {
                            "temperature": cfg.temperature,
                            "responseMimeType": "application/json"
                        }
                    }))
                    .send()
                    .await?;
                if !resp.status().is_success() {
                    bail!("gemini status {}", resp.status());
                }
                let val: Value = resp.json().await?;
                val["candidates"][0]["content"]["parts"][0]["text"]
                    .as_str()
                    .map(str::to_string)
                    .ok_or_else(|| anyhow::anyhow!("missing gemini text"))
            }
            "anthropic" => {
                let key = resolve_provider_key(cfg)
                    .ok_or_else(|| anyhow::anyhow!("missing ANTHROPIC_API_KEY"))?;
                let resp = self
                    .http
                    .post("https://api.anthropic.com/v1/messages")
                    .header("x-api-key", key)
                    .header("anthropic-version", "2023-06-01")
                    .json(&json!({
                        "model": cfg.model,
                        "max_tokens": 1024,
                        "temperature": cfg.temperature,
                        "system": sys,
                        "messages": [{"role": "user", "content": prompt}]
                    }))
                    .send()
                    .await?;
                if !resp.status().is_success() {
                    bail!("anthropic status {}", resp.status());
                }
                let val: Value = resp.json().await?;
                val["content"][0]["text"]
                    .as_str()
                    .map(str::to_string)
                    .ok_or_else(|| anyhow::anyhow!("missing anthropic content text"))
            }
            other => {
                warn!("unsupported memory provider '{other}', using deterministic mode");
                bail!("unsupported provider {other}")
            }
        }
    }
}

fn resolve_provider_key(cfg: &MemoryConfig) -> Option<String> {
    if let Some(env_name) = &cfg.api_key_env {
        if let Ok(v) = std::env::var(env_name) {
            if !v.is_empty() {
                return Some(v);
            }
        }
    }
    let fallback_env = match cfg.provider.to_ascii_lowercase().as_str() {
        "openai" => "OPENAI_API_KEY",
        "openrouter" => "OPENROUTER_API_KEY",
        "gemini" => "GEMINI_API_KEY",
        "anthropic" => "ANTHROPIC_API_KEY",
        _ => return None,
    };
    std::env::var(fallback_env).ok().filter(|v| !v.is_empty())
}

fn parse_json_loose<T: for<'de> Deserialize<'de>>(raw: &str) -> Result<T> {
    let trimmed = raw.trim();
    if let Ok(v) = serde_json::from_str::<T>(trimmed) {
        return Ok(v);
    }
    // Strip optional ```json ... ``` fences if any model emitted them
    if let (Some(start), Some(end)) = (trimmed.find('{'), trimmed.rfind('}')) {
        if end > start {
            return Ok(serde_json::from_str::<T>(&trimmed[start..=end])?);
        }
    }
    bail!("could not parse JSON payload")
}

fn deterministic_observation(
    tool: &str,
    payload: &HookEventPayload,
    output_clip: &str,
) -> ExtractedObservation {
    let obs_type = if payload.is_error {
        "bugfix"
    } else if !payload.files_modified.is_empty() {
        "change"
    } else if tool.to_ascii_lowercase().contains("write")
        || tool.to_ascii_lowercase().contains("edit")
    {
        "feature"
    } else {
        "discovery"
    };

    let target = payload
        .files_modified
        .first()
        .or_else(|| payload.files_read.first())
        .cloned()
        .unwrap_or_else(|| tool.to_string());

    let title = if payload.is_error {
        format!("Tool failure in {tool} ({target})")
    } else if !payload.files_modified.is_empty() {
        format!("Modified {} via {tool}", payload.files_modified.join(", "))
    } else {
        format!("Executed {tool} on {target}")
    };

    let mut facts = Vec::new();
    if !payload.files_modified.is_empty() {
        facts.push(format!("Modified files: {}", payload.files_modified.join(", ")));
    }
    if !payload.files_read.is_empty() {
        facts.push(format!("Read files: {}", payload.files_read.join(", ")));
    }
    if let Some(first_line) = output_clip.lines().find(|l| !l.trim().is_empty()) {
        facts.push(first_line.trim().chars().take(160).collect());
    }
    let narrative = if payload.is_error {
        format!("Encountered error running {tool}: {}", output_clip.chars().take(200).collect::<String>())
    } else {
        format!("Agent {} ran {tool} touching {target}.", payload.agent_name)
    };
    let concepts = if payload.is_error {
        vec!["gotcha".to_string()]
    } else {
        vec!["how-it-works".to_string()]
    };

    ExtractedObservation {
        r#type: obs_type.to_string(),
        title: title.chars().take(120).collect(),
        subtitle: Some(format!("tool={tool}")),
        facts,
        narrative,
        concepts,
    }
}

fn deterministic_summary(
    prompts: &[UserPrompt],
    observations: &[Observation],
) -> ExtractedSummary {
    let request = prompts
        .first()
        .map(|p| p.prompt_text.chars().take(240).collect())
        .unwrap_or_else(|| "Session activity recorded".to_string());

    let mut files_read: Vec<String> = Vec::new();
    let mut files_mod: Vec<String> = Vec::new();
    let mut titles: Vec<String> = Vec::new();
    let mut gotchas: Vec<String> = Vec::new();
    for o in observations {
        titles.push(o.title.clone());
        for f in &o.files_read {
            if !files_read.contains(f) {
                files_read.push(f.clone());
            }
        }
        for f in &o.files_modified {
            if !files_mod.contains(f) {
                files_mod.push(f.clone());
            }
        }
        if o.obs_type == "bugfix" || o.concepts.iter().any(|c| c == "gotcha") {
            gotchas.push(o.title.clone());
        }
    }

    let investigated = if files_read.is_empty() {
        format!("Reviewed {} tool observations.", observations.len())
    } else {
        format!("Inspected {}.", files_read.join(", "))
    };
    let learned = if gotchas.is_empty() {
        titles.iter().take(3).cloned().collect::<Vec<_>>().join("; ")
    } else {
        gotchas.join("; ")
    };
    let completed = if files_mod.is_empty() {
        format!("Logged {} prompts and {} observations.", prompts.len(), observations.len())
    } else {
        format!("Updated {}.", files_mod.join(", "))
    };
    let next_steps = "Continue from latest session checkpoint; use `mem_query` for details.".to_string();

    ExtractedSummary {
        request,
        investigated,
        learned,
        completed,
        next_steps,
    }
}

/// Formats Layer-1 progressive disclosure context injected on `SessionStart`.
pub fn format_session_start_context(
    project: &str,
    summaries: &[SessionSummary],
    recent_obs: &[skein_core::types::MemorySearchItem],
) -> String {
    let mut out = format!("# Skein Memory Context ({project})\n");
    if let Some(last) = summaries.first() {
        out.push_str(&format!(
            "## Latest Session Summary\n- Request: {}\n- Completed: {}\n- Learned: {}\n- Next: {}\n\n",
            last.request, last.completed, last.learned, last.next_steps
        ));
    }
    if !recent_obs.is_empty() {
        out.push_str("## Recent Observations Index (use mem_fetch for full details)\n");
        for item in recent_obs.iter().take(12) {
            out.push_str(&format!(
                "- #{} [{}] {} (by {}, ~{} tok)\n",
                item.id, item.obs_type, item.title, item.agent_name, item.est_tokens
            ));
        }
    }
    out
}
