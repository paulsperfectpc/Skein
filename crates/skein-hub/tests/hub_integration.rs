use serde_json::{json, Value};
use skein_core::config::{SecurityMode, SkeinConfig, WireTier};
use skein_core::test_dir::TestDir;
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
    let tmp = TestDir::new("hub_test");
    let nats_port = free_port();
    let mut cfg = SkeinConfig::default();
    cfg.security.mode = SecurityMode::Open; // exercises open -> strict transition below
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
            "sender": "Neon-Core", "recipient": "Claude-Web", "tag": "HANDOFF",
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
    // Opened at their own address, the scripts in an HTML plan must not run as the person who opens it. And no
    // other page may show the Hub in a frame.
    let html = json!({"sprint": "s1", "title": "Page", "format": "html", "content": "<script>fetch('/api/v1/me')</script>"});
    let up: Value = http.post(format!("{base}/api/v1/projects/demo/plans")).json(&html).send().await.unwrap().json().await.unwrap();
    let raw = http.get(format!("{base}/api/v1/projects/demo/plans/{}", up["plan"]["id"].as_str().unwrap())).send().await.unwrap();
    assert!(raw.headers()["content-security-policy"].to_str().unwrap().ends_with("; sandbox"), "{raw:?}");
    let page = http.get(format!("{base}/connect-computer?port=1")).send().await.unwrap();
    assert_eq!(page.headers()["x-frame-options"], "DENY");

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
        .header("X-Skein-Key", &admin_key)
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
}

#[test]
fn claude_mem_sqlite_import_migrates_all_four_tables() {
    let tmp = TestDir::new("cmem_import");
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
    let hits = db.search_memory_index("my-proj", Some("JetStream"), &Default::default(), 10).unwrap();
    assert_eq!(hits.len(), 1);
    let sums = db.list_summaries("my-proj", 10).unwrap();
    assert_eq!(sums.len(), 1);
    assert!(sums[0].learned.contains("10065"));
}

#[tokio::test]
async fn verbose_111_msg_replay_achieves_over_75_percent_token_savings() {
    let tmp = TestDir::new("bench");
    let mut cfg = SkeinConfig::default();
    cfg.security.mode = SecurityMode::Open;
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
                "recipient": format!("Agent-{}", (i + 1) % 4),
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
}

#[tokio::test]
async fn v2_full_lifecycle_handshake_http_mcp_skills_git_and_wake() {
    let tmp = TestDir::new("v2_it");
    let mut cfg = SkeinConfig::default();
    cfg.security.mode = SecurityMode::Open;
    cfg.hub.http_addr = "127.0.0.1:0".to_string();
    cfg.hub.manage_local_nats = false;
    cfg.hub.nats_url = "nats://127.0.0.1:1".to_string();
    cfg.hub.data_dir = tmp.display().to_string();
    cfg.memory.provider = "deterministic".to_string();

    let hub = start_hub(cfg).await.unwrap();
    let base = format!("http://{}", hub.addr);
    let http = reqwest::Client::new();

    // 1. Create project with agent picker -> auto-bootstraps universal + per-agent skills
    let proj_resp: Value = http
        .post(format!("{base}/api/v1/projects"))
        .json(&json!({
            "slug": "alpha",
            "name": "Alpha App",
            "description": "Rust + Preact test app",
            "agents": ["claude", "gemini"],
            "detected_stack": ["rust", "preact"],
            "git_remote_url": "https://user:secret@github.com/paulsperfectpc/Skein.git"
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(proj_resp["project"]["slug"], "alpha");
    assert!(proj_resp["skills_bootstrapped"].as_u64().unwrap() >= 4);

    // 2. Swap in Codex mid-project -> carries over & adds codex playbook
    let add_agent: Value = http
        .post(format!("{base}/api/v1/projects/alpha/agents"))
        .json(&json!({"runtime": "codex", "display_name": "Codex CLI"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(add_agent["agent"]["runtime"], "codex");
    assert_eq!(add_agent["skills_added"].as_array().unwrap().len(), 1);

    // 3. Compiled universal AGENTS.md + per-runtime bundle
    let bundle: Value = http
        .get(format!("{base}/api/v1/projects/alpha/skills/bundle?runtime=all"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(bundle["agents_md_block"]
        .as_str()
        .unwrap()
        .contains("<!-- SKEIN:MANAGED:START -->"));
    assert!(bundle["files"].as_array().unwrap().len() >= 4);

    // 4. GET /connect + POST /api/v1/handshake (GUI App lacking CLI -> HTTP /mcp + copy-paste prompt!)
    let connect_txt = http
        .get(format!("{base}/connect?project=alpha"))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(connect_txt.contains("/api/v1/handshake"));
    assert!(connect_txt.contains("/mcp?project=alpha"));

    let hs1: Value = http
        .post(format!("{base}/api/v1/handshake"))
        .json(&json!({
            "project": "alpha",
            "agent_name": "Claude-Desktop",
            "runtime": "claude-desktop",
            "surface": "app",
            "os": "windows",
            "capabilities": {
                "has_mcp": false,
                "has_http_mcp": false,
                "has_skein_cli": false,
                "has_git": true
            }
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(hs1["handshake"]["status"], "needs_setup");
    assert!(hs1["carryover_bundle"].is_null());
    let missing = hs1["handshake"]["missing"].as_array().unwrap();
    let http_gap = missing.iter().find(|m| m["id"] == "http_mcp_server").unwrap();
    assert_eq!(http_gap["requires_user_confirmation"], true);
    assert!(http_gap["copy_paste_prompt"]
        .as_str()
        .unwrap()
        .contains("/mcp?project=alpha"));

    // Re-call handshake once Streamable HTTP /mcp is wired -> ready_http_mcp + full carryover_bundle!
    let hs2: Value = http
        .post(format!("{base}/api/v1/handshake"))
        .json(&json!({
            "project": "alpha",
            "agent_name": "Claude-Desktop",
            "runtime": "claude-desktop",
            "surface": "app",
            "os": "windows",
            "capabilities": {
                "has_mcp": true,
                "has_http_mcp": true,
                "has_skein_cli": false,
                "has_git": true,
                "has_project_skills": true
            }
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(hs2["handshake"]["status"], "ready_http_mcp");
    assert!(hs2["carryover_bundle"]["skills"].as_array().unwrap().len() >= 3);

    // 5. Hub-native Streamable HTTP POST /mcp (12 tools, zero binary required!)
    let mcp_init = http
        .post(format!("{base}/mcp?project=alpha&agent=Claude-Desktop"))
        .json(&json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {}}))
        .send()
        .await
        .unwrap();
    assert_eq!(mcp_init.status(), 200);
    assert!(mcp_init.headers().contains_key("mcp-session-id"));

    let mcp_list: Value = http
        .post(format!("{base}/mcp?project=alpha"))
        .json(&json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list", "params": {}}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(mcp_list["result"]["tools"].as_array().unwrap().len(), 12);

    let mcp_skills: Value = http
        .post(format!("{base}/mcp?project=alpha"))
        .json(&json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "tools/call",
            "params": {"name": "skills_list", "arguments": {"agent": "claude"}}
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(mcp_skills["result"]["isError"], false);
    assert!(mcp_skills["result"]["content"][0]["text"]
        .as_str()
        .unwrap()
        .contains("claude-runtime-playbook"));

    // 6. Client-pushed Visual Git snapshot (scrubs credentials) + Overview
    let git_snap: Value = http
        .post(format!("{base}/api/v1/projects/alpha/git/snapshot"))
        .json(&json!({
            "source_id": "win-desktop",
            "agent_name": "Claude-Desktop",
            "repo_name": "paulsperfectpc/Skein",
            "remote_url": "https://user:ghp_leaked@github.com/paulsperfectpc/Skein.git",
            "default_branch": "main",
            "current_branch": "feat/ui",
            "head_sha": "abc1234",
            "dirty_modified": 1,
            "ahead": 2,
            "branches": [{"name": "feat/ui", "sha": "abc1234", "is_current": true, "ahead": 2}],
            "commits": [{"sha": "abc1234", "short_sha": "abc1234", "parents": ["0000000"], "refs": ["HEAD -> feat/ui"], "subject": "feat: clean workspace", "author": "Claude", "timestamp": "2026-12-21T23:20:00Z", "branch_hint": "feat/ui"}],
            "prs": [{"number": 9, "title": "Minimalist UI", "state": "open", "head_branch": "feat/ui", "base_branch": "main", "checks_status": "passing"}]
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(!git_snap["git"]["remote_url"]
        .as_str()
        .unwrap()
        .contains("ghp_leaked"));
    assert_eq!(git_snap["git"]["health_state"], "dirty");
    assert_eq!(git_snap["git"]["open_prs"].as_array().unwrap().len(), 1);

    // 7. Outbound `skein runner` heartbeat + Workspace @Mention Wake dispatch + completion
    let hb: Value = http
        .post(format!("{base}/api/v1/runners/heartbeat"))
        .json(&json!({
            "runner_id": "runner-win11",
            "name": "Paul-Desktop",
            "os": "windows",
            "projects": ["alpha"],
            "agents": ["claude", "gemini"],
            "transport": "nats",
            "status": "online"
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(hb["runner"]["is_online"], true);
    skein_core::test_dir::turn_on_agents(&hub.state.db, "alpha"); // as its owner would in the Hub
    let key = http.post(format!("{base}/api/v1/admin/runners/runner-win11/key")).json(&json!({ "name": "Paul-Desktop" }));
    assert!(key.send().await.unwrap().status().is_success());

    let wake_resp: Value = http
        .post(format!("{base}/api/v1/projects/alpha/wake"))
        .json(&json!({
            "sprint": "s1",
            "target_agent": "claude",
            "requested_by": "Paul",
            "prompt": "Check why the Vite build warned on Settings"
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(wake_resp["runner_matched"], true);
    assert_eq!(wake_resp["wake"]["status"], "dispatched");
    let wake_id = wake_resp["wake"]["id"].as_str().unwrap();

    let wake_done: Value = http
        .post(format!("{base}/api/v1/projects/alpha/wakes/{wake_id}/status"))
        .json(&json!({
            "runner_id": "runner-win11",
            "status": "completed",
            "result_note": "Fixed CSS warning in SettingsPanel"
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(wake_done["wake"]["status"], "completed");

    // 8. Stop hook triggers deterministic auto-skill evolution + Overview & BYOM Test Connection
    let _ = http
        .post(format!("{base}/api/v1/projects/alpha/memory/hooks/post_tool_use"))
        .json(&json!({
            "session_id": "sess-v2",
            "agent_name": "Claude-Desktop",
            "agent_runtime": "claude",
            "tool_name": "run_command",
            "tool_output": "error: clippy warning in v2_routes",
            "is_error": true,
            "files_modified": ["crates/skein-hub/src/v2_routes.rs"]
        }))
        .send()
        .await
        .unwrap();
    let stop_resp: Value = http
        .post(format!("{base}/api/v1/projects/alpha/memory/hooks/stop"))
        .json(&json!({
            "session_id": "sess-v2",
            "agent_name": "Claude-Desktop",
            "agent_runtime": "claude"
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(stop_resp["skills_evolved"].as_u64().unwrap() >= 1);

    let mem_test: Value = http
        .post(format!("{base}/api/v1/memory/test"))
        .json(&json!({"provider": "deterministic"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(mem_test["ok"], true);

    let overview: Value = http
        .get(format!("{base}/api/v1/overview"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(overview["lifetime_savings"]["total_projects"].as_u64().unwrap() >= 2);
    assert_eq!(overview["lifetime_savings"]["online_runners"], 1);
    assert!(!overview["recent_skill_updates"].as_array().unwrap().is_empty());

    hub.server_task.abort();
}

#[tokio::test]
async fn phase0_strict_default_nats_auth_and_signed_wake_frames() {
    use skein_core::security::{sign_wake_frame, verify_wake_frame, WAKE_MAX_AGE_SECS};
    use skein_core::types::SignedWakeFrame;

    let tmp = TestDir::new("phase0");
    let nats_port = free_port();
    let mut cfg = SkeinConfig::default();
    // Do NOT override cfg.security.mode: new installs MUST default to strict!
    cfg.hub.http_addr = "127.0.0.1:0".to_string();
    cfg.hub.nats_url = format!("nats://127.0.0.1:{nats_port}");
    cfg.hub.manage_local_nats = true;
    cfg.hub.data_dir = tmp.display().to_string();
    cfg.memory.provider = "deterministic".to_string();

    let hub = start_hub(cfg).await.expect("start default strict hub");
    let base = format!("http://{}", hub.addr);
    let admin_key = hub.state.admin_key.clone();
    let http = reqwest::Client::new();

    // 1. Default mode is strict with no open-mode warning
    let info: Value = http.get(format!("{base}/api/v1/info")).send().await.unwrap().json().await.unwrap();
    assert_eq!(info["security_mode"], "strict");
    assert!(info.get("security_warning").is_none() || info["security_warning"].is_null());

    // 2. Keyless POST /wake is refused (401)
    let keyless_wake = http
        .post(format!("{base}/api/v1/projects/p0/wake"))
        .json(&json!({"target_agent": "claude", "prompt": "whoami"}))
        .send()
        .await
        .unwrap();
    assert_eq!(keyless_wake.status(), 401);

    // 3. Managed NATS requires token auth (unauthenticated connect must fail!)
    let nats_token = hub.state.config.read().unwrap().hub.nats_token.clone();
    if hub.state.nats.is_some() {
        let tok = nats_token.as_deref().expect("sidecar nats_token should exist");
        assert!(
            async_nats::connect(format!("nats://127.0.0.1:{nats_port}")).await.is_err(),
            "unauthenticated NATS connection must be refused"
        );
        assert!(
            async_nats::ConnectOptions::with_token(tok.to_string())
                .connect(format!("nats://127.0.0.1:{nats_port}"))
                .await
                .is_ok(),
            "authenticated NATS connection should succeed"
        );
    }

    // 4. Unenrolled runner receives NO unsigned pending wakes over HTTP
    let hb_unenrolled: Value = http
        .post(format!("{base}/api/v1/runners/heartbeat"))
        .header("X-Skein-Key", &admin_key)
        .json(&json!({
            "runner_id": "runner-p0",
            "name": "P0-Mac",
            "os": "macos",
            "device_fp": "fp-p0",
            "projects": ["p0"],
            "agents": ["claude"],
            "transport": "http",
            "status": "online"
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(hb_unenrolled["wake_key_enrolled"], false);

    let wake_res: Value = http
        .post(format!("{base}/api/v1/projects/p0/wake"))
        .header("X-Skein-Key", &admin_key)
        .json(&json!({"target_agent": "claude", "prompt": "check status"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let wake_id = wake_res["wake"]["id"].as_str().unwrap().to_string();

    let hb_still_unenrolled: Value = http
        .post(format!("{base}/api/v1/runners/heartbeat"))
        .header("X-Skein-Key", &admin_key)
        .json(&json!({
            "runner_id": "runner-p0",
            "name": "P0-Mac",
            "os": "macos",
            "device_fp": "fp-p0",
            "projects": ["p0"],
            "agents": ["claude"],
            "transport": "http",
            "status": "online"
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(hb_still_unenrolled["pending_wakes"].as_array().unwrap().is_empty());
    skein_core::test_dir::turn_on_agents(&hub.state.db, "p0"); // as its owner would in the Hub

    // 5. Provision per-runner wake key -> HTTP pickup returns valid SignedWakeFrame
    let key_resp: Value = http
        .post(format!("{base}/api/v1/admin/runners/runner-p0/key"))
        .header("X-Skein-Key", &admin_key)
        .json(&json!({"name": "P0-Mac", "device_fp": "fp-p0"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let wake_key = key_resp["wake_key"].as_str().unwrap().to_string();
    assert!(wake_key.starts_with("skn_wk_"));

    let hb_enrolled: Value = http
        .post(format!("{base}/api/v1/runners/heartbeat"))
        .header("X-Skein-Key", &admin_key)
        .json(&json!({
            "runner_id": "runner-p0",
            "name": "P0-Mac",
            "os": "macos",
            "device_fp": "fp-p0",
            "projects": ["p0"],
            "agents": ["claude"],
            "transport": "http",
            "status": "online"
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(hb_enrolled["wake_key_enrolled"], true);
    let pending = hb_enrolled["pending_wakes"].as_array().unwrap();
    assert_eq!(pending.len(), 1);
    let frame: SignedWakeFrame = serde_json::from_value(pending[0].clone()).unwrap();
    assert_eq!(frame.wake.id, wake_id);
    let now = chrono::Utc::now().timestamp();
    assert!(verify_wake_frame(&wake_key, "runner-p0", &frame, now, WAKE_MAX_AGE_SECS).is_ok());

    // Hand-made stale or forged frame is refused
    let stale = sign_wake_frame(&wake_key, &frame.wake, "runner-p0", now - 120).unwrap();
    assert!(verify_wake_frame(&wake_key, "runner-p0", &stale, now, WAKE_MAX_AGE_SECS).is_err());

    // 6. Open-mode Hub emits explicit security_warning in /api/v1/info
    let _ = http
        .patch(format!("{base}/api/v1/security/mode"))
        .header("X-Skein-Key", &admin_key)
        .json(&json!({"mode": SecurityMode::Open}))
        .send()
        .await
        .unwrap();
    let open_info: Value = http.get(format!("{base}/api/v1/info")).send().await.unwrap().json().await.unwrap();
    assert_eq!(open_info["security_mode"], "open");
    assert!(open_info["security_warning"].as_str().unwrap_or("").contains("open mode"));

    hub.server_task.abort();
    drop(hub.sidecar);
}

#[tokio::test]
async fn settings_from_the_page_work_and_survive_a_restart() {
    let dir = TestDir::new("settings");
    let start = || async {
        let mut cfg = SkeinConfig::default();
        cfg.hub.http_addr = "127.0.0.1:0".to_string();
        cfg.hub.nats_url = "nats://127.0.0.1:1".to_string();
        cfg.hub.manage_local_nats = false;
        cfg.hub.data_dir = dir.display().to_string();
        cfg.memory.provider = "deterministic".to_string();
        cfg.security.mode = SecurityMode::Open;
        start_hub(cfg).await.unwrap()
    };
    let hub = start().await;
    let change = |url: String, body: Value| async move {
        let resp = reqwest::Client::new().patch(url).json(&body).send().await.unwrap();
        assert_eq!(resp.status(), 200, "{body}");
    };
    let url = |hub: &skein_hub::RunningHub| format!("http://{}/api/v1/scratch/config", hub.addr);
    // One after the other: a change keeps what was saved before.
    change(url(&hub), json!({"max_bytes": 5_368_709_120u64, "default_ttl_secs": 3600})).await;
    change(url(&hub), json!({"max_size": "10GiB"})).await;

    // The message limits count at once, also for an agent that has already used up the old ones.
    let send = |hub: &skein_hub::RunningHub| {
        let url = format!("http://{}/api/v1/projects/demo/messages", hub.addr);
        async move {
            let body = json!({"sender": "Claude", "recipient": "Neon", "text": "done"});
            reqwest::Client::new().post(url).json(&body).send().await.unwrap().status().as_u16()
        }
    };
    let wire = |hub: &skein_hub::RunningHub| format!("http://{}/api/v1/wire/config", hub.addr);
    change(wire(&hub), json!({"max_msgs_per_5min": 2})).await;
    assert_eq!([send(&hub).await, send(&hub).await, send(&hub).await], [201, 201, 429]);
    hub.server_task.abort();
    drop(hub);

    let hub = start().await;
    assert_eq!([send(&hub).await, send(&hub).await, send(&hub).await], [201, 201, 429]);
    let now: Value = reqwest::get(url(&hub)).await.unwrap().json().await.unwrap();
    assert_eq!((&now["max_bytes"], &now["default_ttl_secs"]), (&json!(10_737_418_240u64), &json!(3600)));
    hub.server_task.abort();
}
