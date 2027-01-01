//! `skein uninstall` on a throwaway computer: a home folder with AI tools in it, Skein's own folder with a Hub living
//! in it, and a few lines that stand in for the Hub the computer is signed in to.
#![cfg(unix)]

use skein_core::test_dir::TestDir;
use std::io::{Read, Write};
use std::process::{Command, Output, Stdio};
use std::sync::{Arc, Mutex};

struct Computer {
    tmp: TestDir,
    /// The first line of every call the Hub got.
    calls: Arc<Mutex<Vec<String>>>,
}

impl Computer {
    fn new(label: &str) -> Self {
        let tmp = TestDir::new(label);
        let (home, skein) = (tmp.join("home"), tmp.join("skein"));
        for dir in [home.join(".claude"), skein.join("spool"), skein.join("hub"), skein.join("doing")] {
            std::fs::create_dir_all(dir).unwrap();
        }
        let calls = Arc::new(Mutex::new(Vec::new()));
        let hub = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", hub.local_addr().unwrap());
        let heard = calls.clone();
        std::thread::spawn(move || {
            for conn in hub.incoming() {
                let Ok(mut conn) = conn else { continue };
                let mut buf = [0u8; 2048];
                let n = conn.read(&mut buf).unwrap_or(0);
                heard.lock().unwrap().push(String::from_utf8_lossy(&buf[..n]).lines().next().unwrap_or_default().to_string());
                let _ = write!(conn, "HTTP/1.1 204 No Content\r\nconnection: close\r\n\r\n");
            }
        });
        // What `skein install` and `skein setup` leave behind, next to what the person had before.
        let mine = r#"{"matcher": "Bash", "hooks": [{"type": "command", "command": "my-check.sh"}]}"#;
        let ours = r#"{"hooks": [{"type": "command", "command": "/opt/skein hook stop --runtime claude-code"}]}"#;
        std::fs::write(home.join(".claude/settings.json"), format!(r#"{{"model": "opus", "hooks": {{"Stop": [{mine}, {ours}]}}}}"#)).unwrap();
        std::fs::write(home.join(".claude.json"), r#"{"mcpServers": {"github": {"command": "gh-mcp"}, "skein": {"command": "/opt/skein", "args": ["mcp"]}}}"#).unwrap();
        std::fs::write(skein.join("client.toml"), format!("hub_url = \"{base}\"\napi_key = \"skn_test\"\ndevice_fp = \"aaaaaaaaaa11\"\ncomputer_name = \"Studio\"\n")).unwrap();
        std::fs::write(skein.join("runner.toml"), "[runner]\nrunner_id = \"runner-0001\"\nname = \"Studio\"\n").unwrap();
        for note in ["one.json", "two.json"] {
            std::fs::write(skein.join("spool").join(note), "{}").unwrap();
        }
        // A Hub lives in the same folder, and the person keeps a note of their own there.
        std::fs::write(skein.join("hub/skein.sqlite3"), "the Hub's database").unwrap();
        std::fs::write(skein.join("notes.txt"), "mine").unwrap();
        Computer { tmp, calls }
    }

    fn uninstall(&self, args: &[&str], env: &[(&str, &str)]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_skein"))
            .arg("uninstall")
            .args(args)
            .env_remove("SKEIN_HUB_DIR")
            .env_remove("SKEIN_API_KEY")
            .env_remove("SKEIN_WAKE_ID")
            .env_remove("SKEIN_RUNNER_CHILD")
            .env("HOME", self.tmp.join("home"))
            .env("SKEIN_HOME", self.tmp.join("skein"))
            .env("SKEIN_DATA_DIR", self.tmp.join("skein/hub"))
            .envs(env.iter().copied())
            .stdin(Stdio::null())
            .output()
            .unwrap()
    }

    fn has(&self, file: &str) -> bool {
        self.tmp.join(file).exists()
    }

    fn read(&self, file: &str) -> String {
        std::fs::read_to_string(self.tmp.join(file)).unwrap_or_default()
    }
}

fn said(out: &Output) -> String {
    format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr))
}

#[test]
fn it_says_first_asks_and_keeps_data_and_a_hub_unless_told() {
    let pc = Computer::new("uninstall_cli");
    let before = pc.read("home/.claude/settings.json");

    // Looking only.
    let looked = pc.uninstall(&["--dry-run"], &[]);
    let text = said(&looked);
    assert!(looked.status.success(), "{text}");
    for part in [".claude/settings.json", ".claude.json", "its key stops working", "2 memory events that were", "A Hub lives on this computer", "never deletes a Hub", "Nothing was changed"] {
        assert!(text.contains(part), "the list does not say `{part}`: {text}");
    }
    assert_eq!(pc.read("home/.claude/settings.json"), before);
    assert!(pc.calls.lock().unwrap().is_empty(), "and the Hub heard nothing");

    // Nobody there to answer, and no --yes: nothing happens.
    let unanswered = pc.uninstall(&[], &[]);
    assert!(!unanswered.status.success() && said(&unanswered).contains("--yes"), "{}", said(&unanswered));
    // An agent that Skein started cannot take Skein away.
    let agent = pc.uninstall(&["--yes"], &[("SKEIN_RUNNER_CHILD", "1")]);
    assert!(!agent.status.success(), "{}", said(&agent));
    assert_eq!(pc.read("home/.claude/settings.json"), before);
    assert!(pc.calls.lock().unwrap().is_empty());

    // For real. The tools lose Skein's entries and keep the person's own. The data stays.
    let done = pc.uninstall(&["--yes"], &[]);
    assert!(done.status.success(), "{}", said(&done));
    let settings = pc.read("home/.claude/settings.json");
    assert!(settings.contains("my-check.sh") && settings.contains("opus") && !settings.contains("skein"), "{settings}");
    let servers = pc.read("home/.claude.json");
    assert!(servers.contains("github") && !servers.contains("skein"), "{servers}");
    assert_eq!(pc.calls.lock().unwrap().as_slice(), ["DELETE /api/v1/computers/me HTTP/1.1"], "signed out at the Hub, once");
    assert!(pc.has("skein/client.toml") && pc.has("skein/spool/one.json"), "kept, because nobody said to delete it: {}", said(&done));

    // With the data: Skein's own files go. The Hub, and what the person put there, stay.
    let all = pc.uninstall(&["--yes", "--delete-data"], &[]);
    assert!(all.status.success(), "{}", said(&all));
    assert!(!pc.has("skein/client.toml") && !pc.has("skein/runner.toml") && !pc.has("skein/spool") && !pc.has("skein/doing"), "{}", said(&all));
    assert_eq!(pc.read("skein/hub/skein.sqlite3"), "the Hub's database");
    assert_eq!(pc.read("skein/notes.txt"), "mine");
    // A build from source, like this test's, stays where it is.
    assert!(std::path::Path::new(env!("CARGO_BIN_EXE_skein")).exists());
}
