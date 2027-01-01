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

/// Whether the tool that started this program is still there. Tools end a hook's shell, not always the hook.
fn parent_is_there() -> bool {
    #[cfg(unix)]
    {
        extern "C" {
            fn getppid() -> i32;
        }
        // SAFETY: takes nothing and only reads the id of the parent process.
        unsafe { getppid() != 1 }
    }
    // shortcut: on Windows a listener whose tool crashed stays until the Hub is gone or `skein listen off`, ask the
    // system for the parent process when that shows up.
    #[cfg(not(unix))]
    true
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

/// `who`: what every hook tells the Hub about this agent. Returns when this session should no longer be listened for.
/// Ends the program itself, with exit code 2, when a message arrived.
pub async fn run(client: &SkeinClient, hub: &Path, project: &str, session_id: &str, mut who: Value) -> Result<()> {
    let off = off_file(hub, project);
    let mark = mark_file(hub, session_id);
    if off.exists() || std::fs::create_dir_all(hub.join("listen")).is_err() {
        return Ok(());
    }
    let me = format!("{} {}", std::process::id(), uuid::Uuid::new_v4());
    std::fs::write(&mark, &me)?;
    // One listener for a session: the newest. It also ends with the session, and when the person turns it off.
    let wanted = || !off.exists() && parent_is_there() && std::fs::read_to_string(&mark).is_ok_and(|now| now == me);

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
    fn a_message_of_the_own_person_says_that_it_counts() {
        let own = json!({"sender": "Alex, your own person, checked by Skein", "text": "yes, go on", "from_your_person": true});
        let other = json!({"sender": "Codex", "text": "done"});
        let text = wake_text("garden", &[own, other.clone()]);
        assert!(text.contains("[Skein chat from Alex, your own person, checked by Skein] yes, go on\n[Skein chat from Codex] done\n"), "{text}");
        assert!(text.contains("counts like one typed here"));
        assert!(!wake_text("garden", &[other]).contains("counts like"));
    }
}
