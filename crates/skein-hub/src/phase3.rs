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
    http::{header, HeaderMap, Method, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use chrono::Utc;
use regex::Regex;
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
    sync::{Arc, LazyLock, Mutex, RwLock},
    time::{Duration, Instant},
};
use tokio::sync::mpsc;

use skein_core::{
    guardrails::redact_sensitive,
    types::*,
};

use crate::guest::{self, api_err, ApiErr};
use crate::server::{authorize, err_500, HubState};
use crate::v2_routes::{accept_heartbeat, build_project_roster_for_owner, hub_base_from_headers, post_system_line};

// =========================================================================
// 1. Live Remote Runner WebSocket Registry (`GET /api/v1/runners/ws`)
// =========================================================================

/// A message for a runner, and the project whose text is in it.
type Outbound = (Option<String>, String);

/// The open connection of each runner. A runner that reconnects replaces its old one.
#[derive(Default)]
pub struct RunnerStreamRegistry {
    peers: RwLock<HashMap<String, mpsc::UnboundedSender<Outbound>>>,
}

impl RunnerStreamRegistry {
    fn register(&self, runner_id: &str, tx: mpsc::UnboundedSender<Outbound>) {
        self.peers.write().unwrap().insert(runner_id.to_string(), tx);
    }

    /// Only if it is still this connection: the old one often ends after the new one has begun.
    fn unregister(&self, runner_id: &str, tx: &mpsc::UnboundedSender<Outbound>) {
        let mut peers = self.peers.write().unwrap();
        if peers.get(runner_id).is_some_and(|current| current.same_channel(tx)) {
            peers.remove(runner_id);
        }
    }

    pub fn push_wake(&self, runner_id: &str, frame: &SignedWakeFrame) {
        let text = json!({"type": "wake", "frame": frame}).to_string();
        self.send(runner_id, (Some(frame.wake.project.clone()), text));
    }

    /// `stop` or `close_warm`. They hold no text of a project.
    pub fn push_command(&self, runner_id: &str, frame: &SignedRunnerCommand) {
        self.send(runner_id, (None, json!({"type": "command", "frame": frame}).to_string()));
    }

    fn send(&self, runner_id: &str, message: Outbound) {
        if let Some(tx) = self.peers.read().unwrap().get(runner_id) {
            let _ = tx.send(message);
        }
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

async fn runner_ws_handler(
    ws: WebSocketUpgrade,
    State(state): State<Arc<HubState>>,
    headers: HeaderMap,
) -> Result<Response, ApiErr> {
    let ctx = authorize(&state, &headers, &Method::GET, "/api/v1/runners/ws", b"", None, false)?;
    if guest::is_link_guest(&ctx) {
        return Err(api_err(
            StatusCode::FORBIDDEN,
            "ERR:PROJECT_FORBIDDEN",
            "guest invite keys cannot attach a runner WebSocket",
        ));
    }
    Ok(ws.on_upgrade(move |socket| async move {
        let (tx, rx) = mpsc::unbounded_channel();
        let mut runner_id = None;
        serve_runner(socket, &state, &headers, &ctx, &tx, rx, &mut runner_id).await;
        if let Some(id) = runner_id {
            state.runner_streams.unregister(&id, &tx);
        }
    }))
}

/// Runs until the connection ends or the caller loses their access. Rights are looked up each time,
/// never remembered from the start of the connection.
async fn serve_runner(
    mut socket: WebSocket,
    state: &Arc<HubState>,
    headers: &HeaderMap,
    ctx: &IdentityContext,
    tx: &mpsc::UnboundedSender<Outbound>,
    mut rx: mpsc::UnboundedReceiver<Outbound>,
    runner_id: &mut Option<String>,
) {
    let mut events = state.events_tx.subscribe();
    // Cloudflare and most proxies close a connection that is quiet for about 100 seconds.
    let every = Duration::from_secs(30);
    let mut keepalive = tokio::time::interval_at(tokio::time::Instant::now() + every, every);
    let mut said: Option<RunnerHeartbeatRequest> = None;
    loop {
        tokio::select! {
            _ = keepalive.tick() => {
                if guest::is_gone(state, headers) || socket.send(WsMsg::Ping(Bytes::new())).await.is_err() {
                    return;
                }
            }
            event = events.recv() => {
                // People, computers and sign-ins are not in a project. A gap may have hidden one.
                let look = !matches!(&event, Ok(ev) if ev.project != "global");
                if look && guest::is_gone(state, headers) {
                    return;
                }
            }
            Some((project, text)) = rx.recv() => {
                if project.as_deref().is_some_and(|p| state.db.is_project_deleted(p).unwrap_or(false)) {
                    continue;
                }
                if project.is_some_and(|p| !guest::may_open(state, headers, &p)) {
                    continue;
                }
                if socket.send(WsMsg::Text(text.into())).await.is_err() {
                    return;
                }
            }
            incoming = socket.recv() => {
                let raw = match incoming {
                    Some(Ok(WsMsg::Text(raw))) => raw,
                    Some(Ok(WsMsg::Close(_)) | Err(_)) | None => return,
                    _ => continue,
                };
                let Some(asked) = read_beat(&raw, said.take()) else { continue };
                said = Some(RunnerHeartbeatRequest { status: "online".to_string(), ..asked.clone() });
                let (runner, wakes, commands) = match accept_heartbeat(state, headers, ctx, asked) {
                    Ok(accepted) => accepted,
                    Err((_, Json(refusal))) => {
                        let _ = socket.send(WsMsg::Text(refusal.to_string().into())).await;
                        return;
                    }
                };
                if runner_id.as_ref() != Some(&runner.runner_id) {
                    if let Some(old) = runner_id.replace(runner.runner_id.clone()) {
                        state.runner_streams.unregister(&old, tx);
                    }
                    state.runner_streams.register(&runner.runner_id, tx.clone());
                }
                let mut out = vec![json!({"type": "welcome", "runner": runner})];
                out.extend(commands.iter().map(|c| json!({"type": "command", "frame": c})));
                out.extend(wakes.iter().map(|w| json!({"type": "wake", "frame": w})));
                for message in out {
                    if socket.send(WsMsg::Text(message.to_string().into())).await.is_err() {
                        return;
                    }
                }
            }
        }
    }
}

/// `hello` describes the runner in full, `heartbeat` only what can change while it runs.
fn read_beat(raw: &str, said: Option<RunnerHeartbeatRequest>) -> Option<RunnerHeartbeatRequest> {
    let mut value: Value = serde_json::from_str(raw).ok()?;
    match value["type"].as_str() {
        Some("hello") => {
            value["transport"] = json!("wss");
            serde_json::from_value(value).ok()
        }
        Some("heartbeat") => {
            let mut beat = said?;
            if let Ok(meta) = serde_json::from_value(value["projects_meta"].take()) {
                beat.projects_meta = meta;
            }
            Some(beat)
        }
        _ => said,
    }
}

// =========================================================================
// 2. SMTP Email Settings, Test Button & One-Time Invite Mailer
// =========================================================================

fn load_effective_email_settings(state: &HubState) -> EmailSettings {
    let mut cfg = state.db.email_settings();
    cfg.password_set = state.db.email_password(&state.master_key).is_some();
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
        state.db.save_email_password(&state.master_key, &pw).map_err(err_500)?;
    }

    let prev = state.db.email_settings();
    let next = EmailSettings {
        enabled: req.enabled,
        host: req.host.trim().to_string(),
        port: req.port,
        security: sec,
        username: req.username.trim().to_string(),
        password_set: state.db.email_password(&state.master_key).is_some(),
        from_address: req.from_address.trim().to_string(),
        from_name: if req.from_name.trim().is_empty() {
            "Skein".to_string()
        } else {
            req.from_name.trim().to_string()
        },
        last_test: prev.last_test,
    };
    state.db.save_email_settings(&next).map_err(err_500)?;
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
    let _ = state.db.save_email_settings(&cfg);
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
    let [inviter, project_name] = [inviter, project_name].map(html_text);
    let html = format!(
        "<p>Hi!</p><p><strong>{inviter}</strong> invited you to collaborate on <strong>{project_name}</strong> in Skein.</p>\
         <p><a href=\"{join_url}\">Join project in Skein</a></p>\
         <p style=\"color:#666;font-size:12px\">Keep this link private — it contains your one-time invite token.</p>"
    );
    send_smtp_mail(state, &cfg, to_email.trim(), &subject, &plain, &html).await
}

fn html_text(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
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
        let pw = state.db.email_password(&state.master_key).unwrap_or_default();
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
    /// Hides everything so far.
    #[serde(default)]
    start_over: bool,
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
    let before = viewer_line(&state.db.get_project_viewer(&project).map_err(err_500)?);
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
            req.start_over,
        )
        .map_err(err_500)?;
    if let Some(ref tok) = cfg.token {
        let base = watch_base_url(&headers, &state);
        cfg.watch_url = Some(format!("{base}/watch#{tok}"));
    }
    state
        .audit(&ctx, "hub", "http", "https", "viewer.update", &project, b"", 0)
        .await;
    // Everybody in the project should know that strangers read along.
    let line = viewer_line(&cfg);
    if line != before {
        let sprint = state.db.get_project_settings(&project).map(|s| s.default_sprint).unwrap_or_default();
        post_system_line(&state, &project, &sprint, "", None, line).await;
    }
    Ok(Json(cfg))
}

fn viewer_line(link: &ProjectViewerConfig) -> &'static str {
    match (link.enabled, link.show_work) {
        (false, _) => "The stream link is off. Viewers see nothing any more.",
        (true, false) => "The stream link is on. Anyone who has it can read this chat from here on.",
        (true, true) => "The stream link is on. Anyone who has it can read this chat from here on, and see what agents read, change and run.",
    }
}

/// The finished answer of each project, and the `updated_at` of the settings it was made with.
#[derive(Default)]
pub struct WatchCache(Mutex<HashMap<String, (Instant, String, Bytes, String)>>);

const WATCH_TTL: Duration = Duration::from_secs(3);

/// What viewers of a stream may see. The link's code comes in the header `X-Skein-Watch`, never in the address,
/// where proxies write it down. A viewer who has the newest answer already gets `304` and no body:
/// - chat from after the link was switched on and older than the delay, never memory
/// - no home folders, addresses or known kinds of keys, and no names of computers
/// - names of shared files and the steps of agents only if the streamer turned them on
async fn get_watch_snapshot(
    State(state): State<Arc<HubState>>,
    headers: HeaderMap,
) -> Result<Response, ApiErr> {
    let raw_tok = headers.get("x-skein-watch").and_then(|v| v.to_str().ok()).unwrap_or_default();
    let Some(viewer) = state
        .db
        .authenticate_watch_token(raw_tok)
        .map_err(err_500)?
    else {
        return Err(api_err(
            StatusCode::UNAUTHORIZED,
            "ERR:WATCH_INVALID",
            "viewer link is disabled or invalid",
        ));
    };

    // A raid opens the link thousands of times. The answer is made once, while the others wait for it.
    let (body, tag) = {
        let mut made = state.watch_cache.0.lock().unwrap_or_else(|e| e.into_inner());
        match made.get(&viewer.project) {
            Some((at, settings, body, tag)) if at.elapsed() < WATCH_TTL && *settings == viewer.updated_at => (body.clone(), tag.clone()),
            _ => {
                let mut answer = watch_snapshot(&state, &viewer).map_err(err_500)?;
                // The tag says what is shown, not when it was made: with nothing new it stays the same.
                let made_at = answer["generated_at"].take();
                let tag = format!("\"{}\"", &skein_core::security::sha256_hex(answer.to_string().as_bytes())[..32]);
                answer["generated_at"] = made_at;
                let body = Bytes::from(answer.to_string());
                made.insert(viewer.project.clone(), (Instant::now(), viewer.updated_at.clone(), body.clone(), tag.clone()));
                (body, tag)
            }
        }
    };
    let same = headers.get(header::IF_NONE_MATCH).and_then(|v| v.to_str().ok()) == Some(tag.as_str());
    let head = [(header::CONTENT_TYPE, "application/json".to_string()), (header::CACHE_CONTROL, "no-store".to_string()), (header::ETAG, tag)];
    Ok(if same { (StatusCode::NOT_MODIFIED, head).into_response() } else { (head, body).into_response() })
}

/// The longest text of one message for viewers. The chat takes 65,536 characters, and every viewer gets every message.
const VIEWER_MESSAGE_CHARS: usize = 4000;
/// The newest steps of one piece of work for viewers.
const VIEWER_STEPS: usize = 30;

fn watch_snapshot(state: &HubState, viewer: &ProjectViewerConfig) -> anyhow::Result<Value> {
    let now = Utc::now();
    let project = &viewer.project;
    let from = chrono::DateTime::parse_from_rfc3339(&viewer.started_at)?.with_timezone(&Utc);
    let until = now - chrono::Duration::seconds(viewer.delay_secs as i64);
    let shown = |at: &str| {
        chrono::DateTime::parse_from_rfc3339(at).is_ok_and(|at| (from..=until).contains(&at.with_timezone(&Utc)))
    };
    let project_name = state
        .db
        .get_project_settings(project)
        .map(|s| s.name)
        .unwrap_or_else(|_| project.clone());

    // The names of this Hub's computers, as their owners wrote them and as agents are addressed (`claude@studio`).
    // Also those that work in other projects or have no worker: people write about them too.
    let computers: Vec<String> = {
        let runners = state.db.list_wake_runners(None)?.into_iter().map(|r| r.name);
        let mut names: Vec<String> = runners
            .chain(state.db.list_devices()?.into_iter().filter(|d| !matches!(d.status, skein_core::types::DeviceStatus::Pending)).map(|d| d.device_name))
            .flat_map(|name| {
                let name = name.trim().strip_suffix("-Runner").unwrap_or(name.trim()).to_string();
                [skein_core::skills::slugify(&name), name]
            })
            .filter(|n| n.chars().count() >= 3)
            .collect();
        names.sort_by_key(|n| std::cmp::Reverse(n.len()));
        names.dedup();
        names
    };
    let hide: Option<Regex> = (!computers.is_empty())
        .then(|| Regex::new(&format!("(?i){}", computers.iter().map(|n| regex::escape(n)).collect::<Vec<_>>().join("|"))).ok())
        .flatten();
    let viewer_text = |input: &str| match &hide {
        Some(names) => names.replace_all(&viewer_text(input), "[computer]").into_owned(),
        None => viewer_text(input),
    };

    // The page needs these only to tell entries apart. The Hub's own numbers count all its projects, so the gaps
    // between them would show viewers how busy the others are.
    let entry = |kind: &str, id: &str| {
        let mut seed = state.master_key.to_vec();
        seed.extend_from_slice(format!(":viewer:{project}:{kind}:{id}").as_bytes());
        skein_core::security::sha256_hex(&seed)[..12].to_string()
    };

    let mut msgs = state.db.list_chat_between(project, &from.to_rfc3339(), &until.to_rfc3339(), 100)?;
    state.open(project, msgs.iter_mut().map(|m| &mut m.text));
    let messages: Vec<Value> = msgs
        .iter()
        // Of a message that was moved into a file, only a note for agents is left here.
        .filter(|m| shown(&m.created_at) && m.spilled_handle.is_none())
        .map(|m| {
            let text = viewer_text(&viewer_message(m));
            let text = match text.char_indices().nth(VIEWER_MESSAGE_CHARS) {
                Some((end, _)) => format!("{} …", &text[..end]),
                None => text,
            };
            json!({
                "id": entry("message", &m.id.to_string()),
                "sender": viewer_name(&m.sender),
                "sender_type": m.sender_type,
                "text": text,
                "created_at": m.created_at
            })
        })
        .collect();

    let roster = build_project_roster_for_owner(state, project, "host");
    let agents: Vec<Value> = roster
        .iter()
        // Others are only names in the settings that never connected.
        .filter(|a| a.last_seen_at.is_some() || a.runner_online)
        .map(|a| {
            json!({
                "display_name": viewer_name(&a.display_name),
                "runtime": a.runtime,
                "working": a.conversation.as_ref().is_some_and(|c| c.state == "working")
            })
        })
        .collect();

    let mut payload = json!({
        "project_name": viewer_text(&project_name),
        "delay_secs": viewer.delay_secs,
        "generated_at": now.to_rfc3339(),
        "agents": agents,
        "messages": messages
    });

    if viewer.show_files {
        let files: Vec<Value> = state
            .db
            .list_scratch(Some(project))?
            .into_iter()
            .filter(|f| f.kind == "file" && shown(&f.created_at))
            .map(|f| {
                json!({
                    "filename": viewer_text(&f.filename),
                    "raw_bytes": f.raw_bytes,
                    "created_at": f.created_at
                })
            })
            .collect();
        payload["files"] = json!(files);
    }

    if viewer.show_work {
        let mut activity = Vec::new();
        for w in state.db.list_wake_requests(project, 5)? {
            let mut steps = state.db.list_wake_activity_steps(project, &w.id)?;
            state.open(project, steps.iter_mut().map(|s| &mut s.text));
            let mut steps: Vec<Value> = steps
                .into_iter()
                .filter(|s| shown(&s.at))
                .map(|s| {
                    json!({
                        "n": s.n,
                        "kind": s.kind,
                        // For a tool of an MCP server this holds the server's name.
                        "tool": s.tool.as_deref().map(&viewer_text),
                        "text": viewer_text(&s.text),
                        "done": s.done,
                        "at": s.at
                    })
                })
                .collect();
            steps.drain(..steps.len().saturating_sub(VIEWER_STEPS));
            if !steps.is_empty() {
                activity.push(json!({ "wake_id": entry("work", &w.id), "agent": viewer_name(&w.target_agent), "steps": steps }));
            }
        }
        payload["activity"] = json!(activity);
    }
    Ok(payload)
}

/// The text of a message without what the Hub puts around it: the tag and the list of files.
fn viewer_message(m: &Message) -> String {
    static FILES: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\n+Files:(?:\s+#o[a-f0-9]+)+\s*$").unwrap());
    let text = m.text.strip_prefix(&format!("[{}]", m.tag)).unwrap_or(&m.text);
    viewer_text(FILES.replace(text, "").trim())
}

/// A name without the computer behind the @ and without the number of an old invite.
fn viewer_name(raw: &str) -> String {
    viewer_text(raw.split('@').next().unwrap_or_default().split(" (").next().unwrap_or_default())
}

/// Takes out what gives a streamer away: known kinds of keys, home folders, email and IP addresses.
fn viewer_text(input: &str) -> String {
    static PRIVATE: LazyLock<Vec<(Regex, &str)>> = LazyLock::new(|| {
        [
            // A name on Windows may hold spaces, so there it ends at the next slash, quote or line. Too much taken out
            // is the safe side.
            (r"(?i)[A-Z]:[\\/]+Users[\\/]+[^\\/'\x22`\r\n]+", "~"),
            // With either slash: `/home/pat`, and `\\wsl$\Ubuntu\home\pat` as Windows sees it.
            (r"(?i)[\\/](?:Users|home)[\\/][^\\/\s'\x22`]+", "~"),
            // The same inside an address.
            (r"(?i)%2F(?:Users|home)%2F[^%&\s'\x22`]+", "~"),
            // And in the names Claude Code gives to its own folders, where a dot in the name is a dash too.
            (r"(?i)-(?:Users|home)-[^/\s'\x22`]+", "-~"),
            (r"(?i)\b[a-z0-9._%+-]+@[a-z0-9-]+(?:\.[a-z0-9-]+)+\b", "[email]"),
            (r"\b\d{1,3}(?:\.\d{1,3}){3}\b", "[address]"),
            (r"(?i)\b(?:[0-9a-f]{1,4}:+){3,7}[0-9a-f]{1,4}\b", "[address]"),
            // The short form, `2001:db8::1`. Its first part holds a digit, so `db::add` in code stays.
            (r"(?i)\b[0-9a-f]{0,3}\d[0-9a-f]{0,3}(?::[0-9a-f]{1,4}){0,6}::(?:[0-9a-f]{1,4}(?::[0-9a-f]{1,4}){0,6})?", "[address]"),
        ]
        .map(|(pattern, instead)| (Regex::new(pattern).unwrap(), instead))
        .into()
    });
    PRIVATE.iter().fold(redact_sensitive(input), |text, (re, instead)| re.replace_all(&text, *instead).into_owned())
}
