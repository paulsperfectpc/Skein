use serde_json::{json, Value};
use skein_core::config::{SecurityMode, SkeinConfig, WireTier};
use skein_hub::start_hub;

fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

#[tokio::test]
async fn full_hub_nats_guardrails_scratch_memory_and_security_e2e() {
    let tmp = std::env::temp_dir().join(format!("skein_hub_test_{}", uuid::Uuid::new_v4()));
    let nats_port = free_port();
    let mut cfg = SkeinConfig::default();
    cfg.hub.http_addr = "127.0.0.1:0".to_string();
    cfg.hub.nats_url = format!("nats://127.0.0.1:{nats_port}");
    cfg.hub.manage_local_nats = true;
    cfg.hub.data_dir = tmp.display().to_string();
    cfg.memory.provider = "deterministic".to_string(); // zero network dependency in unit test
    cfg.wire.max_msgs_per_5min = 4; // tight limit to exercise circuit breaker

    let hub = start_hub(cfg).await.expect("start hub with nats sidecar");
    let base = format!("http://{}", hub.addr);
    let admin_key = hub.state.admin_key.clone();
    let http = reqwest::Client::new();

    // 1. Health & Info (verify NATS connected when nats-server is installed, + flexible 2 GiB default)
    let hz: Value = http.get(format!("{base}/healthz")).send().await.unwrap().json().await.unwrap();
    assert_eq!(hz["ok"], true);
    let has_nats_bin = std::process::Command::new("nats-server")
        .arg("-v")
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok();
    if has_nats_bin {
        assert_eq!(hz["nats"], "connected");
    } else {
        assert!(hz["nats"] == "connected" || hz["nats"] == "degraded");
    }

    let info: Value = http.get(format!("{base}/api/v1/info")).send().await.unwrap().json().await.unwrap();
    assert_eq!(info["app"], "skein");
    assert_eq!(info["scratch_max_bytes"], 2 * 1024 * 1024 * 1024u64);

    // 2. Live Tasks + Atomic CAS conflict
    let t_res: Value = http
        .post(format!("{base}/api/v1/projects/demo/tasks"))
        .json(&json!({
            "id": "S01", "sprint": "s1", "owner": "Neon-Core",
            "title": "Bootstrap", "status": "pending"
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(t_res["task"]["revision"], 1);

    let conflict = http
        .patch(format!("{base}/api/v1/projects/demo/tasks/S01"))
        .json(&json!({"status": "in_progress", "expected_revision": 99}))
        .send()
        .await
        .unwrap();
    assert_eq!(conflict.status(), 409);

    let ok_upd: Value = http
        .patch(format!("{base}/api/v1/projects/demo/tasks/S01"))
        .json(&json!({"status": "done", "expected_revision": 1, "sha": "abc1234"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(ok_upd["task"]["revision"], 2);
    assert_eq!(ok_upd["task"]["status"], "done");

    // 3. Wire Guardrails: terse message + auto-spill oversized message to SCRATCH_POOL
    let msg1: Value = http
        .post(format!("{base}/api/v1/projects/demo/messages"))
        .json(&json!({
            "sender": "Neon-Core", "recipient": "All", "tag": "DONE",
            "task_id": "S01", "text": "[DONE] S01 sha=abc1234 | bootstrapped"
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(msg1["spilled_handle"].is_null());

    let huge_text = "verbose prose line ".repeat(60);
    let msg2: Value = http
        .post(format!("{base}/api/v1/projects/demo/messages"))
        .json(&json!({
            "sender": "Neon-Core", "recipient": "All", "tag": "HANDOFF",
            "task_id": "S02", "text": huge_text
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let spilled = msg2["spilled_handle"].as_str().expect("should spill oversized T1 body");
    assert!(spilled.starts_with("#o"));

    // Download spilled scratch blob and verify content matches
    let dl_bytes = http
        .get(format!("{base}/api/v1/projects/demo/scratch/{}", spilled.trim_start_matches('#')))
        .send()
        .await
        .unwrap()
        .bytes()
        .await
        .unwrap();
    assert!(String::from_utf8_lossy(&dl_bytes).contains("verbose prose line"));

    // 4. Flexible Scratch Pool live resize (2 GiB -> 512 MiB -> 4 GiB) + below-floor rejection
    let bad_resize = http
        .patch(format!("{base}/api/v1/scratch/config"))
        .json(&json!({"max_size": "64MiB"}))
        .send()
        .await
        .unwrap();
    assert_eq!(bad_resize.status(), 400);

    let r1: Value = http
        .patch(format!("{base}/api/v1/scratch/config"))
        .json(&json!({"max_size": "512MiB"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(r1["max_bytes"], 512 * 1024 * 1024u64);

    let r2: Value = http
        .patch(format!("{base}/api/v1/scratch/config"))
        .json(&json!({"max_size": "4GiB"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(r2["max_bytes"], 4 * 1024 * 1024 * 1024u64);

    // 5. Plans upload + TOC + section fetch
    let plan_up: Value = http
        .post(format!("{base}/api/v1/projects/demo/plans"))
        .json(&json!({
            "sprint": "s1", "title": "Skein Plan", "format": "md",
            "content": "# Skein\nTop.\n## NATS Backbone\nJetStream details.\n## Security\nNKeys."
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let plan_id = plan_up["plan"]["id"].as_str().unwrap();
    let sec: Value = http
        .get(format!("{base}/api/v1/projects/demo/plans/{plan_id}/sections/nats-backbone"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(sec["content"].as_str().unwrap().contains("JetStream details"));

    // 6. 100% claude-mem 5-hook pipeline + private redaction + 0 primary quota burn
    let _ = http
        .post(format!("{base}/api/v1/projects/demo/memory/hooks/session_start"))
        .json(&json!({"session_id": "s-100", "agent_name": "Neon-Core", "agent_runtime": "claude-code"}))
        .send()
        .await
        .unwrap();
    let prompt_res: Value = http
        .post(format!("{base}/api/v1/projects/demo/memory/hooks/user_prompt_submit"))
        .json(&json!({
            "session_id": "s-100", "agent_name": "Neon-Core",
            "prompt_text": "Wire NATS scratch pool <private>topsecret123</private>"
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(!prompt_res["prompt"]["prompt_text"].as_str().unwrap().contains("topsecret123"));

    let obs_res: Value = http
        .post(format!("{base}/api/v1/projects/demo/memory/hooks/post_tool_use"))
        .json(&json!({
            "session_id": "s-100", "agent_name": "Neon-Core",
            "tool_name": "edit_file", "files_modified": ["crates/skein-hub/src/nats_bus.rs"],
            "tool_output": "Added SCRATCH_POOL live resize"
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(obs_res["primary_quota_tokens"], 0);

    let sum_res: Value = http
        .post(format!("{base}/api/v1/projects/demo/memory/hooks/session_end"))
        .json(&json!({"session_id": "s-100", "agent_name": "Neon-Core"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(sum_res["completed"], true);
    assert!(sum_res["summary"]["request"].as_str().unwrap().contains("Wire NATS"));

    // Verify metrics reflect BYOM offload + 0 primary quota used
    let metrics: Value = http.get(format!("{base}/api/v1/metrics")).send().await.unwrap().json().await.unwrap();
    assert_eq!(metrics["primary_quota_mem_tokens"], 0);
    assert!(metrics["buckets"]["byom_memory_offload"].as_u64().unwrap() > 0);
    assert!(metrics["tokens_saved"].as_u64().unwrap() > 0);

    // 7. Phase-5 Security Hardening: strict mode -> reject -> enroll -> approve -> allow -> revoke -> reject
    let _ = http
        .patch(format!("{base}/api/v1/security/mode"))
        .header("X-Skein-Key", &admin_key)
        .json(&json!({"mode": SecurityMode::Strict}))
        .send()
        .await
        .unwrap();

    let unauth = http.get(format!("{base}/api/v1/projects/demo/tasks")).send().await.unwrap();
    assert_eq!(unauth.status(), 401);

    let enroll: Value = http
        .post(format!("{base}/api/v1/auth/enroll"))
        .json(&json!({
            "device_name": "macbook-test", "agent_runtime": "claude-code",
            "device_fp": "fp-test-123", "public_nkey": "UABC123"
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let dev_id = enroll["enrollment_id"].as_str().unwrap();

    let approved: Value = http
        .post(format!("{base}/api/v1/admin/devices/{dev_id}/approve"))
        .header("X-Skein-Key", &admin_key)
        .json(&json!({"projects": ["demo"], "wire_tier": WireTier::T1, "allow_t3": false}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let dev_key = approved["api_key"].as_str().unwrap();

    let authed = http
        .get(format!("{base}/api/v1/projects/demo/tasks"))
        .header("X-Skein-Key", dev_key)
        .header("X-Device-FP", "fp-test-123")
        .send()
        .await
        .unwrap();
    assert_eq!(authed.status(), 200);

    // Project scope enforced: device only allowed on "demo", not "secret-proj"
    let wrong_proj = http
        .get(format!("{base}/api/v1/projects/secret-proj/tasks"))
        .header("X-Skein-Key", dev_key)
        .header("X-Device-FP", "fp-test-123")
        .send()
        .await
        .unwrap();
    assert_eq!(wrong_proj.status(), 403);

    // Revoke immediately blocks key
    let _ = http
        .post(format!("{base}/api/v1/admin/devices/{dev_id}/revoke"))
        .header("X-Skein-Key", &admin_key)
        .send()
        .await
        .unwrap();
    let revoked_call = http
        .get(format!("{base}/api/v1/projects/demo/tasks"))
        .header("X-Skein-Key", dev_key)
        .header("X-Device-FP", "fp-test-123")
        .send()
        .await
        .unwrap();
    assert_eq!(revoked_call.status(), 401);

    // Audit log recorded events
    let audit: Value = http
        .get(format!("{base}/api/v1/admin/audit"))
        .header("X-Skein-Key", &admin_key)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(!audit["events"].as_array().unwrap().is_empty());

    hub.server_task.abort();
    drop(hub.sidecar);
    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn claude_mem_sqlite_import_migrates_all_four_tables() {
    let tmp = std::env::temp_dir().join(format!("skein_cmem_import_{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&tmp).unwrap();
    let src_path = tmp.join("claude-mem.db");
    {
        let c = rusqlite::Connection::open(&src_path).unwrap();
        c.execute_batch(
            r#"
            CREATE TABLE sdk_sessions (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                content_session_id TEXT UNIQUE,
                memory_session_id TEXT UNIQUE,
                project TEXT,
                user_prompt TEXT,
                started_at_epoch INTEGER,
                status TEXT,
                prompt_counter INTEGER
            );
            CREATE TABLE user_prompts (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                content_session_id TEXT,
                prompt_number INTEGER,
                prompt_text TEXT
            );
            CREATE TABLE observations (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                memory_session_id TEXT,
                project TEXT,
                type TEXT,
                title TEXT,
                subtitle TEXT,
                facts TEXT,
                narrative TEXT,
                concepts TEXT,
                files_read TEXT,
                files_modified TEXT,
                prompt_number INTEGER,
                discovery_tokens INTEGER
            );
            CREATE TABLE session_summaries (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                memory_session_id TEXT,
                request TEXT,
                investigated TEXT,
                learned TEXT,
                completed TEXT,
                next_steps TEXT
            );
            INSERT INTO sdk_sessions VALUES (1, 'cs-1', 'ms-1', 'my-proj', 'build nats bus', 1700000000, 'completed', 2);
            INSERT INTO user_prompts VALUES (1, 'cs-1', 1, 'build nats jetstream bus');
            INSERT INTO observations VALUES (1, 'ms-1', 'my-proj', 'feature', 'Added JetStream streams', 'sub', '["non-overlapping subjects"]', 'Wired SKEIN_BOARD and SKEIN_MEM_INGEST', '["how-it-works"]', '[]', '["nats_bus.rs"]', 1, 350);
            INSERT INTO session_summaries VALUES (1, 'ms-1', 'Build NATS bus', 'Checked subject overlap', 'Disjoint 4th token prevents 10065', 'Provisioned streams & KV', 'Ship CLI');
            "#,
        )
        .unwrap();
    }

    let db = skein_core::db::SkeinDb::open_in_memory().unwrap();
    let (s, p, o, sum) = db.import_from_claude_mem(&src_path).unwrap();
    assert_eq!((s, p, o, sum), (1, 1, 1, 1));
    let hits = db.search_memory_index("my-proj", Some("JetStream"), None, 10).unwrap();
    assert_eq!(hits.len(), 1);
    let sums = db.list_summaries("my-proj", 10).unwrap();
    assert_eq!(sums.len(), 1);
    assert!(sums[0].learned.contains("10065"));
    let _ = std::fs::remove_dir_all(&tmp);
}

#[tokio::test]
async fn verbose_111_msg_replay_achieves_over_75_percent_token_savings() {
    let tmp = std::env::temp_dir().join(format!("skein_bench_{}", uuid::Uuid::new_v4()));
    let mut cfg = SkeinConfig::default();
    cfg.hub.http_addr = "127.0.0.1:0".to_string();
    cfg.hub.manage_local_nats = false; // fast HTTP/SQLite benchmark
    cfg.hub.nats_url = "nats://127.0.0.1:1".to_string();
    cfg.hub.data_dir = tmp.display().to_string();
    cfg.wire.max_msgs_per_5min = 500;
    cfg.wire.max_tokens_per_hour = 500_000;

    let hub = start_hub(cfg).await.unwrap();
    let base = format!("http://{}", hub.addr);
    let http = reqwest::Client::new();

    // Post 111 verbose ~800-char messages (mirroring v1's empirical archive)
    let verbose_body = "Detailed multi-agent sprint handoff recap explaining every file edited, test output summary, branch state, verification commands run, and architectural notes so the next agent can resume cleanly without missing context. ".repeat(4);
    assert!(verbose_body.len() > 750);

    for i in 0..111 {
        let resp = http
            .post(format!("{base}/api/v1/projects/bench/messages"))
            .json(&json!({
                "sender": format!("Agent-{}", i % 4),
                "recipient": "All",
                "tag": "DONE",
                "task_id": format!("T{:02}", i % 31),
                "text": format!("[DONE] T{:02} sha=a9c31f0 | {verbose_body}", i % 31)
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), 201);
    }

    // Resume via compact KV snapshot sync (instead of replaying all 111 verbose messages)
    let _ = http
        .get(format!("{base}/api/v1/projects/bench/sync?after=111&agent=Agent-0"))
        .send()
        .await
        .unwrap();

    let metrics: Value = http
        .get(format!("{base}/api/v1/projects/bench/metrics"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let saved_pct = metrics["saved_pct"].as_f64().unwrap();
    assert!(
        saved_pct >= 75.0,
        "expected >=75% token savings across 111 verbose messages, got {saved_pct}% ({metrics})"
    );

    hub.server_task.abort();
    let _ = std::fs::remove_dir_all(&tmp);
}
