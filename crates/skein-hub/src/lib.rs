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

use skein_core::config::SkeinConfig;
use skein_core::db::SkeinDb;

use crate::nats_bus::NatsBus;
use crate::nats_sidecar::NatsSidecar;
use crate::server::{spawn_http_server, HubState};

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
pub async fn start_hub(cfg: SkeinConfig) -> Result<RunningHub> {
    let data_dir = cfg.resolved_data_dir();
    let scratch_dir = cfg.resolved_scratch_dir();
    std::fs::create_dir_all(&data_dir)?;
    std::fs::create_dir_all(&scratch_dir)?;

    let mut sidecar = None;
    let mut nats_url = cfg.hub.nats_url.clone();

    // Try connecting to configured NATS first; if unavailable and manage_local_nats=true, launch sidecar.
    let nats = match NatsBus::connect_and_provision(&nats_url).await {
        Ok(bus) => Some(bus),
        Err(first_err) => {
            if cfg.hub.manage_local_nats {
                info!("NATS not running at {nats_url} ({first_err}); spawning managed local nats-server");
                match NatsSidecar::start(&data_dir, &nats_url).await {
                    Ok(sc) => {
                        nats_url = sc.url.clone();
                        let mut bus = None;
                        let mut last_err = None;
                        for _ in 0..15 {
                            match NatsBus::connect_and_provision(&nats_url).await {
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
