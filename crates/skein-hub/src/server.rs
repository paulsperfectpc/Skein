use anyhow::Result;
use axum::{
    body::Bytes,
    extract::{
        ws::{Message as WsMsg, WebSocket, WebSocketUpgrade},
        DefaultBodyLimit, FromRequest, Multipart, Path, Query, Request, State,
    },
    http::{header, HeaderMap, HeaderValue, Method, StatusCode},
    response::{
        sse::{Event as SseEvent, KeepAlive, Sse},
        Html, IntoResponse, Response,
    },
    routing::{get, patch, post},
    Json, Router,
};
use chrono::Utc;
use futures::stream::Stream;
use serde::Deserialize;
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    convert::Infallible,
    net::SocketAddr,
    path::PathBuf,
    sync::{Arc, RwLock},
    time::Duration,
};
use tokio::sync::broadcast;
use tower_http::cors::{Any, CorsLayer};
use tracing::info;

use skein_core::{
    config::{format_bytes_human, parse_byte_size, SecurityMode, SkeinConfig, WireTier},
    crypto,
    db::{DbError, SkeinDb},
    guardrails::{
        build_spill_stub, count_tokens, evaluate_wire_guardrail, redact_sensitive, CircuitBreaker,
        GuardrailOutcome,
    },
    security::{
        build_nats_acl_json, generate_api_key, generate_wake_key, sha256_hex, verify_hmac_request,
    },
    types::*,
    APP_NAME, MIN_SCRATCH_MAX_BYTES, TAGLINE,
};

use crate::byom::{format_session_start_context, ByomWorker};
use crate::guest::{self, api_err, cap_tier, guest_name, is_guest, ApiErr, Relay};
use crate::nats_bus::NatsBus;

#[cfg(feature = "embed-ui")]
#[derive(rust_embed::RustEmbed)]
#[folder = "../../web/dist"]
struct EmbeddedUi;

pub struct HubState {
    pub config: RwLock<SkeinConfig>,
    pub db: SkeinDb,
    pub nats: Option<NatsBus>,
    pub breaker: CircuitBreaker,
    pub byom: ByomWorker,
    pub presence: RwLock<HashMap<(String, String), PresenceEntry>>,
    pub scratch_max_bytes: RwLock<u64>,
    pub scratch_ttl_secs: RwLock<u64>,
    pub data_dir: PathBuf,
    pub key_dir: PathBuf,
    pub key_outside_data: bool,
    pub scratch_dir: PathBuf,
    pub web_dir: Option<PathBuf>,
    pub admin_key: String,
    pub(crate) master_key: [u8; 32],
    /// Writers of sealed data hold this for reading; changing a project key holds it for writing.
    pub(crate) dek_lock: RwLock<()>,
    pub access_shield: crate::access_shield::AccessShieldState,
    pub auth: crate::auth_routes::AuthRuntimeState,
    pub events_tx: broadcast::Sender<WsEvent>,
}

impl HubState {
    pub fn new(mut cfg: SkeinConfig, db: SkeinDb, nats: Option<NatsBus>) -> Result<Arc<Self>> {
        let data_dir = cfg.resolved_data_dir();
        let scratch_dir = cfg.resolved_scratch_dir();
        std::fs::create_dir_all(&scratch_dir)?;
        std::fs::create_dir_all(data_dir.join("projects"))?;

        let admin_key = load_or_create_admin_key(&data_dir)?;
        let (master_key, key_dir, key_outside_data) =
            crypto::load_or_create_master_key_with_location(&data_dir)?;
        let access_policy = crypto::load_access_policy(&data_dir);
        if let Some(saved) = crypto::load_persisted_memory_config(&data_dir) {
            cfg.memory = saved;
        }
        if let Some(idle_h) = skein_core::config::load_persisted_conversation_idle_hours(&data_dir) {
            cfg.hub.conversation_idle_hours = idle_h;
        } else if let Ok(env_h) = std::env::var("SKEIN_CONVERSATION_IDLE_HOURS") {
            if let Ok(parsed) = env_h.trim().parse::<u32>() {
                cfg.hub.conversation_idle_hours = parsed;
            }
        }
        let scratch_max_bytes = cfg.scratch.max_bytes_clamped();
        let scratch_ttl_secs = cfg.scratch.default_ttl_secs;
        let breaker = CircuitBreaker::from_config(&cfg.wire);
        let web_dir = cfg.hub.web_dir.as_ref().map(PathBuf::from);
        let (events_tx, _) = broadcast::channel(512);

        Ok(Arc::new(Self {
            config: RwLock::new(cfg),
            db,
            nats,
            breaker,
            byom: ByomWorker::new(data_dir.clone()),
            presence: RwLock::new(HashMap::new()),
            scratch_max_bytes: RwLock::new(scratch_max_bytes),
            scratch_ttl_secs: RwLock::new(scratch_ttl_secs),
            data_dir,
            key_dir,
            key_outside_data,
            scratch_dir,
            web_dir,
            admin_key,
            master_key,
            dek_lock: RwLock::new(()),
            access_shield: crate::access_shield::AccessShieldState::new(access_policy),
            auth: crate::auth_routes::AuthRuntimeState::new(false, false),
            events_tx,
        }))
    }

    pub fn emit_event(&self, event_type: &str, project: &str, data: Value) {
        let _ = self.events_tx.send(WsEvent {
            event_type: event_type.to_string(),
            project: project.to_string(),
            data,
        });
    }

    pub fn scaffold_project_dir(&self, slug: &str) {
        let pdir = self.data_dir.join("projects").join(slug);
        if std::fs::create_dir_all(&pdir).is_ok() {
            let ptoml = pdir.join("project.toml");
            if !ptoml.exists() {
                let _ = std::fs::write(
                    ptoml,
                    format!(
                        "slug = \"{slug}\"\ndefault_sprint = \"s1\"\nwire_tier = \"T1\"\ncreated_at = \"{}\"\n",
                        Utc::now().to_rfc3339()
                    ),
                );
            }
        }
    }

    pub async fn sync_metrics_kv(&self, project: &str) {
        let (byom_provider, byom_model) = {
            let c = self.config.read().unwrap();
            (c.memory.provider.clone(), c.memory.model.clone())
        };
        let scratch_max = *self.scratch_max_bytes.read().unwrap();
        let connected = self.nats.is_some();
        let transport = if connected { "nats" } else { "https" };

        if let Ok(global_m) = self.db.build_savings_metrics(
            None,
            connected,
            transport,
            &byom_provider,
            &byom_model,
            scratch_max,
        ) {
            if let Some(nats) = &self.nats {
                let _ = nats.put_metrics_kv("global", &global_m).await;
            }
            self.emit_event("metrics", "global", serde_json::to_value(&global_m).unwrap_or(json!({})));
        }
        if let Ok(proj_m) = self.db.build_savings_metrics(
            Some(project),
            connected,
            transport,
            &byom_provider,
            &byom_model,
            scratch_max,
        ) {
            if let Some(nats) = &self.nats {
                let _ = nats.put_metrics_kv(project, &proj_m).await;
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn audit(
        &self,
        ctx: &IdentityContext,
        agent_name: &str,
        source_ip: &str,
        transport: &str,
        action: &str,
        project: &str,
        payload_bytes: &[u8],
        tokens: u64,
    ) {
        let hash = sha256_hex(payload_bytes);
        if let Ok(ev) = self.db.insert_audit_event(
            &ctx.user_id,
            agent_name,
            &ctx.agent_runtime,
            &ctx.device_fp,
            &ctx.key_fp,
            source_ip,
            transport,
            action,
            project,
            &hash,
            payload_bytes.len() as u64,
            tokens,
        ) {
            if self.config.read().unwrap().security.audit_jsonl {
                let path = self.data_dir.join("audit.jsonl");
                if let Ok(line) = serde_json::to_string(&ev) {
                    use std::io::Write;
                    if let Ok(mut f) = std::fs::OpenOptions::new()
                        .create(true)
                        .append(true)
                        .open(path)
                    {
                        let _ = writeln!(f, "{line}");
                    }
                }
            }
            if let Some(nats) = &self.nats {
                let cat = action.split('.').next().unwrap_or("api");
                let _ = nats.publish_audit(project, cat, &ev).await;
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn store_scratch_blob(
        &self,
        project: &str,
        filename: &str,
        raw: &[u8],
        task_id: Option<String>,
        uploader: &str,
        ttl_secs: Option<u64>,
        pinned: bool,
    ) -> Result<ScratchObject> {
        self.store_scratch_blob_with_kind(
            project, filename, raw, task_id, uploader, "file", ttl_secs, pinned,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn store_scratch_blob_with_kind(
        &self,
        project: &str,
        filename: &str,
        raw: &[u8],
        task_id: Option<String>,
        uploader: &str,
        kind: &str,
        ttl_secs: Option<u64>,
        pinned: bool,
    ) -> Result<ScratchObject> {
        let sha = sha256_hex(raw);
        let handle = format!("#o{}", &sha[..8]);
        let compressed = zstd::encode_all(raw, 3)?;
        let kind_norm = if kind == "overflow" { "overflow" } else { "file" };
        let now = Utc::now();
        // Working files (kind="file") NEVER expire and are NEVER evicted.
        let (ttl, expires_at_epoch) = if kind_norm == "file" {
            (0u64, 0i64)
        } else {
            let t = ttl_secs.unwrap_or_else(|| *self.scratch_ttl_secs.read().unwrap());
            (t, now.timestamp() + t as i64)
        };
        // Handles are only 32 bits of the hash, so different content can be made to collide.
        let prev_existing = self.db.get_scratch_meta(&handle)?;
        if prev_existing.as_ref().is_some_and(|prev| prev.sha256 != sha) {
            anyhow::bail!("ERR:SCRATCH_COLLISION: another file already uses handle {handle}");
        }
        let prev_stored = prev_existing.map(|p| p.stored_bytes).unwrap_or(0);
        let mut obj = ScratchObject {
            handle: handle.clone(),
            project: project.to_string(),
            filename: filename.to_string(),
            sha256: sha,
            raw_bytes: raw.len() as u64,
            stored_bytes: 0,
            task_id,
            uploader: uploader.to_string(),
            kind: kind_norm.to_string(),
            pinned,
            ttl_secs: ttl,
            expires_at_epoch,
            created_at: now.to_rfc3339(),
        };

        let max_bytes = *self.scratch_max_bytes.read().unwrap();
        // Write compressed blob strictly to dedicated Scratch Workspace volume/directory
        // (zero double-storage in JetStream; NATS broadcasts instant handle notifications!)
        {
            let _no_rotation = self.dek_lock.read().unwrap();
            let stored = self.seal_blob(project, compressed)?;
            obj.stored_bytes = stored.len() as u64;
            if kind_norm == "file" {
                let (used_now, _) = self.db.scratch_usage()?;
                let projected = used_now.saturating_sub(prev_stored).saturating_add(obj.stored_bytes);
                if projected > max_bytes {
                    // Try reclaiming overflow space first (never evicting working files!).
                    let overflow_budget = max_bytes.saturating_sub(obj.stored_bytes);
                    let evicted = self.db.evict_scratch_to_fit(overflow_budget)?;
                    for ev in evicted {
                        let _ = std::fs::remove_file(self.blob_path(&ev.handle));
                    }
                    let (used_after, _) = self.db.scratch_usage()?;
                    let projected_after = used_after
                        .saturating_sub(prev_stored)
                        .saturating_add(obj.stored_bytes);
                    if projected_after > max_bytes {
                        anyhow::bail!(
                            "ERR:STORAGE_FULL: storage limit ({}) reached; delete old files or raise the storage limit in Settings",
                            format_bytes_human(max_bytes)
                        );
                    }
                }
            }
            std::fs::write(self.blob_path(&obj.handle), stored)?;
            self.db.upsert_scratch_meta(&obj)?;
        }

        // Enforce quota cap via LRU eviction strictly on `kind = 'overflow'` blobs (never working files!).
        let evicted = self.db.evict_scratch_to_fit(max_bytes)?;
        for ev in evicted {
            self.remove_scratch_storage(&ev).await;
        }

        if let Some(nats) = &self.nats {
            let _ = nats
                .publish_sys_event(
                    project,
                    "s1",
                    "scratch_put",
                    &json!({
                        "handle": obj.handle,
                        "filename": obj.filename,
                        "kind": obj.kind,
                        "raw_bytes": obj.raw_bytes,
                        "uploader": obj.uploader,
                        "task_id": obj.task_id
                    }),
                )
                .await;
        }

        // Credit scratch offload tokens (raw bytes / ~4 chars per token)
        let saved_tok = (raw.len() as u64 / 4).max(10);
        let _ = self
            .db
            .record_savings(project, Some(uploader), 12, 0, 0, 0, saved_tok, 0, 0, false);
        self.sync_metrics_kv(project).await;
        self.emit_event("scratch", project, serde_json::to_value(&obj).unwrap_or(json!({})));
        Ok(obj)
    }

    pub async fn load_scratch_blob(&self, obj: &ScratchObject) -> Result<Vec<u8>> {
        let compressed = self.open_blob(&obj.project, std::fs::read(self.blob_path(&obj.handle))?)?;
        Ok(zstd::decode_all(compressed.as_slice())?)
    }

    pub async fn remove_scratch_storage(&self, obj: &ScratchObject) {
        let _ = std::fs::remove_file(self.blob_path(&obj.handle));
    }
}

fn load_or_create_admin_key(data_dir: &std::path::Path) -> Result<String> {
    if let Ok(k) = std::env::var("SKEIN_ADMIN_KEY") {
        if !k.trim().is_empty() {
            return Ok(k.trim().to_string());
        }
    }
    let key_path = data_dir.join("admin.key");
    if key_path.exists() {
        skein_core::auth::enforce_owner_only_perms(&key_path);
        let raw = std::fs::read_to_string(&key_path)?;
        if !raw.trim().is_empty() {
            return Ok(raw.trim().to_string());
        }
    }
    let (key, _, _) = generate_api_key();
    std::fs::write(&key_path, &key)?;
    skein_core::auth::enforce_owner_only_perms(&key_path);
    Ok(key)
}

pub fn build_router(state: Arc<HubState>) -> Router {
    let cors = CorsLayer::new()
        .allow_origin(Any)
        .allow_methods(Any)
        .allow_headers(Any);

    Router::new()
        .route("/healthz", get(healthz))
        .route("/api/v1/info", get(get_info))
        .route("/api/v1/projects", get(list_projects).post(create_project))
        .route("/api/v1/projects/{project}/kickoff", get(get_kickoff))
        .route(
            "/api/v1/projects/{project}/messages",
            get(list_messages).post(post_message),
        )
        .route("/api/v1/projects/{project}/sync", get(sync_snapshot))
        .route("/api/v1/projects/{project}/events", get(sse_events))
        .route(
            "/api/v1/projects/{project}/tasks",
            get(list_tasks).post(upsert_task),
        )
        .route(
            "/api/v1/projects/{project}/tasks/{task_id}",
            patch(update_task).post(update_task),
        )
        .route("/api/v1/projects/{project}/presence", get(list_presence))
        .route(
            "/api/v1/projects/{project}/presence/heartbeat",
            post(post_heartbeat),
        )
        .route("/api/v1/metrics", get(get_global_metrics))
        .route("/api/v1/projects/{project}/metrics", get(get_project_metrics))
        .route(
            "/api/v1/scratch/config",
            get(get_scratch_config).patch(resize_scratch_config),
        )
        .route(
            "/api/v1/projects/{project}/scratch",
            get(list_scratch).post(upload_scratch),
        )
        .route(
            "/api/v1/projects/{project}/scratch/{handle}",
            get(download_scratch).delete(delete_scratch),
        )
        .route(
            "/api/v1/projects/{project}/scratch/{handle}/pin",
            patch(pin_scratch),
        )
        .route(
            "/api/v1/projects/{project}/plans",
            get(list_plans).post(upload_plan),
        )
        .route("/api/v1/projects/{project}/plans/{id}", get(get_plan))
        .route("/api/v1/projects/{project}/plans/{id}/toc", get(get_plan_toc))
        .route(
            "/api/v1/projects/{project}/plans/{id}/sections/{slug}",
            get(get_plan_section),
        )
        // claude-mem-faithful Memory Engine endpoints
        .route(
            "/api/v1/projects/{project}/memory/hooks/{event}",
            post(handle_memory_hook),
        )
        .route(
            "/api/v1/projects/{project}/memory/sessions",
            get(list_memory_sessions),
        )
        .route(
            "/api/v1/projects/{project}/memory/prompts",
            get(list_memory_prompts),
        )
        .route(
            "/api/v1/projects/{project}/memory/search",
            get(search_memory),
        )
        .route(
            "/api/v1/projects/{project}/memory/timeline",
            get(memory_timeline),
        )
        .route(
            "/api/v1/projects/{project}/memory/fetch",
            post(fetch_memory),
        )
        .route(
            "/api/v1/projects/{project}/memory/summaries",
            get(list_memory_summaries),
        )
        .route(
            "/api/v1/memory/config",
            get(get_memory_config).patch(update_memory_config),
        )
        .route(
            "/api/v1/memory/import",
            post(import_claude_mem).layer(DefaultBodyLimit::max(IMPORT_MAX_BYTES)),
        )
        // v2.1.0 guest invites, guest session and per-project encryption
        .route(
            "/api/v1/projects/{project}/invites",
            get(guest::list_invites).post(guest::create_invite),
        )
        .route(
            "/api/v1/projects/{project}/invites/{id}/revoke",
            post(guest::revoke_invite),
        )
        .route(
            "/api/v1/projects/{project}/encryption",
            get(guest::get_encryption).post(guest::set_encryption),
        )
        .route("/api/v1/guest/session", get(guest::guest_session))
        .route("/join/{token}", get(guest::join_page))
        // Phase-5 Security, Device Allowlist & Audit
        .route("/api/v1/auth/enroll", post(enroll_device))
        .route("/api/v1/admin/devices", get(list_devices))
        .route("/api/v1/admin/devices/{id}/approve", post(approve_device))
        .route("/api/v1/admin/devices/{id}/revoke", post(revoke_device))
        .route("/api/v1/admin/audit", get(list_audit))
        .route("/api/v1/security/mode", patch(set_security_mode))
        // WebSocket live stream
        .route("/ws", get(ws_handler))
        // v2.0.0 APIs (Handshake, Streamable HTTP /mcp, Overview, Agents, Skills, Git, Runners/Wake, Settings)
        .merge(crate::v2_routes::v2_router())
        // v3.0 Phase 2 Sign-In, Accounts, Providers, People, Computers, Encryption & Export
        .merge(crate::auth_routes::auth_router())
        // Core-Unified Access Shield & Cloudflare Security API Controls (Self-Host + Skein Cloud)
        .merge(crate::access_shield::access_router())
        // Embedded / static Web UI
        .route("/", get(serve_ui_index))
        .route("/{*path}", get(serve_ui_asset))
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            guest::authorize_with_scope,
        ))
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            crate::access_shield::enforce_access_shield,
        ))
        .layer(cors)
        .with_state(state)
}

// ---------- Auth / Identity Helper ----------

pub(crate) fn authorize(
    state: &HubState,
    headers: &HeaderMap,
    method: &Method,
    path: &str,
    body: &[u8],
    project: Option<&str>,
    require_admin: bool,
) -> std::result::Result<IdentityContext, (StatusCode, Json<Value>)> {
    // 1. An invite key is a guest key in every security mode, including open.
    if let Some(token) = headers.get(guest::INVITE_HEADER) {
        return guest::authorize_guest(state, token, project, require_admin);
    }

    // 2. Phase 2 browser session cookie (`__Host-skein_session` / `skein_session`) with strict Origin check.
    if let Some((user, _sid)) =
        crate::auth_routes::authenticate_session_cookie(state, headers, method, path == "/ws")?
    {
        if user.role == "owner" || user.role == "backup" {
            return Ok(crate::auth_routes::user_to_identity_context(
                &user,
                vec!["*".to_string()],
            ));
        }
        if require_admin {
            return Err((
                StatusCode::FORBIDDEN,
                Json(json!({
                    "error": "owner permission required",
                    "code": "ERR:OWNER_REQUIRED"
                })),
            ));
        }
        let memberships = state
            .db
            .list_user_project_memberships(&user.id)
            .unwrap_or_default();
        let allowed_slugs: Vec<String> = memberships.iter().map(|m| m.slug.clone()).collect();
        if let Some(p) = project {
            if !allowed_slugs.iter().any(|s| s == p) {
                return Err((
                    StatusCode::FORBIDDEN,
                    Json(json!({
                        "error": format!("you do not have access to project '{p}'"),
                        "code": "ERR:PROJECT_FORBIDDEN"
                    })),
                ));
            }
        }
        return Ok(crate::auth_routes::user_to_identity_context(
            &user,
            allowed_slugs,
        ));
    }

    // 3. Legacy `open` mode ONLY before Phase 2 setup has created an owner account.
    let sec = state.config.read().unwrap().security.clone();
    let has_owner = state.db.has_owner_user().unwrap_or(false);
    if sec.mode == SecurityMode::Open && !has_owner {
        let mut ctx = IdentityContext::open_dev();
        if let Some(fp) = headers
            .get(&sec.device_fp_header)
            .and_then(|v| v.to_str().ok())
        {
            ctx.device_fp = fp.to_string();
        }
        return Ok(ctx);
    }

    // 4. Enrolled computer / admin API key (`X-Skein-Key`) — keeps working during `setup` & `signed_out`!
    let provided_key = headers
        .get(&sec.api_key_header)
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let Some(key) = provided_key else {
        return Err((
            StatusCode::UNAUTHORIZED,
            Json(json!({
                "error": format!("authentication required (sign in or send {})", sec.api_key_header),
                "code": "ERR:AUTH_REQUIRED"
            })),
        ));
    };

    let provided_fp = headers
        .get(&sec.device_fp_header)
        .and_then(|v| v.to_str().ok())
        .map(str::trim);

    // Check Hub Admin key first
    if skein_core::security::constant_time_eq(key.as_bytes(), state.admin_key.as_bytes()) {
        if sec.require_hmac {
            verify_hmac_headers(&sec, key, headers, method, path, body)?;
        }
        return Ok(IdentityContext {
            user_id: "admin".to_string(),
            device_id: None,
            device_fp: provided_fp.unwrap_or("admin").to_string(),
            key_fp: key.chars().take(12).collect(),
            agent_runtime: "admin".to_string(),
            allowed_projects: vec!["*".to_string()],
            max_tier: WireTier::T3,
            allow_t3: true,
            is_admin: true,
        });
    }

    if require_admin {
        return Err((
            StatusCode::FORBIDDEN,
            Json(json!({"error": "admin key required", "code": "ERR:FORBIDDEN"})),
        ));
    }

    match state.db.authenticate_api_key(key, provided_fp) {
        Ok(Some((ctx, stored_key))) => {
            if sec.require_hmac {
                verify_hmac_headers(&sec, &stored_key, headers, method, path, body)?;
            }
            if let Some(p) = project {
                if !ctx.can_access_project(p) {
                    return Err((
                        StatusCode::FORBIDDEN,
                        Json(json!({
                            "error": format!("device not scoped for project '{p}'"),
                            "code": "ERR:PROJECT_FORBIDDEN"
                        })),
                    ));
                }
            }
            Ok(ctx)
        }
        _ => Err((
            StatusCode::UNAUTHORIZED,
            Json(json!({"error": "invalid, unenrolled, or revoked API key/device fingerprint", "code": "ERR:UNAUTHORIZED"})),
        )),
    }
}

fn verify_hmac_headers(
    sec: &skein_core::config::SecurityConfig,
    api_key: &str,
    headers: &HeaderMap,
    method: &Method,
    path: &str,
    body: &[u8],
) -> std::result::Result<(), (StatusCode, Json<Value>)> {
    let ts: i64 = headers
        .get("X-Skein-Ts")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| {
            (
                StatusCode::UNAUTHORIZED,
                Json(json!({"error": "missing X-Skein-Ts header", "code": "ERR:HMAC_REQUIRED"})),
            )
        })?;
    let sig = headers
        .get("X-Skein-Sig")
        .and_then(|v| v.to_str().ok())
        .ok_or_else(|| {
            (
                StatusCode::UNAUTHORIZED,
                Json(json!({"error": "missing X-Skein-Sig header", "code": "ERR:HMAC_REQUIRED"})),
            )
        })?;
    verify_hmac_request(
        api_key,
        ts,
        Utc::now().timestamp(),
        sec.hmac_window_secs,
        method.as_str(),
        path,
        body,
        sig,
    )
    .map_err(|e| {
        (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error": e.to_string(), "code": "ERR:HMAC_INVALID"})),
        )
    })
}

pub(crate) fn err_500(err: impl std::fmt::Display) -> (StatusCode, Json<Value>) {
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        Json(json!({"error": err.to_string(), "code": "ERR:INTERNAL"})),
    )
}

// ---------- Handlers ----------

async fn healthz(State(state): State<Arc<HubState>>) -> Json<Value> {
    Json(json!({
        "ok": true,
        "nats": if state.nats.is_some() { "connected" } else { "degraded" },
        "version": env!("CARGO_PKG_VERSION")
    }))
}

async fn get_info(State(state): State<Arc<HubState>>, headers: HeaderMap) -> Json<Value> {
    let cfg = state.config.read().unwrap().clone();
    let has_owner = state.db.has_owner_user().unwrap_or(false);
    let session_authed = crate::auth_routes::authenticate_session_cookie(
        &state,
        &headers,
        &Method::GET,
        false,
    )
    .ok()
    .flatten()
    .is_some();
    let key_authed = !session_authed
        && headers.get(&cfg.security.api_key_header).is_some()
        && authorize(&state, &headers, &Method::GET, "/api/v1/info", b"", None, false).is_ok();
    let open_pre_setup = cfg.security.mode == SecurityMode::Open && !has_owner;

    let auth_info = crate::auth_routes::build_auth_state_info(&state, session_authed || key_authed);
    let security_warning = if open_pre_setup {
        Some(
            "Hub is running in open mode without authentication. Complete initial setup or switch to strict mode before exposing on a shared network."
                .to_string(),
        )
    } else {
        None
    };

    // Zero unauthenticated data leak: omit internal Hub state until signed in or holding a valid key!
    if !(session_authed || key_authed || open_pre_setup) {
        let mut minimal = json!({
            "app": APP_NAME,
            "tagline": TAGLINE,
            "version": env!("CARGO_PKG_VERSION"),
            "security_mode": cfg.security.mode,
            "auth": auth_info
        });
        if let Some(w) = security_warning {
            minimal["security_warning"] = json!(w);
        }
        return Json(minimal);
    }

    let (used_bytes, _) = state.db.scratch_usage().unwrap_or((0, 0));
    let max_bytes = *state.scratch_max_bytes.read().unwrap();
    let info = HubInfo {
        app: APP_NAME.to_string(),
        tagline: TAGLINE.to_string(),
        version: env!("CARGO_PKG_VERSION").to_string(),
        nats_url: cfg.hub.nats_url,
        security_mode: cfg.security.mode,
        security_warning,
        wire_tier: cfg.wire.default_tier,
        auto_spill: cfg.wire.auto_spill,
        scratch_max_bytes: max_bytes,
        scratch_used_bytes: used_bytes,
        byom_provider: cfg.memory.provider,
        byom_model: cfg.memory.model,
        conversation_idle_hours: cfg.hub.conversation_idle_hours,
    };
    let mut val = serde_json::to_value(info).unwrap_or_else(|_| json!({}));
    val["auth"] = serde_json::to_value(auth_info).unwrap_or_else(|_| json!({}));
    Json(val)
}

async fn list_projects(
    State(state): State<Arc<HubState>>,
    headers: HeaderMap,
) -> std::result::Result<Json<Value>, (StatusCode, Json<Value>)> {
    let ctx = authorize(&state, &headers, &Method::GET, "/api/v1/projects", b"", None, false)?;
    let mut projects = state.db.list_projects().map_err(err_500)?;
    if !ctx.is_admin && !ctx.allowed_projects.iter().any(|p| p == "*") {
        projects.retain(|p| ctx.can_access_project(&p.slug));
    }
    Ok(Json(json!({ "projects": projects })))
}

async fn create_project(
    State(state): State<Arc<HubState>>,
    headers: HeaderMap,
    Json(req): Json<CreateProjectRequest>,
) -> std::result::Result<(StatusCode, Json<Value>), (StatusCode, Json<Value>)> {
    let body_bytes = serde_json::to_vec(&req).unwrap_or_default();
    let ctx = authorize(
        &state,
        &headers,
        &Method::POST,
        "/api/v1/projects",
        &body_bytes,
        Some(&req.slug),
        false,
    )?;
    let tier = req
        .wire_tier
        .unwrap_or_else(|| state.config.read().unwrap().wire.default_tier);
    let proj = state
        .db
        .ensure_project(
            &req.slug,
            req.name.as_deref(),
            tier,
            req.repo_fingerprint.as_deref().unwrap_or(""),
        )
        .map_err(err_500)?;
    state.scaffold_project_dir(&proj.slug);

    // v2.0.0: save optional project settings, register chosen agents & auto-bootstrap starter skills!
    let _ = state.db.update_project_settings(
        &proj.slug,
        &UpdateProjectSettingsRequest {
            name: req.name.clone(),
            default_sprint: req.default_sprint.clone(),
            description: req.description.clone(),
            detected_stack: req.detected_stack.clone(),
            wire_tier: Some(tier),
            git_remote_url: req.git_remote_url.clone(),
            git_default_branch: req.git_default_branch.clone(),
            auto_bootstrap_skills: req.auto_bootstrap_skills,
            ..Default::default()
        },
        None,
    );
    let initial_agents = req
        .agents
        .clone()
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| vec!["claude".to_string(), "gemini".to_string()]);
    let mut skills_bootstrapped = 0usize;
    for rt in &initial_agents {
        if let Ok((_a, added)) = state.db.upsert_project_agent(
            &proj.slug,
            &ProjectAgentInput {
                runtime: rt.clone(),
                display_name: None,
                role_hint: None,
                enabled: true,
                preferred_tier: Some(tier),
            },
        ) {
            skills_bootstrapped += added.len();
        }
    }
    if req.auto_bootstrap_skills.unwrap_or(true) {
        if let Ok((_sks, count)) = state.db.bootstrap_project_skills(
            &proj.slug,
            req.detected_stack.as_deref().unwrap_or(&[]),
            req.description.as_deref(),
            false,
        ) {
            skills_bootstrapped += count;
        }
    }
    let agents = state.db.list_project_agents(&proj.slug).unwrap_or_default();

    state
        .audit(&ctx, "hub", "http", "https", "project.create", &proj.slug, &body_bytes, 0)
        .await;
    Ok((
        StatusCode::CREATED,
        Json(json!({
            "project": proj,
            "agents": agents,
            "skills_bootstrapped": skills_bootstrapped
        })),
    ))
}

#[derive(Deserialize)]
struct KickoffQuery {
    sprint: Option<String>,
}

async fn get_kickoff(
    State(state): State<Arc<HubState>>,
    Path(project): Path<String>,
    headers: HeaderMap,
    Query(q): Query<KickoffQuery>,
) -> std::result::Result<impl IntoResponse, ApiErr> {
    let path = format!("/api/v1/projects/{project}/kickoff");
    let ctx = authorize(&state, &headers, &Method::GET, &path, b"", Some(&project), false)?;
    let sprint = q.sprint.unwrap_or_else(|| "s1".to_string());
    let cfg = state.config.read().unwrap().clone();
    let max_h = format_bytes_human(*state.scratch_max_bytes.read().unwrap());
    let tasks = state
        .db
        .list_tasks(&project, Some(&sprint), None, None)
        .unwrap_or_default();
    let mut text = format!(
        "# Skein Dynamic Kickoff · Project `{project}` · Sprint `{sprint}`\n\
         *Interwoven agent context.*\n\n"
    );
    if !is_guest(&ctx) {
        text.push_str(&format!(
            "- NATS URL: `{}`\n\
             - HTTP Fallback: `http://{}`\n\
             - Scratch Pool: `{max_h}` (live resizable)\n\
             - Memory BYOM: `{}` (`{}` — 0 primary coding-agent tokens)\n",
            cfg.hub.nats_url, cfg.hub.http_addr, cfg.memory.provider, cfg.memory.model,
        ));
    }
    let tier = cap_tier(&ctx, cfg.wire.default_tier);
    text.push_str(&format!(
        "- Wire Tier: `{}` ({} max {} chars, auto_spill={})\n\n\
         ## Quick Commands\n\
         - Sync state: `skein sync --project {project} --sprint {sprint}`\n\
         - Wait (zero-poll NATS): `skein wait --as <YOUR_NAME> --project {project}`\n\
         - Post terse update: `skein post \"[DONE] <ID> sha=<SHA> | summary\" --project {project}`\n\
         - Offload artifact: `skein scratch put ./patch.diff --project {project}`\n\n\
         ## Live Tasks ({})\n",
        tier.as_str(),
        tier.label(),
        tier.max_chars(),
        cfg.wire.auto_spill,
        tasks.len()
    ));
    for t in tasks {
        text.push_str(&format!(
            "- `{}` [{}] ({}) — {}\n",
            t.id,
            t.status.as_str(),
            t.owner,
            t.title
        ));
    }
    Ok((
        [(header::CONTENT_TYPE, "text/plain; charset=utf-8")],
        text,
    ))
}

pub(crate) const MAX_CHAT_CHARS: usize = 65_536;

/// Authoritatively classifies every message into `chat` (people & agents talking to people)
/// vs `internal` (agent-to-agent wire traffic).
/// Rule (Bug D): `chat` when sender is human/guest/system, OR when an agent addresses
/// `user`, `human`, `all`, `everyone`, `*`, empty recipient, or any person/guest who wrote
/// in this project (or holds an invite label). A message to another agent stays `internal`,
/// even with a `wake_id` or `tag == "QUESTION"`.
pub(crate) fn classify_audience(
    state: &HubState,
    project: &str,
    sender_type: &str,
    recipient: &str,
    _reply_to: Option<i64>,
    _wake_id: Option<&str>,
    _tag: &str,
) -> &'static str {
    if matches!(sender_type, "human" | "guest" | "system") {
        return "chat";
    }
    let rec_low = recipient.trim().to_ascii_lowercase();
    if matches!(
        rec_low.as_str(),
        "" | "user" | "human" | "all" | "everyone" | "*"
    ) {
        return "chat";
    }
    if state
        .db
        .is_human_or_guest_recipient(project, recipient)
        .unwrap_or(false)
    {
        return "chat";
    }
    "internal"
}

#[derive(Deserialize)]
struct MessagesQuery {
    sprint: Option<String>,
    after: Option<i64>,
    to: Option<String>,
    audience: Option<String>,
    q: Option<String>,
    limit: Option<usize>,
    mode: Option<String>,
}

async fn list_messages(
    State(state): State<Arc<HubState>>,
    Path(project): Path<String>,
    headers: HeaderMap,
    Query(q): Query<MessagesQuery>,
) -> std::result::Result<Json<Value>, (StatusCode, Json<Value>)> {
    let path = format!("/api/v1/projects/{project}/messages");
    let ctx = authorize(&state, &headers, &Method::GET, &path, b"", Some(&project), false)?;
    let to = q.to.as_deref().map(|t| guest_name(&ctx, t));
    let after = q.after.unwrap_or(0);
    let limit = q.limit.unwrap_or(100);
    let cursor = state.db.max_message_id(&project).unwrap_or(0);
    if q.mode.as_deref() == Some("index") {
        let msgs = state
            .messages_filtered(
                &project,
                q.sprint.as_deref(),
                after,
                to.as_deref(),
                q.audience.as_deref(),
                q.q.as_deref(),
                limit,
            )
            .map_err(err_500)?;
        let items: Vec<MessageIndexItem> = msgs
            .into_iter()
            .map(|m| MessageIndexItem {
                id: m.id,
                sender: m.sender,
                recipient: m.recipient,
                tag: m.tag,
                task_id: m.task_id,
                preview: skein_core::guardrails::preview_words(&m.text, 10),
                est_tokens: m.tokens_actual,
                created_at: m.created_at,
            })
            .collect();
        return Ok(Json(json!({ "messages": items, "cursor": cursor, "mode": "index" })));
    }
    let msgs = state
        .messages_filtered(
            &project,
            q.sprint.as_deref(),
            after,
            to.as_deref(),
            q.audience.as_deref(),
            q.q.as_deref(),
            limit,
        )
        .map_err(err_500)?;
    Ok(Json(json!({ "messages": msgs, "cursor": cursor, "mode": "full" })))
}

async fn post_message(
    State(state): State<Arc<HubState>>,
    Path(project): Path<String>,
    headers: HeaderMap,
    guest: Option<axum::Extension<guest::Guest>>,
    Json(mut req): Json<PostMessageRequest>,
) -> std::result::Result<(StatusCode, Json<Value>), (StatusCode, Json<Value>)> {
    let path = format!("/api/v1/projects/{project}/messages");
    let body_bytes = serde_json::to_vec(&req).unwrap_or_default();
    let ctx = authorize(
        &state,
        &headers,
        &Method::POST,
        &path,
        &body_bytes,
        Some(&project),
        false,
    )?;

    let wire_cfg = state.config.read().unwrap().wire.clone();
    let _ = state.db.ensure_project(&project, None, wire_cfg.default_tier, "");
    state.scaffold_project_dir(&project);

    let effective_tier = cap_tier(&ctx, req.tier.unwrap_or(wire_cfg.default_tier));
    let raw_tok = count_tokens(&req.text);
    let mut breaker_key = req.sender.clone();
    if is_guest(&ctx) {
        // A guest cannot claim to be the human host, or dodge the breaker by changing names.
        req.sender = guest_name(&ctx, &req.sender);
        req.sender_type = "guest".to_string();
        breaker_key = ctx.user_id.clone();
    }

    // Circuit breaker for agent traffic
    if req.sender_type != "human" {
        if let Err(cooldown) = state.breaker.check_and_record(&breaker_key, raw_tok) {
            state.emit_event(
                "guardrail",
                &project,
                json!({"agent": req.sender, "code": "ERR:CIRCUIT_OPEN", "cooldown_secs": cooldown}),
            );
            return Err((
                StatusCode::TOO_MANY_REQUESTS,
                Json(json!({
                    "error": format!("ERR:CIRCUIT_OPEN:COOLDOWN_{cooldown}S"),
                    "code": "ERR:CIRCUIT_OPEN",
                    "cooldown_secs": cooldown
                })),
            ));
        }
    }

    let audience = classify_audience(
        &state,
        &project,
        &req.sender_type,
        &req.recipient,
        req.reply_to,
        req.wake_id.as_deref(),
        &req.tag,
    );

    let (final_text, spilled_handle, tokens_actual, wire_saved, scratch_saved) = if audience == "chat" {
        // Messages to or from a person are NEVER cut or spilled at 280 chars.
        let cleaned = redact_sensitive(&req.text).trim().to_string();
        if cleaned.chars().count() > MAX_CHAT_CHARS {
            return Err((
                StatusCode::UNPROCESSABLE_ENTITY,
                Json(json!({
                    "error": format!("chat message exceeds safety limit of {MAX_CHAT_CHARS} chars"),
                    "code": "ERR:MAX_CHARS",
                    "limit": MAX_CHAT_CHARS
                })),
            ));
        }
        let tok = count_tokens(&cleaned);
        (cleaned, None, tok, 0, 0)
    } else {
        let allow_t3 = ctx.allow_t3 || req.sender_type == "human";
        let allow_spill = wire_cfg.auto_spill
            && guest
                .as_ref()
                .is_none_or(|g| g.0 .0.scopes.can_use_scratch);
        let decision = evaluate_wire_guardrail(
            &req.text,
            effective_tier,
            &req.sender_type,
            allow_t3,
            allow_spill,
            &req.tag,
            req.task_id.as_deref(),
        );

        match decision {
            GuardrailOutcome::Allow {
                text,
                tokens_actual,
                baseline_tokens,
            } => (
                text,
                None,
                tokens_actual,
                baseline_tokens.saturating_sub(tokens_actual),
                0,
            ),
            GuardrailOutcome::SpillToScratch {
                stub_prefix,
                full_body,
                raw_tokens,
            } => {
                if is_guest(&ctx) {
                    guest_scratch_room(&state, full_body.len()).map_err(|m| {
                        api_err(StatusCode::INSUFFICIENT_STORAGE, "ERR:SCRATCH_FULL", m)
                    })?;
                }
                let fname = format!("spill_{}.txt", Utc::now().timestamp_millis());
                let obj = state
                    .store_scratch_blob_with_kind(
                        &project,
                        &fname,
                        full_body.as_bytes(),
                        req.task_id.clone(),
                        &req.sender,
                        "overflow",
                        None,
                        false,
                    )
                    .await
                    .map_err(err_500)?;
                let stub = build_spill_stub(&stub_prefix, &obj.handle, full_body.len(), effective_tier);
                let stub_tokens = count_tokens(&stub);
                let saved = raw_tokens.saturating_sub(stub_tokens);
                (stub, Some(obj.handle), stub_tokens, saved, 0)
            }
            GuardrailOutcome::Reject {
                code,
                message,
                limit,
            } => {
                let status = if code == "ERR:TIER_FORBIDDEN" {
                    StatusCode::FORBIDDEN
                } else {
                    StatusCode::UNPROCESSABLE_ENTITY
                };
                return Err((
                    status,
                    Json(json!({"error": message, "code": code, "limit": limit, "hint": "USE_SCRATCH"})),
                ));
            }
        }
    };

    let (created, msg) = state
        .store_message(&project, &final_text, |text| {
            state.db.insert_message_v3(
                &project,
                &req.sprint,
                &req.sender,
                req.sender_agent_id.as_deref(),
                &req.sender_type,
                &req.recipient,
                &req.kind,
                &req.tag,
                req.task_id.as_deref(),
                effective_tier,
                text,
                audience,
                &req.attachments,
                req.wake_id.as_deref(),
                spilled_handle.as_deref(),
                tokens_actual,
                wire_saved + scratch_saved,
                req.reply_to,
                req.request_id.as_deref(),
            )
        })
        .await
        .map_err(err_500)?;

    if created {
        let _ = state.db.record_savings(
            &project,
            Some(&req.sender),
            tokens_actual,
            wire_saved,
            0,
            0,
            scratch_saved,
            0,
            0,
            true,
        );
        state.sync_metrics_kv(&project).await;
        state.emit_event("message", &project, serde_json::to_value(&msg).unwrap_or(json!({})));
        state
            .audit(
                &ctx,
                &req.sender,
                "http",
                if state.nats.is_some() { "nats" } else { "https" },
                "message.post",
                &project,
                final_text.as_bytes(),
                tokens_actual,
            )
            .await;
    }

    let status = if created {
        StatusCode::CREATED
    } else {
        StatusCode::OK
    };
    Ok((
        status,
        Json(
            serde_json::to_value(PostMessageResponse {
                message: msg,
                spilled_handle,
                tokens_actual,
                tokens_saved: wire_saved + scratch_saved,
            })
            .unwrap(),
        ),
    ))
}

#[derive(Deserialize)]
struct SyncQuery {
    sprint: Option<String>,
    after: Option<i64>,
    agent: Option<String>,
}

async fn sync_snapshot(
    State(state): State<Arc<HubState>>,
    Path(project): Path<String>,
    headers: HeaderMap,
    Query(q): Query<SyncQuery>,
) -> std::result::Result<Json<SyncSnapshot>, (StatusCode, Json<Value>)> {
    let path = format!("/api/v1/projects/{project}/sync");
    let ctx = authorize(&state, &headers, &Method::GET, &path, b"", Some(&project), false)?;
    let agent = q.agent.as_deref().map(|a| guest_name(&ctx, a));
    let sprint = q.sprint.unwrap_or_else(|| "s1".to_string());
    let after = q.after.unwrap_or(0);
    if let Some(ref ag) = agent {
        let _ = state.db.drain_agent_inbox(&project, ag, true);
    }
    let tasks = state
        .db
        .list_tasks(&project, Some(&sprint), None, None)
        .map_err(err_500)?;
    let unread_index = state
        .message_index(&project, Some(&sprint), after, agent.as_deref(), 50)
        .map_err(err_500)?;
    let cursor = state.db.max_message_id(&project).unwrap_or(0);
    let presence = current_presence_for_project(&state, &project);

    let snap_json = serde_json::to_string(&(&tasks, &unread_index)).unwrap_or_default();
    let tokens_actual = count_tokens(&snap_json);
    let full_replay_tokens = state.db.total_project_message_tokens(&project).unwrap_or(0);
    let tokens_saved = full_replay_tokens.saturating_sub(tokens_actual);

    if tokens_saved > 0 {
        let _ = state.db.record_savings(
            &project,
            agent.as_deref(),
            tokens_actual,
            0,
            tokens_saved,
            0,
            0,
            1,
            0,
            false,
        );
        state.sync_metrics_kv(&project).await;
    }

    Ok(Json(SyncSnapshot {
        project,
        sprint,
        tasks,
        presence,
        unread_index,
        cursor,
        tokens_actual,
        tokens_saved,
    }))
}

#[derive(Deserialize)]
struct SseQuery {
    _sprint: Option<String>,
    _to: Option<String>,
}

async fn sse_events(
    State(state): State<Arc<HubState>>,
    Path(project): Path<String>,
    headers: HeaderMap,
    Query(_q): Query<SseQuery>,
) -> std::result::Result<Sse<impl Stream<Item = std::result::Result<SseEvent, Infallible>>>, ApiErr> {
    let path = format!("/api/v1/projects/{project}/events");
    authorize(&state, &headers, &Method::GET, &path, b"", Some(&project), false)?;
    let guest_token = guest::header_token(&headers).map(str::to_string);
    let mut rx = state.events_tx.subscribe();
    let stream = async_stream::stream! {
        yield Ok(SseEvent::default().event("connected").data(json!({"project": project}).to_string()));
        loop {
            match rx.recv().await {
                Ok(ev) => {
                    if let Some(token) = &guest_token {
                        match guest::relay(&state, token, &project, &ev) {
                            Relay::Send => {}
                            Relay::Skip => continue,
                            Relay::Close => break,
                        }
                    }
                    if ev.project == project || ev.project == "global" {
                        let data = serde_json::to_string(&ev.data).unwrap_or_else(|_| "{}".to_string());
                        yield Ok(SseEvent::default().event(ev.event_type).data(data));
                    }
                }
                Err(broadcast::error::RecvError::Lagged(_)) => continue,
                Err(broadcast::error::RecvError::Closed) => break,
            }
        }
    };
    Ok(Sse::new(stream).keep_alive(KeepAlive::new().interval(Duration::from_secs(15))))
}

// ---------- Live Tasks ----------

#[derive(Deserialize)]
struct TasksQuery {
    sprint: Option<String>,
    owner: Option<String>,
    status: Option<String>,
}

async fn list_tasks(
    State(state): State<Arc<HubState>>,
    Path(project): Path<String>,
    headers: HeaderMap,
    Query(q): Query<TasksQuery>,
) -> std::result::Result<Json<Value>, (StatusCode, Json<Value>)> {
    let path = format!("/api/v1/projects/{project}/tasks");
    let _ctx = authorize(&state, &headers, &Method::GET, &path, b"", Some(&project), false)?;
    let tasks = state
        .db
        .list_tasks(&project, q.sprint.as_deref(), q.owner.as_deref(), q.status.as_deref())
        .map_err(err_500)?;
    Ok(Json(json!({ "tasks": tasks })))
}

async fn upsert_task(
    State(state): State<Arc<HubState>>,
    Path(project): Path<String>,
    headers: HeaderMap,
    Json(req): Json<UpsertTaskRequest>,
) -> std::result::Result<(StatusCode, Json<Value>), (StatusCode, Json<Value>)> {
    let path = format!("/api/v1/projects/{project}/tasks");
    let body_bytes = serde_json::to_vec(&req).unwrap_or_default();
    let ctx = authorize(&state, &headers, &Method::POST, &path, &body_bytes, Some(&project), false)?;
    let _ = state
        .db
        .ensure_project(&project, None, state.config.read().unwrap().wire.default_tier, "");
    let task = state.db.upsert_task(&project, &req).map_err(err_500)?;
    if let Some(nats) = &state.nats {
        let _ = nats.put_task_kv(&task).await;
    }
    state.emit_event("task", &project, serde_json::to_value(&task).unwrap_or(json!({})));
    state.sync_metrics_kv(&project).await;
    state
        .audit(&ctx, &task.owner, "http", "nats", "task.upsert", &project, &body_bytes, 0)
        .await;
    Ok((StatusCode::CREATED, Json(json!({ "task": task }))))
}

async fn update_task(
    State(state): State<Arc<HubState>>,
    Path((project, task_id)): Path<(String, String)>,
    headers: HeaderMap,
    Json(req): Json<UpdateTaskRequest>,
) -> std::result::Result<Json<Value>, (StatusCode, Json<Value>)> {
    let path = format!("/api/v1/projects/{project}/tasks/{task_id}");
    let body_bytes = serde_json::to_vec(&req).unwrap_or_default();
    let ctx = authorize(&state, &headers, &Method::PATCH, &path, &body_bytes, Some(&project), false)?;
    let sprint = req.sprint.clone().unwrap_or_else(|| "s1".to_string());
    let task = match state.db.update_task(&project, &sprint, &task_id, &req) {
        Ok(t) => t,
        Err(DbError::RevisionConflict(cur)) => {
            return Err((
                StatusCode::CONFLICT,
                Json(json!({
                    "error": format!("revision conflict on {task_id}; current revision is {cur}"),
                    "code": "ERR:REVISION_CONFLICT",
                    "current_revision": cur
                })),
            ));
        }
        Err(DbError::NotFound(m)) => {
            return Err((
                StatusCode::NOT_FOUND,
                Json(json!({"error": m, "code": "ERR:NOT_FOUND"})),
            ));
        }
        Err(e) => return Err(err_500(e)),
    };
    if let Some(nats) = &state.nats {
        let _ = nats.put_task_kv(&task).await;
    }
    state.emit_event("task", &project, serde_json::to_value(&task).unwrap_or(json!({})));
    state.sync_metrics_kv(&project).await;
    state
        .audit(&ctx, &task.owner, "http", "nats", "task.update", &project, &body_bytes, 0)
        .await;
    Ok(Json(json!({ "task": task })))
}

// ---------- Presence ----------

fn current_presence_for_project(state: &HubState, project: &str) -> Vec<PresenceEntry> {
    let now = Utc::now().timestamp();
    let map = state.presence.read().unwrap();
    map.values()
        .filter(|e| e.project == project && now - e.last_seen_epoch <= 45)
        .cloned()
        .collect()
}

async fn list_presence(
    State(state): State<Arc<HubState>>,
    Path(project): Path<String>,
    headers: HeaderMap,
) -> std::result::Result<Json<Value>, ApiErr> {
    let path = format!("/api/v1/projects/{project}/presence");
    authorize(&state, &headers, &Method::GET, &path, b"", Some(&project), false)?;
    Ok(Json(json!({ "agents": current_presence_for_project(&state, &project) })))
}

async fn post_heartbeat(
    State(state): State<Arc<HubState>>,
    Path(project): Path<String>,
    headers: HeaderMap,
    Json(req): Json<HeartbeatRequest>,
) -> std::result::Result<Json<Value>, (StatusCode, Json<Value>)> {
    let path = format!("/api/v1/projects/{project}/presence/heartbeat");
    let body_bytes = serde_json::to_vec(&req).unwrap_or_default();
    let ctx = authorize(&state, &headers, &Method::POST, &path, &body_bytes, Some(&project), false)?;
    let agent_id = guest_name(&ctx, &req.agent_id);
    let parsed_id = skein_core::skills::parse_agent_id(&agent_id);
    let runtime = if !req.runtime.trim().is_empty() {
        skein_core::skills::canonical_runtime(&req.runtime)
    } else if let Some((rt, _)) = &parsed_id {
        rt.clone()
    } else {
        skein_core::skills::canonical_runtime(&agent_id)
    };
    let computer = req
        .computer
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(skein_core::skills::slugify)
        .or_else(|| parsed_id.as_ref().map(|(_, c)| c.clone()))
        .unwrap_or_default();
    let display_name = req
        .display_name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| skein_core::skills::default_display_name(&runtime));

    if req.status.eq_ignore_ascii_case("offline") {
        state
            .presence
            .write()
            .unwrap()
            .remove(&(project.clone(), agent_id.clone()));
        let _ = state.db.touch_agent_last_seen(
            &project,
            &agent_id,
            &display_name,
            &runtime,
            &computer,
            req.session_id.as_deref(),
        );
        state.emit_event("agents_updated", &project, json!({"agent_id": agent_id, "state": "offline"}));
        return Ok(Json(json!({ "agent_id": agent_id, "status": "offline" })));
    }

    let now_ep = Utc::now().timestamp();
    let entry = PresenceEntry {
        agent_id: agent_id.clone(),
        display_name: display_name.clone(),
        project: project.clone(),
        status: req.status,
        model: req.model,
        runtime: runtime.clone(),
        computer: computer.clone(),
        session_id: req.session_id.clone(),
        current_task: req.current_task,
        wire_tier: req.wire_tier,
        device_fp: ctx.device_fp,
        last_seen_epoch: now_ep,
    };
    let changed = {
        let mut pres = state.presence.write().unwrap();
        let prev = pres.insert((project.clone(), entry.agent_id.clone()), entry.clone());
        match prev {
            None => true,
            Some(old) => {
                now_ep - old.last_seen_epoch > 45
                    || old.status != entry.status
                    || old.current_task != entry.current_task
            }
        }
    };
    let _ = state.db.touch_agent_last_seen(
        &project,
        &entry.agent_id,
        &display_name,
        &runtime,
        &computer,
        entry.session_id.as_deref(),
    );
    if let Some(nats) = &state.nats {
        let _ = nats.put_presence_kv(&entry).await;
    }
    state.emit_event("presence", &project, serde_json::to_value(&entry).unwrap_or(json!({})));
    // Bug E: only emit `agents_updated` when this agent's state actually changed (not on every 15s keepalive).
    if changed {
        state.emit_event("agents_updated", &project, json!({"agent_id": entry.agent_id, "state": "awake"}));
    }
    Ok(Json(json!({ "agent": entry })))
}

// ---------- Metrics ----------

async fn get_global_metrics(
    State(state): State<Arc<HubState>>,
    headers: HeaderMap,
) -> std::result::Result<Json<SavingsMetrics>, (StatusCode, Json<Value>)> {
    authorize(&state, &headers, &Method::GET, "/api/v1/metrics", b"", None, false)?;
    global_metrics(&state).map(Json)
}

fn global_metrics(state: &HubState) -> std::result::Result<SavingsMetrics, ApiErr> {
    let (prov, model) = {
        let c = state.config.read().unwrap();
        (c.memory.provider.clone(), c.memory.model.clone())
    };
    let max_b = *state.scratch_max_bytes.read().unwrap();
    let m = state
        .db
        .build_savings_metrics(
            None,
            state.nats.is_some(),
            if state.nats.is_some() { "nats" } else { "https" },
            &prov,
            &model,
            max_b,
        )
        .map_err(err_500)?;
    Ok(m)
}

async fn get_project_metrics(
    State(state): State<Arc<HubState>>,
    Path(project): Path<String>,
    headers: HeaderMap,
) -> std::result::Result<Json<SavingsMetrics>, (StatusCode, Json<Value>)> {
    let path = format!("/api/v1/projects/{project}/metrics");
    authorize(&state, &headers, &Method::GET, &path, b"", Some(&project), false)?;
    let (prov, model) = {
        let c = state.config.read().unwrap();
        (c.memory.provider.clone(), c.memory.model.clone())
    };
    let max_b = *state.scratch_max_bytes.read().unwrap();
    let m = state
        .db
        .build_savings_metrics(
            Some(&project),
            state.nats.is_some(),
            if state.nats.is_some() { "nats" } else { "https" },
            &prov,
            &model,
            max_b,
        )
        .map_err(err_500)?;
    Ok(Json(m))
}

// ---------- Flexible Scratch Pool ----------

async fn get_scratch_config(
    State(state): State<Arc<HubState>>,
    headers: HeaderMap,
) -> std::result::Result<Json<ScratchConfigResponse>, (StatusCode, Json<Value>)> {
    authorize(&state, &headers, &Method::GET, "/api/v1/scratch/config", b"", None, false)?;
    scratch_config(&state)
}

fn scratch_config(state: &HubState) -> std::result::Result<Json<ScratchConfigResponse>, ApiErr> {
    let (used_bytes, object_count) = state.db.scratch_usage().map_err(err_500)?;
    Ok(Json(ScratchConfigResponse {
        max_bytes: *state.scratch_max_bytes.read().unwrap(),
        min_bytes: MIN_SCRATCH_MAX_BYTES,
        used_bytes,
        default_ttl_secs: *state.scratch_ttl_secs.read().unwrap(),
        object_count,
    }))
}

async fn resize_scratch_config(
    State(state): State<Arc<HubState>>,
    headers: HeaderMap,
    Json(req): Json<ScratchResizeRequest>,
) -> std::result::Result<Json<ScratchConfigResponse>, (StatusCode, Json<Value>)> {
    let body_bytes = serde_json::to_vec(&req).unwrap_or_default();
    let ctx = authorize(
        &state,
        &headers,
        &Method::PATCH,
        "/api/v1/scratch/config",
        &body_bytes,
        None,
        false,
    )?;

    let new_max = if let Some(b) = req.max_bytes {
        Some(b)
    } else if let Some(s) = &req.max_size {
        Some(parse_byte_size(s).map_err(|e| {
            (
                StatusCode::BAD_REQUEST,
                Json(json!({"error": e.to_string(), "code": "ERR:BAD_SIZE"})),
            )
        })?)
    } else {
        None
    };

    if let Some(mb) = new_max {
        if mb < MIN_SCRATCH_MAX_BYTES {
            return Err((
                StatusCode::BAD_REQUEST,
                Json(json!({
                    "error": format!("max_bytes ({mb}) cannot be below floor ({MIN_SCRATCH_MAX_BYTES} / 256MiB)"),
                    "code": "ERR:BELOW_MIN_SCRATCH"
                })),
            ));
        }
        *state.scratch_max_bytes.write().unwrap() = mb;
        state.config.write().unwrap().scratch.max_size = format_bytes_human(mb);
        if let Some(nats) = &state.nats {
            let _ = nats
                .publish_sys_event("global", "s1", "scratch_resized", &json!({"max_bytes": mb}))
                .await;
        }
        let evicted = state.db.evict_scratch_to_fit(mb).map_err(err_500)?;
        for ev in evicted {
            state.remove_scratch_storage(&ev).await;
        }
    }

    if let Some(ttl) = req.default_ttl_secs {
        *state.scratch_ttl_secs.write().unwrap() = ttl.max(60);
        state.config.write().unwrap().scratch.default_ttl_secs = ttl.max(60);
    }

    state.sync_metrics_kv("global").await;
    state
        .audit(&ctx, "hub", "http", "https", "scratch.resize", "global", &body_bytes, 0)
        .await;
    scratch_config(&state)
}

#[derive(Deserialize)]
struct ListScratchQuery {
    kind: Option<String>,
}

async fn list_scratch(
    State(state): State<Arc<HubState>>,
    Path(project): Path<String>,
    headers: HeaderMap,
    Query(q): Query<ListScratchQuery>,
) -> std::result::Result<Json<Value>, (StatusCode, Json<Value>)> {
    let path = format!("/api/v1/projects/{project}/scratch");
    let ctx = authorize(&state, &headers, &Method::GET, &path, b"", Some(&project), false)?;
    let objects = state
        .db
        .list_scratch_filtered(Some(&project), q.kind.as_deref())
        .map_err(err_500)?;
    let used_bytes = if is_guest(&ctx) {
        objects.iter().map(|o| o.stored_bytes).sum()
    } else {
        state.db.scratch_usage().map_err(err_500)?.0
    };
    let max_bytes = *state.scratch_max_bytes.read().unwrap();
    Ok(Json(json!({
        "objects": objects,
        "used_bytes": used_bytes,
        "max_bytes": max_bytes
    })))
}

#[derive(Deserialize)]
struct ScratchUploadQuery {
    filename: Option<String>,
    task_id: Option<String>,
    uploader: Option<String>,
    ttl_secs: Option<u64>,
    pin: Option<bool>,
}

async fn upload_scratch(
    State(state): State<Arc<HubState>>,
    Path(project): Path<String>,
    headers: HeaderMap,
    Query(q): Query<ScratchUploadQuery>,
    body: Bytes,
) -> std::result::Result<(StatusCode, Json<Value>), (StatusCode, Json<Value>)> {
    let path = format!("/api/v1/projects/{project}/scratch");
    let ctx = authorize(&state, &headers, &Method::POST, &path, &body, Some(&project), false)?;
    if body.is_empty() {
        return Err((
            StatusCode::BAD_REQUEST,
            Json(json!({"error": "empty scratch payload", "code": "ERR:EMPTY_BODY"})),
        ));
    }
    let filename = q.filename.unwrap_or_else(|| "artifact.bin".to_string());
    let uploader = guest_name(&ctx, &q.uploader.unwrap_or_else(|| ctx.user_id.clone()));
    let (ttl_secs, pin) = if is_guest(&ctx) {
        guest_scratch_room(&state, body.len()).map_err(|m| {
            api_err(StatusCode::INSUFFICIENT_STORAGE, "ERR:SCRATCH_FULL", m)
        })?;
        (None, false)
    } else {
        (q.ttl_secs, q.pin.unwrap_or(false))
    };
    let obj = state
        .store_scratch_blob(&project, &filename, &body, q.task_id, &uploader, ttl_secs, pin)
        .await
        .map_err(|e| {
            let msg = e.to_string();
            if msg.contains("ERR:STORAGE_FULL") {
                api_err(StatusCode::INSUFFICIENT_STORAGE, "ERR:STORAGE_FULL", msg)
            } else {
                err_500(e)
            }
        })?;
    state
        .audit(&ctx, &uploader, "http", "nats", "scratch.put", &project, &body, 0)
        .await;
    Ok((
        StatusCode::CREATED,
        Json(json!({ "object": obj, "handle": obj.handle })),
    ))
}

/// The scratch pool is shared by all projects and evicts the oldest files when full. A guest upload
/// is refused instead, so a guest can never push out the host's files.
pub(crate) fn guest_scratch_room(state: &HubState, bytes: usize) -> std::result::Result<(), String> {
    let (used, _) = state.db.scratch_usage().map_err(|e| e.to_string())?;
    if used + bytes as u64 > *state.scratch_max_bytes.read().unwrap() {
        return Err("the host's scratch pool is full".to_string());
    }
    Ok(())
}

async fn download_scratch(
    State(state): State<Arc<HubState>>,
    Path((project, handle)): Path<(String, String)>,
    headers: HeaderMap,
) -> std::result::Result<Response, (StatusCode, Json<Value>)> {
    let path = format!("/api/v1/projects/{project}/scratch/{handle}");
    let _ctx = authorize(&state, &headers, &Method::GET, &path, b"", Some(&project), false)?;
    let obj = state
        .db
        .get_scratch_meta_for_project(&project, &handle)
        .map_err(err_500)?
        .ok_or_else(|| {
            (
                StatusCode::NOT_FOUND,
                Json(json!({"error": format!("scratch handle {handle} not found"), "code": "ERR:NOT_FOUND"})),
            )
        })?;
    let raw = state.load_scratch_blob(&obj).await.map_err(err_500)?;
    Ok((
        [
            (header::CONTENT_TYPE, "application/octet-stream".to_string()),
            (
                header::CONTENT_DISPOSITION,
                format!("attachment; filename=\"{}\"", obj.filename.replace('"', "")),
            ),
            (
                header::HeaderName::from_static("x-skein-sha256"),
                obj.sha256,
            ),
        ],
        raw,
    )
        .into_response())
}

#[derive(serde::Serialize, Deserialize)]
struct PinBody {
    pinned: bool,
}

async fn pin_scratch(
    State(state): State<Arc<HubState>>,
    Path((project, handle)): Path<(String, String)>,
    headers: HeaderMap,
    Json(body): Json<PinBody>,
) -> std::result::Result<Json<Value>, (StatusCode, Json<Value>)> {
    let path = format!("/api/v1/projects/{project}/scratch/{handle}/pin");
    let raw = serde_json::to_vec(&body).unwrap_or_default();
    let _ctx = authorize(&state, &headers, &Method::PATCH, &path, &raw, Some(&project), false)?;
    let updated = state
        .db
        .set_scratch_pin_for_project(&project, &handle, body.pinned)
        .map_err(err_500)?
        .ok_or_else(|| {
            (
                StatusCode::NOT_FOUND,
                Json(json!({"error": "handle not found", "code": "ERR:NOT_FOUND"})),
            )
        })?;
    Ok(Json(json!({ "object": updated })))
}

async fn delete_scratch(
    State(state): State<Arc<HubState>>,
    Path((project, handle)): Path<(String, String)>,
    headers: HeaderMap,
) -> std::result::Result<StatusCode, (StatusCode, Json<Value>)> {
    let path = format!("/api/v1/projects/{project}/scratch/{handle}");
    let _ctx = authorize(&state, &headers, &Method::DELETE, &path, b"", Some(&project), false)?;
    if let Some(obj) = state
        .db
        .get_scratch_meta_for_project(&project, &handle)
        .map_err(err_500)?
    {
        state.remove_scratch_storage(&obj).await;
        let _ = state.db.delete_scratch_meta_for_project(&project, &handle);
        state.sync_metrics_kv(&project).await;
    }
    Ok(StatusCode::NO_CONTENT)
}

// ---------- Plans ----------

#[derive(Deserialize)]
struct PlansQuery {
    sprint: Option<String>,
}

async fn list_plans(
    State(state): State<Arc<HubState>>,
    Path(project): Path<String>,
    headers: HeaderMap,
    Query(q): Query<PlansQuery>,
) -> std::result::Result<Json<Value>, (StatusCode, Json<Value>)> {
    let path = format!("/api/v1/projects/{project}/plans");
    let _ctx = authorize(&state, &headers, &Method::GET, &path, b"", Some(&project), false)?;
    let plans = state.db.list_plans(&project, q.sprint.as_deref()).map_err(err_500)?;
    Ok(Json(json!({ "plans": plans })))
}

async fn upload_plan(
    State(state): State<Arc<HubState>>,
    Path(project): Path<String>,
    headers: HeaderMap,
    Json(req): Json<UploadPlanRequest>,
) -> std::result::Result<(StatusCode, Json<Value>), (StatusCode, Json<Value>)> {
    let path = format!("/api/v1/projects/{project}/plans");
    let body_bytes = serde_json::to_vec(&req).unwrap_or_default();
    let ctx = authorize(&state, &headers, &Method::POST, &path, &body_bytes, Some(&project), false)?;
    let _ = state
        .db
        .ensure_project(&project, None, state.config.read().unwrap().wire.default_tier, "");
    let (plan, toc) = state.db.insert_plan(&project, &req).map_err(err_500)?;
    if let Some(nats) = &state.nats {
        let _ = nats
            .publish_sys_event(&project, &plan.sprint, "plan_updated", &serde_json::to_value(&plan).unwrap_or(json!({})))
            .await;
    }
    state
        .audit(&ctx, &ctx.user_id, "http", "nats", "plan.upload", &project, &body_bytes, 0)
        .await;
    Ok((StatusCode::CREATED, Json(json!({ "plan": plan, "toc": toc }))))
}

#[derive(Deserialize)]
struct PlanGetQuery {
    meta: Option<u8>,
}

async fn get_plan(
    State(state): State<Arc<HubState>>,
    Path((project, id)): Path<(String, String)>,
    headers: HeaderMap,
    Query(q): Query<PlanGetQuery>,
) -> std::result::Result<Response, (StatusCode, Json<Value>)> {
    let path = format!("/api/v1/projects/{project}/plans/{id}");
    let _ctx = authorize(&state, &headers, &Method::GET, &path, b"", Some(&project), false)?;
    let (meta, content) = state
        .db
        .get_plan(&project, &id)
        .map_err(err_500)?
        .ok_or_else(|| {
            (
                StatusCode::NOT_FOUND,
                Json(json!({"error": "plan not found", "code": "ERR:NOT_FOUND"})),
            )
        })?;
    if q.meta == Some(1) {
        return Ok(Json(json!({ "plan": meta, "content": content })).into_response());
    }
    let mime = if meta.format.eq_ignore_ascii_case("html") {
        "text/html; charset=utf-8"
    } else {
        "text/markdown; charset=utf-8"
    };
    Ok(([(header::CONTENT_TYPE, mime)], content).into_response())
}

async fn get_plan_toc(
    State(state): State<Arc<HubState>>,
    Path((project, id)): Path<(String, String)>,
    headers: HeaderMap,
) -> std::result::Result<Json<Value>, (StatusCode, Json<Value>)> {
    let path = format!("/api/v1/projects/{project}/plans/{id}/toc");
    let _ctx = authorize(&state, &headers, &Method::GET, &path, b"", Some(&project), false)?;
    let (meta, _) = state
        .db
        .get_plan(&project, &id)
        .map_err(err_500)?
        .ok_or_else(|| {
            (
                StatusCode::NOT_FOUND,
                Json(json!({"error": "plan not found", "code": "ERR:NOT_FOUND"})),
            )
        })?;
    let sections = state.db.get_plan_toc_for_project(&project, &id).map_err(err_500)?;
    Ok(Json(json!({ "plan": meta, "sections": sections })))
}

async fn get_plan_section(
    State(state): State<Arc<HubState>>,
    Path((project, id, slug)): Path<(String, String, String)>,
    headers: HeaderMap,
) -> std::result::Result<Json<Value>, (StatusCode, Json<Value>)> {
    let path = format!("/api/v1/projects/{project}/plans/{id}/sections/{slug}");
    let _ctx = authorize(&state, &headers, &Method::GET, &path, b"", Some(&project), false)?;
    let sec = state
        .db
        .get_plan_section_for_project(&project, &id, &slug)
        .map_err(err_500)?
        .ok_or_else(|| {
            (
                StatusCode::NOT_FOUND,
                Json(json!({"error": "plan section not found", "code": "ERR:NOT_FOUND"})),
            )
        })?;
    Ok(Json(serde_json::to_value(sec).unwrap()))
}

// ---------- 100% claude-mem-Faithful Memory Engine Endpoints ----------

async fn handle_memory_hook(
    State(state): State<Arc<HubState>>,
    Path((project, event)): Path<(String, String)>,
    headers: HeaderMap,
    Json(payload): Json<HookEventPayload>,
) -> std::result::Result<Json<Value>, (StatusCode, Json<Value>)> {
    let path = format!("/api/v1/projects/{project}/memory/hooks/{event}");
    let body_bytes = serde_json::to_vec(&payload).unwrap_or_default();
    let ctx = authorize(&state, &headers, &Method::POST, &path, &body_bytes, Some(&project), false)?;

    let mem_cfg = state.config.read().unwrap().memory.clone();
    let default_tier = state.config.read().unwrap().wire.default_tier;
    let _ = state.db.ensure_project(&project, None, default_tier, "");
    state.scaffold_project_dir(&project);

    let fp = if payload.device_fp.is_empty() {
        ctx.device_fp.clone()
    } else {
        payload.device_fp.clone()
    };

    let hook_computer = payload
        .computer
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(skein_core::skills::slugify)
        .or_else(|| {
            payload
                .agent_id
                .as_deref()
                .and_then(skein_core::skills::parse_agent_id)
                .map(|(_, c)| c)
        })
        .unwrap_or_else(|| "workstation".to_string());
    let hook_runtime = skein_core::skills::canonical_runtime(&payload.agent_runtime);
    let hook_agent_id = payload
        .agent_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| skein_core::skills::build_agent_id(&hook_runtime, &hook_computer));
    let _ = state.db.touch_agent_last_seen(
        &project,
        &hook_agent_id,
        &payload.agent_name,
        &hook_runtime,
        &hook_computer,
        Some(&payload.session_id),
    );
    let drain_pending = |st: &HubState, proj: &str, aid: &str| -> Vec<DeliveryRecord> {
        let mut items = st.db.drain_agent_inbox(proj, aid, true).unwrap_or_default();
        st.open(proj, items.iter_mut().map(|d| &mut d.text));
        items
    };

    match event.to_ascii_lowercase().as_str() {
        "session_start" | "session-start" => {
            let clean_init = payload.prompt_text.as_deref().map(redact_sensitive);
            let mut sess = {
                let _no_rotation = state.dek_lock.read().unwrap();
                let sealed = clean_init
                    .map(|t| state.seal(&project, &t))
                    .transpose()
                    .map_err(err_500)?;
                state.db.upsert_session_with_identity(
                    &payload.session_id,
                    &project,
                    &payload.agent_runtime,
                    &payload.agent_name,
                    &hook_agent_id,
                    &hook_computer,
                    &fp,
                    sealed.as_deref(),
                )
            }
            .map_err(err_500)?;
            state.open(&project, sess.initial_prompt.as_mut());
            let summaries = state.summaries(&project, 3).unwrap_or_default();
            let recent_obs = state
                .db
                .search_memory_index(&project, None, None, 12)
                .unwrap_or_default();
            let context = format_session_start_context(&project, &summaries, &recent_obs);
            let pending = drain_pending(&state, &project, &hook_agent_id);
            Ok(Json(json!({
                "session": sess,
                "context": context,
                "recent_observations": recent_obs,
                "latest_summaries": summaries,
                "pending_messages": pending
            })))
        }
        "user_prompt_submit" | "user-prompt" | "user-prompt-submit" => {
            let _ = state.db.upsert_session_with_identity(
                &payload.session_id,
                &project,
                &payload.agent_runtime,
                &payload.agent_name,
                &hook_agent_id,
                &hook_computer,
                &fp,
                None,
            );
            let raw_prompt = payload.prompt_text.as_deref().unwrap_or("");
            let clean_prompt = redact_sensitive(raw_prompt);
            let mut saved = {
                let _no_rotation = state.dek_lock.read().unwrap();
                let sealed = state.seal(&project, &clean_prompt).map_err(err_500)?;
                state.db.record_user_prompt(&payload.session_id, &project, &sealed)
            }
            .map_err(err_500)?;
            if let Some(nats) = &state.nats {
                let _ = nats
                    .publish_mem_event(
                        &project,
                        "prompt",
                        &payload.agent_name,
                        &serde_json::to_value(&saved).unwrap_or(json!({})),
                    )
                    .await;
            }
            state.open(&project, [&mut saved.prompt_text]);
            state.emit_event("memory", &project, json!({"kind": "prompt", "record": saved}));
            let pending = drain_pending(&state, &project, &hook_agent_id);
            Ok(Json(json!({ "prompt": saved, "pending_messages": pending })))
        }
        "post_tool_use" | "post-tool" | "post_tool_use_failure" | "post-tool-failure" => {
            if ByomWorker::should_ignore_tool(&mem_cfg, &payload) {
                let pending = drain_pending(&state, &project, &hook_agent_id);
                return Ok(Json(json!({
                    "skipped": true,
                    "reason": "filtered_low_signal_or_ignored_glob",
                    "pending_messages": pending
                })));
            }
            let _ = state.db.upsert_session_with_identity(
                &payload.session_id,
                &project,
                &payload.agent_runtime,
                &payload.agent_name,
                &hook_agent_id,
                &hook_computer,
                &fp,
                None,
            );
            if let Some(nats) = &state.nats {
                let _ = nats
                    .publish_mem_event(
                        &project,
                        "obs",
                        &payload.agent_name,
                        &json!({"session_id": payload.session_id, "tool": payload.tool_name}),
                    )
                    .await;
            }

            let (extracted, byom_tokens, primary_tokens) =
                state.byom.extract_observation(&mem_cfg, &payload).await;
            let mut obs = {
                let _no_rotation = state.dek_lock.read().unwrap();
                let narrative = state.seal(&project, &extracted.narrative).map_err(err_500)?;
                state.db.insert_observation(
                    &payload.session_id,
                    &project,
                    &payload.agent_name,
                    &extracted.r#type,
                    &extracted.title,
                    extracted.subtitle.as_deref(),
                    &extracted.facts,
                    &narrative,
                    &extracted.concepts,
                    &payload.files_read,
                    &payload.files_modified,
                    None,
                    byom_tokens,
                )
            }
            .map_err(err_500)?;
            obs.narrative = extracted.narrative;

            if let Some(vec) = state
                .byom
                .embed_text(&mem_cfg, &format!("{} {}", obs.title, obs.narrative))
                .await
            {
                let _ = state.db.store_observation_embedding(obs.id, &project, &vec);
            }

            // Credit Anti-49% BYOM Memory Offload counter!
            let offloaded = byom_tokens.saturating_sub(primary_tokens);
            let _ = state.db.record_savings(
                &project,
                Some(&payload.agent_name),
                primary_tokens,
                0,
                0,
                offloaded,
                0,
                0,
                primary_tokens,
                false,
            );
            state.sync_metrics_kv(&project).await;
            state.emit_event("memory", &project, json!({"kind": "observation", "record": obs}));
            Ok(Json(json!({
                "observation": obs,
                "byom_tokens": byom_tokens,
                "primary_quota_tokens": primary_tokens
            })))
        }
        "stop" | "session_end" | "session-end" => {
            let is_end = event.contains("end");
            let _ = state.db.upsert_session_with_identity(
                &payload.session_id,
                &project,
                &payload.agent_runtime,
                &payload.agent_name,
                &hook_agent_id,
                &hook_computer,
                &fp,
                None,
            );
            let prompts = state
                .prompts(&project, Some(&payload.session_id), 100)
                .unwrap_or_default();
            let obs = state
                .session_observations(&project, &payload.session_id)
                .unwrap_or_default();
            if let Some(nats) = &state.nats {
                let _ = nats
                    .publish_mem_event(
                        &project,
                        "summarize",
                        &payload.agent_name,
                        &json!({"session_id": payload.session_id, "is_end": is_end}),
                    )
                    .await;
            }
            let (extracted, byom_tokens, primary_tokens) =
                state.byom.synthesize_summary(&mem_cfg, &prompts, &obs).await;
            let mut summary = {
                let _no_rotation = state.dek_lock.read().unwrap();
                let seal = |t: &str| state.seal(&project, t).map_err(err_500);
                state.db.upsert_session_summary(
                    &payload.session_id,
                    &project,
                    &seal(&extracted.request)?,
                    &seal(&extracted.investigated)?,
                    &seal(&extracted.learned)?,
                    &seal(&extracted.completed)?,
                    &seal(&extracted.next_steps)?,
                )
            }
            .map_err(err_500)?;
            state.open(&project, crate::vault::summary_texts(&mut summary));
            if is_end {
                let _ = state.db.complete_session(&payload.session_id);
            }
            let offloaded = byom_tokens.saturating_sub(primary_tokens);
            let _ = state.db.record_savings(
                &project,
                Some(&payload.agent_name),
                primary_tokens,
                0,
                0,
                offloaded,
                0,
                0,
                primary_tokens,
                false,
            );
            state.sync_metrics_kv(&project).await;
            state.emit_event("memory", &project, json!({"kind": "summary", "record": summary}));

            // v2.0.0: continuously evolve project skills from verified session learnings (0 primary quota burn!)
            let (evolved_skills, _, _) = crate::v2_routes::maybe_auto_evolve_skills(
                &state,
                &project,
                Some(&summary),
                &obs,
                "Auto-evolved from session summary",
            )
            .await;

            let pending = if is_end {
                Vec::new()
            } else {
                drain_pending(&state, &project, &hook_agent_id)
            };
            Ok(Json(json!({
                "summary": summary,
                "completed": is_end,
                "byom_tokens": byom_tokens,
                "primary_quota_tokens": primary_tokens,
                "skills_evolved": evolved_skills.len(),
                "pending_messages": pending
            })))
        }
        other => Err((
            StatusCode::BAD_REQUEST,
            Json(json!({"error": format!("unknown memory hook event '{other}'"), "code": "ERR:BAD_HOOK"})),
        )),
    }
}

#[derive(Deserialize)]
struct LimitQuery {
    limit: Option<usize>,
    session_id: Option<String>,
}

async fn list_memory_sessions(
    State(state): State<Arc<HubState>>,
    Path(project): Path<String>,
    headers: HeaderMap,
    Query(q): Query<LimitQuery>,
) -> std::result::Result<Json<Value>, (StatusCode, Json<Value>)> {
    let path = format!("/api/v1/projects/{project}/memory/sessions");
    let _ctx = authorize(&state, &headers, &Method::GET, &path, b"", Some(&project), false)?;
    let sessions = state
        .sessions(&project, q.limit.unwrap_or(25))
        .map_err(err_500)?;
    Ok(Json(json!({ "sessions": sessions })))
}

async fn list_memory_prompts(
    State(state): State<Arc<HubState>>,
    Path(project): Path<String>,
    headers: HeaderMap,
    Query(q): Query<LimitQuery>,
) -> std::result::Result<Json<Value>, (StatusCode, Json<Value>)> {
    let path = format!("/api/v1/projects/{project}/memory/prompts");
    let _ctx = authorize(&state, &headers, &Method::GET, &path, b"", Some(&project), false)?;
    let prompts = state
        .prompts(&project, q.session_id.as_deref(), q.limit.unwrap_or(50))
        .map_err(err_500)?;
    Ok(Json(json!({ "prompts": prompts })))
}

#[derive(Deserialize)]
struct SearchMemQuery {
    q: Option<String>,
    #[serde(rename = "type")]
    obs_type: Option<String>,
    limit: Option<usize>,
}

async fn search_memory(
    State(state): State<Arc<HubState>>,
    Path(project): Path<String>,
    headers: HeaderMap,
    Query(q): Query<SearchMemQuery>,
) -> std::result::Result<Json<Value>, (StatusCode, Json<Value>)> {
    let path = format!("/api/v1/projects/{project}/memory/search");
    let _ctx = authorize(&state, &headers, &Method::GET, &path, b"", Some(&project), false)?;
    let results = state
        .db
        .search_memory_index(
            &project,
            q.q.as_deref(),
            q.obs_type.as_deref(),
            q.limit.unwrap_or(20),
        )
        .map_err(err_500)?;
    Ok(Json(json!({ "results": results })))
}

#[derive(Deserialize)]
struct TimelineQuery {
    anchor_id: i64,
    before: Option<usize>,
    after: Option<usize>,
}

async fn memory_timeline(
    State(state): State<Arc<HubState>>,
    Path(project): Path<String>,
    headers: HeaderMap,
    Query(q): Query<TimelineQuery>,
) -> std::result::Result<Json<Value>, (StatusCode, Json<Value>)> {
    let path = format!("/api/v1/projects/{project}/memory/timeline");
    let _ctx = authorize(&state, &headers, &Method::GET, &path, b"", Some(&project), false)?;
    let items = state
        .db
        .memory_timeline(&project, q.anchor_id, q.before.unwrap_or(5), q.after.unwrap_or(5))
        .map_err(err_500)?;
    Ok(Json(json!({ "timeline": items })))
}

async fn fetch_memory(
    State(state): State<Arc<HubState>>,
    Path(project): Path<String>,
    headers: HeaderMap,
    Json(req): Json<MemoryFetchRequest>,
) -> std::result::Result<Json<Value>, (StatusCode, Json<Value>)> {
    let path = format!("/api/v1/projects/{project}/memory/fetch");
    let raw = serde_json::to_vec(&req).unwrap_or_default();
    let _ctx = authorize(&state, &headers, &Method::POST, &path, &raw, Some(&project), false)?;
    let (observations, summaries, prompts) = state.fetch_memory(&project, &req).map_err(err_500)?;
    Ok(Json(json!({
        "observations": observations,
        "summaries": summaries,
        "prompts": prompts
    })))
}

async fn list_memory_summaries(
    State(state): State<Arc<HubState>>,
    Path(project): Path<String>,
    headers: HeaderMap,
    Query(q): Query<LimitQuery>,
) -> std::result::Result<Json<Value>, (StatusCode, Json<Value>)> {
    let path = format!("/api/v1/projects/{project}/memory/summaries");
    let _ctx = authorize(&state, &headers, &Method::GET, &path, b"", Some(&project), false)?;
    let summaries = state
        .summaries(&project, q.limit.unwrap_or(20))
        .map_err(err_500)?;
    Ok(Json(json!({ "summaries": summaries })))
}

const IMPORT_MAX_BYTES: usize = 4 * 1024 * 1024 * 1024;

fn memory_config_json(state: &HubState) -> Value {
    let cfg = state.config.read().unwrap().memory.clone();
    let presets = skein_core::config::byom_provider_presets();
    let key_for = |provider: &str| {
        let cfg = skein_core::config::MemoryConfig { provider: provider.to_string(), ..cfg.clone() };
        crypto::has_byom_api_key(&state.data_dir, &cfg)
    };
    let keys: serde_json::Map<String, Value> = presets
        .as_object()
        .into_iter()
        .flatten()
        .map(|(p, _)| (p.clone(), json!(key_for(p))))
        .collect();
    let mut out = serde_json::to_value(&cfg).unwrap_or(json!({}));
    out["api_key_configured"] = json!(key_for(&cfg.provider));
    out["api_keys_configured"] = Value::Object(keys);
    out["provider_presets"] = presets;
    out
}

async fn get_memory_config(
    State(state): State<Arc<HubState>>,
    headers: HeaderMap,
) -> std::result::Result<Json<Value>, ApiErr> {
    authorize(&state, &headers, &Method::GET, "/api/v1/memory/config", b"", None, false)?;
    Ok(Json(memory_config_json(&state)))
}

async fn update_memory_config(
    State(state): State<Arc<HubState>>,
    headers: HeaderMap,
    Json(patch_cfg): Json<Value>,
) -> std::result::Result<Json<Value>, (StatusCode, Json<Value>)> {
    let raw = serde_json::to_vec(&patch_cfg).unwrap_or_default();
    let ctx = authorize(&state, &headers, &Method::PATCH, "/api/v1/memory/config", &raw, None, false)?;
    let text = |k: &str| patch_cfg.get(k).and_then(|v| v.as_str()).map(|v| v.trim().to_string());
    let flag = |k: &str| patch_cfg.get(k).and_then(|v| v.as_bool());

    let current = state.config.read().unwrap().memory.clone();
    let mut next = current.clone();
    if let Some(v) = text("provider") {
        next.provider = v;
    }
    if let Some(v) = text("base_url") {
        next.base_url = v;
    } else if next.provider != current.provider {
        next.base_url = crate::byom::base_url_after_switch(&next);
    }
    if let Some(v) = text("model") {
        next.model = v;
    }
    if let Some(v) = text("embedding_model") {
        next.embedding_model = v;
    }
    if let Some(v) = flag("enable_vectors") {
        next.enable_vectors = v;
    }
    // reasoning_effort replaced disable_thinking; the old switch still works for old clients.
    if let Some(v) = text("reasoning_effort") {
        next.reasoning_effort = skein_core::config::normalize_reasoning_effort(&v);
        next.disable_thinking = next.reasoning_effort == "off";
    } else if let Some(off) = flag("disable_thinking") {
        next.disable_thinking = off;
        if off {
            next.reasoning_effort = "off".to_string();
        }
    }
    if let Some(v) = patch_cfg.get("temperature").and_then(|v| v.as_f64()) {
        next.temperature = v.clamp(0.0, 2.0) as f32;
    }
    if let Some(v) = patch_cfg.get("num_ctx").and_then(|v| v.as_u64()) {
        next.num_ctx = v.clamp(512, 1_048_576) as u32;
    }
    if let Some(v) = patch_cfg.get("daily_token_cap").and_then(|v| v.as_u64()) {
        next.daily_token_cap = v;
    }
    if let Some(v) = flag("allow_oauth_bridge") {
        next.allow_oauth_bridge = v;
    }

    let new_key = text("api_key");
    crate::byom::check_base_url(&state.data_dir, &current, &next, new_key.as_deref())
        .map_err(|m| api_err(StatusCode::BAD_REQUEST, "ERR:API_KEY_REQUIRED", m))?;
    match new_key.as_deref() {
        Some("") => crypto::clear_byom_api_key(&state.data_dir, &next.provider),
        Some(key) => crypto::save_byom_api_key(&state.data_dir, &next.provider, key),
        None => Ok(()),
    }
    .map_err(err_500)?;
    crypto::save_persisted_memory_config(&state.data_dir, &next).map_err(err_500)?;
    state.config.write().unwrap().memory = next;

    state.sync_metrics_kv("global").await;
    state
        .audit(&ctx, "hub", "http", "https", "memory.config", "global", b"redacted", 0)
        .await;
    Ok(Json(memory_config_json(&state)))
}

/// Accepts a `claude-mem.db` as raw bytes or as the multipart field `file`. The upload goes to a
/// temporary file, because these databases can be larger than memory.
async fn import_claude_mem(
    State(state): State<Arc<HubState>>,
    headers: HeaderMap,
    req: Request,
) -> std::result::Result<Json<MemoryImportResponse>, ApiErr> {
    // The body is not signed here: HMAC would need the whole file in memory.
    let ctx = authorize(&state, &headers, &Method::POST, "/api/v1/memory/import", b"", None, true)?;
    let tmp = TempFile(state.data_dir.join(format!("import-{}.db", uuid::Uuid::new_v4())));
    let bytes = receive_upload(&headers, req, &tmp.0)
        .await
        .map_err(|e| api_err(StatusCode::BAD_REQUEST, "ERR:BAD_UPLOAD", format!("{e:#}")))?;

    let st = state.clone();
    let imported = tokio::task::spawn_blocking(move || {
        // A copied WAL-mode database cannot always be opened read-only without its side files.
        rusqlite::Connection::open(&tmp.0)
            .and_then(|c| c.pragma_update(None, "journal_mode", "DELETE"))
            .map_err(anyhow::Error::from)
            .and_then(|_| st.db.import_from_claude_mem(&tmp.0))
    })
    .await
    .map_err(err_500)?
    .map_err(|e| api_err(StatusCode::BAD_REQUEST, "ERR:BAD_UPLOAD", format!("{e:#}")))?;
    let (sessions, prompts, observations, summaries) = imported;
    state.sync_metrics_kv("global").await;
    state
        .audit(
            &ctx,
            "hub",
            "http",
            "https",
            "memory.import",
            "global",
            format!("{bytes} bytes").as_bytes(),
            0,
        )
        .await;
    Ok(Json(MemoryImportResponse { sessions, prompts, observations, summaries }))
}

struct TempFile(PathBuf);

impl Drop for TempFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
        let s = self.0.display().to_string();
        let _ = std::fs::remove_file(format!("{s}-wal"));
        let _ = std::fs::remove_file(format!("{s}-shm"));
    }
}

async fn receive_upload(headers: &HeaderMap, req: Request, dest: &std::path::Path) -> Result<usize> {
    use futures::StreamExt;
    let is_form = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.starts_with("multipart/form-data"));
    let mut form;
    let mut chunks: futures::stream::BoxStream<'_, Result<Bytes>> = if is_form {
        form = Multipart::from_request(req, &()).await?;
        loop {
            let field = form.next_field().await?.ok_or_else(|| anyhow::anyhow!("no `file` field in the form"))?;
            if field.name() == Some("file") {
                break field.map(|c| c.map_err(Into::into)).boxed();
            }
        }
    } else {
        req.into_body().into_data_stream().map(|c| c.map_err(Into::into)).boxed()
    };

    use tokio::io::AsyncWriteExt;
    let mut file = tokio::fs::File::create(dest).await?;
    let mut total = 0usize;
    let mut head = Vec::new();
    while let Some(chunk) = chunks.next().await {
        let chunk = chunk?;
        total += chunk.len();
        anyhow::ensure!(total <= IMPORT_MAX_BYTES, "the file is larger than 4 GiB");
        if head.len() < SQLITE_MAGIC.len() {
            head.extend_from_slice(&chunk[..chunk.len().min(SQLITE_MAGIC.len() - head.len())]);
            let n = head.len();
            anyhow::ensure!(head == SQLITE_MAGIC[..n], "this is not a SQLite database");
        }
        file.write_all(&chunk).await?;
    }
    anyhow::ensure!(head == SQLITE_MAGIC, "this is not a SQLite database");
    file.flush().await?;
    Ok(total)
}

const SQLITE_MAGIC: &[u8] = b"SQLite format 3\0";

// ---------- Phase-5 Security, Device Allowlist & Audit ----------

async fn enroll_device(
    State(state): State<Arc<HubState>>,
    Json(req): Json<EnrollRequest>,
) -> std::result::Result<(StatusCode, Json<Value>), (StatusCode, Json<Value>)> {
    let rec = state.db.enroll_device(&req).map_err(err_500)?;
    state.emit_event("device", "global", serde_json::to_value(&rec).unwrap_or(json!({})));
    Ok((
        StatusCode::ACCEPTED,
        Json(json!({ "enrollment_id": rec.id, "status": "pending", "device": rec })),
    ))
}

async fn list_devices(
    State(state): State<Arc<HubState>>,
    headers: HeaderMap,
) -> std::result::Result<Json<Value>, (StatusCode, Json<Value>)> {
    let _ctx = authorize(&state, &headers, &Method::GET, "/api/v1/admin/devices", b"", None, true)?;
    let devices = state.db.list_devices().map_err(err_500)?;
    Ok(Json(json!({ "devices": devices })))
}

async fn approve_device(
    State(state): State<Arc<HubState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Json(req): Json<ApproveDeviceRequest>,
) -> std::result::Result<Json<Value>, (StatusCode, Json<Value>)> {
    let path = format!("/api/v1/admin/devices/{id}/approve");
    let raw = serde_json::to_vec(&req).unwrap_or_default();
    let ctx = authorize(&state, &headers, &Method::POST, &path, &raw, None, true)?;
    let Some((device, api_key)) = state.db.approve_device(&id, &req).map_err(err_500)? else {
        return Err((
            StatusCode::NOT_FOUND,
            Json(json!({"error": "device not found", "code": "ERR:NOT_FOUND"})),
        ));
    };
    let nats_acl = build_nats_acl_json(&device.public_nkey, &device.projects);
    let nats_jwt = serde_json::to_string(&nats_acl).unwrap_or_default();
    let runner_id = format!(
        "runner-{}",
        &device.device_fp[..device.device_fp.len().min(10)]
    );
    let wake_key = generate_wake_key();
    state
        .db
        .set_runner_wake_key(
            &runner_id,
            &state.master_key,
            &wake_key,
            Some(&device.device_name),
            Some(&device.device_fp),
        )
        .map_err(err_500)?;
    state.emit_event("device", "global", serde_json::to_value(&device).unwrap_or(json!({})));
    state
        .audit(&ctx, &device.device_name, "http", "https", "device.approve", "global", &raw, 0)
        .await;
    Ok(Json(json!({
        "device": device,
        "api_key": api_key,
        "nats_jwt": nats_jwt,
        "runner_id": runner_id,
        "wake_key": wake_key
    })))
}

async fn revoke_device(
    State(state): State<Arc<HubState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> std::result::Result<Json<Value>, (StatusCode, Json<Value>)> {
    let path = format!("/api/v1/admin/devices/{id}/revoke");
    let ctx = authorize(&state, &headers, &Method::POST, &path, b"", None, true)?;
    let Some(device) = state.db.revoke_device(&id).map_err(err_500)? else {
        return Err((
            StatusCode::NOT_FOUND,
            Json(json!({"error": "device not found", "code": "ERR:NOT_FOUND"})),
        ));
    };
    let _ = state.db.clear_runner_wake_keys_for_device(&device.device_fp);
    state.emit_event("device", "global", serde_json::to_value(&device).unwrap_or(json!({})));
    state
        .audit(&ctx, &device.device_name, "http", "https", "device.revoke", "global", b"", 0)
        .await;
    Ok(Json(json!({ "device": device })))
}

#[derive(Deserialize)]
struct AuditQuery {
    project: Option<String>,
    limit: Option<usize>,
}

async fn list_audit(
    State(state): State<Arc<HubState>>,
    headers: HeaderMap,
    Query(q): Query<AuditQuery>,
) -> std::result::Result<Json<Value>, (StatusCode, Json<Value>)> {
    let _ctx = authorize(&state, &headers, &Method::GET, "/api/v1/admin/audit", b"", None, true)?;
    let events = state
        .db
        .list_audit_events(q.project.as_deref(), q.limit.unwrap_or(100))
        .map_err(err_500)?;
    Ok(Json(json!({ "events": events })))
}

#[derive(serde::Serialize, Deserialize)]
struct SecurityModePatch {
    mode: SecurityMode,
    #[serde(default)]
    require_hmac: Option<bool>,
}

async fn set_security_mode(
    State(state): State<Arc<HubState>>,
    headers: HeaderMap,
    Json(body): Json<SecurityModePatch>,
) -> std::result::Result<Json<Value>, (StatusCode, Json<Value>)> {
    let raw = serde_json::to_vec(&body).unwrap_or_default();
    let _ctx = authorize(&state, &headers, &Method::PATCH, "/api/v1/security/mode", &raw, None, true)?;
    {
        let mut cfg = state.config.write().unwrap();
        cfg.security.mode = body.mode;
        if let Some(h) = body.require_hmac {
            cfg.security.require_hmac = h;
        }
    }
    Ok(Json(json!({ "mode": body.mode })))
}

// ---------- WebSocket Live Stream ----------

#[derive(Deserialize)]
struct WsQuery {
    project: Option<String>,
}

const WS_PROTOCOL: &str = "skein";
const WS_AUTH_PREFIX: &str = "skein-auth.";

/// Browsers cannot set headers on a WebSocket, so the web UI sends the host key as a subprotocol:
/// `skein-auth.<hex key>.<hex fingerprint>`. Unlike a query string, that stays out of proxy logs.
fn ws_auth_headers(mut headers: HeaderMap, sec: &skein_core::config::SecurityConfig) -> HeaderMap {
    let offered = headers
        .get(header::SEC_WEBSOCKET_PROTOCOL)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.split(',').find_map(|p| p.trim().strip_prefix(WS_AUTH_PREFIX)))
        .map(str::to_string);
    let mut parts = offered.iter().flat_map(|o| o.split('.')).map(|h| {
        hex::decode(h)
            .ok()
            .and_then(|raw| HeaderValue::from_bytes(&raw).ok())
            .filter(|v| !v.is_empty())
    });
    for name in [&sec.api_key_header, &sec.device_fp_header] {
        if let (Some(Some(value)), Ok(name)) = (parts.next(), header::HeaderName::try_from(name.as_str())) {
            headers.insert(name, value);
        }
    }
    headers
}

async fn ws_handler(
    ws: WebSocketUpgrade,
    State(state): State<Arc<HubState>>,
    headers: HeaderMap,
    guest: Option<axum::Extension<guest::Guest>>,
    Query(q): Query<WsQuery>,
) -> std::result::Result<Response, ApiErr> {
    let sec = state.config.read().unwrap().security.clone();
    let headers = ws_auth_headers(headers, &sec);
    let project = guest.map(|g| g.0 .0.project.clone()).or(q.project);
    let ctx = authorize(&state, &headers, &Method::GET, "/ws", b"", project.as_deref(), false)?;
    let guest_token = guest::header_token(&headers).map(str::to_string);
    Ok(ws
        .protocols([WS_PROTOCOL])
        .on_upgrade(move |socket| handle_ws(socket, state, project, ctx, guest_token)))
}

async fn handle_ws(
    mut socket: WebSocket,
    state: Arc<HubState>,
    project_filter: Option<String>,
    ctx: IdentityContext,
    guest_token: Option<String>,
) {
    let mut rx = state.events_tx.subscribe();
    let mut recheck = tokio::time::interval(Duration::from_secs(20));
    // 30s server keepalive Ping ensures Cloudflare Proxy (~100s WS idle timeout) never drops live streams!
    let mut cf_keepalive = tokio::time::interval(Duration::from_secs(30));
    cf_keepalive.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    // Send initial metrics snapshot immediately so IDE widgets / dashboard render in <5ms
    if let (None, Ok(m)) = (&guest_token, global_metrics(&state)) {
        if ctx.is_admin {
            let init = WsEvent {
                event_type: "metrics".to_string(),
                project: "global".to_string(),
                data: serde_json::to_value(m).unwrap_or(json!({})),
            };
            if let Ok(txt) = serde_json::to_string(&init) {
                let _ = socket.send(WsMsg::Text(txt.into())).await;
            }
        }
    }
    loop {
        tokio::select! {
            _ = cf_keepalive.tick() => {
                if socket.send(WsMsg::Ping(Bytes::from_static(b"skein-ka"))).await.is_err() {
                    break;
                }
            }
            res = rx.recv() => {
                match res {
                    Ok(ev) => {
                        if let Some(token) = &guest_token {
                            match guest::relay(&state, token, project_filter.as_deref().unwrap_or_default(), &ev) {
                                Relay::Send => {}
                                Relay::Skip => continue,
                                Relay::Close => break,
                            }
                        }
                        if ev.project != "global"
                            && (project_filter.as_ref().is_some_and(|p| ev.project != *p)
                                || !ctx.can_access_project(&ev.project))
                        {
                            continue;
                        }
                        if let Ok(txt) = serde_json::to_string(&ev) {
                            if socket.send(WsMsg::Text(txt.into())).await.is_err() {
                                break;
                            }
                        }
                    }
                    Err(broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(broadcast::error::RecvError::Closed) => break,
                }
            }
            // Drops an expired guest even when nothing is happening in the project.
            _ = recheck.tick(), if guest_token.is_some() => {
                if guest::authenticate(&state, guest_token.as_deref().unwrap_or_default(), false).is_err() {
                    break;
                }
            }
            incoming = socket.recv() => {
                match incoming {
                    Some(Ok(WsMsg::Close(_))) | None => break,
                    Some(Ok(WsMsg::Ping(p))) => {
                        let _ = socket.send(WsMsg::Pong(p)).await;
                    }
                    _ => {}
                }
            }
        }
    }
}

// ---------- Embedded / Disk Web UI ----------

async fn serve_ui_index(State(state): State<Arc<HubState>>) -> Response {
    serve_ui_path(&state, "index.html")
}

async fn serve_ui_asset(
    State(state): State<Arc<HubState>>,
    Path(path): Path<String>,
) -> Response {
    let clean = path.trim_start_matches('/');
    if clean.starts_with("api/") {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({"error": "unknown API route", "code": "ERR:NOT_FOUND"})),
        )
            .into_response();
    }
    serve_ui_path(&state, clean)
}

pub(crate) fn serve_ui_path(state: &HubState, rel: &str) -> Response {
    // 1. Optional runtime web_dir override (guarded against path traversal)
    if let Some(dir) = &state.web_dir {
        let safe_rel = !rel.contains("..") && !rel.contains('\\') && !rel.starts_with('/');
        if safe_rel {
            if let (Ok(base_canon), Ok(cand_canon)) =
                (dir.canonicalize(), dir.join(rel).canonicalize())
            {
                if cand_canon.starts_with(&base_canon) && cand_canon.is_file() {
                    if let Ok(bytes) = std::fs::read(&cand_canon) {
                        return ([(header::CONTENT_TYPE, guess_mime(rel))], bytes).into_response();
                    }
                }
            }
        }
        let fallback = dir.join("index.html");
        if fallback.is_file() {
            if let Ok(bytes) = std::fs::read(&fallback) {
                return ([(header::CONTENT_TYPE, "text/html; charset=utf-8")], bytes).into_response();
            }
        }
    }

    // 2. Compile-time embedded Vite bundle (--features embed-ui)
    #[cfg(feature = "embed-ui")]
    {
        if let Some(file) = EmbeddedUi::get(rel) {
            return ([(header::CONTENT_TYPE, guess_mime(rel))], file.data.into_owned())
                .into_response();
        }
        if let Some(index) = EmbeddedUi::get("index.html") {
            return (
                [(header::CONTENT_TYPE, "text/html; charset=utf-8")],
                index.data.into_owned(),
            )
                .into_response();
        }
    }

    // 3. Built-in minimal fallback status page when web/dist isn't compiled yet
    Html(FALLBACK_HTML).into_response()
}

fn guess_mime(path: &str) -> &'static str {
    if path.ends_with(".html") {
        "text/html; charset=utf-8"
    } else if path.ends_with(".js") || path.ends_with(".mjs") {
        "application/javascript; charset=utf-8"
    } else if path.ends_with(".css") {
        "text/css; charset=utf-8"
    } else if path.ends_with(".svg") {
        "image/svg+xml"
    } else if path.ends_with(".png") {
        "image/png"
    } else if path.ends_with(".json") {
        "application/json"
    } else {
        "application/octet-stream"
    }
}

const FALLBACK_HTML: &str = r#"<!doctype html>
<html lang="en">
<head><meta charset="utf-8"><title>Skein Hub — Interwoven agent context.</title>
<style>body{font-family:system-ui,sans-serif;background:#0b0f17;color:#e6edf7;max-width:760px;margin:60px auto;padding:0 20px;line-height:1.6}code{background:#182032;padding:2px 6px;border-radius:4px}</style>
</head>
<body>
<h1>Skein Hub</h1>
<p><em>Interwoven agent context.</em> — NATS JetStream + claude-mem BYOM Engine is running.</p>
<p>Inspect live JSON endpoints: <a style="color:#38bdf8" href="/api/v1/info">/api/v1/info</a> · <a style="color:#38bdf8" href="/api/v1/metrics">/api/v1/metrics</a> · <a style="color:#38bdf8" href="/healthz">/healthz</a></p>
<p>Build the full embedded dashboard with <code>--features embed-ui</code> or pass <code>--web-dir ./web/dist</code>.</p>
</body></html>"#;

/// Starts the HTTP/WS server on `http_addr` and returns `(bound_addr, join_handle)`.
pub async fn spawn_http_server(
    state: Arc<HubState>,
    http_addr: &str,
) -> Result<(SocketAddr, tokio::task::JoinHandle<Result<()>>)> {
    let listener = tokio::net::TcpListener::bind(http_addr).await?;
    let addr = listener.local_addr()?;
    let router = build_router(state);
    info!("Skein Hub HTTP/WS listening on http://{addr}");
    let handle = tokio::spawn(async move {
        axum::serve(
            listener,
            router.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await?;
        Ok(())
    });
    Ok((addr, handle))
}
