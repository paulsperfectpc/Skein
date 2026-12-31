//! End-to-end integration tests for Phase 2 Sign-In, Accounts, OAuth Providers, People/Invites,
//! One-Step Computer Connect, Core-Unified Access Shield (IP/Geo/CF WARP RS256 JWT + CF API Sync/Import),
//! Recovery Key Rotation, Readable Export & 64 GB Storage Summary.

use axum::{
    extract::{Query, State},
    routing::{get, patch, post},
    Json, Router,
};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD as B64URL, Engine as _};
use reqwest::header::{COOKIE, ORIGIN, SET_COOKIE};
use rsa::{traits::PublicKeyParts, Pkcs1v15Sign, RsaPrivateKey, RsaPublicKey};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use tokio::net::TcpListener;

use skein_core::{
    auth::{JwkKey, JwksDocument},
    config::{SecurityMode, SkeinConfig},
};
use skein_core::test_dir::TestDir;
use skein_hub::start_hub;

fn extract_cookie_pair(resp: &reqwest::Response, prefix: &str) -> Option<String> {
    for val in resp.headers().get_all(SET_COOKIE) {
        let Ok(s) = val.to_str() else { continue };
        let pair = s.split(';').next().unwrap_or("").trim();
        if pair.starts_with(prefix) {
            return Some(pair.to_string());
        }
    }
    None
}

fn has_cookie_attr(resp: &reqwest::Response, needle: &str) -> bool {
    resp.headers()
        .get_all(SET_COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .any(|s| s.contains(needle))
}

#[tokio::test]
async fn phase2_setup_signin_origin_people_computers_export_and_storage_e2e() {
    let tmp = TestDir::new("p2_e2e");
    let mut cfg = SkeinConfig::default();
    cfg.hub.http_addr = "127.0.0.1:0".to_string();
    cfg.hub.manage_local_nats = false;
    cfg.hub.data_dir = tmp.display().to_string();
    cfg.security.mode = SecurityMode::Strict;
    cfg.memory.provider = "deterministic".to_string();

    let hub = start_hub(cfg).await.expect("start hub");
    let base = format!("http://{}", hub.addr);
    let admin_key = hub.state.admin_key.clone();
    let setup_code = hub.state.auth.setup_code.clone();
    let http = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();

    // 1. Fresh strict Hub starts in `setup`, leaks ZERO internal Hub info unauthenticated,
    //    and existing admin/device keys STILL work during `setup` (Decision 2)!
    let unauth_info: Value = http
        .get(format!("{base}/api/v1/info"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(unauth_info["auth"]["state"], "setup");
    assert!(unauth_info.get("nats_url").is_none());
    assert!(unauth_info.get("byom_model").is_none());
    assert!(unauth_info.get("scratch_used_bytes").is_none());

    let unauth_projects = http.get(format!("{base}/api/v1/projects")).send().await.unwrap();
    assert_eq!(unauth_projects.status(), 401);

    // Existing admin key works during setup
    let key_projects = http
        .get(format!("{base}/api/v1/projects"))
        .header("X-Skein-Key", &admin_key)
        .send()
        .await
        .unwrap();
    assert_eq!(key_projects.status(), 200);

    // 2. Setup flow: wrong code -> 401; valid code -> setup cookie -> secrets -> finish
    let bad_claim = http
        .post(format!("{base}/api/v1/setup/claim"))
        .json(&json!({"code": "WRONG-CODE-0000"}))
        .send()
        .await
        .unwrap();
    assert_eq!(bad_claim.status(), 401);

    let claim_resp = http
        .post(format!("{base}/api/v1/setup/claim"))
        .json(&json!({"code": setup_code}))
        .send()
        .await
        .unwrap();
    assert_eq!(claim_resp.status(), 200);
    let setup_cookie = extract_cookie_pair(&claim_resp, "skein_setup=").expect("setup cookie");
    assert!(has_cookie_attr(&claim_resp, "HttpOnly"));
    assert!(has_cookie_attr(&claim_resp, "SameSite=Lax"));

    // Calling /setup/secrets twice rotates the pair (simulating browser reload)
    let sec1: Value = http
        .post(format!("{base}/api/v1/setup/secrets"))
        .header(COOKIE, &setup_cookie)
        .header(ORIGIN, &base)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let sec2: Value = http
        .post(format!("{base}/api/v1/setup/secrets"))
        .header(COOKIE, &setup_cookie)
        .header(ORIGIN, &base)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let rk1 = sec1["recovery_key"].as_str().unwrap().to_string();
    let rk2 = sec2["recovery_key"].as_str().unwrap().to_string();
    let backup_pw = sec2["backup_password"].as_str().unwrap().to_string();
    assert_ne!(rk1, rk2);

    // Old recovery key end rejected
    let rk1_norm: String = rk1.chars().filter(|c| c.is_ascii_alphanumeric()).collect();
    let bad_finish = http
        .post(format!("{base}/api/v1/setup/finish"))
        .header(COOKIE, &setup_cookie)
        .header(ORIGIN, &base)
        .json(&json!({
            "recovery_key_end": &rk1_norm[rk1_norm.len()-6..],
            "name": "OwnerUser",
            "password": "owner-strong-password-123"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(bad_finish.status(), 400);

    // Current recovery key last 6 chars accepted! Simulate HTTPS proxy to prove `__Host-skein_session`!
    let rk2_norm: String = rk2.chars().filter(|c| c.is_ascii_alphanumeric()).collect();
    let https_origin = base.replacen("http://", "https://", 1);
    let finish_resp = http
        .post(format!("{base}/api/v1/setup/finish"))
        .header(COOKIE, format!("__Host-{setup_cookie}"))
        .header(ORIGIN, &https_origin)
        .header("X-Forwarded-Proto", "https")
        .json(&json!({
            "recovery_key_end": &rk2_norm[rk2_norm.len()-6..],
            "name": "OwnerUser",
            "password": "owner-strong-password-123"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(finish_resp.status(), 200);
    assert!(
        has_cookie_attr(&finish_resp, "__Host-skein_session=")
            && has_cookie_attr(&finish_resp, "Secure"),
        "HTTPS proxy must set __Host-skein_session with Secure flag"
    );
    let owner_cookie =
        extract_cookie_pair(&finish_resp, "__Host-skein_session=").expect("__Host- session cookie");

    // Second setup attempt blocked -> 409 ERR:ALREADY_SET_UP
    let second_claim = http
        .post(format!("{base}/api/v1/setup/claim"))
        .json(&json!({"code": setup_code}))
        .send()
        .await
        .unwrap();
    assert_eq!(second_claim.status(), 409);

    // Signed-in `/api/v1/info` returns full HubInfo + `auth.state == "signed_in"`
    let authed_info: Value = http
        .get(format!("{base}/api/v1/info"))
        .header(COOKIE, &owner_cookie)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(authed_info["auth"]["state"], "signed_in");
    assert!(authed_info.get("nats_url").is_some());

    // 3. Cross-subdomain / CSRF Origin check blocks wrong Origin on cookie mutations!
    let evil_origin = http
        .patch(format!("{base}/api/v1/me"))
        .header(COOKIE, &owner_cookie)
        .header(ORIGIN, "https://attacker.skein.example.com")
        .json(&json!({"name": "Hacked"}))
        .send()
        .await
        .unwrap();
    assert_eq!(evil_origin.status(), 403);
    let evil_body: Value = evil_origin.json().await.unwrap();
    assert_eq!(evil_body["code"], "ERR:ORIGIN_MISMATCH");

    // Matching Origin succeeds!
    let ok_me = http
        .patch(format!("{base}/api/v1/me"))
        .header(COOKIE, &owner_cookie)
        .header(ORIGIN, &base)
        .json(&json!({"name": "HubOwner"}))
        .send()
        .await
        .unwrap();
    assert_eq!(ok_me.status(), 200);
    let me_body: Value = ok_me.json().await.unwrap();
    assert_eq!(me_body["user"]["name"], "HubOwner");

    // 4. Backup admin sign-in: refused from external IP (`ERR:BACKUP_LOCAL_ONLY`), allowed locally!
    let ext_backup = http
        .post(format!("{base}/api/v1/auth/backup"))
        .header("CF-Connecting-IP", "203.0.113.55")
        .header("X-Forwarded-Proto", "https")
        .json(&json!({"password": backup_pw}))
        .send()
        .await
        .unwrap();
    assert_eq!(ext_backup.status(), 403);
    assert_eq!(ext_backup.json::<Value>().await.unwrap()["code"], "ERR:BACKUP_LOCAL_ONLY");

    let local_backup = http
        .post(format!("{base}/api/v1/auth/backup"))
        .json(&json!({"password": backup_pw}))
        .send()
        .await
        .unwrap();
    assert_eq!(local_backup.status(), 200);

    // 5. Fragment invite link (`/join#<token>`) -> Member signup -> Strict project & scope isolation!
    let p_secret = http
        .post(format!("{base}/api/v1/projects"))
        .header(COOKIE, &owner_cookie)
        .header(ORIGIN, &base)
        .json(&json!({"slug": "secret-proj", "name": "Secret"}))
        .send()
        .await
        .unwrap();
    assert_eq!(p_secret.status(), 201);
    let p_coop = http
        .post(format!("{base}/api/v1/projects"))
        .header(COOKIE, &owner_cookie)
        .header(ORIGIN, &base)
        .json(&json!({"slug": "coop-game", "name": "Co-op Game"}))
        .send()
        .await
        .unwrap();
    assert_eq!(p_coop.status(), 201);

    let inv_resp: Value = http
        .post(format!("{base}/api/v1/projects/coop-game/invites"))
        .header(COOKIE, &owner_cookie)
        .header(ORIGIN, &base)
        .json(&json!({
            "label": "Alex",
            "scopes": {
                "can_read_board": true,
                "can_post_board": true,
                "can_claim_tasks": false,
                "can_use_scratch": false,
                "can_view_skills": true,
                "can_view_git": true,
                "can_read_plans": true,
                "can_read_memory": false,
                "can_wake_runners": false
            }
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let inv_token = inv_resp["token"].as_str().unwrap().to_string();
    assert!(
        inv_resp["join_url"].as_str().unwrap().contains(&format!("/join#{inv_token}")),
        "join_url must place invite token after # fragment"
    );

    let accept_resp = http
        .post(format!("{base}/api/v1/invites/accept"))
        .json(&json!({
            "token": inv_token,
            "name": "Alex",
            "password": "alex-coop-password-123"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(accept_resp.status(), 201);
    let member_cookie = extract_cookie_pair(&accept_resp, "skein_session=").expect("member cookie");

    // Member sees ONLY `coop-game`, NOT `secret-proj`
    let m_projects: Value = http
        .get(format!("{base}/api/v1/projects"))
        .header(COOKIE, &member_cookie)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let slugs: Vec<&str> = m_projects["projects"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|p| p["slug"].as_str())
        .collect();
    assert_eq!(slugs, vec!["coop-game"]);

    // Member refused on other project, refused on owner routes, refused on disallowed scope (`can_read_memory=false`)
    assert_eq!(
        http.get(format!("{base}/api/v1/projects/secret-proj/messages"))
            .header(COOKIE, &member_cookie)
            .send()
            .await
            .unwrap()
            .status(),
        403
    );
    assert_eq!(
        http.get(format!("{base}/api/v1/people"))
            .header(COOKIE, &member_cookie)
            .send()
            .await
            .unwrap()
            .status(),
        403
    );
    assert_eq!(
        http.get(format!("{base}/api/v1/projects/coop-game/memory/sessions"))
            .header(COOKIE, &member_cookie)
            .send()
            .await
            .unwrap()
            .status(),
        403
    );
    // Allowed scope works cleanly!
    assert_eq!(
        http.get(format!("{base}/api/v1/projects/coop-game/messages"))
            .header(COOKIE, &member_cookie)
            .send()
            .await
            .unwrap()
            .status(),
        200
    );

    // 6. One-Step Computer Connect (`POST /api/v1/computers/code` + `/connect` + `DELETE`)
    let code_resp: Value = http
        .post(format!("{base}/api/v1/computers/code"))
        .header(COOKIE, &owner_cookie)
        .header(ORIGIN, &base)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let comp_code = code_resp["code"].as_str().unwrap().to_string();
    assert!(code_resp["command"].as_str().unwrap().contains("skein login"));

    let conn_resp = http
        .post(format!("{base}/api/v1/computers/connect"))
        .json(&json!({
            "code": comp_code,
            "name": "Dev-MacBook",
            "os": "macos",
            "public_nkey": "U_TEST_NKEY",
            "device_fp": "fp_dev_macbook_1",
            "agents": ["claude", "gemini"],
            "projects": [{"slug": "coop-game", "can_edit": false}]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(conn_resp.status(), 201);
    let conn_json: Value = conn_resp.json().await.unwrap();
    let comp_id = conn_json["computer_id"].as_str().unwrap().to_string();
    let comp_api_key = conn_json["api_key"].as_str().unwrap().to_string();
    assert!(conn_json["wake_key"].as_str().unwrap().starts_with("skn_wk_"));

    // Reusing single-use code returns 410 ERR:CODE_EXPIRED
    let reuse = http
        .post(format!("{base}/api/v1/computers/connect"))
        .json(&json!({"code": comp_code, "name": "Intruder"}))
        .send()
        .await
        .unwrap();
    assert_eq!(reuse.status(), 410);

    // Computer key works immediately
    assert_eq!(
        http.get(format!("{base}/api/v1/projects"))
            .header("X-Skein-Key", &comp_api_key)
            .header("X-Device-FP", "fp_dev_macbook_1")
            .send()
            .await
            .unwrap()
            .status(),
        200
    );

    // Revoking computer cuts off key immediately
    assert_eq!(
        http.delete(format!("{base}/api/v1/computers/{comp_id}"))
            .header(COOKIE, &owner_cookie)
            .header(ORIGIN, &base)
            .send()
            .await
            .unwrap()
            .status(),
        204
    );
    assert_eq!(
        http.get(format!("{base}/api/v1/projects"))
            .header("X-Skein-Key", &comp_api_key)
            .header("X-Device-FP", "fp_dev_macbook_1")
            .send()
            .await
            .unwrap()
            .status(),
        401
    );

    // 7. Recovery Key Rotation (re-wraps master_key cleanly!), Storage Summary + Overflow Purge & Export
    let rot: Value = http
        .post(format!("{base}/api/v1/settings/encryption/recovery-key"))
        .header(COOKIE, &owner_cookie)
        .header(ORIGIN, &base)
        .json(&json!({"password": "owner-strong-password-123"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let rk3 = rot["recovery_key"].as_str().unwrap().to_string();
    assert!(rk3.starts_with("SKN-RK-"));
    assert_ne!(rk3, rk2);

    // Upload a durable file + an overflow file, verify storage summary & overflow purge preserves durable file!
    hub.state
        .store_scratch_blob_with_kind("coop-game", "sprite.png", b"durable-sprite-bytes", None, "Owner", "file", None, false)
        .await
        .unwrap();
    hub.state
        .store_scratch_blob_with_kind("coop-game", "spill_1.txt", b"temporary-spill-bytes", None, "Claude", "overflow", None, false)
        .await
        .unwrap();
    let sum_before: Value = http
        .get(format!("{base}/api/v1/storage/summary"))
        .header(COOKIE, &owner_cookie)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(sum_before["file_bytes"].as_u64().unwrap() > 0);
    assert!(sum_before["overflow_bytes"].as_u64().unwrap() > 0);

    let purged: Value = http
        .post(format!("{base}/api/v1/storage/purge-overflow"))
        .header(COOKIE, &owner_cookie)
        .header(ORIGIN, &base)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(purged["purged_count"], 1);
    assert_eq!(purged["summary"]["overflow_bytes"], 0);
    assert!(purged["summary"]["file_bytes"].as_u64().unwrap() > 0);

    // Scoped Export works cleanly for both Owner and Member
    let owner_exp: Value = http
        .get(format!("{base}/api/v1/export"))
        .header(COOKIE, &owner_cookie)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(owner_exp["projects"].as_array().unwrap().len() >= 3);

    let member_exp: Value = http
        .get(format!("{base}/api/v1/export"))
        .header(COOKIE, &member_cookie)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(member_exp["projects"].as_array().unwrap().len(), 1);
    assert_eq!(member_exp["projects"][0]["project"], "coop-game");
    assert!(member_exp["projects"][0].get("memory").is_none());

}

#[tokio::test]
async fn access_shield_ip_geo_warp_rs256_jwt_and_cloudflare_api_sync_import() {
    let tmp = TestDir::new("shield_e2e");
    let mut cfg = SkeinConfig::default();
    cfg.hub.http_addr = "127.0.0.1:0".to_string();
    cfg.hub.manage_local_nats = false;
    cfg.hub.data_dir = tmp.display().to_string();
    cfg.security.mode = SecurityMode::Strict;
    cfg.memory.provider = "deterministic".to_string();

    // Spin up a mock Cloudflare REST API server on localhost
    let synced_payloads: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
    let synced_clone = synced_payloads.clone();
    let mock_cf = Router::new()
        .route(
            "/zones/{zone_id}/settings",
            patch(move |State(log): State<Arc<Mutex<Vec<Value>>>>, Json(body): Json<Value>| async move {
                log.lock().unwrap().push(body);
                Json(json!({"success": true, "result": []}))
            })
            .get(|| async {
                Json(json!({
                    "success": true,
                    "result": [
                        {"id": "security_level", "value": "under_attack"},
                        {"id": "min_tls_version", "value": "1.3"},
                        {"id": "always_use_https", "value": "on"},
                        {"id": "browser_check", "value": "on"},
                        {"id": "security_header", "value": {"strict_transport_security": {"enabled": true}}}
                    ]
                }))
            }),
        )
        .with_state(synced_clone);
    let cf_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let cf_addr = cf_listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(cf_listener, mock_cf).await;
    });
    std::env::set_var("SKEIN_CF_API_BASE", format!("http://{cf_addr}"));

    let hub = start_hub(cfg).await.expect("start hub");
    let base = format!("http://{}", hub.addr);
    let admin_key = hub.state.admin_key.clone();
    let http = reqwest::Client::new();

    // Cloudflare's headers only count once the owner says Cloudflare is in front.
    let behind_cf = http
        .patch(format!("{base}/api/v1/settings/access"))
        .header("X-Skein-Key", &admin_key)
        .json(&json!({"cloudflare": {"tunnel_configured": true}}))
        .send()
        .await
        .unwrap();
    assert_eq!(behind_cf.status(), 200);

    // 1. Test Lockout Guard when trying to block own external IP
    let lockout = http
        .patch(format!("{base}/api/v1/settings/access"))
        .header("X-Skein-Key", &admin_key)
        .header("CF-Connecting-IP", "203.0.113.10")
        .header("X-Forwarded-Proto", "https")
        .json(&json!({"ip_blocklist": ["203.0.113.10/32"]}))
        .send()
        .await
        .unwrap();
    assert_eq!(lockout.status(), 400);
    assert_eq!(lockout.json::<Value>().await.unwrap()["code"], "ERR:LOCKOUT_GUARD");

    // 2. Enable IP Allowlist + Geo Block, test blocked IP recorded + 1-click unblock/allow!
    let patch_ok = http
        .patch(format!("{base}/api/v1/settings/access"))
        .header("X-Skein-Key", &admin_key)
        .json(&json!({
            "access_mode": "ip_allowlist",
            "public_url": "https://squad.skein.example.com",
            "ip_allowlist": ["203.0.113.10/32"],
            "geo_block_countries": ["KP"],
            "cloudflare": {
                "zone_id": "zone_test_123",
                "api_token": "cf-test-token-secret",
                "security_level": "high",
                "min_tls_version": "1.2"
            }
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(patch_ok.status(), 200);
    let patch_body: Value = patch_ok.json().await.unwrap();
    assert_eq!(patch_body["cloudflare"]["api_token_configured"], true);
    assert!(!patch_body.to_string().contains("cf-test-token-secret"));

    // Decision 1: Public Hub refuses GitHub Device Flow (`ERR:DEVICE_FLOW_LOCAL_ONLY`)!
    let dev_flow = http
        .post(format!("{base}/api/v1/auth/github/device"))
        .header("CF-Connecting-IP", "203.0.113.10")
        .send()
        .await
        .unwrap();
    assert_eq!(dev_flow.status(), 403);
    assert_eq!(dev_flow.json::<Value>().await.unwrap()["code"], "ERR:DEVICE_FLOW_LOCAL_ONLY");

    // Geo-blocked country refused even from allowed IP
    let geo_blocked = http
        .get(format!("{base}/api/v1/info"))
        .header("CF-Connecting-IP", "203.0.113.10")
        .header("CF-IPCountry", "KP")
        .send()
        .await
        .unwrap();
    assert_eq!(geo_blocked.status(), 403);
    assert_eq!(geo_blocked.json::<Value>().await.unwrap()["code"], "ERR:GEO_BLOCKED");

    // Unlisted friend IP refused -> shows up in `recently_blocked` -> 1-click unblock adds to allowlist!
    let friend_blocked = http
        .get(format!("{base}/api/v1/info"))
        .header("CF-Connecting-IP", "198.51.100.77")
        .send()
        .await
        .unwrap();
    assert_eq!(friend_blocked.status(), 403);
    assert_eq!(friend_blocked.json::<Value>().await.unwrap()["code"], "ERR:IP_BLOCKED");

    let access_now: Value = http
        .get(format!("{base}/api/v1/settings/access"))
        .header("X-Skein-Key", &admin_key)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(access_now["recently_blocked"]
        .as_array()
        .unwrap()
        .iter()
        .any(|e| e["ip"] == "198.51.100.77"));

    let unblocked = http
        .post(format!("{base}/api/v1/settings/access/unblock"))
        .header("X-Skein-Key", &admin_key)
        .json(&json!({"ip": "198.51.100.77", "add_to_allowlist": true}))
        .send()
        .await
        .unwrap();
    assert_eq!(unblocked.status(), 200);

    // Friend IP now succeeds!
    assert_eq!(
        http.get(format!("{base}/api/v1/info"))
            .header("CF-Connecting-IP", "198.51.100.77")
            .send()
            .await
            .unwrap()
            .status(),
        200
    );

    // 3. Cloudflare REST API Sync & Import + Portable JSON Profile Export/Import!
    let synced: Value = http
        .post(format!("{base}/api/v1/settings/access/cloudflare/sync"))
        .header("X-Skein-Key", &admin_key)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(synced["ok"], true);
    assert_eq!(synced_payloads.lock().unwrap().len(), 1);

    let imported: Value = http
        .post(format!("{base}/api/v1/settings/access/cloudflare/import"))
        .header("X-Skein-Key", &admin_key)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(imported["ok"], true);
    assert_eq!(imported["access"]["cloudflare"]["security_level"], "under_attack");
    assert_eq!(imported["access"]["cloudflare"]["min_tls_version"], "1.3");

    let exported: Value = http
        .get(format!("{base}/api/v1/settings/access/export"))
        .header("X-Skein-Key", &admin_key)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(exported["schema"], "skein.access.v1");
    assert_eq!(exported["policy"]["cloudflare"]["api_token_configured"], false);

    let reimport = http
        .post(format!("{base}/api/v1/settings/access/import"))
        .header("X-Skein-Key", &admin_key)
        .json(&exported)
        .send()
        .await
        .unwrap();
    assert_eq!(reimport.status(), 200);

    // 4. Cloudflare WARP / Zero Trust Only mode (`warp_only`) with real RS256 JWT!
    let mut rng = rand::rngs::OsRng;
    let priv_key = RsaPrivateKey::new(&mut rng, 2048).unwrap();
    let pub_key = RsaPublicKey::from(&priv_key);
    let jwks = JwksDocument {
        keys: vec![JwkKey {
            kty: "RSA".into(),
            kid: Some("cf-warp-1".into()),
            alg: Some("RS256".into()),
            n: Some(B64URL.encode(pub_key.n().to_bytes_be())),
            e: Some(B64URL.encode(pub_key.e().to_bytes_be())),
        }],
    };
    hub.state
        .access_shield
        .set_test_jwks("skein-team.cloudflareaccess.com", jwks);

    assert_eq!(
        http.patch(format!("{base}/api/v1/settings/access"))
            .header("X-Skein-Key", &admin_key)
            .json(&json!({
                "access_mode": "warp_only",
                "cloudflare": {
                    "access_enabled": true,
                    "team_domain": "skein-team.cloudflareaccess.com",
                    "aud": "aud-example-99",
                    "require_warp": true
                }
            }))
            .send()
            .await
            .unwrap()
            .status(),
        200
    );

    // Missing CF Access JWT -> 403 ERR:WARP_REQUIRED
    let no_jwt = http
        .get(format!("{base}/api/v1/info"))
        .header("CF-Connecting-IP", "203.0.113.10")
        .send()
        .await
        .unwrap();
    assert_eq!(no_jwt.status(), 403);
    assert_eq!(no_jwt.json::<Value>().await.unwrap()["code"], "ERR:WARP_REQUIRED");

    // Valid RS256 Cloudflare Access JWT -> 200 OK!
    let now = chrono::Utc::now().timestamp();
    let hdr = B64URL.encode(r#"{"alg":"RS256","kid":"cf-warp-1"}"#);
    let pay = B64URL.encode(
        json!({
            "aud": ["aud-example-99"],
            "iss": "https://skein-team.cloudflareaccess.com",
            "sub": "cf-user-1",
            "exp": now + 300
        })
        .to_string(),
    );
    let signing_input = format!("{hdr}.{pay}");
    let sig = priv_key
        .sign(Pkcs1v15Sign::new::<Sha256>(), &Sha256::digest(signing_input.as_bytes()))
        .unwrap();
    let valid_jwt = format!("{signing_input}.{}", B64URL.encode(sig));

    let with_jwt = http
        .get(format!("{base}/api/v1/info"))
        .header("CF-Connecting-IP", "203.0.113.10")
        .header("Cf-Access-Jwt-Assertion", &valid_jwt)
        .send()
        .await
        .unwrap();
    assert_eq!(with_jwt.status(), 200);

    // Mock OAuth provider test (GitHub Test button records `last_test.ok == true` & signs nobody in!)
    let mock_gh = Router::new()
        .route(
            "/login/oauth/access_token",
            post(|| async { Json(json!({"access_token": "gho_mock_tok_1"})) }),
        )
        .route(
            "/user",
            get(|| async { Json(json!({"id": 424242, "login": "mockdev"})) }),
        );
    let gh_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let gh_addr = gh_listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(gh_listener, mock_gh).await;
    });
    std::env::set_var("SKEIN_OAUTH_GITHUB_WEB", format!("http://{gh_addr}"));
    std::env::set_var("SKEIN_OAUTH_GITHUB_API", format!("http://{gh_addr}"));

    assert_eq!(
        http.put(format!("{base}/api/v1/settings/sign-in/github"))
            .header("X-Skein-Key", &admin_key)
            .json(&json!({"enabled": true, "client_id": "gh_cid_1", "secret": "gh_sec_1"}))
            .send()
            .await
            .unwrap()
            .status(),
        200
    );
    let test_start: Value = http
        .post(format!("{base}/api/v1/settings/sign-in/github/test"))
        .header("X-Skein-Key", &admin_key)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let no_redir = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();
    let start = format!("{base}{}", test_start["url"].as_str().unwrap());
    // Opened at another address than the public one, it goes there first, or the cookie would be missing on the way back.
    let first = no_redir.get(&start).send().await.unwrap();
    assert!(first.headers()["location"].to_str().unwrap().starts_with("https://squad.skein.example.com/api/v1/auth/github/start?flow="));
    let redir1 = no_redir.get(&start).send().await.unwrap();
    assert_eq!(redir1.status(), 307);
    let browser = extract_cookie_pair(&redir1, "__Host-skein_oauth=").expect("the way back is for this browser only");
    let loc = redir1.headers().get("location").unwrap().to_str().unwrap();
    let parsed_loc = reqwest::Url::parse(loc).unwrap();
    let qp: HashMap<String, String> = parsed_loc.query_pairs().into_owned().collect();
    let cb = no_redir
        .get(format!(
            "{base}/api/v1/auth/github/callback?code=mock_code&state={}",
            qp["state"]
        ))
        .header(COOKIE, &browser)
        .send()
        .await
        .unwrap();
    assert_eq!(cb.status(), 307);
    assert!(cb.headers().get(SET_COOKIE).is_none(), "test mode must NOT sign anyone in!");

    let sign_in_cfg: Value = http
        .get(format!("{base}/api/v1/settings/sign-in"))
        .header("X-Skein-Key", &admin_key)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let gh_view = sign_in_cfg["providers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["id"] == "github")
        .unwrap();
    assert_eq!(gh_view["secret_set"], true);
    assert_eq!(gh_view["last_test"]["ok"], true);
    assert!(gh_view["last_test"]["message"].as_str().unwrap().contains("mockdev"));

    let _ = Query::<HashMap<String, String>>::default;
}
