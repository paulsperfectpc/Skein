//! Core-Unified Access Shield & Cloudflare Security API Controls (`CONTRACTS.md` Section 10.12).
//!
//! Runs identically on Self-Hosted Hubs (including free Cloudflare Tunnel + Cloudflare WARP)
//! and Skein Cloud (`/dashboard`). Enforces:
//! - Real-caller IP & country extraction from trusted proxies (`CF-Connecting-IP`, `X-Forwarded-For`, `CF-IPCountry`)
//! - Access modes: `local_only | external | ip_allowlist | warp_only | paused` (`paused`: only admins)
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

use crate::auth_routes::read_session_cookie;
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
    /// On the home network or Tailscale. False when a proxy hides who is really calling: seen from
    /// the Hub, the whole internet would otherwise come from the proxy's own local address.
    pub is_local: bool,
    /// A proxy sits in between, but it does not say (or we may not believe) for whom.
    pub hidden_by_proxy: bool,
    /// From outside without HTTPS: anyone on the way could read passwords and keys.
    pub readable_on_the_way: bool,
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
            is_local: false,
            hidden_by_proxy: false,
            readable_on_the_way: false,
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

/// "Only admins" is on and this is not an admin's browser. Keys do not count, agents carry them too.
pub(crate) fn shut_out(state: &HubState, policy: &AccessPolicy, headers: &HeaderMap) -> bool {
    policy.access_mode == "paused"
        && !read_session_cookie(headers)
            .and_then(|raw| state.db.authenticate_web_session(&raw).ok().flatten())
            .is_some_and(|(user, _)| matches!(user.role.as_str(), "owner" | "backup"))
}

/// Agents do not start while only admins may use the Hub: their answer could not come back in.
pub(crate) fn check_agents_allowed(state: &HubState) -> Result<(), ApiErr> {
    if state.access_shield.policy.read().unwrap().access_mode != "paused" {
        return Ok(());
    }
    Err(api_err(
        StatusCode::SERVICE_UNAVAILABLE,
        "ERR:HUB_PAUSED",
        "agents are shut out right now, because only admins can use this Hub. Change it in Settings, Access from outside",
    ))
}

/// The address the outermost trusted proxy saw. Proxies append on the right, so anything left of the
/// first unknown address is what the caller wrote themselves.
fn forwarded_for(headers: &HeaderMap, trusted: &[String]) -> Option<IpAddr> {
    let entries: Vec<&str> = headers
        .get_all("x-forwarded-for")
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(','))
        .map(str::trim)
        .collect();
    let mut seen = None;
    for raw in entries.iter().rev() {
        let ip = raw.parse::<IpAddr>().ok().or_else(|| Some(raw.parse::<SocketAddr>().ok()?.ip()))?;
        seen = Some(normalize_ip(ip));
        if !ip_matches_any(normalize_ip(ip), trusted) {
            break;
        }
    }
    seen
}

/// Works out who is calling, using proxy headers only from `trusted_proxies` (or in cloud mode), and
/// Cloudflare's headers only where Cloudflare is in front. Any other proxy passes them on unchecked.
pub fn resolve_caller_info(headers: &HeaderMap, peer_ip: IpAddr, policy: &AccessPolicy) -> CallerInfo {
    let peer_ip = normalize_ip(peer_ip);
    let via_trusted_proxy = is_cloud_mode() || ip_matches_any(peer_ip, &policy.trusted_proxies);
    let behind_cloudflare = via_trusted_proxy
        && (is_cloud_mode()
            || policy.cloudflare.tunnel_configured
            || policy.cloudflare.access_enabled
            || policy.access_mode == "warp_only");
    let text = |name: &str| headers.get(name).and_then(|v| v.to_str().ok()).map(str::trim);

    let real_ip = if behind_cloudflare {
        text("cf-connecting-ip").and_then(|s| s.parse::<IpAddr>().ok()).map(normalize_ip)
    } else {
        None
    }
    .or_else(|| via_trusted_proxy.then(|| forwarded_for(headers, &policy.trusted_proxies)).flatten());

    let forwarded = ["x-forwarded-for", "x-real-ip", "x-forwarded-proto", "x-forwarded-host", "forwarded", "cf-connecting-ip"]
        .iter()
        .any(|h| headers.contains_key(*h));
    let proxied = forwarded || (via_trusted_proxy && !peer_ip.is_loopback());
    let hidden_by_proxy = proxied && real_ip.is_none();
    let ip = real_ip.unwrap_or(peer_ip);

    let country = if behind_cloudflare {
        text("cf-ipcountry")
            .map(str::to_ascii_uppercase)
            .filter(|s| s.len() == 2 && s != "XX" && s != "T1")
            .unwrap_or_default()
    } else {
        String::new()
    };
    let is_local = !hidden_by_proxy && is_local_or_tailscale_ip(ip);
    // The Hub itself speaks plain HTTP. Whoever lies about this only exposes their own password.
    let came_by_https = match text("x-forwarded-proto") {
        Some(proto) => proto.eq_ignore_ascii_case("https"),
        None => forwarded && policy.public_url.trim().to_ascii_lowercase().starts_with("https://"),
    };
    let is_https = (via_trusted_proxy && text("x-forwarded-proto").is_some_and(|p| p.eq_ignore_ascii_case("https")))
        || policy.public_url.trim().to_ascii_lowercase().starts_with("https://");

    CallerInfo {
        ip,
        peer_ip,
        via_trusted_proxy,
        forwarded,
        country,
        is_https,
        is_local,
        hidden_by_proxy,
        readable_on_the_way: !is_local && !came_by_https,
    }
}

/// Why a request may not come in.
struct Refusal {
    reason: &'static str,
    status: StatusCode,
    code: &'static str,
    message: String,
}

/// Applies a policy to one caller. Settings use it too, to refuse a change that would lock out
/// the person making it.
async fn refusal(
    state: &HubState,
    policy: &AccessPolicy,
    caller: &CallerInfo,
    headers: &HeaderMap,
    route: &str,
) -> Option<Refusal> {
    let no = |reason, code, message: String| {
        Some(Refusal { reason, status: StatusCode::FORBIDDEN, code, message })
    };
    // Everyone may load the page and sign in, so an admin can get in to change this.
    let open_to_all = matches!(route, "/" | "/{*path}" | "/api/v1/info") || route.starts_with("/api/v1/auth/");
    let only_admins = (!open_to_all && shut_out(state, policy, headers)).then(|| Refusal {
        reason: "hub_paused",
        status: StatusCode::SERVICE_UNAVAILABLE,
        code: "ERR:HUB_PAUSED",
        message: "only admins can use this Skein Hub right now".to_string(),
    });
    // The way back in when everything else fails: a browser on the machine itself.
    if caller.ip.is_loopback() && !caller.forwarded {
        return only_admins;
    }

    if caller.readable_on_the_way {
        return no(
            "plain_http",
            "ERR:HTTPS_REQUIRED",
            "From outside its own network, this Skein Hub only answers over HTTPS. Without HTTPS, use Tailscale \
             or an SSH tunnel: ssh -L 8787:localhost:8787 <server>, then open http://localhost:8787"
                .to_string(),
        );
    }

    if only_admins.is_some() {
        return only_admins;
    }

    if ip_matches_any(caller.ip, &policy.ip_blocklist) {
        return no("ip_blocklist", "ERR:IP_BLOCKED", "access refused by Hub IP blocklist".to_string());
    }

    // Countries are only known behind Cloudflare (`CF-IPCountry`).
    if !caller.country.is_empty() {
        let listed = |list: &[String]| list.iter().any(|c| c.eq_ignore_ascii_case(&caller.country));
        if listed(&policy.geo_block_countries) {
            let msg = format!("access from region '{}' is blocked by Hub policy", caller.country);
            return no("geo_block", "ERR:GEO_BLOCKED", msg);
        }
        if !policy.geo_allow_countries.is_empty() && !listed(&policy.geo_allow_countries) {
            let msg = format!("region '{}' is not in the Hub's allowed country list", caller.country);
            return no("geo_not_allowed", "ERR:GEO_BLOCKED", msg);
        }
    }

    match policy.access_mode.as_str() {
        "local_only" if !caller.is_local => {
            let msg = if caller.hidden_by_proxy {
                format!("this Hub only allows the local network, and the proxy at {} is not set up as trusted", caller.peer_ip)
            } else {
                "this Hub is restricted to local network access only".to_string()
            };
            return no("local_only", "ERR:IP_BLOCKED", msg);
        }
        // The home network stays allowed so nobody locks themselves out; in the cloud there is none.
        "ip_allowlist"
            if (is_cloud_mode() || !caller.is_local)
                && !ip_matches_any(caller.ip, &policy.ip_allowlist) =>
        {
            return no("ip_not_allowed", "ERR:IP_BLOCKED", "your IP address is not on this Hub's allowlist".to_string());
        }
        _ => {}
    }

    if policy.access_mode == "warp_only" || policy.cloudflare.access_enabled {
        if let Err((reason, message)) = check_cloudflare_access(state, policy, headers).await {
            return no(reason, "ERR:WARP_REQUIRED", message);
        }
    }
    None
}

/// Verifies the signed note Cloudflare Access adds to every request it lets through.
async fn check_cloudflare_access(
    state: &HubState,
    policy: &AccessPolicy,
    headers: &HeaderMap,
) -> Result<(), (&'static str, String)> {
    let token = headers
        .get("cf-access-jwt-assertion")
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            let msg = "Cloudflare WARP / Zero Trust Access authentication is required for this Hub";
            ("warp_missing_jwt", msg.to_string())
        })?;
    let team = normalize_team_domain(&policy.cloudflare.team_domain);
    let jwks = state
        .access_shield
        .get_cf_access_jwks(&team)
        .await
        .map_err(|e| ("warp_jwks_err", format!("unable to verify Cloudflare Access certificate: {e}")))?;
    let issuer = if team.starts_with("http://") || team.starts_with("https://") {
        team
    } else {
        format!("https://{team}")
    };
    let aud = Some(policy.cloudflare.aud.trim()).filter(|a| !a.is_empty());
    verify_rs256_jwt(token, &jwks, aud, Some(&issuer), Utc::now().timestamp())
        .map(|_| ())
        .map_err(|e| ("warp_invalid_jwt", format!("invalid Cloudflare Access / WARP assertion: {e}")))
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

    if let Some(r) = refusal(&state, &policy, &caller, req.headers(), &route).await {
        state.access_shield.record_blocked(caller.ip, &caller.country, &route, r.reason);
        return api_err(r.status, r.code, r.message).into_response();
    }

    // Automatic temporary ban after repeated failed sign-ins
    if !caller.ip.is_loopback() || caller.forwarded {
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
        .route("/api/v1/settings/access/test-proxy", post(test_proxy_setup))
        .route("/api/v1/settings/access/test-public", post(test_public_reachability))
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

fn valid_public_url(raw: &str) -> Result<String, ApiErr> {
    let url = raw.trim().trim_end_matches('/');
    let is_address = reqwest::Url::parse(url)
        .is_ok_and(|u| matches!(u.scheme(), "http" | "https") && u.has_host() && u.path() == "/" && u.query().is_none());
    if url.is_empty() || is_address {
        return Ok(url.to_string());
    }
    Err(api_err(
        StatusCode::BAD_REQUEST,
        "ERR:BAD_REQUEST",
        "the public address must look like https://skein.example.com, without anything after it",
    ))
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

fn build_access_response(state: &HubState, caller: &CallerInfo, headers: &HeaderMap) -> Value {
    let mut policy = state.access_shield.policy.read().unwrap().clone();
    // The request came in under the old rules. After a change, the page wants to know the new view.
    let caller = resolve_caller_info(headers, caller.peer_ip, &policy);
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
        "proxy_mode": policy.proxy_mode,
        "public_url": policy.public_url,
        "backup_local_only": policy.backup_local_only,
        "trusted_proxies": policy.trusted_proxies,
        "caller_ip": caller.ip.to_string(),
        "caller_country": caller.country,
        // Set when a proxy the owner has not confirmed is in between: the page offers to trust it.
        "unknown_proxy": (caller.hidden_by_proxy && !caller.via_trusted_proxy).then(|| caller.peer_ip.to_string()),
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
    Ok(Json(build_access_response(&state, &caller, &headers)))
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
    proxy_mode: Option<String>,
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

/// Refuses a policy under which this very request would no longer come in.
async fn check_lockout(
    state: &HubState,
    next: &AccessPolicy,
    caller: &CallerInfo,
    headers: &HeaderMap,
) -> Result<(), ApiErr> {
    let then = resolve_caller_info(headers, caller.peer_ip, next);
    match refusal(state, next, &then, headers, "/api/v1/settings/access").await {
        Some(r) => Err(api_err(
            StatusCode::BAD_REQUEST,
            "ERR:LOCKOUT_GUARD",
            format!("this change would lock you out at {}: {}", then.ip, r.message),
        )),
        None => Ok(()),
    }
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
    if let Some(pm) = req.proxy_mode {
        let p = pm.trim().to_ascii_lowercase();
        if !matches!(
            p.as_str(),
            "none" | "cloudflare_tunnel" | "bunkerweb" | "caddy" | "custom"
        ) {
            return Err(api_err(
                StatusCode::BAD_REQUEST,
                "ERR:BAD_REQUEST",
                "proxy_mode must be none, cloudflare_tunnel, bunkerweb, caddy, or custom",
            ));
        }
        // Behind any other proxy, Cloudflare's headers are just what the visitor wrote.
        next.cloudflare.tunnel_configured = p == "cloudflare_tunnel";
        next.proxy_mode = p;
    }
    if let Some(u) = req.public_url {
        next.public_url = valid_public_url(&u)?;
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

    if !req.force {
        check_lockout(&state, &next, &caller, &headers).await?;
    }

    crypto::save_access_policy(&state.data_dir, &next).map_err(err_500)?;
    *state.access_shield.policy.write().unwrap() = next;
    let resp = build_access_response(&state, &caller, &headers);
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
    let resp = build_access_response(&state, &caller, &headers);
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
    #[serde(default)]
    force: bool,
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
    let caller = caller.map(|c| c.0).unwrap_or_default();
    if !req.force {
        check_lockout(&state, &imported, &caller, &headers).await?;
    }
    crypto::save_access_policy(&state.data_dir, &imported).map_err(err_500)?;
    *state.access_shield.policy.write().unwrap() = imported;
    let resp = build_access_response(&state, &caller, &headers);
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
        "access": build_access_response(&state, &caller, &headers)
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
    let resp_val = build_access_response(&state, &caller, &headers);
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

/// Phase 3 Proxy Self-Test (`POST /api/v1/settings/access/test-proxy`):
/// Verifies real caller IP visibility, `X-Forwarded-Proto: https`, trusted proxy setup, and returns
/// exact copy-paste presets for **Cloudflare Tunnel + WARP** (recommended), **BunkerWeb**, and **Caddy**.
async fn test_proxy_setup(
    State(state): State<Arc<HubState>>,
    headers: HeaderMap,
    caller: Option<axum::Extension<CallerInfo>>,
) -> Result<Json<Value>, ApiErr> {
    authorize(
        &state,
        &headers,
        &Method::POST,
        "/api/v1/settings/access/test-proxy",
        b"",
        None,
        true,
    )?;
    let policy = state.access_shield.policy.read().unwrap().clone();
    let caller = caller.map(|c| c.0).unwrap_or_default();
    let mut warnings: Vec<String> = Vec::new();
    if caller.hidden_by_proxy && !caller.via_trusted_proxy {
        warnings.push(format!(
            "A proxy at {} sent forwarded headers, but it is not in trusted_proxies — add {}/32 so Skein sees real caller IPs.",
            caller.peer_ip, caller.peer_ip
        ));
    } else if caller.hidden_by_proxy {
        warnings.push(
            "Your proxy is trusted, but did not forward a valid client IP header (X-Forwarded-For or CF-Connecting-IP); Docker Desktop NAT may be masking real client IPs."
                .to_string(),
        );
    }
    if !caller.is_https && !policy.public_url.trim().is_empty() {
        warnings.push(
            "HTTPS was not detected (missing X-Forwarded-Proto: https or https:// public_url). Friend sharing and OAuth require HTTPS."
                .to_string(),
        );
    }
    let ip_rules_safe = !caller.hidden_by_proxy;
    let ok = ip_rules_safe && warnings.is_empty();

    Ok(Json(json!({
        "ok": ok,
        "proxy_mode": policy.proxy_mode,
        "peer_ip": caller.peer_ip.to_string(),
        "caller_ip": caller.ip.to_string(),
        "caller_country": caller.country,
        "via_trusted_proxy": caller.via_trusted_proxy,
        "hidden_by_proxy": caller.hidden_by_proxy,
        "is_https": caller.is_https,
        "ip_rules_safe": ip_rules_safe,
        "warnings": warnings,
        "presets": {
            "cloudflare_tunnel": {
                "recommended": true,
                "summary": "Free up to 50 users, zero open router ports, automatic HTTPS & DDoS shield, optional Cloudflare WARP Zero Trust.",
                "compose_command": "CLOUDFLARE_TUNNEL_TOKEN=<token> docker compose --profile cloudflare up -d",
                "service_target": "http://skein-hub:8787",
                "hub_settings": {
                    "proxy_mode": "cloudflare_tunnel",
                    "cloudflare": { "tunnel_configured": true }
                }
            },
            "bunkerweb": {
                "summary": "Keep your existing BunkerWeb proxy; disable WAF body inspection on Skein chat/MCP so code snippets never trigger false bans.",
                "env": {
                    "USE_REVERSE_PROXY": "yes",
                    "REVERSE_PROXY_HOST": "http://skein-hub:8787",
                    "REVERSE_PROXY_WS": "yes",
                    "REVERSE_PROXY_BUFFERING": "no",
                    "REVERSE_PROXY_READ_TIMEOUT": "3600s",
                    "REVERSE_PROXY_SEND_TIMEOUT": "3600s",
                    "REVERSE_PROXY_INTERCEPT_ERRORS": "no",
                    "ALLOWED_METHODS": "GET|POST|HEAD|PUT|PATCH|DELETE",
                    "MAX_CLIENT_SIZE": "100m",
                    "LIMIT_REQ_RATE": "60r/s",
                    "LIMIT_CONN_MAX_HTTP1": "50",
                    "BAD_BEHAVIOR_STATUS_CODES": "405 444",
                    "USE_MODSECURITY": "no"
                }
            },
            "caddy": {
                "summary": "Automatic Let's Encrypt HTTPS when forwarding ports 80 and 443 directly.",
                "caddyfile": "skein.example.com {\n  reverse_proxy skein-hub:8787\n}"
            }
        }
    })))
}

#[derive(Deserialize, Default)]
struct TestPublicRequest {
    #[serde(default)]
    public_url: Option<String>,
}

/// Phase 3 Public URL Self-Test (`POST /api/v1/settings/access/test-public`):
/// Probes `{public_url}/healthz` and reports the exact step that failed (DNS, TLS, HTTP, or wrong service).
async fn test_public_reachability(
    State(state): State<Arc<HubState>>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Json<Value>, ApiErr> {
    authorize(
        &state,
        &headers,
        &Method::POST,
        "/api/v1/settings/access/test-public",
        &body,
        None,
        true,
    )?;
    let req: TestPublicRequest = if body.is_empty() {
        TestPublicRequest::default()
    } else {
        serde_json::from_slice(&body)
            .map_err(|e| api_err(StatusCode::BAD_REQUEST, "ERR:BAD_REQUEST", e.to_string()))?
    };
    let raw_url = req
        .public_url
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| state.access_shield.policy.read().unwrap().public_url.clone());
    let clean = raw_url.trim().trim_end_matches('/').to_string();

    let Ok(parsed) = reqwest::Url::parse(&clean) else {
        return Ok(Json(json!({
            "ok": false,
            "step": "invalid_url",
            "latency_ms": 0,
            "detail": "Enter a full URL such as https://hub.example.com",
            "sharing_ready": false
        })));
    };
    let is_local_test = matches!(
        parsed.host_str(),
        Some("127.0.0.1" | "localhost" | "::1")
    );
    if parsed.scheme() != "https" && !is_local_test {
        return Ok(Json(json!({
            "ok": false,
            "step": "https_required",
            "latency_ms": 0,
            "detail": "External sharing requires HTTPS (use Cloudflare Tunnel, BunkerWeb, or Caddy).",
            "sharing_ready": false
        })));
    }

    let probe_url = format!("{clean}/healthz");
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(8))
        .build()
        .map_err(err_500)?;
    let started = std::time::Instant::now();
    match client.get(&probe_url).send().await {
        Ok(resp) => {
            let ms = started.elapsed().as_millis() as u64;
            if !resp.status().is_success() {
                return Ok(Json(json!({
                    "ok": false,
                    "step": "unreachable",
                    "latency_ms": ms,
                    "detail": format!("{probe_url} returned HTTP {}", resp.status().as_u16()),
                    "sharing_ready": false
                })));
            }
            let body_json: Value = resp.json().await.unwrap_or(Value::Null);
            if body_json.get("ok").and_then(|v| v.as_bool()) == Some(true)
                && body_json.get("version").is_some()
            {
                Ok(Json(json!({
                    "ok": true,
                    "step": "ok",
                    "latency_ms": ms,
                    "detail": format!("Skein Hub v{} is reachable at {clean}", body_json["version"].as_str().unwrap_or("")),
                    "sharing_ready": true
                })))
            } else {
                Ok(Json(json!({
                    "ok": false,
                    "step": "wrong_service",
                    "latency_ms": ms,
                    "detail": format!("{probe_url} responded, but did not look like a Skein Hub"),
                    "sharing_ready": false
                })))
            }
        }
        Err(e) => {
            let ms = started.elapsed().as_millis() as u64;
            // reqwest itself only says "error sending request". The cause is further down.
            let e = format!("{:#}", anyhow::Error::from(e));
            let lower = e.to_ascii_lowercase();
            let step = if lower.contains("dns") || lower.contains("lookup") || lower.contains("nodename") {
                "dns_failed"
            } else if lower.contains("tls") || lower.contains("certificate") || lower.contains("ssl") || lower.contains("handshake") {
                "tls_failed"
            } else {
                "unreachable"
            };
            Ok(Json(json!({
                "ok": false,
                "step": step,
                "latency_ms": ms,
                "detail": format!("Could not reach {probe_url}: {e}"),
                "sharing_ready": false
            })))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn caller(peer: &str, trusted: &[&str], cloudflare: bool, headers: &[(&'static str, &str)]) -> CallerInfo {
        let mut policy = AccessPolicy::default();
        policy.trusted_proxies.extend(trusted.iter().map(|s| s.to_string()));
        policy.cloudflare.tunnel_configured = cloudflare;
        let mut map = HeaderMap::new();
        for (name, value) in headers {
            map.append(*name, value.parse().unwrap());
        }
        resolve_caller_info(&map, peer.parse().unwrap(), &policy)
    }

    #[test]
    fn nobody_outside_can_pass_as_local() {
        let proxy = "172.18.0.5";
        let seen = |c: CallerInfo| (c.ip.to_string(), c.is_local);

        // The proxy appends the real address; what the caller wrote stands to the left of it.
        let spoofed = [("x-forwarded-for", "192.168.1.5, 203.0.113.9")];
        assert_eq!(seen(caller(proxy, &[proxy], false, &spoofed)), ("203.0.113.9".into(), false));
        let two_lines = [("x-forwarded-for", "192.168.1.5"), ("x-forwarded-for", "203.0.113.9")];
        assert_eq!(seen(caller(proxy, &[proxy], false, &two_lines)), ("203.0.113.9".into(), false));
        // Two trusted proxies in a row.
        let chain = [("x-forwarded-for", "10.0.0.1, 203.0.113.9, 172.18.0.9")];
        assert_eq!(seen(caller(proxy, &["172.18.0.0/16"], false, &chain)), ("203.0.113.9".into(), false));

        // Cloudflare's header through a proxy that is not Cloudflare is just the caller's text.
        let cf = [("cf-connecting-ip", "192.168.1.5"), ("x-forwarded-for", "203.0.113.9")];
        assert_eq!(seen(caller(proxy, &[proxy], false, &cf)), ("203.0.113.9".into(), false));
        let cf = [("cf-connecting-ip", "203.0.113.9"), ("cf-ipcountry", "DE")];
        let c = caller("127.0.0.1", &[], true, &cf);
        assert_eq!((c.country.as_str(), seen(c.clone())), ("DE", ("203.0.113.9".into(), false)));

        // A proxy nobody confirmed, or one that does not say for whom it asks, is never "local".
        let c = caller(proxy, &[], false, &[("x-forwarded-for", "192.168.1.5")]);
        assert_eq!((c.is_local, c.hidden_by_proxy), (false, true));
        assert!(!caller(proxy, &[proxy], false, &[]).is_local);
        assert!(!caller("127.0.0.1", &[], false, &[("x-forwarded-for", "unknown")]).is_local);
    }

    #[test]
    fn outside_callers_need_https() {
        let https = ("x-forwarded-proto", "https");
        let outside = ("x-forwarded-for", "203.0.113.9");
        let readable = |peer, headers: &[(&'static str, &str)]| {
            caller(peer, &["172.18.0.5"], false, headers).readable_on_the_way
        };
        assert!(readable("203.0.113.9", &[]));
        assert!(readable("172.18.0.5", &[outside]));
        assert!(readable("172.18.0.5", &[outside, ("x-forwarded-proto", "http")]));
        assert!(!readable("172.18.0.5", &[outside, https]));
        assert!(!readable("192.168.1.20", &[]));
        assert!(!readable("100.101.102.103", &[]));
    }

    #[test]
    fn home_network_and_tailscale_stay_local() {
        assert!(caller("127.0.0.1", &[], false, &[]).is_local);
        assert!(caller("192.168.1.20", &[], false, &[]).is_local);
        assert!(caller("100.101.102.103", &[], false, &[]).is_local);
        assert!(!caller("203.0.113.9", &[], false, &[]).is_local);
        let through_proxy = [("x-forwarded-for", "192.168.1.20")];
        assert!(caller("172.18.0.5", &["172.18.0.5"], false, &through_proxy).is_local);
    }
}
