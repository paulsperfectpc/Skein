//! Outbound `skein runner` Remote-Wake Daemon (ZERO inbound SSH required!).
//! Connects outbound to Skein Hub over NATS (with automatic HTTP heartbeat pickup fallback),
//! enforces a strict local `~/.skein/runner.toml` allowlist of project folders & agent binaries,
//! spawns CLI agents safely via direct `argv` execution (zero `sh -c` / `cmd /c`), and
//! reports wake lifecycle updates cleanly back to the Hub.

use anyhow::{Context, Result};
use chrono::Utc;
use futures::StreamExt;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{Mutex, Semaphore};

use skein_core::config::{expand_tilde, skein_home_dir};
use skein_core::security::{compute_device_fingerprint, verify_wake_frame, WAKE_MAX_AGE_SECS};
use skein_core::skills::{build_agent_id, canonical_runtime, local_computer_slug};
use skein_core::types::{
    RunnerHeartbeatRequest, SignedWakeFrame, UpdateWakeStatusRequest, WakeRequest,
};

use crate::client::SkeinClient;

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
    pub wake_timeout_secs: u64,
    pub allow_gui_notify: bool,
    pub projects: BTreeMap<String, AllowedProjectConfig>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AllowedProjectConfig {
    pub path: String,
    pub allowed_agents: Vec<String>,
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
            wake_timeout_secs: 600,
            allow_gui_notify: true,
            projects: BTreeMap::new(),
        }
    }
}

pub fn default_runner_config_path() -> PathBuf {
    skein_home_dir().join("runner.toml")
}

pub fn default_runner_key_path() -> PathBuf {
    skein_home_dir().join("runner.key")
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
    let path = config_path.unwrap_or_else(default_runner_config_path);
    let mut cfg = load_runner_config(&path).with_context(|| {
        format!(
            "runner config not found at {} — run `skein runner init --project <slug>` first",
            path.display()
        )
    })?;
    let mut client = SkeinClient::load();
    client.cfg.hub_url = cfg.hub_url.clone();
    let fp = compute_device_fingerprint();
    let resp = client
        .post_json(
            &format!("/api/v1/admin/runners/{}/key", cfg.runner_id),
            &json!({ "name": cfg.name, "device_fp": fp }),
        )
        .await?;
    let wake_key = resp["wake_key"]
        .as_str()
        .filter(|s| !s.is_empty())
        .context("Hub response missing wake_key")?;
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
    println!("Enrolled runner `{}` with per-runner wake signing key.", cfg.runner_id);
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
        .ok_or_else(|| "runner has no enrolled wake key; refusing all wake frames".to_string())?;
    let frame: SignedWakeFrame = serde_json::from_slice(raw)
        .map_err(|e| format!("unsigned or malformed wake frame (expected SignedWakeFrame): {e}"))?;
    verify_wake_frame(key, &cfg.runner_id, &frame, now_epoch, WAKE_MAX_AGE_SECS)
        .map_err(|e| e.to_string())?;
    Ok(frame)
}

pub fn load_runner_config(path: &Path) -> Result<RunnerConfig> {
    let raw = std::fs::read_to_string(path)
        .with_context(|| format!("reading runner config {}", path.display()))?;
    let wrapper: RunnerConfigFile = toml::from_str(&raw)
        .with_context(|| format!("parsing runner config {}", path.display()))?;
    Ok(wrapper.runner)
}

pub fn save_runner_config(path: &Path, cfg: &RunnerConfig) -> Result<()> {
    if let Some(p) = path.parent() {
        std::fs::create_dir_all(p)?;
    }
    let text = toml::to_string_pretty(&RunnerConfigFile {
        runner: cfg.clone(),
    })?;
    std::fs::write(path, text)?;
    Ok(())
}

/// Initializes or updates `~/.skein/runner.toml` with the current (or given) project folder allowlist.
pub fn run_runner_init(
    config_path: Option<PathBuf>,
    project: String,
    project_path: Option<PathBuf>,
    agents: Vec<String>,
    name: Option<String>,
) -> Result<()> {
    let path = config_path.unwrap_or_else(default_runner_config_path);
    let client = SkeinClient::load();
    let mut cfg = if path.exists() {
        load_runner_config(&path).unwrap_or_default()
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
    let clean_agents: Vec<String> = if agents.is_empty() {
        vec!["claude".to_string(), "gemini".to_string(), "codex".to_string()]
    } else {
        agents.iter().map(|a| canonical_runtime(a)).collect()
    };
    cfg.projects.insert(
        project.clone(),
        AllowedProjectConfig {
            path: dir.display().to_string(),
            allowed_agents: clean_agents.clone(),
        },
    );
    save_runner_config(&path, &cfg)?;
    println!("Saved Skein Runner allowlist to {}", path.display());
    println!("  Runner ID : {}", cfg.runner_id);
    println!("  Hub URL   : {} (NATS: {})", cfg.hub_url, cfg.nats_url);
    println!(
        "  Allowlist : project `{}` -> {} (agents: {})",
        project,
        dir.display(),
        clean_agents.join(", ")
    );
    println!("Start anytime with: `skein runner start` (outbound only — zero inbound SSH!)");
    Ok(())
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
        return Err(format!(
            "allowlisted project path '{}' does not exist on this workstation",
            dir.display()
        ));
    }

    let requested = if wake.target_agent.eq_ignore_ascii_case("all") {
        entry
            .allowed_agents
            .first()
            .cloned()
            .unwrap_or_else(|| "claude".to_string())
    } else {
        canonical_runtime(&wake.target_agent)
    };

    let allowed = entry
        .allowed_agents
        .iter()
        .any(|a| a == "*" || canonical_runtime(a) == requested);
    if !allowed {
        return Err(format!(
            "agent '{}' (family '{}') is not in allowed_agents {:?} for project '{}'",
            wake.target_agent, requested, entry.allowed_agents, wake.project
        ));
    }

    Ok((dir, requested))
}

/// Builds candidate executables for an allowlisted agent family.
/// On Windows, checks native `.exe` first and npm `.cmd` shims second (no manual shell string interpolation!).
fn candidate_binaries(agent_family: &str, wake: &WakeRequest, prompt_arg: &str) -> Vec<(&'static str, Vec<String>)> {
    match agent_family {
        "claude" => {
            let mut args = Vec::new();
            if !wake.resume_session_id.trim().is_empty() {
                args.push("--resume".to_string());
                args.push(wake.resume_session_id.trim().to_string());
                if wake.fork_session {
                    args.push("--fork-session".to_string());
                }
            }
            args.push("-p".to_string());
            args.push(prompt_arg.to_string());
            #[cfg(target_os = "windows")]
            {
                vec![
                    ("claude.exe", args.clone()),
                    ("claude.cmd", args.clone()),
                    ("claude", args),
                ]
            }
            #[cfg(not(target_os = "windows"))]
            {
                vec![("claude", args)]
            }
        }
        "gemini" => {
            // Antigravity `agy` supports `--conversation <id>` (tested on agy 1.6.4).
            // Never resume into an open terminal session (`fork_session` forces fresh on non-Claude tools).
            let mut agy_args = Vec::new();
            if !wake.resume_session_id.trim().is_empty() && !wake.fork_session {
                agy_args.push("--conversation".to_string());
                agy_args.push(wake.resume_session_id.trim().to_string());
            }
            agy_args.push("-p".to_string());
            agy_args.push(prompt_arg.to_string());

            // Gemini CLI `--resume` takes `latest` or an index rather than an arbitrary ID.
            let gemini_args = vec!["-p".to_string(), prompt_arg.to_string()];
            #[cfg(target_os = "windows")]
            {
                vec![
                    ("agy.exe", agy_args.clone()),
                    ("agy.cmd", agy_args.clone()),
                    ("agy", agy_args),
                    ("gemini.exe", gemini_args.clone()),
                    ("gemini.cmd", gemini_args.clone()),
                    ("gemini", gemini_args),
                ]
            }
            #[cfg(not(target_os = "windows"))]
            {
                vec![("agy", agy_args), ("gemini", gemini_args)]
            }
        }
        "codex" => {
            let mut args = vec!["exec".to_string()];
            if !wake.resume_session_id.trim().is_empty() && !wake.fork_session {
                args.push("resume".to_string());
                args.push(wake.resume_session_id.trim().to_string());
            }
            args.push(prompt_arg.to_string());
            #[cfg(target_os = "windows")]
            {
                vec![
                    ("codex.exe", args.clone()),
                    ("codex.cmd", args.clone()),
                    ("codex", args),
                ]
            }
            #[cfg(not(target_os = "windows"))]
            {
                vec![("codex", args)]
            }
        }
        "opencode" => {
            let args = vec!["run".to_string(), prompt_arg.to_string()];
            #[cfg(target_os = "windows")]
            {
                vec![
                    ("opencode.exe", args.clone()),
                    ("opencode.cmd", args.clone()),
                    ("opencode", args),
                ]
            }
            #[cfg(not(target_os = "windows"))]
            {
                vec![("opencode", args)]
            }
        }
        _ => vec![],
    }
}

/// Safely spawns an allowlisted CLI agent directly via `argv` (NEVER via raw `sh -c` / `cmd /c` string concat!).
/// Falls back to an interactive OS notification when GUI-only / binary not installed.
async fn execute_allowlisted_wake(
    dir: &Path,
    agent_family: &str,
    agent_id: &str,
    wake: &WakeRequest,
    timeout_secs: u64,
    allow_gui_notify: bool,
) -> std::result::Result<(String, Option<String>), String> {
    let prompt_arg = format!(
        "[Skein Remote Wake from {} · project={} · sprint={}] {}\n\
         Reply concisely on the Skein board (`board_post`) when finished.",
        wake.requested_by, wake.project, wake.sprint, wake.prompt
    );

    let candidates = candidate_binaries(agent_family, wake, &prompt_arg);

    for (bin, args) in candidates {
        let mut cmd = tokio::process::Command::new(bin);
        cmd.current_dir(dir)
            .env("SKEIN_WAKE_ID", &wake.id)
            .env("SKEIN_AGENT_ID", agent_id)
            .args(&args);
        match tokio::time::timeout(Duration::from_secs(timeout_secs), cmd.output()).await {
            Ok(Ok(out)) => {
                let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
                let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
                if out.status.success() {
                    let clip: String = stdout.chars().take(240).collect();
                    let note = if clip.is_empty() {
                        format!("Woke `{bin}` cleanly (exit 0)")
                    } else {
                        format!("`{bin}` completed: {clip}")
                    };
                    let board_reply = if stdout.is_empty() {
                        None
                    } else {
                        Some(stdout.chars().take(1800).collect())
                    };
                    return Ok((note, board_reply));
                } else {
                    let clip: String = stderr.chars().take(240).collect();
                    return Err(format!("`{bin}` exited with {}: {clip}", out.status));
                }
            }
            Ok(Err(err)) if err.kind() == std::io::ErrorKind::NotFound => continue,
            Ok(Err(err)) => return Err(format!("failed spawning `{bin}`: {err}")),
            Err(_) => return Err(format!("`{bin}` timed out after {timeout_secs}s")),
        }
    }

    if allow_gui_notify {
        let _ = send_os_notification(
            &format!("Skein Wake ({})", wake.project),
            &format!("@{} — {}", wake.target_agent, wake.prompt.chars().take(120).collect::<String>()),
        );
        return Ok((
            format!("No headless CLI binary found for `{agent_family}`; popped desktop notification in user session."),
            None,
        ));
    }

    Err(format!(
        "no installed allowlisted CLI binary found for `{agent_family}`"
    ))
}

fn send_os_notification(title: &str, message: &str) -> Result<()> {
    #[cfg(target_os = "macos")]
    {
        let script = format!(
            "display notification \"{}\" with title \"{}\"",
            message.replace('"', "'"),
            title.replace('"', "'")
        );
        let _ = std::process::Command::new("osascript")
            .args(["-e", &script])
            .status();
    }
    #[cfg(target_os = "linux")]
    {
        let _ = std::process::Command::new("notify-send")
            .args([title, message])
            .status();
    }
    #[cfg(target_os = "windows")]
    {
        // Native Windows 11 / Windows Server interactive session balloon toast via WinForms (zero extra deps)
        let safe_title = title.replace('\'', "''").replace(['\r', '\n'], " ");
        let safe_msg = message.replace('\'', "''").replace(['\r', '\n'], " ");
        let ps = format!(
            "Add-Type -AssemblyName System.Windows.Forms; \
             $n = New-Object System.Windows.Forms.NotifyIcon; \
             $n.Icon = [System.Drawing.SystemIcons]::Information; \
             $n.BalloonTipTitle = '{safe_title}'; \
             $n.BalloonTipText = '{safe_msg}'; \
             $n.Visible = $true; $n.ShowBalloonTip(5000); \
             Start-Sleep -Seconds 5; $n.Dispose()"
        );
        let _ = std::process::Command::new("powershell.exe")
            .args(["-NoProfile", "-NonInteractive", "-WindowStyle", "Hidden", "-Command", &ps])
            .spawn();
    }
    Ok(())
}

pub async fn run_runner_daemon(config_path: Option<PathBuf>, once: bool) -> Result<()> {
    let path = config_path.unwrap_or_else(default_runner_config_path);
    let cfg = load_runner_config(&path).with_context(|| {
        format!(
            "runner config not found at {} — run `skein runner init --project <slug>` first",
            path.display()
        )
    })?;

    let mut client = SkeinClient::load();
    client.cfg.hub_url = cfg.hub_url.clone();
    client.cfg.nats_url = cfg.nats_url.clone();
    if cfg.nats_token.is_some() {
        client.cfg.nats_token = cfg.nats_token.clone();
    }
    let wake_key = Arc::new(load_runner_key(&cfg));
    if wake_key.is_none() {
        eprintln!(
            "[runner] WARNING: no enrolled wake signing key found for `{}` — \
             all incoming wake frames will be refused until you run `skein runner enroll`.",
            cfg.runner_id
        );
    }
    let nats_token = cfg
        .nats_token
        .clone()
        .or_else(|| client.cfg.nats_token.clone())
        .or_else(|| std::env::var("SKEIN_NATS_TOKEN").ok())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());

    let client = Arc::new(client);
    let cfg = Arc::new(cfg);

    let all_projects: Vec<String> = cfg.projects.keys().cloned().collect();
    let mut all_agents_set = HashSet::new();
    for p in cfg.projects.values() {
        for a in &p.allowed_agents {
            all_agents_set.insert(canonical_runtime(a));
        }
    }
    let all_agents: Vec<String> = all_agents_set.into_iter().collect();

    // Try outbound authenticated NATS subscription first; gracefully continue in HTTP heartbeat mode if NATS is unreachable
    let nats_conn = if let Some(tok) = nats_token {
        async_nats::ConnectOptions::with_token(tok)
            .connect(&cfg.nats_url)
            .await
    } else {
        async_nats::connect(&cfg.nats_url).await
    };
    let nats_sub = match nats_conn {
        Ok(nc) => match nc.subscribe("skein.*.wake.*").await {
            Ok(sub) => {
                println!(
                    "Skein Runner `{}` connected outbound via NATS ({}) — listening for signed allowlisted wakes (0 inbound ports!)",
                    cfg.name, cfg.nats_url
                );
                Some((nc, sub))
            }
            Err(_) => None,
        },
        Err(_) => {
            println!(
                "Skein Runner `{}` running in outbound HTTPS heartbeat mode ({}) — zero inbound ports required!",
                cfg.name, cfg.hub_url
            );
            None
        }
    };

    let transport = if nats_sub.is_some() { "nats" } else { "http" }.to_string();
    let seen_wakes: Arc<Mutex<HashSet<String>>> = Arc::new(Mutex::new(HashSet::new()));
    let wake_sem = Arc::new(Semaphore::new(cfg.max_concurrent_wakes.max(1)));

    // Spawn NATS wake listener if connected (verifies signature on every frame!)
    if let Some((_nc, mut sub)) = nats_sub {
        let cfg_c = cfg.clone();
        let cli_c = client.clone();
        let seen_c = seen_wakes.clone();
        let key_c = wake_key.clone();
        let sem_c = wake_sem.clone();
        tokio::spawn(async move {
            while let Some(msg) = sub.next().await {
                match verify_incoming_wake_bytes(&cfg_c, key_c.as_deref(), &msg.payload, Utc::now().timestamp()) {
                    Ok(frame) => {
                        let cfg_t = cfg_c.clone();
                        let cli_t = cli_c.clone();
                        let seen_t = seen_c.clone();
                        let sem_t = sem_c.clone();
                        tokio::spawn(async move {
                            let Ok(_permit) = sem_t.acquire_owned().await else {
                                return;
                            };
                            handle_wake_once(cfg_t, cli_t, seen_t, frame).await;
                        });
                    }
                    Err(reason) => {
                        eprintln!("[runner] REJECTED NATS wake frame: {reason}");
                    }
                }
            }
        });
    }

    // Outbound heartbeat loop (registers runner & drains queued signed wakes in HTTP fallback mode)
    let fp = compute_device_fingerprint();
    loop {
        let hb = RunnerHeartbeatRequest {
            runner_id: cfg.runner_id.clone(),
            name: cfg.name.clone(),
            os: std::env::consts::OS.to_string(),
            device_fp: fp.clone(),
            projects: all_projects.clone(),
            agents: all_agents.clone(),
            transport: transport.clone(),
            status: "online".to_string(),
        };
        let mut once_handles = Vec::new();
        if let Ok(resp) = client
            .post_json("/api/v1/runners/heartbeat", &serde_json::to_value(&hb)?)
            .await
        {
            if let Some(arr) = resp["pending_wakes"].as_array() {
                for raw_item in arr {
                    let bytes = serde_json::to_vec(raw_item).unwrap_or_default();
                    match verify_incoming_wake_bytes(&cfg, wake_key.as_deref(), &bytes, Utc::now().timestamp()) {
                        Ok(frame) => {
                            let cfg_t = cfg.clone();
                            let cli_t = client.clone();
                            let seen_t = seen_wakes.clone();
                            let sem_t = wake_sem.clone();
                            let h = tokio::spawn(async move {
                                let Ok(_permit) = sem_t.acquire_owned().await else {
                                    return;
                                };
                                handle_wake_once(cfg_t, cli_t, seen_t, frame).await;
                            });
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

        if once {
            for h in once_handles {
                let _ = h.await;
            }
            break;
        }
        tokio::time::sleep(Duration::from_secs(12)).await;
    }

    Ok(())
}

async fn handle_wake_once(
    cfg: Arc<RunnerConfig>,
    client: Arc<SkeinClient>,
    seen: Arc<Mutex<HashSet<String>>>,
    frame: SignedWakeFrame,
) {
    let wake = frame.wake;
    {
        let mut guard = seen.lock().await;
        if !guard.insert(wake.id.clone()) || !guard.insert(format!("nonce:{}", frame.nonce)) {
            return;
        }
    }

    let status_path = format!("/api/v1/projects/{}/wakes/{}/status", wake.project, wake.id);

    match validate_wake_against_allowlist(&cfg, &wake) {
        Err(reason) => {
            eprintln!("[runner] REJECTED wake {}: {reason}", wake.id);
            let _ = client
                .post_json(
                    &status_path,
                    &serde_json::to_value(UpdateWakeStatusRequest {
                        runner_id: cfg.runner_id.clone(),
                        status: "rejected".to_string(),
                        result_note: reason,
                        stdout_reply: None,
                    })
                    .unwrap_or(json!({})),
                )
                .await;
        }
        Ok((dir, agent_family)) => {
            let computer = local_computer_slug(Some(&cfg.name));
            let agent_id = if !wake.target_agent_id.trim().is_empty() {
                wake.target_agent_id.clone()
            } else {
                build_agent_id(&agent_family, &computer)
            };
            println!(
                "[runner] Executing allowlisted signed wake {} -> @{} ({}) in {}",
                wake.id,
                agent_family,
                agent_id,
                dir.display()
            );
            if let Err(err) = client
                .post_json(
                    &status_path,
                    &serde_json::to_value(UpdateWakeStatusRequest {
                        runner_id: cfg.runner_id.clone(),
                        status: "running".to_string(),
                        result_note: format!("Spawning {agent_family} in {}", dir.display()),
                        stdout_reply: None,
                    })
                    .unwrap_or(json!({})),
                )
                .await
            {
                if err.to_string().contains("409") {
                    eprintln!("[runner] Wake {} already claimed by another runner; skipping.", wake.id);
                    return;
                }
            }

            match execute_allowlisted_wake(
                &dir,
                &agent_family,
                &agent_id,
                &wake,
                cfg.wake_timeout_secs,
                cfg.allow_gui_notify,
            )
            .await
            {
                Ok((note, board_reply)) => {
                    // Hand stdout_reply to the Hub on completion: Hub atomically drops it if the
                    // agent already called `board_post` during the wake (zero duplicate replies!).
                    let _ = client
                        .post_json(
                            &status_path,
                            &serde_json::to_value(UpdateWakeStatusRequest {
                                runner_id: cfg.runner_id.clone(),
                                status: "completed".to_string(),
                                result_note: note,
                                stdout_reply: board_reply,
                            })
                            .unwrap_or(json!({})),
                        )
                        .await;
                }
                Err(err_note) => {
                    let _ = client
                        .post_json(
                            &status_path,
                            &serde_json::to_value(UpdateWakeStatusRequest {
                                runner_id: cfg.runner_id.clone(),
                                status: "failed".to_string(),
                                result_note: err_note,
                                stdout_reply: None,
                            })
                            .unwrap_or(json!({})),
                        )
                        .await;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn allowlist_rejects_unapproved_project_and_unapproved_agent() {
        let tmp = std::env::temp_dir().join(format!("skein_runner_t_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&tmp).unwrap();

        let mut cfg = RunnerConfig::default();
        cfg.projects.insert(
            "safe-app".to_string(),
            AllowedProjectConfig {
                path: tmp.display().to_string(),
                allowed_agents: vec!["claude".to_string()],
            },
        );

        let base_wake = |project: &str, target: &str| WakeRequest {
            id: "wk_1".into(),
            project: project.into(),
            sprint: "s1".into(),
            target_agent: target.into(),
            target_agent_id: "".into(),
            runner_id: "".into(),
            requested_by: "Paul".into(),
            prompt: "hi".into(),
            resume_session_id: "".into(),
            fork_session: false,
            status: "queued".into(),
            result_note: "".into(),
            created_at: "".into(),
            updated_at: "".into(),
        };

        // Allowed project + allowed agent passes
        assert!(validate_wake_against_allowlist(&cfg, &base_wake("safe-app", "claude-code")).is_ok());

        // Unknown project rejected
        assert!(validate_wake_against_allowlist(&cfg, &base_wake("evil-proj", "claude")).is_err());

        // Unlisted agent rejected
        assert!(validate_wake_against_allowlist(&cfg, &base_wake("safe-app", "codex")).is_err());

        let _ = std::fs::remove_dir_all(&tmp);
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
        let wake = WakeRequest {
            id: "wk_sig1".into(),
            project: "safe-app".into(),
            sprint: "s1".into(),
            target_agent: "claude".into(),
            target_agent_id: "claude@mac".into(),
            runner_id: "runner-test1234".into(),
            requested_by: "Paul".into(),
            prompt: "hi".into(),
            resume_session_id: "".into(),
            fork_session: false,
            status: "dispatched".into(),
            result_note: "".into(),
            created_at: "".into(),
            updated_at: "".into(),
        };

        // 1. Raw unsigned WakeRequest JSON (hand-made attack frame) is refused
        let raw_unsigned = serde_json::to_vec(&wake).unwrap();
        assert!(verify_incoming_wake_bytes(&cfg, Some(&key), &raw_unsigned, 1_700_000_010).is_err());

        // 2. Signed frame with valid key & fresh timestamp succeeds
        let good = sign_wake_frame(&key, &wake, "runner-test1234", 1_700_000_000).unwrap();
        let good_bytes = serde_json::to_vec(&good).unwrap();
        assert!(verify_incoming_wake_bytes(&cfg, Some(&key), &good_bytes, 1_700_000_045).is_ok());

        // 3. Stale (>60s) refused
        assert!(verify_incoming_wake_bytes(&cfg, Some(&key), &good_bytes, 1_700_000_061).is_err());

        // 4. Wrong key refused
        assert!(verify_incoming_wake_bytes(&cfg, Some(&wrong_key), &good_bytes, 1_700_000_010).is_err());

        // 5. Missing local key refused
        assert!(verify_incoming_wake_bytes(&cfg, None, &good_bytes, 1_700_000_010).is_err());

        // 6. Signed for a different runner_id refused
        let other = sign_wake_frame(&key, &wake, "runner-other", 1_700_000_000).unwrap();
        let other_bytes = serde_json::to_vec(&other).unwrap();
        assert!(verify_incoming_wake_bytes(&cfg, Some(&key), &other_bytes, 1_700_000_010).is_err());
    }

    #[test]
    fn candidate_binaries_supports_agy_conversation_resume_and_claude_fork_session() {
        let mk_wake = |resume: &str, fork: bool| WakeRequest {
            id: "wk_argv".into(),
            project: "safe-app".into(),
            sprint: "s1".into(),
            target_agent: "claude".into(),
            target_agent_id: "".into(),
            runner_id: "runner-1".into(),
            requested_by: "Paul".into(),
            prompt: "hi".into(),
            resume_session_id: resume.into(),
            fork_session: fork,
            status: "dispatched".into(),
            result_note: "".into(),
            created_at: "".into(),
            updated_at: "".into(),
        };

        // Claude normal resume (asleep)
        let c_normal = candidate_binaries("claude", &mk_wake("sess-1", false), "hello");
        assert_eq!(c_normal[0].1, vec!["--resume", "sess-1", "-p", "hello"]);

        // Claude fallback while open in terminal (Rule 4): must pass --fork-session!
        let c_fork = candidate_binaries("claude", &mk_wake("sess-1", true), "hello");
        assert_eq!(
            c_fork[0].1,
            vec!["--resume", "sess-1", "--fork-session", "-p", "hello"]
        );

        // Antigravity `agy` supports --conversation <id>; `gemini` CLI fallback stays `-p`
        let g_normal = candidate_binaries("gemini", &mk_wake("conv-99", false), "hello");
        let agy_entry = g_normal.iter().find(|(b, _)| b.starts_with("agy")).unwrap();
        let gem_entry = g_normal.iter().find(|(b, _)| b.starts_with("gemini")).unwrap();
        assert_eq!(agy_entry.1, vec!["--conversation", "conv-99", "-p", "hello"]);
        assert_eq!(gem_entry.1, vec!["-p", "hello"]);

        // Non-Claude tools with fork_session=true start fresh (never write into open terminal session)
        let g_fork = candidate_binaries("gemini", &mk_wake("conv-99", true), "hello");
        let agy_fork = g_fork.iter().find(|(b, _)| b.starts_with("agy")).unwrap();
        assert_eq!(agy_fork.1, vec!["-p", "hello"]);

        let x_normal = candidate_binaries("codex", &mk_wake("cx-7", false), "hello");
        assert_eq!(x_normal[0].1, vec!["exec", "resume", "cx-7", "hello"]);
        let x_fork = candidate_binaries("codex", &mk_wake("cx-7", true), "hello");
        assert_eq!(x_fork[0].1, vec!["exec", "hello"]);
    }
}
