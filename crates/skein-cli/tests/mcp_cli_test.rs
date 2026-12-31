use serde_json::Value;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::process::{Command, Stdio};
use skein_core::test_dir::TestDir;

#[test]
fn skein_cli_mcp_lists_all_7_frozen_tools_and_statusline_exits_fast() {
    let bin = env!("CARGO_BIN_EXE_skein");

    // 1. CLI help sanity
    let help = Command::new(bin).arg("--help").output().unwrap();
    assert!(help.status.success());
    let help_txt = String::from_utf8_lossy(&help.stdout);
    assert!(help_txt.contains("Interwoven agent context"));

    // 2. MCP stdio initialize + tools/list
    let home = TestDir::new("mcp"); // not the settings of whoever runs the tests
    let mut child = Command::new(bin)
        .arg("mcp")
        .env("SKEIN_HOME", &home)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    {
        let stdin = child.stdin.as_mut().unwrap();
        writeln!(
            stdin,
            r#"{{"jsonrpc":"2.0","id":1,"method":"initialize","params":{{}}}}"#
        )
        .unwrap();
        writeln!(
            stdin,
            r#"{{"jsonrpc":"2.0","id":2,"method":"tools/list","params":{{}}}}"#
        )
        .unwrap();
    }
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success());
    let lines: Vec<&str> = std::str::from_utf8(&out.stdout).unwrap().lines().collect();
    assert_eq!(lines.len(), 2);

    let init_resp: Value = serde_json::from_str(lines[0]).unwrap();
    assert_eq!(init_resp["result"]["serverInfo"]["name"], "skein");

    let list_resp: Value = serde_json::from_str(lines[1]).unwrap();
    let tools = list_resp["result"]["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 11);
    let names: Vec<&str> = tools.iter().map(|t| t["name"].as_str().unwrap()).collect();
    for expected in [
        "board_sync",
        "board_post",
        "board_wait",
        "task_claim_or_update",
        "plan_read",
        "scratch_put_get",
        "mem_query",
        "skills_list",
        "skills_get",
        "skills_propose",
        "git_status",
    ] {
        assert!(names.contains(&expected), "missing MCP tool {expected}");
    }

    // 3. statusline parses Claude Code JSON stdin gracefully even when hub offline
    let mut sl = Command::new(bin)
        .arg("statusline")
        .env("SKEIN_HOME", &home)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    {
        let stdin = sl.stdin.as_mut().unwrap();
        writeln!(stdin, r#"{{"context_window":{{"used_percentage":32.0}}}}"#).unwrap();
    }
    let sl_out = sl.wait_with_output().unwrap();
    assert!(sl_out.status.success());
    let sl_txt = String::from_utf8_lossy(&sl_out.stdout);
    assert!(sl_txt.contains("Skein"));
    assert!(sl_txt.contains("Ctx: 32%"));
}

#[test]
fn a_woken_agent_reports_to_the_project_it_was_woken_for() {
    let hub = TcpListener::bind("127.0.0.1:0").unwrap();
    let home = TestDir::new("wake_env");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::write(
        home.join("client.toml"),
        format!("hub_url = \"http://{}\"\ndefault_project = \"another-one\"\n", hub.local_addr().unwrap()),
    )
    .unwrap();
    let mut hook = Command::new(env!("CARGO_BIN_EXE_skein"))
        .args(["hook", "stop"])
        .env("SKEIN_HOME", &home)
        .env("SKEIN_PROJECT", "the-right-one")
        .env("SKEIN_AGENT_ID", "claude@test-mac")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    write!(hook.stdin.take().unwrap(), r#"{{"session_id":"s","cwd":"/work/folder-name"}}"#).unwrap();

    let (mut conn, _) = hub.accept().unwrap();
    conn.set_read_timeout(Some(std::time::Duration::from_secs(2))).unwrap();
    let mut seen = Vec::new();
    let mut buf = [0u8; 4096];
    while !String::from_utf8_lossy(&seen).contains("claude@test-mac") {
        match conn.read(&mut buf) {
            Ok(n) if n > 0 => seen.extend_from_slice(&buf[..n]),
            _ => break,
        }
    }
    let _ = conn.write_all(b"HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: 2\r\n\r\n{}");
    let _ = hook.wait();
    let seen = String::from_utf8_lossy(&seen);
    assert!(seen.starts_with("POST /api/v1/projects/the-right-one/memory/hooks/stop"), "{seen}");
    assert!(seen.contains("claude@test-mac"), "{seen}");
}

/// A Hub that needs three seconds for its answer, because it is just starting.
fn slow_hub(answer: &'static str) -> String {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        for conn in listener.incoming() {
            let mut conn = conn.unwrap();
            std::thread::spawn(move || {
                let _ = std::io::Read::read(&mut conn, &mut [0; 65536]);
                std::thread::sleep(std::time::Duration::from_secs(3));
                let _ = write!(conn, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{answer}", answer.len());
            });
        }
    });
    url
}

#[test]
fn a_session_waits_for_its_memory_and_nothing_else_waits() {
    let url = slow_hub(r#"{"context":"Yesterday Codex fixed the login."}"#);
    let run = |hub: &str, event: &str| {
        let home = TestDir::new("slow");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::write(home.join("client.toml"), format!("hub_url = \"{hub}\"\n")).unwrap();
        let begun = std::time::Instant::now();
        let mut hook = Command::new(env!("CARGO_BIN_EXE_skein"))
            .args(["hook", event, "--project", "p"])
            .env("SKEIN_HOME", &home)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        write!(hook.stdin.take().unwrap(), r#"{{"session_id":"s","cwd":"/work"}}"#).unwrap();
        let out = String::from_utf8(hook.wait_with_output().unwrap().stdout).unwrap();
        let waiting = home.join("spool").read_dir().map_or(0, |d| d.count());
        (out, waiting, begun.elapsed().as_secs())
    };
    let (out, waiting, _) = run(&url, "session-start");
    assert!(out.contains("Yesterday Codex fixed the login."), "{out}");
    assert_eq!(waiting, 0);
    let (_, waiting, secs) = run(&url, "post-tool");
    assert_eq!(waiting, 1, "sent later");
    assert!(secs < 5, "{secs}");
    // Nobody is there at all.
    let (_, waiting, secs) = run("http://127.0.0.1:1", "session-start");
    assert!(waiting == 1 && secs < 5, "{waiting} {secs}");
}

#[test]
fn a_closed_session_ends_also_while_it_says_hello() {
    let home = TestDir::new("closed");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::write(home.join("client.toml"), format!("hub_url = \"{}\"\n", slow_hub("{}"))).unwrap();
    let mut session = Command::new(env!("CARGO_BIN_EXE_skein"))
        .arg("mcp")
        .env("SKEIN_HOME", &home)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    std::thread::sleep(std::time::Duration::from_millis(700)); // the first hello is on its way
    drop(session.stdin.take());
    let ended = (0..80).any(|_| {
        std::thread::sleep(std::time::Duration::from_millis(100));
        session.try_wait().unwrap().is_some()
    });
    let _ = session.kill();
    assert!(ended, "it would say hello for ever");
}

/// An agent that a friend's message started has the key of the whole computer. Its tools stay in the project it was
/// started for, whatever project the friend asks it to look into. The owner's own agents may go where the owner may.
#[test]
fn an_agent_for_somebody_else_stays_in_the_project_it_was_started_for() {
    // `whose`: what a member's computer has in its settings, nothing for a computer of the owner.
    let asked_elsewhere = |works_for: &str, whose: &str| {
        let hub = TcpListener::bind("127.0.0.1:0").unwrap();
        let home = TestDir::new("mcp_other_project");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::write(home.join("client.toml"), format!("hub_url = \"http://{}\"\napi_key = \"skn_test\"\n{whose}", hub.local_addr().unwrap())).unwrap();
        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let note = seen.clone();
        std::thread::spawn(move || {
            for conn in hub.incoming() {
                let Ok(mut conn) = conn else { continue };
                let mut buf = [0u8; 8192];
                let n = conn.read(&mut buf).unwrap_or(0);
                note.lock().unwrap().push(String::from_utf8_lossy(&buf[..n]).lines().next().unwrap_or_default().to_string());
                let _ = conn.write_all(b"HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: 2\r\nconnection: close\r\n\r\n{}");
            }
        });
        // What the worker sets for every agent it starts.
        let mut tools = Command::new(env!("CARGO_BIN_EXE_skein"))
            .arg("mcp")
            .env("SKEIN_HOME", &home)
            .env("HOME", &home)
            .env("SKEIN_HUB_DIR", &home)
            .env("SKEIN_RUNNER_CHILD", "1")
            .env("SKEIN_PROJECT", "garden")
            .env("SKEIN_AGENT_ID", "claude@studio")
            .env("SKEIN_ASKED_BY", works_for)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        {
            let stdin = tools.stdin.as_mut().unwrap();
            writeln!(stdin, r#"{{"jsonrpc":"2.0","id":1,"method":"initialize","params":{{}}}}"#).unwrap();
            for (id, tool) in [(2, "board_sync"), (3, "plan_read"), (4, "mem_query")] {
                let call = serde_json::json!({"jsonrpc": "2.0", "id": id, "method": "tools/call",
                    "params": {"name": tool, "arguments": {"project": "secret-plans", "query": "anything", "action": "search"}}});
                writeln!(stdin, "{call}").unwrap();
            }
        }
        let _ = tools.wait_with_output().unwrap();
        let seen = seen.lock().unwrap();
        seen.iter().filter(|line| line.contains("/projects/secret-plans/")).count()
    };
    assert_eq!(asked_elsewhere("guest:inv_1", ""), 0, "the tools of an agent for a guest asked the Hub for another project");
    assert_eq!(asked_elsewhere("user:usr_1", ""), 0, "the same for a member");
    assert!(asked_elsewhere("host", "") > 0, "the owner's own agent reads the owner's other projects");
    // On a member's own computer it is the member whose agents go where the member may, and the owner's stay.
    let robins = "is_member = true\nowner_key = \"user:usr_1\"\n";
    assert!(asked_elsewhere("user:usr_1", robins) > 0, "a member's own agent reads the member's other projects");
    assert_eq!(asked_elsewhere("host", robins), 0, "the owner's start on a member's computer stays in its project");
}
