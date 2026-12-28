use anyhow::{bail, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::time::Duration;
use tracing::{debug, warn};

use skein_core::config::{byom_provider_presets, normalize_reasoning_effort, MemoryConfig};
use skein_core::crypto::{has_byom_api_key, resolve_byom_api_key};
use skein_core::guardrails::{count_tokens, is_ignored_path, redact_sensitive};
use skein_core::skills::clamp_skill_body;
use skein_core::types::{
    HookEventPayload, MemoryTestResponse, Observation, ProjectSkill, SessionSummary, UserPrompt,
};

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
    data_dir: PathBuf,
}

/// The model for search by meaning: the built-in one, or one from Ollama when that is switched on.
pub fn embedding_model(cfg: &MemoryConfig) -> &str {
    if cfg.enable_vectors && cfg.provider == "ollama" {
        &cfg.embedding_model
    } else {
        crate::meaning::MODEL
    }
}

impl ByomWorker {
    pub fn new(data_dir: PathBuf) -> Self {
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(30))
            .build()
            .unwrap_or_default();
        Self { http, data_dir }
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

    /// The meaning of a text as numbers. `None` when the model does not know the words or Ollama does not answer.
    pub async fn embed_text(&self, cfg: &MemoryConfig, text: &str, is_query: bool) -> Option<Vec<f32>> {
        if embedding_model(cfg) == crate::meaning::MODEL {
            return crate::meaning::embed(text);
        }
        // nomic models are trained with these words in front.
        let task = match (cfg.embedding_model.starts_with("nomic"), is_query) {
            (true, true) => "search_query: ",
            (true, false) => "search_document: ",
            _ => "",
        };
        let url = format!("{}/api/embeddings", cfg.base_url.trim_end_matches('/'));
        let resp = self
            .http
            .post(&url)
            .json(&json!({
                "model": cfg.embedding_model,
                "prompt": format!("{task}{}", text.chars().take(2000).collect::<String>())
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

    /// Live BYOM connectivity diagnostic (`POST /api/v1/memory/test`): lists the provider's models
    /// with the real key, and checks that the configured model is one of them.
    pub async fn test_connection(&self, cfg: &MemoryConfig, api_key: Option<&str>) -> MemoryTestResponse {
        let started = std::time::Instant::now();
        let result = self.probe(cfg, api_key).await;
        MemoryTestResponse {
            ok: result.is_ok(),
            provider: cfg.provider.clone(),
            model: if cfg.model.is_empty() { "none".into() } else { cfg.model.clone() },
            latency_ms: started.elapsed().as_millis() as u64,
            detail: match result {
                Ok(detail) => detail,
                Err(e) => e.to_string(),
            },
        }
    }

    async fn probe(&self, cfg: &MemoryConfig, api_key: Option<&str>) -> Result<String> {
        let prov = cfg.provider.to_ascii_lowercase();
        if prov == "deterministic" || prov == "none" {
            return Ok("Tier-0 Deterministic mode active (0 GPU, 0 API keys, 0 primary quota burn).".to_string());
        }
        let base = provider_base(cfg);
        let key = match api_key {
            Some(k) => Some(k.to_string()),
            None => resolve_byom_api_key(&self.data_dir, cfg),
        };
        if key.is_none() && requires_key(&prov) {
            bail!("No API key for {prov}. Paste one in Settings -> Memory & BYOM, or set its environment variable on the Hub.");
        }
        let key = key.unwrap_or_default();
        let get = |url: String| self.http.get(url).timeout(Duration::from_secs(8));
        let req = match prov.as_str() {
            "ollama" => get(format!("{base}/api/tags")),
            "gemini" => get(format!("{base}/v1beta/models?pageSize=1000")).header("x-goog-api-key", &key),
            "anthropic" => get(format!("{base}/v1/models?limit=1000"))
                .header("x-api-key", &key)
                .header("anthropic-version", "2023-06-01"),
            "openai" | "openrouter" | "lmstudio" => with_bearer(get(format!("{}/models", openai_base(&base))), &key),
            other => bail!("Unknown provider `{other}`."),
        };
        // without_url: some providers accept keys in the URL, and errors must never echo one.
        let resp = req.send().await.map_err(|e| {
            anyhow::anyhow!("Could not reach {prov} at {base}: {}", e.without_url())
        })?;
        let status = resp.status();
        if matches!(status.as_u16(), 401 | 403) || (prov == "gemini" && status.as_u16() == 400) {
            bail!("{prov} rejected the API key (HTTP {status}).");
        }
        if !status.is_success() {
            bail!("{prov} answered HTTP {status} at {base}.");
        }
        // OpenRouter lists models without checking the key, so ask it about the key itself.
        if prov == "openrouter" {
            let who = with_bearer(get(format!("{}/key", openai_base(&base))), &key).send().await;
            if who.is_ok_and(|r| r.status().as_u16() == 401) {
                bail!("openrouter rejected the API key (HTTP 401).");
            }
        }
        let val: Value = resp.json().await.unwrap_or_default();
        let names: Vec<&str> = [&val["models"], &val["data"]]
            .into_iter()
            .filter_map(|v| v.as_array())
            .flatten()
            .filter_map(|m| m["id"].as_str().or_else(|| m["name"].as_str()))
            .map(|n| n.trim_start_matches("models/"))
            .collect();
        let model = cfg.model.as_str();
        // `qwen3` also means `qwen3:latest`, and `claude-haiku-4-5` means its dated release.
        let found = names.iter().any(|n| {
            n.strip_prefix(model).is_some_and(|rest| {
                rest.is_empty()
                    || rest.starts_with(':')
                    || rest.strip_prefix('-').is_some_and(|d| d.len() == 8 && d.bytes().all(|b| b.is_ascii_digit()))
            })
        });
        if found {
            return Ok(format!("Connected to {prov}; model `{model}` is available."));
        }
        let hint = if prov == "ollama" { format!(" Run `ollama pull {model}`.") } else { String::new() };
        let sample = names.iter().take(5).copied().collect::<Vec<_>>().join(", ");
        bail!(
            "Connected to {prov}, but model `{model}` is not available{}.{hint}",
            if sample.is_empty() { String::new() } else { format!(" (it offers {sample}, ...)") }
        );
    }

    /// Refines an unpinned project skill using BYOM LLM (or deterministic fallback when Ollama is off).
    /// Returns `Option<(skill_id, new_body_md, change_reason)>`.
    pub async fn evolve_skill_from_session(
        &self,
        cfg: &MemoryConfig,
        existing_skills: &[ProjectSkill],
        observations: &[Observation],
        summary: Option<&SessionSummary>,
        reason_hint: &str,
    ) -> Option<(String, String, String)> {
        // Pick primary unpinned architecture/workflow skill to refine
        let target = existing_skills
            .iter()
            .find(|s| s.slug == "project-architecture-guardrails" && !s.pinned && s.status == "active")
            .or_else(|| {
                existing_skills
                    .iter()
                    .find(|s| !s.pinned && s.status == "active")
            })?;

        // Gather high-signal learnings (gotchas, bugfixes, decisions, summary learned)
        let mut learnings: Vec<String> = Vec::new();
        for o in observations.iter().rev().take(12) {
            if matches!(o.obs_type.as_str(), "bugfix" | "decision" | "feature")
                || o.concepts.iter().any(|c| c == "gotcha" || c == "contract" || c == "pattern")
            {
                let item = format!("[{}] {}", o.obs_type, o.title.trim());
                if !learnings.contains(&item) && !target.body_md.contains(o.title.trim()) {
                    learnings.push(item);
                }
            }
        }
        if let Some(sum) = summary {
            let l = sum.learned.trim();
            if !l.is_empty() && !target.body_md.contains(l) {
                learnings.push(format!("Session takeaway: {}", l.chars().take(180).collect::<String>()));
            }
        }
        if learnings.is_empty() {
            return None;
        }

        // Try BYOM LLM refinement first if non-deterministic
        if cfg.provider != "deterministic" && cfg.provider != "none" {
            let prompt = format!(
                "You maintain a concise project skill markdown document (max 3500 chars).\n\
                 Current skill `{}`:\n{}\n\n\
                 New verified learnings from recent agent work:\n- {}\n\n\
                 Return strict JSON with keys `should_update` (bool), `change_reason` (string), `updated_body_md` (string). \
                 Only merge concrete, reusable engineering rules; keep markdown terse.",
                target.slug,
                target.body_md,
                learnings.join("\n- ")
            );
            let schema = json!({
                "type": "object",
                "properties": {
                    "should_update": {"type": "boolean"},
                    "change_reason": {"type": "string"},
                    "updated_body_md": {"type": "string"}
                },
                "required": ["should_update", "change_reason", "updated_body_md"]
            });
            if let Ok(raw) = self.call_json_provider(cfg, &prompt, &schema).await {
                if let Ok(val) = serde_json::from_str::<Value>(&raw) {
                    if val["should_update"].as_bool().unwrap_or(false) {
                        if let Some(body) = val["updated_body_md"].as_str() {
                            if !body.trim().is_empty() && body.trim() != target.body_md.trim() {
                                let reason = val["change_reason"]
                                    .as_str()
                                    .filter(|s| !s.is_empty())
                                    .unwrap_or("BYOM auto-refined from session learnings")
                                    .to_string();
                                return Some((target.id.clone(), clamp_skill_body(body), reason));
                            }
                        }
                    }
                    return None;
                }
            }
        }

        // Deterministic fallback (works cleanly with 0 LLM / when Ollama is off!)
        let mut new_body = target.body_md.trim_end().to_string();
        if !new_body.contains("## Learned Project Conventions") {
            new_body.push_str("\n\n## Learned Project Conventions\n");
        } else {
            new_body.push('\n');
        }
        for item in learnings.iter().take(3) {
            new_body.push_str(&format!("- {item}\n"));
        }
        let reason = if reason_hint.trim().is_empty() {
            format!("Auto-captured {} new session learning(s)", learnings.len().min(3))
        } else {
            reason_hint.trim().to_string()
        };
        Some((target.id.clone(), clamp_skill_body(&new_body), reason))
    }

    async fn call_json_provider(
        &self,
        cfg: &MemoryConfig,
        prompt: &str,
        schema: &Value,
    ) -> Result<String> {
        let prov = cfg.provider.to_ascii_lowercase();
        let base = provider_base(cfg);
        let key = resolve_byom_api_key(&self.data_dir, cfg);
        if key.is_none() && requires_key(&prov) {
            bail!("missing API key for {prov}");
        }
        let key = key.unwrap_or_default();
        let url = match prov.as_str() {
            "ollama" => format!("{base}/api/chat"),
            "lmstudio" | "openai" | "openrouter" => format!("{}/chat/completions", openai_base(&base)),
            "gemini" => format!("{base}/v1beta/models/{}:generateContent", cfg.model),
            "anthropic" => format!("{base}/v1/messages"),
            other => {
                warn!("unsupported memory provider '{other}', using deterministic mode");
                bail!("unsupported provider {other}")
            }
        };
        let send = |body: Value| {
            let mut req = self.http.post(&url).json(&body);
            if effort(cfg) != "off" {
                req = req.timeout(Duration::from_secs(120));
            }
            match prov.as_str() {
                "gemini" => req = req.header("x-goog-api-key", &key),
                "anthropic" => {
                    req = req.header("x-api-key", &key).header("anthropic-version", "2023-06-01")
                }
                _ => req = with_bearer(req, &key),
            }
            async move { req.send().await.map_err(|e| e.without_url()) }
        };
        let mut body = provider_body(cfg, prompt, schema);
        let mut resp = send(body.clone()).await?;
        if prov == "ollama" && resp.status().as_u16() == 400 && body["think"] == true {
            // Ollama refuses `think` on models that cannot think, such as qwen2.5-coder.
            body.as_object_mut().expect("body is an object").remove("think");
            resp = send(body).await?;
        }
        if !resp.status().is_success() {
            bail!("{prov} status {}", resp.status());
        }
        let val: Value = resp.json().await?;
        let text = match prov.as_str() {
            "ollama" => val["message"]["content"].as_str(),
            "gemini" => val["candidates"][0]["content"]["parts"]
                .as_array()
                .and_then(|parts| parts.iter().filter(|p| p["thought"] != true).find_map(|p| p["text"].as_str())),
            // With thinking on, the first content block is the thinking, not the answer.
            "anthropic" => val["content"]
                .as_array()
                .and_then(|blocks| blocks.iter().find(|b| b["type"] == "text"))
                .and_then(|b| b["text"].as_str()),
            _ => val["choices"][0]["message"]["content"].as_str(),
        };
        text.map(str::to_string)
            .ok_or_else(|| anyhow::anyhow!("no text in the {prov} response"))
    }
}

const SYSTEM_PROMPT: &str = "You are Skein's memory distillation engine. Return ONLY valid raw JSON matching the schema with zero markdown fences or chatter.";

fn effort(cfg: &MemoryConfig) -> String {
    normalize_reasoning_effort(&cfg.reasoning_effort)
}

fn preset_base_url(provider: &str) -> String {
    byom_provider_presets()[provider]["default_base_url"]
        .as_str()
        .unwrap_or_default()
        .to_string()
}

fn requires_key(provider: &str) -> bool {
    byom_provider_presets()[provider]["requires_api_key"] == true
}

/// The configured URL, or the provider's own when a hosted provider still has none (or Ollama's).
fn provider_base(cfg: &MemoryConfig) -> String {
    let prov = cfg.provider.to_ascii_lowercase();
    let url = cfg.base_url.trim().trim_end_matches('/');
    if requires_key(&prov) && (url.is_empty() || url.contains(":11434")) {
        return preset_base_url(&prov);
    }
    url.to_string()
}

fn openai_base(base: &str) -> String {
    if base.ends_with("/v1") {
        base.to_string()
    } else {
        format!("{base}/v1")
    }
}

fn with_bearer(req: reqwest::RequestBuilder, key: &str) -> reqwest::RequestBuilder {
    if key.is_empty() {
        req
    } else {
        req.bearer_auth(key)
    }
}

/// The base URL to use when only the provider was changed.
pub(crate) fn base_url_after_switch(next: &MemoryConfig) -> String {
    let prov = next.provider.to_ascii_lowercase();
    let is_hosted_default = byom_provider_presets()
        .as_object()
        .into_iter()
        .flatten()
        .any(|(_, p)| p["requires_api_key"] == true && p["default_base_url"] == next.base_url.as_str());
    if requires_key(&prov) || (is_hosted_default && prov == "lmstudio") {
        preset_base_url(&prov)
    } else if is_hosted_default && prov == "ollama" {
        MemoryConfig::default().base_url
    } else {
        next.base_url.clone()
    }
}

/// A saved key is only ever sent to the address it was saved for. Otherwise anyone who can edit
/// the settings could point the Hub at their own server and collect the key.
pub(crate) fn check_base_url(
    data_dir: &Path,
    current: &MemoryConfig,
    next: &MemoryConfig,
    new_key: Option<&str>,
) -> std::result::Result<(), String> {
    let prov = next.provider.to_ascii_lowercase();
    let url = provider_base(next);
    if !url.is_empty() && !url.starts_with("http://") && !url.starts_with("https://") {
        return Err("base_url must start with http:// or https://".to_string());
    }
    let same = current.provider.eq_ignore_ascii_case(&prov) && provider_base(current) == url;
    if same || new_key.is_some() || !requires_key(&prov) || url == preset_base_url(&prov) {
        return Ok(());
    }
    if has_byom_api_key(data_dir, next) {
        return Err(format!("enter the {prov} API key again to use it with {url}"));
    }
    Ok(())
}

/// Builds the request body, including how each provider spells the reasoning effort.
fn provider_body(cfg: &MemoryConfig, prompt: &str, schema: &Value) -> Value {
    let effort = effort(cfg);
    let on = effort != "off";
    let model = cfg.model.to_ascii_lowercase();
    let budget = match effort.as_str() {
        "low" => 512,
        "medium" => 2048,
        "high" => 8192,
        _ => 0,
    };
    let messages = json!([
        {"role": "system", "content": SYSTEM_PROMPT},
        {"role": "user", "content": prompt}
    ]);
    match cfg.provider.to_ascii_lowercase().as_str() {
        "ollama" => {
            let mut body = json!({
                "model": cfg.model,
                "stream": false,
                "format": schema,
                "options": { "temperature": cfg.temperature, "num_ctx": cfg.num_ctx },
                "messages": messages
            });
            if on || cfg.disable_thinking {
                body["think"] = json!(on);
            }
            body
        }
        "gemini" => {
            let mut gen = json!({
                "temperature": cfg.temperature,
                "responseMimeType": "application/json"
            });
            if model.contains("2.5") {
                // 2.5 Pro cannot stop thinking; 128 is the least it accepts.
                let least = if model.contains("pro") { 128 } else { 0 };
                gen["thinkingConfig"] = json!({ "thinkingBudget": budget.max(least) });
            } else if model.starts_with("gemini-") && !model.starts_with("gemini-1") && !model.starts_with("gemini-2") {
                // Gemini 3 and later take a level, and cannot be switched off.
                gen["thinkingConfig"] = json!({ "thinkingLevel": if on { effort.as_str() } else { "low" } });
            }
            json!({
                "contents": [{"parts": [{"text": format!("{SYSTEM_PROMPT}\n\n{prompt}")}]}],
                "generationConfig": gen
            })
        }
        "anthropic" => {
            let mut body = json!({
                "model": cfg.model,
                "system": SYSTEM_PROMPT,
                "messages": [{"role": "user", "content": prompt}]
            });
            let budget_model = ["claude-3", "-4-0", "-4-1", "-4-2025", "-4-5"].iter().any(|m| model.contains(m));
            if budget_model && on {
                let budget = budget.max(1024);
                body["thinking"] = json!({ "type": "enabled", "budget_tokens": budget });
                body["max_tokens"] = json!(budget + 2048);
            } else if budget_model {
                body["temperature"] = json!(cfg.temperature.min(1.0));
                body["max_tokens"] = json!(2048);
            } else {
                // 4.6 and later: effort replaces the budget, temperature is refused, and several
                // models always think. Thinking counts toward max_tokens, so leave room for it.
                body["output_config"] = json!({ "effort": if on { effort.as_str() } else { "low" } });
                body["max_tokens"] = json!(16000);
                if on {
                    body["thinking"] = json!({ "type": "adaptive" });
                }
            }
            body
        }
        prov => {
            let mut body = json!({
                "model": cfg.model,
                "response_format": { "type": "json_object" },
                "messages": messages
            });
            // OpenAI's reasoning models refuse a temperature; its other models refuse an effort.
            let reasons = ["o1", "o3", "o4", "gpt-5"].iter().any(|m| model.starts_with(m)) && !model.contains("chat");
            if prov != "openai" || !reasons {
                body["temperature"] = json!(cfg.temperature);
            }
            if on && (prov != "openai" || reasons) {
                body["reasoning_effort"] = json!(effort);
            }
            body
        }
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    fn body(provider: &str, model: &str, effort: &str) -> Value {
        let cfg = MemoryConfig {
            provider: provider.into(),
            model: model.into(),
            reasoning_effort: effort.into(),
            disable_thinking: effort == "off",
            ..Default::default()
        };
        provider_body(&cfg, "p", &json!({}))
    }

    #[test]
    fn effort_is_spelled_the_way_each_provider_accepts() {
        for (model, effort, want) in [
            ("gemini-2.5-flash", "off", 0),
            ("gemini-2.5-flash", "low", 512),
            ("gemini-2.5-flash", "medium", 2048),
            ("gemini-2.5-flash", "high", 8192),
            ("gemini-2.5-pro", "off", 128),
        ] {
            let b = body("gemini", model, effort);
            assert_eq!(b["generationConfig"]["thinkingConfig"]["thinkingBudget"], want, "{model} {effort}");
        }
        assert_eq!(body("gemini", "gemini-3-pro", "high")["generationConfig"]["thinkingConfig"]["thinkingLevel"], "high");
        assert!(body("gemini", "gemini-2.0-flash", "high")["generationConfig"]["thinkingConfig"].is_null());

        assert_eq!(body("ollama", "qwen3:4b", "off")["think"], false);
        assert_eq!(body("ollama", "qwen3:4b", "low")["think"], true);

        let o4 = body("openai", "o4-mini", "medium");
        assert_eq!(o4["reasoning_effort"], "medium");
        assert!(o4["temperature"].is_null());
        let mini = body("openai", "gpt-4o-mini", "medium");
        assert!(mini["reasoning_effort"].is_null());
        assert!(!mini["temperature"].is_null());
        assert!(body("openai", "o4-mini", "off")["reasoning_effort"].is_null());
        assert_eq!(body("openrouter", "google/gemini-2.5-flash", "high")["reasoning_effort"], "high");

        let haiku = body("anthropic", "claude-haiku-4-5", "low");
        assert_eq!(haiku["thinking"]["budget_tokens"], 1024);
        assert!(haiku["max_tokens"].as_u64() > haiku["thinking"]["budget_tokens"].as_u64());
        assert!(haiku["temperature"].is_null());
        assert!(body("anthropic", "claude-haiku-4-5", "off")["thinking"].is_null());
        let newer = body("anthropic", "claude-sonnet-5-6", "high");
        assert_eq!(newer["output_config"]["effort"], "high");
        assert_eq!(newer["thinking"]["type"], "adaptive");
        assert!(newer["temperature"].is_null());
    }

    #[test]
    fn a_saved_key_is_not_sent_to_a_new_address() {
        let dir = std::env::temp_dir().join(format!("skein_byom_{}", uuid::Uuid::new_v4()));
        skein_core::crypto::save_byom_api_key(&dir, "openai", "k").unwrap();
        let cfg = |url: &str| MemoryConfig { provider: "openai".into(), base_url: url.into(), ..Default::default() };
        let saved = cfg("https://api.openai.com/v1");
        assert!(check_base_url(&dir, &saved, &cfg("https://evil.example/v1"), None).is_err());
        assert!(check_base_url(&dir, &saved, &cfg("https://evil.example/v1"), Some("new")).is_ok());
        assert!(check_base_url(&dir, &saved, &saved, None).is_ok());
        assert!(check_base_url(&dir, &MemoryConfig::default(), &saved, None).is_ok());
        assert!(check_base_url(&dir, &saved, &cfg("file:///etc/passwd"), Some("k")).is_err());
        let _ = std::fs::remove_dir_all(dir);
    }
}
