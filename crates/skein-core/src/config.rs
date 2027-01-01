use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

use crate::{DEFAULT_MAX_FILE_BYTES, DEFAULT_SCRATCH_MAX_BYTES, MIN_MAX_FILE_BYTES, MIN_SCRATCH_MAX_BYTES};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum WireTier {
    T0,
    #[default]
    T1,
    T2,
    T3,
}

impl WireTier {
    pub fn max_chars(self) -> usize {
        match self {
            Self::T0 => 80,
            Self::T1 => 280,
            Self::T2 => 800,
            Self::T3 => 8000,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::T0 => "SIGIL",
            Self::T1 => "TERSE",
            Self::T2 => "COMPACT",
            Self::T3 => "FULL",
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::T0 => "T0",
            Self::T1 => "T1",
            Self::T2 => "T2",
            Self::T3 => "T3",
        }
    }

    pub fn parse_str(s: &str) -> Result<Self> {
        match s.trim().to_ascii_uppercase().as_str() {
            "T0" | "SIGIL" => Ok(Self::T0),
            "T1" | "TERSE" => Ok(Self::T1),
            "T2" | "COMPACT" => Ok(Self::T2),
            "T3" | "FULL" => Ok(Self::T3),
            other => bail!("invalid wire tier '{other}'; expected T0, T1, T2, or T3"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SecurityMode {
    Open,
    #[default]
    Strict,
}

impl SecurityMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Open => "open",
            Self::Strict => "strict",
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct SkeinConfig {
    pub hub: HubConfig,
    pub wire: WireConfig,
    pub scratch: ScratchConfig,
    pub memory: MemoryConfig,
    pub security: SecurityConfig,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct HubConfig {
    pub http_addr: String,
    pub nats_url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nats_token: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nats_token_file: Option<String>,
    pub manage_local_nats: bool,
    pub data_dir: String,
    pub web_dir: Option<String>,
    /// Default idle lifetime (hours) for an open agent conversation before it ends (0 = never).
    #[serde(default = "default_conversation_idle_hours")]
    pub conversation_idle_hours: u32,
}

fn default_conversation_idle_hours() -> u32 {
    8
}

impl Default for HubConfig {
    fn default() -> Self {
        Self {
            http_addr: "0.0.0.0:8787".to_string(),
            nats_url: "nats://127.0.0.1:4222".to_string(),
            nats_token: None,
            nats_token_file: None,
            manage_local_nats: true,
            data_dir: "~/.skein/hub".to_string(),
            web_dir: None,
            conversation_idle_hours: 8,
        }
    }
}

impl HubConfig {
    /// Resolves the configured NATS authentication token from env, config, or token file.
    pub fn resolve_nats_token(&self) -> Option<String> {
        if let Ok(v) = std::env::var("SKEIN_NATS_TOKEN") {
            let t = v.trim();
            if !t.is_empty() {
                return Some(t.to_string());
            }
        }
        if let Some(v) = &self.nats_token {
            let t = v.trim();
            if !t.is_empty() {
                return Some(t.to_string());
            }
        }
        let file = std::env::var("SKEIN_NATS_TOKEN_FILE")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .or_else(|| self.nats_token_file.clone());
        if let Some(path) = file {
            if let Ok(raw) = std::fs::read_to_string(expand_tilde(&path)) {
                let t = raw.trim();
                if !t.is_empty() {
                    return Some(t.to_string());
                }
            }
        }
        None
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct WireConfig {
    pub default_tier: WireTier,
    pub auto_spill: bool,
    pub max_msgs_per_5min: u32,
    pub max_tokens_per_hour: u64,
    pub cooldown_secs: u64,
}

impl Default for WireConfig {
    fn default() -> Self {
        Self {
            default_tier: WireTier::T1,
            auto_spill: true,
            max_msgs_per_5min: 15,
            max_tokens_per_hour: 2500,
            cooldown_secs: 60,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ScratchConfig {
    pub dir: Option<String>,
    pub max_size: String,
    /// The largest single file. The Hub needs about this much memory while such a file moves.
    pub max_file_size: String,
    pub default_ttl_secs: u64,
    pub compression: String,
}

impl Default for ScratchConfig {
    fn default() -> Self {
        Self {
            dir: None,
            max_size: "2GiB".to_string(),
            max_file_size: "100MB".to_string(),
            default_ttl_secs: 259_200, // 72h
            compression: "zstd".to_string(),
        }
    }
}

impl ScratchConfig {
    pub fn max_bytes(&self) -> Result<u64> {
        let bytes = parse_byte_size(&self.max_size)?;
        if bytes < MIN_SCRATCH_MAX_BYTES {
            bail!(
                "scratch.max_size ({bytes} bytes) is below minimum floor ({MIN_SCRATCH_MAX_BYTES} bytes / 256MiB)"
            );
        }
        Ok(bytes)
    }

    pub fn max_bytes_clamped(&self) -> u64 {
        parse_byte_size(&self.max_size)
            .unwrap_or(DEFAULT_SCRATCH_MAX_BYTES)
            .max(MIN_SCRATCH_MAX_BYTES)
    }

    pub fn max_file_bytes(&self) -> u64 {
        parse_byte_size(&self.max_file_size).unwrap_or(DEFAULT_MAX_FILE_BYTES).max(MIN_MAX_FILE_BYTES)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct MemoryConfig {
    pub provider: String, // ollama | lmstudio | openai | gemini | anthropic | openrouter | opencode | computer | deterministic
    pub base_url: String,
    pub model: String,
    /// The worker whose computer writes the notes, for the provider `computer`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub computer: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_key_env: Option<String>,
    pub reasoning_effort: String, // off | low | medium | high
    pub disable_thinking: bool,
    pub temperature: f32,
    pub num_ctx: u32,
    pub enable_vectors: bool,
    pub embedding_model: String,
    pub ignore_tools: Vec<String>,
    pub ignore_globs: Vec<String>,
    pub daily_token_cap: u64,
}

impl Default for MemoryConfig {
    fn default() -> Self {
        Self {
            provider: "ollama".to_string(),
            base_url: "http://127.0.0.1:11434".to_string(),
            model: "qwen3:4b".to_string(),
            computer: None,
            api_key_env: None,
            reasoning_effort: "off".to_string(),
            disable_thinking: true,
            temperature: 0.1,
            num_ctx: 8192,
            enable_vectors: false,
            embedding_model: "nomic-embed-text".to_string(),
            ignore_tools: vec!["pwd".to_string(), "ls".to_string()],
            ignore_globs: vec![
                ".env".to_string(),
                ".env.*".to_string(),
                "*.pem".to_string(),
                "*.key".to_string(),
                "id_rsa*".to_string(),
            ],
            daily_token_cap: 250_000,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct SecurityConfig {
    pub mode: SecurityMode,
    pub api_key_header: String,
    pub device_fp_header: String,
    pub require_hmac: bool,
    pub hmac_window_secs: u64,
    pub audit_jsonl: bool,
}

impl Default for SecurityConfig {
    fn default() -> Self {
        Self {
            mode: SecurityMode::Strict,
            api_key_header: "X-Skein-Key".to_string(),
            device_fp_header: "X-Device-FP".to_string(),
            require_hmac: false,
            hmac_window_secs: 60,
            audit_jsonl: false,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ClientConfig {
    pub hub_url: String,
    pub nats_url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nats_token: Option<String>,
    pub agent_name: String,
    pub agent_runtime: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub computer_name: Option<String>,
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub agent_display_names: std::collections::BTreeMap<String, String>,
    pub default_project: Option<String>,
    pub default_sprint: String,
    pub api_key: Option<String>,
    pub invite_token: Option<String>,
    /// This Hub belongs to someone else and we have an account on it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub is_member: bool,
    /// What a member is called in a wake (`user:<id>`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner_key: Option<String>,
    pub device_fp: Option<String>,
    pub nkey_seed_path: Option<String>,
    pub mcp_stats_footer: bool,
}

impl Default for ClientConfig {
    fn default() -> Self {
        Self {
            hub_url: "http://127.0.0.1:8787".to_string(),
            nats_url: "nats://127.0.0.1:4222".to_string(),
            nats_token: None,
            agent_name: "agent".to_string(),
            agent_runtime: "cli".to_string(),
            computer_name: None,
            agent_display_names: std::collections::BTreeMap::new(),
            default_project: None,
            default_sprint: "s1".to_string(),
            api_key: None,
            invite_token: None,
            is_member: false,
            owner_key: None,
            device_fp: None,
            nkey_seed_path: None,
            mcp_stats_footer: false,
        }
    }
}

impl SkeinConfig {
    pub fn load_or_default(path: Option<&Path>) -> Result<Self> {
        let mut cfg = if let Some(p) = path {
            if p.exists() {
                let raw = std::fs::read_to_string(p)
                    .with_context(|| format!("reading config {}", p.display()))?;
                toml::from_str(&raw).with_context(|| format!("parsing config {}", p.display()))?
            } else {
                Self::default()
            }
        } else {
            let default_path = default_config_path();
            if default_path.exists() {
                let raw = std::fs::read_to_string(&default_path)?;
                toml::from_str(&raw)?
            } else {
                Self::default()
            }
        };
        cfg.apply_env_overrides();
        Ok(cfg)
    }

    pub fn apply_env_overrides(&mut self) {
        if let Ok(v) = std::env::var("SKEIN_HTTP_ADDR") {
            self.hub.http_addr = v;
        }
        if let Ok(v) = std::env::var("SKEIN_NATS_URL") {
            self.hub.nats_url = v;
        }
        if let Ok(v) = std::env::var("SKEIN_NATS_TOKEN") {
            if !v.trim().is_empty() {
                self.hub.nats_token = Some(v.trim().to_string());
            }
        }
        if let Ok(v) = std::env::var("SKEIN_NATS_TOKEN_FILE") {
            if !v.trim().is_empty() {
                self.hub.nats_token_file = Some(v.trim().to_string());
            }
        }
        if let Ok(v) = std::env::var("SKEIN_DATA_DIR") {
            self.hub.data_dir = v;
        }
        if let Ok(v) = std::env::var("SKEIN_WEB_DIR") {
            self.hub.web_dir = Some(v);
        }
        if let Ok(v) = std::env::var("SKEIN_SCRATCH_DIR") {
            self.scratch.dir = Some(v);
        }
        if let Ok(v) = std::env::var("SKEIN_SCRATCH_MAX_SIZE") {
            self.scratch.max_size = v;
        }
        if let Ok(v) = std::env::var("SKEIN_SCRATCH_MAX_FILE_SIZE") {
            self.scratch.max_file_size = v;
        }
        if let Ok(v) = std::env::var("SKEIN_SCRATCH_TTL_SECS") {
            if let Ok(secs) = v.parse() {
                self.scratch.default_ttl_secs = secs;
            }
        }
        if let Ok(v) = std::env::var("SKEIN_WIRE_TIER") {
            if let Ok(t) = WireTier::parse_str(&v) {
                self.wire.default_tier = t;
            }
        }
        if let Ok(v) = std::env::var("SKEIN_AUTO_SPILL") {
            self.wire.auto_spill = matches!(v.to_ascii_lowercase().as_str(), "1" | "true" | "yes");
        }
        if let Ok(v) = std::env::var("SKEIN_SECURITY_MODE") {
            match v.to_ascii_lowercase().as_str() {
                "strict" => self.security.mode = SecurityMode::Strict,
                "open" => self.security.mode = SecurityMode::Open,
                _ => {}
            }
        }
        if let Ok(v) = std::env::var("SKEIN_MEMORY_PROVIDER") {
            self.memory.provider = v;
        }
        if let Ok(v) = std::env::var("SKEIN_MEMORY_BASE_URL") {
            self.memory.base_url = v;
        }
        if let Ok(v) = std::env::var("SKEIN_MEMORY_MODEL") {
            self.memory.model = v;
        }
        if let Ok(v) = std::env::var("SKEIN_MEMORY_EFFORT") {
            self.memory.reasoning_effort = normalize_reasoning_effort(&v);
            self.memory.disable_thinking = self.memory.reasoning_effort == "off";
        }
    }

    pub fn resolved_data_dir(&self) -> PathBuf {
        resolve_data_dir_with(
            &self.hub.data_dir,
            std::env::var("SKEIN_DATA_DIR").ok().as_deref(),
            std::env::var("SKEIN_HOME").ok().as_deref(),
        )
    }

    pub fn resolved_scratch_dir(&self) -> PathBuf {
        match &self.scratch.dir {
            Some(d) if !d.trim().is_empty() => expand_tilde(d),
            _ => self.resolved_data_dir().join("scratch"),
        }
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let body = toml::to_string_pretty(self)?;
        std::fs::write(path, body)?;
        Ok(())
    }
}

impl ClientConfig {
    /// Who this computer belongs to, as a wake names them. `None`: a member who connected it before 3.0.2.
    pub fn belongs_to(&self) -> Option<&str> {
        if self.is_member { self.owner_key.as_deref() } else { Some("host") }
    }

    pub fn load_or_default() -> Self {
        Self::load_from(&hub_home_dir())
    }

    pub fn load_from(hub_dir: &Path) -> Self {
        if let Ok(raw) = std::fs::read_to_string(hub_dir.join("client.toml")) {
            if let Ok(cfg) = toml::from_str::<Self>(&raw) {
                return cfg;
            }
        }
        Self::default()
    }

    pub fn save(&self) -> Result<PathBuf> {
        self.save_to(&hub_home_dir())
    }

    pub fn save_to(&self, hub_dir: &Path) -> Result<PathBuf> {
        let p = hub_dir.join("client.toml");
        crate::auth::private_dir(hub_dir)?;
        std::fs::write(&p, toml::to_string_pretty(self)?)?;
        crate::auth::enforce_owner_only_perms(&p);
        Ok(p)
    }
}

pub fn skein_home_dir() -> PathBuf {
    if let Ok(v) = std::env::var("SKEIN_HOME") {
        return expand_tilde(&v);
    }
    dirs::home_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join(".skein")
}

pub fn default_config_path() -> PathBuf {
    skein_home_dir().join("config.toml")
}

/// Address, key and allowed folders of the Hub in use. The first Hub of a computer keeps them in the
/// home folder itself, every further one in `hubs/<name>`. The file `active-hub` names the one in use.
pub fn hub_home_dir() -> PathBuf {
    // Woken agents stay with the Hub that woke them, also when someone switches meanwhile.
    match std::env::var_os("SKEIN_HUB_DIR").filter(|d| !d.is_empty()) {
        Some(dir) => PathBuf::from(dir),
        None => hub_dir(&active_hub()),
    }
}

/// Empty for the first Hub.
pub fn active_hub() -> String {
    std::fs::read_to_string(skein_home_dir().join("active-hub"))
        .map(|s| s.trim().to_string())
        .ok()
        .filter(|s| is_hub_name(s))
        .unwrap_or_default()
}

pub fn hub_dir(name: &str) -> PathBuf {
    if name.is_empty() {
        skein_home_dir()
    } else {
        skein_home_dir().join("hubs").join(name)
    }
}

/// It becomes a folder name, so it must not lead anywhere else.
pub fn is_hub_name(s: &str) -> bool {
    s.starts_with(|c: char| c.is_ascii_alphanumeric())
        && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-')
}

pub fn expand_tilde(raw: &str) -> PathBuf {
    if let Some(rest) = raw.strip_prefix("~/") {
        if let Some(home) = dirs::home_dir() {
            return home.join(rest);
        }
    } else if raw == "~" {
        if let Some(home) = dirs::home_dir() {
            return home;
        }
    }
    PathBuf::from(raw)
}

fn resolve_data_dir_with(
    configured: &str,
    env_data_dir: Option<&str>,
    env_skein_home: Option<&str>,
) -> PathBuf {
    let explicit_data = env_data_dir.is_some_and(|v| !v.trim().is_empty());
    if configured == "~/.skein/hub" && !explicit_data {
        if let Some(home) = env_skein_home.map(str::trim).filter(|v| !v.is_empty()) {
            return expand_tilde(home).join("hub");
        }
    }
    expand_tilde(configured)
}

/// Parses human-friendly byte strings such as `2GiB`, `25GB`, `512MiB`, `256MB`, or raw bytes.
pub fn parse_byte_size(input: &str) -> Result<u64> {
    let s = input.trim();
    if s.is_empty() {
        bail!("empty byte size");
    }
    let split = s
        .find(|c: char| !c.is_ascii_digit() && c != '.')
        .unwrap_or(s.len());
    let (num_part, unit_part) = s.split_at(split);
    let val: f64 = num_part
        .trim()
        .parse()
        .with_context(|| format!("invalid number in byte size '{input}'"))?;
    if !val.is_finite() || val < 0.0 {
        bail!("byte size must be non-negative: '{input}'");
    }
    let mult: f64 = match unit_part.trim().to_ascii_lowercase().as_str() {
        "" | "b" => 1.0,
        "k" | "kb" => 1_000.0,
        "ki" | "kib" => 1024.0,
        "m" | "mb" => 1_000_000.0,
        "mi" | "mib" => 1024.0 * 1024.0,
        "g" | "gb" => 1_000_000_000.0,
        "gi" | "gib" => 1024.0 * 1024.0 * 1024.0,
        "t" | "tb" => 1_000_000_000_000.0,
        "ti" | "tib" => 1024.0 * 1024.0 * 1024.0 * 1024.0,
        other => bail!("unknown byte unit '{other}' in '{input}'"),
    };
    Ok((val * mult).round() as u64)
}

pub fn format_bytes_human(bytes: u64) -> String {
    const GIB: f64 = 1024.0 * 1024.0 * 1024.0;
    const MIB: f64 = 1024.0 * 1024.0;
    const KIB: f64 = 1024.0;
    let b = bytes as f64;
    if b >= GIB {
        format!("{:.2} GiB", b / GIB)
    } else if b >= MIB {
        format!("{:.1} MiB", b / MIB)
    } else if b >= KIB {
        format!("{:.1} KiB", b / KIB)
    } else {
        format!("{bytes} B")
    }
}

/// What people read when a file is too large. The Hub, the command line and the page all say the same.
pub fn file_too_large(bytes: Option<u64>, limit: u64) -> String {
    let mb = |tenths: u64| match tenths % 10 {
        0 => format!("{} MB", tenths / 10),
        t => format!("{}.{t} MB", tenths / 10),
    };
    let limit = mb(limit / 100_000);
    match bytes {
        Some(b) => format!("This file is {}. This Skein takes files up to {limit}.", mb(b.div_ceil(100_000))),
        None => format!("This file is too large. This Skein takes files up to {limit}."),
    }
}

pub fn normalize_reasoning_effort(raw: &str) -> String {
    match raw.trim().to_ascii_lowercase().as_str() {
        "low" => "low".to_string(),
        "medium" | "med" => "medium".to_string(),
        "high" => "high".to_string(),
        _ => "off".to_string(),
    }
}

/// The models that the setup and the Settings page offer. The first one is the suggestion: small and cheap,
/// because a note is short.
pub fn byom_provider_presets() -> serde_json::Value {
    serde_json::json!({
        "gemini": {
            "default_base_url": "https://generativelanguage.googleapis.com",
            "models": ["gemini-2.5-flash-lite", "gemini-3.5-flash-lite"],
            "supports_effort": true,
            "requires_api_key": true
        },
        "ollama": {
            "default_base_url": "http://host.docker.internal:11434",
            "models": ["gemma4:e2b", "qwen3:4b", "qwen3.5:4b", "qwen2.5-coder:7b", "qwen3:8b", "qwen3:1.7b"],
            "supports_effort": true,
            "requires_api_key": false
        },
        "lmstudio": {
            "default_base_url": "http://127.0.0.1:1234/v1",
            "models": ["qwen2.5-coder-7b-instruct", "qwen3-4b"],
            "supports_effort": true,
            "requires_api_key": false
        },
        "openai": {
            "default_base_url": "https://api.openai.com/v1",
            "models": ["gpt-6-luna", "gpt-4o-mini"],
            "supports_effort": true,
            "requires_api_key": true
        },
        "anthropic": {
            "default_base_url": "https://api.anthropic.com",
            "models": ["claude-haiku-5-5", "claude-sonnet-5-6"],
            "supports_effort": true,
            "requires_api_key": true
        },
        "openrouter": {
            "default_base_url": "https://openrouter.ai/api/v1",
            "models": ["anthropic/claude-haiku-5.5", "openai/gpt-6-luna", "google/gemini-2.5-flash-lite", "z-ai/glm-5.3-flash"],
            "supports_effort": true,
            "requires_api_key": true
        },
        "opencode": {
            "default_base_url": "https://opencode.ai/inference/openai/v1",
            "models": ["glm-5.3-flash", "deepseek-v4.1-flash"],
            "supports_effort": true,
            "requires_api_key": true
        },
        "computer": {
            "default_base_url": "",
            "models": [],
            "supports_effort": false,
            "requires_api_key": false
        },
        "deterministic": {
            "default_base_url": "",
            "models": ["none"],
            "supports_effort": false,
            "requires_api_key": false
        }
    })
}

/// Default JetStream `max_file_store` ceiling (dedicated strictly to streams & KV; decoupled from Scratch Pool).
pub fn jetstream_file_store_bytes() -> u64 {
    6 * 1024 * 1024 * 1024 // 6 GiB
}

/// What was changed on the Settings page. It counts more than the config file and the environment, so a
/// restart keeps it.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct SavedSettings {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub conversation_idle_hours: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scratch_max_bytes: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scratch_ttl_secs: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub wire: Option<WireConfig>,
    /// The owner of a new Hub still has to say who writes the memory.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub choose_memory: bool,
    /// The owner of a new Hub still has to connect a computer, or say no.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub choose_computer: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn byte_size_parsing_handles_binary_and_decimal() {
        assert_eq!(parse_byte_size("2GiB").unwrap(), 2 * 1024 * 1024 * 1024);
        assert_eq!(parse_byte_size("256MiB").unwrap(), 256 * 1024 * 1024);
        assert_eq!(parse_byte_size("25GB").unwrap(), 25_000_000_000);
        assert_eq!(parse_byte_size("1.5GiB").unwrap(), 1_610_612_736);
        assert!(parse_byte_size("invalid").is_err());
    }

    #[test]
    fn too_large_names_both_sizes() {
        assert_eq!(file_too_large(Some(130_000_000), 100_000_000), "This file is 130 MB. This Skein takes files up to 100 MB.");
        assert_eq!(file_too_large(Some(100_000_001), 100_000_000), "This file is 100.1 MB. This Skein takes files up to 100 MB.");
        assert_eq!(file_too_large(None, 2_500_000), "This file is too large. This Skein takes files up to 2.5 MB.");
    }

    #[test]
    fn scratch_floor_enforced() {
        let mut sc = ScratchConfig::default();
        assert_eq!(sc.max_bytes().unwrap(), DEFAULT_SCRATCH_MAX_BYTES);
        sc.max_size = "100MiB".to_string();
        assert!(sc.max_bytes().is_err());
        assert_eq!(sc.max_bytes_clamped(), MIN_SCRATCH_MAX_BYTES);
    }

    #[test]
    fn resolved_data_dir_respects_skein_home_without_breaking_default() {
        // Without SKEIN_HOME, existing Hubs keep resolving ~/.skein/hub identically.
        assert_eq!(
            resolve_data_dir_with("~/.skein/hub", None, None),
            expand_tilde("~/.skein/hub")
        );
        // With SKEIN_HOME and default data_dir, Hub data lives under $SKEIN_HOME/hub.
        assert_eq!(
            resolve_data_dir_with("~/.skein/hub", None, Some("/tmp/skein-test")),
            PathBuf::from("/tmp/skein-test").join("hub")
        );
        // Explicit SKEIN_DATA_DIR or non-default config.toml data_dir always wins.
        assert_eq!(
            resolve_data_dir_with("~/.skein/hub", Some("~/.skein/hub"), Some("/tmp/skein-test")),
            expand_tilde("~/.skein/hub")
        );
        assert_eq!(
            resolve_data_dir_with("/srv/skein-data", None, Some("/tmp/skein-test")),
            PathBuf::from("/srv/skein-data")
        );
    }
}
