//! `skein-hub` — NATS JetStream/KV/Object Store hub, axum HTTPS/SSE/WS server,
//! BYOM `claude-mem` memory worker, and Phase-5 security enforcement.

pub mod byom;
pub(crate) mod guest;
pub mod mcp_http;
pub mod nats_bus;
pub mod nats_sidecar;
pub mod server;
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

pub struct RunningHub {
    pub addr: SocketAddr,
    pub state: Arc<HubState>,
    pub sidecar: Option<NatsSidecar>,
    pub server_task: tokio::task::JoinHandle<Result<()>>,
}

/// Starts Skein Hub (optionally spawning a managed local `nats-server` sidecar).
pub async fn start_hub(mut cfg: SkeinConfig) -> Result<RunningHub> {
    let data_dir = cfg.resolved_data_dir();
    let scratch_dir = cfg.resolved_scratch_dir();
    std::fs::create_dir_all(&data_dir)?;
    std::fs::create_dir_all(&scratch_dir)?;

    if cfg.security.mode == SecurityMode::Open {
        warn!(
            "SECURITY WARNING: Skein Hub is running in 'open' mode (no API key required). \
             Switch to 'strict' mode before exposing on a shared network."
        );
    }

    let nats_token = resolve_hub_nats_token(&cfg, &data_dir).await;
    if cfg.hub.nats_token.is_none() {
        cfg.hub.nats_token = nats_token.clone();
    }

    let mut sidecar = None;
    let mut nats_url = cfg.hub.nats_url.clone();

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
                info!("NATS not running at {nats_url} ({first_err}); spawning managed local authenticated nats-server");
                match NatsSidecar::start(&data_dir, &nats_url, &sidecar_tok).await {
                    Ok(sc) => {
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

    let db = SkeinDb::open(&data_dir.join("skein.sqlite3"))?;
    let state = HubState::new(cfg.clone(), db, nats)?;
    let (addr, server_task) = spawn_http_server(state.clone(), &cfg.hub.http_addr).await?;

    Ok(RunningHub {
        addr,
        state,
        sidecar,
        server_task,
    })
}
