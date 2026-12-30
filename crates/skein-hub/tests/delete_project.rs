//! T40 integration tests:
//! - Part 1: Delete a project (owner-only, last-project refusal, running-agent refusal,
//!   files removed after transaction with startup retry, audit log kept + global project.delete line,
//!   shared 410 guard across all routes/MCP/runner/hooks, hook 200 ignored, explicit recreate/import clears marker,
//!   real NATS JetStream purge isolated across `game` vs `game-2` and `my.app` vs `my_app`, plus NATS-down retry).
//! - Part 2: Preview & delete messages older than 30 / 90 / 365 days (owner-only, preserves tasks/plans/notes, frees SQLite pages).
//!
//! Uses only isolated temp directories, NEVER touches any live Hub or user runner.

use futures::{SinkExt, StreamExt};
use reqwest::header::{COOKIE, ORIGIN};
use serde_json::{json, Value};
use skein_core::{
    config::{SecurityMode, SkeinConfig, WireTier},
    types::{CreateWakeRequest, UpdateWakeStatusRequest},
};
use skein_hub::{start_hub, RunningHub};
use std::path::{Path, PathBuf};

fn backdate_message(dir: &Path, msg_id: i64, created_at: &str) {
    let (master_key, _, _) = skein_core::crypto::load_or_create_master_key_with_location(dir).unwrap();
    let key_hex = skein_core::crypto::derive_sqlcipher_key_hex(&master_key);
    let conn = rusqlite::Connection::open(dir.join("skein.sqlite3")).unwrap();
    conn.execute_batch(&format!("PRAGMA key = \"x'{key_hex}'\";")).unwrap();
    conn.execute(
        "UPDATE messages SET created_at = ?1 WHERE id = ?2",
        rusqlite::params![created_at, msg_id],
    )
    .unwrap();
}

fn tmp_dir(label: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("skein_t40_{label}_{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

fn hub_cfg_no_nats(dir: &Path, mode: SecurityMode) -> SkeinConfig {
    let mut cfg = SkeinConfig::default();
    cfg.hub.http_addr = "127.0.0.1:0".to_string();
    cfg.hub.data_dir = dir.display().to_string();
    cfg.scratch.dir = Some(dir.join("scratch").display().to_string());
    cfg.hub.nats_url = String::new(); // explicitly no NATS for fast HTTP-only tests
    cfg.hub.manage_local_nats = false;
    cfg.security.mode = mode;
    cfg.security.require_hmac = false;
    cfg.memory.provider = "deterministic".to_string();
    cfg
}

fn hub_cfg_with_nats(dir: &Path, nats_port: u16, manage_local_nats: bool) -> SkeinConfig {
    let mut cfg = hub_cfg_no_nats(dir, SecurityMode::Open);
    cfg.hub.nats_url = format!("nats://127.0.0.1:{nats_port}");
    cfg.hub.manage_local_nats = manage_local_nats;
    cfg
}

async fn setup_owner_member_guest_agent(
    hub: &RunningHub,
    project: &str,
) -> (String, String, String, String) {
    let base = format!("http://{}", hub.addr);
    let http = reqwest::Client::new();

    // 1. Owner session cookie via Phase 2 setup flow
    let code = hub.state.auth.setup_code.clone();
    let claim = http
        .post(format!("{base}/api/v1/setup/claim"))
        .json(&json!({ "code": code }))
        .send()
        .await
        .unwrap();
    assert_eq!(claim.status(), 200);
    let setup_cookie = claim
        .headers()
        .get_all("set-cookie")
        .iter()
        .find_map(|v| v.to_str().ok().map(|s| s.split(';').next().unwrap().to_string()))
        .unwrap();
    let sec: Value = http
        .post(format!("{base}/api/v1/setup/secrets"))
        .header(COOKIE, &setup_cookie)
        .header(ORIGIN, &base)
        .json(&json!({}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let rec = sec["recovery_key"].as_str().unwrap();
    let rec_end: String = rec.chars().filter(|c| c.is_ascii_alphanumeric()).rev().take(6).collect::<String>().chars().rev().collect();
    let fin = http
        .post(format!("{base}/api/v1/setup/finish"))
        .header(COOKIE, &setup_cookie)
        .header(ORIGIN, &base)
        .json(&json!({
            "recovery_key_end": rec_end,
            "name": "Owner",
            "password": "owner-strong-password-123"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(fin.status(), 200);
    let owner_cookie = fin
        .headers()
        .get_all("set-cookie")
        .iter()
        .find_map(|v| {
            let s = v.to_str().ok()?.split(';').next()?;
            s.starts_with("skein_session=").then(|| s.to_string())
        })
        .unwrap();

    // Create target project so Hub has >= 2 projects
    let cp = http
        .post(format!("{base}/api/v1/projects"))
        .header(COOKIE, &owner_cookie)
        .header(ORIGIN, &base)
        .json(&json!({ "slug": project, "name": format!("{project} Name") }))
        .send()
        .await
        .unwrap();
    assert_eq!(cp.status(), 201);

    // 2. Member account with full scopes on `project`
    let inv: Value = http
        .post(format!("{base}/api/v1/projects/{project}/invites"))
        .header(COOKIE, &owner_cookie)
        .header(ORIGIN, &base)
        .json(&json!({
            "label": "Teammate",
            "scopes": {
                "can_read_board": true,
                "can_post_board": true,
                "can_claim_tasks": true,
                "can_read_plans": true,
                "can_read_memory": true,
                "can_use_scratch": true,
                "can_view_skills": true,
                "can_view_git": true,
                "can_wake_runners": true
            }
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let guest_tok = inv["token"].as_str().unwrap().to_string();

    let acc = http
        .post(format!("{base}/api/v1/invites/accept"))
        .header(ORIGIN, &base)
        .json(&json!({
            "token": &guest_tok,
            "name": "MemberUser",
            "password": "member-strong-password-123"
        }))
        .send()
        .await
        .unwrap();
    assert!(acc.status().is_success(), "invite accept status: {}", acc.status());
    let member_cookie = acc
        .headers()
        .get_all("set-cookie")
        .iter()
        .find_map(|v| {
            let s = v.to_str().ok()?.split(';').next()?;
            s.starts_with("skein_session=").then(|| s.to_string())
        })
        .unwrap();

    // 3. Second invite kept purely as guest link token
    let inv2: Value = http
        .post(format!("{base}/api/v1/projects/{project}/invites"))
        .header(COOKIE, &owner_cookie)
        .header(ORIGIN, &base)
        .json(&json!({
            "label": "GuestLink",
            "scopes": {
                "can_read_board": true,
                "can_post_board": true,
                "can_claim_tasks": true,
                "can_read_plans": true,
                "can_read_memory": true,
                "can_use_scratch": true,
                "can_view_skills": true,
                "can_view_git": true,
                "can_wake_runners": true
            }
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let guest_link_tok = inv2["token"].as_str().unwrap().to_string();

    // 4. Enrolled & approved agent device API key scoped to "*"
    let enrolled: Value = http
        .post(format!("{base}/api/v1/auth/enroll"))
        .json(&json!({
            "device_name": "AgentLaptop",
            "agent_runtime": "claude-code",
            "device_fp": "fp-agent-t40",
            "public_nkey": "UABC123"
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let dev_id = enrolled["enrollment_id"].as_str().unwrap();
    let appr: Value = http
        .post(format!("{base}/api/v1/admin/devices/{dev_id}/approve"))
        .header("X-Skein-Key", &hub.state.admin_key)
        .json(&json!({ "projects": ["*"], "wire_tier": WireTier::T3, "allow_t3": true }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let agent_key = appr["api_key"].as_str().unwrap().to_string();

    (owner_cookie, member_cookie, guest_link_tok, agent_key)
}

#[tokio::test]
async fn t40_rights_for_member_guest_agent_and_no_mcp_tool() {
    let dir = tmp_dir("rights");
    let hub = start_hub(hub_cfg_no_nats(&dir, SecurityMode::Strict)).await.unwrap();
    let base = format!("http://{}", hub.addr);
    let http = reqwest::Client::new();

    let (owner_cookie, member_cookie, guest_tok, agent_key) =
        setup_owner_member_guest_agent(&hub, "alpha").await;

    // Member, Guest, and Agent must ALL be refused (403) for delete project AND message prune!
    for (label, req_builder) in [
        (
            "member delete project",
            http.delete(format!("{base}/api/v1/projects/alpha")).json(&json!({"confirm": "alpha"}))
                .header(COOKIE, &member_cookie)
                .header(ORIGIN, &base),
        ),
        (
            "guest delete project",
            http.delete(format!("{base}/api/v1/projects/alpha")).json(&json!({"confirm": "alpha"}))
                .header("X-Skein-Invite", &guest_tok),
        ),
        (
            "agent delete project",
            http.delete(format!("{base}/api/v1/projects/alpha")).json(&json!({"confirm": "alpha"}))
                .header("X-Skein-Key", &agent_key)
                .header("X-Device-FP", "fp-agent-t40"),
        ),
        (
            "member preview prune",
            http.get(format!("{base}/api/v1/projects/alpha/messages/prune?older_than_days=30"))
                .header(COOKIE, &member_cookie),
        ),
        (
            "guest preview prune",
            http.get(format!("{base}/api/v1/projects/alpha/messages/prune?older_than_days=30"))
                .header("X-Skein-Invite", &guest_tok),
        ),
        (
            "agent preview prune",
            http.get(format!("{base}/api/v1/projects/alpha/messages/prune?older_than_days=30"))
                .header("X-Skein-Key", &agent_key)
                .header("X-Device-FP", "fp-agent-t40"),
        ),
        (
            "member delete old messages",
            http.delete(format!("{base}/api/v1/projects/alpha/messages?older_than_days=30"))
                .header(COOKIE, &member_cookie)
                .header(ORIGIN, &base),
        ),
        (
            "guest delete old messages",
            http.delete(format!("{base}/api/v1/projects/alpha/messages?older_than_days=30"))
                .header("X-Skein-Invite", &guest_tok),
        ),
        (
            "agent delete old messages",
            http.delete(format!("{base}/api/v1/projects/alpha/messages?older_than_days=30"))
                .header("X-Skein-Key", &agent_key)
                .header("X-Device-FP", "fp-agent-t40"),
        ),
    ] {
        let resp = req_builder.send().await.unwrap();
        assert_eq!(resp.status(), 403, "{label} must be 403");
    }

    // MCP tools/list exposes NO project deletion or message pruning tool.
    let mcp: Value = http
        .post(format!("{base}/mcp?project=alpha"))
        .header("X-Skein-Key", &hub.state.admin_key)
        .json(&json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list", "params": {} }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let names: Vec<&str> = mcp["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|t| t["name"].as_str())
        .collect();
    assert!(!names.iter().any(|n| n.contains("delete") || n.contains("prune")));

    // Owner succeeds on preview, prune, and project delete!
    let preview = http
        .get(format!("{base}/api/v1/projects/alpha/messages/prune?older_than_days=30"))
        .header(COOKIE, &owner_cookie)
        .send()
        .await
        .unwrap();
    assert_eq!(preview.status(), 200);

    let del = http
        .delete(format!("{base}/api/v1/projects/alpha")).json(&json!({"confirm": "alpha"}))
        .header(COOKIE, &owner_cookie)
        .header(ORIGIN, &base)
        .json(&json!({ "confirm": "alpha Name" }))
        .send()
        .await
        .unwrap();
    assert_eq!(del.status(), 200);
    let body: Value = del.json().await.unwrap();
    assert_eq!(body["deleted"], true);

    // An enrolled `*`-scoped agent computer CANNOT bring the deleted project back via POST /api/v1/projects!
    let agent_revive = http
        .post(format!("{base}/api/v1/projects"))
        .header("X-Skein-Key", &agent_key)
        .header("X-Device-FP", "fp-agent-t40")
        .json(&json!({ "slug": "alpha", "name": "Revived By Agent" }))
        .send()
        .await
        .unwrap();
    assert_eq!(agent_revive.status(), 410);
    let revive_body: Value = agent_revive.json().await.unwrap();
    assert_eq!(revive_body["code"], "ERR:PROJECT_DELETED");

    // Owner cannot delete the last remaining project ("default").
    let last = http
        .delete(format!("{base}/api/v1/projects/default")).json(&json!({"confirm": "default"}))
        .header(COOKIE, &owner_cookie)
        .header(ORIGIN, &base)
        .send()
        .await
        .unwrap();
    assert_eq!(last.status(), 409);
    let last_body: Value = last.json().await.unwrap();
    assert_eq!(last_body["code"], "ERR:LAST_PROJECT");

    drop(hub);
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn t40_running_agent_blocks_delete_and_routes_mcp_runner_hooks_cannot_revive_deleted_project() {
    let dir = tmp_dir("guard");
    let hub = start_hub(hub_cfg_no_nats(&dir, SecurityMode::Open)).await.unwrap();
    let base = format!("http://{}", hub.addr);
    let http = reqwest::Client::new();

    // Create alpha + store a file + seed a running wake request
    let cp = http
        .post(format!("{base}/api/v1/projects"))
        .json(&json!({ "slug": "alpha", "name": "Alpha App" }))
        .send()
        .await
        .unwrap();
    assert_eq!(cp.status(), 201);

    let up: Value = http
        .post(format!("{base}/api/v1/projects/alpha/scratch?filename=secret.txt"))
        .body("alpha file content")
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let handle = up["handle"].as_str().unwrap().to_string();
    let blob_path = dir.join(format!("scratch/{}.zst", handle.trim_start_matches('#')));
    assert!(blob_path.exists());

    let wake = hub
        .state
        .db
        .create_wake_request_for_agent(
            "alpha",
            &CreateWakeRequest {
                sprint: "s1".to_string(),
                target_agent: "claude".to_string(),
                requested_by: "Owner".to_string(),
                prompt: "work".to_string(),
                post_to_board: false,
                resume_session_id: String::new(),
                fork_session: false,
            },
            "claude@macbook",
            "run_1",
        )
        .unwrap();
    hub.state
        .db
        .update_wake_status(
            "alpha",
            &wake.id,
            &UpdateWakeStatusRequest {
                runner_id: "run_1".to_string(),
                status: "running".to_string(),
                result_note: String::new(),
                ..Default::default()
            },
        )
        .unwrap();

    // 1. Running agent MUST block deletion with 409 ERR:AGENT_RUNNING and clear sentence!
    let blocked = http
        .delete(format!("{base}/api/v1/projects/alpha")).json(&json!({"confirm": "alpha"}))
        .send()
        .await
        .unwrap();
    assert_eq!(blocked.status(), 409);
    let blocked_json: Value = blocked.json().await.unwrap();
    assert_eq!(blocked_json["code"], "ERR:AGENT_RUNNING");
    assert!(blocked_json["error"].as_str().unwrap().contains("claude@macbook"));

    // Mark wake completed -> now delete succeeds & removes file on disk + writes global audit line!
    hub.state
        .db
        .update_wake_status(
            "alpha",
            &wake.id,
            &UpdateWakeStatusRequest {
                runner_id: "run_1".to_string(),
                status: "completed".to_string(),
                result_note: "done".to_string(),
                ..Default::default()
            },
        )
        .unwrap();

    let del = http
        .delete(format!("{base}/api/v1/projects/alpha")).json(&json!({"confirm": "alpha"}))
        .send()
        .await
        .unwrap();
    assert_eq!(del.status(), 200);
    let del_json: Value = del.json().await.unwrap();
    assert_eq!(del_json["deleted"], true);
    assert_eq!(del_json["files_deleted"], 1);
    assert!(!blob_path.exists(), "deleted project file must be removed after tx commit");

    // Verify ONE audit line under "global" with project name and no content
    let audit: Value = http
        .get(format!("{base}/api/v1/admin/audit?limit=20"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let del_audit = audit["events"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["action"] == "project.delete")
        .expect("must log project.delete audit line");
    assert_eq!(del_audit["project"], "global");
    assert!(del_audit["agent_name"].as_str().unwrap().contains("Alpha App"));

    // 2. Walk across ALL project routes + MCP + handshake + runner heartbeat + hooks with deleted slug "alpha"
    let gone_routes: Vec<(&str, reqwest::RequestBuilder)> = vec![
        ("post messages", http.post(format!("{base}/api/v1/projects/alpha/messages")).json(&json!({"sender":"A","text":"hi"}))),
        ("post send", http.post(format!("{base}/api/v1/projects/alpha/send")).json(&json!({"sender":"A","targets":["*"],"text":"hi"}))),
        ("post tasks", http.post(format!("{base}/api/v1/projects/alpha/tasks")).json(&json!({"id":"T1","sprint":"s1","owner":"A","title":"t","status":"pending"}))),
        ("post plans", http.post(format!("{base}/api/v1/projects/alpha/plans")).json(&json!({"title":"p","content":"# p","format":"md","sprint":"s1"}))),
        ("post skills", http.post(format!("{base}/api/v1/projects/alpha/skills")).json(&json!({"title":"s","description":"d","body_md":"b"}))),
        ("post agents", http.post(format!("{base}/api/v1/projects/alpha/agents")).json(&json!({"runtime":"claude"}))),
        ("get settings", http.get(format!("{base}/api/v1/projects/alpha/settings"))),
        ("patch settings", http.patch(format!("{base}/api/v1/projects/alpha/settings")).json(&json!({"name":"Revived"}))),
        ("post git snapshot", http.post(format!("{base}/api/v1/projects/alpha/git/snapshot")).json(&json!({"source_id":"s","agent_name":"A","repo_name":"r","default_branch":"main","current_branch":"main"}))),
        ("post wake", http.post(format!("{base}/api/v1/projects/alpha/wake")).json(&json!({"sprint":"s1","target_agent":"claude","requested_by":"A","prompt":"hi"}))),
        ("post scratch", http.post(format!("{base}/api/v1/projects/alpha/scratch?filename=x.txt")).body("nope")),
        ("post invites", http.post(format!("{base}/api/v1/projects/alpha/invites")).json(&json!({"label":"g"}))),
        ("get events", http.get(format!("{base}/api/v1/projects/alpha/events"))),
        ("get messages", http.get(format!("{base}/api/v1/projects/alpha/messages"))),
        ("get tasks", http.get(format!("{base}/api/v1/projects/alpha/tasks"))),
        ("post handshake", http.post(format!("{base}/api/v1/handshake")).json(&json!({"project":"alpha","agent_name":"A","runtime":"claude","surface":"cli","os":"macos"}))),
        ("mcp query deleted project", http.post(format!("{base}/mcp?project=alpha")).json(&json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"board_post","arguments":{"text":"hi"}}}))),
        ("mcp arg deleted project", http.post(format!("{base}/mcp?project=default")).json(&json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"board_post","arguments":{"project":"alpha","text":"hi"}}}))),
    ];
    for (label, rb) in gone_routes {
        let resp = rb.send().await.unwrap();
        assert_eq!(resp.status(), 410, "{label} must return 410 Gone");
        let v: Value = resp.json().await.unwrap();
        assert_eq!(v["code"], "ERR:PROJECT_DELETED", "{label} code");
    }

    // Runner heartbeat carrying ["alpha", "default"] strips "alpha" cleanly.
    let hb: Value = http
        .post(format!("{base}/api/v1/runners/heartbeat"))
        .json(&json!({
            "runner_id": "run_t40",
            "name": "Mac-Runner",
            "os": "macos",
            "projects": ["alpha", "default"],
            "agents": ["claude"],
            "status": "online"
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let hb_projects: Vec<&str> = hb["runner"]["projects"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|v| v.as_str())
        .collect();
    assert_eq!(hb_projects, vec!["default"]);

    // Runner WebSocket `hello` carrying ["alpha", "default"] ALSO strips "alpha" cleanly.
    let (mut ws, _) = tokio_tungstenite::connect_async(format!("ws://{}/api/v1/runners/ws", hub.addr))
        .await
        .unwrap();
    ws.send(tokio_tungstenite::tungstenite::Message::Text(
        json!({
            "type": "hello",
            "runner_id": "run_ws_t40",
            "name": "WS-Runner",
            "os": "macos",
            "projects": ["alpha", "default"],
            "agents": ["claude"],
            "status": "online"
        })
        .to_string()
        .into(),
    ))
    .await
    .unwrap();
    let welcome_raw = ws.next().await.unwrap().unwrap().into_text().unwrap();
    let welcome: Value = serde_json::from_str(&welcome_raw).unwrap();
    assert_eq!(welcome["type"], "welcome");
    let ws_projects: Vec<&str> = welcome["runner"]["projects"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|v| v.as_str())
        .collect();
    assert_eq!(ws_projects, vec!["default"]);
    let _ = ws.close(None).await;

    // Memory hooks return 200 OK `{ ignored: true, reason: "project_deleted", pending_messages: [] }` (no CLI spooling!)
    for ev in ["session_start", "user_prompt_submit", "post_tool_use", "stop", "session_end"] {
        let r = http
            .post(format!("{base}/api/v1/projects/alpha/memory/hooks/{ev}"))
            .json(&json!({
                "session_id": "s-zombie",
                "event_id": format!("ev-{ev}"),
                "agent_name": "Claude",
                "agent_runtime": "claude",
                "prompt_text": "zombie prompt",
                "tool_name": "Edit",
                "tool_output": "zombie output"
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), 200, "hook {ev} must return 200 ignored");
        let v: Value = r.json().await.unwrap();
        assert_eq!(v["ignored"], true);
        assert_eq!(v["reason"], "project_deleted");
        assert_eq!(v["pending_messages"], json!([]));
    }

    // Verify "alpha" did NOT come back in `projects` or ANY project-scoped table!
    assert!(!hub.state.db.project_exists("alpha").unwrap());
    assert!(hub.state.db.is_project_deleted("alpha").unwrap());
    assert_eq!(hub.state.db.list_tasks("alpha", None, None, None).unwrap().len(), 0);
    assert_eq!(hub.state.db.list_messages("alpha", None, 0, None, 50).unwrap().len(), 0);
    assert_eq!(hub.state.db.list_sessions("alpha", 50).unwrap().len(), 0);
    assert_eq!(hub.state.db.list_handshakes("alpha").unwrap().len(), 0);
    // Defense-in-depth: even internal helpers calling ensure_project("alpha") refuse with ERR:PROJECT_DELETED!
    let git_err = hub.state.db.get_git_overview("alpha").unwrap_err().to_string();
    assert!(git_err.contains("ERR:PROJECT_DELETED"), "unexpected git error: {git_err}");

    // 3. Explicit owner creation clears the marker and works cleanly again!
    let recreate = http
        .post(format!("{base}/api/v1/projects"))
        .json(&json!({ "slug": "alpha", "name": "Alpha Reborn" }))
        .send()
        .await
        .unwrap();
    assert_eq!(recreate.status(), 201);
    assert!(hub.state.db.project_exists("alpha").unwrap());
    assert!(!hub.state.db.is_project_deleted("alpha").unwrap());

    // 4. Delete again, then verify explicit owner `POST /api/v1/projects/import` ALSO clears the marker!
    let exported = http
        .get(format!("{base}/api/v1/projects/alpha/export"))
        .send()
        .await
        .unwrap()
        .bytes()
        .await
        .unwrap();
    assert_eq!(
        http.delete(format!("{base}/api/v1/projects/alpha")).json(&json!({"confirm": "alpha"})).send().await.unwrap().status(),
        200
    );
    assert!(hub.state.db.is_project_deleted("alpha").unwrap());
    let imported = http
        .post(format!("{base}/api/v1/projects/import?slug=alpha&name=Alpha%20Imported"))
        .header("content-type", "application/json")
        .body(exported)
        .send()
        .await
        .unwrap();
    assert_eq!(imported.status(), 201);
    assert!(hub.state.db.project_exists("alpha").unwrap());
    assert!(!hub.state.db.is_project_deleted("alpha").unwrap());

    drop(hub);
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn t40_part2_prune_old_messages_preserves_tasks_plans_notes_and_frees_pages() {
    let dir = tmp_dir("prune");
    let hub = start_hub(hub_cfg_no_nats(&dir, SecurityMode::Open)).await.unwrap();
    let base = format!("http://{}", hub.addr);
    let http = reqwest::Client::new();

    // Seed tasks, plans, notes, and messages at 5d, 45d, 120d, and 400d old (with big payload to show freed pages).
    let _ = http
        .post(format!("{base}/api/v1/projects/default/tasks"))
        .json(&json!({"id":"T01","sprint":"s1","owner":"A","title":"Keep Task","status":"pending"}))
        .send()
        .await
        .unwrap();
    let _ = http
        .post(format!("{base}/api/v1/projects/default/plans"))
        .json(&json!({"title":"Keep Plan","content":"# Keep Plan","format":"md","sprint":"s1"}))
        .send()
        .await
        .unwrap();
    let _ = http
        .post(format!("{base}/api/v1/projects/default/memory/hooks/post_tool_use"))
        .json(&json!({"session_id":"s1","agent_name":"A","agent_runtime":"claude","tool_name":"Edit","tool_output":"Keep Note"}))
        .send()
        .await
        .unwrap();

    let ages = [5i64, 45, 120, 400];
    let big = "old-message-padding ".repeat(200);
    for (i, days) in ages.iter().enumerate() {
        let ts = (chrono::Utc::now() - chrono::Duration::days(*days)).to_rfc3339();
        let (_, msg) = hub
            .state
            .db
            .insert_message(
                "default",
                "s1",
                "Owner",
                "human",
                "All",
                "note",
                "",
                None,
                WireTier::T3,
                &format!("msg-{days}d {big}"),
                None,
                10,
                0,
                None,
                Some(&format!("req-{i}")),
            )
            .unwrap();
        backdate_message(&dir, msg.id, &ts);
    }
    let very_old_ts = (chrono::Utc::now() - chrono::Duration::days(400)).to_rfc3339();
    for j in 0..40 {
        let (_, msg) = hub
            .state
            .db
            .insert_message(
                "default",
                "s1",
                "Owner",
                "human",
                "All",
                "note",
                "",
                None,
                WireTier::T3,
                &format!("bulk-{j} {big}"),
                None,
                10,
                0,
                None,
                Some(&format!("bulk-{j}")),
            )
            .unwrap();
        backdate_message(&dir, msg.id, &very_old_ts);
    }

    // Invalid older_than_days rejected with 400
    assert_eq!(
        http.get(format!("{base}/api/v1/projects/default/messages/prune?older_than_days=7"))
            .send()
            .await
            .unwrap()
            .status(),
        400
    );

    // Preview counts match exact age cutoffs: 30d -> 43, 90d -> 42, 365d -> 41
    for (days, expected) in [(30, 43usize), (90, 42), (365, 41)] {
        let v: Value = http
            .get(format!("{base}/api/v1/projects/default/messages/prune?older_than_days={days}"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(v["count"].as_u64().unwrap() as usize, expected, "preview for {days}d");
    }

    let (live_before, _, _) = hub.state.db.live_database_bytes().unwrap();

    // Delete older than 90 days -> removes 42 messages, leaves 5d & 45d messages + tasks/plans/notes!
    let pruned: Value = http
        .delete(format!("{base}/api/v1/projects/default/messages?older_than_days=90"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(pruned["deleted"], 42);

    let remaining = hub.state.db.list_messages("default", None, 0, None, 100).unwrap();
    assert_eq!(remaining.len(), 2);
    assert_eq!(hub.state.db.list_tasks("default", None, None, None).unwrap().len(), 1);
    assert_eq!(hub.state.db.list_plans("default", None).unwrap().len(), 1);
    assert_eq!(hub.state.db.search_memory_index("default", None, &Default::default(), 20).unwrap().len(), 1);

    let (live_after, _, free_after) = hub.state.db.live_database_bytes().unwrap();
    assert!(free_after > 0, "pruning old messages must free SQLite pages");
    assert!(live_after < live_before, "freed pages must reduce live bytes ({live_after} < {live_before})");

    drop(hub);
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn t40_nats_purge_isolates_prefix_and_special_slugs_and_retries_after_nats_outage() {
    if std::process::Command::new("nats-server").arg("-v").output().is_err() {
        eprintln!("skipping NATS purge test: nats-server not installed");
        return;
    }

    let dir = tmp_dir("nats");
    let nats_port = free_port();
    let mut hub = start_hub(hub_cfg_with_nats(&dir, nats_port, true)).await.unwrap();
    assert!(hub.state.nats.is_some(), "managed nats-server must be connected");
    let base = format!("http://{}", hub.addr);
    let http = reqwest::Client::new();

    // Create prefix-overlapping slugs (`game` vs `game-2`) and sanitized-colliding slugs (`my.app` vs `my_app`)!
    for slug in ["game", "game-2", "my.app", "my_app"] {
        let r = http
            .post(format!("{base}/api/v1/projects"))
            .json(&json!({ "slug": slug, "name": slug }))
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), 201);

        // Publish board message (SKEIN_BOARD)
        let _ = http
            .post(format!("{base}/api/v1/projects/{slug}/messages"))
            .json(&json!({"sender":"Owner","sender_type":"human","text":format!("hello {slug}")}))
            .send()
            .await
            .unwrap();

        // Publish task + update task (TASKS KV with history!)
        let _ = http
            .post(format!("{base}/api/v1/projects/{slug}/tasks"))
            .json(&json!({"id":"T1","sprint":"s1","owner":"Owner","title":format!("task {slug}"),"status":"pending"}))
            .send()
            .await
            .unwrap();
        let _ = http
            .patch(format!("{base}/api/v1/projects/{slug}/tasks/T1"))
            .json(&json!({"status":"done","expected_revision":1}))
            .send()
            .await
            .unwrap();

        // Publish memory ingest event (SKEIN_MEM_INGEST)
        let _ = http
            .post(format!("{base}/api/v1/projects/{slug}/memory/hooks/user_prompt_submit"))
            .json(&json!({"session_id":format!("s-{slug}"),"agent_name":"C","agent_runtime":"claude","prompt_text":format!("prompt {slug}")}))
            .send()
            .await
            .unwrap();

        // Publish presence & metrics
        let _ = http
            .post(format!("{base}/api/v1/projects/{slug}/presence/heartbeat"))
            .json(&json!({"agent_id":"claude","runtime":"claude","status":"online"}))
            .send()
            .await
            .unwrap();
    }

    let nats = hub.state.nats.as_ref().unwrap();
    let audit_before = nats.js.get_stream("SKEIN_AUDIT").await.unwrap().get_info().await.unwrap().state.messages;
    assert!(audit_before > 0);

    // 1. Delete `game` -> purges `game` ONLY; `game-2` stays 100% intact across EVERY NATS stream & KV!
    let del_game = http.delete(format!("{base}/api/v1/projects/game")).json(&json!({"confirm": "game"})).send().await.unwrap();
    assert_eq!(del_game.status(), 200);
    let del_game_json: Value = del_game.json().await.unwrap();
    assert_eq!(del_game_json["deleted"], true);
    assert_eq!(del_game_json["nats_purged"], true);

    assert!(nats.tasks_kv.get("game.s1.T1").await.unwrap().is_none(), "TASKS KV for game must be purged");
    assert!(nats.tasks_kv.get("game-2.s1.T1").await.unwrap().is_some(), "TASKS KV for game-2 must survive");
    assert!(nats.metrics_kv.get("savings.game").await.unwrap().is_none(), "METRICS KV for game must be purged");
    assert!(nats.metrics_kv.get("savings.game-2").await.unwrap().is_some(), "METRICS KV for game-2 must survive");
    assert!(nats.presence_kv.get("game.claude").await.unwrap().is_none());
    assert!(nats.presence_kv.get("game-2.claude").await.unwrap().is_some());

    // Confirm SKEIN_BOARD has zero `skein.game.*` messages and still has `skein.game-2.*`!
    let board = nats.js.get_stream("SKEIN_BOARD").await.unwrap();
    let binfo = board.get_info().await.unwrap();
    let mut saw_game = false;
    let mut saw_game2 = false;
    for seq in binfo.state.first_sequence..=binfo.state.last_sequence {
        if let Ok(m) = board.get_raw_message(seq).await {
            if m.subject.starts_with("skein.game.") {
                saw_game = true;
            }
            if m.subject.starts_with("skein.game-2.") {
                saw_game2 = true;
            }
        }
    }
    assert!(!saw_game, "SKEIN_BOARD must have zero messages for deleted 'game'");
    assert!(saw_game2, "SKEIN_BOARD must keep messages for 'game-2'");

    // Confirm SKEIN_AUDIT was NEVER purged!
    let audit_after = nats.js.get_stream("SKEIN_AUDIT").await.unwrap().get_info().await.unwrap().state.messages;
    assert!(audit_after >= audit_before, "SKEIN_AUDIT must stay append-only");

    // 2. Delete `my.app` while `my_app` still exists (colliding sanitized token `my_app`) -> `my_app` survives!
    let del_dot = http.delete(format!("{base}/api/v1/projects/my.app")).json(&json!({"confirm": "my.app"})).send().await.unwrap();
    assert_eq!(del_dot.status(), 200);
    assert!(nats.tasks_kv.get("my_app.s1.T1").await.unwrap().is_some(), "colliding live project my_app TASKS KV must survive");
    let mut keys = nats.tasks_kv.keys().await.unwrap();
    let mut task_keys = Vec::new();
    while let Some(Ok(k)) = keys.next().await {
        task_keys.push(k);
    }
    assert!(task_keys.iter().any(|k| k == "my_app.s1.T1"));

    // 3. Kill NATS sidecar -> deleting `game-2` MUST NOT say deleted (202, nats_pending: true),
    //    keeps marker + pending_deletes, and next Hub startup finishes the purge!
    drop(hub.sidecar.take());
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;

    let del_down = http.delete(format!("{base}/api/v1/projects/game-2")).json(&json!({"confirm": "game-2"})).send().await.unwrap();
    assert_eq!(del_down.status(), 202, "unreachable NATS must return 202 pending cleanup, NOT 200 deleted");
    let down_json: Value = del_down.json().await.unwrap();
    assert_eq!(down_json["deleted"], false);
    assert_eq!(down_json["nats_pending"], true);
    assert!(down_json["warning"].as_str().unwrap().contains("NATS"));
    assert!(hub.state.db.is_project_deleted("game-2").unwrap());
    assert!(hub.state.db.list_pending_deletes().unwrap().iter().any(|p| p.kind == "nats_project" && p.target == "game-2"));

    // Stop Hub, restart on the SAME data_dir with NATS back up -> startup clears pending_deletes and purges `game-2` from NATS!
    hub.server_task.abort();
    drop(hub);
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;

    let hub2 = start_hub(hub_cfg_with_nats(&dir, nats_port, true)).await.unwrap();
    assert!(hub2.state.nats.is_some());
    assert!(
        hub2.state.db.list_pending_deletes().unwrap().is_empty(),
        "startup must complete pending NATS purge and clear pending_deletes"
    );
    let nats2 = hub2.state.nats.as_ref().unwrap();
    assert!(nats2.tasks_kv.get("game-2.s1.T1").await.unwrap().is_none(), "game-2 TASKS KV must be purged at restart");
    assert!(nats2.metrics_kv.get("savings.game-2").await.unwrap().is_none(), "game-2 METRICS KV must be purged at restart");

    hub2.server_task.abort();
    drop(hub2);
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn t40_failed_file_removal_retries_on_next_start_leaving_no_orphans() {
    let dir = tmp_dir("file_retry");
    let hub = start_hub(hub_cfg_no_nats(&dir, SecurityMode::Open)).await.unwrap();
    let base = format!("http://{}", hub.addr);
    let http = reqwest::Client::new();

    let _ = http
        .post(format!("{base}/api/v1/projects"))
        .json(&json!({ "slug": "orphan", "name": "Orphan Test" }))
        .send()
        .await
        .unwrap();
    let up: Value = http
        .post(format!("{base}/api/v1/projects/orphan/scratch?filename=stubborn.txt"))
        .body("stubborn file")
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let handle = up["handle"].as_str().unwrap().to_string();
    let blob_path = dir.join(format!("scratch/{}.zst", handle.trim_start_matches('#')));
    assert!(blob_path.exists());

    // Replace the blob file with a non-empty directory so std::fs::remove_file fails with an OS error!
    std::fs::remove_file(&blob_path).unwrap();
    std::fs::create_dir_all(blob_path.join("blocker")).unwrap();

    let del = http.delete(format!("{base}/api/v1/projects/orphan")).json(&json!({"confirm": "orphan"})).send().await.unwrap();
    assert_eq!(del.status(), 202);
    let body: Value = del.json().await.unwrap();
    assert_eq!(body["deleted"], false);
    assert_eq!(body["files_pending"], 1);
    assert!(hub.state.db.list_pending_deletes().unwrap().iter().any(|p| p.kind == "scratch_blob" && p.target == handle));

    // Restore a real file at blob_path, restart Hub -> startup deletes the file and clears pending_deletes!
    hub.server_task.abort();
    drop(hub);
    std::fs::remove_dir_all(&blob_path).unwrap();
    std::fs::write(&blob_path, b"now removable").unwrap();
    assert!(blob_path.exists());

    let hub2 = start_hub(hub_cfg_no_nats(&dir, SecurityMode::Open)).await.unwrap();
    assert!(!blob_path.exists(), "startup retry must remove orphaned file");
    assert!(hub2.state.db.list_pending_deletes().unwrap().is_empty());

    // The same again, but the owner makes the project anew and stores the same file before the retry: it stays.
    let base = format!("http://{}", hub2.addr);
    let create = || http.post(format!("{base}/api/v1/projects")).json(&json!({ "slug": "orphan" })).send();
    let store = |p: &str| http.post(format!("{base}/api/v1/projects/{p}/scratch?filename=s.txt")).body("stubborn file").send();
    create().await.unwrap();
    assert_eq!(store("orphan").await.unwrap().status(), 201);
    // Two projects with the same file have two files.
    let other: Value = store("default").await.unwrap().json().await.unwrap();
    assert_ne!(other["handle"], handle.as_str());
    let no_name = http.delete(format!("{base}/api/v1/projects/orphan")).send().await.unwrap();
    assert_eq!(no_name.status(), 400, "nothing is deleted without its name");
    std::fs::remove_file(&blob_path).unwrap();
    std::fs::create_dir_all(blob_path.join("blocker")).unwrap();
    let del = http.delete(format!("{base}/api/v1/projects/orphan")).json(&json!({ "confirm": "orphan" })).send().await.unwrap();
    assert_eq!(del.status(), 202);
    std::fs::remove_dir_all(&blob_path).unwrap();
    create().await.unwrap();
    assert_eq!(store("orphan").await.unwrap().status(), 201);
    hub2.state.run_pending_deletes().await;
    assert!(blob_path.exists(), "a file that was stored again must survive the retry");
    assert!(hub2.state.db.list_pending_deletes().unwrap().is_empty());
    let left = http.get(format!("{base}/api/v1/projects/default/scratch/{}", other["handle"].as_str().unwrap().replace('#', "%23")));
    assert_eq!(left.send().await.unwrap().text().await.unwrap(), "stubborn file");

    let file = |h: &str| http.delete(format!("{base}/api/v1/projects/orphan/scratch/{}", h.replace('#', "%23"))).send();
    assert_eq!(file(&handle).await.unwrap().status(), 204);
    assert!(!blob_path.exists(), "deleting one file removes it from the disk");

    hub2.server_task.abort();
    drop(hub2);
    let _ = std::fs::remove_dir_all(&dir);
}
