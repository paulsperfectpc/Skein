//! A computer of the owner writes the memory notes: the real worker, a real Hub, and a stand-in for `claude`.
#![cfg(unix)]

use serde_json::{json, Value};
use skein_core::config::SkeinConfig;
use skein_core::test_dir::TestDir;
use skein_hub::start_hub;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

fn skein(home: &Path, bin: &Path, args: &[&str]) -> tokio::process::Command {
    let mut cmd = tokio::process::Command::new(env!("CARGO_BIN_EXE_skein"));
    cmd.args(args)
        .env("SKEIN_HOME", home)
        // Not the Ollama of the machine that runs this test.
        .env("SKEIN_OLLAMA_URL", "http://127.0.0.1:1")
        .env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    cmd
}

async fn run(home: &Path, bin: &Path, args: &[&str]) -> (bool, String) {
    let out = skein(home, bin, args).output().await.unwrap();
    (out.status.success(), String::from_utf8_lossy(&[out.stdout, out.stderr].concat()).into_owned())
}

#[tokio::test(flavor = "multi_thread")]
async fn the_worker_lets_claude_write_a_note_without_tools_or_files() {
    let dir = TestDir::new("note");
    let (home, bin, tmp) = (dir.join("home"), dir.join("bin"), dir.join("tmp"));
    for d in [&home, &bin, &tmp] {
        std::fs::create_dir_all(d).unwrap();
    }
    let mut cfg = SkeinConfig::default();
    cfg.hub.http_addr = "127.0.0.1:0".into();
    cfg.hub.nats_url = "nats://127.0.0.1:1".into();
    cfg.hub.manage_local_nats = false;
    cfg.hub.data_dir = dir.join("hub").display().to_string();
    cfg.scratch.dir = Some(dir.join("scratch").display().to_string());
    cfg.memory.provider = "deterministic".into();
    let hub = start_hub(cfg).await.unwrap();
    let url = format!("http://{}", hub.addr);
    let owner = hub.state.db.create_owner_and_backup_users("Alex", "x", "x").unwrap();

    // It writes down how it was called, and reports to Skein like the real one would through its hooks.
    let claude = bin.join("claude");
    let script = format!(
        "#!/bin/sh\n[ \"$1\" = --version ] && exit 0\nprintf '%s\\n' \"$@\" > {d}/args\npwd > {d}/pwd\nls -A > {d}/files\ncat > {d}/stdin\n\
         echo '{{\"session_id\":\"s\",\"prompt\":\"loop\"}}' | {skein} hook user-prompt --project garden\ncat {d}/answer\n",
        d = dir.display(),
        skein = env!("CARGO_BIN_EXE_skein")
    );
    std::fs::write(&claude, script).unwrap();
    std::fs::set_permissions(&claude, std::fs::Permissions::from_mode(0o755)).unwrap();
    let answers = |note: &str, failed: bool| {
        let answer = json!({"type": "result", "is_error": failed, "result": note});
        std::fs::write(dir.join("answer"), answer.to_string()).unwrap();
    };

    let (code, _) = hub.state.db.create_computer_code(&owner.id, 600, "").unwrap();
    let config = home.join("other").join("runner.toml");
    let config = config.to_str().unwrap();
    let (ok, out) = run(&home, &bin, &["login", &url, &code, "--name", "Laptop", "--runner-config", config, "--memory"]).await;
    assert!(ok && out.contains("`claude haiku` is ready"), "{out}");
    let woken = skein(&home, &bin, &["runner", "memory", "off", "--config", config]).env("SKEIN_RUNNER_CHILD", "1").output().await.unwrap();
    assert!(!woken.status.success(), "a woken agent may not change it");

    let http = reqwest::Client::new();
    let key = hub.state.admin_key.clone();
    // A Mac has another name in every network. After a restart there it is still the same computer.
    let mut worker = skein(&home, &bin, &["runner", "start", "--config", config])
        .env("TMPDIR", &tmp)
        .env("HOSTNAME", "somewhere-else")
        .spawn()
        .unwrap();
    let ready = || async {
        let list: Value = http.get(format!("{url}/api/v1/memory/computers")).header("X-Skein-Key", &key).send().await.unwrap().json().await.unwrap();
        list["computers"].as_array().unwrap().first().cloned()
    };
    let mut computer = None;
    for _ in 0..60 {
        computer = ready().await;
        if computer.is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    let computer = computer.expect("the worker asks the Hub for texts");
    assert_eq!((&computer["name"], &computer["model"]), (&json!("Laptop"), &json!("claude haiku")));

    let test = || async {
        let body = json!({"provider": "computer", "computer": computer["runner_id"]});
        let call = http.post(format!("{url}/api/v1/memory/test")).header("X-Skein-Key", &key).json(&body).send();
        call.await.unwrap().json::<Value>().await.unwrap()
    };
    answers(r#"{"title":"Fixed the login","narrative":"Done.","request":"r","completed":"c"}"#, false);
    let good = test().await;
    assert!(good["ok"] == true && good["model"] == "claude haiku", "{good}");
    answers("Not logged in. Please run /login", true);
    let bad = test().await;
    assert!(bad["ok"] == false && bad.to_string().contains("Laptop: Claude Code: Not logged in"), "{bad}");

    let read = |f: &str| std::fs::read_to_string(dir.join(f)).unwrap();
    let args = read("args");
    assert!(args.contains("--tools\n\n") && args.contains("--strict-mcp-config") && args.contains("--no-session-persistence"), "{args}");
    let text = read("stdin");
    assert!(text.len() > 200 && !args.contains(text.lines().next().unwrap()), "the text is only on standard input");
    assert!(read("pwd").contains("skein-note-") && read("files").is_empty(), "an empty folder of its own");
    assert_eq!(std::fs::read_dir(&tmp).unwrap().count(), 0, "and it is gone afterwards");
    assert!(hub.state.db.list_prompts("garden", None, 10).unwrap().is_empty(), "a note about a note");

    let computers = hub.state.db.list_computers(None).unwrap();
    assert!(computers.len() == 1 && computers[0].online, "{computers:?}");

    // Switched off, it stops without a restart.
    let (ok, out) = run(&home, &bin, &["runner", "memory", "off", "--config", config]).await;
    assert!(ok, "{out}");
    assert!(run(&home, &bin, &["runner", "memory", "--config", config]).await.1.contains("writes no memory notes"));
    let _ = worker.start_kill();
    let out = worker.wait_with_output().await.unwrap();
    let said = String::from_utf8_lossy(&[out.stdout, out.stderr].concat()).into_owned();
    assert!(said.contains("claude haiku") && !said.contains("Fixed the login"), "{said}");
}
