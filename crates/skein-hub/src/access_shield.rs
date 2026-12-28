//! Core-Unified Access Shield & Cloudflare Security API Controls (`CONTRACTS.md` Section 10.12).
//!
//! Runs identically on Self-Hosted Hubs (including free Cloudflare Tunnel + Cloudflare WARP)
//! and Skein Cloud (`/dashboard`). Enforces:
//! - Real-caller IP & country extraction from trusted proxies (`CF-Connecting-IP`, `X-Forwarded-For`, `CF-IPCountry`)
//! - Access modes: `local_only | external | ip_allowlist | warp_only | paused`
//! - IP blocklist (wins), IP allowlist, country/geo allow & block lists, automatic login-failure bans
//! - Cloudflare Access / WARP RS256 JWT verification (`Cf-Access-Jwt-Assertion`) with cached JWKS
//! - Live Cloudflare Zone Security API sync/import + portable JSON security profile export/import

use axum::{
    body::Bytes,
    extract::{ConnectInfo, MatchedPath, Request, State},
    http::{HeaderMap, Method, StatusCode},
    middleware::Next,
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use chrono::Utc;
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::{HashMap, VecDeque};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::{Arc, RwLock};

use skein_core::{
    auth::{ip_matches_any, is_local_or_tailscale_ip, normalize_ip, verify_rs256_jwt, CidrBlock, JwksDocument},
    crypto,
    types::*,
};

use crate::guest::{api_err, ApiErr};
use crate::server::{authorize, err_500, HubState};

const MAX_RECENTLY_BLOCKED: usize = 50;
const JWKS_CACHE_TTL_SECS: i64 = 900; // 15 min

/// Resolved request metadata attached by `enforce_access_shield`.
#[derive(Debug, Clone)]
pub struct CallerInfo {
    pub ip: IpAddr,
    pub peer_ip: IpAddr,
    pub via_trusted_proxy: bool,
    pub forwarded: bool,
    pub country: String,
    pub is_https: bool,
}

impl Default for CallerInfo {
    fn default() -> Self {
        Self {
            ip: IpAddr::V4(Ipv4Addr::LOCALHOST),
            peer_ip: IpAddr::V4(Ipv4Addr::LOCALHOST),
            via_trusted_proxy: false,
            forwarded: false,
            country: String::new(),
            is_https: false,
        }
    }
}

struct CachedJwks {
    team_domain: String,
    fetched_at: i64,
    doc: JwksDocument,
}

/// Live in-memory state for the Access Shield (policy + auto-bans + recently blocked + JWKS cache).
pub struct AccessShieldState {
    pub policy: RwLock<AccessPolicy>,
    /// Temporary automatic bans (`ip -> unban_epoch`).
    pub auto_bans: RwLock<HashMap<String, i64>>,
    /// Sliding failure timestamps per IP (`ip -> vec of epoch secs`).
    pub auth_failures: RwLock<HashMap<String, Vec<i64>>>,
    /// Ring buffer of most recent blocked requests for `/dashboard`.
    pub recently_blocked: RwLock<VecDeque<BlockedIpEvent>>,
    /// Cached Cloudflare Access JWKS per team domain.
    jwks_cache: RwLock<Option<CachedJwks>>,
}

impl AccessShieldState {
    pub fn new(policy: AccessPolicy) -> Self {
        Self {
            policy: RwLock::new(policy),
            auto_bans: RwLock::new(HashMap::new()),
            auth_failures: RwLock::new(HashMap::new()),
            recently_blocked: RwLock::new(VecDeque::with_capacity(MAX_RECENTLY_BLOCKED)),
            jwks_cache: RwLock::new(None),
        }
    }

    /// Injects a pre-loaded JWKS document for deterministic offline tests.
    pub fn set_test_jwks(&self, team_domain: &str, doc: JwksDocument) {
        let mut guard = self.jwks_cache.write().unwrap();
        *guard = Some(CachedJwks {
            team_domain: normalize_team_domain(team_domain),
            fetched_at: Utc::now().timestamp() + 86_400,
            doc,
        });
    }

    pub fn record_blocked(&self, ip: IpAddr, country: &str, path: &str, reason: &str) {
        let mut ring = self.recently_blocked.write().unwrap();
        if ring.len() >= MAX_RECENTLY_BLOCKED {
            ring.pop_back();
        }
        ring.push_front(BlockedIpEvent {
            ip: ip.to_string(),
            country: country.to_string(),
            path: path.to_string(),
            reason: reason.to_string(),
            at: Utc::now().to_rfc3339(),
        });
    }

    /// Records a failed auth attempt; if `auto_ban` threshold is crossed, bans the IP and returns `Some(retry_after)`.
    pub fn record_auth_failure(&self, ip: IpAddr) -> Option<u64> {
        let cfg = self.policy.read().unwrap().auto_ban.clone();
        if !cfg.enabled || cfg.max_failures == 0 {
            return None;
        }
        let now = Utc::now().timestamp();
        let key = normalize_ip(ip).to_string();
        let mut map = self.auth_failures.write().unwrap();
        let entries = map.entry(key.clone()).or_default();
        entries.retain(|&ts| now - ts <= cfg.window_secs as i64);
        entries.push(now);
        if entries.len() as u32 >= cfg.max_failures {
            let until = now + cfg.ban_secs as i64;
            self.auto_bans.write().unwrap().insert(key, until);
            entries.clear();
            return Some(cfg.ban_secs);
        }
        None
    }

    /// Checks whether an IP is currently auto-banned; returns remaining `retry_after` seconds if banned.
    pub fn remaining_auto_ban(&self, ip: IpAddr) -> Option<u64> {
        let key = normalize_ip(ip).to_string();
        let now = Utc::now().timestamp();
        let mut bans = self.auto_bans.write().unwrap();
        if let Some(&until) = bans.get(&key) {
            if until > now {
                return Some((until - now) as u64);
            }
            bans.remove(&key);
        }
        None
    }

    pub fn clear_auto_ban(&self, ip_str: &str) {
        let norm = ip_str
            .trim()
            .parse::<IpAddr>()
            .map(|ip| normalize_ip(ip).to_string())
            .unwrap_or_else(|_| ip_str.trim().to_string());
        self.auto_bans.write().unwrap().remove(&norm);
        self.auth_failures.write().unwrap().remove(&norm);
    }

    pub fn is_public_hub(&self) -> bool {
        let policy = self.policy.read().unwrap();
        if std::env::var("SKEIN_CLOUD_MODE")
            .ok()
            .is_some_and(|v| matches!(v.as_str(), "1" | "true" | "yes"))
        {
            return true;
        }
        let pub_url = policy.public_url.trim().to_ascii_lowercase();
        if pub_url.is_empty() {
            return false;
        }
        // Consider non-localhost/non-LAN public URLs as public Hubs
        !(pub_url.contains("://localhost")
            || pub_url.contains("://127.0.0.1")
            || pub_url.contains("://[::1]"))
    }

    async fn get_cf_access_jwks(&self, team_domain: &str) -> Result<JwksDocument, String> {
        let norm = normalize_team_domain(team_domain);
        if norm.is_empty() {
            return Err("Cloudflare Access team_domain is not configured".to_string());
        }
        let now = Utc::now().timestamp();
        if let Some(cached) = self.jwks_cache.read().unwrap().as_ref() {
            if cached.team_domain == norm && now - cached.fetched_at < JWKS_CACHE_TTL_SECS {
                return Ok(cached.doc.clone());
            }
        }
        let url = if norm.starts_with("http://") || norm.starts_with("https://") {
            format!("{}/cdn-cgi/access/certs", norm.trim_end_matches('/'))
        } else {
            format!("https://{norm}/cdn-cgi/access/certs")
        };
        let client = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(5))
            .build()
            .map_err(|e| e.to_string())?;
        let resp = client
            .get(&url)
            .send()
            .await
            .map_err(|e| format!("fetching Cloudflare Access JWKS from {url}: {e}"))?;
        if !resp.status().is_success() {
            return Err(format!("Cloudflare Access JWKS returned HTTP {}", resp.status()));
        }
        let doc: JwksDocument = resp
            .json()
            .await
            .map_err(|e| format!("parsing Cloudflare Access JWKS: {e}"))?;
        *self.jwks_cache.write().unwrap() = Some(CachedJwks {
            team_domain: norm,
            fetched_at: now,
            doc: doc.clone(),
        });
        Ok(doc)
    }
}

fn normalize_team_domain(raw: &str) -> String {
    raw.trim()
        .trim_end_matches('/')
        .to_ascii_lowercase()
}

pub fn is_cloud_mode() -> bool {
    std::env::var("SKEIN_CLOUD_MODE")
        .ok()
        .is_some_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes"))
}

/// Resolves real caller IP, country, and HTTPS status using ONLY configured trusted proxies (or `SKEIN_CLOUD_MODE=1`).
pub fn resolve_caller_info(
    headers: &HeaderMap,
    peer_ip: IpAddr,
    policy: &AccessPolicy,
) -> CallerInfo {
    let norm_peer = normalize_ip(peer_ip);
    let via_trusted = is_cloud_mode() || ip_matches_any(norm_peer, &policy.trusted_proxies);

    let forwarded_ip = if via_trusted {
        headers
            .get("cf-connecting-ip")
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.trim().parse::<IpAddr>().ok())
            .or_else(|| {
                headers
                    .get("x-forwarded-for")
                    .and_then(|v| v.to_str().ok())
                    .and_then(|s| s.split(',').next())
                    .and_then(|s| s.trim().parse::<IpAddr>().ok())
            })
            .map(normalize_ip)
    } else {
        None
    };
    let forwarded = forwarded_ip.is_some();
    let ip = forwarded_ip.unwrap_or(norm_peer);

    let country = if via_trusted {
        headers
            .get("cf-ipcountry")
            .and_then(|v| v.to_str().ok())
            .map(|s| s.trim().to_ascii_uppercase())
            .filter(|s| s.len() == 2 && s != "XX" && s != "T1")
            .unwrap_or_default()
    } else {
        String::new()
    };

    let is_https = (via_trusted
        && headers
            .get("x-forwarded-proto")
            .and_then(|v| v.to_str().ok())
            .is_some_and(|p| p.trim().eq_ignore_ascii_case("https")))
        || policy.public_url.trim().to_ascii_lowercase().starts_with("https://");

    CallerInfo {
        ip,
        peer_ip: norm_peer,
        via_trusted_proxy: via_trusted,
        forwarded,
        country,
        is_https,
    }
}

/// Middleware enforcing the Core-Unified Access Shield on every incoming request.
pub(crate) async fn enforce_access_shield(
    State(state): State<Arc<HubState>>,
    mut req: Request,
    next: Next,
) -> Response {
    let route = req
        .extensions()
        .get::<MatchedPath>()
        .map(|m| m.as_str().to_string())
        .unwrap_or_else(|| req.uri().path().to_string());

    let peer_ip = req
        .extensions()
        .get::<ConnectInfo<SocketAddr>>()
        .map(|c| c.0.ip())
        .unwrap_or(IpAddr::V4(Ipv4Addr::LOCALHOST));

    let policy = state.access_shield.policy.read().unwrap().clone();
    let caller = resolve_caller_info(req.headers(), peer_ip, &policy);
    req.extensions_mut().insert(caller.clone());

    // Always allow `/healthz` for Docker/Kubernetes/Cloudflare healthchecks
    if route == "/healthz" {
        return next.run(req).await;
    }

    let is_loopback_direct = caller.ip.is_loopback() && !caller.forwarded;

    // 1. Paused kill-switch (blocks everything except direct localhost recovery or owner access settings)
    if policy.access_mode == "paused" && !is_loopback_direct && !route.starts_with("/api/v1/settings/access") {
        state.access_shield.record_blocked(caller.ip, &caller.country, &route, "hub_paused");
        return api_err(
            StatusCode::SERVICE_UNAVAILABLE,
            "ERR:HUB_PAUSED",
            "this Skein Hub is currently paused by its owner",
        )
        .into_response();
    }

    // 2. Explicit IP Blocklist always wins (except direct loopback)
    if !is_loopback_direct && ip_matches_any(caller.ip, &policy.ip_blocklist) {
        state.access_shield.record_blocked(caller.ip, &caller.country, &route, "ip_blocklist");
        return api_err(
            StatusCode::FORBIDDEN,
            "ERR:IP_BLOCKED",
            "access refused by Hub IP blocklist",
        )
        .into_response();
    }

    // 3. Automatic temporary ban from repeated failed sign-ins
    if !is_loopback_direct {
        if let Some(retry_after) = state.access_shield.remaining_auto_ban(caller.ip) {
            state.access_shield.record_blocked(caller.ip, &caller.country, &route, "auto_ban");
            return (
                StatusCode::TOO_MANY_REQUESTS,
                Json(json!({
                    "code": "ERR:RATE_LIMITED",
                    "error": "too many failed attempts; temporarily blocked",
                    "retry_after": retry_after
                })),
            )
                .into_response();
        }
    }

    // 4. Country / Geo Block & Allow lists (when Cloudflare provides `CF-IPCountry`)
    if !caller.country.is_empty() && !is_loopback_direct {
        let blocked = policy
            .geo_block_countries
            .iter()
            .any(|c| c.eq_ignore_ascii_case(&caller.country));
        if blocked {
            state.access_shield.record_blocked(caller.ip, &caller.country, &route, "geo_block");
            return api_err(
                StatusCode::FORBIDDEN,
                "ERR:GEO_BLOCKED",
                format!("access from region '{}' is blocked by Hub policy", caller.country),
            )
            .into_response();
        }
        if !policy.geo_allow_countries.is_empty()
            && !policy
                .geo_allow_countries
                .iter()
                .any(|c| c.eq_ignore_ascii_case(&caller.country))
        {
            state.access_shield.record_blocked(caller.ip, &caller.country, &route, "geo_not_allowed");
            return api_err(
                StatusCode::FORBIDDEN,
                "ERR:GEO_BLOCKED",
                format!("region '{}' is not in the Hub's allowed country list", caller.country),
            )
            .into_response();
        }
    }

    // 5. Mode-specific enforcement (`local_only` / `ip_allowlist` / `warp_only`)
    match policy.access_mode.as_str() {
        "local_only" => {
            if !is_local_or_tailscale_ip(caller.ip) {
                state.access_shield.record_blocked(caller.ip, &caller.country, &route, "local_only");
                return api_err(
                    StatusCode::FORBIDDEN,
                    "ERR:IP_BLOCKED",
                    "this Hub is restricted to local network access only",
                )
                .into_response();
            }
        }
        "ip_allowlist" => {
            // Loopback and local/Tailscale stay allowed so self-hosters never lock out their LAN/server,
            // UNLESS we are in cloud mode (where only loopback direct is exempt).
            let local_exempt = if is_cloud_mode() {
                is_loopback_direct
            } else {
                is_local_or_tailscale_ip(caller.ip)
            };
            if !local_exempt
                && !policy.ip_allowlist.is_empty()
                && !ip_matches_any(caller.ip, &policy.ip_allowlist)
            {
                state.access_shield.record_blocked(caller.ip, &caller.country, &route, "ip_not_allowed");
                return api_err(
                    StatusCode::FORBIDDEN,
                    "ERR:IP_BLOCKED",
                    "your IP address is not on this Hub's allowlist",
                )
                .into_response();
            }
        }
        _ => {}
    }

    // 6. Cloudflare Access / WARP JWT Verification (when `warp_only` OR `cloudflare.access_enabled`)
    let require_cf_access = policy.access_mode == "warp_only" || policy.cloudflare.access_enabled;
    if require_cf_access && !is_loopback_direct {
        let jwt = req
            .headers()
            .get("cf-access-jwt-assertion")
            .and_then(|v| v.to_str().ok())
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let Some(token) = jwt else {
            state.access_shield.record_blocked(caller.ip, &caller.country, &route, "warp_missing_jwt");
            return api_err(
                StatusCode::FORBIDDEN,
                "ERR:WARP_REQUIRED",
                "Cloudflare WARP / Zero Trust Access authentication is required for this Hub",
            )
            .into_response();
        };
        let jwks = match state
            .access_shield
            .get_cf_access_jwks(&policy.cloudflare.team_domain)
            .await
        {
            Ok(d) => d,
            Err(e) => {
                state.access_shield.record_blocked(caller.ip, &caller.country, &route, "warp_jwks_err");
                return api_err(
                    StatusCode::FORBIDDEN,
                    "ERR:WARP_REQUIRED",
                    format!("unable to verify Cloudflare Access certificate: {e}"),
                )
                .into_response();
            }
        };
        let expected_iss = if policy.cloudflare.team_domain.trim().is_empty() {
            None
        } else {
            let td = normalize_team_domain(&policy.cloudflare.team_domain);
            Some(if td.starts_with("http://") || td.starts_with("https://") {
                td
            } else {
                format!("https://{td}")
            })
        };
        let expected_aud = if policy.cloudflare.aud.trim().is_empty() {
            None
        } else {
            Some(policy.cloudflare.aud.trim())
        };
        if let Err(e) = verify_rs256_jwt(
            token,
            &jwks,
            expected_aud,
            expected_iss.as_deref(),
            Utc::now().timestamp(),
        ) {
            state.access_shield.record_blocked(caller.ip, &caller.country, &route, "warp_invalid_jwt");
            return api_err(
                StatusCode::FORBIDDEN,
                "ERR:WARP_REQUIRED",
                format!("invalid Cloudflare Access / WARP assertion: {e}"),
            )
            .into_response();
        }
    }

    next.run(req).await
}

// =========================================================================
// Routes: `/api/v1/settings/access*` & Cloudflare Security API Sync/Import
// =========================================================================

pub fn access_router() -> Router<Arc<HubState>> {
    Router::new()
        .route(
            "/api/v1/settings/access",
            get(get_access_settings).patch(patch_access_settings),
        )
        .route("/api/v1/settings/access/unblock", post(unblock_ip))
        .route("/api/v1/settings/access/export", get(export_access_profile))
        .route("/api/v1/settings/access/import", post(import_access_profile))
        .route(
            "/api/v1/settings/access/cloudflare/sync",
            post(sync_cloudflare_security),
        )
        .route(
            "/api/v1/settings/access/cloudflare/import",
            post(import_cloudflare_security),
        )
}

fn validate_cidr_list(items: &[String]) -> Result<Vec<String>, ApiErr> {
    let mut out = Vec::with_capacity(items.len());
    for raw in items {
        let s = raw.trim();
        if s.is_empty() {
            continue;
        }
        CidrBlock::parse(s).map_err(|e| {
            api_err(
                StatusCode::BAD_REQUEST,
                "ERR:BAD_REQUEST",
                format!("invalid IP or CIDR '{s}': {e}"),
            )
        })?;
        out.push(s.to_string());
    }
    Ok(out)
}

fn validate_country_list(items: &[String]) -> Result<Vec<String>, ApiErr> {
    let mut out = Vec::with_capacity(items.len());
    for raw in items {
        let code = raw.trim().to_ascii_uppercase();
        if code.is_empty() {
            continue;
        }
        if code.len() != 2 || !code.chars().all(|c| c.is_ascii_alphabetic()) {
            return Err(api_err(
                StatusCode::BAD_REQUEST,
                "ERR:BAD_REQUEST",
                format!("invalid ISO-3166 alpha-2 country code '{raw}'"),
            ));
        }
        out.push(code);
    }
    Ok(out)
}

fn build_access_response(state: &HubState, caller: &CallerInfo) -> Value {
    let mut policy = state.access_shield.policy.read().unwrap().clone();
    policy.cloudflare.api_token_configured =
        crypto::has_cf_api_token(&state.data_dir, &state.master_key);
    let recently_blocked: Vec<BlockedIpEvent> = state
        .access_shield
        .recently_blocked
        .read()
        .unwrap()
        .iter()
        .cloned()
        .collect();
    json!({
        "deployment_mode": if is_cloud_mode() { "cloud" } else { "self_host" },
        "access_mode": policy.access_mode,
        "public_url": policy.public_url,
        "backup_local_only": policy.backup_local_only,
        "trusted_proxies": policy.trusted_proxies,
        "caller_ip": caller.ip.to_string(),
        "caller_country": caller.country,
        "ip_allowlist": policy.ip_allowlist,
        "ip_blocklist": policy.ip_blocklist,
        "geo_allow_countries": policy.geo_allow_countries,
        "geo_block_countries": policy.geo_block_countries,
        "auto_ban": policy.auto_ban,
        "cloudflare": policy.cloudflare,
        "recently_blocked": recently_blocked
    })
}

async fn get_access_settings(
    State(state): State<Arc<HubState>>,
    headers: HeaderMap,
    caller: Option<axum::Extension<CallerInfo>>,
) -> Result<Json<Value>, ApiErr> {
    authorize(
        &state,
        &headers,
        &Method::GET,
        "/api/v1/settings/access",
        b"",
        None,
        true,
    )?;
    let caller = caller.map(|c| c.0).unwrap_or_default();
    Ok(Json(build_access_response(&state, &caller)))
}

#[derive(Deserialize)]
struct PatchCloudflareInput {
    #[serde(default)]
    access_enabled: Option<bool>,
    #[serde(default)]
    team_domain: Option<String>,
    #[serde(default)]
    aud: Option<String>,
    #[serde(default)]
    require_warp: Option<bool>,
    #[serde(default)]
    tunnel_configured: Option<bool>,
    #[serde(default)]
    zone_id: Option<String>,
    /// Write-only Cloudflare API token (stored sealed; empty string clears it).
    #[serde(default)]
    api_token: Option<String>,
    #[serde(default)]
    security_level: Option<String>,
    #[serde(default)]
    min_tls_version: Option<String>,
    #[serde(default)]
    always_use_https: Option<bool>,
    #[serde(default)]
    bot_fight_mode: Option<bool>,
    #[serde(default)]
    browser_integrity_check: Option<bool>,
    #[serde(default)]
    hsts_enabled: Option<bool>,
    #[serde(default)]
    waf_rate_limit_enabled: Option<bool>,
}

#[derive(Deserialize)]
struct PatchAccessRequest {
    #[serde(default)]
    access_mode: Option<String>,
    #[serde(default)]
    public_url: Option<String>,
    #[serde(default)]
    backup_local_only: Option<bool>,
    #[serde(default)]
    trusted_proxies: Option<Vec<String>>,
    #[serde(default)]
    ip_allowlist: Option<Vec<String>>,
    #[serde(default)]
    ip_blocklist: Option<Vec<String>>,
    #[serde(default)]
    geo_allow_countries: Option<Vec<String>>,
    #[serde(default)]
    geo_block_countries: Option<Vec<String>>,
    #[serde(default)]
    auto_ban: Option<AutoBanConfig>,
    #[serde(default)]
    cloudflare: Option<PatchCloudflareInput>,
    #[serde(default)]
    force: bool,
}

async fn patch_access_settings(
    State(state): State<Arc<HubState>>,
    headers: HeaderMap,
    caller: Option<axum::Extension<CallerInfo>>,
    body: Bytes,
) -> Result<Json<Value>, ApiErr> {
    let ctx = authorize(
        &state,
        &headers,
        &Method::PATCH,
        "/api/v1/settings/access",
        &body,
        None,
        true,
    )?;
    let req: PatchAccessRequest = serde_json::from_slice(&body)
        .map_err(|e| api_err(StatusCode::BAD_REQUEST, "ERR:BAD_REQUEST", e.to_string()))?;
    let caller = caller.map(|c| c.0).unwrap_or_default();

    let mut next = state.access_shield.policy.read().unwrap().clone();
    if let Some(mode) = req.access_mode {
        let m = mode.trim().to_ascii_lowercase();
        if !matches!(
            m.as_str(),
            "local_only" | "external" | "ip_allowlist" | "warp_only" | "paused"
        ) {
            return Err(api_err(
                StatusCode::BAD_REQUEST,
                "ERR:BAD_REQUEST",
                "access_mode must be local_only, external, ip_allowlist, warp_only, or paused",
            ));
        }
        next.access_mode = m;
    }
    if let Some(u) = req.public_url {
        next.public_url = u.trim().trim_end_matches('/').to_string();
    }
    if let Some(b) = req.backup_local_only {
        next.backup_local_only = b;
    }
    if let Some(tp) = req.trusted_proxies {
        next.trusted_proxies = validate_cidr_list(&tp)?;
    }
    if let Some(al) = req.ip_allowlist {
        next.ip_allowlist = validate_cidr_list(&al)?;
    }
    if let Some(bl) = req.ip_blocklist {
        next.ip_blocklist = validate_cidr_list(&bl)?;
    }
    if let Some(ga) = req.geo_allow_countries {
        next.geo_allow_countries = validate_country_list(&ga)?;
    }
    if let Some(gb) = req.geo_block_countries {
        next.geo_block_countries = validate_country_list(&gb)?;
    }
    if let Some(ab) = req.auto_ban {
        next.auto_ban = ab;
    }
    if let Some(cf) = req.cloudflare {
        if let Some(v) = cf.access_enabled {
            next.cloudflare.access_enabled = v;
        }
        if let Some(v) = cf.team_domain {
            next.cloudflare.team_domain = normalize_team_domain(&v);
        }
        if let Some(v) = cf.aud {
            next.cloudflare.aud = v.trim().to_string();
        }
        if let Some(v) = cf.require_warp {
            next.cloudflare.require_warp = v;
        }
        if let Some(v) = cf.tunnel_configured {
            next.cloudflare.tunnel_configured = v;
        }
        if let Some(v) = cf.zone_id {
            next.cloudflare.zone_id = v.trim().to_string();
        }
        if let Some(tok) = cf.api_token {
            crypto::save_cf_api_token(&state.data_dir, &state.master_key, &tok)
                .map_err(err_500)?;
        }
        if let Some(sl) = cf.security_level {
            let s = sl.trim().to_ascii_lowercase();
            if !matches!(
                s.as_str(),
                "off" | "essentially_off" | "low" | "medium" | "high" | "under_attack"
            ) {
                return Err(api_err(
                    StatusCode::BAD_REQUEST,
                    "ERR:BAD_REQUEST",
                    "invalid security_level",
                ));
            }
            next.cloudflare.security_level = s;
        }
        if let Some(tls) = cf.min_tls_version {
            let t = tls.trim().to_string();
            if !matches!(t.as_str(), "1.2" | "1.3") {
                return Err(api_err(
                    StatusCode::BAD_REQUEST,
                    "ERR:BAD_REQUEST",
                    "min_tls_version must be 1.2 or 1.3",
                ));
            }
            next.cloudflare.min_tls_version = t;
        }
        if let Some(v) = cf.always_use_https {
            next.cloudflare.always_use_https = v;
        }
        if let Some(v) = cf.bot_fight_mode {
            next.cloudflare.bot_fight_mode = v;
        }
        if let Some(v) = cf.browser_integrity_check {
            next.cloudflare.browser_integrity_check = v;
        }
        if let Some(v) = cf.hsts_enabled {
            next.cloudflare.hsts_enabled = v;
        }
        if let Some(v) = cf.waf_rate_limit_enabled {
            next.cloudflare.waf_rate_limit_enabled = v;
        }
    }

    // Anti-lockout guard: refuse changes that would lock out the caller's own external IP unless `force: true`
    let is_loopback_direct = caller.ip.is_loopback() && !caller.forwarded;
    if !req.force && !is_loopback_direct {
        if ip_matches_any(caller.ip, &next.ip_blocklist) {
            return Err(api_err(
                StatusCode::BAD_REQUEST,
                "ERR:LOCKOUT_GUARD",
                format!(
                    "this change would block your own IP ({}); pass force=true only if intended",
                    caller.ip
                ),
            ));
        }
        if next.access_mode == "ip_allowlist"
            && !next.ip_allowlist.is_empty()
            && !is_local_or_tailscale_ip(caller.ip)
            && !ip_matches_any(caller.ip, &next.ip_allowlist)
        {
            return Err(api_err(
                StatusCode::BAD_REQUEST,
                "ERR:LOCKOUT_GUARD",
                format!(
                    "your current IP ({}) is not in ip_allowlist; add it first or pass force=true",
                    caller.ip
                ),
            ));
        }
    }

    crypto::save_access_policy(&state.data_dir, &next).map_err(err_500)?;
    *state.access_shield.policy.write().unwrap() = next;
    let resp = build_access_response(&state, &caller);
    state.emit_event("access_updated", "global", resp.clone());
    state
        .audit(
            &ctx,
            "hub",
            &caller.ip.to_string(),
            "https",
            "access.update",
            "global",
            b"",
            0,
        )
        .await;
    Ok(Json(resp))
}

#[derive(Deserialize)]
struct UnblockRequest {
    ip: String,
    #[serde(default)]
    add_to_allowlist: bool,
}

async fn unblock_ip(
    State(state): State<Arc<HubState>>,
    headers: HeaderMap,
    caller: Option<axum::Extension<CallerInfo>>,
    body: Bytes,
) -> Result<Json<Value>, ApiErr> {
    let ctx = authorize(
        &state,
        &headers,
        &Method::POST,
        "/api/v1/settings/access/unblock",
        &body,
        None,
        true,
    )?;
    let req: UnblockRequest = serde_json::from_slice(&body)
        .map_err(|e| api_err(StatusCode::BAD_REQUEST, "ERR:BAD_REQUEST", e.to_string()))?;
    let parsed: IpAddr = req.ip.trim().parse().map_err(|e| {
        api_err(
            StatusCode::BAD_REQUEST,
            "ERR:BAD_REQUEST",
            format!("invalid IP '{}': {e}", req.ip),
        )
    })?;
    let norm = normalize_ip(parsed);
    state.access_shield.clear_auto_ban(&norm.to_string());
    {
        let mut policy = state.access_shield.policy.write().unwrap();
        policy
            .ip_blocklist
            .retain(|entry| CidrBlock::parse(entry).map(|b| !b.contains(norm)).unwrap_or(true));
        if req.add_to_allowlist && !ip_matches_any(norm, &policy.ip_allowlist) {
            policy.ip_allowlist.push(norm.to_string());
        }
        crypto::save_access_policy(&state.data_dir, &policy).map_err(err_500)?;
    }
    let caller = caller.map(|c| c.0).unwrap_or_default();
    let resp = build_access_response(&state, &caller);
    state.emit_event("access_updated", "global", resp.clone());
    state
        .audit(
            &ctx,
            "hub",
            &caller.ip.to_string(),
            "https",
            "access.unblock",
            "global",
            req.ip.as_bytes(),
            0,
        )
        .await;
    Ok(Json(resp))
}

async fn export_access_profile(
    State(state): State<Arc<HubState>>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiErr> {
    authorize(
        &state,
        &headers,
        &Method::GET,
        "/api/v1/settings/access/export",
        b"",
        None,
        true,
    )?;
    let mut policy = state.access_shield.policy.read().unwrap().clone();
    // Never export secrets or ephemeral sync status
    policy.cloudflare.api_token_configured = false;
    policy.cloudflare.last_sync_at = None;
    policy.cloudflare.last_sync_ok = None;
    policy.cloudflare.last_sync_message.clear();
    Ok(Json(json!({
        "schema": "skein.access.v1",
        "exported_at": Utc::now().to_rfc3339(),
        "policy": policy
    })))
}

#[derive(Deserialize)]
struct ImportAccessProfileRequest {
    #[serde(default)]
    policy: Option<AccessPolicy>,
    #[serde(flatten)]
    direct: Option<AccessPolicy>,
}

async fn import_access_profile(
    State(state): State<Arc<HubState>>,
    headers: HeaderMap,
    caller: Option<axum::Extension<CallerInfo>>,
    body: Bytes,
) -> Result<Json<Value>, ApiErr> {
    let ctx = authorize(
        &state,
        &headers,
        &Method::POST,
        "/api/v1/settings/access/import",
        &body,
        None,
        true,
    )?;
    let req: ImportAccessProfileRequest = serde_json::from_slice(&body)
        .map_err(|e| api_err(StatusCode::BAD_REQUEST, "ERR:BAD_REQUEST", e.to_string()))?;
    let mut imported = req
        .policy
        .or(req.direct)
        .ok_or_else(|| api_err(StatusCode::BAD_REQUEST, "ERR:BAD_REQUEST", "missing policy object"))?;
    imported.trusted_proxies = validate_cidr_list(&imported.trusted_proxies)?;
    imported.ip_allowlist = validate_cidr_list(&imported.ip_allowlist)?;
    imported.ip_blocklist = validate_cidr_list(&imported.ip_blocklist)?;
    imported.geo_allow_countries = validate_country_list(&imported.geo_allow_countries)?;
    imported.geo_block_countries = validate_country_list(&imported.geo_block_countries)?;
    if !matches!(
        imported.access_mode.as_str(),
        "local_only" | "external" | "ip_allowlist" | "warp_only" | "paused"
    ) {
        imported.access_mode = "external".to_string();
    }
    crypto::save_access_policy(&state.data_dir, &imported).map_err(err_500)?;
    *state.access_shield.policy.write().unwrap() = imported;
    let caller = caller.map(|c| c.0).unwrap_or_default();
    let resp = build_access_response(&state, &caller);
    state.emit_event("access_updated", "global", resp.clone());
    state
        .audit(
            &ctx,
            "hub",
            &caller.ip.to_string(),
            "https",
            "access.import",
            "global",
            b"",
            0,
        )
        .await;
    Ok(Json(resp))
}

fn cf_api_base() -> String {
    std::env::var("SKEIN_CF_API_BASE")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "https://api.cloudflare.com/client/v4".to_string())
        .trim_end_matches('/')
        .to_string()
}

/// Pushes configured Cloudflare Zone security settings directly via the Cloudflare REST API.
async fn sync_cloudflare_security(
    State(state): State<Arc<HubState>>,
    headers: HeaderMap,
    caller: Option<axum::Extension<CallerInfo>>,
) -> Result<Json<Value>, ApiErr> {
    let ctx = authorize(
        &state,
        &headers,
        &Method::POST,
        "/api/v1/settings/access/cloudflare/sync",
        b"",
        None,
        true,
    )?;
    let cf = state.access_shield.policy.read().unwrap().cloudflare.clone();
    if cf.zone_id.trim().is_empty() {
        return Err(api_err(
            StatusCode::BAD_REQUEST,
            "ERR:BAD_REQUEST",
            "configure cloudflare.zone_id before syncing",
        ));
    }
    let Some(token) = crypto::load_cf_api_token(&state.data_dir, &state.master_key) else {
        return Err(api_err(
            StatusCode::BAD_REQUEST,
            "ERR:API_KEY_REQUIRED",
            "save a scoped Cloudflare API token (Zone.Settings:Edit) before syncing",
        ));
    };

    let base = cf_api_base();
    let url = format!("{base}/zones/{}/settings", cf.zone_id.trim());
    let items = json!({
        "items": [
            { "id": "security_level", "value": cf.security_level },
            { "id": "min_tls_version", "value": cf.min_tls_version },
            { "id": "always_use_https", "value": if cf.always_use_https { "on" } else { "off" } },
            { "id": "browser_check", "value": if cf.browser_integrity_check { "on" } else { "off" } },
            {
                "id": "security_header",
                "value": {
                    "strict_transport_security": {
                        "enabled": cf.hsts_enabled,
                        "max_age": 31536000,
                        "include_subdomains": false,
                        "nosniff": true
                    }
                }
            }
        ]
    });

    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(12))
        .build()
        .map_err(err_500)?;
    let res = client
        .patch(&url)
        .bearer_auth(&token)
        .json(&items)
        .send()
        .await;

    let now = Utc::now().to_rfc3339();
    let (ok, msg) = match res {
        Ok(r) if r.status().is_success() => (
            true,
            "Cloudflare zone security settings synced successfully".to_string(),
        ),
        Ok(r) => {
            let st = r.status();
            let txt = r.text().await.unwrap_or_default();
            (
                false,
                format!("Cloudflare API returned HTTP {st}: {}", txt.chars().take(200).collect::<String>()),
            )
        }
        Err(e) => (false, format!("Cloudflare API request failed: {e}")),
    };

    {
        let mut policy = state.access_shield.policy.write().unwrap();
        policy.cloudflare.last_sync_at = Some(now);
        policy.cloudflare.last_sync_ok = Some(ok);
        policy.cloudflare.last_sync_message = msg.clone();
        let _ = crypto::save_access_policy(&state.data_dir, &policy);
    }

    let caller = caller.map(|c| c.0).unwrap_or_default();
    state
        .audit(
            &ctx,
            "hub",
            &caller.ip.to_string(),
            "https",
            "access.cf_sync",
            "global",
            msg.as_bytes(),
            0,
        )
        .await;
    Ok(Json(json!({
        "ok": ok,
        "message": msg,
        "access": build_access_response(&state, &caller)
    })))
}

/// Imports live Cloudflare Zone security settings directly from Cloudflare's REST API into the Hub GUI.
async fn import_cloudflare_security(
    State(state): State<Arc<HubState>>,
    headers: HeaderMap,
    caller: Option<axum::Extension<CallerInfo>>,
) -> Result<Json<Value>, ApiErr> {
    let ctx = authorize(
        &state,
        &headers,
        &Method::POST,
        "/api/v1/settings/access/cloudflare/import",
        b"",
        None,
        true,
    )?;
    let cf = state.access_shield.policy.read().unwrap().cloudflare.clone();
    if cf.zone_id.trim().is_empty() {
        return Err(api_err(
            StatusCode::BAD_REQUEST,
            "ERR:BAD_REQUEST",
            "configure cloudflare.zone_id before importing",
        ));
    }
    let Some(token) = crypto::load_cf_api_token(&state.data_dir, &state.master_key) else {
        return Err(api_err(
            StatusCode::BAD_REQUEST,
            "ERR:API_KEY_REQUIRED",
            "save a scoped Cloudflare API token (Zone.Settings:Read) before importing",
        ));
    };

    let base = cf_api_base();
    let url = format!("{base}/zones/{}/settings", cf.zone_id.trim());
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(12))
        .build()
        .map_err(err_500)?;
    let resp = client
        .get(&url)
        .bearer_auth(&token)
        .send()
        .await
        .map_err(|e| api_err(StatusCode::BAD_GATEWAY, "ERR:CF_API", e.to_string()))?;
    if !resp.status().is_success() {
        let st = resp.status();
        let txt = resp.text().await.unwrap_or_default();
        return Err(api_err(
            StatusCode::BAD_GATEWAY,
            "ERR:CF_API",
            format!("Cloudflare API returned HTTP {st}: {}", txt.chars().take(200).collect::<String>()),
        ));
    }
    let payload: Value = resp
        .json()
        .await
        .map_err(|e| api_err(StatusCode::BAD_GATEWAY, "ERR:CF_API", e.to_string()))?;
    let results = payload
        .get("result")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();

    let mut imported_count = 0usize;
    {
        let mut policy = state.access_shield.policy.write().unwrap();
        for item in &results {
            let id = item.get("id").and_then(|v| v.as_str()).unwrap_or("");
            let val = item.get("value");
            match id {
                "security_level" => {
                    if let Some(s) = val.and_then(|v| v.as_str()) {
                        policy.cloudflare.security_level = s.to_string();
                        imported_count += 1;
                    }
                }
                "min_tls_version" => {
                    if let Some(s) = val.and_then(|v| v.as_str()) {
                        policy.cloudflare.min_tls_version = s.to_string();
                        imported_count += 1;
                    }
                }
                "always_use_https" => {
                    if let Some(s) = val.and_then(|v| v.as_str()) {
                        policy.cloudflare.always_use_https = s == "on";
                        imported_count += 1;
                    }
                }
                "browser_check" => {
                    if let Some(s) = val.and_then(|v| v.as_str()) {
                        policy.cloudflare.browser_integrity_check = s == "on";
                        imported_count += 1;
                    }
                }
                "security_header" => {
                    if let Some(en) = val
                        .and_then(|v| v.pointer("/strict_transport_security/enabled"))
                        .and_then(|v| v.as_bool())
                    {
                        policy.cloudflare.hsts_enabled = en;
                        imported_count += 1;
                    }
                }
                _ => {}
            }
        }
        policy.cloudflare.last_sync_at = Some(Utc::now().to_rfc3339());
        policy.cloudflare.last_sync_ok = Some(true);
        policy.cloudflare.last_sync_message =
            format!("Imported {imported_count} Cloudflare zone security settings");
        let _ = crypto::save_access_policy(&state.data_dir, &policy);
    }

    let caller = caller.map(|c| c.0).unwrap_or_default();
    let resp_val = build_access_response(&state, &caller);
    state.emit_event("access_updated", "global", resp_val.clone());
    state
        .audit(
            &ctx,
            "hub",
            &caller.ip.to_string(),
            "https",
            "access.cf_import",
            "global",
            b"",
            0,
        )
        .await;
    Ok(Json(json!({
        "ok": true,
        "imported": imported_count,
        "access": resp_val
    })))
}
