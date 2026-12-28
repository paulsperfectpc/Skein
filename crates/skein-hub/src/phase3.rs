//! Phase 3 Hub Features (`CONTRACTS.md` Section 11):
//! 1. Outbound Remote Runner WebSocket (`GET /api/v1/runners/ws`) — instant <50ms wake/command push
//!    through Cloudflare Tunnel/WARP, BunkerWeb, Caddy, and Skein Cloud with zero public NATS ports!
//! 2. SMTP Email Settings & One-Time Invite Emails (`GET/PUT /api/v1/settings/email`, `POST /test`)
//! 3. Pre-Edit File-Overlap Warning (`GET /api/v1/projects/:p/overlaps`) — "Vibe-Coding with Friends"
//! 4. Streamer-Safe Mode & Edge-Cached Delayed Viewer Link (`/projects/:p/viewer`, `/api/v1/watch/snapshot`, `/watch`)

use axum::{
    body::Bytes,
    extract::{
        ws::{Message as WsMsg, WebSocket, WebSocketUpgrade},
        Path, Query, State,
    },
    http::{header, HeaderMap, HeaderValue, Method, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, post},
    Extension, Json, Router,
};
use chrono::Utc;
use lettre::{
    message::{header::ContentType, MultiPart, SinglePart},
    transport::smtp::{
        authentication::Credentials,
        client::{Tls, TlsParameters},
    },
    AsyncSmtpTransport, AsyncTransport, Message as EmailMessage, Tokio1Executor,
};
use serde::Deserialize;
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    sync::{Arc, RwLock},
    time::Duration,
};
use tokio::sync::mpsc;

use skein_core::{
    crypto,
    guardrails::redact_sensitive,
    security::{sign_runner_command, sign_wake_frame},
    types::*,
};

use crate::guest::{self, api_err, ApiErr, Guest};
use crate::server::{authorize, err_500, HubState};
use crate::v2_routes::{build_project_roster_for_owner, hub_base_from_headers};

// =========================================================================
// 1. Live Remote Runner WebSocket Registry (`GET /api/v1/runners/ws`)
// =========================================================================

/// Maps `runner_id -> outbound text channel` for runners connected over `/api/v1/runners/ws`.
#[derive(Default)]
pub struct RunnerStreamRegistry {
    peers: RwLock<HashMap<String, mpsc::UnboundedSender<String>>>,
}

impl RunnerStreamRegistry {
    pub fn register(&self, runner_id: &str, tx: mpsc::UnboundedSender<String>) {
        self.peers
            .write()
            .unwrap()
            .insert(runner_id.to_string(), tx);
    }

    pub fn unregister(&self, runner_id: &str) {
        self.peers.write().unwrap().remove(runner_id);
    }

    /// Pushes a signed wake frame instantaneously to a WebSocket-connected runner.
    pub fn push_wake(&self, runner_id: &str, frame: &SignedWakeFrame) -> bool {
        let payload = match serde_json::to_string(&json!({
            "type": "wake",
            "frame": frame
        })) {
            Ok(s) => s,
            Err(_) => return false,
        };
        self.send_raw(runner_id, payload)
    }

    /// Pushes a signed Hub -> Runner control command (`stop` / `close_warm`) instantaneously.
    pub fn push_command(&self, runner_id: &str, frame: &SignedRunnerCommand) -> bool {
        let payload = match serde_json::to_string(&json!({
            "type": "command",
            "frame": frame
        })) {
            Ok(s) => s,
            Err(_) => return false,
        };
        self.send_raw(runner_id, payload)
    }

    fn send_raw(&self, runner_id: &str, payload: String) -> bool {
        let tx_opt = self.peers.read().unwrap().get(runner_id).cloned();
        if let Some(tx) = tx_opt {
            if tx.send(payload).is_ok() {
                return true;
            }
            self.peers.write().unwrap().remove(runner_id);
        }
        false
    }

    pub fn is_connected(&self, runner_id: &str) -> bool {
        self.peers.read().unwrap().contains_key(runner_id)
    }
}

pub fn phase3_router() -> Router<Arc<HubState>> {
    Router::new()
        // Outbound remote runner WebSocket (zero public NATS!)
        .route("/api/v1/runners/ws", get(runner_ws_handler))
        // SMTP Email Settings & Test button
        .route(
            "/api/v1/settings/email",
            get(get_email_settings).put(put_email_settings),
        )
        .route("/api/v1/settings/email/test", post(test_email_settings))
        // Pre-edit file-overlap warning
        .route("/api/v1/projects/{project}/overlaps", get(get_project_overlaps))
        // Streamer-Safe Mode & Delayed Read-Only Viewer Link
        .route(
            "/api/v1/projects/{project}/viewer",
            get(get_project_viewer).patch(patch_project_viewer),
        )
        .route("/api/v1/watch/snapshot", get(get_watch_snapshot))
        .route("/watch", get(crate::guest::join_page))
}

#[derive(Deserialize)]
struct RunnerWsInbound {
    #[serde(rename = "type")]
    msg_type: String, // hello | heartbeat
    #[serde(default)]
    runner_id: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    os: String,
    #[serde(default)]
    device_fp: String,
    #[serde(default)]
    projects: Vec<String>,
    #[serde(default)]
    projects_meta: Vec<ComputerProjectInfo>,
    #[serde(default)]
    agents: Vec<String>,
    #[serde(default)]
    status: String,
}

async fn runner_ws_handler(
    ws: WebSocketUpgrade,
    State(state): State<Arc<HubState>>,
    headers: HeaderMap,
) -> Result<Response, ApiErr> {
    let ctx = authorize(
        &state,
        &headers,
        &Method::GET,
        "/api/v1/runners/ws",
        b"",
        None,
        false,
    )?;
    if guest::is_guest(&ctx) {
        return Err(api_err(
            StatusCode::FORBIDDEN,
            "ERR:PROJECT_FORBIDDEN",
            "guest invite keys cannot attach a runner WebSocket",
        ));
    }
    let key_member = guest::member_from_headers(&state, &headers);
    Ok(ws.on_upgrade(move |socket| handle_runner_ws(socket, state, ctx, key_member)))
}

async fn handle_runner_ws(
    mut socket: WebSocket,
    state: Arc<HubState>,
    ctx: IdentityContext,
    key_member: Option<UserSummary>,
) {
    let (tx, mut rx) = mpsc::unbounded_channel::<String>();
    let mut registered_runner_id: Option<String> = None;
    let mut last_req: Option<RunnerHeartbeatRequest> = None;
    // 30s keepalive Ping keeps the tunnel alive through Cloudflare Proxy (~100s WS idle limit) & BunkerWeb!
    let mut keepalive = tokio::time::interval_at(
        tokio::time::Instant::now() + Duration::from_secs(30),
        Duration::from_secs(30),
    );
    keepalive.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

    loop {
        tokio::select! {
            _ = keepalive.tick() => {
                if socket.send(WsMsg::Ping(Bytes::from_static(b"skein-runner-ka"))).await.is_err() {
                    break;
                }
                // Refresh heartbeat timestamp while connected over WebSocket so runner stays online!
                if let Some(ref mut hb) = last_req {
                    hb.status = "online".to_string();
                    let _ = state.db.upsert_wake_runner(hb);
                }
            }
            Some(outbound) = rx.recv() => {
                if socket.send(WsMsg::Text(outbound.into())).await.is_err() {
                    break;
                }
            }
            incoming = socket.recv() => {
                match incoming {
                    Some(Ok(WsMsg::Text(raw))) => {
                        let Ok(msg) = serde_json::from_str::<RunnerWsInbound>(&raw) else {
                            continue;
                        };
                        if !matches!(msg.msg_type.as_str(), "hello" | "heartbeat") {
                            continue;
                        }
                        let rid = if !msg.runner_id.trim().is_empty() {
                            msg.runner_id.trim().to_string()
                        } else if let Some(ref r) = registered_runner_id {
                            r.clone()
                        } else {
                            continue;
                        };

                        // Enforce exact same device_fp / runner_id ownership & member project walls as HTTP heartbeat!
                        if !ctx.is_admin {
                            let expected_rid = format!(
                                "runner-{}",
                                ctx.device_fp.chars().take(10).collect::<String>()
                            );
                            if !ctx.device_fp.is_empty()
                                && (rid != expected_rid
                                    || (!msg.device_fp.is_empty() && msg.device_fp != ctx.device_fp))
                            {
                                let _ = socket
                                    .send(WsMsg::Text(
                                        json!({"type": "error", "code": "ERR:FORBIDDEN", "error": "runner_id does not match device"})
                                            .to_string()
                                            .into(),
                                    ))
                                    .await;
                                break;
                            }
                        }

                        let mut projects = if !msg.projects.is_empty() {
                            msg.projects.clone()
                        } else {
                            last_req.as_ref().map(|r| r.projects.clone()).unwrap_or_default()
                        };
                        let mut projects_meta = if !msg.projects_meta.is_empty() {
                            msg.projects_meta.clone()
                        } else {
                            last_req.as_ref().map(|r| r.projects_meta.clone()).unwrap_or_default()
                        };
                        if let Some(ref u) = key_member {
                            let allowed: Vec<String> = u.projects.iter().map(|p| p.slug.clone()).collect();
                            if projects.iter().any(|p| p == "*") {
                                projects = allowed.clone();
                            } else {
                                projects.retain(|p| allowed.iter().any(|a| a == p));
                            }
                            projects_meta.retain(|m| allowed.iter().any(|a| a == &m.slug));
                        }

                        let hb = RunnerHeartbeatRequest {
                            runner_id: rid.clone(),
                            name: if msg.name.trim().is_empty() {
                                last_req.as_ref().map(|r| r.name.clone()).unwrap_or_else(|| rid.clone())
                            } else {
                                msg.name.clone()
                            },
                            os: if msg.os.trim().is_empty() {
                                last_req.as_ref().map(|r| r.os.clone()).unwrap_or_else(|| "unknown".to_string())
                            } else {
                                msg.os.clone()
                            },
                            device_fp: if msg.device_fp.trim().is_empty() {
                                ctx.device_fp.clone()
                            } else {
                                msg.device_fp.clone()
                            },
                            projects,
                            projects_meta,
                            agents: if !msg.agents.is_empty() {
                                msg.agents.clone()
                            } else {
                                last_req.as_ref().map(|r| r.agents.clone()).unwrap_or_default()
                            },
                            transport: "wss".to_string(),
                            status: if msg.status.trim().is_empty() {
                                "online".to_string()
                            } else {
                                msg.status.clone()
                            },
                        };

                        let Ok(runner) = state.db.upsert_wake_runner(&hb) else {
                            continue;
                        };
                        if !hb.projects_meta.is_empty() {
                            let _ = state
                                .db
                                .update_runner_projects_meta(&runner.runner_id, &hb.projects_meta);
                        }
                        if registered_runner_id.as_deref() != Some(runner.runner_id.as_str()) {
                            if let Some(prev) = registered_runner_id.take() {
                                state.runner_streams.unregister(&prev);
                            }
                            state.runner_streams.register(&runner.runner_id, tx.clone());
                            registered_runner_id = Some(runner.runner_id.clone());
                        }
                        for p in &runner.projects {
                            state.emit_event(
                                "runner_updated",
                                p,
                                serde_json::to_value(&runner).unwrap_or(json!({})),
                            );
                            if hb.status == "started" {
                                state.emit_event("wake_updated", p, json!({}));
                            }
                        }

                        // Send welcome ack + immediately flush any pending signed commands & wakes!
                        let _ = socket
                            .send(WsMsg::Text(
                                json!({"type": "welcome", "runner": runner}).to_string().into(),
                            ))
                            .await;
                        if let Ok(Some(key)) = state
                            .db
                            .get_runner_wake_key(&runner.runner_id, &state.master_key)
                        {
                            let now = Utc::now().timestamp();
                            for cmd in state
                                .db
                                .drain_runner_commands(&runner.runner_id)
                                .unwrap_or_default()
                            {
                                if let Ok(frame) =
                                    sign_runner_command(&key, &cmd, &runner.runner_id, now)
                                {
                                    let _ = socket
                                        .send(WsMsg::Text(
                                            json!({"type": "command", "frame": frame})
                                                .to_string()
                                                .into(),
                                        ))
                                        .await;
                                }
                            }
                            for wake in state
                                .db
                                .pending_wakes_for_runner(&runner)
                                .unwrap_or_default()
                            {
                                if let Ok(frame) =
                                    sign_wake_frame(&key, &wake, &runner.runner_id, now)
                                {
                                    let _ = socket
                                        .send(WsMsg::Text(
                                            json!({"type": "wake", "frame": frame})
                                                .to_string()
                                                .into(),
                                        ))
                                        .await;
                                }
                            }
                        }
                        last_req = Some(hb);
                    }
                    Some(Ok(WsMsg::Ping(p))) => {
                        let _ = socket.send(WsMsg::Pong(p)).await;
                    }
                    Some(Ok(WsMsg::Close(_))) | None => break,
                    _ => {}
                }
            }
        }
    }

    if let Some(rid) = registered_runner_id {
        state.runner_streams.unregister(&rid);
    }
}

// =========================================================================
// 2. SMTP Email Settings, Test Button & One-Time Invite Mailer
// =========================================================================

fn load_effective_email_settings(state: &HubState) -> EmailSettings {
    let mut cfg = crypto::load_email_settings(&state.data_dir);
    cfg.password_set = crypto::has_email_password(&state.data_dir, &state.master_key);
    cfg
}

async fn get_email_settings(
    State(state): State<Arc<HubState>>,
    headers: HeaderMap,
) -> Result<Json<EmailSettings>, ApiErr> {
    authorize(
        &state,
        &headers,
        &Method::GET,
        "/api/v1/settings/email",
        b"",
        None,
        true,
    )?;
    Ok(Json(load_effective_email_settings(&state)))
}

#[derive(Deserialize)]
struct PutEmailSettingsRequest {
    enabled: bool,
    host: String,
    #[serde(default = "default_smtp_port")]
    port: u16,
    #[serde(default = "default_smtp_sec")]
    security: String, // starttls | tls | none
    #[serde(default)]
    username: String,
    /// Write-only SMTP password: omitted preserves existing secret, `""` clears it.
    #[serde(default)]
    password: Option<String>,
    from_address: String,
    #[serde(default = "default_from_name")]
    from_name: String,
}

fn default_smtp_port() -> u16 {
    587
}
fn default_smtp_sec() -> String {
    "starttls".to_string()
}
fn default_from_name() -> String {
    "Skein".to_string()
}

async fn put_email_settings(
    State(state): State<Arc<HubState>>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Json<EmailSettings>, ApiErr> {
    let ctx = authorize(
        &state,
        &headers,
        &Method::PUT,
        "/api/v1/settings/email",
        &body,
        None,
        true,
    )?;
    let req: PutEmailSettingsRequest = serde_json::from_slice(&body)
        .map_err(|e| api_err(StatusCode::BAD_REQUEST, "ERR:BAD_REQUEST", e.to_string()))?;

    let sec = req.security.trim().to_ascii_lowercase();
    if !matches!(sec.as_str(), "starttls" | "tls" | "none") {
        return Err(api_err(
            StatusCode::BAD_REQUEST,
            "ERR:BAD_REQUEST",
            "security must be starttls, tls, or none",
        ));
    }
    if req.enabled && (req.host.trim().is_empty() || req.from_address.trim().is_empty()) {
        return Err(api_err(
            StatusCode::BAD_REQUEST,
            "ERR:BAD_REQUEST",
            "host and from_address are required when email is enabled",
        ));
    }

    if let Some(pw) = req.password {
        crypto::save_email_password(&state.data_dir, &state.master_key, &pw).map_err(err_500)?;
    }

    let prev = crypto::load_email_settings(&state.data_dir);
    let next = EmailSettings {
        enabled: req.enabled,
        host: req.host.trim().to_string(),
        port: req.port,
        security: sec,
        username: req.username.trim().to_string(),
        password_set: crypto::has_email_password(&state.data_dir, &state.master_key),
        from_address: req.from_address.trim().to_string(),
        from_name: if req.from_name.trim().is_empty() {
            "Skein".to_string()
        } else {
            req.from_name.trim().to_string()
        },
        last_test: prev.last_test,
    };
    crypto::save_email_settings(&state.data_dir, &next).map_err(err_500)?;
    state
        .audit(&ctx, "hub", "http", "https", "email.update", "global", b"", 0)
        .await;
    Ok(Json(next))
}

#[derive(Deserialize)]
struct TestEmailRequest {
    to: String,
}

async fn test_email_settings(
    State(state): State<Arc<HubState>>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Json<Value>, ApiErr> {
    let ctx = authorize(
        &state,
        &headers,
        &Method::POST,
        "/api/v1/settings/email/test",
        &body,
        None,
        true,
    )?;
    let req: TestEmailRequest = serde_json::from_slice(&body)
        .map_err(|e| api_err(StatusCode::BAD_REQUEST, "ERR:BAD_REQUEST", e.to_string()))?;
    let to = req.to.trim();
    if !to.contains('@') {
        return Err(api_err(
            StatusCode::BAD_REQUEST,
            "ERR:BAD_REQUEST",
            "provide a valid recipient email address",
        ));
    }
    let mut cfg = load_effective_email_settings(&state);
    let result = send_smtp_mail(
        &state,
        &cfg,
        to,
        "Skein Hub — SMTP test message",
        "Your Skein Hub email configuration is working! Friend invite links can now be sent by email.",
        "<p>Your <strong>Skein Hub</strong> email configuration is working! Friend invite links can now be sent by email.</p>",
    )
    .await;

    let now = Utc::now().to_rfc3339();
    let (ok, msg) = match result {
        Ok(()) => (true, format!("Test email sent to {to}")),
        Err(e) => (false, e),
    };
    let last_test = AuthProviderTestResult {
        ok,
        at: now,
        message: msg.clone(),
    };
    cfg.last_test = Some(last_test.clone());
    let _ = crypto::save_email_settings(&state.data_dir, &cfg);
    state
        .audit(&ctx, "hub", "http", "https", "email.test", "global", msg.as_bytes(), 0)
        .await;
    Ok(Json(json!({
        "ok": ok,
        "message": msg,
        "last_test": last_test
    })))
}

/// Sends a one-time invite link email (carrying ONLY the `#token` URL, NEVER a password).
pub(crate) async fn send_invite_email(
    state: &HubState,
    to_email: &str,
    project_name: &str,
    inviter: &str,
    join_url: &str,
) -> Result<(), String> {
    let cfg = load_effective_email_settings(state);
    if !cfg.enabled {
        return Err("SMTP email is not enabled in Settings -> Email".to_string());
    }
    let subject = format!("{inviter} invited you to \"{project_name}\" on Skein");
    let plain = format!(
        "Hi!\n\n{inviter} invited you to collaborate on \"{project_name}\" in Skein.\n\n\
         Open your one-time invite link to join:\n{join_url}\n\n\
         Keep this link private — anyone with it can claim the invite."
    );
    let html = format!(
        "<p>Hi!</p><p><strong>{inviter}</strong> invited you to collaborate on <strong>{project_name}</strong> in Skein.</p>\
         <p><a href=\"{join_url}\">Join project in Skein</a></p>\
         <p style=\"color:#666;font-size:12px\">Keep this link private — it contains your one-time invite token.</p>"
    );
    send_smtp_mail(state, &cfg, to_email.trim(), &subject, &plain, &html).await
}

async fn send_smtp_mail(
    state: &HubState,
    cfg: &EmailSettings,
    to: &str,
    subject: &str,
    plain_body: &str,
    html_body: &str,
) -> Result<(), String> {
    if cfg.host.trim().is_empty() || cfg.from_address.trim().is_empty() {
        return Err("SMTP host and from_address must be configured".to_string());
    }
    let from_mbox = format!("{} <{}>", cfg.from_name.replace('"', ""), cfg.from_address)
        .parse()
        .map_err(|e| format!("invalid from_address: {e}"))?;
    let to_mbox = to
        .parse()
        .map_err(|e| format!("invalid recipient email '{to}': {e}"))?;

    let email = EmailMessage::builder()
        .from(from_mbox)
        .to(to_mbox)
        .subject(subject)
        .multipart(
            MultiPart::alternative()
                .singlepart(
                    SinglePart::builder()
                        .header(ContentType::TEXT_PLAIN)
                        .body(plain_body.to_string()),
                )
                .singlepart(
                    SinglePart::builder()
                        .header(ContentType::TEXT_HTML)
                        .body(html_body.to_string()),
                ),
        )
        .map_err(|e| format!("building email: {e}"))?;

    let mut builder = AsyncSmtpTransport::<Tokio1Executor>::builder_dangerous(cfg.host.trim())
        .port(cfg.port)
        .timeout(Some(Duration::from_secs(12)));

    match cfg.security.as_str() {
        "tls" => {
            let tls = TlsParameters::new(cfg.host.trim().to_string())
                .map_err(|e| format!("TLS parameters: {e}"))?;
            builder = builder.tls(Tls::Wrapper(tls));
        }
        "starttls" => {
            let tls = TlsParameters::new(cfg.host.trim().to_string())
                .map_err(|e| format!("STARTTLS parameters: {e}"))?;
            builder = builder.tls(Tls::Required(tls));
        }
        _ => {
            builder = builder.tls(Tls::None);
        }
    }

    if !cfg.username.trim().is_empty() {
        let pw = crypto::load_email_password(&state.data_dir, &state.master_key).unwrap_or_default();
        builder = builder.credentials(Credentials::new(cfg.username.clone(), pw));
    }

    let mailer = builder.build();
    mailer
        .send(email)
        .await
        .map(|_| ())
        .map_err(|e| format!("SMTP send failed: {e}"))
}

// =========================================================================
// 3. Pre-Edit File-Overlap Warning (`GET /api/v1/projects/:p/overlaps`)
// =========================================================================

#[derive(Deserialize)]
struct OverlapsQuery {
    #[serde(default)]
    files: Option<String>,
    #[serde(default)]
    since_mins: Option<u64>,
    #[serde(default)]
    exclude_agent: Option<String>,
}

async fn get_project_overlaps(
    State(state): State<Arc<HubState>>,
    Path(project): Path<String>,
    headers: HeaderMap,
    Query(q): Query<OverlapsQuery>,
) -> Result<Json<Value>, ApiErr> {
    let path = format!("/api/v1/projects/{project}/overlaps");
    authorize(&state, &headers, &Method::GET, &path, b"", Some(&project), false)?;
    let files: Vec<String> = q
        .files
        .unwrap_or_default()
        .split(',')
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();
    let since_mins = q.since_mins.unwrap_or(30);
    let overlaps = state
        .db
        .find_file_overlaps(&project, &files, since_mins, q.exclude_agent.as_deref())
        .map_err(err_500)?;
    Ok(Json(json!({
        "project": project,
        "since_mins": since_mins,
        "overlaps": overlaps
    })))
}

// =========================================================================
// 4. Streamer-Safe Mode & Edge-Cached Delayed Viewer Link
// =========================================================================

fn watch_base_url(headers: &HeaderMap, state: &HubState) -> String {
    let pub_url = state.access_shield.policy.read().unwrap().public_url.clone();
    if !pub_url.trim().is_empty() {
        return pub_url.trim_end_matches('/').to_string();
    }
    hub_base_from_headers(headers, state)
        .trim_end_matches('/')
        .to_string()
}

async fn get_project_viewer(
    State(state): State<Arc<HubState>>,
    Path(project): Path<String>,
    headers: HeaderMap,
) -> Result<Json<ProjectViewerConfig>, ApiErr> {
    let path = format!("/api/v1/projects/{project}/viewer");
    authorize(&state, &headers, &Method::GET, &path, b"", Some(&project), true)?;
    let cfg = state.db.get_project_viewer(&project).map_err(err_500)?;
    Ok(Json(cfg))
}

#[derive(Deserialize)]
struct PatchViewerRequest {
    #[serde(default)]
    enabled: Option<bool>,
    #[serde(default)]
    delay_secs: Option<u64>,
    #[serde(default)]
    show_work: Option<bool>,
    #[serde(default)]
    show_files: Option<bool>,
    #[serde(default)]
    streamer_safe_mode: Option<bool>,
    #[serde(default)]
    rotate_token: bool,
}

async fn patch_project_viewer(
    State(state): State<Arc<HubState>>,
    Path(project): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Json<ProjectViewerConfig>, ApiErr> {
    let path = format!("/api/v1/projects/{project}/viewer");
    let ctx = authorize(&state, &headers, &Method::PATCH, &path, &body, Some(&project), true)?;
    let req: PatchViewerRequest = serde_json::from_slice(&body)
        .map_err(|e| api_err(StatusCode::BAD_REQUEST, "ERR:BAD_REQUEST", e.to_string()))?;
    let mut cfg = state
        .db
        .upsert_project_viewer(
            &project,
            req.enabled,
            req.delay_secs,
            req.show_work,
            req.show_files,
            req.streamer_safe_mode,
            req.rotate_token,
        )
        .map_err(err_500)?;
    if let Some(ref tok) = cfg.token {
        let base = watch_base_url(&headers, &state);
        cfg.watch_url = Some(format!("{base}/watch#{tok}"));
    }
    state
        .audit(&ctx, "hub", "http", "https", "viewer.update", &project, b"", 0)
        .await;
    Ok(Json(cfg))
}

#[derive(Deserialize)]
struct WatchSnapshotQuery {
    #[serde(default)]
    token: Option<String>,
}

/// Edge-cached read-only snapshot for Streamer Viewer Mode (`Cache-Control: public, max-age=3, s-maxage=3`).
/// Strict privacy rules:
/// - Chat messages ONLY (`audience == "chat"`) older than `now - delay_secs` (never memory!)
/// - Local paths & secret patterns scrubbed
/// - Files & Show-Work activity omitted unless streamer explicitly enabled them
async fn get_watch_snapshot(
    State(state): State<Arc<HubState>>,
    headers: HeaderMap,
    Query(q): Query<WatchSnapshotQuery>,
) -> Result<Response, ApiErr> {
    let raw_tok = headers
        .get("x-skein-watch")
        .and_then(|v| v.to_str().ok())
        .map(str::to_string)
        .or(q.token)
        .unwrap_or_default();
    let Some(viewer) = state
        .db
        .authenticate_watch_token(&raw_tok)
        .map_err(err_500)?
    else {
        return Err(api_err(
            StatusCode::UNAUTHORIZED,
            "ERR:WATCH_INVALID",
            "viewer link is disabled or invalid",
        ));
    };

    let now = Utc::now();
    let cutoff = now - chrono::Duration::seconds(viewer.delay_secs as i64);
    let project = &viewer.project;
    let project_name = state
        .db
        .get_project_settings(project)
        .map(|s| s.name)
        .unwrap_or_else(|_| project.clone());

    let raw_msgs = state
        .messages_filtered(project, None, 0, None, Some("chat"), None, 100)
        .map_err(err_500)?;
    let delayed_messages: Vec<Value> = raw_msgs
        .into_iter()
        .filter(|m| {
            chrono::DateTime::parse_from_rfc3339(&m.created_at)
                .map(|dt| dt.with_timezone(&Utc) <= cutoff)
                .unwrap_or(false)
        })
        .map(|m| {
            json!({
                "id": m.id,
                "sender": m.sender,
                "sender_type": m.sender_type,
                "text": scrub_streamer_paths(&redact_sensitive(&m.text)),
                "created_at": m.created_at
            })
        })
        .collect();

    let roster = build_project_roster_for_owner(&state, project, "host");
    let agents: Vec<Value> = roster
        .into_iter()
        .map(|a| {
            let working = a
                .conversation
                .as_ref()
                .is_some_and(|c| c.state == "working");
            json!({
                "agent_id": a.agent_id,
                "display_name": a.display_name,
                "runtime": a.runtime,
                "state": a.state,
                "working": working
            })
        })
        .collect();

    let mut payload = json!({
        "project": project,
        "project_name": project_name,
        "delay_secs": viewer.delay_secs,
        "generated_at": now.to_rfc3339(),
        "agents": agents,
        "messages": delayed_messages
    });

    if viewer.show_files {
        let files: Vec<Value> = state
            .db
            .list_scratch(Some(project))
            .unwrap_or_default()
            .into_iter()
            .filter(|f| f.kind == "file")
            .map(|f| {
                json!({
                    "filename": f.filename,
                    "raw_bytes": f.raw_bytes,
                    "uploader": f.uploader,
                    "created_at": f.created_at
                })
            })
            .collect();
        payload["files"] = json!(files);
    }

    if viewer.show_work {
        let wakes = state.db.list_wake_requests(project, 5).unwrap_or_default();
        let mut activity = Vec::new();
        for w in wakes {
            if let Ok(mut steps) = state.db.list_wake_activity_steps(project, &w.id) {
                state.open(project, steps.iter_mut().map(|s| &mut s.text));
                let safe_steps: Vec<Value> = steps
                    .into_iter()
                    .filter(|s| {
                        chrono::DateTime::parse_from_rfc3339(&s.at)
                            .map(|dt| dt.with_timezone(&Utc) <= cutoff)
                            .unwrap_or(false)
                    })
                    .map(|s| {
                        json!({
                            "n": s.n,
                            "kind": s.kind,
                            "tool": s.tool,
                            "text": scrub_streamer_paths(&redact_sensitive(&s.text)),
                            "done": s.done,
                            "at": s.at
                        })
                    })
                    .collect();
                if !safe_steps.is_empty() {
                    activity.push(json!({
                        "wake_id": w.id,
                        "agent": w.target_agent,
                        "steps": safe_steps
                    }));
                }
            }
        }
        payload["activity"] = json!(activity);
    }

    let mut resp = Json(payload).into_response();
    resp.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("public, max-age=3, s-maxage=3"),
    );
    Ok(resp)
}

/// Scrubs absolute macOS/Linux/Windows home directory paths so streamers never leak local usernames/paths.
fn scrub_streamer_paths(input: &str) -> String {
    let mut out = input.to_string();
    for pat in [
        r"(?i)/Users/[^/\s'\x22`]+",
        r"(?i)/home/[^/\s'\x22`]+",
        r"(?i)[A-Z]:\\Users\\[^\\\s'\x22`]+",
    ] {
        if let Ok(re) = regex::Regex::new(pat) {
            out = re.replace_all(&out, "~").into_owned();
        }
    }
    out
}

#[allow(dead_code)]
pub(crate) fn _guest_type_marker(_g: Option<&Extension<Guest>>) {}
