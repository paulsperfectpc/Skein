//! Outbound `skein runner` Remote-Wake Daemon (ZERO inbound SSH required!).
//! Connects outbound to Skein Hub over NATS (with automatic HTTP heartbeat pickup fallback),
//! enforces a strict local `~/.skein/runner.toml` allowlist of project folders & agent binaries,
//! spawns CLI agents safely via direct `argv` execution (zero `sh -c` / `cmd /c`), and
//! reports wake lifecycle updates cleanly back to the Hub.

use anyhow::{Context, Result};
use futures::StreamExt;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::Mutex;

use skein_core::config::skein_home_dir;
use skein_core::security::compute_device_fingerprint;
use skein_core::skills::canonical_runtime;
use skein_core::types::{RunnerHeartbeatRequest, UpdateWakeStatusRequest, WakeRequest};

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
            let args = vec!["-p".to_string(), prompt_arg.to_string()];
            #[cfg(target_os = "windows")]
            {
                vec![
                    ("agy.exe", args.clone()),
                    ("agy.cmd", args.clone()),
                    ("agy", args.clone()),
                    ("gemini.exe", args.clone()),
                    ("gemini.cmd", args.clone()),
                    ("gemini", args),
                ]
            }
            #[cfg(not(target_os = "windows"))]
            {
                vec![("agy", args.clone()), ("gemini", args)]
            }
        }
        "codex" => {
            let args = vec!["exec".to_string(), prompt_arg.to_string()];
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
        cmd.current_dir(dir).args(&args);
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

    // Try outbound NATS subscription first; gracefully continue in HTTP heartbeat mode if NATS 4222 is unreachable
    let nats_sub = match async_nats::connect(&cfg.nats_url).await {
        Ok(nc) => match nc.subscribe("skein.*.wake.*").await {
            Ok(sub) => {
                println!(
                    "Skein Runner `{}` connected outbound via NATS ({}) — listening for allowlisted wakes (0 inbound ports!)",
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

    // Spawn NATS wake listener if connected
    if let Some((_nc, mut sub)) = nats_sub {
        let cfg_c = cfg.clone();
        let cli_c = client.clone();
        let seen_c = seen_wakes.clone();
        tokio::spawn(async move {
            while let Some(msg) = sub.next().await {
                if let Ok(wake) = serde_json::from_slice::<WakeRequest>(&msg.payload) {
                    handle_wake_once(cfg_c.clone(), cli_c.clone(), seen_c.clone(), wake).await;
                }
            }
        });
    }

    // Outbound heartbeat loop (registers runner & drains queued wakes in HTTP fallback mode)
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
        if let Ok(resp) = client
            .post_json("/api/v1/runners/heartbeat", &serde_json::to_value(&hb)?)
            .await
        {
            if let Ok(pending) =
                serde_json::from_value::<Vec<WakeRequest>>(resp["pending_wakes"].clone())
            {
                for wake in pending {
                    handle_wake_once(cfg.clone(), client.clone(), seen_wakes.clone(), wake).await;
                }
            }
        }

        if once {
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
    wake: WakeRequest,
) {
    {
        let mut guard = seen.lock().await;
        if !guard.insert(wake.id.clone()) {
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
                    })
                    .unwrap_or(json!({})),
                )
                .await;
        }
        Ok((dir, agent_family)) => {
            println!(
                "[runner] Executing allowlisted wake {} -> @{} in {}",
                wake.id,
                agent_family,
                dir.display()
            );
            let _ = client
                .post_json(
                    &status_path,
                    &serde_json::to_value(UpdateWakeStatusRequest {
                        runner_id: cfg.runner_id.clone(),
                        status: "running".to_string(),
                        result_note: format!("Spawning {agent_family} in {}", dir.display()),
                    })
                    .unwrap_or(json!({})),
                )
                .await;

            match execute_allowlisted_wake(
                &dir,
                &agent_family,
                &wake,
                cfg.wake_timeout_secs,
                cfg.allow_gui_notify,
            )
            .await
            {
                Ok((note, board_reply)) => {
                    // Auto-post the woken agent's stdout reply back to Workspace Comms (Hub guardrails auto-spill if verbose!)
                    if let Some(reply_txt) = board_reply {
                        let sender_name = if wake.target_agent.eq_ignore_ascii_case("all") {
                            format!("{}-runner", agent_family)
                        } else {
                            wake.target_agent.clone()
                        };
                        let _ = client
                            .post_json(
                                &format!("/api/v1/projects/{}/messages", wake.project),
                                &json!({
                                    "sprint": wake.sprint,
                                    "sender": sender_name,
                                    "sender_type": "agent",
                                    "recipient": wake.requested_by,
                                    "kind": "reply",
                                    "tag": "WAKE-REPLY",
                                    "text": format!("[WAKE-REPLY] {}", reply_txt),
                                    "request_id": format!("wake-reply-{}", wake.id)
                                }),
                            )
                            .await;
                    }
                    let _ = client
                        .post_json(
                            &status_path,
                            &serde_json::to_value(UpdateWakeStatusRequest {
                                runner_id: cfg.runner_id.clone(),
                                status: "completed".to_string(),
                                result_note: note,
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
            runner_id: "".into(),
            requested_by: "Paul".into(),
            prompt: "hi".into(),
            resume_session_id: "".into(),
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
}
