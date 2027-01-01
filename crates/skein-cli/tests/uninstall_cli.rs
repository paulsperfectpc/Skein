//! `skein uninstall` on a throwaway computer: a home folder with AI tools in it, Skein's own folder with a Hub living
//! in it, and a few lines that stand in for the Hub the computer is signed in to.
//!
//! Skein's folder is never `<home>/.skein` here, on purpose. So this is "a second installation with a folder of its
//! own", whose worker and icon have names of their own, and a slip in a test can never reach the real ones.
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
        for dir in [home.join(".claude"), home.join(".cursor"), skein.join("spool"), skein.join("hub"), skein.join("doing")] {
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
        // What `skein install` and `skein setup` of this program leave behind, next to what the person had before,
        // and next to what their normal Skein (`/opt/skein`) put there.
        let this = env!("CARGO_BIN_EXE_skein");
        let mine = r#"{"matcher": "Bash", "hooks": [{"type": "command", "command": "my-check.sh"}]}"#;
        let hook = |program: &str| format!(r#"{{"hooks": [{{"type": "command", "command": "{program} hook stop --runtime claude-code"}}]}}"#);
        let settings = format!(
            r#"{{"model": "opus", "statusLine": {{"type": "command", "command": "/opt/skein statusline"}}, "hooks": {{"Stop": [{mine}, {}, {}]}}}}"#,
            hook("/opt/skein"),
            hook(this)
        );
        std::fs::write(home.join(".claude/settings.json"), settings).unwrap();
        std::fs::write(home.join(".claude.json"), format!(r#"{{"mcpServers": {{"github": {{"command": "gh-mcp"}}, "skein": {{"command": "{this}", "args": ["mcp"]}}}}}}"#)).unwrap();
        std::fs::write(home.join(".cursor/mcp.json"), r#"{"mcpServers": {"skein": {"command": "/opt/skein", "args": ["mcp"]}}}"#).unwrap();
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
    for part in [
        ".claude/settings.json",
        ".claude.json",
        "its key stops working",
        "2 memory events that were",
        "A Skein Server lives on this computer",
        "never deletes one",
        "Skein Server on this computer stops",
        "Only what starts this very program",
        "Nothing was changed",
    ] {
        assert!(text.contains(part), "the list does not say `{part}`: {text}");
    }
    assert!(!text.contains(".cursor"), "the normal Skein's entry is not this program's: {text}");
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

    // For real. The tools lose what starts this program. The person's own entries stay, and so does everything of
    // their normal Skein: its hook, its status line and its entry in another tool. The data stays.
    let done = pc.uninstall(&["--yes"], &[]);
    assert!(done.status.success(), "{}", said(&done));
    let settings = pc.read("home/.claude/settings.json");
    assert!(settings.contains("my-check.sh") && settings.contains("opus") && !settings.contains(env!("CARGO_BIN_EXE_skein")), "{settings}");
    assert!(settings.contains("/opt/skein hook stop") && settings.contains("/opt/skein statusline"), "{settings}");
    let servers = pc.read("home/.claude.json");
    assert!(servers.contains("github") && !servers.contains("skein"), "{servers}");
    assert!(pc.read("home/.cursor/mcp.json").contains("/opt/skein"));
    assert!(said(&done).contains("cannot start again until Skein is installed again"), "{}", said(&done));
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

/// After the sign-out the key is dead. So a step that fails must not end the command there, with the hooks and the
/// rest still in place: everything else goes, what failed is named, and the command ends with an error.
#[test]
fn a_step_that_fails_is_named_and_everything_else_still_goes() {
    let pc = Computer::new("uninstall_fails");
    // The icon's entry at login, in a shape that cannot be deleted as a file: a folder with something in it.
    let own = format!("-{}", &skein_core::security::sha256_hex(pc.tmp.join("skein").display().to_string().as_bytes())[..8]);
    let entry = if cfg!(target_os = "macos") {
        pc.tmp.join(format!("home/Library/LaunchAgents/dev.skein.tray{own}.plist"))
    } else {
        pc.tmp.join(format!("home/.config/autostart/skein-tray{own}.desktop"))
    };
    std::fs::create_dir_all(entry.join("in the way")).unwrap();

    let done = pc.uninstall(&["--yes"], &[("XDG_CONFIG_HOME", "")]);
    let text = said(&done);
    assert!(!done.status.success(), "it says that something is left: {text}");
    assert!(text.contains("except for this") && text.contains("the icon still starts at login"), "{text}");
    assert_eq!(pc.calls.lock().unwrap().len(), 1, "signed out at the Hub");
    assert!(!pc.read("home/.claude.json").contains("skein"), "and the AI tools were still cleaned up: {text}");
}
