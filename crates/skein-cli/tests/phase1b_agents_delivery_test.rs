//! Phase 1b E2E Verification against the compiled `skein` binary + live Hub:
//! 1. Two agents in one folder (`skein mcp` for Claude + Antigravity/Gemini) appear as TWO distinct
//!    agents on `GET /api/v1/projects/:p/agents`, both `state: "awake"`.
//! 2. Closing one agent's `skein mcp` stdin turns it from `awake` to `wakeable`/`offline` well under 1 minute.
//! 3. `POST /api/v1/projects/:p/send` with `targets: ["*"]` ("Everyone") reaches BOTH:
//!    - the awake agent gets `status: "delivered"` (pickable from inbox/hooks)
//!    - the asleep agent gets `status: "waking"` with auto-filled `resume_session_id` from `sessions`
//! 4. Replies to people are NEVER cut at 280 chars (`audience: "chat"`), single-reply dedupe avoids
//!    double posts when the agent already called `board_post`, and internal agent-to-agent chatter
//!    still spills to `kind: "overflow"`.
//! 5. Working files (`kind: "file"`) never expire/evict and a full quota refuses upload with `507`.

use serde_json::{json, Value};
use skein_core::config::SkeinConfig;
use skein_core::test_dir::TestDir;
use skein_hub::start_hub;
use std::process::Stdio;
use std::time::Duration;
use tokio::io::AsyncWriteExt;

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn phase1b_two_agents_heartbeat_everyone_send_resume_single_reply_and_durable_files() {
    use std::os::unix::fs::PermissionsExt;

    let tmp = TestDir::new("p1b_e2e");
    let hub_dir = tmp.join("hub");
    let home_dir = tmp.join("home");
    let proj_dir = tmp.join("shared-folder");
    let bin_dir = tmp.join("bin");
    let resume_log = tmp.join("claude_args.log");
    std::fs::create_dir_all(&hub_dir).unwrap();
    std::fs::create_dir_all(&home_dir).unwrap();
    std::fs::create_dir_all(&proj_dir).unwrap();
    std::fs::create_dir_all(&bin_dir).unwrap();

    // Stub `claude` binary that records args (to verify `--resume <session_id>`) and prints a >400-char answer.
    let fake_claude = bin_dir.join("claude");
    std::fs::write(
        &fake_claude,
        format!(
            "#!/bin/sh\n\
             echo \"$*\" >> \"{}\"\n\
             printf 'Long detailed answer to Paul: '\n\
             i=0; while [ $i -lt 25 ]; do printf 'verified-line-%d ' $i; i=$((i+1)); done\n\
             echo ''\n",
            resume_log.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&fake_claude, std::fs::Permissions::from_mode(0o755)).unwrap();

    // Start strict Hub (HTTP/SQLite mode for fast deterministic timing)
    let mut cfg = SkeinConfig::default();
    cfg.hub.http_addr = "127.0.0.1:0".into();
    cfg.hub.nats_url = "nats://127.0.0.1:1".into();
    cfg.hub.manage_local_nats = false;
    cfg.hub.data_dir = hub_dir.display().to_string();
    cfg.scratch.dir = Some(tmp.join("scratch").display().to_string());
    cfg.memory.provider = "deterministic".into();

    let hub = start_hub(cfg).await.expect("start hub");
    let base = format!("http://{}", hub.addr);
    let admin_key = hub.state.admin_key.clone();
    let http = reqwest::Client::new();
    let project = "shared-folder";

    // Write shared `client.toml` pointing at this Hub with fixed computer_name = "testmac"
    std::fs::write(
        home_dir.join("client.toml"),
        format!(
            "hub_url = \"{base}\"\n\
             nats_url = \"nats://127.0.0.1:1\"\n\
             agent_name = \"Legacy-Shared-Name\"\n\
             computer_name = \"testmac\"\n\
             default_project = \"{project}\"\n\
             default_sprint = \"s1\"\n\
             api_key = \"{admin_key}\"\n"
        ),
    )
    .unwrap();

    // Seed a prior Claude session via hook so `resume_session_id` can be auto-filled on wake!
    let hook_res: Value = http
        .post(format!("{base}/api/v1/projects/{project}/memory/hooks/session_start"))
        .header("X-Skein-Key", &admin_key)
        .json(&json!({
            "session_id": "sess-claude-prev-99",
            "agent_id": "claude@testmac",
            "agent_name": "Claude",
            "agent_runtime": "claude-code",
            "computer": "testmac",
            "prompt_text": "initial work"
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(hook_res["session"]["agent_id"], "claude@testmac");

    // 1. Spawn TWO `skein mcp` sessions in the SAME folder:
    //    - Claude (via MCP initialize.clientInfo.name auto-detection, no --runtime flag!)
    //    - Gemini/Antigravity (via --runtime antigravity)
    let mut claude_mcp = tokio::process::Command::new(env!("CARGO_BIN_EXE_skein"))
        .args(["mcp", "--project", project])
        .current_dir(&proj_dir)
        .env("SKEIN_HOME", &home_dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let mut claude_in = claude_mcp.stdin.take().unwrap();
    claude_in
        .write_all(
            b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"initialize\",\"params\":{\"clientInfo\":{\"name\":\"claude-code\"}}}\n",
        )
        .await
        .unwrap();
    claude_in.flush().await.unwrap();

    let mut gemini_mcp = tokio::process::Command::new(env!("CARGO_BIN_EXE_skein"))
        .args(["mcp", "--runtime", "antigravity", "--project", project])
        .current_dir(&proj_dir)
        .env("SKEIN_HOME", &home_dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let mut gemini_in = gemini_mcp.stdin.take().unwrap();
    gemini_in
        .write_all(b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"initialize\",\"params\":{}}\n")
        .await
        .unwrap();
    gemini_in.flush().await.unwrap();

    // Poll roster until BOTH distinct agents show as awake. macOS checks a new program first, which can take seconds.
    let mut both_awake = false;
    for _ in 0..150 {
        let roster: Value = http
            .get(format!("{base}/api/v1/projects/{project}/agents"))
            .header("X-Skein-Key", &admin_key)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let arr = roster["agents"].as_array().unwrap();
        let has_claude = arr.iter().any(|a| a["agent_id"] == "claude@testmac" && a["state"] == "awake");
        let has_gemini = arr.iter().any(|a| a["agent_id"] == "gemini@testmac" && a["state"] == "awake");
        if has_claude && has_gemini {
            both_awake = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(both_awake, "both claude@testmac and gemini@testmac must appear awake in one folder");

    // 2. Enroll an outbound runner for `testmac` supporting [claude, gemini]
    let runner_id = "runner-testmac";
    let key_resp: Value = http
        .post(format!("{base}/api/v1/admin/runners/{runner_id}/key"))
        .header("X-Skein-Key", &admin_key)
        .json(&json!({"name": "testmac", "device_fp": "fp-testmac"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let wake_key = key_resp["wake_key"].as_str().unwrap().to_string();
    let key_file = home_dir.join("runner.key");
    std::fs::write(&key_file, &wake_key).unwrap();
    std::fs::set_permissions(&key_file, std::fs::Permissions::from_mode(0o600)).unwrap();

    let runner_cfg = home_dir.join("runner.toml");
    std::fs::write(
        &runner_cfg,
        format!(
            "[runner]\n\
             runner_id = \"{runner_id}\"\n\
             name = \"testmac\"\n\
             hub_url = \"{base}\"\n\
             nats_url = \"nats://127.0.0.1:1\"\n\
             wake_key_file = \"{}\"\n\
             max_concurrent_wakes = 2\n\
             wake_timeout_secs = 30\n\
             allow_gui_notify = false\n\n\
             [runner.projects.{project}]\n\
             path = \"{}\"\n\
             allowed_agents = [\"claude\", \"gemini\"]\n",
            key_file.display(),
            proj_dir.display()
        ),
    )
    .unwrap();

    // Register runner online via one heartbeat first
    let orig_path = std::env::var("PATH").unwrap_or_default();
    let mut runner_proc = tokio::process::Command::new(env!("CARGO_BIN_EXE_skein"))
        .args(["runner", "start", "--config", &runner_cfg.display().to_string()])
        .env("SKEIN_HOME", &home_dir)
        .env("SKEIN_API_KEY", &admin_key)
        .env("PATH", format!("{}:{orig_path}", bin_dir.display()))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .unwrap();

    // 3. Close Claude's terminal (`claude_in` EOF) -> must turn from `awake` to `wakeable` well under 1 minute!
    drop(claude_in);
    let _ = claude_mcp.wait().await;

    let mut claude_wakeable = false;
    for _ in 0..40 {
        skein_core::test_dir::turn_on_agents(&hub.state.db, project); // as its owner would in the Hub
        let roster: Value = http
            .get(format!("{base}/api/v1/projects/{project}/agents"))
            .header("X-Skein-Key", &admin_key)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let arr = roster["agents"].as_array().unwrap();
        let c_st = arr
            .iter()
            .find(|a| a["agent_id"] == "claude@testmac")
            .and_then(|a| a["state"].as_str())
            .unwrap_or("");
        let g_st = arr
            .iter()
            .find(|a| a["agent_id"] == "gemini@testmac")
            .and_then(|a| a["state"].as_str())
            .unwrap_or("");
        if c_st == "wakeable" && g_st == "awake" {
            claude_wakeable = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(claude_wakeable, "closing claude mcp must turn claude@testmac to wakeable while gemini stays awake");

    // 4. Send to "Everyone" (`targets: ["*"]`) -> reaches BOTH!
    let send_resp: Value = http
        .post(format!("{base}/api/v1/projects/{project}/send"))
        .header("X-Skein-Key", &admin_key)
        .json(&json!({
            "sprint": "s1",
            "targets": ["*"],
            "sender": "Paul",
            "text": "Everyone please check the build status"
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(send_resp["message"]["audience"], "chat");
    let deliveries = send_resp["deliveries"].as_array().unwrap();
    assert_eq!(deliveries.len(), 2, "Everyone must reach both agents: {deliveries:?}");
    let g_dlv = deliveries.iter().find(|d| d["agent_id"] == "gemini@testmac").unwrap();
    let c_dlv = deliveries.iter().find(|d| d["agent_id"] == "claude@testmac").unwrap();
    assert_eq!(g_dlv["status"], "delivered");
    assert_eq!(c_dlv["status"], "waking");
    let wake_id = c_dlv["wake_id"].as_str().unwrap().to_string();

    // Awake Gemini picks up its delivery from inbox (cancelling 20s wake fallback!)
    let inbox: Value = http
        .get(format!("{base}/api/v1/projects/{project}/inbox?agent_id=gemini@testmac"))
        .header("X-Skein-Key", &admin_key)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(inbox["deliveries"].as_array().unwrap().len(), 1);
    assert!(inbox["deliveries"][0]["text"]
        .as_str()
        .unwrap()
        .contains("check the build status"));

    // Runner picks up Claude's signed wake via HTTP heartbeat, passes `--resume sess-claude-prev-99`,
    // and Hub posts ONE uncut >400-char `audience: "chat"` reply!
    // Trigger one immediate runner pass so we don't wait 12s for the next poll tick
    let _ = tokio::process::Command::new(env!("CARGO_BIN_EXE_skein"))
        .args(["runner", "start", "--once", "--config", &runner_cfg.display().to_string()])
        .env("SKEIN_HOME", &home_dir)
        .env("SKEIN_API_KEY", &admin_key)
        .env("PATH", format!("{}:{orig_path}", bin_dir.display()))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .await;

    let mut got_uncut_reply = false;
    for _ in 0..30 {
        let msgs: Value = http
            .get(format!("{base}/api/v1/projects/{project}/messages?audience=chat"))
            .header("X-Skein-Key", &admin_key)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let arr = msgs["messages"].as_array().unwrap();
        if let Some(rep) = arr.iter().find(|m| m["wake_id"] == wake_id) {
            let txt = rep["text"].as_str().unwrap();
            assert!(txt.len() > 350, "human chat reply must NOT be cut at 280 chars: len={}", txt.len());
            assert!(rep["spilled_handle"].is_null(), "human chat reply must not spill");
            assert_eq!(rep["audience"], "chat");
            got_uncut_reply = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(150)).await;
    }
    assert!(got_uncut_reply, "woken claude should produce one uncut chat reply");
    let claude_args = std::fs::read_to_string(&resume_log).unwrap_or_default();
    assert!(
        claude_args.contains("--resume sess-claude-prev-99"),
        "expected runner to pass --resume with prior session id, got: {claude_args}"
    );

    // 5. Single-reply dedupe check: if agent already called board_post during wake, stdout_reply is dropped!
    let w2: Value = http
        .post(format!("{base}/api/v1/projects/{project}/wake"))
        .header("X-Skein-Key", &admin_key)
        .json(&json!({"target_agent": "claude@testmac", "prompt": "dedupe test", "post_to_board": false}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let w2_id = w2["wake"]["id"].as_str().unwrap();
    let _ = http
        .post(format!("{base}/api/v1/projects/{project}/messages"))
        .header("X-Skein-Key", &admin_key)
        .json(&json!({
            "sprint": "s1",
            "sender": "Claude",
            "sender_agent_id": "claude@testmac",
            "sender_type": "agent",
            "recipient": "Paul",
            "wake_id": w2_id,
            "text": "I posted directly via board_post!"
        }))
        .send()
        .await
        .unwrap();
    let w2_done: Value = http
        .post(format!("{base}/api/v1/projects/{project}/wakes/{w2_id}/status"))
        .header("X-Skein-Key", &admin_key)
        .json(&json!({
            "runner_id": runner_id,
            "status": "completed",
            "result_note": "ok",
            "stdout_reply": "Duplicate stdout text that MUST be suppressed"
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(
        w2_done["reply_message"].is_null(),
        "Hub must suppress stdout_reply when agent already posted during the wake"
    );

    // 6. Internal agent-to-agent chatter STILL obeys T1 (280 chars) & spills to `kind: "overflow"`!
    let long_internal = "agent internal trace ".repeat(30);
    let internal_resp: Value = http
        .post(format!("{base}/api/v1/projects/{project}/messages"))
        .header("X-Skein-Key", &admin_key)
        .json(&json!({
            "sprint": "s1",
            "sender": "Claude",
            "sender_agent_id": "claude@testmac",
            "sender_type": "agent",
            "recipient": "gemini@testmac",
            "text": long_internal
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(internal_resp["message"]["audience"], "internal");
    assert!(internal_resp["spilled_handle"].is_string());

    // 7. Working files (`kind: "file"`) have ttl_secs=0, are separated from overflow, and refuse full storage with 507!
    let up_file: Value = http
        .post(format!("{base}/api/v1/projects/{project}/scratch?filename=spec.md"))
        .header("X-Skein-Key", &admin_key)
        .body("important working file")
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(up_file["object"]["kind"], "file");
    assert_eq!(up_file["object"]["ttl_secs"], 0);
    assert_eq!(up_file["object"]["expires_at_epoch"], 0);

    let files_only: Value = http
        .get(format!("{base}/api/v1/projects/{project}/scratch?kind=file"))
        .header("X-Skein-Key", &admin_key)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let files_arr = files_only["objects"].as_array().unwrap();
    assert_eq!(files_arr.len(), 1);
    assert_eq!(files_arr[0]["filename"], "spec.md");

    let overflow_only: Value = http
        .get(format!("{base}/api/v1/projects/{project}/scratch?kind=overflow"))
        .header("X-Skein-Key", &admin_key)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(overflow_only["objects"].as_array().unwrap().len(), 1);

    // Shrink quota below incoming incompressible file size -> working file upload MUST return 507 ERR:STORAGE_FULL (not evict spec.md!)
    *hub.state.scratch_max_bytes.write().unwrap() = 50;
    let mut payload = Vec::with_capacity(512);
    let mut x: u32 = 0x1234_5678;
    for _ in 0..512 {
        x = x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        payload.push((x >> 24) as u8);
    }
    let full_resp = http
        .post(format!("{base}/api/v1/projects/{project}/scratch?filename=huge.bin"))
        .header("X-Skein-Key", &admin_key)
        .body(payload)
        .send()
        .await
        .unwrap();
    assert_eq!(full_resp.status(), 507);
    let full_body: Value = full_resp.json().await.unwrap();
    assert_eq!(full_body["code"], "ERR:STORAGE_FULL");

    // Verify spec.md is STILL untouched!
    let files_after: Value = http
        .get(format!("{base}/api/v1/projects/{project}/scratch?kind=file"))
        .header("X-Skein-Key", &admin_key)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(files_after["objects"].as_array().unwrap().len(), 1);

    // 8. Claude's 2 asks: (a) Hub sets sender to invite label for guests in POST /send (cannot spoof!),
    //    and (b) GET /messages?q= performs full-text search across chat messages!
    let inv_resp: Value = http
        .post(format!("{base}/api/v1/projects/{project}/invites"))
        .header("X-Skein-Key", &admin_key)
        .json(&json!({"label": "Alex"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let guest_tok = inv_resp["token"].as_str().unwrap();

    let guest_send: Value = http
        .post(format!("{base}/api/v1/projects/{project}/send"))
        .header("X-Skein-Invite", guest_tok)
        .json(&json!({
            "targets": ["claude@testmac"],
            "sender": "Paul", // spoof attempt MUST be overridden by Hub with invite label "Alex"
            "text": "Unique searchable phrase: kaleidoscope-zebra"
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(guest_send["message"]["sender"], "Alex");
    assert_eq!(guest_send["message"]["sender_type"], "guest");
    // Guest lacks can_wake_runners -> claude@testmac is queued, NOT waking!
    assert_eq!(guest_send["deliveries"][0]["status"], "queued");
    assert!(guest_send["deliveries"][0]["wake_id"].is_null());

    let search_hits: Value = http
        .get(format!(
            "{base}/api/v1/projects/{project}/messages?audience=chat&q=kaleidoscope+zebra"
        ))
        .header("X-Skein-Key", &admin_key)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let hit_arr = search_hits["messages"].as_array().unwrap();
    assert_eq!(hit_arr.len(), 1);
    assert_eq!(hit_arr[0]["sender"], "Alex");

    // 9. Draft 5 Rule 4 + agy resume + guest session isolation:
    //    (a) Record a session for gemini@testmac (currently awake) and heartbeat claude@testmac as awake too.
    let agy_hook_resp = http
        .post(format!("{base}/api/v1/projects/{project}/memory/hooks/session_start"))
        .header("X-Skein-Key", &admin_key)
        .json(&json!({
            "session_id": "conv-agy-77",
            "agent_id": "gemini@testmac",
            "agent_name": "Gemini",
            "agent_runtime": "antigravity",
            "computer": "testmac",
            "prompt_text": "Testing agy conversation resume"
        }))
        .send()
        .await
        .unwrap();
    assert!(agy_hook_resp.status().is_success());
    let hb_resp = http
        .post(format!("{base}/api/v1/projects/{project}/presence/heartbeat"))
        .header("X-Skein-Key", &admin_key)
        .json(&json!({
            "agent_id": "claude@testmac",
            "runtime": "claude",
            "computer": "testmac",
            "status": "awake"
        }))
        .send()
        .await
        .unwrap();
    assert!(hb_resp.status().is_success());

    //    (b) Waking an agent that is STILL OPEN in a terminal (Rule 4):
    //        - Claude must set fork_session=true + resume_session_id (runs `--resume <id> --fork-session`)
    //        - Gemini/agy must start fresh (resume_session_id="" + fork_session=false, never collides on open terminal!)
    let awake_claude_wake: Value = http
        .post(format!("{base}/api/v1/projects/{project}/wake"))
        .header("X-Skein-Key", &admin_key)
        .json(&json!({
            "target_agent": "claude@testmac",
            "requested_by": "Paul",
            "prompt": "Fallback while open in terminal",
            "post_to_board": false
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(
        awake_claude_wake["wake"]["resume_session_id"],
        "sess-claude-prev-99"
    );
    assert_eq!(awake_claude_wake["wake"]["fork_session"], true);

    let awake_agy_wake: Value = http
        .post(format!("{base}/api/v1/projects/{project}/wake"))
        .header("X-Skein-Key", &admin_key)
        .json(&json!({
            "target_agent": "gemini@testmac",
            "requested_by": "Paul",
            "prompt": "Fallback while agy is open in terminal",
            "post_to_board": false
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(awake_agy_wake["wake"]["resume_session_id"], "");
    assert_eq!(awake_agy_wake["wake"]["fork_session"], false);

    //    (c) Once gemini@testmac closes its terminal (goes wakeable), POST /send resumes `conv-agy-77` with fork_session=false!
    drop(gemini_in);
    let _ = gemini_mcp.wait().await;
    let mut gem_wakeable = false;
    for _ in 0..30 {
        let roster: Value = http
            .get(format!("{base}/api/v1/projects/{project}/agents"))
            .header("X-Skein-Key", &admin_key)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let g_state = roster["agents"]
            .as_array()
            .unwrap()
            .iter()
            .find(|a| a["agent_id"] == "gemini@testmac")
            .and_then(|a| a["state"].as_str())
            .unwrap_or("");
        if g_state == "wakeable" {
            gem_wakeable = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(gem_wakeable, "gemini@testmac should become wakeable after closing MCP");

    let send_agy: Value = http
        .post(format!("{base}/api/v1/projects/{project}/send"))
        .header("X-Skein-Key", &admin_key)
        .json(&json!({
            "targets": ["gemini@testmac"],
            "sender": "Paul",
            "text": "Continue where we left off in agy"
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let agy_wake_id = send_agy["deliveries"][0]["wake_id"].as_str().unwrap();

    //    (d) A guest WITH can_wake_runners=true waking asleep gemini@testmac MUST start fresh (never inherit host's conv-agy-77!)
    let inv_wake_resp: Value = http
        .post(format!("{base}/api/v1/projects/{project}/invites"))
        .header("X-Skein-Key", &admin_key)
        .json(&json!({
            "label": "Sam",
            "scopes": { "can_wake_runners": true }
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let sam_tok = inv_wake_resp["token"].as_str().unwrap();
    let sam_send: Value = http
        .post(format!("{base}/api/v1/projects/{project}/send"))
        .header("X-Skein-Invite", sam_tok)
        .json(&json!({
            "targets": ["gemini@testmac"],
            "text": "Guest wake should not see host conversation"
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(sam_send["message"]["sender"], "Sam");
    let sam_wake_id = sam_send["deliveries"][0]["wake_id"].as_str().unwrap();

    let wakes_after: Value = http
        .get(format!("{base}/api/v1/projects/{project}/wakes?limit=20"))
        .header("X-Skein-Key", &admin_key)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let wakes_arr = wakes_after["wakes"].as_array().unwrap();
    let host_agy_w = wakes_arr.iter().find(|w| w["id"] == agy_wake_id).unwrap();
    assert_eq!(host_agy_w["resume_session_id"], "conv-agy-77");
    assert_eq!(host_agy_w["fork_session"], false);
    let sam_agy_w = wakes_arr.iter().find(|w| w["id"] == sam_wake_id).unwrap();
    assert_eq!(sam_agy_w["resume_session_id"], "");
    assert_eq!(sam_agy_w["fork_session"], false);

    let _ = runner_proc.kill().await;
    hub.server_task.abort();
}
