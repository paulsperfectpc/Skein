//! With what a worker starts an agent, for the person at the computer and for everybody else. A script stands in for
//! `claude` and a few lines for the Hub.
#![cfg(unix)]

use skein_core::security::{generate_wake_key, sign_wake_frame};
use skein_core::test_dir::TestDir;
use skein_core::types::WakeRequest;
use std::io::{Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::process::{Command, Stdio};

const RUNNER: &str = "runner-0001";
/// The Hub signs when the worker asks, so in seconds a little after the worker began to run.
const AT_CHECK_IN: i64 = 5;

/// How the script that stands in for `claude` was started.
struct Started {
    args: Vec<String>,
    env: String,
    /// What the worker wrote for `claude` to read.
    settings: String,
}

/// One start for `claude` in the project `garden`, changed by `change`, goes through the worker.
fn started_with(label: &str, client_toml: &str, worker_env: &[(&str, &str)], signed: i64, change: impl FnOnce(&mut WakeRequest)) -> Started {
    let tmp = TestDir::new(label);
    let (home, proj, bin) = (tmp.join("home"), tmp.join("proj"), tmp.join("bin"));
    for d in [&home, &proj, &bin, &tmp.join("data")] {
        std::fs::create_dir_all(d).unwrap();
    }
    let log = |name: &str| tmp.join(name).display().to_string();
    let stub = bin.join("claude");
    std::fs::write(&stub, format!("#!/bin/sh\nfor a in \"$@\"; do echo \"$a\" >> \"{}\"; done\nenv > \"{}\"\nread -r line || true\necho ok\n", log("args"), log("env"))).unwrap();
    std::fs::set_permissions(&stub, std::fs::Permissions::from_mode(0o755)).unwrap();

    let mut wake = WakeRequest {
        id: "wake_1".into(),
        project: "garden".into(),
        sprint: "s1".into(),
        target_agent: "claude".into(),
        target_agent_id: "claude@studio".into(),
        runner_id: RUNNER.into(),
        requested_by: "Alex".into(),
        prompt: "what is in this folder?".into(),
        resume_session_id: String::new(),
        fork_session: false,
        conversation_id: "conv_1".into(),
        owner_key: "host".into(),
        handoff_context: String::new(),
        model: String::new(),
        effort: String::new(),
        status: "queued".into(),
        result_note: String::new(),
        created_at: String::new(),
        updated_at: String::new(),
    };
    change(&mut wake);
    let key = generate_wake_key();
    let frame = sign_wake_frame(&key, &wake, RUNNER, chrono::Utc::now().timestamp() + signed).unwrap();
    let beat = serde_json::json!({ "pending_wakes": [frame] }).to_string();

    let hub = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", hub.local_addr().unwrap());
    std::thread::spawn(move || {
        for conn in hub.incoming() {
            let Ok(mut conn) = conn else { continue };
            let (mut req, mut buf) = (Vec::new(), [0u8; 4096]);
            let wanted = |req: &[u8]| {
                let text = String::from_utf8_lossy(req).to_ascii_lowercase();
                let head = text.find("\r\n\r\n")?;
                let len = text[..head].lines().find_map(|l| l.strip_prefix("content-length:")?.trim().parse::<usize>().ok()).unwrap_or(0);
                Some(head + 4 + len)
            };
            while wanted(&req).is_none_or(|n| req.len() < n) {
                match conn.read(&mut buf) {
                    Ok(n) if n > 0 => req.extend_from_slice(&buf[..n]),
                    _ => break,
                }
            }
            let body = if String::from_utf8_lossy(&req).starts_with("POST /api/v1/runners/heartbeat") { beat.as_str() } else { "{}" };
            let _ = write!(conn, "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}", body.len());
        }
    });

    std::fs::write(home.join("client.toml"), format!("hub_url = \"{base}\"\napi_key = \"skn_test\"\ndevice_fp = \"aaaaaaaaaa11\"\ncomputer_name = \"Studio\"\n{client_toml}")).unwrap();
    std::fs::write(home.join("runner.key"), &key).unwrap();
    let runner_toml = home.join("runner.toml");
    std::fs::write(
        &runner_toml,
        format!(
            "[runner]\nrunner_id = \"{RUNNER}\"\nname = \"Studio\"\nhub_url = \"{base}\"\nnats_url = \"\"\nwake_key_file = \"{}\"\n\
             allow_gui_notify = false\nwarm_idle_secs = 0\n\n[runner.projects.garden]\npath = \"{}\"\nallowed_agents = [\"claude\"]\ncan_edit = true\n",
            home.join("runner.key").display(),
            proj.display()
        ),
    )
    .unwrap();
    let done = Command::new(env!("CARGO_BIN_EXE_skein"))
        .args(["runner", "start", "--once", "--config", &runner_toml.display().to_string()])
        .env_remove("SKEIN_HUB_DIR")
        .env_remove("SKEIN_API_KEY")
        .env_remove("SKEIN_WAKE_KEY")
        .env("SKEIN_HOME", &home)
        .env("HOME", &home)
        .env("SKEIN_DATA_DIR", tmp.join("data"))
        .env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
        .envs(worker_env.iter().copied())
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(done.status.success(), "the worker failed: {}{}", String::from_utf8_lossy(&done.stdout), String::from_utf8_lossy(&done.stderr));
    Started {
        args: std::fs::read_to_string(log("args")).unwrap_or_default().lines().map(str::to_string).collect(),
        env: std::fs::read_to_string(log("env")).unwrap_or_default(),
        settings: std::fs::read_to_string(home.join("claude-for-others.json")).unwrap_or_default(),
    }
}

fn allows_changes(s: &Started) -> bool {
    s.args.iter().any(|a| a == "acceptEdits")
}

/// In this project the person at the computer allowed changes. That counts for their own words only.
#[test]
fn only_the_person_at_the_computer_lets_agents_change_files() {
    let asked_by = |who: &str, client: &str| {
        let started = started_with("start_who", client, &[], AT_CHECK_IN, |w| w.owner_key = who.into());
        assert!(!started.args.is_empty(), "it was started");
        (allows_changes(&started), ["--restricted", "--tools=Read,Glob,Grep", "--strict-mcp-config"].iter().all(|a| started.args.iter().any(|b| a == b)))
    };
    assert_eq!(asked_by("host", ""), (true, false));
    // A friend's words never meet what the owner allowed for themselves in their own Claude settings.
    assert_eq!(asked_by("user:usr_robin", ""), (false, true));
    assert_eq!(asked_by("", ""), (false, true), "who does not say so is not the owner");
    // Claude takes only the last settings it is given, and ours have the hooks in them.
    let started = started_with("start_hooks", "", &[], AT_CHECK_IN, |w| w.owner_key = "user:usr_robin".into());
    let settings: Vec<_> = started.args.iter().filter(|a| a.starts_with("--settings")).collect();
    assert_eq!(settings.len(), 1, "{:?}", started.args);
    let settings = started.settings.as_str();
    assert!(settings.contains("hook session-start") && settings.contains("showThinkingSummaries") && !settings.contains("permissions"), "{settings}");

    // On a guest's computer it is the guest, and not the Hub's owner.
    let robins = "is_member = true\nowner_key = \"user:usr_robin\"\n";
    assert_eq!(asked_by("user:usr_robin", robins), (true, false));
    assert_eq!(asked_by("host", robins), (false, true));
    assert_eq!(asked_by("host", "is_member = true\n"), (false, true), "connected before the Hub said who it belongs to");
}

/// The owner of the computer chose a model and an effort in the Hub. Only words the worker knows become options.
#[test]
fn an_agent_starts_with_the_model_its_owner_chose_and_with_nothing_else_the_hub_says() {
    let pair = |started: &Started, option: &str| {
        let at = started.args.iter().position(|a| a == option)?;
        started.args.get(at + 1).cloned()
    };
    let chosen = started_with("start_model", "", &[], AT_CHECK_IN, |w| (w.model, w.effort) = ("haiku".into(), "low".into()));
    assert_eq!((pair(&chosen, "--model"), pair(&chosen, "--effort")), (Some("haiku".into()), Some("low".into())), "{:?}", chosen.args);
    let none = started_with("start_no_model", "", &[], AT_CHECK_IN, |_| {});
    assert!(!none.args.is_empty() && pair(&none, "--model").is_none() && pair(&none, "--effort").is_none(), "{:?}", none.args);
    let made_up = started_with("start_bad_model", "", &[], AT_CHECK_IN, |w| {
        (w.model, w.effort) = ("opus --dangerously-skip-permissions".into(), "high\n--add-dir=/".into())
    });
    assert!(!made_up.args.is_empty(), "it still starts, as the program decides itself");
    assert!(!made_up.args.iter().any(|a| a.contains("dangerously") || a.contains("add-dir") || a == "--model" || a == "--effort"), "{:?}", made_up.args);
}

#[test]
fn an_agent_gets_an_id_to_go_on_with_and_no_keys_of_the_worker() {
    let env = [("SKEIN_NATS_TOKEN", "skn_nats_for_the_worker_only")];
    let started = started_with("start_env", "", &env, AT_CHECK_IN, |w| w.resume_session_id = "-not-an-id".into());
    assert!(!started.args.iter().any(|a| a == "-not-an-id" || a == "--resume"), "{:?}", started.args);
    assert!(started.env.contains("SKEIN_ASKED_BY=host"), "{}", started.env);
    assert!(!started.env.contains("SKEIN_NATS_TOKEN") && !started.env.contains("SKEIN_WAKE_KEY="), "{}", started.env);
}

/// Somebody recorded a signed start and plays it back after the worker was started anew.
#[test]
fn what_was_signed_before_the_worker_ran_starts_nothing() {
    assert!(started_with("start_old", "", &[], -5, |_| {}).args.is_empty());
}
