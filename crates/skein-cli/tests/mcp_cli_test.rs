use serde_json::Value;
use std::io::Write;
use std::process::{Command, Stdio};

#[test]
fn skein_cli_mcp_lists_all_7_frozen_tools_and_statusline_exits_fast() {
    let bin = env!("CARGO_BIN_EXE_skein");

    // 1. CLI help sanity
    let help = Command::new(bin).arg("--help").output().unwrap();
    assert!(help.status.success());
    let help_txt = String::from_utf8_lossy(&help.stdout);
    assert!(help_txt.contains("Interwoven agent context"));

    // 2. MCP stdio initialize + tools/list
    let mut child = Command::new(bin)
        .arg("mcp")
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
        .env("SKEIN_HOME", std::env::temp_dir().join("skein_sl_test"))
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
