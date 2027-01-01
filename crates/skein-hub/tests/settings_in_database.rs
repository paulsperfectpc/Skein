//! A hosted Hub sleeps and starts on an empty disk with nothing but its database. Every setting and every
//! secret has to be there again.

use reqwest::{Client, Method};
use serde_json::{json, Value};
use skein_core::{
    auth::hash_password,
    config::{SecurityMode, SkeinConfig},
    crypto::load_or_create_master_key,
    db::SkeinDb,
};
use skein_core::test_dir::TestDir;
use skein_hub::{start_hub, RunningHub};
use std::path::Path;

async fn hub_at(dir: &Path) -> RunningHub {
    let mut cfg = SkeinConfig::default();
    cfg.hub.http_addr = "127.0.0.1:0".to_string();
    cfg.hub.nats_url = "nats://127.0.0.1:1".to_string();
    cfg.hub.manage_local_nats = false;
    cfg.hub.data_dir = dir.join("data").display().to_string();
    cfg.scratch.dir = Some(dir.join("files").display().to_string());
    cfg.memory.provider = "deterministic".to_string();
    cfg.security.mode = SecurityMode::Strict;
    start_hub(cfg).await.unwrap()
}

fn new_dir() -> TestDir {
    let dir = TestDir::new("disk");
    std::fs::create_dir_all(dir.join("data")).unwrap();
    dir
}

fn main_key(dir: &Path) -> [u8; 32] {
    load_or_create_master_key(&dir.join("data")).unwrap()
}

/// Stops the Hub and gives only its database and main key to a new disk.
fn move_database(hub: RunningHub, from: &Path) -> TestDir {
    hub.server_task.abort();
    drop(hub);
    let to = new_dir();
    std::fs::create_dir_all(to.join(".data-keys")).unwrap();
    for name in ["data/skein.sqlite3", "data/skein.sqlite3-wal", ".data-keys/master.key"] {
        let _ = std::fs::copy(from.join(name), to.join(name));
    }
    to
}

async fn call(hub: &RunningHub, cookie: &str, method: &str, path: &str, body: Value) -> Value {
    let base = format!("http://{}", hub.addr);
    let req = Client::new().request(Method::from_bytes(method.as_bytes()).unwrap(), format!("{base}{path}"));
    let req = req.header("Cookie", cookie).header("Origin", &base);
    let resp = if body.is_null() { req.send() } else { req.json(&body).send() }.await.unwrap();
    let status = resp.status();
    let text = resp.text().await.unwrap();
    assert!(status.is_success(), "{method} {path}: {status} {text}");
    serde_json::from_str(&text).unwrap_or(Value::Null)
}

const PAGES: &[&str] = &[
    "/api/v1/memory/config",
    "/api/v1/wire/config",
    "/api/v1/scratch/config",
    "/api/v1/settings/access",
    "/api/v1/settings/email",
    "/api/v1/projects/ferry/settings",
];

#[tokio::test]
async fn everything_survives_an_empty_disk() {
    let dir = new_dir();
    let hub = hub_at(&dir).await;
    let pw = hash_password("owner-test-password").unwrap();
    let alex = hub.state.db.create_owner_and_backup_users("Alex", &pw, &pw).unwrap();
    let cookie = format!("skein_session={}", hub.state.db.create_web_session(&alex.id, "test", "127.0.0.1").unwrap().1);
    call(&hub, &cookie, "POST", "/api/v1/projects", json!({ "slug": "ferry", "name": "Night Ferry" })).await;
    let mut fresh = Vec::new();
    for page in PAGES {
        fresh.push(call(&hub, &cookie, "GET", page, Value::Null).await);
    }

    let model = json!({ "provider": "openai", "model": "my-model", "api_key": "sk-not-real", "daily_token_cap": 1234 });
    call(&hub, &cookie, "PATCH", "/api/v1/memory/config", model).await;
    call(&hub, &cookie, "PATCH", "/api/v1/wire/config", json!({ "max_msgs_per_5min": 77, "conversation_idle_hours": 5 })).await;
    call(&hub, &cookie, "PATCH", "/api/v1/scratch/config", json!({ "max_size": "7GiB", "default_ttl_secs": 4000 })).await;
    let rules = json!({ "geo_block_countries": ["KP"], "ip_blocklist": ["203.0.113.0/24"], "cloudflare": { "api_token": "cf-not-real" } });
    call(&hub, &cookie, "PATCH", "/api/v1/settings/access", rules).await;
    let mail = json!({ "enabled": true, "host": "mail.example.com", "port": 587, "security": "starttls", "username": "u",
        "password": "mail-not-real", "from_address": "a@example.com", "from_name": "Skein" });
    call(&hub, &cookie, "PUT", "/api/v1/settings/email", mail).await;
    call(&hub, &cookie, "PATCH", "/api/v1/projects/ferry/settings", json!({ "github_token": "gh-not-real" })).await;
    let key = &main_key(&dir);
    let secrets = |hub: &RunningHub| {
        let db = &hub.state.db;
        [db.model_key(key, "openai"), db.cloudflare_token(key), db.email_password(key), db.github_token(key, "ferry")]
    };
    let real = ["sk-not-real", "cf-not-real", "mail-not-real", "gh-not-real"].map(|s| Some(s.to_string()));
    assert_eq!(secrets(&hub), real);

    let mut before = Vec::new();
    for (page, fresh) in PAGES.iter().zip(&fresh) {
        let now = call(&hub, &cookie, "GET", page, Value::Null).await;
        assert_ne!(&now, fresh, "{page} was not changed");
        assert!(!now.to_string().contains("not-real"), "{page} shows a secret");
        before.push(now);
    }
    let left: Vec<_> = std::fs::read_dir(dir.join("data")).unwrap().flatten().map(|f| f.file_name().into_string().unwrap()).collect();
    assert!(!left.iter().any(|f| f.ends_with(".json")), "no settings in files any more: {left:?}");

    let dir = move_database(hub, &dir);
    let hub = hub_at(&dir).await;
    // How big the database is right now is a measurement and no setting. A restart can add a page to it.
    let settings = |mut page: Value| {
        page.as_object_mut().and_then(|p| p.remove("db_used_bytes"));
        page
    };
    for (page, before) in PAGES.iter().zip(before) {
        assert_eq!(settings(call(&hub, &cookie, "GET", page, Value::Null).await), settings(before), "{page}");
    }
    assert_eq!(secrets(&hub), real);
}

#[tokio::test]
async fn a_hub_that_dies_while_a_key_changes_can_still_open_every_file() {
    let dir = new_dir();
    let hub = hub_at(&dir).await;
    let (db, master) = (&hub.state.db, main_key(&dir));
    db.ensure_project("ferry", None, skein_core::config::WireTier::T1, "").unwrap();
    db.configure_project_encryption("ferry", &master, true, false).unwrap();
    let file = hub.state.store_scratch_blob("ferry", "plan.txt", b"the plan", None, "Alex", None, true).await.unwrap();
    // The key is new, but the machine stops before the first file is sealed with it.
    let old = db.get_project_key("ferry").unwrap().unwrap().wrapped_dek_b64;
    db.set_previous_project_key("ferry", Some(&old)).unwrap();
    db.configure_project_encryption("ferry", &master, true, true).unwrap();
    let name = format!("{}.zst", file.handle.trim_start_matches('#'));

    let to = move_database(hub, &dir);
    std::fs::create_dir_all(to.join("files")).unwrap();
    std::fs::copy(dir.join("files").join(&name), to.join("files").join(&name)).unwrap(); // from the bucket
    let hub = hub_at(&to).await;
    let url = format!("http://{}/api/v1/projects/ferry/scratch/{}", hub.addr, file.handle.trim_start_matches('#'));
    let got = Client::new().get(url).header("X-Skein-Key", &hub.state.admin_key).send().await.unwrap();
    assert_eq!(got.bytes().await.unwrap(), &b"the plan"[..]);
}

/// The way back in when the rules lock everybody out, used while the Hub is off.
#[tokio::test]
async fn an_older_hub_keeps_its_rules_and_they_can_be_cleared() {
    let dir = new_dir();
    std::fs::write(dir.join("data/access_policy.json"), r#"{"access_mode":"ip_allowlist","ip_allowlist":["198.51.100.7/32"]}"#).unwrap();
    let hub = hub_at(&dir).await;
    assert_eq!(hub.state.db.access_policy().access_mode, "ip_allowlist");
    let policy = hub.state.db.access_policy();
    assert_eq!(policy.ip_allowlist, ["198.51.100.7/32"]);
    let master = main_key(&dir);
    hub.server_task.abort();
    drop(hub);
    let db = SkeinDb::open_encrypted(&dir.join("data/skein.sqlite3"), &master).unwrap();
    db.save_access_policy(&skein_core::types::AccessPolicy { access_mode: "external".into(), ip_allowlist: vec![], ..policy }).unwrap();
    drop(db);
    assert_eq!(hub_at(&dir).await.state.db.access_policy().access_mode, "external", "the old file does not win again");
}
