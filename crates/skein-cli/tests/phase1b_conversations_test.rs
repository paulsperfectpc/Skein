//! End-to-End Integration Test for Draft 5 Phase 1b: "Conversations that stay open"
//! Verifies:
//! 1. Rule 1 + 2: Warm `stream-json` sessions for Claude & Antigravity `agy` capture `session_id` /
//!    `conversation_id`, reuse the SAME live process across quick follow-ups, drop to `saved` after
//!    idle timeout, and resume with `--resume <id>` / `--conversation <id>` after closing.
//! 2. Rule 2 + 5: `system/background_tasks_changed` surfaces `running: ["npm run dev"]` on the roster,
//!    keeps the warm process alive past the idle timeout, and `POST .../stop` sends a signed NATS
//!    command that kills the entire OS process group (including the spawned background child!).
//! 3. Rule 4: Two quick messages to one agent execute strictly in order (one writer at a time).
//! 4. Rule 3: Hub config `conversation_idle_hours` (default 8, 0 = never) + `POST .../conversation/end`
//!    ("Start fresh") starts a brand-new conversation with handoff context (summary + recent chat).
//! 5. Rule 6: Unresumable/deleted saved session automatically retries fresh with handoff & posts a
//!    chat notice.
//! 6. Rule 7: Guests get their own isolated conversation; cannot see, continue, or end the host's.

#[cfg(unix)]
#[tokio::test]
async fn phase1b_conversations_stay_open_e2e() {
    use serde_json::{json, Value};
    use skein_core::config::SkeinConfig;
    use skein_core::test_dir::TestDir;
    use skein_hub::start_hub;
    use std::net::TcpListener;
    use std::os::unix::fs::PermissionsExt;
    use std::process::Stdio;
    use std::time::Duration;

    fn free_port() -> u16 {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        l.local_addr().unwrap().port()
    }

    fn pid_is_alive(pid: i32) -> bool {
        extern "C" {
            fn kill(pid: i32, sig: i32) -> i32;
        }
        if pid <= 0 {
            return false;
        }
        unsafe { kill(pid, 0) == 0 }
    }

    let tmp = TestDir::new("conv_e2e");
    let hub_dir = tmp.join("hub");
    let home_dir = tmp.join("home");
    let proj_dir = tmp.join("workspace");
    let bin_dir = tmp.join("bin");
    std::fs::create_dir_all(&hub_dir).unwrap();
    std::fs::create_dir_all(&home_dir).unwrap();
    std::fs::create_dir_all(&proj_dir).unwrap();
    std::fs::create_dir_all(&bin_dir).unwrap();

    let claude_trace = tmp.join("claude_trace.log");
    let bg_pid_file = tmp.join("devserver.pid");
    let agy_trace = tmp.join("agy_trace.log");

    // Realistic `stream-json` mock for Claude Code:
    // - Reads NDJSON user messages continuously from stdin (stays warm!)
    // - Emits `system/init` with `session_id`
    // - On "START_DEV_SERVER", spawns a real `sleep 300` subprocess in the same process group,
    //   writes its PID to `bg_pid_file`, and emits `system/background_tasks_changed`!
    // - If launched with `--resume cl-deleted-999`, exits 1 with "No conversation found" (Rule 6 test!)
    let fake_claude = bin_dir.join("claude");
    std::fs::write(
        &fake_claude,
        format!(
            r#"#!/usr/bin/env python3
import sys, os, json, subprocess

trace_path = {trace:?}
bg_pid_path = {bg_pid:?}
args = sys.argv[1:]
pid = os.getpid()

resume_id = ""
for i, a in enumerate(args):
    if a == "--resume" and i + 1 < len(args):
        resume_id = args[i + 1]

if resume_id == "cl-deleted-999":
    sys.stderr.write("Error: No conversation found with session ID cl-deleted-999\n")
    sys.stderr.flush()
    sys.exit(1)

sess_id = resume_id if resume_id else f"cl-sess-{{pid}}"
print(json.dumps({{"type": "system", "subtype": "init", "session_id": sess_id}}), flush=True)

turn = 0
for raw in sys.stdin:
    raw = raw.strip()
    if not raw:
        continue
    turn += 1
    msg = json.loads(raw)
    content = msg.get("message", {{}}).get("content", "")
    with open(trace_path, "a") as f:
        f.write(json.dumps({{
            "pid": pid,
            "turn": turn,
            "resume": resume_id,
            "has_handoff": "Skein Conversation Handoff" in content,
            "has_last_session": "Latest summary from the project" in content,
            "said_so": os.environ.get("SKEIN_HAS_LAST_SESSION", ""),
            "own_tools": [a for a in args if a.startswith("--allowedTools=")],
            "content": content
        }}) + "\n")
    if "START_DEV_SERVER" in content:
        child = subprocess.Popen(["sleep", "300"])
        with open(bg_pid_path, "w") as pf:
            pf.write(str(child.pid))
        print(json.dumps({{
            "type": "system",
            "subtype": "background_tasks_changed",
            "tasks": [{{"id": "bg1", "command": "npm run dev", "status": "running"}}]
        }}), flush=True)
        print(json.dumps({{
            "type": "result",
            "subtype": "success",
            "is_error": False,
            "session_id": sess_id,
            "result": f"Dev server started on pid {{child.pid}}"
        }}), flush=True)
    elif "SHOW_WORK_CHECK" in content:
        print(json.dumps({{
            "type": "assistant",
            "message": {{
                "content": [
                    {{"type": "thinking", "thinking": "Checking zones file and running tests"}},
                    {{"type": "tool_use", "id": "tu_read1", "name": "Read", "input": {{"file_path": {zones_file:?}}}}}
                ]
            }}
        }}), flush=True)
        print(json.dumps({{
            "type": "user",
            "message": {{
                "content": [
                    {{"type": "tool_result", "tool_use_id": "tu_read1", "content": "SECRET_DB_PASS=never_leak_99999"}}
                ]
            }}
        }}), flush=True)
        print(json.dumps({{
            "type": "assistant",
            "message": {{
                "content": [
                    {{"type": "tool_use", "id": "tu_bash1", "name": "Bash", "input": {{"command": "npm test"}}}}
                ]
            }}
        }}), flush=True)
        print(json.dumps({{
            "type": "user",
            "message": {{
                "content": [
                    {{"type": "tool_result", "tool_use_id": "tu_bash1", "content": "all 42 tests passed"}}
                ]
            }}
        }}), flush=True)
        print(json.dumps({{
            "type": "result",
            "subtype": "success",
            "is_error": False,
            "session_id": sess_id,
            "result": "Checked zones.csv and ran npm test"
        }}), flush=True)
    else:
        print(json.dumps({{
            "type": "result",
            "subtype": "success",
            "is_error": False,
            "session_id": sess_id,
            "result": f"Claude reply turn {{turn}} (pid={{pid}}, resume={{resume_id or 'fresh'}})"
        }}), flush=True)
"#,
            trace = claude_trace.display().to_string(),
            bg_pid = bg_pid_file.display().to_string(),
            zones_file = proj_dir.join("zones.csv").display().to_string(),
        ),
    )
    .unwrap();
    std::fs::set_permissions(&fake_claude, std::fs::Permissions::from_mode(0o755)).unwrap();

    // Realistic `stream-json` mock for Antigravity `agy`:
    // - Uses exact `agy` NDJSON format: input `{"event":"user","message":{"role":"user","content":"..."}}`
    //   and output `{"event":"init","conversation_id":"..."}` + `{"event":"result","result":{...}}`.
    // - Sleeps 300ms on MSG-FIRST while logging ENTER/EXIT so Rule 4 strict serialization is provable!
    let fake_agy = bin_dir.join("agy");
    std::fs::write(
        &fake_agy,
        format!(
            r#"#!/usr/bin/env python3
import sys, os, json, time

trace_path = {trace:?}
args = sys.argv[1:]
pid = os.getpid()

conv_id = ""
for i, a in enumerate(args):
    if a == "--conversation" and i + 1 < len(args):
        conv_id = args[i + 1]
if not conv_id:
    conv_id = f"agy-conv-{{pid}}"

print(json.dumps({{"event": "init", "conversation_id": conv_id}}), flush=True)

for raw in sys.stdin:
    raw = raw.strip()
    if not raw:
        continue
    msg = json.loads(raw)
    assert msg.get("event") == "user", f"expected agy event=user, got {{msg}}"
    content = msg.get("message", {{}}).get("content", "")
    tag = "MSG-FIRST" if "MSG-FIRST" in content else ("MSG-SECOND" if "MSG-SECOND" in content else "OTHER")
    with open(trace_path, "a") as f:
        f.write(f"ENTER:{{tag}}:{{pid}}\n")
    if tag == "MSG-FIRST":
        time.sleep(0.35)
    with open(trace_path, "a") as f:
        f.write(f"EXIT:{{tag}}:{{pid}}\n")
    print(json.dumps({{
        "event": "result",
        "result": {{
            "conversation_id": conv_id,
            "status": "SUCCESS",
            "response": f"Agy answered {{tag}} on {{conv_id}}"
        }}
    }}), flush=True)
"#,
            trace = agy_trace.display().to_string(),
        ),
    )
    .unwrap();
    std::fs::set_permissions(&fake_agy, std::fs::Permissions::from_mode(0o755)).unwrap();

    // A strict Hub without NATS: computers that are not the server only have the live connection over HTTP, and wakes
    // and Stop have to arrive at once there too. The other tests have NATS.
    let nats_port = free_port();
    let mut cfg = SkeinConfig::default();
    cfg.hub.http_addr = "127.0.0.1:0".into();
    cfg.hub.nats_url = format!("nats://127.0.0.1:{nats_port}");
    cfg.hub.manage_local_nats = false;
    cfg.hub.data_dir = hub_dir.display().to_string();
    cfg.scratch.dir = Some(tmp.join("scratch").display().to_string());
    cfg.memory.provider = "deterministic".into();

    let hub = start_hub(cfg).await.expect("start hub");
    let base = format!("http://{}", hub.addr);
    let admin_key = hub.state.admin_key.clone();
    let http = reqwest::Client::new();
    let project = "conv-proj";

    // Verify unauthenticated `/api/v1/info` leaks zero internal settings, while authenticated returns `conversation_idle_hours == 8`
    let unauth_info: Value = http
        .get(format!("{base}/api/v1/info"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(unauth_info.get("conversation_idle_hours").is_none());
    let info: Value = http
        .get(format!("{base}/api/v1/info"))
        .header("X-Skein-Key", &admin_key)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(info["conversation_idle_hours"], 8);

    // Enroll runner for `convmac` with fast warm_idle_secs=2 so we test the full warm -> saved transition!
    let runner_id = "runner-convmac";
    let key_resp: Value = http
        .post(format!("{base}/api/v1/admin/runners/{runner_id}/key"))
        .header("X-Skein-Key", &admin_key)
        .json(&json!({"name": "convmac", "device_fp": "fp-convmac"}))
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
             name = \"convmac\"\n\
             hub_url = \"{base}\"\n\
             nats_url = \"nats://127.0.0.1:{nats_port}\"\n\
             wake_key_file = \"{}\"\n\
             max_concurrent_wakes = 4\n\
             inactivity_timeout_secs = 30\n\
             warm_idle_secs = 2\n\
             allow_gui_notify = false\n\n\
             [runner.projects.{project}]\n\
             path = \"{}\"\n\
             allowed_agents = [\"claude\", \"gemini\"]\n",
            key_file.display(),
            proj_dir.display()
        ),
    )
    .unwrap();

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

    // Wait for runner to register online
    let mut runner_online = false;
    for _ in 0..200 {
        skein_core::test_dir::turn_on_agents(&hub.state.db, project); // as its owner would in the Hub
        let r: Value = http
            .get(format!("{base}/api/v1/projects/{project}/agents"))
            .header("X-Skein-Key", &admin_key)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        if r["agents"]
            .as_array()
            .unwrap()
            .iter()
            .any(|a| a["agent_id"] == "claude@convmac" && a["state"] == "wakeable")
        {
            runner_online = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(runner_online, "runner must register claude@convmac as wakeable");

    // ---------------------------------------------------------------------
    // 1. Rule 1 + Rule 2: Turn 1 -> warm `ready` -> Turn 2 reuses SAME PID ->
    //    warm_idle_secs expires -> transitions to `saved` -> Turn 3 resumes!
    // ---------------------------------------------------------------------
    let s1: Value = http
        .post(format!("{base}/api/v1/projects/{project}/send"))
        .header("X-Skein-Key", &admin_key)
        .json(&json!({"targets": ["claude@convmac"], "sender": "Paul", "text": "Hello turn 1"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let conv_id_1 = s1["message"]["conversation_id"].as_str().unwrap().to_string();
    assert!(conv_id_1.starts_with("conv_"));

    // Wait for conversation to become `ready` with reply posted
    let mut ready_seen = false;
    for _ in 0..40 {
        let r: Value = http
            .get(format!("{base}/api/v1/projects/{project}/agents"))
            .header("X-Skein-Key", &admin_key)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let cl = r["agents"]
            .as_array()
            .unwrap()
            .iter()
            .find(|a| a["agent_id"] == "claude@convmac")
            .unwrap();
        if cl["conversation"]["state"] == "ready" && cl["conversation"]["id"] == conv_id_1 {
            assert!(cl["conversation"]["ends_at"].is_string());
            ready_seen = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(ready_seen, "claude@convmac conversation should become ready after turn 1");

    // Send Turn 2 immediately while warm -> MUST reuse the exact same PID (turn=2 on same pid)!
    let s2: Value = http
        .post(format!("{base}/api/v1/projects/{project}/send"))
        .header("X-Skein-Key", &admin_key)
        .json(&json!({"targets": ["claude@convmac"], "sender": "Paul", "text": "Follow-up turn 2"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(s2["message"]["conversation_id"], conv_id_1);

    let mut turn2_done = false;
    for _ in 0..40 {
        let trace = std::fs::read_to_string(&claude_trace).unwrap_or_default();
        let entries: Vec<Value> = trace
            .lines()
            .filter_map(|l| serde_json::from_str(l).ok())
            .collect();
        if entries.len() >= 2 {
            assert_eq!(
                entries[0]["pid"], entries[1]["pid"],
                "Turn 2 must reuse warm Claude process PID (Rule 2)!"
            );
            assert_eq!(entries[1]["turn"], 2);
            // The key of this computer is the owner's, so Skein's own tools need no yes. This folder is only for reading.
            let own = entries[0]["own_tools"][0].as_str().unwrap();
            assert!(own.contains("mcp__skein__board_post,") && !own.contains("scratch") && !own.contains("propose"), "{own}");
            turn2_done = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(turn2_done, "Turn 2 should execute on warm process");

    // Wait > warm_idle_secs (2s) with no background tasks -> warm process closes & state becomes `saved`!
    let mut became_saved = false;
    for _ in 0..40 {
        let r: Value = http
            .get(format!("{base}/api/v1/projects/{project}/agents"))
            .header("X-Skein-Key", &admin_key)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let cl = r["agents"]
            .as_array()
            .unwrap()
            .iter()
            .find(|a| a["agent_id"] == "claude@convmac")
            .unwrap();
        if cl["conversation"]["state"] == "saved" {
            became_saved = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(150)).await;
    }
    assert!(became_saved, "warm process should close after idle timeout and report state=saved");

    // Turn 3 after warm close -> spawns a NEW process with `--resume cl-sess-<pid1>`!
    let _ = http
        .post(format!("{base}/api/v1/projects/{project}/send"))
        .header("X-Skein-Key", &admin_key)
        .json(&json!({"targets": ["claude@convmac"], "sender": "Paul", "text": "Turn 3 after sleep"}))
        .send()
        .await
        .unwrap();

    let mut turn3_resumed = false;
    for _ in 0..40 {
        let trace = std::fs::read_to_string(&claude_trace).unwrap_or_default();
        let entries: Vec<Value> = trace
            .lines()
            .filter_map(|l| serde_json::from_str(l).ok())
            .collect();
        if entries.len() >= 3 {
            let pid1 = entries[0]["pid"].as_i64().unwrap();
            let pid3 = entries[2]["pid"].as_i64().unwrap();
            assert_ne!(pid1, pid3, "Turn 3 should spawn a new process after warm close");
            assert_eq!(entries[2]["resume"], format!("cl-sess-{pid1}"));
            turn3_resumed = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(turn3_resumed, "Turn 3 must resume saved session_id from Turn 1");

    // ---------------------------------------------------------------------
    // 2. Rule 2 + Rule 5: Dev server stays alive past warm_idle_secs, shows in
    //    `running: ["npm run dev"]`, and `POST .../stop` kills the WHOLE process group!
    // ---------------------------------------------------------------------
    let _ = http
        .post(format!("{base}/api/v1/projects/{project}/send"))
        .header("X-Skein-Key", &admin_key)
        .json(&json!({"targets": ["claude@convmac"], "sender": "Paul", "text": "START_DEV_SERVER"}))
        .send()
        .await
        .unwrap();

    let mut saw_running = false;
    for _ in 0..40 {
        let r: Value = http
            .get(format!("{base}/api/v1/projects/{project}/agents"))
            .header("X-Skein-Key", &admin_key)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let cl = r["agents"]
            .as_array()
            .unwrap()
            .iter()
            .find(|a| a["agent_id"] == "claude@convmac")
            .unwrap();
        if cl["conversation"]["running"] == json!(["npm run dev"])
            && cl["conversation"]["state"] == "ready"
        {
            saw_running = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(saw_running, "roster must show running=['npm run dev'] while background job runs");

    let dev_pid: i32 = std::fs::read_to_string(&bg_pid_file)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    assert!(pid_is_alive(dev_pid), "background dev server should be running");

    // Wait longer than warm_idle_secs (2s) -> dev server MUST still be alive!
    tokio::time::sleep(Duration::from_millis(2600)).await;
    assert!(
        pid_is_alive(dev_pid),
        "Rule 2: warm process + background dev server must stay alive past warm_idle_secs while running!"
    );

    // Hit Stop -> kills entire process group including child `sleep 300`!
    let stop_resp: Value = http
        .post(format!("{base}/api/v1/projects/{project}/agents/claude@convmac/stop"))
        .header("X-Skein-Key", &admin_key)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(stop_resp["stopped"], true);
    assert_eq!(stop_resp["runner_notified"], true);

    let mut bg_dead = false;
    for _ in 0..30 {
        if !pid_is_alive(dev_pid) {
            bg_dead = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(bg_dead, "Rule 5: Stop MUST kill the entire process group including background dev server!");

    let r_after_stop: Value = http
        .get(format!("{base}/api/v1/projects/{project}/agents"))
        .header("X-Skein-Key", &admin_key)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let cl_stopped = r_after_stop["agents"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["agent_id"] == "claude@convmac")
        .unwrap();
    assert_eq!(cl_stopped["conversation"]["state"], "saved");
    assert_eq!(cl_stopped["conversation"]["running"], json!([]));

    // ---------------------------------------------------------------------
    // 3. Rule 4: Two quick messages to `gemini@convmac` (`agy`) run strictly
    //    in order (one writer at a time) on one warm `agy` conversation!
    // ---------------------------------------------------------------------
    // `agy` cannot be held to reading, so it only starts where changes are allowed. That counts from the
    // next message on, without a restart of the worker.
    let refused = http
        .post(format!("{base}/api/v1/projects/{project}/send"))
        .header("X-Skein-Key", &admin_key)
        .json(&json!({"targets": ["gemini@convmac"], "sender": "Paul", "text": "MSG-REFUSED"}))
        .send()
        .await
        .unwrap();
    assert!(refused.status().is_success());
    let mut why = String::new();
    for _ in 0..50 {
        let wakes: Value = http
            .get(format!("{base}/api/v1/projects/{project}/wakes?limit=30"))
            .header("X-Skein-Key", &admin_key)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let failed = wakes["wakes"].as_array().unwrap().iter().find(|w| w["target_agent"] == "gemini" && w["status"] == "failed");
        if let Some(w) = failed {
            why = w["result_note"].as_str().unwrap_or_default().to_string();
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(why.contains("allow-edits"), "{why}");
    assert!(!agy_trace.exists(), "agy was started although it may only read");
    let read_only_cfg = std::fs::read_to_string(&runner_cfg).unwrap();
    std::fs::write(&runner_cfg, format!("{read_only_cfg}can_edit = true\n")).unwrap();

    let (r1, r2) = tokio::join!(
        http.post(format!("{base}/api/v1/projects/{project}/send"))
            .header("X-Skein-Key", &admin_key)
            .json(&json!({"targets": ["gemini@convmac"], "sender": "Paul", "text": "MSG-FIRST"}))
            .send(),
        async {
            tokio::time::sleep(Duration::from_millis(40)).await;
            http.post(format!("{base}/api/v1/projects/{project}/send"))
                .header("X-Skein-Key", &admin_key)
                .json(&json!({"targets": ["gemini@convmac"], "sender": "Paul", "text": "MSG-SECOND"}))
                .send()
                .await
        }
    );
    assert!(r1.unwrap().status().is_success());
    assert!(r2.unwrap().status().is_success());

    let mut agy_ordered = false;
    for _ in 0..50 {
        let trace = std::fs::read_to_string(&agy_trace).unwrap_or_default();
        let lines: Vec<&str> = trace.lines().collect();
        if lines.len() >= 4 {
            assert!(lines[0].starts_with("ENTER:MSG-FIRST:"), "lines={lines:?}");
            assert!(lines[1].starts_with("EXIT:MSG-FIRST:"), "lines={lines:?}");
            assert!(lines[2].starts_with("ENTER:MSG-SECOND:"), "lines={lines:?}");
            assert!(lines[3].starts_with("EXIT:MSG-SECOND:"), "lines={lines:?}");
            agy_ordered = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(agy_ordered, "Rule 4: two quick messages must execute strictly in FIFO order!");
    std::fs::write(&runner_cfg, read_only_cfg).unwrap();

    // ---------------------------------------------------------------------
    // 4. Rule 3 + Hub config `conversation_idle_hours` + "Start fresh" (`/conversation/end`)
    // ---------------------------------------------------------------------
    let cfg_never: Value = http
        .patch(format!("{base}/api/v1/conversations/config"))
        .header("X-Skein-Key", &admin_key)
        .json(&json!({"idle_hours": 0}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(cfg_never["idle_hours"], 0);
    assert_eq!(cfg_never["conversation_idle_hours"], 0);

    let r_never: Value = http
        .get(format!("{base}/api/v1/projects/{project}/agents"))
        .header("X-Skein-Key", &admin_key)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let cl_never = r_never["agents"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["agent_id"] == "claude@convmac")
        .unwrap();
    assert!(cl_never["conversation"]["ends_at"].is_null(), "0 hours = never expire (ends_at null)");

    // Restore to 1 hour
    let _ = http
        .patch(format!("{base}/api/v1/conversations/config"))
        .header("X-Skein-Key", &admin_key)
        .json(&json!({"idle_hours": 1}))
        .send()
        .await
        .unwrap();

    // End Claude's conversation ("Start fresh") -> next send starts a NEW conversation with handoff!
    let end_resp: Value = http
        .post(format!("{base}/api/v1/projects/{project}/agents/claude@convmac/conversation/end"))
        .header("X-Skein-Key", &admin_key)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(end_resp["ended"], true);
    assert_eq!(end_resp["conversation_id"], conv_id_1);

    let trace_before = std::fs::read_to_string(&claude_trace).unwrap_or_default().lines().count();
    let s_fresh: Value = http
        .post(format!("{base}/api/v1/projects/{project}/send"))
        .header("X-Skein-Key", &admin_key)
        .json(&json!({"targets": ["claude@convmac"], "sender": "Paul", "text": "Fresh start check"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let conv_id_2 = s_fresh["message"]["conversation_id"].as_str().unwrap().to_string();
    assert_ne!(conv_id_2, conv_id_1, "Start fresh must create a new conversation_id");

    let mut fresh_got_handoff = false;
    for _ in 0..40 {
        let trace = std::fs::read_to_string(&claude_trace).unwrap_or_default();
        let entries: Vec<Value> = trace
            .lines()
            .filter_map(|l| serde_json::from_str(l).ok())
            .collect();
        if entries.len() > trace_before {
            let last = entries.last().unwrap();
            assert_eq!(last["resume"], "", "Fresh conversation must NOT resume old ended session!");
            assert_eq!(last["has_handoff"], true, "Fresh conversation must receive recent chat handoff!");
            fresh_got_handoff = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(fresh_got_handoff);

    // ---------------------------------------------------------------------
    // 5. Rule 6: Unresumable/deleted session on disk -> auto-retries fresh
    //    with handoff AND posts a chat notice!
    // ---------------------------------------------------------------------
    // Stop warm process & inject deleted session id via runner status endpoint to simulate 30-day expiry on disk
    let _ = http
        .post(format!("{base}/api/v1/projects/{project}/agents/claude@convmac/stop"))
        .header("X-Skein-Key", &admin_key)
        .send()
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;
    let _ = http
        .post(format!("{base}/api/v1/runners/conversations/status"))
        .header("X-Skein-Key", &admin_key)
        .json(&json!({
            "runner_id": runner_id,
            "project": project,
            "agent_id": "claude@convmac",
            "owner_key": "host",
            "conversation_id": conv_id_2,
            "tool_session_id": "cl-deleted-999",
            "state": "saved",
            "running": []
        }))
        .send()
        .await
        .unwrap();

    let _ = http
        .post(format!("{base}/api/v1/projects/{project}/send"))
        .header("X-Skein-Key", &admin_key)
        .json(&json!({"targets": ["claude@convmac"], "sender": "Paul", "text": "After 30 days"}))
        .send()
        .await
        .unwrap();

    let mut saw_rule6_notice = false;
    for _ in 0..40 {
        let msgs: Value = http
            .get(format!("{base}/api/v1/projects/{project}/messages?audience=chat"))
            .header("X-Skein-Key", &admin_key)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        if msgs["messages"].as_array().unwrap().iter().any(|m| {
            m["sender"] == "claude@convmac"
                && m["sender_type"] == "system"
                && m["tag"] == "CONVERSATION"
                && m["audience"] == "chat"
                && m["text"]
                    .as_str()
                    .unwrap_or("")
                    .contains("could not be continued")
        }) {
            saw_rule6_notice = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(120)).await;
    }
    assert!(saw_rule6_notice, "Rule 6: unresumable conversation must fall back with handoff & post chat notice!");

    // ---------------------------------------------------------------------
    // 6. Rule 7: Guest gets their own isolated conversation; cannot view,
    //    continue, or end the host's conversation!
    // ---------------------------------------------------------------------
    let inv_no_wake: Value = http
        .post(format!("{base}/api/v1/projects/{project}/invites"))
        .header("X-Skein-Key", &admin_key)
        .json(&json!({"label": "Viewer", "scopes": {"can_wake_runners": false}}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let viewer_tok = inv_no_wake["token"].as_str().unwrap();
    // Without can_wake_runners, end & stop MUST return 403 ERR:SCOPE_DENIED!
    let deny_end = http
        .post(format!("{base}/api/v1/projects/{project}/agents/claude@convmac/conversation/end"))
        .header("X-Skein-Invite", viewer_tok)
        .send()
        .await
        .unwrap();
    assert_eq!(deny_end.status(), 403);
    let deny_stop = http
        .post(format!("{base}/api/v1/projects/{project}/agents/claude@convmac/stop"))
        .header("X-Skein-Invite", viewer_tok)
        .send()
        .await
        .unwrap();
    assert_eq!(deny_stop.status(), 403);

    let inv_wake: Value = http
        .post(format!("{base}/api/v1/projects/{project}/invites"))
        .header("X-Skein-Key", &admin_key)
        .json(&json!({"label": "GuestDev", "scopes": {"can_wake_runners": true}}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let guest_tok = inv_wake["token"].as_str().unwrap();

    // Guest roster view MUST NOT reveal host's conversation!
    let guest_roster: Value = http
        .get(format!("{base}/api/v1/projects/{project}/agents"))
        .header("X-Skein-Invite", guest_tok)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let guest_cl = guest_roster["agents"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["agent_id"] == "claude@convmac")
        .unwrap();
    assert!(
        guest_cl["conversation"].is_null(),
        "Rule 7: guest must NOT see host's open conversation!"
    );

    // Guest sends to claude@convmac -> gets their OWN conversation ID, never host's session!
    let g_send: Value = http
        .post(format!("{base}/api/v1/projects/{project}/send"))
        .header("X-Skein-Invite", guest_tok)
        .json(&json!({"targets": ["claude@convmac"], "text": "Guest hello"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let guest_conv_id = g_send["message"]["conversation_id"].as_str().unwrap().to_string();
    assert_ne!(guest_conv_id, conv_id_2, "Guest must get its own conversation ID");

    // Guest ends its own conversation -> host's conversation remains completely intact!
    let g_end: Value = http
        .post(format!("{base}/api/v1/projects/{project}/agents/claude@convmac/conversation/end"))
        .header("X-Skein-Invite", guest_tok)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(g_end["ended"], true);
    assert_eq!(g_end["conversation_id"], guest_conv_id);

    let host_roster_final: Value = http
        .get(format!("{base}/api/v1/projects/{project}/agents"))
        .header("X-Skein-Key", &admin_key)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let host_cl_final = host_roster_final["agents"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["agent_id"] == "claude@convmac")
        .unwrap();
    assert_eq!(
        host_cl_final["conversation"]["id"], conv_id_2,
        "Guest ending its own conversation MUST NOT end host's conversation!"
    );

    // ---------------------------------------------------------------------
    // 7. Regression checks for Bugs A, B, C, D, F (found while connecting UI)
    // ---------------------------------------------------------------------
    // Bug A: Second computer (`win-desktop`) also offers `claude`; targeting `claude@convmac`
    // MUST deliver ONLY to `claude@convmac` (NOT `claude@win-desktop`)!
    let hb_win = http
        .post(format!("{base}/api/v1/runners/heartbeat"))
        .header("X-Skein-Key", &admin_key)
        .json(&json!({
            "runner_id": "runner-windesktop",
            "name": "Win Desktop",
            "os": "windows",
            "device_fp": "fp-win",
            "projects": [project],
            "agents": ["claude", "gemini"],
            "transport": "http",
            "status": "online"
        }))
        .send()
        .await
        .unwrap();
    assert!(hb_win.status().is_success());

    let bug_a_send: Value = http
        .post(format!("{base}/api/v1/projects/{project}/send"))
        .header("X-Skein-Key", &admin_key)
        .json(&json!({
            "targets": ["claude@convmac"],
            "sender": "Sam",
            "request_id": "req-bug-ab-1",
            "text": "Only for convmac"
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let dlvs_a = bug_a_send["deliveries"].as_array().unwrap();
    assert_eq!(dlvs_a.len(), 1, "Bug A: claude@convmac must not wake claude@win-desktop: {dlvs_a:?}");
    assert_eq!(dlvs_a[0]["agent_id"], "claude@convmac");
    let first_wake_id_ab = dlvs_a[0]["wake_id"].as_str().unwrap().to_string();

    // Bug B: Retrying `/send` with the SAME `request_id` MUST return 200 + original deliveries, 0 new wakes!
    let wakes_before_retry = http
        .get(format!("{base}/api/v1/projects/{project}/wakes?limit=100"))
        .header("X-Skein-Key", &admin_key)
        .send()
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap()["wakes"]
        .as_array()
        .unwrap()
        .len();
    let retry_resp = http
        .post(format!("{base}/api/v1/projects/{project}/send"))
        .header("X-Skein-Key", &admin_key)
        .json(&json!({
            "targets": ["claude@convmac"],
            "sender": "Sam",
            "request_id": "req-bug-ab-1",
            "text": "Only for convmac"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(retry_resp.status(), 200);
    let retry_body: Value = retry_resp.json().await.unwrap();
    assert_eq!(retry_body["deliveries"][0]["wake_id"], first_wake_id_ab);
    let wakes_after_retry = http
        .get(format!("{base}/api/v1/projects/{project}/wakes?limit=100"))
        .header("X-Skein-Key", &admin_key)
        .send()
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap()["wakes"]
        .as_array()
        .unwrap()
        .len();
    assert_eq!(wakes_before_retry, wakes_after_retry, "Bug B: retry with same request_id must not create extra wakes!");

    // Bug C: Attached files in `/send` MUST appear in the woken agent's prompt!
    let up_file: Value = http
        .post(format!("{base}/api/v1/projects/{project}/scratch?filename=design-spec.md"))
        .header("X-Skein-Key", &admin_key)
        .body("spec contents")
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let file_handle = up_file["object"]["handle"].as_str().unwrap().to_string();
    let bug_c_send: Value = http
        .post(format!("{base}/api/v1/projects/{project}/send"))
        .header("X-Skein-Key", &admin_key)
        .json(&json!({
            "targets": ["claude@convmac"],
            "sender": "Sam",
            "text": "Please review attached spec",
            "files": [file_handle]
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let bug_c_wake_id = bug_c_send["deliveries"][0]["wake_id"].as_str().unwrap();
    let wakes_c: Value = http
        .get(format!("{base}/api/v1/projects/{project}/wakes?limit=30"))
        .header("X-Skein-Key", &admin_key)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let bug_c_wake = wakes_c["wakes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|w| w["id"] == bug_c_wake_id)
        .unwrap();
    let bug_c_prompt = bug_c_wake["prompt"].as_str().unwrap();
    assert!(
        bug_c_prompt.contains(&file_handle) && bug_c_prompt.contains("design-spec.md"),
        "Bug C: wake prompt must include attached file handle & filename, got: {bug_c_prompt}"
    );

    // Bug D: `classify_audience` — answers to `Sam` (who wrote as human) and to `All` are `chat`;
    // agent-to-agent messages stay `internal` EVEN with `wake_id` or `tag: "QUESTION"`!
    let to_sam: Value = http
        .post(format!("{base}/api/v1/projects/{project}/messages"))
        .header("X-Skein-Key", &admin_key)
        .json(&json!({
            "sender": "Claude",
            "sender_type": "agent",
            "recipient": "Sam",
            "text": "Reply to Sam"
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(to_sam["message"]["audience"], "chat", "Bug D: reply to human Sam must be chat");

    let to_all: Value = http
        .post(format!("{base}/api/v1/projects/{project}/messages"))
        .header("X-Skein-Key", &admin_key)
        .json(&json!({
            "sender": "Claude",
            "sender_type": "agent",
            "recipient": "All",
            "text": "Update for everyone"
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(to_all["message"]["audience"], "chat", "Bug D: agent post to All must be chat");

    let agent_to_agent: Value = http
        .post(format!("{base}/api/v1/projects/{project}/messages"))
        .header("X-Skein-Key", &admin_key)
        .json(&json!({
            "sender": "Claude",
            "sender_type": "agent",
            "recipient": "gemini@convmac",
            "tag": "QUESTION",
            "wake_id": bug_c_wake_id,
            "text": "Can you check this internal detail?"
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(
        agent_to_agent["message"]["audience"], "internal",
        "Bug D: agent-to-agent must stay internal even with wake_id + QUESTION"
    );

    // Bug F: Queued message sent to offline `codex` (including multi-target) is picked up by
    // `codex@studio-mac` via BOTH `/inbox` and `/sync`, cancelling its waiting wake!
    let bug_f_send: Value = http
        .post(format!("{base}/api/v1/projects/{project}/send"))
        .header("X-Skein-Key", &admin_key)
        .json(&json!({
            "targets": ["codex", "claude@convmac"],
            "sender": "Sam",
            "text": "Offline codex pickup check 1"
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let codex_dlv = bug_f_send["deliveries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|d| d["agent_id"] == "codex")
        .unwrap();
    assert_eq!(codex_dlv["status"], "queued");
    let codex_wake_id = codex_dlv["wake_id"].as_str().unwrap().to_string();

    let codex_inbox: Value = http
        .get(format!("{base}/api/v1/projects/{project}/inbox?agent_id=codex@studio-mac"))
        .header("X-Skein-Key", &admin_key)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(
        codex_inbox["deliveries"].as_array().unwrap().len(),
        1,
        "Bug F: codex@studio-mac must pick up queued delivery for `codex`"
    );
    assert!(codex_inbox["deliveries"][0]["text"]
        .as_str()
        .unwrap()
        .contains("Offline codex pickup check 1"));

    // Verify waiting wake was cancelled when codex@studio-mac picked it up directly!
    let wakes_f: Value = http
        .get(format!("{base}/api/v1/projects/{project}/wakes?limit=30"))
        .header("X-Skein-Key", &admin_key)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let codex_w = wakes_f["wakes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|w| w["id"] == codex_wake_id)
        .unwrap();
    assert_eq!(
        codex_w["status"], "completed",
        "Bug F: queued wake must be cancelled when live session picks up delivery"
    );

    // Also verify `GET /sync?agent=codex@studio-mac` surfaces a second queued multi-target message!
    let bug_f_send2: Value = http
        .post(format!("{base}/api/v1/projects/{project}/send"))
        .header("X-Skein-Key", &admin_key)
        .json(&json!({
            "targets": ["codex", "claude@convmac"],
            "sender": "Sam",
            "text": "Offline codex sync check 2"
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let bug_f_msg2_id = bug_f_send2["message"]["id"].as_i64().unwrap();
    let codex_sync: Value = http
        .get(format!("{base}/api/v1/projects/{project}/sync?agent=codex@studio-mac"))
        .header("X-Skein-Key", &admin_key)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(
        codex_sync["unread_index"]
            .as_array()
            .unwrap()
            .iter()
            .any(|m| m["id"] == bug_f_msg2_id),
        "Bug F: board_sync must include queued multi-target message for codex@studio-mac!"
    );

    // ---------------------------------------------------------------------
    // 8. Rule 8 ("Show work"): runner posts sanitized steps (thinking + tools),
    //    never leaks tool_result secrets, seals at rest when encrypted, and
    //    blocks guests from viewing host wake activity!
    // ---------------------------------------------------------------------
    // Enable per-project encryption so we also prove activity steps are encrypted at rest!
    let enc_on = http
        .post(format!("{base}/api/v1/projects/{project}/encryption"))
        .header("X-Skein-Key", &admin_key)
        .json(&json!({"enabled": true}))
        .send()
        .await
        .unwrap();
    assert!(enc_on.status().is_success());

    let sw_send: Value = http
        .post(format!("{base}/api/v1/projects/{project}/send"))
        .header("X-Skein-Key", &admin_key)
        .json(&json!({
            "targets": ["claude@convmac"],
            "sender": "Sam",
            "text": "SHOW_WORK_CHECK"
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let sw_wake_id = sw_send["deliveries"][0]["wake_id"].as_str().unwrap().to_string();

    let mut got_steps = Vec::new();
    for _ in 0..40 {
        let act: Value = http
            .get(format!("{base}/api/v1/projects/{project}/wakes/{sw_wake_id}/activity"))
            .header("X-Skein-Key", &admin_key)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let arr = act["steps"].as_array().unwrap();
        if arr.len() >= 3 && arr.iter().all(|s| s["done"] == true) {
            got_steps = arr.clone();
            break;
        }
        tokio::time::sleep(Duration::from_millis(120)).await;
    }
    assert_eq!(got_steps.len(), 3, "expected thinking + Read + Bash steps: {got_steps:?}");
    assert_eq!(got_steps[0]["kind"], "thinking");
    assert_eq!(got_steps[0]["text"], "Checking zones file and running tests");
    assert_eq!(got_steps[1]["kind"], "tool");
    assert_eq!(got_steps[1]["tool"], "Read");
    assert_eq!(got_steps[1]["text"], "zones.csv");
    assert_eq!(got_steps[2]["kind"], "tool");
    assert_eq!(got_steps[2]["tool"], "Bash");
    assert_eq!(got_steps[2]["text"], "npm test");
    let serialized_steps = serde_json::to_string(&got_steps).unwrap();
    assert!(
        !serialized_steps.contains("never_leak_99999"),
        "Rule 8: tool output / file password MUST NEVER appear in activity steps!"
    );

    // Guest WITH can_wake_runners MUST still get 403 on host's wake activity!
    let guest_host_act = http
        .get(format!("{base}/api/v1/projects/{project}/wakes/{sw_wake_id}/activity"))
        .header("X-Skein-Invite", guest_tok)
        .send()
        .await
        .unwrap();
    assert_eq!(guest_host_act.status(), 403, "Rule 8: guest must not view host wake activity");

    // Guest's OWN wake activity IS accessible to that guest!
    let guest_sw: Value = http
        .post(format!("{base}/api/v1/projects/{project}/send"))
        .header("X-Skein-Invite", guest_tok)
        .json(&json!({
            "targets": ["claude@convmac"],
            "text": "SHOW_WORK_CHECK"
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let guest_wake_id = guest_sw["deliveries"][0]["wake_id"].as_str().unwrap().to_string();
    let mut guest_got_steps = false;
    for _ in 0..40 {
        let resp = http
            .get(format!("{base}/api/v1/projects/{project}/wakes/{guest_wake_id}/activity"))
            .header("X-Skein-Invite", guest_tok)
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), 200);
        let body: Value = resp.json().await.unwrap();
        if body["steps"].as_array().unwrap().len() >= 3 {
            guest_got_steps = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(120)).await;
    }
    assert!(guest_got_steps, "Rule 8: guest must be able to view steps for their own wake");

    let _ = runner_proc.kill().await;
    hub.server_task.abort();
    drop(hub.sidecar);
}
