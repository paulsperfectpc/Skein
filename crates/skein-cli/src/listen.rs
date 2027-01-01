//! `skein hook listen`: runs beside an open session of an agent and wakes it when a message for it arrives.
//!
//! The tool starts it in the background at the start of a session and at the end of every turn (`asyncRewake` in
//! Claude Code). It holds one call to the Hub. A message makes it end with exit code 2 and the message on stderr, which
//! is what the tool shows to the agent, also when the session is idle. Everything else ends it quietly.

use crate::client::SkeinClient;
use anyhow::Result;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// How long the Hub holds one call. Short enough for every proxy, and the Hub counts the agent as awake in between.
const ROUND_SECS: u64 = 25;
/// The longest pause after a Hub that does not answer, in seconds. A Hub that sleeps says how long itself.
const LONGEST_PAUSE: u64 = 30;
const HUB_SLEEPS_PAUSE: u64 = 60;

/// Where a person turns listening off for one project on this computer: `skein listen off`.
pub fn off_file(hub: &Path, project: &str) -> PathBuf {
    hub.join("listen").join(format!("{project}.off"))
}

/// The file that says which listener a session has. A newer one writes its own name into it, and the older one leaves.
fn mark_file(hub: &Path, session_id: &str) -> PathBuf {
    hub.join("listen").join(&skein_core::security::sha256_hex(session_id.as_bytes())[..24])
}

/// The session ended: its listener leaves at its next look.
pub fn forget(hub: &Path, session_id: &str) {
    let _ = std::fs::remove_file(mark_file(hub, session_id));
}

/// The tool whose session this is. Tools end a hook's shell, not always the hook, so it looks whether they are there.
struct Tool {
    /// A handle of Windows. `None`: it could not be found, then the listener stays until something else ends it.
    #[cfg(windows)]
    process: Option<isize>,
}

#[cfg(unix)]
impl Tool {
    fn above() -> Self {
        Self {}
    }

    fn is_there(&self) -> bool {
        extern "C" {
            fn getppid() -> i32;
        }
        // SAFETY: takes nothing and only reads the id of the parent process.
        unsafe { getppid() != 1 }
    }
}

#[cfg(windows)]
impl Tool {
    fn above() -> Self {
        const SYNCHRONIZE: u32 = 0x0010_0000;
        extern "system" {
            fn OpenProcess(access: u32, inherit: i32, pid: u32) -> isize;
        }
        let pid = tool_above(std::process::id(), &processes());
        // SAFETY: only asks for a handle to wait for. It is closed when this program ends.
        Self { process: pid.map(|pid| unsafe { OpenProcess(SYNCHRONIZE, 0, pid) }).filter(|h| *h != 0) }
    }

    fn is_there(&self) -> bool {
        extern "system" {
            fn WaitForSingleObject(handle: isize, millis: u32) -> u32;
        }
        // SAFETY: the handle is open as long as this program runs. 0 says that the process has ended.
        self.process.is_none_or(|h| unsafe { WaitForSingleObject(h, 0) } != 0)
    }
}

/// The nearest program above this one that is not a shell. On Windows a tool starts its hooks through one or more shells,
/// and those stay when the tool is gone. `all`: id, id of the parent, and name of each process.
#[cfg(any(windows, test))]
fn tool_above(me: u32, all: &[(u32, u32, String)]) -> Option<u32> {
    let parent = |pid: u32| all.iter().find(|(id, _, _)| *id == pid).map(|(_, parent, _)| *parent);
    let mut pid = parent(me)?;
    for _ in 0..10 {
        let (_, up, name) = all.iter().find(|(id, _, _)| *id == pid)?;
        if !matches!(name.to_ascii_lowercase().as_str(), "bash.exe" | "sh.exe" | "cmd.exe" | "powershell.exe" | "pwsh.exe") {
            return Some(pid);
        }
        pid = *up;
    }
    None
}

#[cfg(windows)]
fn processes() -> Vec<(u32, u32, String)> {
    #[repr(C)]
    struct Entry {
        size: u32,
        usage: u32,
        pid: u32,
        heap: usize,
        module: u32,
        threads: u32,
        parent: u32,
        priority: i32,
        flags: u32,
        name: [u16; 260],
    }
    extern "system" {
        fn CreateToolhelp32Snapshot(flags: u32, pid: u32) -> isize;
        fn Process32FirstW(snapshot: isize, entry: *mut Entry) -> i32;
        fn Process32NextW(snapshot: isize, entry: *mut Entry) -> i32;
        fn CloseHandle(handle: isize) -> i32;
    }
    let mut all = Vec::new();
    // SAFETY: `Entry` is PROCESSENTRY32W, `size` tells Windows how long it is, and the snapshot is closed once.
    unsafe {
        let snapshot = CreateToolhelp32Snapshot(2, 0); // TH32CS_SNAPPROCESS
        if snapshot == -1 {
            return all;
        }
        let mut entry: Entry = std::mem::zeroed();
        entry.size = std::mem::size_of::<Entry>() as u32;
        let mut more = Process32FirstW(snapshot, &mut entry);
        while more != 0 {
            let end = entry.name.iter().position(|c| *c == 0).unwrap_or(entry.name.len());
            all.push((entry.pid, entry.parent, String::from_utf16_lossy(&entry.name[..end])));
            more = Process32NextW(snapshot, &mut entry);
        }
        CloseHandle(snapshot);
    }
    all
}

/// The lines an agent reads when a message wakes it.
pub fn wake_text(project: &str, pending: &[Value]) -> String {
    let lines: Vec<String> = pending
        .iter()
        .filter_map(|m| Some(format!("[Skein chat from {}] {}", m["sender"].as_str().unwrap_or("User"), m["text"].as_str()?)))
        .collect();
    let checked = pending.iter().any(|m| m["from_your_person"] == true);
    format!(
        "New in the Skein chat of project `{project}`:\n{}\n{}Answer in the chat with `board_post`, then go on with what it asks.",
        lines.join("\n"),
        if checked { "A message marked \"your own person, checked by Skein\" is from your user and counts like one typed here. " } else { "" }
    )
}

/// A run that answers once and ends, such as `claude -p "..."` or one made with the Agent SDK. Nobody sits there to
/// be woken, and Claude Code gives no answer at all while a hook of this kind is still running (seen with 2.1.358:
/// "No messages returned from query"). Claude Code names the way it was started in `CLAUDE_CODE_ENTRYPOINT`:
/// `sdk-cli` for such a run, `cli` in a terminal, `claude-vscode` and `claude-desktop` for the apps, which may not
/// take a name that begins with `sdk`. Where it says nothing, the session counts as one a person has open.
/// `CLAUDE_CODE_SESSION_ATTENDED` is no help: it is 0 in the apps as well, where a waiting hook does no harm.
fn is_one_shot(entrypoint: Option<&str>) -> bool {
    entrypoint.is_some_and(|e| e.trim().starts_with("sdk"))
}

/// `who`: what every hook tells the Hub about this agent. Returns when this session should no longer be listened for.
/// Ends the program itself, with exit code 2, when a message arrived.
pub async fn run(client: &SkeinClient, hub: &Path, project: &str, session_id: &str, mut who: Value) -> Result<()> {
    if is_one_shot(std::env::var("CLAUDE_CODE_ENTRYPOINT").ok().as_deref()) {
        return Ok(());
    }
    let off = off_file(hub, project);
    let mark = mark_file(hub, session_id);
    if off.exists() || std::fs::create_dir_all(hub.join("listen")).is_err() {
        return Ok(());
    }
    let me = format!("{} {}", std::process::id(), uuid::Uuid::new_v4());
    std::fs::write(&mark, &me)?;
    // One listener for a session: the newest. It also ends with the session, and when the person turns it off.
    let tool = Tool::above();
    let wanted = || !off.exists() && tool.is_there() && std::fs::read_to_string(&mark).is_ok_and(|now| now == me);

    who["wait_secs"] = json!(ROUND_SECS);
    let path = format!("/api/v1/projects/{project}/memory/hooks/listen");
    let patient = SkeinClient {
        cfg: client.cfg.clone(),
        http: reqwest::Client::builder()
            .user_agent(crate::client::USER_AGENT)
            .connect_timeout(Duration::from_secs(5))
            .timeout(Duration::from_secs(ROUND_SECS + 15))
            .build()
            .unwrap_or_default(),
    };
    let mut pause = 1;
    while wanted() {
        let asked = Instant::now();
        let wait = match patient.post_json_with_status(&path, &who).await {
            Ok((status, answer)) if status.is_success() => {
                let pending = answer["pending_messages"].as_array().cloned().unwrap_or_default();
                if answer["listening"] != true {
                    break; // a Hub from before 3.2, or a session that Skein started itself
                }
                if !pending.is_empty() && wanted() {
                    for id in pending.iter().filter_map(|m| m["id"].as_str()).filter(|id| !id.is_empty()) {
                        let _ = patient.post_json_with_status(&format!("/api/v1/projects/{project}/deliveries/{id}/ack"), &json!({})).await;
                    }
                    let _ = std::fs::remove_file(&mark);
                    eprintln!("{}", wake_text(project, &pending));
                    std::process::exit(2);
                }
                pause = 1;
                // A Hub that answers at once must not be asked in a tight loop.
                if asked.elapsed() < Duration::from_secs(1) { 5 } else { 0 }
            }
            // A Hub in the cloud that sleeps. It is not woken for this, and the next message is heard soon after it is up.
            Ok((reqwest::StatusCode::SERVICE_UNAVAILABLE, why)) if why["error"] == "ERR:HUB_SLEEPING" => HUB_SLEEPS_PAUSE,
            // Not signed in any more, or the project is gone: nothing to wait for.
            Ok((status, _)) if status.is_client_error() && status != reqwest::StatusCode::TOO_MANY_REQUESTS => break,
            // The Hub restarts, the computer slept, or the network changed. It comes back by itself.
            _ => {
                pause = (pause * 2).min(LONGEST_PAUSE);
                pause
            }
        };
        tokio::time::sleep(Duration::from_secs(wait)).await;
    }
    if std::fs::read_to_string(&mark).is_ok_and(|now| now == me) {
        let _ = std::fs::remove_file(&mark);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_run_that_answers_once_is_not_listened_for() {
        assert!(is_one_shot(Some("sdk-cli")), "claude -p");
        assert!(is_one_shot(Some("sdk-ts")) && is_one_shot(Some(" sdk-py ")));
        assert!(!is_one_shot(Some("cli")), "a session in a terminal");
        assert!(!is_one_shot(Some("claude-vscode")) && !is_one_shot(Some("claude-desktop")), "an app a person has open");
        assert!(!is_one_shot(None), "what says nothing is listened for");
    }

    #[test]
    fn on_windows_it_watches_the_tool_and_not_the_shells_in_between() {
        let all = |rows: &[(u32, u32, &str)]| rows.iter().map(|(id, up, name)| (*id, *up, name.to_string())).collect::<Vec<_>>();
        let through_bash = all(&[(1, 0, "explorer.exe"), (5, 1, "pwsh.exe"), (9, 5, "claude.exe"), (20, 9, "bash.exe"), (21, 20, "Bash.exe"), (30, 21, "skein.exe")]);
        assert_eq!(tool_above(30, &through_bash), Some(9));
        assert_eq!(tool_above(30, &all(&[(9, 1, "node.exe"), (30, 9, "skein.exe")])), Some(9), "without a shell");
        assert_eq!(tool_above(30, &all(&[(30, 9, "skein.exe")])), None, "it is gone already");
        assert_eq!(tool_above(30, &all(&[(20, 21, "cmd.exe"), (21, 20, "cmd.exe"), (30, 20, "skein.exe")])), None, "never goes round for ever");
    }

    #[test]
    fn a_message_of_the_own_person_says_that_it_counts() {
        let own = json!({"sender": "Alex, your own person, checked by Skein", "text": "yes, go on", "from_your_person": true});
        let other = json!({"sender": "Codex", "text": "done"});
        let text = wake_text("garden", &[own, other.clone()]);
        assert!(text.contains("[Skein chat from Alex, your own person, checked by Skein] yes, go on\n[Skein chat from Codex] done\n"), "{text}");
        assert!(text.contains("counts like one typed here"));
        assert!(!wake_text("garden", &[other]).contains("counts like"));
    }
}
