use anyhow::{anyhow, bail, Context, Result};
use chrono::Utc;
use futures::StreamExt;
use reqwest::header::{HeaderMap, HeaderName, HeaderValue};
use serde_json::{json, Value};
use std::path::Path;
use std::time::Duration;

use skein_core::config::{file_too_large, ClientConfig};
use skein_core::crypto::ENC_TEXT_PREFIX;
use skein_core::security::{compute_device_fingerprint, sign_hmac_request};
use skein_core::skills::{
    build_agent_id, canonical_runtime, default_display_name, local_computer_slug, parse_agent_id,
};
use skein_core::MIN_MAX_FILE_BYTES;

/// Firewalls such as Cloudflare or BunkerWeb turn away callers without a name.
pub const USER_AGENT: &str = concat!("skein/", env!("CARGO_PKG_VERSION"));

const TIMEOUT: Duration = Duration::from_secs(20);
/// `TIMEOUT` is too short for a large file.
const FILE_TIMEOUT: Duration = Duration::from_secs(60 * 60);

/// What the Hub says when it does not take a file or give it out.
async fn refused(resp: reqwest::Response) -> anyhow::Error {
    let status = resp.status();
    let body: Value = resp.json().await.unwrap_or_default();
    match body["error"].as_str() {
        Some(why) => anyhow!("{why}"),
        None => anyhow!("HTTP {status}"),
    }
}

pub struct SkeinClient {
    pub cfg: ClientConfig,
    pub http: reqwest::Client,
}

impl SkeinClient {
    pub fn from_config(mut cfg: ClientConfig) -> Self {
        if cfg.device_fp.is_none() {
            cfg.device_fp = Some(compute_device_fingerprint());
        }
        let http = reqwest::Client::builder()
            .user_agent(USER_AGENT)
            .timeout(TIMEOUT)
            .build()
            .unwrap_or_default();
        Self { cfg, http }
    }

    pub fn load() -> Self {
        Self::from_config(ClientConfig::load_or_default())
    }

    /// The one this computer signed in with. Computed again it can differ: a Mac takes its name from
    /// the network it is in, and the Hub refuses a computer that changed.
    pub fn device_fp(&self) -> String {
        self.cfg.device_fp.clone().unwrap_or_else(compute_device_fingerprint)
    }

    /// Stable lowercase slug for this computer (e.g. `macbook`).
    pub fn computer_slug(&self) -> String {
        local_computer_slug(self.cfg.computer_name.as_deref())
    }

    /// Resolves `(agent_id, display_name, canonical_runtime, computer_slug)` so hooks, MCP,
    /// and runner on the same machine always emit distinct per-runtime identities instead of
    /// colliding on a single `client.toml` `agent_name`.
    pub fn resolve_agent_identity(
        &self,
        runtime_hint: Option<&str>,
        explicit_agent: Option<&str>,
    ) -> (String, String, String, String) {
        let default_comp = self.computer_slug();
        let woken_as = wake_env("SKEIN_AGENT_ID");
        let explicit_agent = explicit_agent
            .filter(|s| !s.trim().is_empty())
            .or(woken_as.as_deref());
        if let Some(exp) = explicit_agent.map(str::trim).filter(|s| !s.is_empty()) {
            if let Some((rt, comp)) = parse_agent_id(exp) {
                let display = self
                    .cfg
                    .agent_display_names
                    .get(&rt)
                    .cloned()
                    .unwrap_or_else(|| default_display_name(&rt));
                return (format!("{rt}@{comp}"), display, rt, comp);
            }
        }
        let raw_rt = runtime_hint
            .map(str::trim)
            .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("cli"))
            .unwrap_or(&self.cfg.agent_runtime);
        let canon_rt = if raw_rt.eq_ignore_ascii_case("cli") || raw_rt.trim().is_empty() {
            "cli".to_string()
        } else {
            canonical_runtime(raw_rt)
        };
        let agent_id = build_agent_id(&canon_rt, &default_comp);
        let display_name = explicit_agent
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .or_else(|| self.cfg.agent_display_names.get(&canon_rt).cloned())
            .unwrap_or_else(|| {
                if canon_rt == "cli" {
                    self.cfg.agent_name.clone()
                } else {
                    default_display_name(&canon_rt)
                }
            });
        (agent_id, display_name, canon_rt, default_comp)
    }

    /// The guest invite key, when this machine joined someone else's Hub.
    pub fn invite(&self) -> Option<&str> {
        self.cfg.invite_token.as_deref().filter(|t| !t.is_empty())
    }

    pub fn resolve_project(&self, explicit: Option<&str>) -> String {
        // An invite names its project exactly, so it must not be turned into a slug.
        if let (Some(_), Some(p)) = (self.invite(), &self.cfg.default_project) {
            if explicit.is_none_or(|e| e.trim().is_empty() || sanitize_slug(e) == sanitize_slug(p)) {
                return p.clone();
            }
        }
        if let Some(p) = explicit.filter(|s| !s.trim().is_empty()) {
            return sanitize_slug(p);
        }
        if let Some(p) = wake_env("SKEIN_PROJECT") {
            return sanitize_slug(&p);
        }
        // The folder may have another name than its project: `skein runner init --project <slug>` said so.
        let opened = std::env::current_dir().ok().and_then(|dir| crate::hubs::open_project(&skein_core::config::hub_home_dir(), &dir));
        if let Some(p) = opened {
            return p;
        }
        if let Some(p) = &self.cfg.default_project {
            if !p.trim().is_empty() {
                return sanitize_slug(p);
            }
        }
        detect_project_slug_from_cwd().unwrap_or_else(|| "default".to_string())
    }

    pub fn auth_headers(&self, method: &str, path: &str, body: &[u8]) -> HeaderMap {
        let mut map = HeaderMap::new();
        if let Some(fp) = &self.cfg.device_fp {
            if let Ok(v) = HeaderValue::from_str(fp) {
                map.insert(HeaderName::from_static("x-device-fp"), v);
            }
        }
        // An agent that was started for somebody else gets no more from the Hub than that person.
        if let Some(who) = asked_by().and_then(|w| HeaderValue::from_str(&w).ok()) {
            map.insert(HeaderName::from_static("x-skein-for"), who);
        }
        // The host's own key must never travel to a Hub we are only a guest on.
        if let Some(token) = self.invite() {
            if let Ok(v) = HeaderValue::from_str(token) {
                map.insert(HeaderName::from_static("x-skein-invite"), v);
            }
            return map;
        }
        let key = self
            .cfg
            .api_key
            .clone()
            .or_else(|| std::env::var("SKEIN_API_KEY").ok())
            .or_else(|| std::env::var("SKEIN_ADMIN_KEY").ok());
        if let Some(k) = key.filter(|s| !s.is_empty()) {
            if let Ok(v) = HeaderValue::from_str(&k) {
                map.insert(HeaderName::from_static("x-skein-key"), v);
            }
            let ts = Utc::now().timestamp();
            if let Ok(sig) = sign_hmac_request(&k, ts, method, path, body) {
                if let Ok(v) = HeaderValue::from_str(&ts.to_string()) {
                    map.insert(HeaderName::from_static("x-skein-ts"), v);
                }
                if let Ok(v) = HeaderValue::from_str(&sig) {
                    map.insert(HeaderName::from_static("x-skein-sig"), v);
                }
            }
        }
        map
    }

    pub async fn get_json(&self, path: &str) -> Result<Value> {
        self.get_query(path, &[]).await
    }

    /// Like `get_json`, for words that people typed. They can have a `#` or `&` in them.
    pub async fn get_query(&self, path: &str, query: &[(&str, &str)]) -> Result<Value> {
        let base = self.cfg.hub_url.trim_end_matches('/');
        let clean_path = path.split('?').next().unwrap_or(path);
        let headers = self.auth_headers("GET", clean_path, b"");
        let resp = self
            .http
            .get(format!("{base}{path}"))
            .query(query)
            .headers(headers)
            .send()
            .await
            .with_context(|| format!("GET {base}{path}"))?;
        let status = resp.status();
        let val: Value = resp.json().await.unwrap_or_else(|_| json!({}));
        if !status.is_success() {
            bail!("HTTP {status}: {val}");
        }
        Ok(val)
    }

    pub async fn post_json(&self, path: &str, body: &Value) -> Result<Value> {
        let (status, val) = self.post_json_with_status(path, body).await?;
        if !status.is_success() {
            bail!("HTTP {status}: {val}");
        }
        Ok(val)
    }

    pub async fn post_json_with_status(
        &self,
        path: &str,
        body: &Value,
    ) -> Result<(reqwest::StatusCode, Value)> {
        self.post_json_within(path, body, None).await
    }

    /// `None` keeps the time limit of this client. Hooks have a short one, so that no agent waits for a slow Hub.
    pub async fn post_json_within(
        &self,
        path: &str,
        body: &Value,
        timeout: Option<Duration>,
    ) -> Result<(reqwest::StatusCode, Value)> {
        let base = self.cfg.hub_url.trim_end_matches('/');
        let clean_path = path.split('?').next().unwrap_or(path);
        let bytes = serde_json::to_vec(body)?;
        let headers = self.auth_headers("POST", clean_path, &bytes);
        let mut req = self
            .http
            .post(format!("{base}{path}"))
            .headers(headers)
            .header("Content-Type", "application/json")
            .body(bytes);
        if let Some(timeout) = timeout {
            req = req.timeout(timeout);
        }
        let resp = req
            .send()
            .await
            .with_context(|| format!("POST {base}{path}"))?;
        let status = resp.status();
        let val: Value = resp.json().await.unwrap_or_else(|_| json!({}));
        Ok((status, val))
    }

    pub async fn patch_json(&self, path: &str, body: &Value) -> Result<Value> {
        let base = self.cfg.hub_url.trim_end_matches('/');
        let clean_path = path.split('?').next().unwrap_or(path);
        let bytes = serde_json::to_vec(body)?;
        let headers = self.auth_headers("PATCH", clean_path, &bytes);
        let resp = self
            .http
            .patch(format!("{base}{path}"))
            .headers(headers)
            .header("Content-Type", "application/json")
            .body(bytes)
            .send()
            .await
            .with_context(|| format!("PATCH {base}{path}"))?;
        let status = resp.status();
        let val: Value = resp.json().await.unwrap_or_else(|_| json!({}));
        if !status.is_success() {
            bail!("HTTP {status}: {val}");
        }
        Ok(val)
    }

    pub async fn delete_path(&self, path: &str) -> Result<()> {
        let base = self.cfg.hub_url.trim_end_matches('/');
        let clean_path = path.split('?').next().unwrap_or(path);
        let headers = self.auth_headers("DELETE", clean_path, b"");
        let resp = self
            .http
            .delete(format!("{base}{path}"))
            .headers(headers)
            .send()
            .await?;
        if !resp.status().is_success() {
            bail!("HTTP {}", resp.status());
        }
        Ok(())
    }

    pub async fn upload_scratch(
        &self,
        project: &str,
        file_path: &Path,
        task_id: Option<&str>,
        pin: bool,
        ttl_secs: Option<u64>,
        // The agent that sends it: its name, its id in the list of agents, and the helper inside it that did. From a
        // terminal there is none, and the name from this computer's settings stands for it.
        sender: Option<(&str, &str, Option<&str>)>,
    ) -> Result<Value> {
        // The Hub refuses it too, but only the page and this client can say so before a long upload.
        let size = std::fs::metadata(file_path).with_context(|| format!("reading {}", file_path.display()))?.len();
        if size > MIN_MAX_FILE_BYTES {
            let limit = self.get_json("/api/v1/info").await.ok().and_then(|i| i["scratch_max_file_bytes"].as_u64());
            if let Some(limit) = limit.filter(|l| size > *l) {
                bail!("{}", file_too_large(Some(size), limit));
            }
        }
        let data = std::fs::read(file_path)
            .with_context(|| format!("reading {}", file_path.display()))?;
        let fname = file_path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("artifact.bin");
        let (uploader, agent_id, helper) = sender.map_or((self.cfg.agent_name.as_str(), None, None), |(name, id, helper)| (name, Some(id), helper));
        let mut query = vec![("filename", fname.to_string()), ("uploader", uploader.to_string()), ("pin", pin.to_string())];
        query.extend(task_id.map(|t| ("task_id", t.to_string())));
        query.extend(ttl_secs.map(|t| ("ttl_secs", t.to_string())));
        // So that the Hub can say which model sent it, and whether a helper did. An older Hub ignores both.
        query.extend(agent_id.map(|id| ("agent_id", id.to_string())));
        query.extend(helper.map(|h| ("helper", h.to_string())));
        let clean_path = format!("/api/v1/projects/{project}/scratch");
        let headers = self.auth_headers("POST", &clean_path, &data);
        let base = self.cfg.hub_url.trim_end_matches('/');
        let resp = self
            .http
            .post(format!("{base}{clean_path}"))
            .query(&query)
            .headers(headers)
            .timeout(FILE_TIMEOUT)
            .body(data)
            .send()
            .await?;
        if !resp.status().is_success() {
            return Err(refused(resp).await);
        }
        Ok(resp.json().await.unwrap_or_else(|_| json!({})))
    }

    pub async fn download_scratch(&self, project: &str, handle: &str) -> Result<Vec<u8>> {
        let clean_h = handle.trim_start_matches('#');
        let path = format!("/api/v1/projects/{project}/scratch/{clean_h}");
        let headers = self.auth_headers("GET", &path, b"");
        let base = self.cfg.hub_url.trim_end_matches('/');
        let resp = self
            .http
            .get(format!("{base}{path}"))
            .headers(headers)
            .timeout(FILE_TIMEOUT)
            .send()
            .await?;
        if !resp.status().is_success() {
            return Err(refused(resp).await);
        }
        Ok(resp.bytes().await?.to_vec())
    }

    /// Zero-poll blocking wait: connects to native NATS first, automatically falls back to HTTPS SSE/poll if NATS is unreachable!
    pub async fn wait_for_message(
        &self,
        project: &str,
        sprint: &str,
        agent: &str,
        after_id: i64,
        timeout_secs: u64,
    ) -> Result<Option<Value>> {
        // Check if any unread message already exists first
        let existing = self
            .get_json(&format!(
                "/api/v1/projects/{project}/messages?sprint={sprint}&after={after_id}&to={agent}&limit=10"
            ))
            .await?;
        if let Some(arr) = existing["messages"].as_array() {
            if !arr.is_empty() {
                return Ok(Some(json!({ "transport": "sync", "messages": arr })));
            }
        }

        // Primary: Native NATS push subscription (zero polling turns!)
        // Guests have no NATS access; the configured address would be their own local server.
        let nats = match self.invite() {
            Some(_) => None,
            None if self.cfg.nats_url.is_empty() => None,
            None => {
                let tok = self
                    .cfg
                    .nats_token
                    .clone()
                    .or_else(|| std::env::var("SKEIN_NATS_TOKEN").ok())
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty());
                if let Some(t) = tok {
                    async_nats::ConnectOptions::with_token(t)
                        .connect(&self.cfg.nats_url)
                        .await
                        .ok()
                } else {
                    async_nats::connect(&self.cfg.nats_url).await.ok()
                }
            }
        };
        if let Some(client) = nats {
            let p = skein_hub::nats_bus::sanitize_subject_token(project);
            let s = skein_hub::nats_bus::sanitize_subject_token(sprint);
            let a = skein_hub::nats_bus::sanitize_subject_token(agent);
            let sub_direct = client.subscribe(format!("skein.{p}.{s}.msg.{a}")).await?;
            let sub_all = client.subscribe(format!("skein.{p}.{s}.msg.all")).await?;
            let mut merged = futures::stream::select(sub_direct, sub_all);

            let wait_res = tokio::time::timeout(Duration::from_secs(timeout_secs), async {
                while let Some(msg) = merged.next().await {
                    if let Ok(val) = serde_json::from_slice::<Value>(&msg.payload) {
                        let sender_id = val["sender_agent_id"].as_str().unwrap_or("");
                        let sender = val["sender"].as_str().unwrap_or("");
                        let is_self = if !sender_id.is_empty() {
                            sender_id.eq_ignore_ascii_case(agent)
                        } else {
                            sender.eq_ignore_ascii_case(agent)
                        };
                        if !is_self {
                            return Some(json!({ "transport": "nats", "messages": [val] }));
                        }
                    }
                }
                None
            })
            .await;

            let Ok(Some(mut found)) = wait_res else {
                return Ok(None);
            };
            // NATS only says that there is something. The Hub has the readable text, and knows who is behind it.
            let before = found["messages"][0]["id"].as_i64().unwrap_or(1) - 1;
            let clear = self
                .get_json(&format!(
                    "/api/v1/projects/{project}/messages?sprint={sprint}&after={before}&to={agent}&limit=1"
                ))
                .await?;
            let sealed = found["messages"][0]["text"].as_str().is_some_and(|t| t.starts_with(ENC_TEXT_PREFIX));
            if sealed || clear["messages"].as_array().is_some_and(|m| !m.is_empty()) {
                found["messages"] = clear["messages"].clone();
            }
            return Ok(Some(found));
        }

        // Automatic fallback: HTTPS SSE/delta wait when NATS port is blocked
        let deadline = tokio::time::Instant::now() + Duration::from_secs(timeout_secs);
        while tokio::time::Instant::now() < deadline {
            tokio::time::sleep(Duration::from_secs(2)).await;
            if let Ok(resp) = self
                .get_json(&format!(
                    "/api/v1/projects/{project}/messages?sprint={sprint}&after={after_id}&to={agent}&limit=10"
                ))
                .await
            {
                if let Some(arr) = resp["messages"].as_array() {
                    if !arr.is_empty() {
                        return Ok(Some(json!({ "transport": "https_fallback", "messages": arr })));
                    }
                }
            }
        }
        Ok(None)
    }
}

/// What the runner told an agent it started: its project and its name.
/// For whom this program works. A worker from before 3.0.2 that is still running does not say it to the agents it
/// starts, then the Hub looks itself.
pub fn asked_by() -> Option<String> {
    wake_env("SKEIN_ASKED_BY").or_else(|| wake_env("SKEIN_RUNNER_CHILD").is_none().then(|| "self".to_string()))
}

pub fn wake_env(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|s| !s.trim().is_empty())
}

pub fn detect_project_slug_from_cwd() -> Option<String> {
    let mut cmd = std::process::Command::new("git");
    cmd.args(["rev-parse", "--show-toplevel"]);
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(&mut cmd, 0x0800_0000);
    if let Ok(out) = cmd.output() {
        if out.status.success() {
            let root = String::from_utf8_lossy(&out.stdout).trim().to_string();
            if let Some(name) = Path::new(&root).file_name().and_then(|s| s.to_str()) {
                return Some(sanitize_slug(name));
            }
        }
    }
    std::env::current_dir()
        .ok()
        .and_then(|p| p.file_name().map(|s| sanitize_slug(&s.to_string_lossy())))
}

pub fn sanitize_slug(raw: &str) -> String {
    let s: String = raw
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect();
    let trimmed = s.trim_matches('-').to_string();
    if trimmed.is_empty() {
        "default".to_string()
    } else {
        trimmed
    }
}

pub fn require_str<'a>(v: &'a Value, key: &str) -> Result<&'a str> {
    v.get(key)
        .and_then(|x| x.as_str())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| anyhow!("missing required field '{key}'"))
}
