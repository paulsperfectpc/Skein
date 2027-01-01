//! Phase 2 Sign-In, Accounts, OAuth Providers, People/Invites, Computer Connect,
//! Encryption Settings, 64 GB Storage Summary & Readable Export (`CONTRACTS.md` Section 10).

use axum::{
    body::Bytes,
    extract::{Path, Query, State},
    http::{header, HeaderMap, HeaderValue, Method, StatusCode},
    response::{IntoResponse, Redirect, Response},
    routing::{delete, get, post, put},
    Extension, Json, Router,
};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD as B64URL, Engine as _};
use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::{Arc, RwLock};

use skein_core::{
    auth::{
        generate_backup_password, generate_pkce_pair, generate_recovery_key,
        generate_session_token, generate_setup_code, hash_password, normalize_code,
        read_recovery_wrap_meta, recovery_key_last6, verify_password,
        verify_password_or_dummy, write_recovery_wrap,
    },
    config::{SecurityMode, WireTier},
    security::{constant_time_eq, sha256_hex},
    types::*,
};

use crate::access_shield::CallerInfo;
use crate::guest::{api_err, ApiErr};
use crate::server::{authorize, err_500, HubState};
use crate::v2_routes::hub_base_from_headers;

pub const SESSION_COOKIE_HTTP: &str = "skein_session";
pub const SESSION_COOKIE_HTTPS: &str = "__Host-skein_session";
pub const SETUP_COOKIE_HTTP: &str = "skein_setup";
pub const SETUP_COOKIE_HTTPS: &str = "__Host-skein_setup";
pub const GH_FLOW_COOKIE_HTTP: &str = "skein_gh_flow";
pub const GH_FLOW_COOKIE_HTTPS: &str = "__Host-skein_gh_flow";
pub const OAUTH_COOKIE_HTTP: &str = "skein_oauth";
pub const OAUTH_COOKIE_HTTPS: &str = "__Host-skein_oauth";

const MIN_PASSWORD_LEN: usize = 12;
const MAX_PASSWORD_LEN: usize = 128;
pub(crate) const SETUP_COOKIE_TTL_SECS: i64 = 900;
const OAUTH_FLOW_TTL_SECS: i64 = 600;
const COMPUTER_CODE_TTL_SECS: i64 = 600;
/// Longer, because the prompt may wait while somebody starts their agent.
const AGENT_CODE_TTL_SECS: i64 = 1800;

/// In-memory Phase 2 auth state (setup code, pending setup secrets, OAuth PKCE & GitHub Device flows).
pub struct AuthRuntimeState {
    pub setup_code: String,
    pub setup_session: RwLock<Option<SetupSession>>,
    pub oauth_flows: RwLock<HashMap<String, PendingOAuthFlow>>,
    pub gh_device_flows: RwLock<HashMap<String, PendingGhDeviceFlow>>,
    pub sqlcipher_active: RwLock<bool>,
    pub nats_encrypted: RwLock<bool>,
    pub move_progress: RwLock<EncryptionMoveProgress>,
}

#[derive(Clone)]
pub struct SetupSession {
    pub token_hash: String,
    pub expires_at: i64,
    pub backup_password: Option<String>,
    pub recovery_key: Option<String>,
}

#[derive(Clone)]
pub struct PendingOAuthFlow {
    pub provider: String,
    pub code_verifier: String,
    pub nonce: String,
    pub return_to: String,
    pub mode: String, // sign_in | link | invite | test
    pub actor_user_id: Option<String>,
    pub invite_token: Option<String>,
    pub expires_at: i64,
    /// The browser that went to the provider, as the hash of its cookie. Empty until then. Only this one may come back.
    pub browser_hash: String,
    /// Sent on to the address that the provider sends people back to.
    pub sent_on: bool,
}

#[derive(Clone)]
pub struct PendingGhDeviceFlow {
    pub flow_id: String,
    pub binding_hash: String,
    pub client_id: String,
    pub device_code: String,
    pub interval: u64,
    pub mode: String, // sign_in | link | invite
    pub actor_user_id: Option<String>,
    pub invite_token: Option<String>,
    pub expires_at: i64,
}

impl AuthRuntimeState {
    pub fn new(sqlcipher_active: bool, nats_encrypted: bool) -> Self {
        let setup_code = std::env::var("SKEIN_SETUP_CODE")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(generate_setup_code);
        Self {
            setup_code,
            setup_session: RwLock::new(None),
            oauth_flows: RwLock::new(HashMap::new()),
            gh_device_flows: RwLock::new(HashMap::new()),
            sqlcipher_active: RwLock::new(sqlcipher_active),
            nats_encrypted: RwLock::new(nats_encrypted),
            move_progress: RwLock::new(EncryptionMoveProgress {
                state: "idle".to_string(),
                done: 0,
                total: 0,
            }),
        }
    }
}

// =========================================================================
// Cookie, Origin & Session Helpers
// =========================================================================

/// Set by the Hub itself on a request for which it sets its cookies with the HTTPS names. Never taken from a caller.
pub const COOKIES_FOR_HTTPS: &str = "x-skein-cookies-for-https";

/// Over HTTPS the Hub only sets the `__Host-` name, which no neighbouring address can plant. So only that one counts.
pub fn read_cookie(headers: &HeaderMap, https_name: &str, http_name: &str) -> Option<String> {
    let over_https = headers.contains_key(COOKIES_FOR_HTTPS)
        || headers.get("x-forwarded-proto").is_some_and(|p| p.as_bytes().trim_ascii().eq_ignore_ascii_case(b"https"));
    cookie_named(headers, https_name).or_else(|| if over_https { None } else { cookie_named(headers, http_name) })
}

fn cookie_named(headers: &HeaderMap, name: &str) -> Option<String> {
    for hdr in headers.get_all(header::COOKIE) {
        let Ok(raw) = hdr.to_str() else { continue };
        for part in raw.split(';') {
            let Some((k, v)) = part.trim().split_once('=') else {
                continue;
            };
            if k.trim() == name {
                let val = v.trim();
                if !val.is_empty() {
                    return Some(val.to_string());
                }
            }
        }
    }
    None
}

pub fn read_session_cookie(headers: &HeaderMap) -> Option<String> {
    read_cookie(headers, SESSION_COOKIE_HTTPS, SESSION_COOKIE_HTTP)
}

fn build_set_cookie(https: bool, https_name: &str, http_name: &str, val: &str, max_age: i64) -> HeaderValue {
    let name = if https { https_name } else { http_name };
    let secure = if https { "; Secure" } else { "" };
    let raw = format!("{name}={val}; HttpOnly; SameSite=Lax; Path=/; Max-Age={max_age}{secure}");
    HeaderValue::from_str(&raw).expect("ASCII cookie value")
}

/// Anybody can begin a sign-in, so the list of begun ones has an end. A few megabytes, and far more than somebody can
/// begin in the half minute in which a person signs in: with a short list they would push that person out.
pub const OPEN_SIGN_INS: usize = 10_000;

/// Forgets the sign-ins that nobody finished in time. When the list is full, the one nearest its end goes.
fn make_room<T>(flows: &mut HashMap<String, T>, ends: impl Fn(&T) -> i64) {
    let now = Utc::now().timestamp();
    flows.retain(|_, f| ends(f) >= now);
    while flows.len() >= OPEN_SIGN_INS {
        let Some(first) = flows.iter().min_by_key(|(_, f)| ends(f)).map(|(id, _)| id.clone()) else { break };
        flows.remove(&first);
    }
}

/// Notes a sign-in that begins.
fn remember_flow(state: &HubState, id: &str, flow: PendingOAuthFlow) {
    let mut flows = state.auth.oauth_flows.write().unwrap();
    make_room(&mut flows, |f| f.expires_at);
    flows.insert(id.to_string(), flow);
}

/// The cookie that tells one browser from another while it is at a provider. All its tabs share it.
fn oauth_browser(headers: &HeaderMap) -> Option<String> {
    read_cookie(headers, OAUTH_COOKIE_HTTPS, OAUTH_COOKIE_HTTP)
        .filter(|t| t.len() == 43 && t.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_'))
}

fn build_clear_cookie(https: bool, https_name: &str, http_name: &str) -> HeaderValue {
    build_set_cookie(https, https_name, http_name, "", 0)
}

fn is_https_req(headers: &HeaderMap, caller: Option<&CallerInfo>, state: &HubState) -> bool {
    if let Some(c) = caller {
        if c.is_https {
            return true;
        }
    }
    let pub_url = state
        .access_shield
        .policy
        .read()
        .unwrap()
        .public_url
        .to_ascii_lowercase();
    if pub_url.starts_with("https://") {
        return true;
    }
    headers
        .get("x-forwarded-proto")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|p| p.trim().eq_ignore_ascii_case("https"))
}

/// Validates `Origin` (or `Referer` origin fallback) against the Hub's host/origin on cookie-authenticated
/// state-changing requests and WebSocket upgrades, preventing cross-subdomain & CSRF attacks.
pub fn verify_same_origin(headers: &HeaderMap, state: &HubState) -> Result<(), ApiErr> {
    let origin_raw = headers
        .get(header::ORIGIN)
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let candidate = match origin_raw {
        Some(o) => Some(o.to_string()),
        None => headers
            .get(header::REFERER)
            .and_then(|v| v.to_str().ok())
            .and_then(|r| reqwest::Url::parse(r).ok())
            .map(|u| u.origin().ascii_serialization()),
    };

    let Some(cand) = candidate else {
        // Non-browser API clients without Origin/Referer shouldn't authenticate with cookies on mutations
        // unless they send a matching Origin header. Reject explicit `Origin: null` and missing Origin on cookie mutations!
        return Err(api_err(
            StatusCode::FORBIDDEN,
            "ERR:ORIGIN_MISMATCH",
            "missing Origin header on cookie-authenticated request",
        ));
    };
    if cand == "null" {
        return Err(api_err(
            StatusCode::FORBIDDEN,
            "ERR:ORIGIN_MISMATCH",
            "Origin 'null' is not allowed",
        ));
    }
    let Ok(cand_url) = reqwest::Url::parse(&cand) else {
        return Err(api_err(
            StatusCode::FORBIDDEN,
            "ERR:ORIGIN_MISMATCH",
            "malformed Origin header",
        ));
    };
    let cand_origin = cand_url.origin().ascii_serialization().to_ascii_lowercase();

    // Allowed origins: Host header (http/https matching request) AND configured `public_url`
    let mut allowed: Vec<String> = Vec::new();
    let pub_url = state.access_shield.policy.read().unwrap().public_url.clone();
    if let Ok(u) = reqwest::Url::parse(&pub_url) {
        allowed.push(u.origin().ascii_serialization().to_ascii_lowercase());
    }
    if let Some(host) = headers
        .get("x-forwarded-host")
        .or_else(|| headers.get(header::HOST))
        .and_then(|v| v.to_str().ok())
    {
        let host_clean = host.trim().to_ascii_lowercase();
        let proto = headers
            .get("x-forwarded-proto")
            .and_then(|v| v.to_str().ok())
            .map(|p| p.trim().to_ascii_lowercase())
            .unwrap_or_else(|| "http".to_string());
        if let Ok(u) = reqwest::Url::parse(&format!("{proto}://{host_clean}")) {
            allowed.push(u.origin().ascii_serialization().to_ascii_lowercase());
        }
    }

    if allowed.iter().any(|a| a == &cand_origin) {
        Ok(())
    } else {
        Err(api_err(
            StatusCode::FORBIDDEN,
            "ERR:ORIGIN_MISMATCH",
            format!("Origin '{cand_origin}' does not match this Skein"),
        ))
    }
}

pub fn authenticate_session_cookie(
    state: &HubState,
    headers: &HeaderMap,
    method: &Method,
    is_websocket: bool,
) -> Result<Option<(UserSummary, String)>, ApiErr> {
    let Some(raw) = read_session_cookie(headers) else {
        return Ok(None);
    };
    let is_mutation = !matches!(*method, Method::GET | Method::HEAD | Method::OPTIONS);
    if is_mutation || is_websocket {
        verify_same_origin(headers, state)?;
    }
    let res = state.db.authenticate_web_session(&raw).map_err(err_500)?;
    Ok(res)
}

fn require_signed_in_user(
    state: &HubState,
    headers: &HeaderMap,
    method: &Method,
) -> Result<(UserSummary, String), ApiErr> {
    if let Some(pair) = authenticate_session_cookie(state, headers, method, false)? {
        return Ok(pair);
    }
    Err(api_err(
        StatusCode::UNAUTHORIZED,
        "ERR:AUTH_REQUIRED",
        "sign in required",
    ))
}

pub(crate) fn require_owner_session_or_admin(
    state: &HubState,
    headers: &HeaderMap,
    method: &Method,
    path: &str,
    body: &[u8],
) -> Result<(IdentityContext, Option<UserSummary>), ApiErr> {
    if let Some((user, _)) = authenticate_session_cookie(state, headers, method, false)? {
        if user.role != "owner" && user.role != "backup" {
            return Err(api_err(
                StatusCode::FORBIDDEN,
                "ERR:OWNER_REQUIRED",
                "owner permission required",
            ));
        }
        let ctx = user_to_identity_context(&user, vec!["*".to_string()]);
        return Ok((ctx, Some(user)));
    }
    let ctx = authorize(state, headers, method, path, body, None, true)?;
    Ok((ctx, None))
}

pub fn user_to_identity_context(user: &UserSummary, allowed_projects: Vec<String>) -> IdentityContext {
    let is_admin = user.role == "owner" || user.role == "backup";
    IdentityContext {
        user_id: format!("user:{}", user.id),
        device_id: None,
        device_fp: format!("web:{}", user.role),
        key_fp: user.id.clone(),
        agent_runtime: "web".to_string(),
        allowed_projects,
        max_tier: WireTier::T3,
        allow_t3: is_admin,
        is_admin,
    }
}

fn device_label_from_headers(headers: &HeaderMap) -> String {
    let ua = headers
        .get(header::USER_AGENT)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("Browser");
    let browser = if ua.contains("Edg/") {
        "Edge"
    } else if ua.contains("Chrome/") {
        "Chrome"
    } else if ua.contains("Firefox/") {
        "Firefox"
    } else if ua.contains("Safari/") {
        "Safari"
    } else {
        "Browser"
    };
    let os = if ua.contains("Mac OS") || ua.contains("Macintosh") {
        "macOS"
    } else if ua.contains("Windows") {
        "Windows"
    } else if ua.contains("Linux") {
        "Linux"
    } else if ua.contains("iPhone") || ua.contains("iPad") {
        "iOS"
    } else if ua.contains("Android") {
        "Android"
    } else {
        "Unknown OS"
    };
    format!("{browser} on {os}")
}

fn safe_return_to(raw: Option<&str>) -> String {
    let Some(r) = raw.map(str::trim) else {
        return "/".to_string();
    };
    // Browsers drop tabs and line breaks, so `/<tab>/other.site` would leave the Hub.
    if r.starts_with('/') && !r.starts_with("//") && !r.contains('\\') && !r.contains(char::is_control) {
        r.to_string()
    } else {
        "/".to_string()
    }
}

fn effective_base_url(headers: &HeaderMap, state: &HubState) -> String {
    crate::guest::public_base(headers, state)
}

pub fn build_auth_state_info(state: &HubState, is_signed_in: bool) -> AuthStateInfo {
    let has_owner = state.db.has_owner_user().unwrap_or(false);
    let public_hub = state.access_shield.is_public_hub();
    let state_str = if !has_owner {
        "setup"
    } else if is_signed_in {
        "signed_in"
    } else {
        "signed_out"
    };
    let mut providers = Vec::new();
    for (id, name) in [
        ("github", "GitHub"),
        ("google", "Google"),
        ("microsoft", "Microsoft"),
    ] {
        if let Ok(Some(p)) = state.db.get_auth_provider(id) {
            if p.enabled && !p.client_id.trim().is_empty() {
                let mode = if id == "github" && !public_hub && p.secret_enc.trim().is_empty() {
                    "device"
                } else {
                    "oauth"
                };
                providers.push(AuthProviderPublic {
                    id: id.to_string(),
                    name: name.to_string(),
                    mode: mode.to_string(),
                });
            }
        }
    }
    AuthStateInfo {
        state: state_str.to_string(),
        password: true,
        public_hub,
        providers,
        connect_page: true,
    }
}

// =========================================================================
// Router Registration
// =========================================================================

pub fn auth_router() -> Router<Arc<HubState>> {
    Router::new()
        // Wave 1: Setup & Password/Backup Sign-In
        .route("/api/v1/setup/claim", post(setup_claim))
        .route("/api/v1/setup/secrets", post(setup_secrets))
        .route("/api/v1/setup/finish", post(setup_finish))
        .route("/api/v1/setup/computer-done", post(setup_computer_done))
        .route("/api/v1/auth/password", post(auth_password))
        .route("/api/v1/auth/backup", post(auth_backup))
        .route("/api/v1/auth/sign-out", post(auth_sign_out))
        // Wave 2: OAuth Providers & Local-Only GitHub Device Flow
        .route("/api/v1/auth/github/device", post(github_device_start))
        .route("/api/v1/auth/github/device/{flow_id}", post(github_device_poll))
        .route("/api/v1/auth/{provider}/start", get(oauth_start))
        .route("/api/v1/auth/{provider}/callback", get(oauth_callback))
        // My Account (`/api/v1/me`)
        .route("/api/v1/me", get(get_me).patch(patch_me))
        .route("/api/v1/me/password", post(change_my_password))
        .route("/api/v1/me/identities/{provider}", delete(unlink_my_identity))
        .route(
            "/api/v1/me/sessions",
            get(list_my_sessions).delete(revoke_other_my_sessions),
        )
        .route("/api/v1/me/sessions/{id}", delete(revoke_one_my_session))
        // Sign-In Providers Settings (Owner only)
        .route("/api/v1/settings/sign-in", get(get_sign_in_settings))
        .route("/api/v1/settings/sign-in/{id}", put(put_sign_in_provider))
        .route("/api/v1/settings/sign-in/{id}/test", post(test_sign_in_provider))
        // People & Invites Accept
        .route("/api/v1/people", get(list_people))
        .route("/api/v1/people/{id}", axum::routing::patch(patch_person).delete(delete_person))
        .route("/api/v1/invites/accept", post(accept_invite_password))
        .route("/api/v1/invites/accept/oauth", post(accept_invite_oauth))
        // Computers (`skein login <hub> <CODE>`)
        .route("/api/v1/computers/code", post(create_computer_code))
        .route("/api/v1/computers/connect", post(connect_computer))
        .route("/api/v1/computers", get(list_computers))
        .route("/api/v1/computers/{id}", delete(delete_computer))
        .route("/api/v1/runners/{runner_id}/agents", put(switch_agents))
        // Encryption Settings, Export & 64 GB Storage Summary
        .route("/api/v1/settings/encryption", get(get_encryption_settings))
        .route(
            "/api/v1/settings/encryption/recovery-key",
            post(rotate_recovery_key),
        )
        .route(
            "/api/v1/settings/encryption/remove-plaintext",
            post(remove_plaintext_backup),
        )
        .route("/api/v1/export", get(export_all_user_data))
        .route("/api/v1/projects/{project}/export", get(export_one_project))
        .route("/api/v1/storage/summary", get(get_storage_summary))
        .route("/api/v1/storage/purge-overflow", post(purge_storage_overflow))
        // Fragment invite join landing page (`/join` without path param)
        .route("/join", get(crate::guest::join_page))
}

// =========================================================================
// Wave 1 Handlers: Setup Flow
// =========================================================================

#[derive(Deserialize)]
struct SetupClaimRequest {
    code: String,
}

async fn setup_claim(
    State(state): State<Arc<HubState>>,
    headers: HeaderMap,
    caller: Option<Extension<CallerInfo>>,
    Json(req): Json<SetupClaimRequest>,
) -> Result<Response, ApiErr> {
    if state.db.has_owner_user().map_err(err_500)? {
        return Err(api_err(
            StatusCode::CONFLICT,
            "ERR:ALREADY_SET_UP",
            "this Skein is set up already",
        ));
    }
    let caller = caller.map(|c| c.0).unwrap_or_default();
    if let Some(retry) = state.access_shield.remaining_auto_ban(caller.ip) {
        return Ok((
            StatusCode::TOO_MANY_REQUESTS,
            Json(json!({"code": "ERR:RATE_LIMITED", "error": "too many invalid setup attempts", "retry_after": retry})),
        )
            .into_response());
    }

    let provided = normalize_code(&req.code);
    let expected = normalize_code(&state.auth.setup_code);
    if provided.is_empty() || !constant_time_eq(provided.as_bytes(), expected.as_bytes()) {
        if let Some(retry) = state.access_shield.record_auth_failure(caller.ip) {
            return Ok((
                StatusCode::TOO_MANY_REQUESTS,
                Json(json!({"code": "ERR:RATE_LIMITED", "error": "too many invalid setup attempts", "retry_after": retry})),
            )
                .into_response());
        }
        return Err(api_err(
            StatusCode::UNAUTHORIZED,
            "ERR:CODE_INVALID",
            "setup code did not match. Copy it again from where Skein printed it",
        ));
    }

    state.access_shield.clear_auto_ban(&caller.ip.to_string());
    let (raw_token, token_hash) = generate_session_token();
    let expires_at = Utc::now().timestamp() + SETUP_COOKIE_TTL_SECS;
    *state.auth.setup_session.write().unwrap() = Some(SetupSession {
        token_hash,
        expires_at,
        backup_password: None,
        recovery_key: None,
    });

    let https = is_https_req(&headers, Some(&caller), &state);
    let cookie = build_set_cookie(
        https,
        SETUP_COOKIE_HTTPS,
        SETUP_COOKIE_HTTP,
        &raw_token,
        SETUP_COOKIE_TTL_SECS,
    );
    let mut resp = Json(json!({ "ok": true, "expires_in": SETUP_COOKIE_TTL_SECS })).into_response();
    resp.headers_mut().append(header::SET_COOKIE, cookie);
    Ok(resp)
}

pub(crate) fn require_valid_setup_cookie(state: &HubState, headers: &HeaderMap) -> Result<(), ApiErr> {
    if state.db.has_owner_user().map_err(err_500)? {
        return Err(api_err(
            StatusCode::CONFLICT,
            "ERR:ALREADY_SET_UP",
            "this Skein is set up already",
        ));
    }
    verify_same_origin(headers, state)?;
    let Some(raw) = read_cookie(headers, SETUP_COOKIE_HTTPS, SETUP_COOKIE_HTTP) else {
        return Err(api_err(
            StatusCode::UNAUTHORIZED,
            "ERR:AUTH_REQUIRED",
            "setup session required; claim the setup code first",
        ));
    };
    let hash = sha256_hex(raw.as_bytes());
    let now = Utc::now().timestamp();
    let guard = state.auth.setup_session.read().unwrap();
    match guard.as_ref() {
        Some(sess) if sess.expires_at >= now && constant_time_eq(sess.token_hash.as_bytes(), hash.as_bytes()) => {
            Ok(())
        }
        _ => Err(api_err(
            StatusCode::UNAUTHORIZED,
            "ERR:SESSION_EXPIRED",
            "setup session expired; enter the setup code again",
        )),
    }
}

/// Keeps the setup open for longer than the usual 15 minutes, for a large backup.
pub(crate) fn extend_setup(state: &HubState, headers: &HeaderMap, caller: &CallerInfo, secs: i64) -> Option<HeaderValue> {
    let raw = read_cookie(headers, SETUP_COOKIE_HTTPS, SETUP_COOKIE_HTTP)?;
    state.auth.setup_session.write().unwrap().as_mut()?.expires_at = Utc::now().timestamp() + secs;
    let https = is_https_req(headers, Some(caller), state);
    Some(build_set_cookie(https, SETUP_COOKIE_HTTPS, SETUP_COOKIE_HTTP, &raw, secs))
}

async fn setup_secrets(
    State(state): State<Arc<HubState>>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiErr> {
    require_valid_setup_cookie(&state, &headers)?;
    let backup_password = generate_backup_password();
    let recovery_key = generate_recovery_key();
    {
        let mut guard = state.auth.setup_session.write().unwrap();
        if let Some(sess) = guard.as_mut() {
            sess.backup_password = Some(backup_password.clone());
            sess.recovery_key = Some(recovery_key.clone());
        }
    }
    Ok(Json(json!({
        "backup_password": backup_password,
        "recovery_key": recovery_key
    })))
}

#[derive(Deserialize)]
struct SetupFinishRequest {
    recovery_key_end: String,
    name: String,
    password: String,
}

async fn setup_finish(
    State(state): State<Arc<HubState>>,
    headers: HeaderMap,
    caller: Option<Extension<CallerInfo>>,
    Json(req): Json<SetupFinishRequest>,
) -> Result<Response, ApiErr> {
    require_valid_setup_cookie(&state, &headers)?;
    let name = req.name.trim();
    if name.is_empty() || name.chars().count() > 64 {
        return Err(api_err(
            StatusCode::BAD_REQUEST,
            "ERR:BAD_REQUEST",
            "name must be between 1 and 64 characters",
        ));
    }
    if req.password.len() < MIN_PASSWORD_LEN || req.password.len() > MAX_PASSWORD_LEN {
        return Err(api_err(
            StatusCode::BAD_REQUEST,
            "ERR:BAD_REQUEST",
            format!("password must be between {MIN_PASSWORD_LEN} and {MAX_PASSWORD_LEN} characters"),
        ));
    }

    let (backup_pw, recovery_key) = {
        let guard = state.auth.setup_session.read().unwrap();
        let sess = guard.as_ref().ok_or_else(|| {
            api_err(StatusCode::UNAUTHORIZED, "ERR:SESSION_EXPIRED", "setup session expired")
        })?;
        match (&sess.backup_password, &sess.recovery_key) {
            (Some(b), Some(r)) => (b.clone(), r.clone()),
            _ => {
                return Err(api_err(
                    StatusCode::BAD_REQUEST,
                    "ERR:BAD_REQUEST",
                    "generate backup password and recovery key via POST /api/v1/setup/secrets first",
                ));
            }
        }
    };

    let expected_end = recovery_key_last6(&recovery_key);
    let provided_end = normalize_code(&req.recovery_key_end);
    if provided_end.len() != 6 || !constant_time_eq(provided_end.as_bytes(), expected_end.as_bytes()) {
        return Err(api_err(
            StatusCode::BAD_REQUEST,
            "ERR:RECOVERY_KEY_MISMATCH",
            "last 6 characters of recovery key did not match",
        ));
    }

    // Wrap master_key with recovery_key KEK (envelope wrapping so future rotation never re-encrypts DB!)
    write_recovery_wrap(&state.data_dir, &state.master_key, &recovery_key).map_err(err_500)?;

    let owner_hash = hash_password(&req.password).map_err(err_500)?;
    let backup_hash = hash_password(&backup_pw).map_err(err_500)?;
    let user = state
        .db
        .create_owner_and_backup_users(name, &owner_hash, &backup_hash)
        .map_err(|e| {
            if e.to_string().contains("ERR:ALREADY_SET_UP") {
                api_err(StatusCode::CONFLICT, "ERR:ALREADY_SET_UP", "already set up")
            } else {
                name_err(e)
            }
        })?;

    // Whoever named another model in the environment or the config file has chosen already.
    let undecided = state.config.read().unwrap().memory.provider == "ollama";
    state
        .db
        .update_saved_settings(|s| {
            s.choose_memory = undecided;
            s.choose_computer = true;
        })
        .map_err(err_500)?;
    setup_done(&state, &headers, caller.map(|c| c.0).unwrap_or_default(), user, "auth.setup_finish", json!({})).await
}

/// Ends the setup and signs the owner in. `more` goes into the answer next to the user.
pub(crate) async fn setup_done(
    state: &HubState,
    headers: &HeaderMap,
    caller: CallerInfo,
    user: UserSummary,
    action: &str,
    mut more: Value,
) -> Result<Response, ApiErr> {
    // Clear ephemeral setup session & switch Hub out of legacy `open` mode into `strict`!
    *state.auth.setup_session.write().unwrap() = None;
    {
        let mut cfg = state.config.write().unwrap();
        cfg.security.mode = SecurityMode::Strict;
    }

    let device = device_label_from_headers(headers);
    let (_sid, raw_session) = state
        .db
        .create_web_session(&user.id, &device, &caller.ip.to_string())
        .map_err(err_500)?;
    let ctx = user_to_identity_context(&user, vec!["*".to_string()]);
    state
        .audit(
            &ctx,
            &user.name,
            &caller.ip.to_string(),
            "https",
            action,
            "global",
            b"",
            0,
        )
        .await;

    let https = is_https_req(headers, Some(&caller), state);
    more["user"] = json!(user);
    let mut resp = Json(more).into_response();
    resp.headers_mut().append(
        header::SET_COOKIE,
        build_clear_cookie(https, SETUP_COOKIE_HTTPS, SETUP_COOKIE_HTTP),
    );
    resp.headers_mut().append(
        header::SET_COOKIE,
        build_set_cookie(
            https,
            SESSION_COOKIE_HTTPS,
            SESSION_COOKIE_HTTP,
            &raw_session,
            30 * 86_400,
        ),
    );
    Ok(resp)
}

// =========================================================================
// Wave 1 Handlers: Password, Backup Admin & Sign-Out
// =========================================================================

#[derive(Deserialize)]
struct PasswordSignInRequest {
    name: String,
    password: String,
}

async fn auth_password(
    State(state): State<Arc<HubState>>,
    headers: HeaderMap,
    caller: Option<Extension<CallerInfo>>,
    Json(req): Json<PasswordSignInRequest>,
) -> Result<Response, ApiErr> {
    let caller = caller.map(|c| c.0).unwrap_or_default();
    if let Some(retry) = state.access_shield.remaining_auto_ban(caller.ip) {
        return Ok((
            StatusCode::TOO_MANY_REQUESTS,
            Json(json!({"code": "ERR:RATE_LIMITED", "error": "too many failed sign-in attempts", "retry_after": retry})),
        )
            .into_response());
    }

    let found = state.db.find_user_by_name_ci(&req.name).map_err(err_500)?;
    let ok = verify_password_or_dummy(
        &req.password,
        found.as_ref().map(|u| u.password_hash.as_str()),
    );
    if !ok {
        if let Some(retry) = state.access_shield.record_auth_failure(caller.ip) {
            return Ok((
                StatusCode::TOO_MANY_REQUESTS,
                Json(json!({"code": "ERR:RATE_LIMITED", "error": "too many failed sign-in attempts", "retry_after": retry})),
            )
                .into_response());
        }
        return Err(api_err(
            StatusCode::UNAUTHORIZED,
            "ERR:INVALID_CREDENTIALS",
            "invalid name or password",
        ));
    }

    state.access_shield.clear_auto_ban(&caller.ip.to_string());
    let rec = found.expect("verified user");
    let user = state
        .db
        .get_user_summary(&rec.id)
        .map_err(err_500)?
        .ok_or_else(|| api_err(StatusCode::UNAUTHORIZED, "ERR:INVALID_CREDENTIALS", "invalid name or password"))?;
    issue_session_response(&state, &headers, &caller, &user, "auth.password").await
}

#[derive(Deserialize)]
struct BackupSignInRequest {
    password: String,
}

async fn auth_backup(
    State(state): State<Arc<HubState>>,
    headers: HeaderMap,
    caller: Option<Extension<CallerInfo>>,
    Json(req): Json<BackupSignInRequest>,
) -> Result<Response, ApiErr> {
    let caller = caller.map(|c| c.0).unwrap_or_default();
    let backup_local_only = state.access_shield.policy.read().unwrap().backup_local_only;
    if backup_local_only && !caller.is_local {
        return Err(api_err(
            StatusCode::FORBIDDEN,
            "ERR:BACKUP_LOCAL_ONLY",
            "backup admin sign-in is restricted to the local network or Tailscale",
        ));
    }
    if let Some(retry) = state.access_shield.remaining_auto_ban(caller.ip) {
        return Ok((
            StatusCode::TOO_MANY_REQUESTS,
            Json(json!({"code": "ERR:RATE_LIMITED", "error": "too many failed sign-in attempts", "retry_after": retry})),
        )
            .into_response());
    }

    let found = state.db.find_backup_user().map_err(err_500)?;
    let ok = verify_password_or_dummy(
        &req.password,
        found.as_ref().map(|u| u.password_hash.as_str()),
    );
    if !ok {
        if let Some(retry) = state.access_shield.record_auth_failure(caller.ip) {
            return Ok((
                StatusCode::TOO_MANY_REQUESTS,
                Json(json!({"code": "ERR:RATE_LIMITED", "error": "too many failed sign-in attempts", "retry_after": retry})),
            )
                .into_response());
        }
        return Err(api_err(
            StatusCode::UNAUTHORIZED,
            "ERR:INVALID_CREDENTIALS",
            "invalid backup password",
        ));
    }

    state.access_shield.clear_auto_ban(&caller.ip.to_string());
    let rec = found.expect("backup user");
    let user = state
        .db
        .get_user_summary(&rec.id)
        .map_err(err_500)?
        .ok_or_else(|| api_err(StatusCode::UNAUTHORIZED, "ERR:INVALID_CREDENTIALS", "invalid backup password"))?;
    issue_session_response(&state, &headers, &caller, &user, "auth.backup").await
}

async fn issue_session_response(
    state: &HubState,
    headers: &HeaderMap,
    caller: &CallerInfo,
    user: &UserSummary,
    audit_action: &str,
) -> Result<Response, ApiErr> {
    let device = device_label_from_headers(headers);
    let (_sid, raw_session) = state
        .db
        .create_web_session(&user.id, &device, &caller.ip.to_string())
        .map_err(err_500)?;
    let ctx = user_to_identity_context(user, vec!["*".to_string()]);
    state
        .audit(
            &ctx,
            &user.name,
            &caller.ip.to_string(),
            "https",
            audit_action,
            "global",
            b"",
            0,
        )
        .await;
    let https = is_https_req(headers, Some(caller), state);
    let mut resp = Json(json!({ "user": user })).into_response();
    resp.headers_mut().append(
        header::SET_COOKIE,
        build_set_cookie(
            https,
            SESSION_COOKIE_HTTPS,
            SESSION_COOKIE_HTTP,
            &raw_session,
            30 * 86_400,
        ),
    );
    Ok(resp)
}

/// Every live connection looks up its rights on each event, so any event closes the ended ones.
fn sessions_ended(state: &HubState) {
    state.emit_event("sessions_updated", "global", json!({}));
}

/// `409 ERR:NAME_TAKEN` for a name someone else has, `500` for the rest.
fn name_err(e: anyhow::Error) -> ApiErr {
    if e.to_string().contains("ERR:NAME_TAKEN") {
        return api_err(StatusCode::CONFLICT, "ERR:NAME_TAKEN", "that name is already in use on this Skein");
    }
    err_500(e)
}

/// Adds the invite's project to an account and remembers which invite it was.
fn join_project(state: &HubState, inv: &skein_core::types::InviteRecord, user_id: &str) -> anyhow::Result<()> {
    state.db.join_project_from_invite(
        &inv.id,
        &inv.project,
        user_id,
        &inv.scopes,
        &inv.created_by,
        &inv.created_at,
    )?;
    state.emit_event("people_updated", "global", json!({}));
    Ok(())
}

fn lookup_active_invite(state: &HubState, token: &str) -> Result<skein_core::types::InviteRecord, ApiErr> {
    let (code, msg) = match state.db.lookup_active_invite_by_token(token).map_err(err_500)? {
        skein_core::types::InviteAuthResult::Valid(rec) => return Ok(*rec),
        skein_core::types::InviteAuthResult::Expired => ("ERR:INVITE_EXPIRED", "this invite key has expired"),
        skein_core::types::InviteAuthResult::MaxUsesExceeded => ("ERR:INVITE_MAX_USES", "this invite key has no uses left"),
        skein_core::types::InviteAuthResult::Revoked | skein_core::types::InviteAuthResult::Invalid => {
            ("ERR:INVITE_INVALID", "this invite key is invalid or was revoked")
        }
    };
    Err(api_err(StatusCode::UNAUTHORIZED, code, msg))
}

/// Applies an invite to an existing account without counting a duplicate acceptance as another use.
/// Owners already have access to every project, so opening even a used-up link succeeds without
/// consuming a use or counting as a failed sign-in; the same holds for a member who already joined
/// with this link.
fn accept_invite_for_existing_user(
    state: &HubState,
    token: &str,
    user_id: &str,
    role: &str,
    on_fail: impl Fn(),
) -> Result<skein_core::types::InviteRecord, ApiErr> {
    let inv = lookup_active_invite(state, token).inspect_err(|_| on_fail())?;
    if role != "member" {
        return Ok(inv);
    }
    let inv = if state.db.has_used_invite(&inv.id, user_id).map_err(err_500)? {
        inv
    } else {
        crate::guest::authenticate(state, token, true).inspect_err(|_| on_fail())?
    };
    join_project(state, &inv, user_id).map_err(err_500)?;
    Ok(inv)
}

async fn auth_sign_out(
    State(state): State<Arc<HubState>>,
    headers: HeaderMap,
    caller: Option<Extension<CallerInfo>>,
) -> Result<Response, ApiErr> {
    if let Some((_user, sid)) = authenticate_session_cookie(&state, &headers, &Method::POST, false)? {
        let _ = state.db.revoke_web_session(&sid);
        sessions_ended(&state);
    }
    let caller = caller.map(|c| c.0).unwrap_or_default();
    let https = is_https_req(&headers, Some(&caller), &state);
    let mut resp = StatusCode::NO_CONTENT.into_response();
    resp.headers_mut().append(
        header::SET_COOKIE,
        build_clear_cookie(https, SESSION_COOKIE_HTTPS, SESSION_COOKIE_HTTP),
    );
    Ok(resp)
}

// =========================================================================
// Wave 1 & 2: My Account (`/api/v1/me*`)
// =========================================================================

async fn get_me(
    State(state): State<Arc<HubState>>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiErr> {
    let (user, _sid) = require_signed_in_user(&state, &headers, &Method::GET)?;
    let saved = state.db.saved_settings();
    let owner = user.role == "owner";
    Ok(Json(json!({
        "user": user,
        "choose_memory": owner && saved.choose_memory,
        "choose_computer": owner && saved.choose_computer
    })))
}

/// The last step of the setup is done or skipped.
async fn setup_computer_done(State(state): State<Arc<HubState>>, headers: HeaderMap) -> Result<StatusCode, ApiErr> {
    require_owner_session_or_admin(&state, &headers, &Method::POST, "/api/v1/setup/computer-done", b"")?;
    state.db.update_saved_settings(|s| s.choose_computer = false).map_err(err_500)?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
struct PatchMeRequest {
    name: String,
}

async fn patch_me(
    State(state): State<Arc<HubState>>,
    headers: HeaderMap,
    Json(req): Json<PatchMeRequest>,
) -> Result<Json<Value>, ApiErr> {
    let (user, _sid) = require_signed_in_user(&state, &headers, &Method::PATCH)?;
    let name = req.name.trim();
    if name.is_empty() || name.chars().count() > 64 {
        return Err(api_err(
            StatusCode::BAD_REQUEST,
            "ERR:BAD_REQUEST",
            "name must be between 1 and 64 characters",
        ));
    }
    let updated = state
        .db
        .update_user_name(&user.id, name)
        .map_err(name_err)?
        .ok_or_else(|| api_err(StatusCode::NOT_FOUND, "ERR:NOT_FOUND", "user not found"))?;
    Ok(Json(json!({ "user": updated })))
}

#[derive(Deserialize)]
struct ChangePasswordRequest {
    #[serde(default)]
    current: String,
    new: String,
}

async fn change_my_password(
    State(state): State<Arc<HubState>>,
    headers: HeaderMap,
    Json(req): Json<ChangePasswordRequest>,
) -> Result<StatusCode, ApiErr> {
    let (user, sid) = require_signed_in_user(&state, &headers, &Method::POST)?;
    if req.new.len() < MIN_PASSWORD_LEN || req.new.len() > MAX_PASSWORD_LEN {
        return Err(api_err(
            StatusCode::BAD_REQUEST,
            "ERR:BAD_REQUEST",
            format!("new password must be between {MIN_PASSWORD_LEN} and {MAX_PASSWORD_LEN} characters"),
        ));
    }
    let rec = state
        .db
        .get_user_record(&user.id)
        .map_err(err_500)?
        .ok_or_else(|| api_err(StatusCode::NOT_FOUND, "ERR:NOT_FOUND", "user not found"))?;
    if !rec.password_hash.trim().is_empty() && !verify_password(&req.current, &rec.password_hash) {
        return Err(api_err(
            StatusCode::UNAUTHORIZED,
            "ERR:INVALID_CREDENTIALS",
            "current password did not match",
        ));
    }
    let new_hash = hash_password(&req.new).map_err(err_500)?;
    state
        .db
        .update_user_password(&user.id, &new_hash)
        .map_err(err_500)?;
    // Whoever changes it because somebody else is signed in wants that person out.
    state.db.revoke_other_user_sessions(&user.id, &sid).map_err(err_500)?;
    sessions_ended(&state);
    Ok(StatusCode::NO_CONTENT)
}

async fn unlink_my_identity(
    State(state): State<Arc<HubState>>,
    Path(provider): Path<String>,
    headers: HeaderMap,
) -> Result<StatusCode, ApiErr> {
    let (user, _sid) = require_signed_in_user(&state, &headers, &Method::DELETE)?;
    match state
        .db
        .unlink_user_identity(&user.id, &provider)
        .map_err(err_500)?
    {
        Ok(true) => Ok(StatusCode::NO_CONTENT),
        Ok(false) => Err(api_err(
            StatusCode::NOT_FOUND,
            "ERR:NOT_FOUND",
            "provider is not linked to your account",
        )),
        Err("ERR:LAST_SIGN_IN") => Err(api_err(
            StatusCode::CONFLICT,
            "ERR:LAST_SIGN_IN",
            "cannot remove your only remaining sign-in method; set a password or link another provider first",
        )),
        Err(other) => Err(api_err(StatusCode::CONFLICT, other, other)),
    }
}

async fn list_my_sessions(
    State(state): State<Arc<HubState>>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiErr> {
    let (user, sid) = require_signed_in_user(&state, &headers, &Method::GET)?;
    let sessions = state.db.list_user_sessions(&user.id, &sid).map_err(err_500)?;
    Ok(Json(json!({ "sessions": sessions })))
}

async fn revoke_one_my_session(
    State(state): State<Arc<HubState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Result<StatusCode, ApiErr> {
    let (user, _sid) = require_signed_in_user(&state, &headers, &Method::DELETE)?;
    let removed = state
        .db
        .revoke_user_session(&user.id, &id)
        .map_err(err_500)?;
    if !removed {
        return Err(api_err(StatusCode::NOT_FOUND, "ERR:NOT_FOUND", "session not found"));
    }
    sessions_ended(&state);
    Ok(StatusCode::NO_CONTENT)
}

async fn revoke_other_my_sessions(
    State(state): State<Arc<HubState>>,
    headers: HeaderMap,
) -> Result<StatusCode, ApiErr> {
    let (user, sid) = require_signed_in_user(&state, &headers, &Method::DELETE)?;
    state
        .db
        .revoke_other_user_sessions(&user.id, &sid)
        .map_err(err_500)?;
    sessions_ended(&state);
    Ok(StatusCode::NO_CONTENT)
}

// =========================================================================
// Wave 2: Sign-In Providers Settings & OAuth2 + PKCE + Local GitHub Device Flow
// =========================================================================

fn provider_meta(id: &str) -> Option<(&'static str, &'static str, bool)> {
    match id {
        "github" => Some(("github", "GitHub", false)),
        "google" => Some(("google", "Google", true)),
        "microsoft" => Some(("microsoft", "Microsoft", true)),
        _ => None,
    }
}

fn build_provider_view(
    id: &str,
    name: &str,
    needs_https: bool,
    stored: Option<&AuthProviderStored>,
    base_url: &str,
    public_hub: bool,
) -> AuthProviderConfigView {
    let secret_set = stored.is_some_and(|s| !s.secret_enc.trim().is_empty());
    let mode = if id == "github" && !public_hub && !secret_set {
        "device"
    } else {
        "oauth"
    };
    let last_test = stored.and_then(|s| {
        Some(AuthProviderTestResult {
            ok: s.last_test_ok?,
            at: s.last_test_at.clone()?,
            message: s.last_test_msg.clone(),
        })
    });
    AuthProviderConfigView {
        id: id.to_string(),
        name: name.to_string(),
        enabled: stored.is_some_and(|s| s.enabled),
        mode: mode.to_string(),
        client_id: stored.map(|s| s.client_id.clone()).unwrap_or_default(),
        tenant: stored.map(|s| s.tenant.clone()).unwrap_or_default(),
        secret_set,
        return_url: format!("{base_url}/api/v1/auth/{id}/callback"),
        needs_https,
        last_test,
    }
}

async fn get_sign_in_settings(
    State(state): State<Arc<HubState>>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiErr> {
    require_owner_session_or_admin(&state, &headers, &Method::GET, "/api/v1/settings/sign-in", b"")?;
    let base = effective_base_url(&headers, &state);
    let public_hub = state.access_shield.is_public_hub();
    let backup_local_only = state.access_shield.policy.read().unwrap().backup_local_only;
    let mut providers = Vec::new();
    for (id, name, needs_https) in [
        ("github", "GitHub", false),
        ("google", "Google", true),
        ("microsoft", "Microsoft", true),
    ] {
        let stored = state.db.get_auth_provider(id).map_err(err_500)?;
        providers.push(build_provider_view(
            id,
            name,
            needs_https,
            stored.as_ref(),
            &base,
            public_hub,
        ));
    }
    Ok(Json(json!({
        "public_url": base,
        "backup_local_only": backup_local_only,
        "providers": providers
    })))
}

#[derive(Deserialize)]
struct PutProviderRequest {
    enabled: bool,
    client_id: String,
    #[serde(default)]
    secret: Option<String>,
    #[serde(default)]
    tenant: Option<String>,
}

async fn put_sign_in_provider(
    State(state): State<Arc<HubState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Json<Value>, ApiErr> {
    let pid = id.trim().to_ascii_lowercase();
    let Some((norm_id, name, needs_https)) = provider_meta(&pid) else {
        return Err(api_err(
            StatusCode::NOT_FOUND,
            "ERR:NOT_FOUND",
            "unknown sign-in provider (expected github, google, or microsoft)",
        ));
    };
    let path = format!("/api/v1/settings/sign-in/{norm_id}");
    require_owner_session_or_admin(&state, &headers, &Method::PUT, &path, &body)?;
    let req: PutProviderRequest = serde_json::from_slice(&body)
        .map_err(|e| api_err(StatusCode::BAD_REQUEST, "ERR:BAD_REQUEST", e.to_string()))?;
    let stored = state
        .db
        .upsert_auth_provider(
            norm_id,
            req.enabled,
            &req.client_id,
            req.secret.as_deref(),
            req.tenant.as_deref(),
            &state.master_key,
        )
        .map_err(err_500)?;
    let base = effective_base_url(&headers, &state);
    let public_hub = state.access_shield.is_public_hub();
    Ok(Json(json!({
        "provider": build_provider_view(norm_id, name, needs_https, Some(&stored), &base, public_hub)
    })))
}

async fn test_sign_in_provider(
    State(state): State<Arc<HubState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiErr> {
    let pid = id.trim().to_ascii_lowercase();
    let Some((norm_id, _, _)) = provider_meta(&pid) else {
        return Err(api_err(StatusCode::NOT_FOUND, "ERR:NOT_FOUND", "unknown provider"));
    };
    let path = format!("/api/v1/settings/sign-in/{norm_id}/test");
    let (_ctx, maybe_user) = require_owner_session_or_admin(&state, &headers, &Method::POST, &path, b"")?;
    let prov = state
        .db
        .get_auth_provider(norm_id)
        .map_err(err_500)?
        .filter(|p| !p.client_id.trim().is_empty())
        .ok_or_else(|| {
            api_err(
                StatusCode::BAD_REQUEST,
                "ERR:BAD_REQUEST",
                "configure client_id before testing this provider",
            )
        })?;
    let _ = prov;
    let flow_id = format!("tst_{}", &uuid::Uuid::new_v4().simple().to_string()[..16]);
    let (verifier, _challenge) = generate_pkce_pair();
    let nonce = format!("n_{}", &uuid::Uuid::new_v4().simple().to_string()[..16]);
    remember_flow(
        &state,
        &flow_id,
        PendingOAuthFlow {
            provider: norm_id.to_string(),
            code_verifier: verifier,
            nonce,
            return_to: format!("/settings/sign-in?tested={norm_id}"),
            mode: "test".to_string(),
            actor_user_id: maybe_user.map(|u| u.id),
            invite_token: None,
            expires_at: Utc::now().timestamp() + OAUTH_FLOW_TTL_SECS,
            browser_hash: String::new(),
            sent_on: false,
        },
    );
    Ok(Json(json!({
        "url": format!("/api/v1/auth/{norm_id}/start?flow={flow_id}")
    })))
}

#[derive(Deserialize)]
struct OAuthStartQuery {
    return_to: Option<String>,
    flow: Option<String>,
    link: Option<bool>,
}

fn oauth_endpoints(provider: &str, tenant: &str) -> (String, String, String, String) {
    match provider {
        "github" => {
            let web = std::env::var("SKEIN_OAUTH_GITHUB_WEB")
                .unwrap_or_else(|_| "https://github.com".to_string());
            let api = std::env::var("SKEIN_OAUTH_GITHUB_API")
                .unwrap_or_else(|_| "https://api.github.com".to_string());
            (
                format!("{}/login/oauth/authorize", web.trim_end_matches('/')),
                format!("{}/login/oauth/access_token", web.trim_end_matches('/')),
                format!("{}/user", api.trim_end_matches('/')),
                "read:user".to_string(),
            )
        }
        "google" => {
            let auth = std::env::var("SKEIN_OAUTH_GOOGLE_AUTH")
                .unwrap_or_else(|_| "https://accounts.google.com/o/oauth2/v2/auth".to_string());
            let tok = std::env::var("SKEIN_OAUTH_GOOGLE_TOKEN")
                .unwrap_or_else(|_| "https://oauth2.googleapis.com/token".to_string());
            let ui = std::env::var("SKEIN_OAUTH_GOOGLE_USERINFO")
                .unwrap_or_else(|_| "https://openidconnect.googleapis.com/v1/userinfo".to_string());
            (auth, tok, ui, "openid email profile".to_string())
        }
        _ => {
            let t = if tenant.trim().is_empty() {
                "common"
            } else {
                tenant.trim()
            };
            let base = std::env::var("SKEIN_OAUTH_MICROSOFT_BASE")
                .unwrap_or_else(|_| "https://login.microsoftonline.com".to_string());
            (
                format!("{}/{t}/oauth2/v2.0/authorize", base.trim_end_matches('/')),
                format!("{}/{t}/oauth2/v2.0/token", base.trim_end_matches('/')),
                String::new(),
                "openid profile email".to_string(),
            )
        }
    }
}

async fn oauth_start(
    State(state): State<Arc<HubState>>,
    Path(provider): Path<String>,
    headers: HeaderMap,
    caller: Option<Extension<CallerInfo>>,
    Query(q): Query<OAuthStartQuery>,
) -> Result<Response, ApiErr> {
    let pid = provider.trim().to_ascii_lowercase();
    let Some((norm_id, _, _)) = provider_meta(&pid) else {
        return Err(api_err(StatusCode::NOT_FOUND, "ERR:NOT_FOUND", "unknown provider"));
    };
    let prov = state
        .db
        .get_auth_provider(norm_id)
        .map_err(err_500)?
        .filter(|p| !p.client_id.trim().is_empty())
        .ok_or_else(|| {
            api_err(
                StatusCode::BAD_REQUEST,
                "ERR:PROVIDER_NOT_CONFIGURED",
                format!("{norm_id} sign-in is not configured"),
            )
        })?;

    let now = Utc::now().timestamp();
    let (state_key, flow) = if let Some(existing_id) = q.flow.as_deref() {
        let map = state.auth.oauth_flows.read().unwrap();
        let fl = map
            .get(existing_id)
            .filter(|f| f.provider == norm_id && f.expires_at >= now)
            .cloned()
            .ok_or_else(|| api_err(StatusCode::BAD_REQUEST, "ERR:CODE_EXPIRED", "OAuth flow expired"))?;
        (existing_id.to_string(), fl)
    } else {
        if !prov.enabled {
            return Err(api_err(
                StatusCode::FORBIDDEN,
                "ERR:PROVIDER_DISABLED",
                format!("{norm_id} sign-in is disabled"),
            ));
        }
        let (verifier, _challenge) = generate_pkce_pair();
        let nonce = format!("n_{}", &uuid::Uuid::new_v4().simple().to_string()[..16]);
        let state_id = format!("oa_{}", &uuid::Uuid::new_v4().simple().to_string()[..20]);
        let signed_in = authenticate_session_cookie(&state, &headers, &Method::GET, false)?
            .map(|(u, _)| u.id);
        let mode = if q.link.unwrap_or(false) && signed_in.is_some() {
            "link"
        } else {
            "sign_in"
        };
        let fl = PendingOAuthFlow {
            provider: norm_id.to_string(),
            code_verifier: verifier,
            nonce,
            return_to: safe_return_to(q.return_to.as_deref()),
            mode: mode.to_string(),
            actor_user_id: signed_in,
            invite_token: None,
            expires_at: now + OAUTH_FLOW_TTL_SECS,
            browser_hash: String::new(),
            sent_on: false,
        };
        remember_flow(&state, &state_id, fl.clone());
        (state_id, fl)
    };

    let base = effective_base_url(&headers, &state);
    // The provider sends people back to this address. Opened at another one, such as the one at home, the cookie would
    // not be there then. Once only: behind a proxy the Hub may never see its own address.
    let host_of = |url: &str| reqwest::Url::parse(url).ok().map(|u| (u.host_str().unwrap_or_default().to_string(), u.port_or_known_default()));
    let elsewhere = host_of(&base) != host_of(&hub_base_from_headers(&headers, &state));
    let browser = oauth_browser(&headers).unwrap_or_else(|| generate_session_token().0);
    let browser_hash = sha256_hex(browser.as_bytes());
    {
        let mut flows = state.auth.oauth_flows.write().unwrap();
        let Some(noted) = flows.get_mut(&state_key) else {
            return Err(api_err(StatusCode::BAD_REQUEST, "ERR:CODE_EXPIRED", "OAuth flow expired"));
        };
        if noted.browser_hash.is_empty() {
            if elsewhere && !noted.sent_on {
                noted.sent_on = true;
                return Ok(Redirect::temporary(&format!("{base}/api/v1/auth/{norm_id}/start?flow={state_key}")).into_response());
            }
            noted.browser_hash = browser_hash;
        } else if !constant_time_eq(noted.browser_hash.as_bytes(), browser_hash.as_bytes()) {
            return Err(api_err(StatusCode::FORBIDDEN, "ERR:ORIGIN_MISMATCH", "this sign-in was started in another browser"));
        }
    }
    let redirect_uri = format!("{base}/api/v1/auth/{norm_id}/callback");
    let (auth_url_base, _, _, scope) = oauth_endpoints(norm_id, &prov.tenant);
    use sha2::Digest;
    let challenge = B64URL.encode(sha2::Sha256::digest(flow.code_verifier.as_bytes()));
    let mut url = reqwest::Url::parse(&auth_url_base).map_err(err_500)?;
    {
        let mut qp = url.query_pairs_mut();
        qp.append_pair("client_id", &prov.client_id);
        qp.append_pair("redirect_uri", &redirect_uri);
        qp.append_pair("response_type", "code");
        qp.append_pair("scope", &scope);
        qp.append_pair("state", &state_key);
        qp.append_pair("code_challenge", &challenge);
        qp.append_pair("code_challenge_method", "S256");
        if norm_id != "github" {
            qp.append_pair("nonce", &flow.nonce);
        }
    }
    let https = is_https_req(&headers, caller.map(|c| c.0).as_ref(), &state);
    let mut resp = Redirect::temporary(url.as_str()).into_response();
    resp.headers_mut().append(
        header::SET_COOKIE,
        build_set_cookie(https, OAUTH_COOKIE_HTTPS, OAUTH_COOKIE_HTTP, &browser, OAUTH_FLOW_TTL_SECS),
    );
    Ok(resp)
}

#[derive(Deserialize)]
struct OAuthCallbackQuery {
    code: Option<String>,
    state: Option<String>,
    error: Option<String>,
}

async fn oauth_callback(
    State(state): State<Arc<HubState>>,
    Path(provider): Path<String>,
    headers: HeaderMap,
    caller: Option<Extension<CallerInfo>>,
    Query(q): Query<OAuthCallbackQuery>,
) -> Response {
    let pid = provider.trim().to_ascii_lowercase();
    let Some((norm_id, _, _)) = provider_meta(&pid) else {
        return Redirect::temporary("/?sign_in_error=ERR:UNKNOWN_PROVIDER").into_response();
    };
    let Some(state_key) = q.state.as_deref() else {
        return Redirect::temporary("/?sign_in_error=ERR:OAUTH_STATE_MISSING").into_response();
    };
    // Only for the browser that went there. Otherwise a link would sign its reader in as whoever made it.
    let browser_hash = oauth_browser(&headers).map(|t| sha256_hex(t.as_bytes())).unwrap_or_default();
    let flow = {
        let mut flows = state.auth.oauth_flows.write().unwrap();
        let same = flows.get(state_key).is_some_and(|f| {
            !f.browser_hash.is_empty() && constant_time_eq(f.browser_hash.as_bytes(), browser_hash.as_bytes())
        });
        if same { flows.remove(state_key) } else { None }
    };
    let Some(flow) = flow.filter(|f| f.provider == norm_id && f.expires_at >= Utc::now().timestamp())
    else {
        return Redirect::temporary("/?sign_in_error=ERR:OAUTH_STATE_EXPIRED").into_response();
    };

    if let Some(err) = q.error.as_deref() {
        if flow.mode == "test" {
            let _ = state.db.record_auth_provider_test(norm_id, false, err);
            return Redirect::temporary(&flow.return_to).into_response();
        }
        return Redirect::temporary(&format!("/?sign_in_error={err}")).into_response();
    }
    let Some(code) = q.code.as_deref() else {
        return Redirect::temporary("/?sign_in_error=ERR:OAUTH_CODE_MISSING").into_response();
    };

    let Ok(Some(prov)) = state.db.get_auth_provider(norm_id) else {
        return Redirect::temporary("/?sign_in_error=ERR:PROVIDER_NOT_CONFIGURED").into_response();
    };
    let secret = state
        .db
        .open_auth_provider_secret(&prov, &state.master_key)
        .unwrap_or_default();
    let base = effective_base_url(&headers, &state);
    let redirect_uri = format!("{base}/api/v1/auth/{norm_id}/callback");

    let resolved = exchange_oauth_identity(
        norm_id,
        &prov.client_id,
        &secret,
        &prov.tenant,
        code,
        &redirect_uri,
        &flow.code_verifier,
        &flow.nonce,
    )
    .await;

    let (subject, label) = match resolved {
        Ok(pair) => pair,
        Err(msg) => {
            if flow.mode == "test" {
                let _ = state.db.record_auth_provider_test(norm_id, false, &msg);
                return Redirect::temporary(&flow.return_to).into_response();
            }
            return Redirect::temporary("/?sign_in_error=ERR:OAUTH_EXCHANGE_FAILED").into_response();
        }
    };

    // Mode 1: Provider Test (records last_test, creates ZERO session!)
    if flow.mode == "test" {
        let _ = state
            .db
            .record_auth_provider_test(norm_id, true, &format!("Verified as {label}"));
        return Redirect::temporary(&flow.return_to).into_response();
    }

    // Mode 2: Link identity to currently signed-in account
    if flow.mode == "link" {
        let signed_in = authenticate_session_cookie(&state, &headers, &Method::GET, false).ok().flatten().map(|(u, _)| u.id);
        if let Some(uid) = flow.actor_user_id.as_deref().filter(|uid| signed_in.as_deref() == Some(*uid)) {
            if let Err(e) = state.db.link_user_identity(uid, norm_id, &subject, &label) {
                let code = if e.to_string().contains("ERR:IDENTITY_IN_USE") {
                    "ERR:IDENTITY_IN_USE"
                } else {
                    "ERR:LINK_FAILED"
                };
                return Redirect::temporary(&format!("/?sign_in_error={code}")).into_response();
            }
            return Redirect::temporary(&flow.return_to).into_response();
        }
        return Redirect::temporary("/?sign_in_error=ERR:AUTH_REQUIRED").into_response();
    }

    // Mode 3: Accept Invite via OAuth
    let caller = caller.map(|c| c.0).unwrap_or_default();
    if flow.mode == "invite" {
        let Some(inv_tok) = flow.invite_token.as_deref() else {
            return Redirect::temporary("/?sign_in_error=ERR:INVITE_INVALID").into_response();
        };
        let user_rec = match state.db.find_user_by_identity(norm_id, &subject) {
            Ok(Some(existing)) => {
                if accept_invite_for_existing_user(&state, inv_tok, &existing.id, &existing.role, || {}).is_err() {
                    return Redirect::temporary("/?sign_in_error=ERR:INVITE_INVALID").into_response();
                }
                existing
            }
            Ok(None) => {
                let Ok(inv) = crate::guest::authenticate(&state, inv_tok, true) else {
                    return Redirect::temporary("/?sign_in_error=ERR:INVITE_INVALID").into_response();
                };
                let display = if !label.trim().is_empty() {
                    label.clone()
                } else {
                    inv.label.clone()
                };
                let Ok(created) = state.db.create_member_user_with_free_name(&display) else {
                    return Redirect::temporary("/?sign_in_error=ERR:INTERNAL").into_response();
                };
                if state
                    .db
                    .link_user_identity(&created.id, norm_id, &subject, &label)
                    .is_err()
                {
                    return Redirect::temporary("/?sign_in_error=ERR:LINK_FAILED").into_response();
                }
                if join_project(&state, &inv, &created.id).is_err() {
                    return Redirect::temporary("/?sign_in_error=ERR:INTERNAL").into_response();
                }
                created
            }
            Err(_) => return Redirect::temporary("/?sign_in_error=ERR:INTERNAL").into_response(),
        };
        return complete_oauth_redirect(&state, &headers, &caller, &user_rec.id, &flow.return_to)
            .await;
    }

    // Mode 4: Standard Sign-In (NEVER auto-creates accounts for strangers!)
    let Ok(Some(user_rec)) = state.db.find_user_by_identity(norm_id, &subject) else {
        return Redirect::temporary("/?sign_in_error=ERR:NOT_INVITED").into_response();
    };
    complete_oauth_redirect(&state, &headers, &caller, &user_rec.id, &flow.return_to).await
}

async fn complete_oauth_redirect(
    state: &HubState,
    headers: &HeaderMap,
    caller: &CallerInfo,
    user_id: &str,
    return_to: &str,
) -> Response {
    let device = device_label_from_headers(headers);
    let Ok((_sid, raw_session)) = state
        .db
        .create_web_session(user_id, &device, &caller.ip.to_string())
    else {
        return Redirect::temporary("/?sign_in_error=ERR:INTERNAL").into_response();
    };
    let https = is_https_req(headers, Some(caller), state);
    let mut resp = Redirect::temporary(return_to).into_response();
    resp.headers_mut().append(
        header::SET_COOKIE,
        build_set_cookie(
            https,
            SESSION_COOKIE_HTTPS,
            SESSION_COOKIE_HTTP,
            &raw_session,
            30 * 86_400,
        ),
    );
    resp
}

#[allow(clippy::too_many_arguments)]
async fn exchange_oauth_identity(
    provider: &str,
    client_id: &str,
    client_secret: &str,
    tenant: &str,
    code: &str,
    redirect_uri: &str,
    code_verifier: &str,
    expected_nonce: &str,
) -> Result<(String, String), String> {
    let (_, token_url, userinfo_url, _) = oauth_endpoints(provider, tenant);
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(12))
        .build()
        .map_err(|e| e.to_string())?;

    let mut form = vec![
        ("grant_type", "authorization_code"),
        ("client_id", client_id),
        ("code", code),
        ("redirect_uri", redirect_uri),
        ("code_verifier", code_verifier),
    ];
    if !client_secret.trim().is_empty() {
        form.push(("client_secret", client_secret));
    }

    let tok_resp = client
        .post(&token_url)
        .header(header::ACCEPT, "application/json")
        .form(&form)
        .send()
        .await
        .map_err(|e| format!("token exchange failed: {e}"))?;
    if !tok_resp.status().is_success() {
        return Err(format!("token endpoint returned HTTP {}", tok_resp.status()));
    }
    let tok_json: Value = tok_resp
        .json()
        .await
        .map_err(|e| format!("parsing token JSON: {e}"))?;

    match provider {
        "github" => {
            let access_token = tok_json
                .get("access_token")
                .and_then(|v| v.as_str())
                .ok_or_else(|| "GitHub token response missing access_token".to_string())?;
            fetch_github_identity(&client, &userinfo_url, access_token).await
        }
        "google" => {
            let access_token = tok_json
                .get("access_token")
                .and_then(|v| v.as_str())
                .ok_or_else(|| "Google token response missing access_token".to_string())?;
            let ui_resp = client
                .get(&userinfo_url)
                .bearer_auth(access_token)
                .send()
                .await
                .map_err(|e| format!("Google userinfo failed: {e}"))?;
            if !ui_resp.status().is_success() {
                return Err(format!("Google userinfo returned HTTP {}", ui_resp.status()));
            }
            let ui: Value = ui_resp.json().await.map_err(|e| e.to_string())?;
            if ui.get("email_verified").and_then(|v| v.as_bool()) == Some(false) {
                return Err("Google account email is not verified".to_string());
            }
            let sub = ui
                .get("sub")
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
                .ok_or_else(|| "Google userinfo missing sub".to_string())?;
            let label = ui
                .get("email")
                .or_else(|| ui.get("name"))
                .and_then(|v| v.as_str())
                .unwrap_or(sub)
                .to_string();
            Ok((sub.to_string(), label))
        }
        "microsoft" => {
            // Microsoft strictly identifies users by `<tid>:<oid>` from the ID token (NEVER email!).
            let id_token = tok_json
                .get("id_token")
                .and_then(|v| v.as_str())
                .ok_or_else(|| "Microsoft token response missing id_token".to_string())?;
            let segs: Vec<&str> = id_token.split('.').collect();
            if segs.len() != 3 {
                return Err("malformed Microsoft id_token".to_string());
            }
            let payload_bytes = B64URL
                .decode(segs[1])
                .map_err(|e| format!("decoding Microsoft id_token: {e}"))?;
            let claims: Value =
                serde_json::from_slice(&payload_bytes).map_err(|e| e.to_string())?;
            if let Some(n) = claims.get("nonce").and_then(|v| v.as_str()) {
                if !expected_nonce.is_empty() && n != expected_nonce {
                    return Err("Microsoft id_token nonce mismatch".to_string());
                }
            }
            let tid = claims
                .get("tid")
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
                .ok_or_else(|| "Microsoft id_token missing tid".to_string())?;
            let oid = claims
                .get("oid")
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
                .ok_or_else(|| "Microsoft id_token missing oid".to_string())?;
            let label = claims
                .get("preferred_username")
                .or_else(|| claims.get("name"))
                .and_then(|v| v.as_str())
                .unwrap_or(oid)
                .to_string();
            Ok((format!("{tid}:{oid}"), label))
        }
        _ => Err("unsupported provider".to_string()),
    }
}

async fn fetch_github_identity(
    client: &reqwest::Client,
    userinfo_url: &str,
    access_token: &str,
) -> Result<(String, String), String> {
    let resp = client
        .get(userinfo_url)
        .header(header::USER_AGENT, "Skein-Hub")
        .header(header::ACCEPT, "application/vnd.github+json")
        .bearer_auth(access_token)
        .send()
        .await
        .map_err(|e| format!("GitHub /user request failed: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("GitHub /user returned HTTP {}", resp.status()));
    }
    let u: Value = resp.json().await.map_err(|e| e.to_string())?;
    let id = u
        .get("id")
        .and_then(|v| v.as_i64().map(|n| n.to_string()).or_else(|| v.as_str().map(str::to_string)))
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "GitHub /user missing numeric id".to_string())?;
    let login = u
        .get("login")
        .and_then(|v| v.as_str())
        .unwrap_or(&id)
        .to_string();
    Ok((id, login))
}

#[derive(Deserialize, Default)]
struct GhDeviceStartRequest {
    #[serde(default)]
    link: bool,
    #[serde(default)]
    invite_token: Option<String>,
}

async fn github_device_start(
    State(state): State<Arc<HubState>>,
    headers: HeaderMap,
    caller: Option<Extension<CallerInfo>>,
    body: Bytes,
) -> Result<Response, ApiErr> {
    let caller = caller.map(|c| c.0).unwrap_or_default();
    // Decision 1 (LOCKED): Device Flow is strictly local/LAN/Tailscale only (prevents public phishing!).
    if state.access_shield.is_public_hub() || !caller.is_local {
        return Err(api_err(
            StatusCode::FORBIDDEN,
            "ERR:DEVICE_FLOW_LOCAL_ONLY",
            "GitHub device code flow is only for a Skein in a private network or on Tailscale; use the OAuth redirect on a public one",
        ));
    }
    let req: GhDeviceStartRequest = if body.is_empty() {
        GhDeviceStartRequest::default()
    } else {
        serde_json::from_slice(&body)
            .map_err(|e| api_err(StatusCode::BAD_REQUEST, "ERR:BAD_REQUEST", e.to_string()))?
    };

    let prov = state
        .db
        .get_auth_provider("github")
        .map_err(err_500)?
        .filter(|p| p.enabled && !p.client_id.trim().is_empty())
        .ok_or_else(|| {
            api_err(
                StatusCode::BAD_REQUEST,
                "ERR:PROVIDER_NOT_CONFIGURED",
                "GitHub sign-in is not configured or enabled",
            )
        })?;

    let web = std::env::var("SKEIN_OAUTH_GITHUB_WEB")
        .unwrap_or_else(|_| "https://github.com".to_string());
    let device_url = format!("{}/login/device/code", web.trim_end_matches('/'));
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(10))
        .build()
        .map_err(err_500)?;
    let gh_resp = client
        .post(&device_url)
        .header(header::ACCEPT, "application/json")
        .form(&[("client_id", prov.client_id.as_str()), ("scope", "read:user")])
        .send()
        .await
        .map_err(|e| api_err(StatusCode::BAD_GATEWAY, "ERR:OAUTH_EXCHANGE_FAILED", e.to_string()))?;
    if !gh_resp.status().is_success() {
        return Err(api_err(
            StatusCode::BAD_GATEWAY,
            "ERR:OAUTH_EXCHANGE_FAILED",
            format!("GitHub device code endpoint returned HTTP {}", gh_resp.status()),
        ));
    }
    let payload: Value = gh_resp.json().await.map_err(err_500)?;
    let device_code = payload
        .get("device_code")
        .and_then(|v| v.as_str())
        .ok_or_else(|| api_err(StatusCode::BAD_GATEWAY, "ERR:OAUTH_EXCHANGE_FAILED", "missing device_code"))?
        .to_string();
    let user_code = payload
        .get("user_code")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let verification_uri = payload
        .get("verification_uri")
        .and_then(|v| v.as_str())
        .unwrap_or("https://github.com/login/device")
        .to_string();
    let expires_in = payload
        .get("expires_in")
        .and_then(|v| v.as_i64())
        .unwrap_or(900);
    let interval = payload
        .get("interval")
        .and_then(|v| v.as_u64())
        .unwrap_or(5);

    let signed_in = authenticate_session_cookie(&state, &headers, &Method::POST, false)?
        .map(|(u, _)| u.id);
    let mode = if req.invite_token.is_some() {
        "invite"
    } else if req.link && signed_in.is_some() {
        "link"
    } else {
        "sign_in"
    };
    let flow_id = format!("ghd_{}", &uuid::Uuid::new_v4().simple().to_string()[..16]);
    let (bind_tok, bind_hash) = generate_session_token();
    make_room(&mut state.auth.gh_device_flows.write().unwrap(), |f| f.expires_at);
    state.auth.gh_device_flows.write().unwrap().insert(
        flow_id.clone(),
        PendingGhDeviceFlow {
            flow_id: flow_id.clone(),
            binding_hash: bind_hash,
            client_id: prov.client_id,
            device_code,
            interval,
            mode: mode.to_string(),
            actor_user_id: signed_in,
            invite_token: req.invite_token,
            expires_at: Utc::now().timestamp() + expires_in,
        },
    );

    let https = is_https_req(&headers, Some(&caller), &state);
    let mut resp = Json(json!({
        "flow_id": flow_id,
        "user_code": user_code,
        "verification_uri": verification_uri,
        "expires_in": expires_in,
        "interval": interval
    }))
    .into_response();
    resp.headers_mut().append(
        header::SET_COOKIE,
        build_set_cookie(
            https,
            GH_FLOW_COOKIE_HTTPS,
            GH_FLOW_COOKIE_HTTP,
            &bind_tok,
            expires_in,
        ),
    );
    Ok(resp)
}

async fn github_device_poll(
    State(state): State<Arc<HubState>>,
    Path(flow_id): Path<String>,
    headers: HeaderMap,
    caller: Option<Extension<CallerInfo>>,
) -> Result<Response, ApiErr> {
    let caller = caller.map(|c| c.0).unwrap_or_default();
    if state.access_shield.is_public_hub() || !caller.is_local {
        return Err(api_err(
            StatusCode::FORBIDDEN,
            "ERR:DEVICE_FLOW_LOCAL_ONLY",
            "GitHub device flow is local-only",
        ));
    }
    let Some(bind_tok) = read_cookie(&headers, GH_FLOW_COOKIE_HTTPS, GH_FLOW_COOKIE_HTTP) else {
        return Err(api_err(
            StatusCode::FORBIDDEN,
            "ERR:ORIGIN_MISMATCH",
            "only the browser that started this GitHub device flow may poll it",
        ));
    };
    let bind_hash = sha256_hex(bind_tok.as_bytes());
    let flow = {
        let map = state.auth.gh_device_flows.read().unwrap();
        map.get(&flow_id).cloned()
    };
    let Some(flow) = flow else {
        return Err(api_err(StatusCode::GONE, "ERR:CODE_EXPIRED", "device flow expired"));
    };
    if flow.expires_at < Utc::now().timestamp() {
        state.auth.gh_device_flows.write().unwrap().remove(&flow_id);
        return Err(api_err(StatusCode::GONE, "ERR:CODE_EXPIRED", "device flow expired"));
    }
    if !constant_time_eq(flow.binding_hash.as_bytes(), bind_hash.as_bytes()) {
        return Err(api_err(
            StatusCode::FORBIDDEN,
            "ERR:ORIGIN_MISMATCH",
            "device flow belongs to another browser",
        ));
    }

    let web = std::env::var("SKEIN_OAUTH_GITHUB_WEB")
        .unwrap_or_else(|_| "https://github.com".to_string());
    let api = std::env::var("SKEIN_OAUTH_GITHUB_API")
        .unwrap_or_else(|_| "https://api.github.com".to_string());
    let tok_url = format!("{}/login/oauth/access_token", web.trim_end_matches('/'));
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(10))
        .build()
        .map_err(err_500)?;
    let gh_resp = client
        .post(&tok_url)
        .header(header::ACCEPT, "application/json")
        .form(&[
            ("client_id", flow.client_id.as_str()),
            ("device_code", flow.device_code.as_str()),
            ("grant_type", "urn:ietf:params:oauth:grant-type:device_code"),
        ])
        .send()
        .await
        .map_err(|e| api_err(StatusCode::BAD_GATEWAY, "ERR:OAUTH_EXCHANGE_FAILED", e.to_string()))?;
    let payload: Value = gh_resp.json().await.map_err(err_500)?;

    if let Some(err) = payload.get("error").and_then(|v| v.as_str()) {
        return match err {
            "authorization_pending" | "slow_down" => Ok((
                StatusCode::ACCEPTED,
                Json(json!({ "status": "pending", "interval": flow.interval })),
            )
                .into_response()),
            "expired_token" => {
                state.auth.gh_device_flows.write().unwrap().remove(&flow_id);
                Err(api_err(StatusCode::GONE, "ERR:CODE_EXPIRED", "GitHub device code expired"))
            }
            _ => {
                state.auth.gh_device_flows.write().unwrap().remove(&flow_id);
                Err(api_err(StatusCode::UNAUTHORIZED, "ERR:OAUTH_EXCHANGE_FAILED", err))
            }
        };
    }

    let Some(access_token) = payload.get("access_token").and_then(|v| v.as_str()) else {
        return Err(api_err(
            StatusCode::BAD_GATEWAY,
            "ERR:OAUTH_EXCHANGE_FAILED",
            "missing access_token",
        ));
    };
    state.auth.gh_device_flows.write().unwrap().remove(&flow_id);
    let userinfo_url = format!("{}/user", api.trim_end_matches('/'));
    let (subject, label) = fetch_github_identity(&client, &userinfo_url, access_token)
        .await
        .map_err(|e| api_err(StatusCode::BAD_GATEWAY, "ERR:OAUTH_EXCHANGE_FAILED", e))?;

    if flow.mode == "link" {
        if let Some(uid) = flow.actor_user_id.as_deref() {
            state
                .db
                .link_user_identity(uid, "github", &subject, &label)
                .map_err(err_500)?;
            let user = state.db.get_user_summary(uid).map_err(err_500)?;
            return Ok(Json(json!({ "user": user })).into_response());
        }
    }
    if flow.mode == "invite" {
        if let Some(tok) = flow.invite_token.as_deref() {
            let rec = match state.db.find_user_by_identity("github", &subject).map_err(err_500)? {
                Some(existing) => {
                    accept_invite_for_existing_user(&state, tok, &existing.id, &existing.role, || {})?;
                    existing
                }
                None => {
                    let inv = crate::guest::authenticate(&state, tok, true)?;
                    let created = state.db.create_member_user_with_free_name(&label).map_err(err_500)?;
                    state
                        .db
                        .link_user_identity(&created.id, "github", &subject, &label)
                        .map_err(err_500)?;
                    join_project(&state, &inv, &created.id).map_err(err_500)?;
                    created
                }
            };
            let user = state.db.get_user_summary(&rec.id).map_err(err_500)?.unwrap();
            return issue_session_response(&state, &headers, &caller, &user, "auth.github_device_invite").await;
        }
    }

    let Some(rec) = state
        .db
        .find_user_by_identity("github", &subject)
        .map_err(err_500)?
    else {
        return Err(api_err(
            StatusCode::FORBIDDEN,
            "ERR:NOT_INVITED",
            "no Skein account is linked to this GitHub user; ask the owner of this Skein for an invite",
        ));
    };
    let user = state.db.get_user_summary(&rec.id).map_err(err_500)?.unwrap();
    issue_session_response(&state, &headers, &caller, &user, "auth.github_device").await
}

// =========================================================================
// Wave 2: People & Fragment-Based Invite Acceptance
// =========================================================================

async fn list_people(
    State(state): State<Arc<HubState>>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiErr> {
    require_owner_session_or_admin(&state, &headers, &Method::GET, "/api/v1/people", b"")?;
    let people = state.db.list_people().map_err(err_500)?;
    let invites = state.db.list_all_invites().map_err(err_500)?;
    Ok(Json(json!({ "people": people, "invites": invites })))
}

#[derive(Deserialize)]
struct PatchPersonRequest {
    projects: Vec<PersonProjectMembership>,
}

async fn patch_person(
    State(state): State<Arc<HubState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Json<Value>, ApiErr> {
    let path = format!("/api/v1/people/{id}");
    let (ctx, _) = require_owner_session_or_admin(&state, &headers, &Method::PATCH, &path, &body)?;
    let req: PatchPersonRequest = serde_json::from_slice(&body)
        .map_err(|e| api_err(StatusCode::BAD_REQUEST, "ERR:BAD_REQUEST", e.to_string()))?;
    let updated = state
        .db
        .replace_user_project_memberships(&id, &req.projects, &ctx.user_id)
        .map_err(err_500)?
        .ok_or_else(|| api_err(StatusCode::NOT_FOUND, "ERR:NOT_FOUND", "person not found"))?;
    crate::v2_routes::stop_what_lost_its_right(&state).await;
    state.emit_event("people_updated", "global", json!({ "person": updated }));
    Ok(Json(json!({ "person": updated })))
}

async fn delete_person(
    State(state): State<Arc<HubState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Result<StatusCode, ApiErr> {
    let path = format!("/api/v1/people/{id}");
    require_owner_session_or_admin(&state, &headers, &Method::DELETE, &path, b"")?;
    match state.db.delete_user(&id) {
        Ok(true) => {
            crate::v2_routes::stop_what_lost_its_right(&state).await;
            state.emit_event("people_updated", "global", json!({ "removed": id }));
            Ok(StatusCode::NO_CONTENT)
        }
        Ok(false) => Err(api_err(StatusCode::NOT_FOUND, "ERR:NOT_FOUND", "person not found")),
        Err(e) if e.to_string().contains("ERR:FORBIDDEN") => Err(api_err(
            StatusCode::FORBIDDEN,
            "ERR:OWNER_REQUIRED",
            "cannot remove the owner of this Skein or the backup account",
        )),
        Err(e) => Err(err_500(e)),
    }
}

#[derive(Deserialize)]
struct AcceptInvitePasswordRequest {
    token: String,
    // Not needed when someone who already has an account adds a project.
    #[serde(default)]
    name: String,
    #[serde(default)]
    password: String,
}

async fn accept_invite_password(
    State(state): State<Arc<HubState>>,
    headers: HeaderMap,
    caller: Option<Extension<CallerInfo>>,
    Json(req): Json<AcceptInvitePasswordRequest>,
) -> Result<Response, ApiErr> {
    let caller = caller.map(|c| c.0).unwrap_or_default();
    if let Some(retry) = state.access_shield.remaining_auto_ban(caller.ip) {
        return Ok((
            StatusCode::TOO_MANY_REQUESTS,
            Json(json!({"code": "ERR:RATE_LIMITED", "error": "too many failed invite attempts", "retry_after": retry})),
        )
            .into_response());
    }
    let open_invite = |count_use: bool| {
        crate::guest::authenticate(&state, &req.token, count_use).inspect_err(|_| {
            let _ = state.access_shield.record_auth_failure(caller.ip);
        })
    };
    if let Some((user, _)) = authenticate_session_cookie(&state, &headers, &Method::POST, false)? {
        let inv = accept_invite_for_existing_user(&state, &req.token, &user.id, &user.role, || {
            let _ = state.access_shield.record_auth_failure(caller.ip);
        })?;
        let user = state.db.get_user_summary(&user.id).map_err(err_500)?;
        return Ok(Json(json!({ "user": user, "project": inv.project })).into_response());
    }
    let name = req.name.trim();
    if name.is_empty() || name.chars().count() > 64 {
        return Err(api_err(
            StatusCode::BAD_REQUEST,
            "ERR:BAD_REQUEST",
            "name must be between 1 and 64 characters",
        ));
    }
    if req.password.len() < MIN_PASSWORD_LEN || req.password.len() > MAX_PASSWORD_LEN {
        return Err(api_err(
            StatusCode::BAD_REQUEST,
            "ERR:BAD_REQUEST",
            format!("password must be between {MIN_PASSWORD_LEN} and {MAX_PASSWORD_LEN} characters"),
        ));
    }

    // Before the invite counts as used, so a taken name does not cost a one-time link.
    open_invite(false)?;
    if !state.db.is_name_free(name).map_err(err_500)? {
        return Err(name_err(anyhow::anyhow!("ERR:NAME_TAKEN")));
    }
    let inv = open_invite(true)?;
    let pw_hash = hash_password(&req.password).map_err(err_500)?;
    let rec = state.db.create_member_user(name, &pw_hash).map_err(name_err)?;
    join_project(&state, &inv, &rec.id).map_err(err_500)?;

    let user = state.db.get_user_summary(&rec.id).map_err(err_500)?.unwrap();
    let device = device_label_from_headers(&headers);
    let (_sid, raw_session) = state
        .db
        .create_web_session(&user.id, &device, &caller.ip.to_string())
        .map_err(err_500)?;
    let https = is_https_req(&headers, Some(&caller), &state);
    let mut resp = (
        StatusCode::CREATED,
        Json(json!({ "user": user, "project": inv.project })),
    )
        .into_response();
    resp.headers_mut().append(
        header::SET_COOKIE,
        build_set_cookie(
            https,
            SESSION_COOKIE_HTTPS,
            SESSION_COOKIE_HTTP,
            &raw_session,
            30 * 86_400,
        ),
    );
    Ok(resp)
}

#[derive(Deserialize)]
struct AcceptInviteOAuthRequest {
    token: String,
    provider: String,
    #[serde(default)]
    return_to: Option<String>,
}

async fn accept_invite_oauth(
    State(state): State<Arc<HubState>>,
    caller: Option<Extension<CallerInfo>>,
    Json(req): Json<AcceptInviteOAuthRequest>,
) -> Result<Json<Value>, ApiErr> {
    let caller = caller.map(|c| c.0).unwrap_or_default();
    let pid = req.provider.trim().to_ascii_lowercase();
    let Some((norm_id, _, _)) = provider_meta(&pid) else {
        return Err(api_err(StatusCode::BAD_REQUEST, "ERR:BAD_REQUEST", "unknown provider"));
    };
    // Validate token without consuming yet (consumed upon OAuth completion); allow a spent link
    // to start OAuth so the callback can still admit the owner or an account that already used it.
    if let Err(e) = lookup_active_invite(&state, &req.token) {
        let _ = state.access_shield.record_auth_failure(caller.ip);
        return Err(e);
    }
    let flow_id = format!("inv_{}", &uuid::Uuid::new_v4().simple().to_string()[..16]);
    let (verifier, _) = generate_pkce_pair();
    let nonce = format!("n_{}", &uuid::Uuid::new_v4().simple().to_string()[..16]);
    remember_flow(
        &state,
        &flow_id,
        PendingOAuthFlow {
            provider: norm_id.to_string(),
            code_verifier: verifier,
            nonce,
            return_to: safe_return_to(req.return_to.as_deref()),
            mode: "invite".to_string(),
            actor_user_id: None,
            invite_token: Some(req.token),
            expires_at: Utc::now().timestamp() + OAUTH_FLOW_TTL_SECS,
            browser_hash: String::new(),
            sent_on: false,
        },
    );
    Ok(Json(json!({
        "url": format!("/api/v1/auth/{norm_id}/start?flow={flow_id}")
    })))
}

// =========================================================================
// Wave 2: Computers (`POST /api/v1/computers/code` + `skein login`)
// =========================================================================

/// Members manage their own computers; everything else on these routes is for the owner.
fn signed_in_member(state: &HubState, headers: &HeaderMap, method: &Method) -> Result<Option<UserSummary>, ApiErr> {
    Ok(authenticate_session_cookie(state, headers, method, false)?
        .map(|(user, _)| user)
        .filter(|u| u.role == "member"))
}

/// What the code is for: a whole computer, or one agent in `project`.
#[derive(Deserialize, Default)]
struct CodeRequest {
    #[serde(default)]
    project: String,
    /// The key itself, for apps that cannot call the Hub to trade a code for it.
    #[serde(default)]
    key: bool,
}

async fn create_computer_code(
    State(state): State<Arc<HubState>>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<(StatusCode, Json<Value>), ApiErr> {
    let req: CodeRequest = if body.is_empty() {
        CodeRequest::default()
    } else {
        serde_json::from_slice::<Option<CodeRequest>>(&body)
            .map_err(|e| api_err(StatusCode::BAD_REQUEST, "ERR:BAD_REQUEST", e.to_string()))?
            .unwrap_or_default()
    };
    let project = req.project.trim();
    let user_id = match signed_in_member(&state, &headers, &Method::POST)? {
        Some(member) if !project.is_empty() && !member.projects.iter().any(|p| p.slug == project) => {
            return Err(api_err(StatusCode::FORBIDDEN, "ERR:PROJECT_FORBIDDEN", "you do not have access to this project"));
        }
        Some(member) => member.id,
        None => require_owner_session_or_admin(&state, &headers, &Method::POST, "/api/v1/computers/code", &body)?
            .1
            .map_or_else(|| "admin".to_string(), |u| u.id),
    };
    // The address the person is looking at. Their agents run where they do.
    let base = crate::guest::own_base(&headers, &state);
    if project.is_empty() {
        let (code, ttl) = state.db.create_computer_code(&user_id, COMPUTER_CODE_TTL_SECS, "").map_err(err_500)?;
        let command = format!("skein login {} {code}", effective_base_url(&headers, &state));
        return Ok((StatusCode::CREATED, Json(json!({ "code": code, "expires_in": ttl, "command": command }))));
    }
    if req.key {
        let key = state.db.connect_agent(&user_id, &format!("App in {project}"), "app", project).map_err(err_500)?;
        let settings = skein_core::skills::mcp_settings(&format!("{base}/mcp?project={project}"), Some(&key));
        return Ok((StatusCode::CREATED, Json(json!({ "api_key": key, "mcp_settings": settings }))));
    }
    let (code, ttl) = state.db.create_computer_code(&user_id, AGENT_CODE_TTL_SECS, project).map_err(err_500)?;
    let prompt = skein_core::skills::build_universal_connect_prompt(&base, project, Some(&code));
    Ok((StatusCode::CREATED, Json(json!({ "code": code, "expires_in": ttl, "prompt": prompt }))))
}

#[derive(Deserialize)]
struct ConnectComputerRequest {
    code: String,
    name: String,
    #[serde(default)]
    os: String,
    #[serde(default)]
    public_nkey: String,
    #[serde(default)]
    device_fp: String,
    #[serde(default)]
    agents: Vec<String>,
    #[serde(default)]
    projects: Vec<ComputerProjectInfo>,
}

/// Uses up a one-time code. Whoever tries codes is locked out for a while. Returns whose it was.
pub(crate) fn redeem_code(state: &HubState, caller: &CallerInfo, code: &str, project: &str) -> Result<String, ApiErr> {
    if let Some(retry) = state.access_shield.remaining_auto_ban(caller.ip) {
        return Err((
            StatusCode::TOO_MANY_REQUESTS,
            Json(json!({"code": "ERR:RATE_LIMITED", "error": "too many invalid codes", "retry_after": retry})),
        ));
    }
    match state.db.consume_computer_code(code, project).map_err(err_500)? {
        Ok(user_id) => Ok(user_id),
        Err("ERR:CODE_EXPIRED") => Err(api_err(
            StatusCode::GONE,
            "ERR:CODE_EXPIRED",
            "this code was already used or is too old; get a new one in Skein",
        )),
        Err(_) => {
            let _ = state.access_shield.record_auth_failure(caller.ip);
            Err(api_err(StatusCode::BAD_REQUEST, "ERR:CODE_INVALID", "this code is not valid; get a new one in Skein"))
        }
    }
}

async fn connect_computer(
    State(state): State<Arc<HubState>>,
    headers: HeaderMap,
    caller: Option<Extension<CallerInfo>>,
    Json(req): Json<ConnectComputerRequest>,
) -> Result<(StatusCode, Json<Value>), ApiErr> {
    let caller = caller.map(|c| c.0).unwrap_or_default();
    let name = req.name.trim();
    if name.is_empty() {
        return Err(api_err(
            StatusCode::BAD_REQUEST,
            "ERR:BAD_REQUEST",
            "computer name is required",
        ));
    }
    let owner_user_id = redeem_code(&state, &caller, &req.code, "")?;

    let owner = state.db.get_user_summary(&owner_user_id).ok().flatten();
    let is_member = owner.as_ref().is_some_and(|u| u.role == "member");
    if is_member && state.db.is_fingerprint_taken(&req.device_fp, &owner_user_id).map_err(err_500)? {
        return Err(api_err(
            StatusCode::CONFLICT,
            "ERR:COMPUTER_TAKEN",
            "this computer is already connected by someone else; they have to remove it first",
        ));
    }
    let name = &match owner.as_ref().filter(|_| is_member) {
        Some(user) => crate::guest::worker_name(&state, user, name)?,
        None => name.to_string(),
    };
    let owner_name = owner.map_or_else(|| "Owner".to_string(), |u| u.name);
    let (computer_id, runner_id, api_key, wake_key) = state
        .db
        .connect_computer(
            &owner_user_id,
            &owner_name,
            name,
            if req.os.trim().is_empty() { "unknown" } else { req.os.trim() },
            &req.public_nkey,
            &req.device_fp,
            &req.agents,
            &req.projects,
            &state.master_key,
        )
        .map_err(err_500)?;

    let (nats_url, nats_token) = {
        let cfg = state.config.read().unwrap();
        // Only hand out NATS connection details to local/LAN/Tailscale callers (NATS is never public!).
        // Nor to a member's computer: NATS knows no projects, its token opens every message.
        if caller.is_local && state.nats.is_some() && !is_member {
            (Some(cfg.hub.nats_url.clone()), cfg.hub.nats_token.clone())
        } else {
            (None, None)
        }
    };
    let hub_url = effective_base_url(&headers, &state);

    state.emit_event(
        "computer_connected",
        "global",
        json!({
            "computer_id": computer_id,
            "runner_id": runner_id,
            "name": name,
            "os": req.os,
            "owner": owner_name
        }),
    );

    Ok((
        StatusCode::CREATED,
        Json(json!({
            "computer_id": computer_id,
            "runner_id": runner_id,
            "api_key": api_key,
            "wake_key": wake_key,
            "nats_url": nats_url,
            "nats_token": nats_token,
            "hub_url": hub_url,
            "owner_name": owner_name,
            "is_member": is_member,
            // What a wake calls this person, so that the computer knows whose words may change its files.
            "owner_key": if is_member { format!("user:{owner_user_id}") } else { "host".to_string() }
        })),
    ))
}

async fn list_computers(
    State(state): State<Arc<HubState>>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiErr> {
    let member = signed_in_member(&state, &headers, &Method::GET)?;
    if member.is_none() {
        require_owner_session_or_admin(&state, &headers, &Method::GET, "/api/v1/computers", b"")?;
    }
    let mut computers = state.db.list_computers(member.as_ref().map(|u| u.id.as_str())).map_err(err_500)?;
    let me = authenticate_session_cookie(&state, &headers, &Method::GET, false)?.map(|(user, _)| user.id);
    for c in &mut computers {
        c.mine = me.as_deref() == Some(c.owner_id.as_str());
    }
    Ok(Json(json!({ "computers": computers })))
}

/// Whether this caller may turn an agent on (`on`) or off on that computer. On: only the person whose computer it is,
/// signed in, in a browser. Off: also the owner of the Hub. Never a key, an invite or another member.
pub(crate) fn may_switch_agents(state: &HubState, headers: &HeaderMap, ctx: &IdentityContext, runner_id: &str, on: bool) -> bool {
    // shortcut: a Hub without accounts cannot tell its one person from a key, so everybody there may. Sign-in ends that.
    if ctx.key_fp == "open" {
        return true;
    }
    let Some(user) = read_session_cookie(headers).and_then(|raw| state.db.authenticate_web_session(&raw).ok().flatten()).map(|(u, _)| u)
    else {
        return false;
    };
    let owns_hub = user.role == "owner" || user.role == "backup";
    match state.db.owner_of_worker(runner_id) {
        Ok(Some(owner)) if !owner.is_empty() => owner == user.id || (!on && owns_hub),
        // Connected with the Hub's own key, before computers had owners.
        Ok(_) => owns_hub,
        Err(_) => false,
    }
}

#[derive(Deserialize, Serialize)]
struct StartWith {
    #[serde(default)]
    model: String,
    #[serde(default)]
    effort: String,
}

#[derive(Deserialize, Serialize)]
struct SwitchAgents {
    project: String,
    /// The program, and whether messages may start it.
    #[serde(default)]
    agents: HashMap<String, bool>,
    /// The program, and the model and effort Skein starts it with on this computer. Empty: as the program decides.
    #[serde(default)]
    start_with: HashMap<String, StartWith>,
}

/// Turns agents of one computer on or off for one project. Every agent named counts as decided.
async fn switch_agents(
    State(state): State<Arc<HubState>>,
    Path(runner_id): Path<String>,
    headers: HeaderMap,
    Json(req): Json<SwitchAgents>,
) -> Result<Json<Value>, ApiErr> {
    let path = format!("/api/v1/runners/{runner_id}/agents");
    let body = serde_json::to_vec(&req).unwrap_or_default();
    let ctx = match authenticate_session_cookie(&state, &headers, &Method::PUT, false)? {
        Some((user, _)) => user_to_identity_context(&user, vec![]),
        None => authorize(&state, &headers, &Method::PUT, &path, &body, None, true)?,
    };
    let workers = state.db.list_wake_runners(Some(&req.project)).map_err(err_500)?;
    let Some(worker) = workers.iter().find(|r| r.runner_id == runner_id) else {
        return Err(api_err(StatusCode::NOT_FOUND, "ERR:NOT_FOUND", "this computer does not work in that project"));
    };
    let agents: HashMap<String, bool> = req.agents.iter().map(|(a, on)| (skein_core::skills::canonical_runtime(a), *on)).collect();
    if let Some(unknown) = agents.keys().find(|a| !worker.found.contains(a)) {
        return Err(api_err(StatusCode::BAD_REQUEST, "ERR:BAD_REQUEST", format!("the computer has no `{unknown}`, or does not allow it")));
    }
    for on in [true, false] {
        if agents.values().any(|v| *v == on) && !may_switch_agents(&state, &headers, &ctx, &runner_id, on) {
            return Err(api_err(
                StatusCode::FORBIDDEN,
                "ERR:NOT_YOUR_COMPUTER",
                "Only the person whose computer it is can turn an agent on there, signed in to Skein in a browser.",
            ));
        }
    }
    // With which model and effort an agent starts there is for the owner of the computer alone, like turning it on.
    if !req.start_with.is_empty() {
        if !may_switch_agents(&state, &headers, &ctx, &runner_id, true) {
            return Err(api_err(StatusCode::FORBIDDEN, "ERR:NOT_YOUR_COMPUTER", "Only the person whose computer it is can choose how an agent starts there."));
        }
        for (program, with) in &req.start_with {
            let program = skein_core::skills::canonical_runtime(program);
            if !worker.found.contains(&program) || !skein_core::models::is_choice(&program, &with.model, &with.effort) {
                return Err(api_err(StatusCode::BAD_REQUEST, "ERR:BAD_REQUEST", format!("`{program}` cannot be started with that here")));
            }
        }
        for (program, with) in &req.start_with {
            state.db.set_agent_model(&runner_id, program, &with.model, &with.effort).map_err(err_500)?;
        }
    }
    state.db.switch_agents(&runner_id, &req.project, &agents).map_err(err_500)?;
    state.emit_event("agents_updated", &req.project, json!({ "runner_id": runner_id }));
    state.emit_event("computer_updated", "global", json!({ "runner_id": runner_id }));
    state.audit(&ctx, "hub", "http", "https", "agents.switch", &req.project, &body, 0).await;
    let on = state.db.agents_turned_on(&runner_id).map_err(err_500)?.remove(&req.project).unwrap_or_default();
    Ok(Json(json!({ "runner_id": runner_id, "project": req.project, "on": on })))
}

async fn delete_computer(
    State(state): State<Arc<HubState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Result<StatusCode, ApiErr> {
    let path = format!("/api/v1/computers/{id}");
    let not_found = || api_err(StatusCode::NOT_FOUND, "ERR:NOT_FOUND", "computer not found");
    // A computer signs itself out with its own key, as `skein uninstall` does: the key stops working at once. A key
    // can only do that to itself.
    if id == "me" {
        let ctx = authorize(&state, &headers, &Method::DELETE, &path, b"", None, false)?;
        let own = ctx.device_id.filter(|_| !ctx.is_admin).ok_or_else(not_found)?;
        if !state.db.revoke_computer(&own).map_err(err_500)? {
            return Err(not_found());
        }
        state.emit_event("computer_updated", "global", json!({ "removed": own }));
        return Ok(StatusCode::NO_CONTENT);
    }
    match signed_in_member(&state, &headers, &Method::DELETE)? {
        Some(member) if state.db.computer_owner(&id).map_err(err_500)?.as_deref() != Some(member.id.as_str()) => {
            return Err(not_found());
        }
        Some(_) => {}
        None => {
            require_owner_session_or_admin(&state, &headers, &Method::DELETE, &path, b"")?;
        }
    }
    let revoked = state.db.revoke_computer(&id).map_err(err_500)?;
    if !revoked {
        return Err(not_found());
    }
    state.emit_event("computer_updated", "global", json!({ "removed": id }));
    Ok(StatusCode::NO_CONTENT)
}

// =========================================================================
// Wave 3: Encryption Settings, Recovery Key Rotation, Export & 64 GB Storage
// =========================================================================

/// Files an older, unencrypted Hub leaves behind until the owner deletes them. The settings are in the database now.
const READABLE_LEFTOVERS: [&str; 9] = [
    "skein.sqlite3.plaintext.bak",
    "audit.jsonl",
    "hub_settings.json",
    "memory_config.json",
    "access_policy.json",
    "email_config.json",
    "byom_keys.json",
    "cf_vault.json",
    "email_vault.json",
];

async fn get_encryption_settings(
    State(state): State<Arc<HubState>>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiErr> {
    require_owner_session_or_admin(
        &state,
        &headers,
        &Method::GET,
        "/api/v1/settings/encryption",
        b"",
    )?;
    let recovery_key_at = read_recovery_wrap_meta(&state.data_dir).map(|m| m.created_at);
    let plaintext_backup_present = READABLE_LEFTOVERS.iter().any(|f| state.data_dir.join(f).exists());
    let move_progress = state.auth.move_progress.read().unwrap().clone();
    Ok(Json(json!({
        "key_outside_data": state.key_outside_data,
        "sqlcipher_active": *state.auth.sqlcipher_active.read().unwrap(),
        "nats_encrypted": *state.auth.nats_encrypted.read().unwrap(),
        "recovery_key_at": recovery_key_at,
        "plaintext_backup_present": plaintext_backup_present,
        "move": move_progress
    })))
}

#[derive(Deserialize)]
struct RotateRecoveryKeyRequest {
    password: String,
}

async fn rotate_recovery_key(
    State(state): State<Arc<HubState>>,
    headers: HeaderMap,
    Json(req): Json<RotateRecoveryKeyRequest>,
) -> Result<Json<Value>, ApiErr> {
    let (_ctx, maybe_user) = require_owner_session_or_admin(
        &state,
        &headers,
        &Method::POST,
        "/api/v1/settings/encryption/recovery-key",
        b"",
    )?;
    if let Some(u) = maybe_user {
        let rec = state
            .db
            .get_user_record(&u.id)
            .map_err(err_500)?
            .ok_or_else(|| api_err(StatusCode::UNAUTHORIZED, "ERR:AUTH_REQUIRED", "user not found"))?;
        if !rec.password_hash.is_empty() && !verify_password(&req.password, &rec.password_hash) {
            return Err(api_err(
                StatusCode::UNAUTHORIZED,
                "ERR:INVALID_CREDENTIALS",
                "password did not match",
            ));
        }
    }
    let new_rk = generate_recovery_key();
    let meta = write_recovery_wrap(&state.data_dir, &state.master_key, &new_rk).map_err(err_500)?;
    Ok(Json(json!({
        "recovery_key": new_rk,
        "recovery_key_at": meta.created_at
    })))
}

#[derive(Deserialize)]
struct RemovePlaintextRequest {
    confirm: bool,
}

async fn remove_plaintext_backup(
    State(state): State<Arc<HubState>>,
    headers: HeaderMap,
    Json(req): Json<RemovePlaintextRequest>,
) -> Result<StatusCode, ApiErr> {
    require_owner_session_or_admin(
        &state,
        &headers,
        &Method::POST,
        "/api/v1/settings/encryption/remove-plaintext",
        b"",
    )?;
    if !req.confirm {
        return Err(api_err(
            StatusCode::BAD_REQUEST,
            "ERR:BAD_REQUEST",
            "pass confirm=true to remove the plaintext backup",
        ));
    }
    for path in READABLE_LEFTOVERS.map(|f| state.data_dir.join(f)) {
        if path.exists() {
            std::fs::remove_file(&path).map_err(err_500)?;
        }
    }
    Ok(StatusCode::NO_CONTENT)
}

async fn export_all_user_data(
    State(state): State<Arc<HubState>>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiErr> {
    let maybe_session = authenticate_session_cookie(&state, &headers, &Method::GET, false)?;
    let projects: Vec<(String, Option<InviteScopes>)> = match maybe_session {
        Some((user, _)) if user.role == "member" => {
            user.projects.into_iter().map(|m| (m.slug, Some(m.scopes))).collect()
        }
        session => {
            if session.is_none() {
                authorize(&state, &headers, &Method::GET, "/api/v1/export", b"", None, true)?;
            }
            let slugs = state.db.list_project_slugs().map_err(err_500)?;
            slugs.into_iter().map(|s| (s, None)).collect()
        }
    };

    let mut exported_projects = Vec::new();
    for (slug, scopes) in projects {
        if let Ok(bundle) = build_project_export(&state, &slug, scopes.as_ref()) {
            exported_projects.push(bundle);
        }
    }
    Ok(Json(json!({
        "schema": "skein.export.v1",
        "exported_at": Utc::now().to_rfc3339(),
        "projects": exported_projects
    })))
}

async fn export_one_project(
    State(state): State<Arc<HubState>>,
    Path(project): Path<String>,
    headers: HeaderMap,
    guest: Option<Extension<crate::guest::Guest>>,
) -> Result<Response, ApiErr> {
    let path = format!("/api/v1/projects/{project}/export");
    authorize(&state, &headers, &Method::GET, &path, b"", Some(&project), false)?;
    let scopes = guest.map(|g| g.0 .0.scopes.clone());
    crate::project_import::export_one_project_response(state, project, scopes).await
}

/// `scopes` limits the export to what an invited person may read; `None` is the owner.
fn build_project_export(state: &HubState, project: &str, scopes: Option<&InviteScopes>) -> anyhow::Result<Value> {
    crate::project_import::build_project_export(state, project, scopes)
}

async fn get_storage_summary(
    State(state): State<Arc<HubState>>,
    headers: HeaderMap,
) -> Result<Json<StorageSummary>, ApiErr> {
    require_owner_session_or_admin(&state, &headers, &Method::GET, "/api/v1/storage/summary", b"")?;
    let max_bytes = *state.scratch_max_bytes.read().unwrap();
    let summary = state.db.storage_summary(max_bytes).map_err(err_500)?;
    Ok(Json(summary))
}

async fn purge_storage_overflow(
    State(state): State<Arc<HubState>>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiErr> {
    require_owner_session_or_admin(
        &state,
        &headers,
        &Method::POST,
        "/api/v1/storage/purge-overflow",
        b"",
    )?;
    let removed = state.db.purge_all_overflow_scratch().map_err(err_500)?;
    let freed_bytes: u64 = removed.iter().map(|o| o.stored_bytes).sum();
    let count = removed.len();
    for obj in removed {
        state.remove_scratch_storage(&obj).await;
    }
    let max_bytes = *state.scratch_max_bytes.read().unwrap();
    let summary = state.db.storage_summary(max_bytes).map_err(err_500)?;
    Ok(Json(json!({
        "purged_count": count,
        "freed_bytes": freed_bytes,
        "summary": summary
    })))
}

#[cfg(test)]
mod tests {
    use super::safe_return_to;

    #[test]
    fn signing_in_never_leads_away_from_the_hub() {
        assert_eq!(safe_return_to(Some("/settings?tab=account")), "/settings?tab=account");
        for away in ["https://other.site", "//other.site", "/\\other.site", "/\t/other.site", "/\n/other.site", "other.site"] {
            assert_eq!(safe_return_to(Some(away)), "/", "{away:?}");
        }
    }
}
