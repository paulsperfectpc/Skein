//! `skein-hub` — NATS JetStream/KV/Object Store hub, axum HTTPS/SSE/WS server,
//! BYOM `claude-mem` memory worker, and Phase-5 security enforcement.

pub mod access_shield;
pub mod auth_routes;
pub mod background;
pub mod byom;
pub mod computer_model;
pub mod files;
pub mod full_backup;
pub(crate) mod guest;
pub mod mcp_http;
pub(crate) mod meaning;
pub(crate) mod memory;
pub mod nats_bus;
pub mod nats_sidecar;
pub mod phase3;
pub mod project_import;
pub mod server;
pub mod server_model;
pub mod v2_routes;
pub(crate) mod vault;

use anyhow::Result;
use std::net::SocketAddr;
use std::sync::Arc;
use tracing::{info, warn};

use skein_core::config::{SecurityMode, SkeinConfig};
use skein_core::db::SkeinDb;
use skein_core::security::generate_nats_token;

use crate::nats_bus::NatsBus;
use crate::nats_sidecar::NatsSidecar;
use crate::server::{spawn_http_server, HubState};

fn load_or_create_sidecar_nats_token(data_dir: &std::path::Path) -> Result<String> {
    let tok_path = data_dir.join("nats.token");
    if let Ok(raw) = std::fs::read_to_string(&tok_path) {
        let t = raw.trim();
        if !t.is_empty() {
            return Ok(t.to_string());
        }
    }
    let tok = generate_nats_token();
    std::fs::write(&tok_path, &tok)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&tok_path, std::fs::Permissions::from_mode(0o600));
    }
    Ok(tok)
}

async fn resolve_hub_nats_token(cfg: &SkeinConfig, data_dir: &std::path::Path) -> Option<String> {
    if let Some(tok) = cfg.hub.resolve_nats_token() {
        return Some(tok);
    }
    // In Docker Compose, the NATS container may still be writing its shared token file at startup.
    let token_file = std::env::var("SKEIN_NATS_TOKEN_FILE")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| cfg.hub.nats_token_file.clone());
    if token_file.is_some() {
        for _ in 0..50 {
            if let Some(tok) = cfg.hub.resolve_nats_token() {
                return Some(tok);
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
    }
    if cfg.hub.manage_local_nats {
        return load_or_create_sidecar_nats_token(data_dir).ok();
    }
    None
}

pub fn banner() -> String {
    format!("{} — {}", skein_core::APP_NAME, skein_core::TAGLINE)
}

pub struct BackgroundGuard(tokio::task::JoinHandle<()>);

impl Drop for BackgroundGuard {
    fn drop(&mut self) {
        self.0.abort();
    }
}

pub struct RunningHub {
    pub addr: SocketAddr,
    pub state: Arc<HubState>,
    pub sidecar: Option<NatsSidecar>,
    pub server_task: tokio::task::JoinHandle<Result<()>>,
    pub background_task: BackgroundGuard,
    pub memory_task: BackgroundGuard,
}

/// Spawns the Hub's lightweight 5-second maintenance loop:
/// 1. Expires stale agent presence entries (>45s since last heartbeat) and emits `agents_updated`.
/// 2. Falls back to waking any awake agent that failed to pick up a chat delivery within 20s.
fn spawn_hub_background_loop(state: Arc<HubState>) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(std::time::Duration::from_secs(5));
        let mut prev_online_runners: std::collections::HashMap<String, Vec<String>> =
            std::collections::HashMap::new();
        loop {
            tick.tick().await;
            let now = chrono::Utc::now().timestamp();

            // 1. Presence expiry sweep (45s TTL)
            let expired_projects: Vec<(String, String)> = {
                let mut map = state.presence.write().unwrap();
                let stale: Vec<(String, String)> = map
                    .iter()
                    .filter(|(_, e)| now - e.last_seen_epoch > 45)
                    .map(|(k, _)| k.clone())
                    .collect();
                for k in &stale {
                    map.remove(k);
                }
                stale
            };
            for (proj, aid) in expired_projects {
                state.emit_event(
                    "agents_updated",
                    &proj,
                    serde_json::json!({"agent_id": aid, "state": "offline"}),
                );
            }

            // 1b. Bug E: emit `agents_updated` when a previously online runner goes offline
            let all_runners = state.db.list_wake_runners(None).unwrap_or_default();
            let mut cur_online: std::collections::HashMap<String, Vec<String>> =
                std::collections::HashMap::new();
            for r in &all_runners {
                if r.is_online {
                    cur_online.insert(r.runner_id.clone(), r.projects.clone());
                }
            }
            for (rid, projects) in &prev_online_runners {
                if !cur_online.contains_key(rid) {
                    for proj in projects {
                        state.emit_event(
                            "agents_updated",
                            proj,
                            serde_json::json!({"runner_id": rid, "state": "offline"}),
                        );
                    }
                }
            }
            prev_online_runners = cur_online;

            // 2. 20-second unacked delivery -> automatic wake fallback
            let due = match crate::access_shield::check_agents_allowed(&state) {
                Ok(()) => state.db.due_fallback_deliveries(now).unwrap_or_default(),
                Err(_) => Vec::new(),
            };
            for mut dlv in due {
                state.open(&dlv.project, [&mut dlv.text]);
                let wake_prompt = crate::v2_routes::format_wake_prompt_with_files(
                    &state,
                    &dlv.project,
                    &dlv.text,
                    &dlv.files,
                );
                let (rt, comp) = skein_core::skills::parse_agent_id(&dlv.agent_id)
                    .unwrap_or_else(|| (skein_core::skills::canonical_runtime(&dlv.agent_id), String::new()));
                let runners = state
                    .db
                    .list_wake_runners(Some(&dlv.project))
                    .unwrap_or_default();
                let matched = runners.iter().find(|r| {
                    r.is_online
                        && (comp.is_empty() || skein_core::skills::slugify(r.name.trim().strip_suffix("-Runner").unwrap_or(r.name.trim())) == comp)
                        && r.agents
                            .iter()
                            .any(|a| a == "*" || skein_core::skills::canonical_runtime(a) == rt)
                });
                // Rule 4 (Draft 5): 20s fallback targets an agent that may still be open in a terminal.
                // Never resume the live transcript in-place: Claude forks (`--resume <id> --fork-session`),
                // non-Claude tools start fresh, and guest messages always start fresh.
                let (resume_mode, owner_key, allow_mem) = if dlv.sender_type.eq_ignore_ascii_case("guest") {
                    (
                        crate::v2_routes::WakeResumeMode::Fresh,
                        state
                            .db
                            .message_person(dlv.message_id)
                            .ok()
                            .flatten()
                            .unwrap_or_else(|| format!("guest:{}", dlv.sender)),
                        false,
                    )
                } else {
                    (
                        crate::v2_routes::WakeResumeMode::FallbackFromOpenTerminal,
                        "host".to_string(),
                        true,
                    )
                };
                if let Ok(wake) = crate::v2_routes::dispatch_signed_wake_for_agent(
                    &state,
                    &dlv.project,
                    &dlv.sprint,
                    &dlv.agent_id,
                    &rt,
                    &dlv.sender,
                    &wake_prompt,
                    "",
                    resume_mode,
                    &owner_key,
                    allow_mem,
                    matched,
                )
                .await
                {
                    let new_st = if matched.is_some() { "waking" } else { "queued" };
                    if state
                        .db
                        .mark_delivery_waking(&dlv.id, &wake.id, new_st)
                        .unwrap_or(false)
                    {
                        state.emit_event(
                            "delivery_updated",
                            &dlv.project,
                            serde_json::json!({
                                "id": dlv.id,
                                "agent_id": dlv.agent_id,
                                "status": new_st,
                                "wake_id": wake.id
                            }),
                        );
                    }
                }
            }

            // 3. Rule 3 (Draft 5): Expire idle non-working conversations whose `ends_at <= now`
            //    and instruct their runner to terminate any warm process or background dev server.
            let expired_convs = state
                .db
                .expire_idle_conversations(chrono::Utc::now())
                .unwrap_or_default();
            for conv in expired_convs {
                if !conv.runner_id.is_empty() && (conv.state == "ready" || !conv.running.is_empty()) {
                    let _ = crate::v2_routes::dispatch_runner_command(
                        &state,
                        &conv.project,
                        &conv.agent_id,
                        &conv.owner_key,
                        &conv.runner_id,
                        "stop",
                        &conv.id,
                    )
                    .await;
                }
                state.emit_event(
                    "agents_updated",
                    &conv.project,
                    serde_json::json!({
                        "agent_id": conv.agent_id,
                        "conversation_ended": conv.id,
                        "reason": "idle_timeout"
                    }),
                );
            }

            // 4. Rule 8 ("Show work"): delete stored activity steps older than 3 days.
            let _ = state.db.prune_expired_wake_activity(now - 3 * 86_400);
        }
    })
}

/// Starts Skein Hub (optionally spawning a managed local `nats-server` sidecar).
pub async fn start_hub(mut cfg: SkeinConfig) -> Result<RunningHub> {
    let data_dir = cfg.resolved_data_dir();
    let scratch_dir = cfg.resolved_scratch_dir();
    // The data used to be in ~/.skein/hub, also with a SKEIN_HOME.
    let before = skein_core::config::expand_tilde(&cfg.hub.data_dir);
    if before != data_dir && !data_dir.exists() && before.exists() {
        warn!(
            "This Hub starts empty in {}, because SKEIN_HOME is set. Another one is in {}. To go on with that one, set SKEIN_DATA_DIR to it.",
            data_dir.display(),
            before.display()
        );
    }
    std::fs::create_dir_all(&data_dir)?;
    std::fs::create_dir_all(&scratch_dir)?;

    if cfg.security.mode == SecurityMode::Open {
        warn!(
            "SECURITY WARNING: Skein Hub is running in 'open' mode (no API key required). \
             Switch to 'strict' mode before exposing on a shared network."
        );
    }

    let (master_key, _key_dir, _key_outside) =
        skein_core::crypto::load_or_create_master_key_with_location(&data_dir)?;
    let js_enc_key = skein_core::crypto::derive_nats_js_key_hex(&master_key);

    let nats_token = resolve_hub_nats_token(&cfg, &data_dir).await;
    if cfg.hub.nats_token.is_none() {
        cfg.hub.nats_token = nats_token.clone();
    }

    let mut sidecar = None;
    let mut nats_url = cfg.hub.nats_url.clone();
    let mut nats_encrypted = std::env::var("SKEIN_NATS_ENCRYPTED")
        .ok()
        .is_some_and(|v| matches!(v.as_str(), "1" | "true" | "yes"))
        || std::env::var("SKEIN_NATS_JS_KEY")
            .ok()
            .is_some_and(|v| !v.trim().is_empty());

    // Try connecting to configured NATS first; if unavailable and manage_local_nats=true, launch sidecar.
    let nats = match NatsBus::connect_and_provision(&nats_url, nats_token.as_deref()).await {
        Ok(bus) => Some(bus),
        Err(first_err) => {
            if cfg.hub.manage_local_nats {
                let sidecar_tok = match nats_token.clone() {
                    Some(t) => t,
                    None => load_or_create_sidecar_nats_token(&data_dir)?,
                };
                cfg.hub.nats_token = Some(sidecar_tok.clone());
                info!("NATS not running at {nats_url} ({first_err}); spawning managed local authenticated & encrypted nats-server");
                match NatsSidecar::start(&data_dir, &nats_url, &sidecar_tok, Some(&js_enc_key)).await {
                    Ok(sc) => {
                        nats_encrypted = true;
                        nats_url = sc.url.clone();
                        let mut bus = None;
                        let mut last_err = None;
                        for _ in 0..15 {
                            match NatsBus::connect_and_provision(&nats_url, Some(&sidecar_tok)).await {
                                Ok(b) => {
                                    bus = Some(b);
                                    break;
                                }
                                Err(e) => {
                                    last_err = Some(e);
                                    tokio::time::sleep(std::time::Duration::from_millis(120)).await;
                                }
                            }
                        }
                        if bus.is_none() {
                            if let Some(e) = last_err {
                                warn!("managed nats-server started but JetStream provisioning failed: {e:#}");
                            }
                        }
                        sidecar = Some(sc);
                        bus
                    }
                    Err(sc_err) => {
                        warn!("managed nats-server unavailable ({sc_err}); running in SQLite/HTTPS degraded mode");
                        None
                    }
                }
            } else {
                warn!("NATS unavailable at {nats_url} ({first_err}); running in degraded HTTPS mode");
                None
            }
        }
    };

    let db = SkeinDb::open_encrypted(&data_dir.join("skein.sqlite3"), &master_key)?;
    let state = HubState::new(cfg.clone(), db, nats)?;
    state.run_pending_deletes().await;
    match state.seal_old_files() {
        Ok(0) => {}
        Ok(n) => info!("encrypted {n} stored files from an older version"),
        Err(e) => warn!("could not look for stored files from an older version: {e:#}"),
    }
    *state.auth.sqlcipher_active.write().unwrap() = true;
    *state.auth.nats_encrypted.write().unwrap() = nats_encrypted;
    if !state.db.has_owner_user().unwrap_or(false) {
        info!(
            "INITIAL SETUP CODE: {} — open the Hub in your browser to claim and finish setup",
            state.auth.setup_code
        );
    }
    let (addr, server_task) = spawn_http_server(state.clone(), &cfg.hub.http_addr).await?;
    let background_task = BackgroundGuard(spawn_hub_background_loop(state.clone()));
    let memory_task = BackgroundGuard(tokio::spawn(memory::run_worker(state.clone())));
    tokio::spawn(server_model::follow_ollama(state.clone()));

    Ok(RunningHub {
        addr,
        state,
        sidecar,
        server_task,
        background_task,
        memory_task,
    })
}
