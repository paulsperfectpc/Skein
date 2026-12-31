//! What a Hub of version 2 leaves behind: readable files, and computers without a wake key.

use reqwest::{Client, Method};
use serde_json::{json, Value};
use skein_core::config::{SecurityMode, SkeinConfig};
use skein_core::test_dir::TestDir;
use skein_hub::{start_hub, RunningHub};
use std::path::Path;

async fn hub_in(dir: &Path) -> RunningHub {
    let mut cfg = SkeinConfig::default();
    cfg.hub.http_addr = "127.0.0.1:0".to_string();
    cfg.hub.manage_local_nats = false;
    cfg.hub.data_dir = dir.display().to_string();
    cfg.security.mode = SecurityMode::Open;
    cfg.memory.provider = "deterministic".to_string();
    start_hub(cfg).await.expect("start hub")
}

async fn call(hub: &RunningHub, method: Method, path: &str, body: Value) -> Value {
    let r = Client::new().request(method, format!("http://{}{path}", hub.addr)).json(&body).send().await.unwrap();
    assert!(r.status().is_success(), "{path}: {}", r.status());
    r.json().await.unwrap_or_default()
}

#[tokio::test]
async fn old_files_are_encrypted_at_the_next_start() {
    let tmp = TestDir::new("v2_files");
    let hub = hub_in(&tmp).await;
    call(&hub, Method::POST, "/api/v1/projects", json!({"slug": "garden", "name": "Garden"})).await;
    let text = "The walrus gate opens at noon. ".repeat(50);
    let put = |hub: &RunningHub| {
        let url = format!("http://{}/api/v1/projects/garden/scratch?filename=a.txt&uploader=Sam&pin=true", hub.addr);
        Client::new().post(url).body(text.clone()).send()
    };
    let stored: Value = put(&hub).await.unwrap().json().await.unwrap();
    let handle = stored["object"]["handle"].as_str().unwrap_or_else(|| panic!("{stored}")).trim_start_matches('#').to_string();
    drop(hub);

    // As version 2 wrote it: packed, but readable for everybody with the disk.
    let file = tmp.join("scratch").join(format!("{handle}.zst"));
    assert!(std::fs::read(&file).unwrap().starts_with(b"SKNE1"));
    let readable = zstd::encode_all(text.as_bytes(), 3).unwrap();
    std::fs::write(&file, &readable).unwrap();

    for _ in 0..2 {
        let hub = hub_in(&tmp).await;
        let now = std::fs::read(&file).unwrap();
        assert!(now.starts_with(b"SKNE1"), "still readable");
        assert!(!now.windows(readable.len()).any(|w| w == readable));
        let url = format!("http://{}/api/v1/projects/garden/scratch/{handle}", hub.addr);
        assert_eq!(Client::new().get(url).send().await.unwrap().text().await.unwrap(), text);
    }
    assert_eq!(std::fs::read_dir(tmp.join("scratch")).unwrap().count(), 1, "nothing left beside it");
}

#[tokio::test]
async fn an_old_computer_says_that_it_has_to_be_connected_again() {
    let tmp = TestDir::new("v2_computer");
    let hub = hub_in(&tmp).await;
    let db = &hub.state.db;
    let master_key = skein_core::crypto::load_or_create_master_key_with_location(&tmp).unwrap().0;
    call(&hub, Method::POST, "/api/v1/projects", json!({"slug": "garden", "name": "Garden"})).await;
    let fp = "fp_of_the_laptop";
    let device = call(&hub, Method::POST, "/api/v1/auth/enroll",
        json!({"device_name": "old-laptop", "agent_runtime": "claude-code", "device_fp": fp, "public_nkey": "UABC"})).await;
    let old = device["enrollment_id"].as_str().unwrap().to_string();
    // Version 2 approved it without a wake key, which the route no longer does.
    let allowed = serde_json::from_value(json!({"projects": ["*"], "wire_tier": "T1", "allow_t3": false})).unwrap();
    db.approve_device(&old, &allowed).unwrap().unwrap();

    let connect = || {
        db.connect_computer("", "Alex", "laptop", "linux", "UABC", fp, &["claude".into()], &[], &master_key).unwrap()
    };
    let runner = format!("runner-{}", &fp[..10]);
    let beat = |id: String| {
        let beat = json!({"runner_id": id, "name": "laptop", "os": "linux", "device_fp": fp, "projects": ["garden"], "agents": ["claude"], "status": "online"});
        call(&hub, Method::POST, "/api/v1/runners/heartbeat", beat)
    };
    // Its state, and whether its computer has to be connected again.
    let state_of = || async {
        let agents = call(&hub, Method::GET, "/api/v1/projects/garden/agents", Value::Null).await;
        let claude = agents["agents"].as_array().unwrap().iter().find(|a| a["agent_id"] == "claude@laptop").expect("in the list").clone();
        (claude["state"].as_str().unwrap().to_string(), claude["connect_again"].as_bool().unwrap())
    };
    let asleep = |connect_again: bool| (if connect_again { "offline" } else { "wakeable" }.to_string(), connect_again);
    let send = |text: &'static str| {
        let body = json!({"text": text, "sprint": "s1", "sender": "Alex", "targets": ["claude@laptop"]});
        let sent = call(&hub, Method::POST, "/api/v1/projects/garden/send", body);
        async move { sent.await["deliveries"][0].clone() }
    };
    let wakes = || async { call(&hub, Method::GET, "/api/v1/projects/garden/wakes", Value::Null).await["wakes"].as_array().unwrap().clone() };
    let again = |id: &str| db.list_computers(None).unwrap().into_iter().find(|c| c.id == id).unwrap().connect_again;

    beat(runner.clone()).await;
    skein_core::test_dir::turn_on_agents(db, "garden"); // its owner did, so only the missing key is in the way
    assert!(again(&old));
    assert_eq!(state_of().await, asleep(true), "a message would wait for ever");
    assert_eq!(send("Are you there?").await["status"], "queued", "nothing is waking there");
    let all = json!({"target_agent": "claude", "prompt": "And you?", "sprint": "s1", "requested_by": "Alex"});
    assert_eq!(call(&hub, Method::POST, "/api/v1/projects/garden/wake", all).await["runner_matched"], false);

    // Open in a terminal, but it does not read: after 20 seconds nothing is waking either.
    let hello = json!({"agent_id": "claude@laptop", "display_name": "Claude", "runtime": "claude", "computer": "laptop", "status": "awake"});
    call(&hub, Method::POST, "/api/v1/projects/garden/presence/heartbeat", hello).await;
    assert_eq!(state_of().await, ("awake".to_string(), true));
    let open = send("Read this").await;
    assert_eq!(open["status"], "delivered");
    assert!(open["fallback_wake_at"].is_string(), "it does not stay unread without a word: {open}");
    let key = skein_core::crypto::derive_sqlcipher_key_hex(&master_key);
    let disk = rusqlite::Connection::open(tmp.join("skein.sqlite3")).unwrap();
    disk.execute_batch(&format!("PRAGMA key = \"x'{key}'\"; UPDATE message_deliveries SET fallback_after_epoch = 1 WHERE status = 'delivered';")).unwrap();
    for _ in 0..80 {
        if wakes().await.len() == 3 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    let waiting = wakes().await;
    assert_eq!(waiting.len(), 3);
    assert!(waiting.iter().all(|w| w["status"] == "queued" && w["runner_id"] == ""), "{waiting:?}");
    hub.state.presence.write().unwrap().clear();

    // Turned off, it keeps its name: a session from before computers had one is still found by it.
    db.upsert_session("before-names", "garden", "codex", "", fp, None).unwrap();
    let off = json!({"runner_id": runner, "name": "laptop", "os": "linux", "device_fp": fp, "projects": ["garden"], "agents": ["claude"], "status": "offline"});
    call(&hub, Method::POST, "/api/v1/runners/heartbeat", off).await;
    let agents = call(&hub, Method::GET, "/api/v1/projects/garden/agents", Value::Null).await;
    let ids: Vec<_> = agents["agents"].as_array().unwrap().iter().map(|a| a["agent_id"].as_str().unwrap()).collect();
    assert!(ids.contains(&"codex@laptop"), "{ids:?}");

    let (new, same_runner, _, _) = connect();
    assert_eq!(same_runner, runner);
    let handed_out = beat(runner.clone()).await["pending_wakes"][0]["wake"]["prompt"].clone();
    assert_eq!(handed_out, "Are you there?", "what waited is worked on now, the oldest first");
    assert!(!again(&new));
    assert_eq!(state_of().await, asleep(false));

    // Tidying the old entry away leaves the new one working. Removing the new one ends it.
    call(&hub, Method::POST, &format!("/api/v1/admin/devices/{old}/revoke"), json!({})).await;
    assert!(db.get_runner_wake_key(&runner, &master_key).unwrap().is_some());
    assert_eq!(state_of().await, asleep(false));
    db.revoke_computer(&new).unwrap();
    assert!(db.get_runner_wake_key(&runner, &master_key).unwrap().is_none());

    // The other way round, the older entry does not keep a removed computer alive.
    let (first, ..) = connect();
    let (second, ..) = connect();
    let (third, ..) = connect();
    db.revoke_computer(&second).unwrap();
    assert!(db.get_runner_wake_key(&runner, &master_key).unwrap().is_some());
    db.revoke_computer(&third).unwrap();
    assert!(db.get_runner_wake_key(&runner, &master_key).unwrap().is_none());
    assert!(db.list_computers(None).unwrap().iter().any(|c| c.id == first));
    drop(hub);
}
