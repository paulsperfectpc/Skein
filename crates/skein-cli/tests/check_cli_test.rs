//! Integration tests for `skein check` and `SKEIN_CHECK=1` trace-free mode.
//! Uses only throwaway `TestDir` folders and a local fake HTTP Hub (never touches user settings).

use serde_json::{json, Value};
use skein_core::config::SkeinConfig;
use skein_core::test_dir::TestDir;
use skein_hub::start_hub;
use std::io::Write;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn skein_check_env_sends_nothing_from_hooks_or_statusline_and_no_heartbeat_from_mcp() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let seen = Arc::new(Mutex::new(Vec::<String>::new()));
    let seen_c = seen.clone();

    let server = tokio::spawn(async move {
        while let Ok((mut sock, _)) = listener.accept().await {
            let seen = seen_c.clone();
            tokio::spawn(async move {
                let mut buf = [0u8; 4096];
                let n = sock.read(&mut buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                if let Some(first) = req.lines().next() {
                    let parts: Vec<&str> = first.split_whitespace().collect();
                    if parts.len() >= 2 {
                        seen.lock().unwrap().push(format!("{} {}", parts[0], parts[1]));
                    }
                }
                let body = r#"{"project":"garden","sprint":"s1","tasks":[],"messages":[]}"#;
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = sock.write_all(resp.as_bytes()).await;
                let _ = sock.shutdown().await;
            });
        }
    });

    let tmp = TestDir::made("check_cli_zero_trace");
    let skein_home = tmp.join("skein_home");
    std::fs::create_dir_all(&skein_home).unwrap();
    std::fs::write(
        skein_home.join("client.toml"),
        format!("hub_url = \"http://{addr}\"\ndefault_project = \"garden\"\nmcp_stats_footer = true\n"),
    )
    .unwrap();

    let bin = env!("CARGO_BIN_EXE_skein");

    // 1. Every hook event + statusline under SKEIN_CHECK=1 must exit 0, print `skein-check:ok`,
    //    and send ZERO requests to the Hub (and write zero spool/cache files).
    for event in [
        "session-start",
        "user-prompt",
        "pre-tool",
        "post-tool",
        "post-tool-failure",
        "stop",
        "session-end",
    ] {
        let mut child = Command::new(bin)
            .args(["hook", event, "--runtime", "claude-code"])
            .env("SKEIN_HOME", &skein_home)
            .env("SKEIN_CHECK", "1")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let _ = writeln!(child.stdin.take().unwrap(), r#"{{"session_id":"s1"}}"#);
        let out = child.wait_with_output().unwrap();
        assert!(
            out.status.success(),
            "hook {event} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "skein-check:ok");
    }

    let mut sl = Command::new(bin)
        .arg("statusline")
        .env("SKEIN_HOME", &skein_home)
        .env("SKEIN_CHECK", "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let _ = writeln!(sl.stdin.take().unwrap(), r#"{{"context_window":{{"used_percentage":50}}}}"#);
    let sl_out = sl.wait_with_output().unwrap();
    assert!(sl_out.status.success());
    assert_eq!(String::from_utf8_lossy(&sl_out.stdout).trim(), "skein-check:ok");

    assert!(
        seen.lock().unwrap().is_empty(),
        "hooks/statusline under SKEIN_CHECK=1 must send ZERO Hub requests, got: {:?}",
        *seen.lock().unwrap()
    );
    assert!(!skein_home.join("spool").exists());
    assert!(!skein_home.join("metrics_cache.json").exists());

    // 2. `skein mcp` under SKEIN_CHECK=1 handles initialize + board_sync, waits past the 80ms
    //    heartbeat yield, and sends ZERO heartbeats and ZERO metrics footer calls.
    let mut mcp = Command::new(bin)
        .args(["mcp", "--runtime", "claude-code"])
        .env("SKEIN_HOME", &skein_home)
        .env("SKEIN_CHECK", "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    {
        let mut stdin = mcp.stdin.take().unwrap();
        writeln!(
            stdin,
            r#"{{"jsonrpc":"2.0","id":1,"method":"initialize","params":{{"protocolVersion":"2024-11-05","capabilities":{{}},"clientInfo":{{"name":"skein-check","version":"1.0"}}}}}}"#
        )
        .unwrap();
        writeln!(
            stdin,
            r#"{{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{{"name":"board_sync","arguments":{{"project":"garden","after":0}}}}}}"#
        )
        .unwrap();
        stdin.flush().unwrap();
        // Hold stdin open past the 80ms heartbeat yield to prove no heartbeat fires under SKEIN_CHECK=1!
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    }
    let mcp_out = mcp.wait_with_output().unwrap();
    assert!(
        mcp_out.status.success(),
        "mcp failed: {}",
        String::from_utf8_lossy(&mcp_out.stderr)
    );
    let lines: Vec<Value> = String::from_utf8_lossy(&mcp_out.stdout)
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(lines.len(), 2);
    assert_eq!(lines[0]["result"]["serverInfo"]["name"], "skein");
    assert_eq!(lines[1]["result"]["isError"], false);

    server.abort();

    let calls = seen.lock().unwrap().clone();
    assert_eq!(
        calls.len(),
        1,
        "expected ONLY the single board_sync GET (no heartbeats, no metrics), got: {calls:?}"
    );
    assert!(calls[0].starts_with("GET /api/v1/projects/garden/sync?"), "{calls:?}");
    assert!(!skein_home.join("apps").exists(), "SKEIN_CHECK=1 must never write apps/ presence files");
}

#[test]
fn woken_agents_cannot_run_skein_check() {
    let bin = env!("CARGO_BIN_EXE_skein");
    for (k, v) in [("SKEIN_RUNNER_CHILD", "1"), ("SKEIN_WAKE_ID", "wk_123")] {
        let out = Command::new(bin)
            .arg("check")
            .env(k, v)
            .output()
            .unwrap();
        assert!(!out.status.success(), "skein check must refuse when {k} is set");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains("woken agent"),
            "expected woken agent refusal for {k}, got: {stderr}"
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn real_hub_board_sync_under_skein_check_leaves_zero_agents_and_zero_memory() {
    let tmp = TestDir::made("check_real_hub");
    let hub_data = tmp.join("hub_data");
    let skein_home = tmp.join("skein_home");
    std::fs::create_dir_all(&hub_data).unwrap();
    std::fs::create_dir_all(&skein_home).unwrap();

    let mut cfg = SkeinConfig::default();
    cfg.hub.http_addr = "127.0.0.1:0".into();
    cfg.hub.manage_local_nats = false;
    cfg.hub.data_dir = hub_data.display().to_string();
    cfg.scratch.dir = Some(tmp.join("scratch").display().to_string());
    cfg.memory.provider = "deterministic".into();

    let hub = start_hub(cfg).await.expect("start local hub");
    let base = format!("http://{}", hub.addr);
    let admin_key = hub.state.admin_key.clone();
    let http = reqwest::Client::new();

    // Create project `garden` and enroll throwaway computer via one-time login code.
    let r = http
        .post(format!("{base}/api/v1/projects"))
        .header("X-Skein-Key", &admin_key)
        .json(&json!({ "slug": "garden", "name": "Garden" }))
        .send()
        .await
        .unwrap();
    assert!(r.status().is_success());

    let code_resp: Value = http
        .post(format!("{base}/api/v1/computers/code"))
        .header("X-Skein-Key", &admin_key)
        .json(&json!({}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let code = code_resp["code"].as_str().unwrap();

    let bin = env!("CARGO_BIN_EXE_skein");
    let login = Command::new(bin)
        .args(["login", &base, code])
        .env("SKEIN_HOME", &skein_home)
        .env_remove("SKEIN_WAKE_ID")
        .env_remove("SKEIN_RUNNER_CHILD")
        .output()
        .unwrap();
    assert!(login.status.success(), "login failed: {}", String::from_utf8_lossy(&login.stderr));

    let agents_before: Value = http
        .get(format!("{base}/api/v1/projects/garden/agents"))
        .header("X-Skein-Key", &admin_key)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();

    // Run `skein mcp` with SKEIN_CHECK=1 against the real strict Hub: initialize + board_sync.
    let mut mcp = Command::new(bin)
        .args(["mcp", "--runtime", "claude-code"])
        .env("SKEIN_HOME", &skein_home)
        .env("SKEIN_CHECK", "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    {
        let mut stdin = mcp.stdin.take().unwrap();
        writeln!(
            stdin,
            r#"{{"jsonrpc":"2.0","id":1,"method":"initialize","params":{{"protocolVersion":"2024-11-05","capabilities":{{}},"clientInfo":{{"name":"skein-check","version":"1.0"}}}}}}"#
        )
        .unwrap();
        writeln!(
            stdin,
            r#"{{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{{"name":"board_sync","arguments":{{"project":"garden","after":0}}}}}}"#
        )
        .unwrap();
        stdin.flush().unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(160)).await;
    }
    let out = mcp.wait_with_output().unwrap();
    assert!(out.status.success(), "mcp failed: {}", String::from_utf8_lossy(&out.stderr));
    let lines: Vec<Value> = String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(lines.len(), 2);
    assert_eq!(lines[1]["result"]["isError"], false, "board_sync returned error: {:?}", lines[1]);

    // Verify ZERO extra agents or awake presence appeared on the Hub, and ZERO memory notes exist!
    let agents_after: Value = http
        .get(format!("{base}/api/v1/projects/garden/agents"))
        .header("X-Skein-Key", &admin_key)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(
        agents_after, agents_before,
        "SKEIN_CHECK=1 must not add any agent or change Hub presence"
    );

    let mem: Value = http
        .get(format!("{base}/api/v1/projects/garden/memory/search?q="))
        .header("X-Skein-Key", &admin_key)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(
        mem["observations"].as_array().map(Vec::len).unwrap_or(0),
        0,
        "SKEIN_CHECK=1 must leave zero memory observations: {mem}"
    );
}
