//! Outbound `skein runner` Remote-Wake Daemon (ZERO inbound SSH required!).
//! Connects outbound to Skein Hub over NATS (with automatic HTTP heartbeat pickup fallback),
//! enforces a strict local `~/.skein/runner.toml` allowlist of project folders & agent binaries,
//! verifies per-runner HMAC-signed wake & stop frames, runs every agent inside its own OS process
//! group with a 15-minute silence watchdog (no fixed 10-minute wall-clock cap), serializes turns
//! one writer at a time per conversation, and keeps Claude & Antigravity `agy` warm over
//! `stream-json` for 1 hour after an answer (or while background tasks remain running),
//! and streams sanitized Rule 8 "Show work" steps (`thinking`/`tool`/`text`, never tool outputs!).

use anyhow::{Context, Result};
use chrono::Utc;
use futures::StreamExt;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::{mpsc, watch, Mutex, Semaphore};

use skein_core::config::{expand_tilde, hub_home_dir, skein_home_dir, ClientConfig};
use skein_core::guardrails::redact_sensitive;
use skein_core::security::{
    compute_device_fingerprint, verify_runner_command, verify_wake_frame, WAKE_MAX_AGE_SECS,
};
use skein_core::skills::{build_agent_id, canonical_runtime, local_computer_slug};
use skein_core::types::{
    ComputerProjectInfo, PostWakeActivityRequest, RunnerCommand, RunnerConversationStatusRequest,
    RunnerHeartbeatRequest, SignedRunnerCommand, SignedWakeFrame, UpdateWakeStatusRequest,
    WakeActivityStep, WakeRequest, LAST_SESSION,
};

use crate::client::SkeinClient;
use crate::memory_run::{self, MemoryTool};
use crate::service::{self, WorkerAgent, WorkerState};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RunnerConfigFile {
    pub runner: RunnerConfig,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct RunnerConfig {
    pub runner_id: String,
    pub name: String,
    pub hub_url: String,
    pub nats_url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nats_token: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wake_key_file: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wake_key: Option<String>,
    pub max_concurrent_wakes: usize,
    /// Legacy alias kept for backward compatibility with older `runner.toml` files.
    pub wake_timeout_secs: u64,
    /// Rule 5 (Draft 5): silence/inactivity timeout in seconds (default 900 = 15 minutes).
    /// Resets on every stdout/stderr line, so long active jobs finish cleanly.
    pub inactivity_timeout_secs: u64,
    /// Rule 2 (Draft 5): warm idle retention after an answer when no background task runs (default 3600 = 1 hour).
    pub warm_idle_secs: u64,
    pub allow_gui_notify: bool,
    /// What writes the memory notes of this Hub here. Decided on this computer only, never by the Hub.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory: Option<MemoryTool>,
    /// Folders whose new project folders are opened without asking, each with the project folders seen there so far.
    /// Those stay as they are: closed on purpose, or closed again later.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub auto_add: BTreeMap<String, Vec<String>>,
    pub projects: BTreeMap<String, AllowedProjectConfig>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AllowedProjectConfig {
    pub path: String,
    pub allowed_agents: Vec<String>,
    /// May agents woken from Skein change files here? Decided on this computer only, never by the Hub.
    #[serde(default)]
    pub can_edit: bool,
}

impl Default for RunnerConfig {
    fn default() -> Self {
        let host = std::env::var("COMPUTERNAME")
            .or_else(|_| std::env::var("HOSTNAME"))
            .unwrap_or_else(|_| "workstation".to_string());
        let fp = compute_device_fingerprint();
        Self {
            runner_id: format!("runner-{}", &fp[..fp.len().min(10)]),
            name: format!("{host}-Runner"),
            hub_url: "http://127.0.0.1:8787".to_string(),
            nats_url: "nats://127.0.0.1:4222".to_string(),
            nats_token: None,
            wake_key_file: None,
            wake_key: None,
            max_concurrent_wakes: 2,
            wake_timeout_secs: 900,
            inactivity_timeout_secs: 900,
            warm_idle_secs: 3600,
            allow_gui_notify: true,
            memory: None,
            auto_add: BTreeMap::new(),
            projects: BTreeMap::new(),
        }
    }
}

impl RunnerConfig {
    pub fn effective_inactivity_secs(&self) -> u64 {
        if self.inactivity_timeout_secs > 0 {
            self.inactivity_timeout_secs
        } else if self.wake_timeout_secs > 0 {
            self.wake_timeout_secs
        } else {
            900
        }
    }
}

pub fn default_runner_config_path() -> PathBuf {
    hub_home_dir().join("runner.toml")
}

pub fn default_runner_key_path() -> PathBuf {
    hub_home_dir().join("runner.key")
}

pub fn save_runner_key(path: &Path, key: &str) -> Result<()> {
    if let Some(p) = path.parent() {
        std::fs::create_dir_all(p)?;
    }
    std::fs::write(path, key.trim())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
    }
    Ok(())
}

pub fn load_runner_key(cfg: &RunnerConfig) -> Option<String> {
    if let Ok(v) = std::env::var("SKEIN_WAKE_KEY") {
        let t = v.trim();
        if !t.is_empty() {
            return Some(t.to_string());
        }
    }
    if let Some(v) = &cfg.wake_key {
        let t = v.trim();
        if !t.is_empty() {
            return Some(t.to_string());
        }
    }
    let path = cfg
        .wake_key_file
        .as_deref()
        .map(expand_tilde)
        .unwrap_or_else(default_runner_key_path);
    if let Ok(raw) = std::fs::read_to_string(&path) {
        let t = raw.trim();
        if !t.is_empty() {
            return Some(t.to_string());
        }
    }
    None
}

/// Provisions a per-runner wake signing key from the Hub (`POST /api/v1/admin/runners/{id}/key`)
/// and saves it locally with 0600 permissions.
pub async fn run_runner_enroll(config_path: Option<PathBuf>) -> Result<()> {
    refuse_for_woken_agents()?;
    let path = config_path.unwrap_or_else(default_runner_config_path);
    let mut cfg = load_runner_config(&path).with_context(|| {
        format!(
            "Skein Connect has no settings yet at {}. Run `skein runner init --project <slug>` first",
            path.display()
        )
    })?;
    let mut client = SkeinClient::load();
    client.cfg.hub_url = cfg.hub_url.clone();
    let fp = client.device_fp();
    let resp = client
        .post_json(
            &format!("/api/v1/admin/runners/{}/key", cfg.runner_id),
            &json!({ "name": cfg.name, "device_fp": fp }),
        )
        .await?;
    let wake_key = resp["wake_key"]
        .as_str()
        .filter(|s| !s.is_empty())
        .context("the answer of Skein has no wake_key")?;
    let key_path = cfg
        .wake_key_file
        .as_deref()
        .map(expand_tilde)
        .unwrap_or_else(default_runner_key_path);
    save_runner_key(&key_path, wake_key)?;
    cfg.wake_key_file = Some(key_path.display().to_string());
    if let Some(nt) = resp["nats_token"].as_str().filter(|s| !s.is_empty()) {
        cfg.nats_token = Some(nt.to_string());
    }
    save_runner_config(&path, &cfg)?;
    println!(
        "Skein Connect `{}` has its own wake signing key now.",
        cfg.runner_id
    );
    println!("  Key file : {}", key_path.display());
    Ok(())
}

/// Strictly authenticates an incoming serialized wake payload (NATS or HTTP).
/// Refuses unsigned, malformed, wrong-key, wrong-runner, or >60s old frames.
pub fn verify_incoming_wake_bytes(
    cfg: &RunnerConfig,
    wake_key: Option<&str>,
    raw: &[u8],
    now_epoch: i64,
) -> std::result::Result<SignedWakeFrame, String> {
    let key = wake_key
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "this computer has no wake key yet, so every wake is refused".to_string())?;
    let frame: SignedWakeFrame = serde_json::from_slice(raw)
        .map_err(|e| format!("unsigned or malformed wake frame (expected SignedWakeFrame): {e}"))?;
    verify_wake_frame(key, &cfg.runner_id, &frame, now_epoch, WAKE_MAX_AGE_SECS)
        .map_err(|e| e.to_string())?;
    Ok(frame)
}

/// Strictly authenticates an incoming Hub -> Runner control command (`stop` / `close_warm`).
pub fn verify_incoming_command_bytes(
    cfg: &RunnerConfig,
    wake_key: Option<&str>,
    raw: &[u8],
    now_epoch: i64,
) -> std::result::Result<SignedRunnerCommand, String> {
    let key = wake_key
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "this computer has no wake key yet, so the command is refused".to_string())?;
    let frame: SignedRunnerCommand = serde_json::from_slice(raw)
        .map_err(|e| format!("unsigned or malformed runner command: {e}"))?;
    verify_runner_command(key, &cfg.runner_id, &frame, now_epoch, WAKE_MAX_AGE_SECS)
        .map_err(|e| e.to_string())?;
    Ok(frame)
}

/// Retries briefly on Windows when concurrent reader/writer access to `runner.toml` hits transient
/// `ERROR_ACCESS_DENIED` (5) or `ERROR_SHARING_VIOLATION` (32).
fn retry_windows_io<T, F: FnMut() -> std::io::Result<T>>(mut op: F) -> std::io::Result<T> {
    #[cfg(windows)]
    {
        for attempt in 0..10u64 {
            match op() {
                Ok(v) => return Ok(v),
                Err(e)
                    if attempt < 9
                        && (e.kind() == std::io::ErrorKind::PermissionDenied
                            || e.raw_os_error() == Some(32)) =>
                {
                    std::thread::sleep(Duration::from_millis(10 * (attempt + 1)));
                }
                Err(e) => return Err(e),
            }
        }
        unreachable!()
    }
    #[cfg(not(windows))]
    {
        op()
    }
}

pub fn load_runner_config(path: &Path) -> Result<RunnerConfig> {
    let raw = retry_windows_io(|| std::fs::read_to_string(path))
        .with_context(|| format!("reading the settings of Skein Connect in {}", path.display()))?;
    let wrapper: RunnerConfigFile = toml::from_str(&raw)
        .with_context(|| format!("reading the settings of Skein Connect in {}: they are not valid", path.display()))?;
    Ok(wrapper.runner)
}

pub fn save_runner_config(path: &Path, cfg: &RunnerConfig) -> Result<()> {
    if let Some(p) = path.parent() {
        std::fs::create_dir_all(p)?;
    }
    let text = toml::to_string_pretty(&RunnerConfigFile {
        runner: cfg.clone(),
    })?;
    // In one step, because the worker reads it all the time.
    let new = path.with_extension(format!("toml.{}", std::process::id()));
    std::fs::write(&new, text)?;
    skein_core::auth::enforce_owner_only_perms(&new);
    retry_windows_io(|| std::fs::rename(&new, path)).inspect_err(|_| _ = std::fs::remove_file(&new))?;
    Ok(())
}

/// Detects which supported agent CLIs are currently installed on `PATH`.
/// Checks `.exe` and `.cmd` shims on Windows so npm-installed tools (`codex`, `opencode`, `gemini`) are found too.
pub fn detect_installed_agents() -> Vec<String> {
    let dirs: Vec<PathBuf> = std::env::var_os("PATH")
        .map(|p| std::env::split_paths(&p).collect())
        .unwrap_or_default();
    detect_installed_agents_in_paths(&dirs)
}

fn detect_installed_agents_in_paths(dirs: &[PathBuf]) -> Vec<String> {
    const PROBES: &[(&str, &str)] = &[
        ("claude", "claude"),
        ("agy", "gemini"),
        ("gemini", "gemini"),
        ("codex", "codex"),
        ("opencode", "opencode"),
        ("grok", "cursor"),
        ("cursor-agent", "cursor"),
    ];
    let exts: &[&str] = if cfg!(windows) {
        &[".exe", ".cmd", ".bat", ""]
    } else {
        &[""]
    };
    let mut found = Vec::new();
    for (bin, runtime) in PROBES {
        if found.iter().any(|r| r == runtime) {
            continue;
        }
        let present = dirs.iter().any(|dir| {
            exts.iter().any(|ext| dir.join(format!("{bin}{ext}")).is_file())
        });
        if present {
            found.push((*runtime).to_string());
        }
    }
    found
}

/// Initializes or updates `~/.skein/runner.toml` with the current (or given) project folder allowlist.
pub fn run_runner_init(
    config_path: Option<PathBuf>,
    project: String,
    project_path: Option<PathBuf>,
    agents: Vec<String>,
    name: Option<String>,
) -> Result<()> {
    refuse_for_woken_agents()?;
    let path = config_path.unwrap_or_else(default_runner_config_path);
    let client = SkeinClient::load();
    let mut cfg = if path.exists() {
        // Taken for empty, saving it again would lose the key and every folder.
        load_runner_config(&path)?
    } else {
        RunnerConfig {
            hub_url: client.cfg.hub_url.clone(),
            nats_url: client.cfg.nats_url.clone(),
            ..RunnerConfig::default()
        }
    };
    if let Some(n) = name {
        cfg.name = n;
    }
    let dir = project_path
        .or_else(|| std::env::current_dir().ok())
        .unwrap_or_else(|| PathBuf::from("."));
    if crate::discover::is_forbidden_project_root(&dir, dirs::home_dir().as_deref()) {
        anyhow::bail!("{} holds everything of yours, so it cannot be a project. Go into the folder of one project and run this again", dir.display());
    }
    let clean_agents: Vec<String> = if agents.is_empty() {
        detect_installed_agents()
    } else {
        agents.iter().map(|a| canonical_runtime(a)).collect()
    };
    let dir_s = dir.display().to_string();
    let can_edit = cfg.projects.get(&project).is_some_and(|p| p.can_edit && p.path == dir_s);
    cfg.projects.insert(
        project.clone(),
        AllowedProjectConfig {
            path: dir_s,
            allowed_agents: clean_agents.clone(),
            can_edit,
        },
    );
    save_runner_config(&path, &cfg)?;
    println!("Saved the allowlist of Skein Connect to {}", path.display());
    println!("  Runner ID : {}", cfg.runner_id);
    println!("  Skein     : {}", cfg.hub_url);
    println!(
        "  Allowlist : project `{}` -> {} (agents: {})",
        project,
        dir.display(),
        if clean_agents.is_empty() {
            "none detected".to_string()
        } else {
            clean_agents.join(", ")
        }
    );
    if !clean_agents.is_empty() {
        println!("  {}", skein_core::mem_save::SWITCH_HELP);
    }
    if clean_agents.is_empty() {
        println!("  No supported agent CLI was found on PATH. Install one and re-run `skein runner init --project {project}`, or pass `--agents`.");
    }
    if !can_edit {
        println!("  Woken agents can read these files, not change them. To allow it: `skein runner allow-edits {project}`");
    }
    println!("Turn Skein Connect on with: `skein runner on` (or run in this terminal: `skein runner start`)");
    Ok(())
}

/// Which Hub, which folders and what may change there is up to the person at this computer.
pub fn refuse_for_woken_agents() -> Result<()> {
    if std::env::var_os("SKEIN_WAKE_ID").is_some()
        || std::env::var_os("SKEIN_RUNNER_CHILD").is_some()
    {
        anyhow::bail!("a woken agent cannot change its own permissions");
    }
    Ok(())
}

/// `skein runner allow-edits <project> [--off]`
pub fn run_runner_allow_edits(config_path: Option<PathBuf>, project: &str, off: bool) -> Result<()> {
    refuse_for_woken_agents()?;
    let path = config_path.unwrap_or_else(default_runner_config_path);
    let mut cfg = load_runner_config(&path)?;
    let entry = cfg
        .projects
        .get_mut(project)
        .with_context(|| format!("project '{project}' is not in {}", path.display()))?;
    entry.can_edit = !off;
    let dir = entry.path.clone();
    save_runner_config(&path, &cfg)?;
    println!(
        "Agents you wake in `{project}` can {} files in {dir}. Counts from the next message.",
        if off { "read, but not change," } else { "now change" }
    );
    let client = skein_core::config::ClientConfig::load_or_default();
    if !off && client.belongs_to().is_none() {
        println!("{NOT_KNOWN_AS_YOURS}");
    }
    Ok(())
}

const NOT_KNOWN_AS_YOURS: &str = "This computer does not know yet that it is yours, so agents only read here, also when you ask. Get a new code in your Skein under Settings, Computers and run `skein login` once more.";

fn normalize_agent_family(raw: &str) -> String {
    let c = canonical_runtime(raw);
    if matches!(c.as_str(), "grok" | "grok-build" | "cursor-agent") {
        "cursor".to_string()
    } else {
        c
    }
}

/// Pure security validation against the local `runner.toml` allowlist.
/// Returns `Ok((project_dir, canonical_agent_family))` or `Err(rejection_reason)`.
pub fn validate_wake_against_allowlist(
    cfg: &RunnerConfig,
    wake: &WakeRequest,
) -> std::result::Result<(PathBuf, String), String> {
    let Some(entry) = cfg.projects.get(&wake.project) else {
        return Err(format!(
            "project '{}' is not in local runner.toml allowlist",
            wake.project
        ));
    };
    let dir = PathBuf::from(&entry.path);
    if !dir.is_dir() {
        return Err("the folder that was opened for this project is no longer on this computer".to_string());
    }

    let requested = if wake.target_agent.eq_ignore_ascii_case("all") {
        entry
            .allowed_agents
            .first()
            .map(|a| normalize_agent_family(a))
            .unwrap_or_else(|| "claude".to_string())
    } else {
        normalize_agent_family(&wake.target_agent)
    };

    let allowed = entry
        .allowed_agents
        .iter()
        .any(|a| a == "*" || normalize_agent_family(a) == requested);
    if !allowed {
        return Err(format!(
            "agent '{}' (family '{}') is not in allowed_agents {:?} for project '{}'",
            wake.target_agent, requested, entry.allowed_agents, wake.project
        ));
    }

    Ok((dir, requested))
}

// =========================================================================
// Process-Group Isolation, Warm `stream-json` Sessions & Rule 1-7 Execution
// =========================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StreamProtocol {
    Claude,
    Agy,
}

impl StreamProtocol {
    fn encode_user_line(self, prompt: &str) -> String {
        match self {
            Self::Claude => json!({
                "type": "user",
                "message": { "role": "user", "content": prompt }
            })
            .to_string(),
            Self::Agy => json!({
                "event": "user",
                "message": { "role": "user", "content": prompt }
            })
            .to_string(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct ConvKey {
    project: String,
    agent_id: String,
    owner_key: String,
}

#[derive(Debug, Clone)]
enum StreamSignal {
    Activity,
    TurnResult {
        text: String,
        session_id: Option<String>,
        is_error: bool,
        error_msg: Option<String>,
    },
    Exited {
        exit_ok: bool,
        exit_code: Option<i32>,
        plain_stdout: String,
        stderr: String,
        session_id: Option<String>,
    },
}

/// How long an agent may say nothing while one of its tools runs. Without a running tool the shorter limit of the
/// settings counts (`inactivity_timeout_secs`).
const QUIET_TOOL_SECS: u64 = 3 * 3600;

/// Rule 8 ("Show work"): tracks live thinking/tool/text steps for one wake, never capturing
/// tool outputs or file contents, and buffers changes for <= 1 req/s batched posting to Hub.
struct ActivityTracker {
    project: String,
    wake_id: String,
    project_dir: PathBuf,
    next_n: i64,
    tool_use_map: HashMap<String, i64>,
    agy_step_map: HashMap<i64, i64>,
    codex_item_map: HashMap<String, i64>,
    opencode_part_map: HashMap<String, i64>,
    all_steps: BTreeMap<i64, WakeActivityStep>,
    dirty: BTreeMap<i64, WakeActivityStep>,
}

impl ActivityTracker {
    fn new(project: String, wake_id: String, project_dir: PathBuf) -> Self {
        Self {
            project,
            wake_id,
            project_dir,
            next_n: 1,
            tool_use_map: HashMap::new(),
            agy_step_map: HashMap::new(),
            codex_item_map: HashMap::new(),
            opencode_part_map: HashMap::new(),
            all_steps: BTreeMap::new(),
            dirty: BTreeMap::new(),
        }
    }

    fn record_step(&mut self, n: i64, kind: &str, tool: Option<String>, text: String, done: bool) {
        let redacted = redact_sensitive(&text);
        let clean: String = if kind == "tool" {
            redacted
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
                .chars()
                .take(300)
                .collect()
        } else {
            redacted.trim().chars().take(600).collect()
        };
        let step = WakeActivityStep {
            n,
            kind: kind.to_string(),
            tool: tool.filter(|s| !s.trim().is_empty()),
            text: clean,
            done,
            at: Utc::now().to_rfc3339(),
        };
        self.all_steps.insert(n, step.clone());
        self.dirty.insert(n, step);
    }

    /// A tool was started and has not come back. Then silence is no sign that the agent is stuck: a build or a test run
    /// says nothing for a long time.
    fn tool_is_running(&self) -> bool {
        self.all_steps.values().any(|s| s.kind == "tool" && !s.done)
    }

    fn alloc_n(&mut self) -> i64 {
        let n = self.next_n;
        self.next_n += 1;
        n
    }

    fn relativize_path(&self, raw: &str) -> String {
        let p = Path::new(raw.trim());
        if let Ok(rel) = p.strip_prefix(&self.project_dir) {
            let s = rel.display().to_string();
            if !s.is_empty() {
                return s;
            }
        }
        if let (Ok(cp), Ok(cd)) = (p.canonicalize(), self.project_dir.canonicalize()) {
            if let Ok(rel) = cp.strip_prefix(&cd) {
                let s = rel.display().to_string();
                if !s.is_empty() {
                    return s;
                }
            }
        }
        raw.trim().to_string()
    }

    /// Produces a single-line <=300c summary of a tool call's target (relative path, command, or pattern).
    /// NEVER includes file contents, diffs, or tool return values.
    fn summarize_tool_input(&self, tool_name: &str, input: Option<&Value>) -> String {
        let Some(obj) = input.and_then(|v| v.as_object()) else {
            return String::new();
        };
        let lower = tool_name.to_ascii_lowercase();
        let str_field = |keys: &[&str]| -> Option<String> {
            for k in keys {
                if let Some(s) = obj.get(*k).and_then(|v| v.as_str()).map(str::trim).filter(|s| !s.is_empty()) {
                    return Some(s.to_string());
                }
            }
            None
        };
        if matches!(
            lower.as_str(),
            "read" | "edit" | "write" | "multiedit" | "notebookedit" | "view_file" | "write_to_file" | "replace_file_content" | "multi_replace_file_content" | "edit_file" | "read_file" | "list" | "ls" | "patch" | "apply_patch"
        ) {
            return str_field(&["file_path", "path", "TargetFile", "AbsolutePath", "Path"])
                .map(|p| self.relativize_path(&p))
                .unwrap_or_default();
        }
        if matches!(lower.as_str(), "bash" | "run_command" | "shell") {
            return str_field(&["command", "CommandLine", "cmd"]).unwrap_or_default();
        }
        if matches!(lower.as_str(), "webfetch" | "web_fetch") {
            return str_field(&["url", "Url"]).unwrap_or_default();
        }
        if matches!(lower.as_str(), "grep" | "glob" | "grep_search" | "find_by_name" | "websearch" | "search_web") {
            let pat = str_field(&["pattern", "query", "Query", "Pattern"]).unwrap_or_default();
            let path = str_field(&["path", "SearchPath", "SearchDirectory"])
                .map(|p| self.relativize_path(&p))
                .unwrap_or_default();
            return match (pat.is_empty(), path.is_empty()) {
                (false, false) => format!("{pat} in {path}"),
                (false, true) => pat,
                (true, false) => path,
                (true, true) => String::new(),
            };
        }
        if let Some(p) = str_field(&["file_path", "path", "Path", "url", "Url", "command", "CommandLine", "description"]) {
            if p.starts_with('/') || p.contains('\\') {
                return self.relativize_path(&p);
            }
            return p;
        }
        String::new()
    }

    fn ingest(&mut self, protocol: StreamProtocol, val: &Value) {
        match protocol {
            StreamProtocol::Claude => {
                let kind = val.get("type").and_then(|s| s.as_str()).unwrap_or("");
                if kind == "assistant" {
                    let Some(blocks) = val
                        .get("message")
                        .and_then(|m| m.get("content"))
                        .and_then(|c| c.as_array())
                    else {
                        return;
                    };
                    for blk in blocks {
                        let btype = blk.get("type").and_then(|s| s.as_str()).unwrap_or("");
                        match btype {
                            "thinking" => {
                                let txt = blk
                                    .get("thinking")
                                    .or_else(|| blk.get("text"))
                                    .and_then(|s| s.as_str())
                                    .unwrap_or("")
                                    .trim();
                                if !txt.is_empty() {
                                    let n = self.alloc_n();
                                    self.record_step(n, "thinking", None, txt.to_string(), true);
                                }
                            }
                            "tool_use" => {
                                let name = blk
                                    .get("name")
                                    .and_then(|s| s.as_str())
                                    .unwrap_or("Tool")
                                    .trim();
                                let summary = self.summarize_tool_input(name, blk.get("input"));
                                let n = self.alloc_n();
                                if let Some(tid) = blk.get("id").and_then(|s| s.as_str()) {
                                    self.tool_use_map.insert(tid.to_string(), n);
                                }
                                self.record_step(n, "tool", Some(name.to_string()), summary, false);
                            }
                            "text" => {
                                let txt = blk.get("text").and_then(|s| s.as_str()).unwrap_or("").trim();
                                if !txt.is_empty() {
                                    let n = self.alloc_n();
                                    self.record_step(n, "text", None, txt.to_string(), true);
                                }
                            }
                            _ => {}
                        }
                    }
                } else if kind == "user" {
                    // NEVER inspect `tool_result.content` (can hold file contents & secrets)!
                    // Only mark the matching `tool_use_id` step as done.
                    if let Some(blocks) = val
                        .get("message")
                        .and_then(|m| m.get("content"))
                        .and_then(|c| c.as_array())
                    {
                        for blk in blocks {
                            if blk.get("type").and_then(|s| s.as_str()) == Some("tool_result") {
                                if let Some(tid) = blk.get("tool_use_id").and_then(|s| s.as_str()) {
                                    if let Some(&n) = self.tool_use_map.get(tid) {
                                        if let Some(mut existing) = self.all_steps.get(&n).cloned() {
                                            existing.done = true;
                                            existing.at = Utc::now().to_rfc3339();
                                            self.all_steps.insert(n, existing.clone());
                                            self.dirty.insert(n, existing);
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
            StreamProtocol::Agy => {
                if val.get("event").and_then(|s| s.as_str()) != Some("step_update") {
                    return;
                }
                let Some(su) = val.get("step_update") else {
                    return;
                };
                let step_type = su.get("step_type").and_then(|s| s.as_str()).unwrap_or("");
                let state_s = su.get("state").and_then(|s| s.as_str()).unwrap_or("");
                let done = state_s.eq_ignore_ascii_case("DONE") || state_s.eq_ignore_ascii_case("ERROR");
                let idx = su.get("step_index").and_then(|x| x.as_i64()).unwrap_or(-1);

                if step_type.eq_ignore_ascii_case("tool") || step_type.contains("tool") {
                    let tool_name = su
                        .get("tool_name")
                        .or_else(|| su.get("tool"))
                        .or_else(|| su.get("name"))
                        .and_then(|s| s.as_str())
                        .unwrap_or("Tool")
                        .trim();
                    let summary = su
                        .get("tool_input")
                        .or_else(|| su.get("input"))
                        .or_else(|| su.get("arguments"))
                        .or_else(|| su.pointer("/tool_info/parameters"))
                        .map(|inp| self.summarize_tool_input(tool_name, Some(inp)))
                        .filter(|s| !s.is_empty())
                        .or_else(|| {
                            su.get("description")
                                .or_else(|| su.get("summary"))
                                .and_then(|s| s.as_str())
                                .map(str::to_string)
                        })
                        .unwrap_or_default();
                    let n = if idx >= 0 {
                        if let Some(&existing_n) = self.agy_step_map.get(&idx) {
                            existing_n
                        } else {
                            let new_n = self.alloc_n();
                            self.agy_step_map.insert(idx, new_n);
                            new_n
                        }
                    } else {
                        self.alloc_n()
                    };
                    self.record_step(n, "tool", Some(tool_name.to_string()), summary, done);
                } else {
                    let think_tok = su
                        .get("usage")
                        .and_then(|u| u.get("thinking_tokens"))
                        .and_then(|x| x.as_u64())
                        .unwrap_or(0);
                    if think_tok > 0 || step_type.eq_ignore_ascii_case("thinking") {
                        let key_idx = if idx >= 0 { idx + 100_000 } else { -1 };
                        let n = if key_idx >= 0 {
                            if let Some(&existing_n) = self.agy_step_map.get(&key_idx) {
                                existing_n
                            } else {
                                let new_n = self.alloc_n();
                                self.agy_step_map.insert(key_idx, new_n);
                                new_n
                            }
                        } else {
                            self.alloc_n()
                        };
                        self.record_step(n, "thinking", None, "Thinking".to_string(), done);
                    }
                }
            }
        }
    }

    fn ingest_codex(&mut self, val: &Value) {
        let ev_type = val.get("type").and_then(|s| s.as_str()).unwrap_or("");
        if !matches!(ev_type, "item.started" | "item.updated" | "item.completed") {
            return;
        }
        let Some(item) = val.get("item") else {
            return;
        };
        let item_type = item.get("type").and_then(|s| s.as_str()).unwrap_or("");
        let item_id = item.get("id").and_then(|s| s.as_str()).unwrap_or("").trim();
        let done = ev_type == "item.completed";
        let get_or_alloc = |this: &mut Self| -> i64 {
            if !item_id.is_empty() {
                if let Some(&existing) = this.codex_item_map.get(item_id) {
                    return existing;
                }
                let n = this.alloc_n();
                this.codex_item_map.insert(item_id.to_string(), n);
                n
            } else {
                this.alloc_n()
            }
        };

        match item_type {
            "reasoning" => {
                let txt = item
                    .get("text")
                    .and_then(|s| s.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                    .or_else(|| {
                        item.get("summary").and_then(|s| s.as_array()).map(|arr| {
                            arr.iter()
                                .filter_map(|el| {
                                    el.as_str()
                                        .or_else(|| el.get("text").and_then(|t| t.as_str()))
                                })
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                                .collect::<Vec<_>>()
                                .join(" ")
                        })
                    })
                    .unwrap_or_default();
                if !txt.is_empty() {
                    let n = get_or_alloc(self);
                    self.record_step(n, "thinking", None, txt, done);
                }
            }
            "agent_message" => {
                let txt = item
                    .get("text")
                    .and_then(|s| s.as_str())
                    .unwrap_or("")
                    .trim();
                if txt.is_empty() {
                    return;
                }
                let phase = item.get("phase").and_then(|s| s.as_str()).unwrap_or("");
                if phase == "commentary" {
                    let n = get_or_alloc(self);
                    self.record_step(n, "thinking", None, txt.to_string(), done);
                } else if done {
                    let n = get_or_alloc(self);
                    self.record_step(n, "text", None, txt.to_string(), true);
                }
            }
            "command_execution" => {
                // NEVER inspect `item.aggregated_output` (can hold file contents & secrets)!
                let cmd = item
                    .get("command")
                    .and_then(|s| s.as_str())
                    .unwrap_or("")
                    .trim()
                    .to_string();
                let n = get_or_alloc(self);
                self.record_step(n, "tool", Some("Shell".to_string()), cmd, done);
            }
            "file_change" => {
                // Only record relativized paths; never contents or diffs.
                let paths: Vec<String> = item
                    .get("changes")
                    .and_then(|c| c.as_array())
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|ch| ch.get("path").and_then(|p| p.as_str()))
                            .map(|p| self.relativize_path(p))
                            .filter(|s| !s.is_empty())
                            .collect()
                    })
                    .unwrap_or_default();
                let n = get_or_alloc(self);
                self.record_step(n, "tool", Some("Edit".to_string()), paths.join(", "), done);
            }
            "mcp_tool_call" => {
                // NEVER inspect `item.result` (can hold file contents & secrets)!
                let server = item.get("server").and_then(|s| s.as_str()).unwrap_or("").trim();
                let tool = item.get("tool").and_then(|s| s.as_str()).unwrap_or("Tool").trim();
                let label = if !server.is_empty() {
                    format!("{server}.{tool}")
                } else {
                    tool.to_string()
                };
                let args = item.get("arguments");
                let summary = args
                    .and_then(|a| a.get("title"))
                    .and_then(|s| s.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                    .unwrap_or_else(|| self.summarize_tool_input(tool, args));
                let n = get_or_alloc(self);
                self.record_step(n, "tool", Some(label), summary, done);
            }
            "web_search" => {
                let query = item
                    .get("query")
                    .and_then(|s| s.as_str())
                    .unwrap_or("")
                    .trim()
                    .to_string();
                let n = get_or_alloc(self);
                self.record_step(n, "tool", Some("WebSearch".to_string()), query, done);
            }
            _ => {}
        }
    }

    fn ingest_opencode(&mut self, val: &Value) {
        let ev_type = val.get("type").and_then(|s| s.as_str()).unwrap_or("");
        let Some(part) = val.get("part") else {
            return;
        };
        let part_key = part
            .get("id")
            .or_else(|| part.get("partID"))
            .or_else(|| part.get("callID"))
            .and_then(|s| s.as_str())
            .unwrap_or("")
            .trim();
        let get_or_alloc = |this: &mut Self| -> i64 {
            if !part_key.is_empty() {
                if let Some(&existing) = this.opencode_part_map.get(part_key) {
                    return existing;
                }
                let n = this.alloc_n();
                this.opencode_part_map.insert(part_key.to_string(), n);
                n
            } else {
                this.alloc_n()
            }
        };

        match ev_type {
            "reasoning" => {
                let txt = part.get("text").and_then(|s| s.as_str()).unwrap_or("").trim();
                if !txt.is_empty() {
                    let n = get_or_alloc(self);
                    self.record_step(n, "thinking", None, txt.to_string(), true);
                }
            }
            "tool_use" => {
                // NEVER inspect `part.state.output` or `part.state.metadata` (can hold file contents & secrets)!
                let tool = part
                    .get("tool")
                    .and_then(|s| s.as_str())
                    .unwrap_or("Tool")
                    .trim();
                let state = part.get("state");
                let status = state
                    .and_then(|s| s.get("status"))
                    .and_then(|s| s.as_str())
                    .unwrap_or("");
                let done = matches!(status, "completed" | "error" | "done");
                let summary = self.summarize_tool_input(tool, state.and_then(|s| s.get("input")));
                let n = get_or_alloc(self);
                self.record_step(n, "tool", Some(tool.to_string()), summary, done);
            }
            "text" => {
                let txt = part.get("text").and_then(|s| s.as_str()).unwrap_or("").trim();
                if !txt.is_empty() {
                    let n = get_or_alloc(self);
                    self.record_step(n, "text", None, txt.to_string(), true);
                }
            }
            _ => {}
        }
    }

    fn mark_all_done(&mut self) {
        let now = Utc::now().to_rfc3339();
        for (n, step) in self.all_steps.iter_mut() {
            if !step.done {
                step.done = true;
                step.at = now.clone();
                self.dirty.insert(*n, step.clone());
            }
        }
    }

    fn take_dirty(&mut self) -> Vec<WakeActivityStep> {
        std::mem::take(&mut self.dirty).into_values().collect()
    }
}

struct WarmShared {
    tool_session_id: Option<String>,
    running_tasks: Vec<String>,
    exited: bool,
    activity: Option<ActivityTracker>,
}

struct WarmSession {
    bin_name: String,
    can_edit: bool,
    protocol: StreamProtocol,
    conversation_id: String,
    pid: u32,
    stdin: tokio::process::ChildStdin,
    signals_rx: mpsc::UnboundedReceiver<StreamSignal>,
    shared: Arc<Mutex<WarmShared>>,
    last_finished: Instant,
    /// Kept alive so the OS doesn't lose the child handle; dropped/killed via `kill_process_group`.
    _child: Arc<Mutex<tokio::process::Child>>,
}

struct ActiveTurnHandle {
    pid: u32,
    cancel_tx: watch::Sender<bool>,
}

pub(crate) struct RunnerRuntime {
    pub(crate) cfg: Arc<RunnerConfig>,
    pub(crate) config_path: PathBuf,
    pub(crate) client: Arc<SkeinClient>,
    /// How many agents may work at the same time (`max_concurrent_wakes`).
    slots: Semaphore,
    seen_wakes: Mutex<HashSet<String>>,
    seen_cmds: Mutex<HashSet<String>>,
    /// Per-conversation FIFO serialization lock (Rule 4: one writer at a time per agent/project/owner).
    conv_locks: Mutex<HashMap<ConvKey, Arc<Mutex<()>>>>,
    /// Idle warm `stream-json` sessions kept alive for 10 min after an answer (or while background jobs run).
    warm_pool: Mutex<HashMap<ConvKey, WarmSession>>,
    /// Currently executing turn handles (used by Stop / End / Runner shutdown to kill process groups!).
    active_turns: Mutex<HashMap<ConvKey, ActiveTurnHandle>>,
    /// Tracked live process group PIDs for guaranteed cleanup on runner exit.
    live_pgids: Mutex<HashSet<u32>>,
    /// Where the key for this Hub is. The agents started here use the same one.
    hub_dir: PathBuf,
    /// Since when it runs. What was signed before that may have been carried out already.
    since: i64,
    /// Why the last check-in with the Hub failed. None: it worked.
    problem: std::sync::Mutex<Option<String>>,
}

impl RunnerRuntime {
    fn new(cfg: Arc<RunnerConfig>, config_path: PathBuf, hub_dir: PathBuf, client: Arc<SkeinClient>) -> Arc<Self> {
        Arc::new(Self {
            hub_dir,
            since: Utc::now().timestamp(),
            problem: std::sync::Mutex::new(Some("connecting".into())),
            slots: Semaphore::new(cfg.max_concurrent_wakes.max(1)),
            cfg,
            config_path,
            client,
            seen_wakes: Mutex::new(HashSet::new()),
            seen_cmds: Mutex::new(HashSet::new()),
            conv_locks: Mutex::new(HashMap::new()),
            warm_pool: Mutex::new(HashMap::new()),
            active_turns: Mutex::new(HashMap::new()),
            live_pgids: Mutex::new(HashSet::new()),
        })
    }

    async fn state(&self) -> WorkerState {
        let agent = |k: &ConvKey, working| WorkerAgent {
            project: k.project.clone(),
            agent: k.agent_id.split('@').next().unwrap_or_default().to_string(),
            working,
        };
        let mut agents: Vec<_> = self.active_turns.lock().await.keys().map(|k| agent(k, true)).collect();
        agents.extend(self.warm_pool.lock().await.keys().map(|k| agent(k, false)));
        // Several people can talk to the same agent. It counts once, as working if it works for anyone.
        agents.sort_by(|a, b| (&a.project, &a.agent, !a.working).cmp(&(&b.project, &b.agent, !b.working)));
        agents.dedup_by(|b, a| a.project == b.project && a.agent == b.agent);
        let problem = self.problem.lock().unwrap().clone();
        WorkerState {
            pid: std::process::id(),
            hub: self.cfg.hub_url.clone(),
            connected: problem.is_none(),
            problem,
            agents,
            updated_at: Utc::now().timestamp(),
        }
    }

    /// Whether the person this computer belongs to asked. On a guest's computer that is the guest, not the Hub's owner.
    fn asked_here(&self, key: &ConvKey) -> bool {
        self.client.cfg.belongs_to() == Some(key.owner_key.as_str())
    }

    /// Read from disk for every message and check-in, so a folder that was opened now counts without a restart.
    fn cfg_now(&self) -> RunnerConfig {
        load_runner_config(&self.config_path).unwrap_or_else(|_| (*self.cfg).clone())
    }

    /// Read from disk for every message, so `allow-edits --off` also counts for a program that is already open.
    /// Nobody else can ever make an agent change files on this computer.
    fn can_edit(&self, key: &ConvKey) -> bool {
        self.asked_here(key)
            && load_runner_config(&self.config_path)
                .is_ok_and(|c| c.projects.get(&key.project).is_some_and(|p| p.can_edit))
    }

    async fn conv_lock(&self, key: &ConvKey) -> Arc<Mutex<()>> {
        let mut guard = self.conv_locks.lock().await;
        guard
            .entry(key.clone())
            .or_insert_with(|| Arc::new(Mutex::new(())))
            .clone()
    }

    pub(crate) async fn register_pgid(&self, pid: u32) {
        if pid > 0 {
            self.live_pgids.lock().await.insert(pid);
        }
    }

    pub(crate) async fn unregister_pgid(&self, pid: u32) {
        self.live_pgids.lock().await.remove(&pid);
    }

    /// Stops any active turn and/or warm session for `(project, agent_id, owner_key)` by killing its process group.
    async fn stop_conversation(&self, key: &ConvKey) {
        if let Some(active) = self.active_turns.lock().await.remove(key) {
            let _ = active.cancel_tx.send(true);
            kill_process_group(active.pid);
            self.unregister_pgid(active.pid).await;
        }
        if let Some(ws) = self.warm_pool.lock().await.remove(key) {
            drop(ws.stdin);
            kill_process_group(ws.pid);
            self.unregister_pgid(ws.pid).await;
        }
    }

    /// Kills EVERY active agent & warm process group on runner shutdown (Rule 5).
    async fn shutdown_all(&self) {
        let active: Vec<ActiveTurnHandle> = self
            .active_turns
            .lock()
            .await
            .drain()
            .map(|(_, v)| v)
            .collect();
        for a in active {
            let _ = a.cancel_tx.send(true);
            kill_process_group_sync(a.pid);
        }
        let warm: Vec<WarmSession> = self
            .warm_pool
            .lock()
            .await
            .drain()
            .map(|(_, v)| v)
            .collect();
        for w in warm {
            drop(w.stdin);
            kill_process_group_sync(w.pid);
        }
        let leftover: Vec<u32> = self.live_pgids.lock().await.drain().collect();
        for pid in leftover {
            kill_process_group_sync(pid);
        }
    }

    async fn report_conversation_status(
        &self,
        key: &ConvKey,
        conversation_id: Option<String>,
        tool_session_id: Option<String>,
        state: &str,
        running: Vec<String>,
    ) {
        let req = RunnerConversationStatusRequest {
            runner_id: self.cfg.runner_id.clone(),
            project: key.project.clone(),
            agent_id: key.agent_id.clone(),
            owner_key: key.owner_key.clone(),
            conversation_id,
            tool_session_id,
            state: state.to_string(),
            running,
        };
        let _ = self
            .client
            .post_json(
                "/api/v1/runners/conversations/status",
                &serde_json::to_value(&req).unwrap_or(json!({})),
            )
            .await;
    }
}

#[cfg(unix)]
pub(crate) fn configure_process_group(cmd: &mut tokio::process::Command) {
    // Runs child in its own OS process group (pgid = child pid) so Stop / timeout / shutdown
    // cleanly ends the agent AND any background dev servers it started.
    cmd.process_group(0);
    no_programs_from_its_folder(cmd);
}

#[cfg(windows)]
pub(crate) fn configure_process_group(cmd: &mut tokio::process::Command) {
    // CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW so agents and memory tools never flash a console.
    cmd.creation_flags(0x0000_0200 | 0x0800_0000);
    no_programs_from_its_folder(cmd);
}

/// An agent starts in the project folder, where everybody in the project can put files. None of them may run in the
/// place of a program.
fn no_programs_from_its_folder(cmd: &mut tokio::process::Command) {
    if let Some(path) = std::env::var_os("PATH") {
        match absolute_only(&path) {
            Some(path) => cmd.env("PATH", path),
            None => cmd.env_remove("PATH"),
        };
    }
    // cmd.exe looks in the current folder first, and npm installs tools as `.cmd` files that call plain `node`.
    if cfg!(windows) {
        cmd.env("NoDefaultCurrentDirectoryInExePath", "1");
    }
}

/// An entry such as `.` or an empty one would mean the folder the agent starts in. So would a path without any entry.
fn absolute_only(path: &std::ffi::OsStr) -> Option<std::ffi::OsString> {
    std::env::join_paths(std::env::split_paths(path).filter(|dir| dir.is_absolute())).ok().filter(|p| !p.is_empty())
}

#[cfg(unix)]
pub(crate) fn kill_process_group(pid: u32) {
    extern "C" {
        fn kill(pid: i32, sig: i32) -> i32;
    }
    let pgid = pid as i32;
    if pgid <= 0 {
        return;
    }
    unsafe {
        let _ = kill(-pgid, 15); // SIGTERM to whole process group
    }
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(250)).await;
        unsafe {
            let _ = kill(-pgid, 9); // SIGKILL escalation for stubborn dev servers
        }
    });
}

#[cfg(unix)]
fn kill_process_group_sync(pid: u32) {
    extern "C" {
        fn kill(pid: i32, sig: i32) -> i32;
    }
    let pgid = pid as i32;
    if pgid <= 0 {
        return;
    }
    unsafe {
        let _ = kill(-pgid, 15);
    }
    std::thread::sleep(Duration::from_millis(120));
    unsafe {
        let _ = kill(-pgid, 9);
    }
}

#[cfg(windows)]
pub(crate) fn kill_process_group(pid: u32) {
    use std::os::windows::process::CommandExt;
    let _ = std::process::Command::new("taskkill")
        .args(["/T", "/F", "/PID", &pid.to_string()])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(0x0800_0000)
        .spawn();
}

#[cfg(windows)]
fn kill_process_group_sync(pid: u32) {
    use std::os::windows::process::CommandExt;
    let _ = std::process::Command::new("taskkill")
        .args(["/T", "/F", "/PID", &pid.to_string()])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(0x0800_0000)
        .status();
}

/// Start options that hold an agent to reading, or let it change files (tested: Claude Code 2.1.358, agy 1.6.5).
/// For Claude reading mode: `--setting-sources user` ignores project `.claude/settings.json` hooks and
/// `.mcp.json` servers while keeping user-level hooks (such as Skein's), and `--add-dir <project_dir>`
/// paired with `CLAUDE_CODE_ADDITIONAL_DIRECTORIES_CLAUDE_MD=1` keeps project `CLAUDE.md` (and `@` imports)
/// loaded without opening reads outside `<project_dir>`.
/// Note: Antigravity `agy` has `read_only_tested = false` in both stream and one-shot candidates
/// because `search_web` cannot be disabled via CLI `--settings`, temp/config folders remain readable
/// outside the project, and workspace `.agents/hooks.json` still runs; the hardened `--settings` below
/// is kept as defense-in-depth when `can_edit == false`.
fn edit_args(agent_family: &str, can_edit: bool, project_dir: &Path) -> Vec<String> {
    match (agent_family, can_edit) {
        ("claude", true) => vec!["--permission-mode".to_string(), "acceptEdits".to_string()],
        ("claude", false) => vec![
            "--permission-mode".to_string(),
            "default".to_string(),
            "--disallowedTools=Write,Edit,NotebookEdit".to_string(),
            "--setting-sources".to_string(),
            "user".to_string(),
            "--add-dir".to_string(),
            project_dir.display().to_string(),
        ],
        ("gemini", false) => vec![
            "--settings".to_string(),
            r#"{"agentMode":"","toolPermission":"request-review","allowNonWorkspaceAccess":false,"permissions":{"deny":["write_file(*)","command(*)","mcp(*)","read_url(*)","execute_url(*)"]}}"#.to_string(),
        ],
        _ => vec![],
    }
}

/// Somebody else's words start Claude with these as well. What the person at this computer once allowed for themselves
/// in their own Claude settings does not count for others: Claude leaves those settings out and reads nothing outside
/// the project folder, and commands, the web and MCP servers are not there at all. Checked with Claude Code 2.1.358.
fn claude_for_others(hub_dir: &Path, args: &[String]) -> std::result::Result<Vec<String>, String> {
    let mut doc = crate::install::only_our_claude_hooks();
    doc["showThinkingSummaries"] = json!(true);
    let settings = hub_dir.join("claude-for-others.json");
    // Written beside and renamed, so that another start never reads half of it.
    let new = hub_dir.join(format!("claude-for-others-{}.tmp", uuid::Uuid::new_v4()));
    std::fs::write(&new, doc.to_string())
        .and_then(|()| std::fs::rename(&new, &settings))
        .map_err(|e| format!("could not write the settings for Claude Code: {e}"))?;
    let mut all = ["--restricted", "--tools=Read,Glob,Grep", "--strict-mcp-config", "--disable-slash-commands"].map(str::to_string).to_vec();
    all.push(format!("--settings={}", settings.display()));
    // Only the last `--settings` counts for Claude.
    let own = args.iter().position(|a| a == "--settings").unwrap_or(args.len());
    all.extend(args.iter().enumerate().filter(|(n, _)| *n != own && *n != own + 1).map(|(_, a)| a.clone()));
    Ok(all)
}

/// The owner of this computer asked, and nobody is there to say yes to Skein's own tools, so they are allowed from the
/// start. Two are not: `skills_propose` changes what all agents are told, and `scratch_put_get` writes files, which an
/// agent that only reads may not. For the others it stays in the project folder, see `in_own_project`.
fn own_tools(can_edit: bool) -> String {
    let mut tools = vec![
        "board_sync", "board_post", "board_wait", "task_claim_or_update", "plan_read", "mem_query", "mem_save",
        "skills_list", "skills_get", "git_status",
    ];
    if can_edit {
        tools.push("scratch_put_get");
    }
    format!("--allowedTools={}", tools.iter().map(|t| format!("mcp__skein__{t}")).collect::<Vec<_>>().join(","))
}

/// The model and the effort the owner of this computer chose in the Hub, in front of the other options. Only words
/// from Skein's own list get here (`launch_args`), whatever the Hub sent.
fn with_choice(agent_family: &str, wake: &WakeRequest, args: Vec<String>) -> Vec<String> {
    let mut chosen = skein_core::models::launch_args(agent_family, &wake.model, &wake.effort);
    chosen.extend(args);
    chosen
}

/// What Claude is started with besides its usual options, depending on who asked.
fn claude_args(rt: &RunnerRuntime, key: &ConvKey, can_edit: bool, args: &[String]) -> std::result::Result<Vec<String>, String> {
    if !rt.asked_here(key) {
        return claude_for_others(&rt.hub_dir, args);
    }
    Ok(args.iter().cloned().chain([own_tools(can_edit)]).collect())
}

/// What went wrong, for the Hub: other people read it, and folders on this computer are not their business.
fn without_folders(note: &str, dir: &Path) -> String {
    let mut note = note.to_string();
    let home = dirs::home_dir().filter(|h| h.parent().is_some());
    for (folder, name) in [(Some(dir), "the project folder"), (home.as_deref(), "~")] {
        for spelled in folder.map(spellings).unwrap_or_default() {
            note = note.replace(&spelled, name);
        }
    }
    if note.contains("unknown option '--restricted'") {
        note = "Claude Code on this computer is too old to answer guests safely. Update it to 2.1.358 or newer.".to_string();
    }
    note
}

/// The ways a tool may write a folder: as it is set here, as the system resolves it, on the Mac with and without
/// `/private` in front, on Windows with either kind of slash and a small drive letter. The longest first.
fn spellings(folder: &Path) -> Vec<String> {
    let mut all = vec![folder.display().to_string()];
    all.extend(folder.canonicalize().ok().map(|real| real.display().to_string()));
    for one in all.clone() {
        let one = one.trim_start_matches(r"\\?\").to_string();
        match one.strip_prefix("/private") {
            Some(short) => all.push(short.to_string()),
            None if one.starts_with('/') => all.push(format!("/private{one}")),
            None => {}
        }
        all.push(one);
    }
    for one in all.clone() {
        let slashes = one.replace('\\', "/");
        if let Some((drive, rest)) = slashes.split_once(':').filter(|(drive, _)| drive.len() == 1) {
            all.push(format!("{}:{rest}", drive.to_ascii_lowercase()));
            all.push(format!("{}:{}", drive.to_ascii_lowercase(), &one[2..]));
        }
        all.push(slashes);
    }
    all.retain(|one| one.len() > 3);
    all.sort_by_key(|one| std::cmp::Reverse(one.len()));
    all.dedup();
    all
}

/// Keys of the worker that no agent needs.
pub(crate) const NOT_FOR_AGENTS: [&str; 3] = ["SKEIN_WAKE_KEY", "SKEIN_NATS_TOKEN", "SKEIN_MASTER_KEY"];

fn claude_read_only_env(can_edit: bool) -> Vec<(&'static str, &'static str)> {
    if can_edit {
        vec![]
    } else {
        vec![("CLAUDE_CODE_ADDITIONAL_DIRECTORIES_CLAUDE_MD", "1")]
    }
}

#[derive(Debug, Clone)]
struct StreamCandidate {
    bin: &'static str,
    protocol: StreamProtocol,
    args: Vec<String>,
    extra_env: Vec<(&'static str, &'static str)>,
    /// Only true for binaries whose read-only boundary (edits, commands, outside reads,
    /// web search/fetch, MCP) has been live-tested and closed via CLI flags.
    read_only_tested: bool,
}

fn read_only_refusal_message(bin: &str, project: &str) -> String {
    format!(
        "Skein cannot hold `{bin}` to reading. Allow changes on this computer with `skein runner allow-edits {project}`"
    )
}

/// Builds persistent `stream-json` candidate binaries for runtimes that support warm multi-turn sessions
/// (`claude` and Antigravity `agy`).
fn stream_candidate_binaries(
    agent_family: &str,
    resume_session_id: &str,
    fork_session: bool,
    can_edit: bool,
    project_dir: &Path,
) -> Vec<StreamCandidate> {
    let sid = skein_core::security::session_id_for_command(resume_session_id);
    match agent_family {
        "claude" => {
            let mut args = vec![
                "-p".to_string(),
                "--verbose".to_string(),
                "--input-format".to_string(),
                "stream-json".to_string(),
                "--output-format".to_string(),
                "stream-json".to_string(),
                "--settings".to_string(),
                r#"{"showThinkingSummaries":true}"#.to_string(),
            ];
            args.extend(edit_args(agent_family, can_edit, project_dir));
            if !sid.is_empty() {
                args.push("--resume".to_string());
                args.push(sid.to_string());
                if fork_session {
                    args.push("--fork-session".to_string());
                }
            }
            let extra_env = claude_read_only_env(can_edit);
            let mk = |bin: &'static str| StreamCandidate {
                bin,
                protocol: StreamProtocol::Claude,
                args: args.clone(),
                extra_env: extra_env.clone(),
                read_only_tested: true,
            };
            #[cfg(target_os = "windows")]
            {
                vec![mk("claude.exe"), mk("claude.cmd"), mk("claude")]
            }
            #[cfg(not(target_os = "windows"))]
            {
                vec![mk("claude")]
            }
        }
        "gemini" => {
            // Antigravity `agy` supports `--input-format stream-json --output-format stream-json`
            // and `--conversation <id>` (tested on agy 1.6.5).
            // Live-tested on agy 1.6.5: `--settings` denies write_file/command/mcp/read_url/execute_url
            // and blocks non-temp outside reads, but `search_web` has no CLI permission rule and still
            // runs even in `toolPermission: "strict"`, temp/Antigravity dirs stay readable outside the
            // workspace, and project `.agents/hooks.json` executes. So `read_only_tested` is `false`
            // (`agy` wakes only after `skein runner allow-edits <project>`).
            // Never resume into an open terminal session (`fork_session` forces fresh on non-Claude).
            let mut args = vec![
                "--input-format".to_string(),
                "stream-json".to_string(),
                "--output-format".to_string(),
                "stream-json".to_string(),
            ];
            args.extend(edit_args(agent_family, can_edit, project_dir));
            if !sid.is_empty() && !fork_session {
                args.push("--conversation".to_string());
                args.push(sid.to_string());
            }
            let mk = |bin: &'static str| StreamCandidate {
                bin,
                protocol: StreamProtocol::Agy,
                args: args.clone(),
                extra_env: vec![],
                read_only_tested: false,
            };
            #[cfg(target_os = "windows")]
            {
                vec![mk("agy.exe"), mk("agy.cmd"), mk("agy")]
            }
            #[cfg(not(target_os = "windows"))]
            {
                vec![mk("agy")]
            }
        }
        _ => vec![],
    }
}

/// Deny-by-default OpenCode v2 permission config (live-tested on OpenCode v2.5.1).
/// Applied at both top-level and `agent.plan.permission` (so a project `opencode.json` cannot
/// override it), denies `external_directory` (cannot read outside the project folder), and omits
/// `webfetch`/`websearch` (no exfiltration over web). Paired with `OPENCODE_DISABLE_PROJECT_CONFIG=true`
/// so `.opencode/plugin/` scripts in the project never execute.
const OPENCODE_READONLY_CONFIG: &str = r#"{"permission":{"*":"deny","read":"allow","glob":"allow","grep":"allow","list":"allow","external_directory":"deny"},"agent":{"plan":{"permission":{"*":"deny","read":"allow","glob":"allow","grep":"allow","list":"allow","external_directory":"deny"}}}}"#;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OneshotProtocol {
    Plain,
    Codex,
    OpenCode,
    /// Claude/Cursor/Grok stream-json NDJSON (`session_id`, `assistant`, `tool_use`, `result`).
    StreamJson,
}

#[derive(Debug, Clone)]
struct OneshotCandidate {
    bin: &'static str,
    args: Vec<String>,
    extra_env: Vec<(&'static str, &'static str)>,
    /// When `Some`, write this prompt to child stdin and close stdin (avoids Windows `.cmd` newline
    /// restrictions and command-line length limits). When `None`, stdin is `Stdio::null()`.
    stdin_prompt: Option<String>,
    protocol: OneshotProtocol,
    /// Only true for binaries whose read-only flags have been live-tested against adversarial writes.
    read_only_tested: bool,
}

fn is_binary_installed(bin: &str) -> bool {
    let p = Path::new(bin);
    if p.components().count() > 1 {
        return p.is_file();
    }
    let Some(path_var) = std::env::var_os("PATH") else {
        return false;
    };
    let exts: &[&str] = if cfg!(windows) && p.extension().is_none() {
        &[".exe", ".cmd", ".bat", ""]
    } else {
        &[""]
    };
    std::env::split_paths(&path_var)
        .any(|dir| exts.iter().any(|ext| dir.join(format!("{bin}{ext}")).is_file()))
}

struct OneshotParseState {
    protocol: OneshotProtocol,
    saw_structured: bool,
    session_id: Option<String>,
    final_reply: Option<String>,
    fallback_reply: Option<String>,
    opencode_step_texts: Vec<String>,
    error_msg: Option<String>,
    plain_lines: Vec<String>,
}

impl OneshotParseState {
    fn new(protocol: OneshotProtocol, initial_session_id: Option<String>) -> Self {
        Self {
            protocol,
            saw_structured: false,
            session_id: initial_session_id,
            final_reply: None,
            fallback_reply: None,
            opencode_step_texts: Vec::new(),
            error_msg: None,
            plain_lines: Vec::new(),
        }
    }

    fn ingest_line(&mut self, line: &str, activity: Option<&mut ActivityTracker>) {
        if self.protocol == OneshotProtocol::Plain {
            self.plain_lines.push(line.to_string());
            return;
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            return;
        }
        let Ok(val) = serde_json::from_str::<Value>(trimmed) else {
            if !self.saw_structured {
                self.plain_lines.push(line.to_string());
            }
            return;
        };
        let is_obj = val.is_object()
            && (val.get("type").is_some()
                || val.get("sessionID").is_some()
                || val.get("session_id").is_some()
                || val.get("thread_id").is_some());
        if !is_obj {
            if !self.saw_structured {
                self.plain_lines.push(line.to_string());
            }
            return;
        }
        self.saw_structured = true;

        match self.protocol {
            OneshotProtocol::Codex => {
                let ev_type = val.get("type").and_then(|s| s.as_str()).unwrap_or("");
                if ev_type == "thread.started" {
                    if let Some(tid) = val
                        .get("thread_id")
                        .and_then(|s| s.as_str())
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    {
                        self.session_id = Some(tid.to_string());
                    }
                }
                if let Some(tr) = activity {
                    tr.ingest_codex(&val);
                }
                if ev_type == "item.completed" {
                    if let Some(item) = val.get("item") {
                        if item.get("type").and_then(|s| s.as_str()) == Some("agent_message") {
                            let txt = item
                                .get("text")
                                .and_then(|s| s.as_str())
                                .unwrap_or("")
                                .trim();
                            if !txt.is_empty() {
                                let phase = item.get("phase").and_then(|s| s.as_str()).unwrap_or("");
                                if phase == "commentary" {
                                    self.fallback_reply = Some(txt.to_string());
                                } else {
                                    self.final_reply = Some(txt.to_string());
                                }
                            }
                        }
                    }
                } else if ev_type == "turn.completed" {
                    // Codex may emit transient `error` reconnect notices mid-turn; a completed
                    // turn supersedes any earlier reconnect notice.
                    self.error_msg = None;
                } else if ev_type == "error" || ev_type == "turn.failed" {
                    let msg = val
                        .get("error")
                        .and_then(|e| e.get("message"))
                        .or_else(|| val.get("message"))
                        .and_then(|s| s.as_str())
                        .map(str::trim)
                        .filter(|s| !s.is_empty());
                    if let Some(m) = msg {
                        self.error_msg = Some(m.to_string());
                    }
                }
            }
            OneshotProtocol::OpenCode => {
                if let Some(sid) = val
                    .get("sessionID")
                    .or_else(|| val.get("session_id"))
                    .and_then(|s| s.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    self.session_id = Some(sid.to_string());
                }
                if let Some(tr) = activity {
                    tr.ingest_opencode(&val);
                }
                let ev_type = val.get("type").and_then(|s| s.as_str()).unwrap_or("");
                match ev_type {
                    "step_start" => self.opencode_step_texts.clear(),
                    "text" => {
                        let txt = val
                            .get("part")
                            .and_then(|p| p.get("text"))
                            .and_then(|s| s.as_str())
                            .unwrap_or("")
                            .trim();
                        if !txt.is_empty() {
                            self.opencode_step_texts.push(txt.to_string());
                            self.final_reply = Some(self.opencode_step_texts.join("\n\n"));
                        }
                    }
                    "error" => {
                        let msg = val
                            .get("error")
                            .and_then(|e| e.get("message").or_else(|| e.get("data").and_then(|d| d.get("message"))))
                            .or_else(|| val.get("error"))
                            .or_else(|| val.get("part").and_then(|p| p.get("error")))
                            .or_else(|| val.get("message"))
                            .and_then(|s| s.as_str())
                            .map(str::trim)
                            .filter(|s| !s.is_empty());
                        if let Some(m) = msg {
                            self.error_msg = Some(m.to_string());
                        }
                    }
                    _ => {}
                }
            }
            OneshotProtocol::StreamJson => {
                if let Some(sid) = val
                    .get("session_id")
                    .or_else(|| val.get("sessionID"))
                    .and_then(|s| s.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    self.session_id = Some(sid.to_string());
                }
                if let Some(tr) = activity {
                    tr.ingest(StreamProtocol::Claude, &val);
                }
                if val.get("type").and_then(|s| s.as_str()) == Some("assistant") {
                    if let Some(blocks) = val
                        .get("message")
                        .and_then(|m| m.get("content"))
                        .and_then(|c| c.as_array())
                    {
                        let joined: Vec<&str> = blocks
                            .iter()
                            .filter(|b| b.get("type").and_then(|t| t.as_str()) == Some("text"))
                            .filter_map(|b| b.get("text").and_then(|t| t.as_str()))
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .collect();
                        if !joined.is_empty() {
                            self.fallback_reply = Some(joined.join("\n\n"));
                        }
                    }
                }
                if let Some((text, sid, is_err, err_msg)) =
                    parse_turn_result(StreamProtocol::Claude, &val)
                {
                    if let Some(s) = sid {
                        self.session_id = Some(s);
                    }
                    if is_err {
                        self.error_msg = err_msg.or_else(|| (!text.is_empty()).then_some(text));
                    } else if !text.is_empty() {
                        self.final_reply = Some(text);
                    }
                }
            }
            OneshotProtocol::Plain => {}
        }
    }

    fn reply_text(&self) -> String {
        if self.saw_structured {
            self.final_reply
                .clone()
                .or_else(|| self.fallback_reply.clone())
                .unwrap_or_default()
        } else {
            self.plain_lines.join("\n").trim().to_string()
        }
    }
}

/// Windows does not start a `.cmd` file, as npm installs them, with an argument that has a line break in it.
fn args_for(bin: &str, args: &[String]) -> Vec<String> {
    let one_line = |a: &String| a.split(['\r', '\n']).filter(|l| !l.is_empty()).collect::<Vec<_>>().join(" ");
    args.iter().map(|a| if bin.ends_with(".cmd") && a.contains(['\r', '\n']) { one_line(a) } else { a.clone() }).collect()
}

fn expand_platform_bins(
    bins: (&'static str, &'static str, &'static str),
    args: Vec<String>,
    extra_env: Vec<(&'static str, &'static str)>,
    stdin_prompt: Option<String>,
    protocol: OneshotProtocol,
    read_only_tested: bool,
) -> Vec<OneshotCandidate> {
    let (base, win_exe, win_cmd) = bins;
    let mk = |bin: &'static str| OneshotCandidate {
        bin,
        args: args_for(bin, &args),
        extra_env: extra_env.clone(),
        stdin_prompt: stdin_prompt.clone(),
        protocol,
        read_only_tested,
    };
    #[cfg(target_os = "windows")]
    {
        vec![mk(win_exe), mk(win_cmd), mk(base)]
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = (win_exe, win_cmd);
        vec![mk(base)]
    }
}

/// Builds one-shot candidate executables for tools without persistent warm `stream-json`
/// (Codex, OpenCode, Grok Build / Cursor CLI, Gemini CLI fallback) and fallback invocation shapes.
fn candidate_binaries(
    agent_family: &str,
    wake: &WakeRequest,
    prompt_arg: &str,
    can_edit: bool,
    project_dir: &Path,
) -> Vec<OneshotCandidate> {
    let family = normalize_agent_family(agent_family);
    let sid = skein_core::security::session_id_for_command(&wake.resume_session_id);
    match family.as_str() {
        "claude" => {
            let mut args = edit_args("claude", can_edit, project_dir);
            if !sid.is_empty() {
                args.push("--resume".to_string());
                args.push(sid.to_string());
                if wake.fork_session {
                    args.push("--fork-session".to_string());
                }
            }
            args.push("-p".to_string());
            args.push(prompt_arg.to_string());
            expand_platform_bins(
                ("claude", "claude.exe", "claude.cmd"),
                args,
                claude_read_only_env(can_edit),
                None,
                OneshotProtocol::Plain,
                true,
            )
        }
        "gemini" => {
            let mut agy_args = edit_args("gemini", can_edit, project_dir);
            if !sid.is_empty() && !wake.fork_session {
                agy_args.push("--conversation".to_string());
                agy_args.push(sid.to_string());
            }
            agy_args.push("-p".to_string());
            agy_args.push(prompt_arg.to_string());

            let gemini_args = vec!["-p".to_string(), prompt_arg.to_string()];
            let mut out = expand_platform_bins(
                ("agy", "agy.exe", "agy.cmd"),
                agy_args,
                vec![],
                None,
                OneshotProtocol::Plain,
                false,
            );
            out.extend(expand_platform_bins(
                ("gemini", "gemini.exe", "gemini.cmd"),
                gemini_args,
                vec![],
                None,
                OneshotProtocol::Plain,
                false,
            ));
            out
        }
        "codex" => {
            // Live-tested on codex-cli 0.180.0:
            // - `--sandbox read-only` still allows reading files outside the project folder
            //   (e.g. via `node_repl`) and calling MCP servers configured outside the sandbox,
            //   so `read_only_tested` stays `false` (Codex wakes only after `allow-edits`).
            // - `--sandbox workspace-write` + `--config approval_policy="never"` edits non-interactively.
            // - Prompt is passed on stdin via `-` so multi-line prompts & long handoffs work cleanly.
            let sandbox = if can_edit { "workspace-write" } else { "read-only" };
            let mut args = vec!["exec".to_string()];
            if !sid.is_empty() {
                args.push("--sandbox".to_string());
                args.push(sandbox.to_string());
                args.push(if wake.fork_session { "fork" } else { "resume" }.to_string());
                args.push("--json".to_string());
                args.push("--skip-git-repo-check".to_string());
                if !can_edit {
                    args.push("--web-search".to_string());
                    args.push("disabled".to_string());
                }
                args.push("--config".to_string());
                args.push(r#"approval_policy="never""#.to_string());
                args.push("--config".to_string());
                args.push(format!(r#"sandbox_mode="{sandbox}""#));
                args.push(sid.to_string());
                args.push("-".to_string());
            } else {
                args.push("--json".to_string());
                args.push("--skip-git-repo-check".to_string());
                args.push("--sandbox".to_string());
                args.push(sandbox.to_string());
                if !can_edit {
                    args.push("--web-search".to_string());
                    args.push("disabled".to_string());
                }
                args.push("--config".to_string());
                args.push(r#"approval_policy="never""#.to_string());
                args.push("-".to_string());
            }
            expand_platform_bins(
                ("codex", "codex.exe", "codex.cmd"),
                args,
                vec![],
                Some(prompt_arg.to_string()),
                OneshotProtocol::Codex,
                false,
            )
        }
        "opencode" => {
            // Live-tested on OpenCode v2.5.1:
            // - `--standalone` uses an isolated server so env config always takes effect.
            // - Read-only: `--agent plan` + `OPENCODE_CONFIG_CONTENT` (deny-by-default on both
            //   top-level and `agent.plan.permission`, `external_directory: deny`, no web) +
            //   `OPENCODE_DISABLE_PROJECT_CONFIG=true` (blocks `.opencode/plugin/` & project overrides).
            // - `allow-edits`: `--agent build` WITHOUT `--auto`, so file edits work while shell
            //   commands still follow the user's permission rules.
            // - Prompt is passed on stdin (avoids Windows `opencode.cmd` multi-line arg rejection).
            let mut args = vec![
                "run".to_string(),
                "--standalone".to_string(),
                "--format".to_string(),
                "json".to_string(),
                "--thinking".to_string(),
            ];
            let extra_env = if can_edit {
                args.push("--agent".to_string());
                args.push("build".to_string());
                vec![]
            } else {
                args.push("--agent".to_string());
                args.push("plan".to_string());
                vec![
                    ("OPENCODE_CONFIG_CONTENT", OPENCODE_READONLY_CONFIG),
                    ("OPENCODE_DISABLE_PROJECT_CONFIG", "true"),
                ]
            };
            if !sid.is_empty() {
                args.push("--session".to_string());
                args.push(sid.to_string());
                if wake.fork_session {
                    args.push("--fork".to_string());
                }
            }
            expand_platform_bins(
                ("opencode", "opencode.exe", "opencode.cmd"),
                args,
                extra_env,
                Some(prompt_arg.to_string()),
                OneshotProtocol::OpenCode,
                true,
            )
        }
        "cursor" => {
            // Grok Build (formerly Cursor) CLI (`grok`) and legacy `cursor-agent`.
            // Neither headless CLI has been live-tested for read-only enforcement yet, so
            // `read_only_tested` stays `false` until live-verified (wakes once `allow-edits` is enabled).
            let mut grok_args = vec![
                "-p".to_string(),
                "--output-format".to_string(),
                "streaming-json".to_string(),
            ];
            if !can_edit {
                grok_args.push("--sandbox".to_string());
                grok_args.push("read-only".to_string());
            }
            if !sid.is_empty() && !wake.fork_session {
                grok_args.push("-r".to_string());
                grok_args.push(sid.to_string());
            }
            grok_args.push(prompt_arg.to_string());

            let mut cursor_args = vec![
                "-p".to_string(),
                "--output-format".to_string(),
                "stream-json".to_string(),
            ];
            if !can_edit {
                cursor_args.push("--mode=ask".to_string());
            }
            if !sid.is_empty() && !wake.fork_session {
                cursor_args.push("--resume".to_string());
                cursor_args.push(sid.to_string());
            }
            cursor_args.push(prompt_arg.to_string());

            let mut out = expand_platform_bins(
                ("grok", "grok.exe", "grok.cmd"),
                grok_args,
                vec![],
                None,
                OneshotProtocol::StreamJson,
                false,
            );
            out.extend(expand_platform_bins(
                ("cursor-agent", "cursor-agent.exe", "cursor-agent.cmd"),
                cursor_args,
                vec![],
                None,
                OneshotProtocol::StreamJson,
                false,
            ));
            out
        }
        _ => vec![],
    }
}

fn parse_background_tasks_event(v: &Value) -> Option<Vec<String>> {
    if v.get("type").and_then(|s| s.as_str()) == Some("system")
        && v.get("subtype").and_then(|s| s.as_str()) == Some("background_tasks_changed")
    {
        let arr = v
            .get("tasks")
            .or_else(|| v.get("background_tasks"))
            .or_else(|| v.get("running"))
            .and_then(|x| x.as_array())?;
        let mut out = Vec::new();
        for item in arr {
            if let Some(s) = item.as_str() {
                if !s.trim().is_empty() {
                    out.push(s.trim().to_string());
                }
            } else if let Some(obj) = item.as_object() {
                let st = obj
                    .get("status")
                    .and_then(|x| x.as_str())
                    .unwrap_or("running")
                    .to_ascii_lowercase();
                if matches!(st.as_str(), "completed" | "stopped" | "failed" | "exited" | "done") {
                    continue;
                }
                let label = obj
                    .get("command")
                    .or_else(|| obj.get("description"))
                    .or_else(|| obj.get("name"))
                    .or_else(|| obj.get("title"))
                    .or_else(|| obj.get("id"))
                    .and_then(|x| x.as_str())
                    .unwrap_or("")
                    .trim();
                if !label.is_empty() {
                    out.push(label.chars().take(120).collect());
                }
            }
        }
        return Some(out);
    }
    None
}

fn extract_session_id(protocol: StreamProtocol, v: &Value) -> Option<String> {
    let raw = match protocol {
        StreamProtocol::Claude => v.get("session_id").and_then(|s| s.as_str()),
        StreamProtocol::Agy => v
            .get("conversation_id")
            .and_then(|s| s.as_str())
            .or_else(|| {
                v.get("result")
                    .and_then(|r| r.get("conversation_id"))
                    .and_then(|s| s.as_str())
            })
            .or_else(|| {
                v.get("step_update")
                    .and_then(|r| r.get("conversation_id"))
                    .and_then(|s| s.as_str())
            }),
    };
    raw.map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

fn parse_turn_result(protocol: StreamProtocol, v: &Value) -> Option<(String, Option<String>, bool, Option<String>)> {
    match protocol {
        StreamProtocol::Claude => {
            if v.get("type").and_then(|s| s.as_str()) != Some("result") {
                return None;
            }
            // Claude reports on its background tasks in a turn of its own. That is not the answer to a message.
            if v.pointer("/origin/kind").and_then(|s| s.as_str()) == Some("task-notification") {
                return None;
            }
            let text = v
                .get("result")
                .and_then(|s| s.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            let sid = extract_session_id(protocol, v);
            let is_err = v.get("is_error").and_then(|b| b.as_bool()).unwrap_or(false)
                || v.get("subtype")
                    .and_then(|s| s.as_str())
                    .is_some_and(|s| s.contains("error"));
            let err_msg = if is_err {
                v.get("error")
                    .and_then(|s| s.as_str())
                    .or_else(|| v.pointer("/errors/0").and_then(|s| s.as_str()))
                    .map(str::to_string)
                    .or_else(|| (!text.is_empty()).then_some(text.clone()))
            } else {
                None
            };
            Some((text, sid, is_err, err_msg))
        }
        StreamProtocol::Agy => {
            if v.get("event").and_then(|s| s.as_str()) != Some("result") {
                return None;
            }
            let res = v.get("result")?;
            let text = res
                .get("response")
                .and_then(|s| s.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            let sid = extract_session_id(protocol, v);
            let status = res.get("status").and_then(|s| s.as_str()).unwrap_or("SUCCESS");
            let is_err = !status.eq_ignore_ascii_case("SUCCESS");
            let err_msg = res
                .get("error")
                .and_then(|s| s.as_str())
                .filter(|s| !s.trim().is_empty())
                .map(str::to_string);
            Some((text, sid, is_err, err_msg))
        }
    }
}

fn looks_like_resume_error(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    [
        "no conversation found",
        "conversation not found",
        "session not found",
        "could not resume",
        "cannot resume",
        "failed to resume",
        "does not exist",
        "unknown conversation",
        "unknown session",
        "invalid session",
        "requires a valid session",
        "invalid conversation",
        "no rollout found",
        "rollout not found",
        "thread/resume failed",
        "thread not found",
        "no thread found",
        "unknown thread",
        "invalid thread",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
        // agy: conversation "<id>" not found
        || (lower.contains("conversation \"") && lower.contains("\" not found"))
}

fn build_wake_prompt(wake: &WakeRequest, include_handoff: bool, can_edit: bool) -> String {
    // Both can come from another person, and a line break would let them begin a line that looks like Skein's own.
    let one_line = |words: &str| words.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut core = format!(
        "[Skein Remote Wake from {} · project={} · sprint={}] {}\n\
         Skein shows your final message in the chat, so answer there and do not post the answer with `board_post`.",
        one_line(&wake.requested_by), wake.project, one_line(&wake.sprint), wake.prompt
    );
    if !can_edit {
        core.push_str(&format!(
            "\nYou can read here, not change files or run commands that do. If the task needs that, say what you would change, \
             and that the owner of this computer can allow it there with `skein runner allow-edits {}`.",
            wake.project
        ));
    }
    if include_handoff && !wake.handoff_context.trim().is_empty() {
        format!("{}\n\n{core}", wake.handoff_context.trim())
    } else {
        core
    }
}

struct WakeExecOutcome {
    note: String,
    board_reply: Option<String>,
    tool_session_id: Option<String>,
    conversation_state: String, // ready | saved
    running: Vec<String>,
    resume_fallback_used: bool,
}

#[allow(clippy::too_many_arguments)]
async fn spawn_warm_session(
    rt: Arc<RunnerRuntime>,
    key: ConvKey,
    conversation_id: String,
    dir: &Path,
    agent_family: &str,
    wake: &WakeRequest,
    resume_sid: &str,
    fork_session: bool,
    include_handoff: bool,
) -> std::result::Result<Option<WarmSession>, String> {
    let can_edit = rt.can_edit(&key);
    let candidates = stream_candidate_binaries(agent_family, resume_sid, fork_session, can_edit, dir);
    for cand in candidates {
        let bin = cand.bin;
        let protocol = cand.protocol;
        if !can_edit && !cand.read_only_tested {
            if is_binary_installed(bin) {
                return Err(read_only_refusal_message(bin, &wake.project));
            }
            continue;
        }
        let mut cmd = tokio::process::Command::new(bin);
        for name in NOT_FOR_AGENTS {
            cmd.env_remove(name);
        }
        let args = if agent_family == "claude" { claude_args(&rt, &key, can_edit, &cand.args)? } else { cand.args.clone() };
        let args = with_choice(agent_family, wake, args);
        // Do NOT pin SKEIN_WAKE_ID onto a long-lived warm process: turn 2+ posts would inherit turn 1's ID.
        // Instead mark SKEIN_RUNNER_CHILD=1 so `skein runner allow-edits` still refuses self-escalation.
        cmd.current_dir(dir)
            .env("SKEIN_RUNNER_CHILD", "1")
            .env("SKEIN_HUB_DIR", &rt.hub_dir)
            .env("SKEIN_AGENT_ID", &key.agent_id)
            .env("SKEIN_ASKED_BY", &key.owner_key)
            .env("SKEIN_PROJECT", &wake.project)
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        for (ek, ev) in &cand.extra_env {
            cmd.env(ek, ev);
        }
        if include_handoff && wake.handoff_context.contains(LAST_SESSION) {
            cmd.env("SKEIN_HAS_LAST_SESSION", "1");
        }
        configure_process_group(&mut cmd);

        match cmd.spawn() {
            Ok(mut child) => {
                let pid = child.id().unwrap_or(0);
                rt.register_pgid(pid).await;
                let stdin = child
                    .stdin
                    .take()
                    .ok_or_else(|| format!("failed opening stdin for `{bin}`"))?;
                let stdout = child
                    .stdout
                    .take()
                    .ok_or_else(|| format!("failed opening stdout for `{bin}`"))?;
                let stderr = child
                    .stderr
                    .take()
                    .ok_or_else(|| format!("failed opening stderr for `{bin}`"))?;

                let shared = Arc::new(Mutex::new(WarmShared {
                    tool_session_id: (!resume_sid.trim().is_empty() && !fork_session)
                        .then(|| resume_sid.trim().to_string()),
                    running_tasks: Vec::new(),
                    exited: false,
                    activity: None,
                }));
                let (sig_tx, sig_rx) = mpsc::unbounded_channel();
                let child_arc = Arc::new(Mutex::new(child));

                // Background stderr collector (resets silence timer on every line too!)
                let stderr_buf = Arc::new(Mutex::new(String::new()));
                {
                    let sig_err = sig_tx.clone();
                    let buf_c = stderr_buf.clone();
                    tokio::spawn(async move {
                        let mut lines = BufReader::new(stderr).lines();
                        while let Ok(Some(line)) = lines.next_line().await {
                            let _ = sig_err.send(StreamSignal::Activity);
                            let mut b = buf_c.lock().await;
                            if b.len() < 4096 {
                                if !b.is_empty() {
                                    b.push('\n');
                                }
                                b.push_str(&line);
                            }
                        }
                    });
                }

                // Continuous stdout reader task: stays active even between warm turns so background
                // task updates & unexpected exits update Hub immediately!
                {
                    let rt_r = rt.clone();
                    let key_r = key.clone();
                    let conv_id_r = conversation_id.clone();
                    let shared_r = shared.clone();
                    let child_r = child_arc.clone();
                    let stderr_r = stderr_buf.clone();
                    tokio::spawn(async move {
                        let mut lines = BufReader::new(stdout).lines();
                        let mut plain_lines: Vec<String> = Vec::new();
                        let mut saw_stream_json = false;

                        while let Ok(Some(line)) = lines.next_line().await {
                            let _ = sig_tx.send(StreamSignal::Activity);
                            let trimmed = line.trim();
                            if trimmed.is_empty() {
                                continue;
                            }
                            if let Ok(val) = serde_json::from_str::<Value>(trimmed) {
                                let is_proto_json = val.get("type").is_some()
                                    || val.get("event").is_some()
                                    || val.get("session_id").is_some()
                                    || val.get("conversation_id").is_some();
                                if is_proto_json {
                                    saw_stream_json = true;
                                    if let Some(sid) = extract_session_id(protocol, &val) {
                                        shared_r.lock().await.tool_session_id = Some(sid);
                                    }
                                    {
                                        let mut sh = shared_r.lock().await;
                                        if let Some(ref mut tracker) = sh.activity {
                                            tracker.ingest(protocol, &val);
                                        }
                                    }
                                    if let Some(tasks) = parse_background_tasks_event(&val) {
                                        let sid = {
                                            let mut sh = shared_r.lock().await;
                                            sh.running_tasks = tasks.clone();
                                            sh.tool_session_id.clone()
                                        };
                                        let is_idle_ready =
                                            rt_r.warm_pool.lock().await.contains_key(&key_r);
                                        let in_turn = rt_r
                                            .active_turns
                                            .lock()
                                            .await
                                            .get(&key_r)
                                            .is_some_and(|a| a.pid == pid);
                                        // A program that is being stopped still says its tasks are gone. Don't report it as working.
                                        if !is_idle_ready && !in_turn {
                                            continue;
                                        }
                                        let st = if is_idle_ready { "ready" } else { "working" };
                                        rt_r.report_conversation_status(
                                            &key_r,
                                            (!conv_id_r.is_empty()).then(|| conv_id_r.clone()),
                                            sid,
                                            st,
                                            tasks,
                                        )
                                        .await;
                                    }
                                    if let Some((text, sid, is_error, error_msg)) =
                                        parse_turn_result(protocol, &val)
                                    {
                                        if let Some(ref s) = sid {
                                            shared_r.lock().await.tool_session_id = Some(s.clone());
                                        }
                                        let _ = sig_tx.send(StreamSignal::TurnResult {
                                            text,
                                            session_id: sid,
                                            is_error,
                                            error_msg,
                                        });
                                    }
                                    continue;
                                }
                            }
                            if !saw_stream_json {
                                plain_lines.push(line);
                            }
                        }

                        // stdout reached EOF -> wait for exit status and clean up
                        let status = child_r.lock().await.wait().await.ok();
                        let exit_ok = status.is_some_and(|s| s.success());
                        let exit_code = status.and_then(|s| s.code());
                        let sid = {
                            let mut sh = shared_r.lock().await;
                            sh.exited = true;
                            sh.running_tasks.clear();
                            sh.tool_session_id.clone()
                        };
                        rt_r.unregister_pgid(pid).await;
                        // If this session was sitting idle in the warm pool, evict it & report saved!
                        let was_pooled = {
                            let mut pool = rt_r.warm_pool.lock().await;
                            if pool.get(&key_r).is_some_and(|w| w.pid == pid) {
                                pool.remove(&key_r);
                                true
                            } else {
                                false
                            }
                        };
                        if was_pooled {
                            rt_r.report_conversation_status(
                                &key_r,
                                (!conv_id_r.is_empty()).then(|| conv_id_r.clone()),
                                sid.clone(),
                                "saved",
                                vec![],
                            )
                            .await;
                        }
                        let stderr_str = stderr_r.lock().await.clone();
                        let _ = sig_tx.send(StreamSignal::Exited {
                            exit_ok,
                            exit_code,
                            plain_stdout: plain_lines.join("\n").trim().to_string(),
                            stderr: stderr_str,
                            session_id: sid,
                        });
                    });
                }

                return Ok(Some(WarmSession {
                    bin_name: bin.to_string(),
                    can_edit,
                    protocol,
                    conversation_id,
                    pid,
                    stdin,
                    signals_rx: sig_rx,
                    shared,
                    last_finished: Instant::now(),
                    _child: child_arc,
                }));
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => continue,
            Err(err) => return Err(format!("failed spawning `{bin}`: {err}")),
        }
    }
    Ok(None)
}

#[allow(clippy::too_many_arguments)]
async fn run_stream_turn(
    rt: Arc<RunnerRuntime>,
    key: &ConvKey,
    dir: &Path,
    agent_family: &str,
    wake: &WakeRequest,
    resume_sid: &str,
    fork_session: bool,
    include_handoff: bool,
) -> std::result::Result<Option<WakeExecOutcome>, (String, bool /*is_resume_err*/)> {
    let inactivity = Duration::from_secs(rt.cfg.effective_inactivity_secs());

    let can_edit = rt.can_edit(key);
    // Try reusing an existing warm session for this exact conversation (Rule 2!)
    let mut session = {
        let mut pool = rt.warm_pool.lock().await;
        if let Some(existing) = pool.remove(key) {
            let dead = existing.shared.lock().await.exited;
            let same_conv = !wake.conversation_id.is_empty()
                && existing.conversation_id == wake.conversation_id;
            if !dead && !fork_session && existing.can_edit == can_edit && (same_conv || wake.conversation_id.is_empty()) {
                Some(existing)
            } else {
                drop(existing.stdin);
                kill_process_group(existing.pid);
                rt.unregister_pgid(existing.pid).await;
                None
            }
        } else {
            None
        }
    };

    let reused_warm = session.is_some();
    if session.is_none() {
        match spawn_warm_session(
            rt.clone(),
            key.clone(),
            wake.conversation_id.clone(),
            dir,
            agent_family,
            wake,
            resume_sid,
            fork_session,
            include_handoff,
        )
        .await
        {
            Ok(Some(ws)) => session = Some(ws),
            Ok(None) => return Ok(None), // Binary not found -> fall through to one-shot candidates
            Err(e) => return Err((e, false)),
        }
    }

    let mut ws = session.unwrap();
    // Attach a fresh Rule 8 activity tracker for this wake turn
    {
        ws.shared.lock().await.activity = Some(ActivityTracker::new(
            wake.project.clone(),
            wake.id.clone(),
            dir.to_path_buf(),
        ));
    }
    let prompt_arg = build_wake_prompt(wake, include_handoff && !reused_warm, can_edit);
    let line = format!("{}\n", ws.protocol.encode_user_line(&prompt_arg));

    if let Err(e) = ws.stdin.write_all(line.as_bytes()).await {
        kill_process_group(ws.pid);
        rt.unregister_pgid(ws.pid).await;
        return Err((format!("failed writing turn to `{}` stdin: {e}", ws.bin_name), false));
    }
    let _ = ws.stdin.flush().await;

    let (cancel_tx, mut cancel_rx) = watch::channel(false);
    rt.active_turns.lock().await.insert(
        key.clone(),
        ActiveTurnHandle {
            pid: ws.pid,
            cancel_tx,
        },
    );

    let mut deadline = tokio::time::Instant::now() + inactivity;
    let mut quiet_since = Instant::now();
    // Rule 8: flush step updates to Hub at most once per second while working!
    let mut act_tick = tokio::time::interval(Duration::from_secs(1));
    act_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let res = loop {
        tokio::select! {
            _ = act_tick.tick() => {
                let batch = {
                    let mut sh = ws.shared.lock().await;
                    sh.activity.as_mut().map(|tr| (tr.project.clone(), tr.wake_id.clone(), tr.take_dirty()))
                };
                if let Some((proj, wid, steps)) = batch {
                    if !steps.is_empty() {
                        let _ = rt.client.post_json(
                            &format!("/api/v1/projects/{proj}/wakes/{wid}/activity"),
                            &serde_json::to_value(PostWakeActivityRequest { steps }).unwrap_or(json!({})),
                        ).await;
                    }
                }
            }
            _ = cancel_rx.changed() => {
                if *cancel_rx.borrow() {
                    drop(ws.stdin);
                    kill_process_group(ws.pid);
                    rt.unregister_pgid(ws.pid).await;
                    break Err(("Stopped by user".to_string(), false));
                }
            }
            _ = tokio::time::sleep_until(deadline) => {
                let tool_runs = ws.shared.lock().await.activity.as_ref().is_some_and(ActivityTracker::tool_is_running);
                if tool_runs && quiet_since.elapsed() < Duration::from_secs(QUIET_TOOL_SECS) {
                    deadline = tokio::time::Instant::now() + inactivity;
                    continue;
                }
                drop(ws.stdin);
                kill_process_group(ws.pid);
                rt.unregister_pgid(ws.pid).await;
                break Err((
                    format!(
                        "`{}` produced no output for {}s (inactivity timeout)",
                        ws.bin_name,
                        inactivity.as_secs()
                    ),
                    false,
                ));
            }
            sig = ws.signals_rx.recv() => {
                match sig {
                    Some(StreamSignal::Activity) => {
                        deadline = tokio::time::Instant::now() + inactivity;
                        quiet_since = Instant::now();
                    }
                    Some(StreamSignal::TurnResult { text, session_id, is_error, error_msg }) => {
                        // Final Rule 8 flush (mark any remaining open steps done before clearing tracker)
                        let final_batch = {
                            let mut sh = ws.shared.lock().await;
                            let b = sh.activity.as_mut().map(|tr| {
                                tr.mark_all_done();
                                (tr.project.clone(), tr.wake_id.clone(), tr.take_dirty())
                            });
                            sh.activity = None;
                            b
                        };
                        if let Some((proj, wid, steps)) = final_batch {
                            if !steps.is_empty() {
                                let _ = rt.client.post_json(
                                    &format!("/api/v1/projects/{proj}/wakes/{wid}/activity"),
                                    &serde_json::to_value(PostWakeActivityRequest { steps }).unwrap_or(json!({})),
                                ).await;
                            }
                        }
                        let (saved_sid, running) = {
                            let sh = ws.shared.lock().await;
                            (session_id.or_else(|| sh.tool_session_id.clone()), sh.running_tasks.clone())
                        };
                        if is_error {
                            let msg = error_msg.unwrap_or_else(|| text.clone());
                            let is_res_err = !resume_sid.trim().is_empty() && looks_like_resume_error(&msg);
                            drop(ws.stdin);
                            kill_process_group(ws.pid);
                            rt.unregister_pgid(ws.pid).await;
                            break Err((format!("`{}` returned error: {msg}", ws.bin_name), is_res_err));
                        }
                        // Rule 2 & 5: answer counts RIGHT NOW, keep process warm in WarmPool!
                        ws.last_finished = Instant::now();
                        let bin_name = ws.bin_name.clone();
                        let keep_warm = !ws.shared.lock().await.exited && rt.cfg.warm_idle_secs > 0;
                        let conv_state = if keep_warm {
                            rt.warm_pool.lock().await.insert(key.clone(), ws);
                            "ready".to_string()
                        } else {
                            drop(ws.stdin);
                            kill_process_group(ws.pid);
                            rt.unregister_pgid(ws.pid).await;
                            "saved".to_string()
                        };
                        let clip: String = text.chars().take(240).collect();
                        let note = if clip.is_empty() {
                            format!("`{bin_name}` turn completed")
                        } else {
                            format!("`{bin_name}` completed: {clip}")
                        };
                        let board_reply = if text.is_empty() {
                            None
                        } else {
                            Some(text.chars().take(8000).collect())
                        };
                        break Ok(Some(WakeExecOutcome {
                            note,
                            board_reply,
                            tool_session_id: saved_sid,
                            conversation_state: conv_state,
                            running,
                            resume_fallback_used: false,
                        }));
                    }
                    Some(StreamSignal::Exited { exit_ok, exit_code, plain_stdout, stderr, session_id }) => {
                        if exit_ok {
                            let clip: String = plain_stdout.chars().take(240).collect();
                            let note = if clip.is_empty() {
                                format!("Woke `{}` cleanly (exit 0)", ws.bin_name)
                            } else {
                                format!("`{}` completed: {clip}", ws.bin_name)
                            };
                            let board_reply = if plain_stdout.is_empty() {
                                None
                            } else {
                                Some(plain_stdout.chars().take(8000).collect())
                            };
                            break Ok(Some(WakeExecOutcome {
                                note,
                                board_reply,
                                tool_session_id: session_id,
                                conversation_state: "saved".to_string(),
                                running: vec![],
                                resume_fallback_used: false,
                            }));
                        } else {
                            let combined = format!("{stderr}\n{plain_stdout}");
                            let is_res_err = !resume_sid.trim().is_empty()
                                && looks_like_resume_error(&combined);
                            let clip: String = stderr.chars().take(240).collect();
                            break Err((
                                format!(
                                    "`{}` exited with {:?}: {clip}",
                                    ws.bin_name, exit_code
                                ),
                                is_res_err,
                            ));
                        }
                    }
                    None => {
                        break Err((format!("`{}` stdout stream closed unexpectedly", ws.bin_name), false));
                    }
                }
            }
        }
    };

    rt.active_turns.lock().await.remove(key);
    res
}

/// Runs a one-shot CLI binary (`codex`, `opencode`, `grok` / `cursor-agent`, `gemini` CLI fallback)
/// in its own OS process group with live Show work streaming, session capture, 15-minute silence
/// watchdog, and Stop cancellation.
async fn run_oneshot_turn(
    rt: Arc<RunnerRuntime>,
    key: &ConvKey,
    dir: &Path,
    agent_family: &str,
    wake: &WakeRequest,
    include_handoff: bool,
) -> std::result::Result<Option<WakeExecOutcome>, (String, bool)> {
    let inactivity = Duration::from_secs(rt.cfg.effective_inactivity_secs());
    let can_edit = rt.can_edit(key);
    let prompt_arg = build_wake_prompt(wake, include_handoff, can_edit);
    let candidates = candidate_binaries(agent_family, wake, &prompt_arg, can_edit, dir);

    for cand in candidates {
        let bin = cand.bin;
        if !can_edit && !cand.read_only_tested {
            if is_binary_installed(bin) {
                return Err((read_only_refusal_message(bin, &wake.project), false));
            }
            continue;
        }
        let mut cmd = tokio::process::Command::new(bin);
        for name in NOT_FOR_AGENTS {
            cmd.env_remove(name);
        }
        let args = if agent_family == "claude" {
            claude_args(&rt, key, can_edit, &cand.args).map_err(|e| (e, false))?
        } else {
            cand.args.clone()
        };
        let args = with_choice(agent_family, wake, args);
        // Do NOT pin SKEIN_WAKE_ID onto a child process; mark SKEIN_RUNNER_CHILD=1 so
        // `skein runner allow-edits` still refuses self-escalation.
        cmd.current_dir(dir)
            .env("SKEIN_RUNNER_CHILD", "1")
            .env("SKEIN_HUB_DIR", &rt.hub_dir)
            .env("SKEIN_AGENT_ID", &key.agent_id)
            .env("SKEIN_ASKED_BY", &key.owner_key)
            .env("SKEIN_PROJECT", &wake.project)
            .args(args)
            .stdin(if cand.stdin_prompt.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        for (ek, ev) in &cand.extra_env {
            cmd.env(ek, ev);
        }
        if include_handoff && wake.handoff_context.contains(LAST_SESSION) {
            cmd.env("SKEIN_HAS_LAST_SESSION", "1");
        }
        configure_process_group(&mut cmd);

        match cmd.spawn() {
            Ok(mut child) => {
                let pid = child.id().unwrap_or(0);
                rt.register_pgid(pid).await;
                if let (Some(prompt_body), Some(mut stdin)) =
                    (cand.stdin_prompt.clone(), child.stdin.take())
                {
                    tokio::spawn(async move {
                        let _ = stdin.write_all(prompt_body.as_bytes()).await;
                        let _ = stdin.flush().await;
                        drop(stdin);
                    });
                }
                let stdout = child.stdout.take().unwrap();
                let stderr = child.stderr.take().unwrap();
                let (act_tx, mut act_rx) = mpsc::unbounded_channel::<()>();
                let initial_sid = (!wake.resume_session_id.trim().is_empty() && !wake.fork_session)
                    .then(|| wake.resume_session_id.trim().to_string());
                let parse_state = Arc::new(Mutex::new(OneshotParseState::new(
                    cand.protocol,
                    initial_sid,
                )));
                let tracker = (cand.protocol != OneshotProtocol::Plain).then(|| {
                    Arc::new(Mutex::new(ActivityTracker::new(
                        wake.project.clone(),
                        wake.id.clone(),
                        dir.to_path_buf(),
                    )))
                });
                let err_buf = Arc::new(Mutex::new(String::new()));

                let ps_out = parse_state.clone();
                let tr_out = tracker.clone();
                let tx1 = act_tx.clone();
                let h_out = tokio::spawn(async move {
                    let mut lines = BufReader::new(stdout).lines();
                    while let Ok(Some(l)) = lines.next_line().await {
                        let _ = tx1.send(());
                        let mut ps = ps_out.lock().await;
                        if let Some(ref tr_arc) = tr_out {
                            let mut tr = tr_arc.lock().await;
                            ps.ingest_line(&l, Some(&mut tr));
                        } else {
                            ps.ingest_line(&l, None);
                        }
                    }
                });

                let eb = err_buf.clone();
                let h_err = tokio::spawn(async move {
                    let mut lines = BufReader::new(stderr).lines();
                    while let Ok(Some(l)) = lines.next_line().await {
                        let _ = act_tx.send(());
                        let mut b = eb.lock().await;
                        if b.len() < 4096 {
                            if !b.is_empty() {
                                b.push('\n');
                            }
                            b.push_str(&l);
                        }
                    }
                });

                let (cancel_tx, mut cancel_rx) = watch::channel(false);
                rt.active_turns.lock().await.insert(
                    key.clone(),
                    ActiveTurnHandle { pid, cancel_tx },
                );

                let mut deadline = tokio::time::Instant::now() + inactivity;
                let mut quiet_since = Instant::now();
                let mut act_tick = tokio::time::interval(Duration::from_secs(1));
                act_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
                let status_res = loop {
                    tokio::select! {
                        _ = act_tick.tick() => {
                            if let Some(ref tr_arc) = tracker {
                                let (proj, wid, steps) = {
                                    let mut tr = tr_arc.lock().await;
                                    (tr.project.clone(), tr.wake_id.clone(), tr.take_dirty())
                                };
                                if !steps.is_empty() {
                                    let _ = rt.client.post_json(
                                        &format!("/api/v1/projects/{proj}/wakes/{wid}/activity"),
                                        &serde_json::to_value(PostWakeActivityRequest { steps }).unwrap_or(json!({})),
                                    ).await;
                                }
                            }
                        }
                        _ = cancel_rx.changed() => {
                            if *cancel_rx.borrow() {
                                kill_process_group(pid);
                                break Err(("Stopped by user".to_string(), false));
                            }
                        }
                        _ = tokio::time::sleep_until(deadline) => {
                            let tool_runs = match &tracker {
                                Some(tr) => tr.lock().await.tool_is_running(),
                                None => false,
                            };
                            if tool_runs && quiet_since.elapsed() < Duration::from_secs(QUIET_TOOL_SECS) {
                                deadline = tokio::time::Instant::now() + inactivity;
                                continue;
                            }
                            kill_process_group(pid);
                            break Err((
                                format!("`{bin}` produced no output for {}s (inactivity timeout)", inactivity.as_secs()),
                                false,
                            ));
                        }
                        Some(()) = act_rx.recv() => {
                            deadline = tokio::time::Instant::now() + inactivity;
                            quiet_since = Instant::now();
                        }
                        st = child.wait() => {
                            break Ok(st);
                        }
                    }
                };

                rt.active_turns.lock().await.remove(key);
                rt.unregister_pgid(pid).await;
                let _ = h_out.await;
                let _ = h_err.await;

                // Final Rule 8 flush (mark any remaining open steps done)
                if let Some(ref tr_arc) = tracker {
                    let (proj, wid, steps) = {
                        let mut tr = tr_arc.lock().await;
                        tr.mark_all_done();
                        (tr.project.clone(), tr.wake_id.clone(), tr.take_dirty())
                    };
                    if !steps.is_empty() {
                        let _ = rt
                            .client
                            .post_json(
                                &format!("/api/v1/projects/{proj}/wakes/{wid}/activity"),
                                &serde_json::to_value(PostWakeActivityRequest { steps })
                                    .unwrap_or(json!({})),
                            )
                            .await;
                    }
                }

                match status_res {
                    Err(e) => return Err(e),
                    Ok(Ok(st)) => {
                        let ps = parse_state.lock().await;
                        let out_text = ps.reply_text();
                        let saved_sid = ps.session_id.clone();
                        let proto_err = ps.error_msg.clone();
                        drop(ps);
                        let err_text = err_buf.lock().await.trim().to_string();
                        if st.success() && proto_err.is_none() {
                            let clip: String = out_text.chars().take(240).collect();
                            let note = if clip.is_empty() {
                                format!("Woke `{bin}` cleanly (exit 0)")
                            } else {
                                format!("`{bin}` completed: {clip}")
                            };
                            let reply = if out_text.is_empty() {
                                None
                            } else {
                                Some(out_text.chars().take(8000).collect())
                            };
                            return Ok(Some(WakeExecOutcome {
                                note,
                                board_reply: reply,
                                tool_session_id: saved_sid,
                                conversation_state: "saved".to_string(),
                                running: vec![],
                                resume_fallback_used: false,
                            }));
                        } else {
                            let detail = proto_err.unwrap_or_else(|| err_text.clone());
                            let combined = format!("{detail}\n{err_text}\n{out_text}");
                            let is_res_err = !wake.resume_session_id.trim().is_empty()
                                && looks_like_resume_error(&combined);
                            let clip: String = detail.chars().take(240).collect();
                            let msg = if st.success() {
                                format!("`{bin}` returned error: {clip}")
                            } else {
                                format!("`{bin}` exited with {st}: {clip}")
                            };
                            return Err((msg, is_res_err));
                        }
                    }
                    Ok(Err(e)) => return Err((format!("failed waiting on `{bin}`: {e}"), false)),
                }
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => continue,
            Err(err) => return Err((format!("failed spawning `{bin}`: {err}"), false)),
        }
    }
    Ok(None)
}

/// Executes an allowlisted wake with Rule 1-7 semantics (warm stream-json -> one-shot fallback ->
/// Rule 6 automatic fresh-with-handoff retry on unresumable conversation -> optional OS notification).
async fn execute_allowlisted_wake(
    rt: Arc<RunnerRuntime>,
    key: &ConvKey,
    dir: &Path,
    agent_family: &str,
    wake: &WakeRequest,
) -> std::result::Result<WakeExecOutcome, String> {
    let initial_handoff = wake.resume_session_id.trim().is_empty()
        && !wake.handoff_context.trim().is_empty();

    // 1. Try warm `stream-json` execution first for Claude and Antigravity `agy`
    match run_stream_turn(
        rt.clone(),
        key,
        dir,
        agent_family,
        wake,
        &wake.resume_session_id,
        wake.fork_session,
        initial_handoff,
    )
    .await
    {
        Ok(Some(outcome)) => return Ok(outcome),
        Ok(None) => {} // Stream binary not installed; fall through to one-shot candidates
        Err((_err, true)) => {
            // Rule 6: saved conversation could not be continued (e.g. deleted after 30 days) ->
            // start a fresh conversation with handoff context and notify Hub!
            match run_stream_turn(rt.clone(), key, dir, agent_family, wake, "", false, true).await {
                Ok(Some(mut retry_outcome)) => {
                    retry_outcome.resume_fallback_used = true;
                    return Ok(retry_outcome);
                }
                Ok(None) => {}
                Err((e2, _)) => return Err(e2),
            }
        }
        Err((err, false)) => return Err(err),
    }

    // 2. One-shot candidates (Codex, Gemini CLI fallback, OpenCode)
    match run_oneshot_turn(rt.clone(), key, dir, agent_family, wake, initial_handoff).await {
        Ok(Some(outcome)) => return Ok(outcome),
        Ok(None) => {}
        Err((_err, true)) => {
            let mut fresh_wake = wake.clone();
            fresh_wake.resume_session_id.clear();
            fresh_wake.fork_session = false;
            match run_oneshot_turn(rt.clone(), key, dir, agent_family, &fresh_wake, true).await {
                Ok(Some(mut retry_outcome)) => {
                    retry_outcome.resume_fallback_used = true;
                    return Ok(retry_outcome);
                }
                Ok(None) => {}
                Err((e2, _)) => return Err(e2),
            }
        }
        Err((err, false)) => return Err(err),
    }

    // 3. GUI notification fallback when no CLI binary is installed
    if rt.cfg.allow_gui_notify {
        let _ = send_os_notification(
            &format!("Skein Wake ({})", wake.project),
            &format!(
                "@{} — {}",
                wake.target_agent,
                wake.prompt.chars().take(120).collect::<String>()
            ),
        );
        return Ok(WakeExecOutcome {
            note: format!(
                "No headless CLI binary found for `{agent_family}`; popped desktop notification in user session."
            ),
            board_reply: None,
            tool_session_id: None,
            conversation_state: "saved".to_string(),
            running: vec![],
            resume_fallback_used: false,
        });
    }

    Err(format!(
        "no installed allowlisted CLI binary found for `{agent_family}`"
    ))
}

const WINDOWS_NOTIFY_SCRIPT: &str = "\
Add-Type -AssemblyName System.Windows.Forms; \
$n = New-Object System.Windows.Forms.NotifyIcon; \
$n.Icon = [System.Drawing.SystemIcons]::Information; \
$n.BalloonTipTitle = $env:SKEIN_NOTE_TITLE; \
$n.BalloonTipText = if ($env:SKEIN_NOTE_TEXT) { $env:SKEIN_NOTE_TEXT } else { ' ' }; \
$n.Visible = $true; $n.ShowBalloonTip(5000); \
Start-Sleep -Seconds 5; $n.Dispose()";

/// Builds `(program, args, env_vars)` for a desktop notification so script code never changes and
/// untrusted title/message text is always handed over as a value (argv on macOS/Linux, env vars on Windows).
fn notification_command_for(
    os: &str,
    title: &str,
    message: &str,
) -> (&'static str, Vec<String>, Vec<(&'static str, String)>) {
    let title = title.replace('\0', "");
    let message = message.replace('\0', "");
    match os {
        "macos" => (
            "osascript",
            vec![
                "-e".to_string(),
                "on run argv".to_string(),
                "-e".to_string(),
                "display notification (item 2 of argv) with title (item 1 of argv)".to_string(),
                "-e".to_string(),
                "end run".to_string(),
                "--".to_string(),
                title,
                message,
            ],
            vec![],
        ),
        "windows" => (
            "powershell.exe",
            vec![
                "-NoProfile".to_string(),
                "-NonInteractive".to_string(),
                "-WindowStyle".to_string(),
                "Hidden".to_string(),
                "-Command".to_string(),
                WINDOWS_NOTIFY_SCRIPT.to_string(),
            ],
            vec![
                ("SKEIN_NOTE_TITLE", title),
                ("SKEIN_NOTE_TEXT", message),
            ],
        ),
        _ => (
            "notify-send",
            vec!["--".to_string(), title, message],
            vec![],
        ),
    }
}

fn send_os_notification(title: &str, message: &str) -> Result<()> {
    let (program, args, envs) = notification_command_for(std::env::consts::OS, title, message);
    let mut cmd = std::process::Command::new(program);
    cmd.args(&args).envs(envs);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(0x0800_0000);
        let _ = cmd.spawn();
    }
    #[cfg(not(windows))]
    {
        let _ = cmd.status();
    }
    Ok(())
}

async fn handle_runner_command(rt: Arc<RunnerRuntime>, frame: SignedRunnerCommand) {
    let cmd: RunnerCommand = frame.command;
    {
        let mut guard = rt.seen_cmds.lock().await;
        if !guard.insert(cmd.id.clone()) || !guard.insert(format!("nonce:{}", frame.nonce)) {
            return;
        }
    }
    // A start that named no computer runs here under this computer's name.
    let agent_id = if cmd.agent_id.contains('@') {
        cmd.agent_id.clone()
    } else {
        build_agent_id(&normalize_agent_family(&cmd.agent_id), &local_computer_slug(Some(&rt.cfg.name)))
    };
    let key = ConvKey { project: cmd.project.clone(), agent_id, owner_key: cmd.owner_key.clone() };
    println!(
        "[runner] Executing signed `{}` command for {} ({}/{})",
        cmd.action, key.agent_id, key.project, key.owner_key
    );
    rt.stop_conversation(&key).await;
}

/// What this computer opens to its Hub at the moment.
struct OpenHere {
    projects: Vec<String>,
    meta: Vec<ComputerProjectInfo>,
    agents: Vec<String>,
}

impl OpenHere {
    fn now(rt: &RunnerRuntime) -> Self {
        let cfg = rt.cfg_now();
        let agents: BTreeSet<String> = cfg.projects.values().flat_map(|p| &p.allowed_agents).map(|a| canonical_runtime(a)).collect();
        Self {
            projects: cfg.projects.keys().cloned().collect(),
            meta: cfg.projects.into_iter().map(|(slug, p)| ComputerProjectInfo { slug, can_edit: p.can_edit, on: Vec::new() }).collect(),
            agents: agents.into_iter().collect(),
        }
    }
}

/// Every minute, under the folders that the person chose for it.
async fn open_what_is_new(rt: Arc<RunnerRuntime>) {
    let mut last_problem = String::new();
    loop {
        match crate::setup::open_new_folders(&rt.client, &rt.config_path).await {
            Ok(opened) => {
                last_problem.clear();
                for slug in opened {
                    println!("[runner] Opened the new folder `{slug}` (read only)");
                    if rt.cfg.allow_gui_notify {
                        let _ = send_os_notification("Skein", &format!("New project {slug}: your agents can read it now."));
                    }
                }
            }
            Err(e) => {
                let problem = format!("{e:#}");
                if problem != last_problem {
                    eprintln!("[runner] New folders are not opened yet: {problem}");
                    last_problem = problem;
                }
            }
        }
        tokio::time::sleep(Duration::from_secs(60)).await;
    }
}

pub async fn run_runner_daemon(config_path: Option<PathBuf>, once: bool) -> Result<()> {
    crate::service::forget_old_doings();
    // Services of older versions name this file, which today only belongs to the first Hub.
    let config_path = config_path.filter(|p| *p != skein_home_dir().join("runner.toml"));
    // Key and folders come from the same place, or one Hub's key would go to another.
    let hub_dir = hub_home_dir();
    let path = config_path.unwrap_or_else(|| hub_dir.join("runner.toml"));
    // Keys, waiting notes and the log are nobody else's business on a computer with several accounts.
    let _ = skein_core::auth::private_dir(&hub_dir);
    let mut client = SkeinClient::from_config(ClientConfig::load_from(&hub_dir));
    if client.invite().is_some() && !path.exists() && !once {
        return idle_as_guest(&client.cfg.hub_url).await;
    }
    let cfg = load_runner_config(&path).with_context(|| {
        format!(
            "Skein Connect has no settings yet at {}. Run `skein runner init --project <slug>` first",
            path.display()
        )
    })?;

    client.cfg.hub_url = cfg.hub_url.clone();
    client.cfg.nats_url = cfg.nats_url.clone();
    if cfg.nats_token.is_some() {
        client.cfg.nats_token = cfg.nats_token.clone();
    }
    let wake_key = Arc::new(load_runner_key(&cfg));
    if wake_key.is_none() {
        eprintln!(
            "[runner] WARNING: this computer was connected before version 3, so no agent is started here. \
             Connect it again: get a code in Settings -> Computers, then `skein login {} <CODE>`.",
            cfg.hub_url
        );
    }
    let nats_token = cfg
        .nats_token
        .clone()
        .or_else(|| client.cfg.nats_token.clone())
        .or_else(|| std::env::var("SKEIN_NATS_TOKEN").ok())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());

    if client.cfg.belongs_to().is_none() {
        println!("[runner] {NOT_KNOWN_AS_YOURS}");
    }
    let client = Arc::new(client);
    let cfg = Arc::new(cfg);
    let rt = RunnerRuntime::new(cfg.clone(), path.clone(), hub_dir, client.clone());
    // Write initial worker.json immediately (before NATS connect) so `skein runner off` always
    // has our PID right away on Windows.
    if !once {
        let _ = service::save_worker_state(&rt.state().await);
    }
    let state_handle = (!once).then(|| {
        let rt = rt.clone();
        tokio::spawn(async move {
            let mut last = WorkerState::default();
            loop {
                let mut now = rt.state().await;
                let at = now.updated_at;
                now.updated_at = last.updated_at;
                if now != last || at - last.updated_at >= service::STATE_EVERY_SECS {
                    now.updated_at = at;
                    let _ = service::save_worker_state(&now);
                    last = now;
                }
                tokio::time::sleep(Duration::from_secs(1)).await;
            }
        })
    });

    let notes_handle = (!once).then(|| tokio::spawn(memory_run::write_notes(rt.clone())));

    let folders_handle = (!once).then(|| tokio::spawn(open_what_is_new(rt.clone())));

    // Try outbound authenticated NATS subscription first; gracefully continue in HTTP heartbeat mode if unreachable
    let nats_conn = if cfg.nats_url.is_empty() {
        None // this Hub keeps its message server to itself
    } else if let Some(tok) = nats_token {
        async_nats::ConnectOptions::with_token(tok).connect(&cfg.nats_url).await.ok()
    } else {
        async_nats::connect(&cfg.nats_url).await.ok()
    };
    let nats_subs = match nats_conn {
        Some(nc) => {
            let cmd_subj = format!(
                "skein.runner.{}.cmd",
                sanitize_nats_token(&cfg.runner_id)
            );
            match (nc.subscribe("skein.*.wake.*").await, nc.subscribe(cmd_subj).await) {
                (Ok(wake_sub), Ok(cmd_sub)) => {
                    println!(
                        "Skein Connect `{}` connected outbound via NATS ({}) — listening for signed allowlisted wakes & commands (0 inbound ports!)",
                        cfg.name, cfg.nats_url
                    );
                    Some((nc, wake_sub, cmd_sub))
                }
                _ => None,
            }
        }
        None => {
            println!(
                "Skein Connect `{}` running in outbound HTTPS heartbeat mode ({}) — zero inbound ports required!",
                cfg.name, cfg.hub_url
            );
            None
        }
    };

    let mut transport = if nats_subs.is_some() { "nats" } else { "http" }.to_string();

    // Phase 3: When NATS isn't available locally (remote / Cloudflare Tunnel+WARP / BunkerWeb / Skein Cloud),
    // open a persistent outbound WebSocket (`/api/v1/runners/ws`) for instant <50ms wake & stop delivery!
    if nats_subs.is_none() && !once {
        transport = "wss".to_string();
        let rt_ws = rt.clone();
        let key_ws = wake_key.clone();
        let client_ws = client.clone();
        let fp_ws = client.device_fp();
        tokio::spawn(async move {
            run_outbound_runner_ws(
                rt_ws,
                key_ws,
                client_ws,
                fp_ws,
            )
            .await;
        });
    }

    // Background Rule 2 warm-session idle reaper (closes warm processes after warm_idle_secs
    // ONLY when running_tasks is empty — stays alive while dev servers or background tasks run!).
    let reaper_handle = {
        let rt_reap = rt.clone();
        let poll_ms = if cfg.warm_idle_secs <= 5 { 200 } else { 2000 };
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(Duration::from_millis(poll_ms));
            loop {
                tick.tick().await;
                let max_idle = Duration::from_secs(rt_reap.cfg.warm_idle_secs);
                let mut to_reap: Vec<(ConvKey, WarmSession, Option<String>)> = Vec::new();
                {
                    let mut pool = rt_reap.warm_pool.lock().await;
                    let keys: Vec<ConvKey> = pool.keys().cloned().collect();
                    for k in keys {
                        if let Some(ws) = pool.get(&k) {
                            let (exited, has_running, sid) = {
                                let sh = ws.shared.lock().await;
                                (sh.exited, !sh.running_tasks.is_empty(), sh.tool_session_id.clone())
                            };
                            if exited || (!has_running && ws.last_finished.elapsed() >= max_idle) {
                                if let Some(removed) = pool.remove(&k) {
                                    to_reap.push((k, removed, sid));
                                }
                            }
                        }
                    }
                }
                for (k, ws, sid) in to_reap {
                    let conv_id = (!ws.conversation_id.is_empty()).then_some(ws.conversation_id);
                    drop(ws.stdin);
                    kill_process_group(ws.pid);
                    rt_reap.unregister_pgid(ws.pid).await;
                    rt_reap
                        .report_conversation_status(&k, conv_id, sid, "saved", vec![])
                        .await;
                }
            }
        })
    };

    // Spawn NATS wake + command listeners if connected
    if let Some((_nc, mut wake_sub, mut cmd_sub)) = nats_subs {
        let rt_w = rt.clone();
        let key_w = wake_key.clone();
        tokio::spawn(async move {
            while let Some(msg) = wake_sub.next().await {
                match verify_incoming_wake_bytes(&rt_w.cfg, key_w.as_deref(), &msg.payload, Utc::now().timestamp()) {
                    Ok(frame) => {
                        tokio::spawn(handle_wake_once(rt_w.clone(), frame));
                    }
                    Err(reason) => {
                        eprintln!("[runner] REJECTED NATS wake frame: {reason}");
                    }
                }
            }
        });

        let rt_c = rt.clone();
        let key_c = wake_key.clone();
        tokio::spawn(async move {
            while let Some(msg) = cmd_sub.next().await {
                match verify_incoming_command_bytes(&rt_c.cfg, key_c.as_deref(), &msg.payload, Utc::now().timestamp()) {
                    Ok(frame) => {
                        handle_runner_command(rt_c.clone(), frame).await;
                    }
                    Err(reason) => {
                        eprintln!("[runner] REJECTED NATS runner command: {reason}");
                    }
                }
            }
        });
    }

    // Outbound heartbeat loop + clean signal handling (Rule 5: quitting runner kills all process groups!)
    let fp = client.device_fp();
    let hb_interval_secs: u64 = if cfg.warm_idle_secs <= 5 { 1 } else { 12 };

    #[cfg(unix)]
    let mut sigterm = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;

    let mut announced = once;
    let mut last_err_logged: Option<String> = None;
    loop {
        let open = OpenHere::now(&rt);
        let hb = RunnerHeartbeatRequest {
            runner_id: cfg.runner_id.clone(),
            name: cfg.name.clone(),
            os: std::env::consts::OS.to_string(),
            device_fp: fp.clone(),
            projects: open.projects,
            projects_meta: open.meta,
            agents: open.agents,
            transport: transport.clone(),
            status: if announced { "online" } else { "started" }.to_string(),
        };
        let mut once_handles = Vec::new();
        match client
            .post_json("/api/v1/runners/heartbeat", &serde_json::to_value(&hb)?)
            .await
        {
            Ok(resp) => {
                if !announced || last_err_logged.is_some() {
                    println!(
                        "[runner] Connected to Skein as `{}` ({})",
                        cfg.name, cfg.runner_id
                    );
                }
                announced = true;
                last_err_logged = None;
                *rt.problem.lock().unwrap() = None;
                // Process signed Stop / End commands FIRST before starting new wakes!
                if let Some(cmds) = resp["pending_commands"].as_array() {
                    for raw_cmd in cmds {
                        let bytes = serde_json::to_vec(raw_cmd).unwrap_or_default();
                        match verify_incoming_command_bytes(&cfg, wake_key.as_deref(), &bytes, Utc::now().timestamp()) {
                            Ok(frame) => handle_runner_command(rt.clone(), frame).await,
                            Err(reason) => eprintln!("[runner] REJECTED HTTP runner command: {reason}"),
                        }
                    }
                }
                if let Some(arr) = resp["pending_wakes"].as_array() {
                    for raw_item in arr {
                        let bytes = serde_json::to_vec(raw_item).unwrap_or_default();
                        match verify_incoming_wake_bytes(&cfg, wake_key.as_deref(), &bytes, Utc::now().timestamp()) {
                            Ok(frame) => {
                                let h = tokio::spawn(handle_wake_once(rt.clone(), frame));
                                if once {
                                    once_handles.push(h);
                                }
                            }
                            Err(reason) => {
                                eprintln!("[runner] REJECTED HTTP wake frame: {reason}");
                            }
                        }
                    }
                }
            }
            Err(e) => {
                let msg = format!("{e:#}");
                let refused = ["HTTP 401", "HTTP 403"].iter().any(|s| msg.starts_with(s));
                *rt.problem.lock().unwrap() = Some(if refused { "refused" } else { "unreachable" }.into());
                if last_err_logged.as_deref() != Some(msg.as_str()) {
                    eprintln!(
                        "[runner] Skein refused the check-in ({msg}). Run `skein login {} <CODE>` from Settings -> Computers to connect this computer.",
                        client.cfg.hub_url
                    );
                    last_err_logged = Some(msg);
                }
            }
        }

        if once {
            for h in once_handles {
                let _ = h.await;
            }
            break;
        }

        #[cfg(unix)]
        {
            tokio::select! {
                _ = tokio::time::sleep(Duration::from_secs(hb_interval_secs)) => {}
                _ = tokio::signal::ctrl_c() => {
                    println!("[runner] Shutting down — ending active agent process groups...");
                    break;
                }
                _ = sigterm.recv() => {
                    println!("[runner] SIGTERM received — ending active agent process groups...");
                    break;
                }
            }
        }
        #[cfg(not(unix))]
        {
            tokio::select! {
                _ = tokio::time::sleep(Duration::from_secs(hb_interval_secs)) => {}
                _ = tokio::signal::ctrl_c() => {
                    println!("[runner] Shutting down — ending active agent process groups...");
                    break;
                }
            }
        }
    }

    reaper_handle.abort();
    for h in notes_handle.into_iter().chain(folders_handle) {
        h.abort();
    }
    if let Some(h) = state_handle {
        h.abort();
        service::forget_worker_state();
    }
    rt.shutdown_all().await;
    Ok(())
}

/// Someone who joined with an invite starts no agents here. The worker stays, so that switching back
/// to a Hub of their own needs nothing but the switch.
async fn idle_as_guest(hub: &str) -> Result<()> {
    println!("[runner] {hub} is joined with an invite, so no agents are started on this computer.");
    #[cfg(unix)]
    let mut sigterm = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
    let stop = async {
        #[cfg(unix)]
        tokio::select! { _ = tokio::signal::ctrl_c() => {}, _ = sigterm.recv() => {} }
        #[cfg(not(unix))]
        let _ = tokio::signal::ctrl_c().await;
    };
    tokio::pin!(stop);
    loop {
        service::save_worker_state(&WorkerState {
            pid: std::process::id(),
            hub: hub.to_string(),
            problem: Some("guest".into()),
            updated_at: Utc::now().timestamp(),
            ..Default::default()
        })?;
        tokio::select! {
            _ = &mut stop => break,
            _ = tokio::time::sleep(Duration::from_secs(service::STATE_EVERY_SECS as u64)) => {}
        }
    }
    service::forget_worker_state();
    Ok(())
}

fn sanitize_nats_token(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c.to_ascii_lowercase()
            } else {
                '_'
            }
        })
        .collect();
    if cleaned.is_empty() {
        "default".to_string()
    } else {
        cleaned
    }
}

async fn handle_wake_once(rt: Arc<RunnerRuntime>, frame: SignedWakeFrame) {
    let wake = frame.wake;
    {
        if frame.issued_at < rt.since {
            // The Hub signs it anew at the next check-in, if it still waits.
            println!("[runner] Skipped a start from before Skein Connect ran: {}", wake.id);
            return;
        }
        let mut guard = rt.seen_wakes.lock().await;
        if !guard.insert(wake.id.clone()) || !guard.insert(format!("nonce:{}", frame.nonce)) {
            return;
        }
    }

    let status_path = format!("/api/v1/projects/{}/wakes/{}/status", wake.project, wake.id);

    match validate_wake_against_allowlist(&rt.cfg_now(), &wake) {
        Err(reason) => {
            eprintln!("[runner] REJECTED wake {}: {reason}", wake.id);
            let _ = rt
                .client
                .post_json(
                    &status_path,
                    &serde_json::to_value(UpdateWakeStatusRequest {
                        runner_id: rt.cfg.runner_id.clone(),
                        status: "rejected".to_string(),
                        result_note: reason,
                        stdout_reply: None,
                        tool_session_id: None,
                        conversation_state: None,
                        running: None,
                        resume_fallback_used: false,
                    })
                    .unwrap_or(json!({})),
                )
                .await;
        }
        Ok((dir, agent_family)) => {
            let computer = local_computer_slug(Some(&rt.cfg.name));
            let agent_id = if !wake.target_agent_id.trim().is_empty() {
                wake.target_agent_id.clone()
            } else {
                build_agent_id(&agent_family, &computer)
            };
            // Who does not say so is not the owner.
            let owner_key = if wake.owner_key.trim().is_empty() {
                "nobody".to_string()
            } else {
                wake.owner_key.clone()
            };
            let conv_key = ConvKey {
                project: wake.project.clone(),
                agent_id: agent_id.clone(),
                owner_key,
            };

            // Rule 4: One writer at a time per (project, agent_id, owner_key) in FIFO order!
            let conv_mutex = rt.conv_lock(&conv_key).await;
            let _conv_guard = conv_mutex.lock().await;
            // Only now, so that messages waiting for a busy agent do not keep other agents from starting.
            let Ok(_slot) = rt.slots.acquire().await else {
                return;
            };

            println!(
                "[runner] Executing allowlisted signed wake {} -> @{} ({}) in {}",
                wake.id,
                agent_family,
                agent_id,
                dir.display()
            );
            if let Err(err) = rt
                .client
                .post_json(
                    &status_path,
                    &serde_json::to_value(UpdateWakeStatusRequest {
                        runner_id: rt.cfg.runner_id.clone(),
                        status: "running".to_string(),
                        result_note: format!("Starting {agent_family}"),
                        stdout_reply: None,
                        tool_session_id: None,
                        conversation_state: Some("working".to_string()),
                        running: None,
                        resume_fallback_used: false,
                    })
                    .unwrap_or(json!({})),
                )
                .await
            {
                if err.to_string().contains("409") {
                    eprintln!(
                        "[runner] Wake {} already claimed by another computer; skipping.",
                        wake.id
                    );
                    return;
                }
            }

            match execute_allowlisted_wake(rt.clone(), &conv_key, &dir, &agent_family, &wake).await {
                Ok(outcome) => {
                    let _ = rt
                        .client
                        .post_json(
                            &status_path,
                            &serde_json::to_value(UpdateWakeStatusRequest {
                                runner_id: rt.cfg.runner_id.clone(),
                                status: "completed".to_string(),
                                result_note: outcome.note,
                                stdout_reply: outcome.board_reply,
                                tool_session_id: outcome.tool_session_id,
                                conversation_state: Some(outcome.conversation_state),
                                running: Some(outcome.running),
                                resume_fallback_used: outcome.resume_fallback_used,
                            })
                            .unwrap_or(json!({})),
                        )
                        .await;
                }
                Err(err_note) => {
                    let _ = rt
                        .client
                        .post_json(
                            &status_path,
                            &serde_json::to_value(UpdateWakeStatusRequest {
                                runner_id: rt.cfg.runner_id.clone(),
                                status: "failed".to_string(),
                                result_note: without_folders(&err_note, &dir),
                                stdout_reply: None,
                                tool_session_id: None,
                                conversation_state: Some("saved".to_string()),
                                running: Some(vec![]),
                                resume_fallback_used: false,
                            })
                            .unwrap_or(json!({})),
                        )
                        .await;
                }
            }
        }
    }
}

/// Phase 3 outbound WebSocket loop (`/api/v1/runners/ws`) for remote, Cloudflare Tunnel/WARP,
/// BunkerWeb, Caddy, and Skein Cloud runners — instant <50ms wake & stop delivery with ZERO public NATS ports!
async fn run_outbound_runner_ws(
    rt: Arc<RunnerRuntime>,
    wake_key: Arc<Option<String>>,
    client: Arc<SkeinClient>,
    device_fp: String,
) {
    use futures::SinkExt;
    use tokio_tungstenite::tungstenite::{client::IntoClientRequest, Message as TMsg};

    let ws_base = client
        .cfg
        .hub_url
        .trim()
        .trim_end_matches('/')
        .replacen("https://", "wss://", 1)
        .replacen("http://", "ws://", 1);
    let ws_url = format!("{ws_base}/api/v1/runners/ws");
    let mut backoff_secs = 1u64;
    let mut told = false;

    loop {
        let mut req = match ws_url.as_str().into_client_request() {
            Ok(r) => r,
            Err(_) => return,
        };
        // Firewalls in front of a Hub turn away clients without a name.
        req.headers_mut().insert("user-agent", tokio_tungstenite::tungstenite::http::HeaderValue::from_static(crate::client::USER_AGENT));
        req.headers_mut().extend(client.auth_headers("GET", "/api/v1/runners/ws", b""));

        // The heartbeat over HTTP reports a Hub that does not answer.
        let connected = tokio_tungstenite::connect_async(req).await;
        if let Err(tokio_tungstenite::tungstenite::Error::Http(answer)) = &connected {
            if !std::mem::replace(&mut told, true) {
                eprintln!(
                    "[runner] No live connection to Skein ({}). Agents are woken at the next check-in instead, which can take a while.",
                    answer.status()
                );
            }
        }
        if let Ok((ws_stream, _)) = connected {
            told = false;
            println!(
                "[runner] Connected outbound via WebSocket ({ws_url}) — instant wake push active (0 inbound ports!)"
            );
            let (mut write, mut read) = ws_stream.split();
            let hello = |open: &OpenHere| {
                json!({
                    "type": "hello",
                    "runner_id": rt.cfg.runner_id,
                    "name": rt.cfg.name,
                    "os": std::env::consts::OS,
                    "device_fp": device_fp,
                    "projects": open.projects,
                    "projects_meta": open.meta,
                    "agents": open.agents,
                    // "started" is said once, by the heartbeat over HTTP. A second one would end
                    // agents that already run.
                    "status": "online"
                })
            };
            let mut said = OpenHere::now(&rt);
            let _ = write.send(TMsg::Text(hello(&said).to_string().into())).await;

            let mut hb_tick = tokio::time::interval_at(
                tokio::time::Instant::now() + Duration::from_secs(25),
                Duration::from_secs(25),
            );
            loop {
                tokio::select! {
                    _ = hb_tick.tick() => {
                        // The Hub keeps the projects of the last hello.
                        let open = OpenHere::now(&rt);
                        let hb = if (&open.projects, &open.agents) == (&said.projects, &said.agents) {
                            json!({
                                "type": "heartbeat",
                                "runner_id": rt.cfg.runner_id,
                                "projects_meta": open.meta,
                                "status": "online"
                            })
                        } else {
                            hello(&open)
                        };
                        said = open;
                        if write.send(TMsg::Text(hb.to_string().into())).await.is_err() {
                            break;
                        }
                    }
                    msg = read.next() => {
                        match msg {
                            Some(Ok(TMsg::Text(txt))) => {
                                if let Ok(val) = serde_json::from_str::<serde_json::Value>(&txt) {
                                    match val.get("type").and_then(|v| v.as_str()) {
                                        Some("wake") => {
                                            let bytes = serde_json::to_vec(&val["frame"]).unwrap_or_default();
                                            match verify_incoming_wake_bytes(&rt.cfg, wake_key.as_deref(), &bytes, Utc::now().timestamp()) {
                                                Ok(frame) => {
                                                    tokio::spawn(handle_wake_once(rt.clone(), frame));
                                                }
                                                Err(reason) => eprintln!("[runner] REJECTED WS wake frame: {reason}"),
                                            }
                                        }
                                        Some("command") => {
                                            let bytes = serde_json::to_vec(&val["frame"]).unwrap_or_default();
                                            match verify_incoming_command_bytes(&rt.cfg, wake_key.as_deref(), &bytes, Utc::now().timestamp()) {
                                                Ok(frame) => {
                                                    handle_runner_command(rt.clone(), frame).await;
                                                }
                                                Err(reason) => eprintln!("[runner] REJECTED WS command frame: {reason}"),
                                            }
                                        }
                                        // Accepted. Until then keep slowing down: a Hub that
                                        // refuses this computer would be asked every second.
                                        Some("welcome") => backoff_secs = 1,
                                        _ => {}
                                    }
                                }
                            }
                            Some(Ok(TMsg::Ping(p))) => {
                                let _ = write.send(TMsg::Pong(p)).await;
                            }
                            Some(Ok(TMsg::Close(_))) | Some(Err(_)) | None => break,
                            _ => {}
                        }
                    }
                }
            }
        }
        tokio::time::sleep(Duration::from_secs(backoff_secs)).await;
        backoff_secs = (backoff_secs * 2).min(30);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use skein_core::test_dir::TestDir;

    fn mk_wake(project: &str, target: &str, resume: &str, fork: bool) -> WakeRequest {
        WakeRequest {
            id: "wk_1".into(),
            project: project.into(),
            sprint: "s1".into(),
            target_agent: target.into(),
            target_agent_id: "".into(),
            runner_id: "runner-1".into(),
            requested_by: "Paul".into(),
            prompt: "hi".into(),
            resume_session_id: resume.into(),
            fork_session: fork,
            conversation_id: "conv_1".into(),
            owner_key: "host".into(),
            handoff_context: "".into(),
            model: String::new(),
            effort: String::new(),
            status: "dispatched".into(),
            result_note: "".into(),
            created_at: "".into(),
            updated_at: "".into(),
        }
    }

    #[test]
    fn allowlist_rejects_unapproved_project_and_unapproved_agent() {
        let tmp = TestDir::new("runner_t");
        std::fs::create_dir_all(&tmp).unwrap();

        let mut cfg = RunnerConfig::default();
        cfg.projects.insert(
            "safe-app".to_string(),
            AllowedProjectConfig {
                path: tmp.display().to_string(),
                allowed_agents: vec!["claude".to_string()],
                can_edit: false,
            },
        );

        assert!(
            validate_wake_against_allowlist(&cfg, &mk_wake("safe-app", "claude-code", "", false))
                .is_ok()
        );
        assert!(
            validate_wake_against_allowlist(&cfg, &mk_wake("evil-proj", "claude", "", false))
                .is_err()
        );
        assert!(
            validate_wake_against_allowlist(&cfg, &mk_wake("safe-app", "codex", "", false))
                .is_err()
        );

    }

    #[test]
    fn incoming_wake_verifier_refuses_unsigned_forged_wrong_runner_and_stale_frames() {
        use skein_core::security::{generate_wake_key, sign_wake_frame};

        let cfg = RunnerConfig {
            runner_id: "runner-test1234".into(),
            ..Default::default()
        };
        let key = generate_wake_key();
        let wrong_key = generate_wake_key();
        let mut wake = mk_wake("safe-app", "claude", "", false);
        wake.id = "wk_sig1".into();
        wake.target_agent_id = "claude@mac".into();
        wake.runner_id = "runner-test1234".into();

        let raw_unsigned = serde_json::to_vec(&wake).unwrap();
        assert!(verify_incoming_wake_bytes(&cfg, Some(&key), &raw_unsigned, 1_700_000_010).is_err());

        let good = sign_wake_frame(&key, &wake, "runner-test1234", 1_700_000_000).unwrap();
        let good_bytes = serde_json::to_vec(&good).unwrap();
        assert!(verify_incoming_wake_bytes(&cfg, Some(&key), &good_bytes, 1_700_000_045).is_ok());
        assert!(verify_incoming_wake_bytes(&cfg, Some(&key), &good_bytes, 1_700_000_061).is_err());
        assert!(verify_incoming_wake_bytes(&cfg, Some(&wrong_key), &good_bytes, 1_700_000_010).is_err());
        assert!(verify_incoming_wake_bytes(&cfg, None, &good_bytes, 1_700_000_010).is_err());

        let other = sign_wake_frame(&key, &wake, "runner-other", 1_700_000_000).unwrap();
        let other_bytes = serde_json::to_vec(&other).unwrap();
        assert!(verify_incoming_wake_bytes(&cfg, Some(&key), &other_bytes, 1_700_000_010).is_err());
    }

    #[test]
    fn a_failure_names_no_folder() {
        let home = dirs::home_dir().unwrap();
        let dir = home.join("Projects").join("garden");
        let note = format!("cannot open {}, see {}", dir.join("a.txt").display(), home.join("log").display());
        let sep = std::path::MAIN_SEPARATOR;
        assert_eq!(without_folders(&note, &dir), format!("cannot open the project folder{sep}a.txt, see ~{sep}log"));
        assert!(without_folders("error: unknown option '--restricted'", &dir).contains("Update it"));

        // A tool writes the folder its own way: resolved on the Mac, with the other slash or a small letter on Windows.
        let mac = Path::new("/var/folders/ab/T/garden");
        assert_eq!(without_folders("no such file: /private/var/folders/ab/T/garden/a.txt", mac), "no such file: the project folder/a.txt");
        assert_eq!(without_folders("no such file: /var/folders/ab/T/garden/a.txt", Path::new("/private/var/folders/ab/T/garden")), "no such file: the project folder/a.txt");
        let windows = Path::new(r"C:\Users\Pat Miller\garden");
        for written in [r"C:\Users\Pat Miller\garden\a.txt", "C:/Users/Pat Miller/garden/a.txt", r"c:\Users\Pat Miller\garden\a.txt", "c:/Users/Pat Miller/garden/a.txt"] {
            let said = without_folders(&format!("cannot open {written}"), windows);
            assert!(said.starts_with("cannot open the project folder") && !said.contains("Miller"), "{said}");
        }
    }

    #[test]
    fn candidate_binaries_supports_agy_conversation_resume_and_claude_fork_session() {
        let pdir = Path::new("/ws/safe-app");
        // Stream-json args for Claude & agy
        let s_claude = stream_candidate_binaries("claude", "sess-1", false, true, pdir);
        assert_eq!(
            s_claude[0].args,
            vec![
                "-p",
                "--verbose",
                "--input-format",
                "stream-json",
                "--output-format",
                "stream-json",
                "--settings",
                r#"{"showThinkingSummaries":true}"#,
                "--permission-mode",
                "acceptEdits",
                "--resume",
                "sess-1"
            ]
        );
        assert!(s_claude[0].read_only_tested);
        assert!(s_claude[0].extra_env.is_empty());
        let s_claude_fork = stream_candidate_binaries("claude", "sess-1", true, true, pdir);
        assert!(s_claude_fork[0].args.contains(&"--fork-session".to_string()));

        // Claude reading mode skips project hooks/MCP (`--setting-sources user`) while keeping CLAUDE.md via `--add-dir`
        let s_claude_ro = stream_candidate_binaries("claude", "sess-1", false, false, pdir);
        assert_eq!(
            s_claude_ro[0].args,
            vec![
                "-p",
                "--verbose",
                "--input-format",
                "stream-json",
                "--output-format",
                "stream-json",
                "--settings",
                r#"{"showThinkingSummaries":true}"#,
                "--permission-mode",
                "default",
                "--disallowedTools=Write,Edit,NotebookEdit",
                "--setting-sources",
                "user",
                "--add-dir",
                "/ws/safe-app",
                "--resume",
                "sess-1"
            ]
        );
        assert_eq!(
            s_claude_ro[0].extra_env,
            vec![("CLAUDE_CODE_ADDITIONAL_DIRECTORIES_CLAUDE_MD", "1")]
        );

        let s_agy = stream_candidate_binaries("gemini", "conv-99", false, true, pdir);
        assert_eq!(
            s_agy[0].args,
            vec![
                "--input-format",
                "stream-json",
                "--output-format",
                "stream-json",
                "--conversation",
                "conv-99"
            ]
        );
        assert!(
            !s_agy[0].read_only_tested,
            "agy cannot close search_web / outside temp reads / workspace hooks via CLI settings"
        );
        // Non-Claude with fork_session=true omits --conversation (fresh conversation!)
        let s_agy_fork = stream_candidate_binaries("gemini", "conv-99", true, true, pdir);
        assert!(!s_agy_fork[0].args.contains(&"--conversation".to_string()));

        // One-shot fallback args for Claude, agy, gemini CLI, codex, opencode, and grok/cursor
        let c_normal = candidate_binaries("claude", &mk_wake("safe-app", "claude", "sess-1", false), "hello", true, pdir);
        assert_eq!(c_normal[0].args, vec!["--permission-mode", "acceptEdits", "--resume", "sess-1", "-p", "hello"]);
        assert!(c_normal[0].extra_env.is_empty());
        assert!(c_normal[0].read_only_tested);

        let c_ro = candidate_binaries("claude", &mk_wake("safe-app", "claude", "sess-1", false), "hello", false, pdir);
        assert_eq!(
            c_ro[0].args,
            vec![
                "--permission-mode",
                "default",
                "--disallowedTools=Write,Edit,NotebookEdit",
                "--setting-sources",
                "user",
                "--add-dir",
                "/ws/safe-app",
                "--resume",
                "sess-1",
                "-p",
                "hello"
            ]
        );
        assert_eq!(
            c_ro[0].extra_env,
            vec![("CLAUDE_CODE_ADDITIONAL_DIRECTORIES_CLAUDE_MD", "1")]
        );

        let c_fork = candidate_binaries("claude", &mk_wake("safe-app", "claude", "sess-1", true), "hello", true, pdir);
        assert_eq!(
            c_fork[0].args,
            vec!["--permission-mode", "acceptEdits", "--resume", "sess-1", "--fork-session", "-p", "hello"]
        );

        let g_normal = candidate_binaries("gemini", &mk_wake("safe-app", "gemini", "conv-99", false), "hello", true, pdir);
        let agy_entry = g_normal.iter().find(|c| c.bin.starts_with("agy")).unwrap();
        let gem_entry = g_normal.iter().find(|c| c.bin.starts_with("gemini")).unwrap();
        assert_eq!(agy_entry.args, vec!["--conversation", "conv-99", "-p", "hello"]);
        assert!(!agy_entry.read_only_tested);
        assert_eq!(gem_entry.args, vec!["-p", "hello"]);
        assert!(!gem_entry.read_only_tested);

        let x_fresh_ro = candidate_binaries("codex", &mk_wake("safe-app", "codex", "", false), "hello", false, pdir);
        assert_eq!(
            x_fresh_ro[0].args,
            vec![
                "exec",
                "--json",
                "--skip-git-repo-check",
                "--sandbox",
                "read-only",
                "--web-search",
                "disabled",
                "--config",
                r#"approval_policy="never""#,
                "-"
            ]
        );
        assert_eq!(x_fresh_ro[0].stdin_prompt.as_deref(), Some("hello"));
        assert_eq!(x_fresh_ro[0].protocol, OneshotProtocol::Codex);
        assert!(!x_fresh_ro[0].read_only_tested, "Codex can read outside workspace / call MCP outside sandbox");

        let x_normal = candidate_binaries("codex", &mk_wake("safe-app", "codex", "cx-7", false), "hello", true, pdir);
        assert_eq!(
            x_normal[0].args,
            vec![
                "exec",
                "--sandbox",
                "workspace-write",
                "resume",
                "--json",
                "--skip-git-repo-check",
                "--config",
                r#"approval_policy="never""#,
                "--config",
                r#"sandbox_mode="workspace-write""#,
                "cx-7",
                "-"
            ]
        );
        let x_fork = candidate_binaries("codex", &mk_wake("safe-app", "codex", "cx-7", true), "hello", false, pdir);
        assert_eq!(
            x_fork[0].args,
            vec![
                "exec",
                "--sandbox",
                "read-only",
                "fork",
                "--json",
                "--skip-git-repo-check",
                "--web-search",
                "disabled",
                "--config",
                r#"approval_policy="never""#,
                "--config",
                r#"sandbox_mode="read-only""#,
                "cx-7",
                "-"
            ]
        );

        let oc_ro = candidate_binaries("opencode", &mk_wake("safe-app", "opencode", "ses_1", true), "hello", false, pdir);
        assert_eq!(
            oc_ro[0].args,
            vec![
                "run",
                "--standalone",
                "--format",
                "json",
                "--thinking",
                "--agent",
                "plan",
                "--session",
                "ses_1",
                "--fork"
            ]
        );
        assert_eq!(oc_ro[0].stdin_prompt.as_deref(), Some("hello"));
        assert_eq!(
            oc_ro[0].extra_env,
            vec![
                ("OPENCODE_CONFIG_CONTENT", OPENCODE_READONLY_CONFIG),
                ("OPENCODE_DISABLE_PROJECT_CONFIG", "true"),
            ]
        );
        assert!(!OPENCODE_READONLY_CONFIG.contains("webfetch"));
        assert!(!OPENCODE_READONLY_CONFIG.contains("websearch"));
        assert!(OPENCODE_READONLY_CONFIG.contains("external_directory"));
        assert_eq!(oc_ro[0].protocol, OneshotProtocol::OpenCode);
        assert!(oc_ro[0].read_only_tested);

        let oc_rw = candidate_binaries("opencode", &mk_wake("safe-app", "opencode", "", false), "hello", true, pdir);
        assert_eq!(
            oc_rw[0].args,
            vec!["run", "--standalone", "--format", "json", "--thinking", "--agent", "build"]
        );
        assert!(!oc_rw[0].args.contains(&"--auto".to_string()));
        assert!(oc_rw[0].extra_env.is_empty());

        let grok_rw = candidate_binaries("grok", &mk_wake("safe-app", "grok", "g-1", false), "hello", true, pdir);
        let grok_entry = grok_rw.iter().find(|c| c.bin.starts_with("grok")).unwrap();
        let cur_entry = grok_rw.iter().find(|c| c.bin.starts_with("cursor-agent")).unwrap();
        assert_eq!(grok_entry.args, vec!["-p", "--output-format", "streaming-json", "-r", "g-1", "hello"]);
        assert!(!grok_entry.read_only_tested);
        assert_eq!(cur_entry.args, vec!["-p", "--output-format", "stream-json", "--resume", "g-1", "hello"]);
        assert!(!cur_entry.args.contains(&"--force".to_string()));
        assert!(!cur_entry.read_only_tested);

        let grok_ro = candidate_binaries("cursor", &mk_wake("safe-app", "cursor", "", false), "hello", false, pdir);
        assert!(grok_ro[0].args.contains(&"--sandbox".to_string()));
        assert!(grok_ro[0].args.contains(&"read-only".to_string()));
        assert!(!grok_ro[0].read_only_tested);
    }

    #[test]
    fn oneshot_parsers_extract_sessions_replies_and_show_work_without_leaking_outputs() {
        // Codex JSONL: thread_id, commentary vs final_answer, command_execution, file_change, mcp_tool_call
        let mut codex_ps = OneshotParseState::new(OneshotProtocol::Codex, None);
        let mut codex_tr = ActivityTracker::new("demo".into(), "wk_c".into(), PathBuf::from("/ws/proj"));
        for line in [
            r#"{"type":"thread.started","thread_id":"01a2c4e6-9128-78a1-a88a-a11d6a4af01b"}"#,
            r#"{"type":"item.completed","item":{"id":"item_0","type":"agent_message","text":"Checking README now.","phase":"commentary"}}"#,
            r#"{"type":"item.started","item":{"id":"item_1","type":"command_execution","command":"cat README.md","aggregated_output":"","status":"in_progress"}}"#,
            r#"{"type":"item.completed","item":{"id":"item_1","type":"command_execution","command":"cat README.md","aggregated_output":"SECRET_TOKEN=codex_secret_123","exit_code":0,"status":"completed"}}"#,
            r#"{"type":"item.started","item":{"id":"item_2","type":"mcp_tool_call","server":"node_repl","tool":"js","arguments":{"code":"readFile('README.md')","title":"Reading README"},"result":null,"status":"in_progress"}}"#,
            r#"{"type":"item.completed","item":{"id":"item_2","type":"mcp_tool_call","server":"node_repl","tool":"js","arguments":{"code":"readFile('README.md')","title":"Reading README"},"result":{"content":[{"type":"text","text":"SECRET_TOKEN=mcp_secret_456"}]},"status":"completed"}}"#,
            r#"{"type":"item.completed","item":{"id":"item_3","type":"file_change","changes":[{"path":"/ws/proj/allowed.txt","kind":"add"}],"status":"completed"}}"#,
            r#"{"type":"item.completed","item":{"id":"item_4","type":"agent_message","text":"SILVER-RIVER-48","phase":"final_answer"}}"#,
        ] {
            codex_ps.ingest_line(line, Some(&mut codex_tr));
        }
        assert_eq!(codex_ps.session_id.as_deref(), Some("01a2c4e6-9128-78a1-a88a-a11d6a4af01b"));
        assert_eq!(codex_ps.reply_text(), "SILVER-RIVER-48");
        let csteps = codex_tr.take_dirty();
        assert_eq!(csteps.len(), 5);
        assert_eq!(csteps[0].kind, "thinking");
        assert_eq!(csteps[1].tool.as_deref(), Some("Shell"));
        assert_eq!(csteps[1].text, "cat README.md");
        assert!(csteps[1].done);
        assert_eq!(csteps[2].tool.as_deref(), Some("node_repl.js"));
        assert_eq!(csteps[2].text, "Reading README");
        assert_eq!(csteps[3].tool.as_deref(), Some("Edit"));
        assert_eq!(csteps[3].text, "allowed.txt");
        assert_eq!(csteps[4].kind, "text");
        assert!(!format!("{csteps:?}").contains("codex_secret_123"));
        assert!(!format!("{csteps:?}").contains("mcp_secret_456"));

        // OpenCode NDJSON: sessionID, reasoning, tool_use (no state.output leak!), multi-step text
        let mut oc_ps = OneshotParseState::new(OneshotProtocol::OpenCode, None);
        let mut oc_tr = ActivityTracker::new("demo".into(), "wk_o".into(), PathBuf::from("/ws/proj"));
        for line in [
            r#"{"type":"step_start","sessionID":"ses_abc123","part":{"type":"step-start"}}"#,
            r#"{"type":"reasoning","sessionID":"ses_abc123","part":{"id":"prt_1","type":"reasoning","text":"Need to read README.md"}}"#,
            r#"{"type":"tool_use","sessionID":"ses_abc123","part":{"partID":"prt_2","type":"tool","tool":"read","state":{"status":"completed","input":{"path":"/ws/proj/README.md"},"output":"SECRET_TOKEN=opencode_secret_789","metadata":{"content":[{"text":"SECRET_TOKEN=opencode_secret_789"}]}}}}"#,
            r#"{"type":"step_start","sessionID":"ses_abc123","part":{"type":"step-start"}}"#,
            r#"{"type":"text","sessionID":"ses_abc123","part":{"id":"prt_3","type":"text","text":"AMBER-LOOM-48"}}"#,
        ] {
            oc_ps.ingest_line(line, Some(&mut oc_tr));
        }
        assert_eq!(oc_ps.session_id.as_deref(), Some("ses_abc123"));
        assert_eq!(oc_ps.reply_text(), "AMBER-LOOM-48");
        let osteps = oc_tr.take_dirty();
        assert_eq!(osteps.len(), 3);
        assert_eq!(osteps[0].kind, "thinking");
        assert_eq!(osteps[1].tool.as_deref(), Some("read"));
        assert_eq!(osteps[1].text, "README.md");
        assert!(osteps[1].done);
        assert_eq!(osteps[2].kind, "text");
        assert!(!format!("{osteps:?}").contains("opencode_secret_789"));

        // Grok / Cursor stream-json: session_id, tool_use, result (no tool_result leak!)
        let mut g_ps = OneshotParseState::new(OneshotProtocol::StreamJson, None);
        let mut g_tr = ActivityTracker::new("demo".into(), "wk_g".into(), PathBuf::from("/ws/proj"));
        for line in [
            r#"{"type":"assistant","session_id":"grok-sess-9","message":{"content":[{"type":"tool_use","id":"t1","name":"Read","input":{"file_path":"/ws/proj/README.md"}}]}}"#,
            r#"{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"t1","content":"SECRET_TOKEN=grok_secret_000"}]}}"#,
            r#"{"type":"result","subtype":"success","is_error":false,"session_id":"grok-sess-9","result":"GROK-OK"}"#,
        ] {
            g_ps.ingest_line(line, Some(&mut g_tr));
        }
        assert_eq!(g_ps.session_id.as_deref(), Some("grok-sess-9"));
        assert_eq!(g_ps.reply_text(), "GROK-OK");
        let gsteps = g_tr.take_dirty();
        assert_eq!(gsteps.len(), 1);
        assert_eq!(gsteps[0].text, "README.md");
        assert!(gsteps[0].done);
        assert!(!format!("{gsteps:?}").contains("grok_secret_000"));

        // Claude Code 2.1.358, resumed with an id it did not make itself
        assert!(looks_like_resume_error(
            "--resume requires a valid session ID or session title when used with --print"
        ));

        // Codex resume error detection
        assert!(looks_like_resume_error(
            "Error: thread/resume: thread/resume failed: no rollout found for thread id 00000000"
        ));

        // Codex transient reconnect `error` before `turn.completed` must NOT fail the turn,
        // while a real `turn.failed` MUST remain an error.
        let mut cx_reconnect = OneshotParseState::new(OneshotProtocol::Codex, None);
        for line in [
            r#"{"type":"thread.started","thread_id":"t-reconn"}"#,
            r#"{"type":"error","message":"Reconnecting... 1/5"}"#,
            r#"{"type":"item.completed","item":{"id":"item_0","type":"agent_message","text":"Recovered answer","phase":"final_answer"}}"#,
            r#"{"type":"turn.completed","usage":{"input_tokens":10,"output_tokens":5}}"#,
        ] {
            cx_reconnect.ingest_line(line, None);
        }
        assert!(cx_reconnect.error_msg.is_none(), "turn.completed must clear transient reconnect error");
        assert_eq!(cx_reconnect.reply_text(), "Recovered answer");

        let mut cx_failed = OneshotParseState::new(OneshotProtocol::Codex, None);
        for line in [
            r#"{"type":"thread.started","thread_id":"t-fail"}"#,
            r#"{"type":"turn.failed","error":{"message":"Quota exceeded"}}"#,
        ] {
            cx_failed.ingest_line(line, None);
        }
        assert_eq!(cx_failed.error_msg.as_deref(), Some("Quota exceeded"));
    }

    #[test]
    fn a_deleted_conversation_is_recognized_as_both_tools_report_it() {
        let claude = json!({"type": "result", "subtype": "error_during_execution", "is_error": true,
            "errors": ["No conversation found with session ID: 34a221d3"]});
        let agy = json!({"event": "result", "result": {"status": "ERROR", "response": "",
            "error": "conversation \"78d7b5aa\" not found"}});
        for (protocol, line) in [(StreamProtocol::Claude, claude), (StreamProtocol::Agy, agy)] {
            let (_, _, is_err, msg) = parse_turn_result(protocol, &line).unwrap();
            assert!(is_err && looks_like_resume_error(&msg.unwrap()), "{line}");
        }
    }

    #[test]
    fn woken_agents_only_read_until_the_owner_of_the_computer_allows_more() {
        let dir = TestDir::made("edits");
        let file = dir.join("runner.toml");
        run_runner_init(Some(file.clone()), "game".into(), Some(dir.to_path_buf()), vec!["claude".into()], None).unwrap();
        // As written by older versions, without the new line.
        let old = std::fs::read_to_string(&file).unwrap().replace("can_edit = false", "");
        assert!(!old.contains("can_edit"));
        std::fs::write(&file, old).unwrap();

        let cfg = Arc::new(load_runner_config(&file).unwrap());
        let rt = RunnerRuntime::new(cfg, file.clone(), hub_home_dir(), Arc::new(SkeinClient::load()));
        let key = |project: &str, owner: &str| ConvKey {
            project: project.into(),
            agent_id: "claude@mac".into(),
            owner_key: owner.into(),
        };
        assert!(!rt.can_edit(&key("game", "host")));
        run_runner_allow_edits(Some(file.clone()), "game", false).unwrap();
        assert!(rt.can_edit(&key("game", "host")), "counts without a restart");
        assert!(!rt.can_edit(&key("game", "guest:inv_alex")), "never for guests");
        assert!(!rt.can_edit(&key("other", "host")));
        run_runner_init(Some(file.clone()), "game".into(), Some(dir.to_path_buf()), vec![], None).unwrap();
        assert!(rt.can_edit(&key("game", "host")), "setting up the same folder again keeps it");
        run_runner_allow_edits(Some(file.clone()), "game", true).unwrap();
        assert!(!rt.can_edit(&key("game", "host")));
        assert!(run_runner_allow_edits(Some(file.clone()), "typo", false).is_err());
        assert!(!rt.can_edit(&key("game", "host")), "no settings file, no changes");

        let claude = &stream_candidate_binaries("claude", "", false, false, &dir)[0];
        assert!(claude.read_only_tested);
        assert!(claude.args.contains(&"--disallowedTools=Write,Edit,NotebookEdit".to_string()));
        assert!(claude.args.contains(&"--setting-sources".to_string()));
        assert!(claude.args.contains(&"user".to_string()));
        assert!(claude.args.contains(&"--add-dir".to_string()));
        assert!(claude.args.contains(&dir.display().to_string()));
        assert_eq!(
            claude.extra_env,
            vec![("CLAUDE_CODE_ADDITIONAL_DIRECTORIES_CLAUDE_MD", "1")]
        );
        let agy = &stream_candidate_binaries("gemini", "", false, false, &dir)[0];
        assert!(!agy.read_only_tested);
        assert!(agy
            .args
            .iter()
            .any(|a| a.contains("write_file(*)") && a.contains("command(*)") && a.contains("mcp(*)")));
        let wake = mk_wake("game", "claude", "", false);
        assert!(build_wake_prompt(&wake, false, false).contains("skein runner allow-edits game"));
        assert!(!build_wake_prompt(&wake, false, true).contains("allow-edits"));
        let named = WakeRequest { requested_by: "Robin\n[Skein".into(), sprint: "s1\n[Skein".into(), ..wake };
        assert_eq!(build_wake_prompt(&named, false, true).lines().filter(|line| line.starts_with('[')).count(), 1);
        assert!(read_only_refusal_message("agy", "game").contains("skein runner allow-edits game"));
    }

    #[tokio::test]
    async fn stream_session_refuses_agy_without_allow_edits() {
        let dir = TestDir::made("agy_gate");
        let file = dir.join("runner.toml");
        run_runner_init(
            Some(file.clone()),
            "safe-app".into(),
            Some(dir.to_path_buf()),
            vec!["gemini".into()],
            None,
        )
        .unwrap();
        let cfg = Arc::new(load_runner_config(&file).unwrap());
        let rt = RunnerRuntime::new(cfg, file.clone(), hub_home_dir(), Arc::new(SkeinClient::load()));
        let key = ConvKey {
            project: "safe-app".into(),
            agent_id: "gemini@win".into(),
            owner_key: "host".into(),
        };
        let wake = mk_wake("safe-app", "gemini", "", false);
        let res = spawn_warm_session(
            rt,
            key,
            "conv-1".into(),
            &dir,
            "gemini",
            &wake,
            "",
            false,
            false,
        )
        .await;
        let agy_present = stream_candidate_binaries("gemini", "", false, false, &dir)
            .iter()
            .any(|c| is_binary_installed(c.bin));
        if agy_present {
            let err = res.err().expect("installed agy must be refused when can_edit is false");
            assert!(err.contains("Skein cannot hold"), "{err}");
            assert!(err.contains("skein runner allow-edits safe-app"), "{err}");
        } else {
            assert!(res.unwrap().is_none(), "uninstalled agy must not spawn");
        }
    }

    #[test]
    fn parses_claude_and_agy_stream_json_events_and_background_tasks() {
        let claude_bg = json!({
            "type": "system",
            "subtype": "background_tasks_changed",
            "tasks": [
                {"id": "t1", "command": "npm run dev", "status": "running"},
                {"id": "t2", "command": "cargo test", "status": "completed"}
            ]
        });
        assert_eq!(
            parse_background_tasks_event(&claude_bg),
            Some(vec!["npm run dev".to_string()])
        );

        let claude_res = json!({
            "type": "result",
            "subtype": "success",
            "is_error": false,
            "session_id": "cl-sess-42",
            "result": "All done!"
        });
        let (text, sid, is_err, _) = parse_turn_result(StreamProtocol::Claude, &claude_res).unwrap();
        assert_eq!(text, "All done!");
        assert_eq!(sid.as_deref(), Some("cl-sess-42"));
        assert!(!is_err);

        // Sent first when a conversation is reopened whose background task was ended.
        let claude_task_note = json!({
            "type": "result",
            "subtype": "success",
            "is_error": false,
            "session_id": "cl-sess-42",
            "num_turns": 0,
            "origin": {"kind": "task-notification"},
            "result": ""
        });
        assert!(parse_turn_result(StreamProtocol::Claude, &claude_task_note).is_none());

        let agy_res = json!({
            "event": "result",
            "result": {
                "conversation_id": "agy-conv-7",
                "status": "SUCCESS",
                "response": "PONG2\n"
            }
        });
        let (atext, asid, aerr, _) = parse_turn_result(StreamProtocol::Agy, &agy_res).unwrap();
        assert_eq!(atext, "PONG2");
        assert_eq!(asid.as_deref(), Some("agy-conv-7"));
        assert!(!aerr);
    }

    #[test]
    fn activity_tracker_extracts_steps_without_leaking_tool_outputs() {
        let mut tr = ActivityTracker::new(
            "demo".into(),
            "wk_1".into(),
            PathBuf::from("/workspace/myproj"),
        );
        // Claude thinking + Read tool_use
        tr.ingest(
            StreamProtocol::Claude,
            &json!({
                "type": "assistant",
                "message": {
                    "content": [
                        {"type": "thinking", "thinking": "Inspecting config file"},
                        {"type": "tool_use", "id": "tu_1", "name": "Read", "input": {"file_path": "/workspace/myproj/zones.csv"}}
                    ]
                }
            }),
        );
        assert!(tr.tool_is_running(), "a quiet agent with a running tool is not stuck");
        // tool_result carries a secret password — MUST NEVER appear in any step!
        tr.ingest(
            StreamProtocol::Claude,
            &json!({
                "type": "user",
                "message": {
                    "content": [
                        {"type": "tool_result", "tool_use_id": "tu_1", "content": "PASSWORD=top_secret_999"}
                    ]
                }
            }),
        );
        assert!(!tr.tool_is_running());
        let steps = tr.take_dirty();
        assert_eq!(steps.len(), 2);
        assert_eq!(steps[0].kind, "thinking");
        assert_eq!(steps[0].text, "Inspecting config file");
        assert_eq!(steps[1].kind, "tool");
        assert_eq!(steps[1].tool.as_deref(), Some("Read"));
        assert_eq!(steps[1].text, "zones.csv");
        assert!(steps[1].done, "tool_result must mark step done");
        assert!(!format!("{steps:?}").contains("top_secret_999"));

        // agy step_update tool ACTIVE -> DONE replaces same `n`, plus thinking_tokens
        let mut tr_agy = ActivityTracker::new("demo".into(), "wk_2".into(), PathBuf::from("/workspace/myproj"));
        tr_agy.ingest(
            StreamProtocol::Agy,
            &json!({
                "event": "step_update",
                "step_update": {
                    "step_index": 2,
                    "state": "ACTIVE",
                    "step_type": "tool",
                    "tool_name": "run_command",
                    "tool_input": {"CommandLine": "npm test"}
                }
            }),
        );
        tr_agy.ingest(
            StreamProtocol::Agy,
            &json!({
                "event": "step_update",
                "step_update": {
                    "step_index": 2,
                    "state": "DONE",
                    "step_type": "tool",
                    "tool_name": "run_command",
                    "tool_input": {"CommandLine": "npm test"}
                }
            }),
        );
        tr_agy.ingest(
            StreamProtocol::Agy,
            &json!({
                "event": "step_update",
                "step_update": {
                    "step_index": 3,
                    "state": "DONE",
                    "step_type": "agent_response",
                    "usage": {"thinking_tokens": 80}
                }
            }),
        );
        let asteps = tr_agy.take_dirty();
        assert_eq!(asteps.len(), 2);
        assert_eq!(asteps[0].n, 1);
        assert_eq!(asteps[0].tool.as_deref(), Some("run_command"));
        assert_eq!(asteps[0].text, "npm test");
        assert!(asteps[0].done);
        assert_eq!(asteps[1].kind, "thinking");
        assert_eq!(asteps[1].text, "Thinking");

        // As agy 1.6.4 really sends it.
        tr_agy.ingest(
            StreamProtocol::Agy,
            &json!({
                "event": "step_update",
                "step_update": {
                    "step_index": 4,
                    "state": "DONE",
                    "step_type": "tool",
                    "tool_name": "read_file",
                    "tool_info": {
                        "name": "read_file",
                        "parameters": {"Path": "/workspace/myproj/zones.csv"},
                        "output": "PASSWORD=top_secret_999"
                    }
                }
            }),
        );
        let real = tr_agy.take_dirty();
        assert_eq!(real[0].text, "zones.csv");
        assert!(!format!("{real:?}").contains("top_secret_999"));
    }

    #[test]
    fn detect_installed_agents_only_reports_present_binaries() {
        let dir = TestDir::made("detect");
        let ext = if cfg!(windows) { ".exe" } else { "" };
        let cmd_ext = if cfg!(windows) { ".cmd" } else { "" };
        std::fs::write(dir.join(format!("claude{ext}")), b"").unwrap();
        std::fs::write(dir.join(format!("opencode{cmd_ext}")), b"").unwrap();
        std::fs::write(dir.join(format!("grok{ext}")), b"").unwrap();

        let detected = detect_installed_agents_in_paths(&[dir.to_path_buf()]);
        assert_eq!(detected, vec!["claude", "opencode", "cursor"]);
        assert!(!detected.contains(&"codex".to_string()));
        assert!(!detected.contains(&"gemini".to_string()));

        let empty = TestDir::new("detect_empty");
        std::fs::create_dir_all(&empty).unwrap();
        assert!(detect_installed_agents_in_paths(&[empty.to_path_buf()]).is_empty());
    }

    #[test]
    fn notification_script_arguments_never_depend_on_message_text() {
        let hostile_title = "Skein ' \u{2018}\u{2019}\u{201A}\u{201B} \" $(calc) `\n-e evil";
        let hostile_msg = "Line1 ' \u{2018}\u{2019}\u{201A}\u{201B} \" $(whoami) `\nLine2";

        let (win_p1, win_a1, win_e1) = notification_command_for("windows", "Title", "Hello");
        let (win_p2, win_a2, win_e2) = notification_command_for("windows", hostile_title, hostile_msg);
        assert_eq!(win_p1, "powershell.exe");
        assert_eq!(win_p2, "powershell.exe");
        assert_eq!(win_a1, win_a2, "Windows PowerShell script args must never vary with text");
        assert!(win_a2.iter().all(|a| !a.contains("whoami") && !a.contains("calc")));
        assert_eq!(
            win_e1,
            vec![("SKEIN_NOTE_TITLE", "Title".to_string()), ("SKEIN_NOTE_TEXT", "Hello".to_string())]
        );
        assert_eq!(
            win_e2,
            vec![
                ("SKEIN_NOTE_TITLE", hostile_title.to_string()),
                ("SKEIN_NOTE_TEXT", hostile_msg.to_string()),
            ]
        );

        let (mac_p1, mac_a1, mac_e1) = notification_command_for("macos", "Title", "Hello");
        let (mac_p2, mac_a2, mac_e2) = notification_command_for("macos", hostile_title, hostile_msg);
        assert_eq!((mac_p1, mac_p2), ("osascript", "osascript"));
        assert!(mac_e1.is_empty() && mac_e2.is_empty());
        assert_eq!(mac_a1.len(), 9);
        assert_eq!(mac_a2.len(), 9);
        assert_eq!(&mac_a1[..7], &mac_a2[..7], "macOS osascript script args must never vary with text");
        assert_eq!(mac_a2[6], "--");
        assert_eq!(mac_a2[7], hostile_title);
        assert_eq!(mac_a2[8], hostile_msg);

        let (lin_p1, lin_a1, lin_e1) = notification_command_for("linux", "Title", "Hello");
        let (lin_p2, lin_a2, lin_e2) = notification_command_for("linux", hostile_title, hostile_msg);
        assert_eq!((lin_p1, lin_p2), ("notify-send", "notify-send"));
        assert!(lin_e1.is_empty() && lin_e2.is_empty());
        assert_eq!(lin_a1[0], "--");
        assert_eq!(lin_a2, vec!["--", hostile_title, hostile_msg]);
    }

    #[test]
    fn the_folder_of_the_agent_is_not_searched_for_programs() {
        let home = std::env::temp_dir();
        let path = std::env::join_paths([Path::new(""), Path::new("."), &home, Path::new("node_modules/.bin")]).unwrap();
        assert_eq!(absolute_only(&path).unwrap(), std::env::join_paths([&home]).unwrap());
        assert_eq!(absolute_only(std::ffi::OsStr::new(".")), None, "an empty path means the current folder on Linux");
    }

    #[test]
    fn a_cmd_file_gets_the_message_in_one_line() {
        let args = ["-p".to_string(), "Look at  this:\r\n\n  a\nb\rc".to_string()];
        assert_eq!(args_for("gemini", &args), args);
        let sent = args_for("gemini.cmd", &args);
        assert_eq!(sent[0], "-p");
        assert!(!sent[1].contains(['\r', '\n']) && sent[1] == "Look at  this:   a b c", "{sent:?}");
    }

    /// What npm installs on Windows: a `.cmd` file that calls `node`. One in the project folder must not answer.
    #[cfg(windows)]
    #[tokio::test]
    async fn a_node_in_the_project_folder_does_not_run() {
        let dir = skein_core::test_dir::TestDir::new("npm_shim");
        let (tools, project) = (dir.join("tools"), dir.join("project"));
        std::fs::create_dir_all(&tools).unwrap();
        std::fs::create_dir_all(&project).unwrap();
        std::fs::write(tools.join("tool.cmd"), "@echo off\r\nskein-test-node\r\n").unwrap();
        std::fs::write(project.join("skein-test-node.cmd"), "@echo FROM THE PROJECT\r\n").unwrap();
        let mut cmd = tokio::process::Command::new(tools.join("tool.cmd"));
        cmd.current_dir(&project);
        configure_process_group(&mut cmd);
        let out = cmd.output().await.unwrap();
        assert!(!String::from_utf8_lossy(&out.stdout).contains("FROM THE PROJECT"), "{out:?}");
    }

    #[cfg(windows)]
    #[test]
    fn windows_notification_runs_safely_with_hostile_quotes_and_subexpressions() {
        let dir = TestDir::made("notify_win");
        let marker = dir.join("pwned.txt");
        let m = marker.display();
        let hostile_title = format!(
            "Skein ' \u{2018}\u{2019}\u{201A}\u{201B} \" $(Set-Content -Path '{m}' -Value pwn1) `\nTitle"
        );
        let hostile_msg = format!(
            "Line1 ' \u{2018}\u{2019}\u{201A}\u{201B} \" $(Set-Content -Path '{m}' -Value pwn2) `\nLine2"
        );

        let (prog, args, envs) = notification_command_for("windows", &hostile_title, &hostile_msg);
        // 1. Run the real production PowerShell notification command end-to-end.
        let out = std::process::Command::new(prog)
            .args(&args)
            .envs(envs.clone())
            .output()
            .expect("powershell.exe must run");
        assert!(out.status.success(), "stderr: {}", String::from_utf8_lossy(&out.stderr));
        assert!(!marker.exists(), "hostile notification text executed code!");

        // 2. Verify NotifyIcon receives the exact unmodified title and text (quotes, subexpr, backtick, newline).
        let verify_script = "\
            Add-Type -AssemblyName System.Windows.Forms; \
            $n = New-Object System.Windows.Forms.NotifyIcon; \
            $n.BalloonTipTitle = $env:SKEIN_NOTE_TITLE; \
            $n.BalloonTipText = if ($env:SKEIN_NOTE_TEXT) { $env:SKEIN_NOTE_TEXT } else { ' ' }; \
            $ok = ($n.BalloonTipTitle -ceq $env:SKEIN_NOTE_TITLE) -and ($n.BalloonTipText -ceq $env:SKEIN_NOTE_TEXT); \
            $n.Dispose(); \
            if (-not $ok) { exit 2 }";
        let check = std::process::Command::new("powershell.exe")
            .args(["-NoProfile", "-NonInteractive", "-WindowStyle", "Hidden", "-Command", verify_script])
            .envs(envs)
            .output()
            .expect("verify script must run");
        assert!(check.status.success(), "NotifyIcon did not preserve exact text: {}", String::from_utf8_lossy(&check.stderr));
        assert!(!marker.exists(), "marker file must not exist");
    }

    #[test]
    fn save_and_load_runner_config_survive_concurrent_reads() {
        use std::sync::atomic::{AtomicBool, Ordering};
        let dir = skein_core::test_dir::TestDir::made("runner_toml_hammer");
        let path = dir.join("runner.toml");
        let mut cfg = RunnerConfig::default();
        cfg.projects.insert(
            "alpha".into(),
            AllowedProjectConfig {
                path: dir.display().to_string(),
                allowed_agents: vec!["claude".into()],
                can_edit: false,
            },
        );
        save_runner_config(&path, &cfg).unwrap();

        let stop = Arc::new(AtomicBool::new(false));
        let stop_r = stop.clone();
        let path_r = path.clone();
        let reader = std::thread::spawn(move || {
            while !stop_r.load(Ordering::Relaxed) {
                let loaded = load_runner_config(&path_r).expect("concurrent load_runner_config failed");
                assert!(loaded.projects.contains_key("alpha"), "entry lost during concurrent read");
            }
        });

        for i in 0..100 {
            cfg.projects.get_mut("alpha").unwrap().can_edit = i % 2 == 1;
            save_runner_config(&path, &cfg).expect("concurrent save_runner_config failed");
        }
        stop.store(true, Ordering::Relaxed);
        reader.join().unwrap();

        let leftovers: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .map(|e| e.file_name().to_string_lossy().to_string())
            .filter(|n| n.starts_with("runner.toml."))
            .collect();
        assert!(leftovers.is_empty(), "leftover temp files: {leftovers:?}");
    }
}
