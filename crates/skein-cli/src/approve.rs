//! `skein hook permission-request`: Claude Code is about to ask whether it may use a tool. The question also goes to
//! the chat, where the person whose computer this is can answer it with one click.
//!
//! In an open session the question stays on screen in the app as well, and whoever answers first counts. An agent that
//! Skein started has no window: without an answer in the chat it is a no, as it was before.

use crate::client::{asked_by, wake_env, SkeinClient};
use anyhow::Result;
use serde_json::{json, Value};
use std::path::Path;
use std::time::Duration;

/// Somebody at the keyboard answers within seconds. Only a question that is still open after this goes to the chat.
const AT_THE_KEYBOARD: Duration = Duration::from_secs(8);

/// Every other hook of a session touches this file, so this one sees that the session went on without it.
pub fn seen_file(hub: &Path, session_id: &str) -> std::path::PathBuf {
    hub.join("listen").join(format!("{}.seen", &skein_core::security::sha256_hex(session_id.as_bytes())[..24]))
}

pub fn note_seen(hub: &Path, session_id: &str) {
    let file = seen_file(hub, session_id);
    let _ = std::fs::create_dir_all(hub.join("listen")).and_then(|()| std::fs::write(file, ""));
}

/// What the card shows: the exact command or file, never the content that is written.
pub fn detail_of(tool: &str, input: &Value) -> String {
    let text = |key: &str| input.get(key).and_then(|v| v.as_str()).map(str::to_string);
    let all = text("command")
        .or_else(|| text("file_path"))
        .or_else(|| text("notebook_path"))
        .or_else(|| text("url"))
        .unwrap_or_else(|| if input.is_null() { tool.to_string() } else { input.to_string() });
    // The Hub takes 4,000 characters. Nobody should allow what the card does not show, so it says it first.
    let more = all.chars().count().saturating_sub(4000);
    if more == 0 {
        return all;
    }
    let shown: String = all.chars().take(3800).collect();
    format!("TOO LONG TO SHOW: {} more characters are missing at the end.\n{shown}", more + 200)
}

fn decision(allow: bool, why: &str) -> Value {
    let decision = if allow { json!({"behavior": "allow"}) } else { json!({"behavior": "deny", "message": why}) };
    json!({"hookSpecificOutput": {"hookEventName": "PermissionRequest", "decision": decision}})
}

/// Whether a click in the chat may count for this agent that Skein started. It never opens more than the owner of the
/// computer set here: the person it belongs to asked, and agents may change files in this project.
fn may_ask_when_started(client: &SkeinClient, hub: &Path, project: &str) -> bool {
    client.cfg.belongs_to() == asked_by().as_deref()
        && crate::runner::load_runner_config(&hub.join("runner.toml")).is_ok_and(|c| c.projects.get(project).is_some_and(|p| p.can_edit))
}

/// Prints the answer for Claude Code, or nothing: then Claude Code does what it would do without Skein.
pub async fn run(client: &SkeinClient, hub: &Path, project: &str, session_id: &str, mut who: Value, raw: &Value) -> Result<()> {
    // Without the tool and what it wants to do, a card would ask for a yes to something nobody can see.
    let Some(tool) = raw["tool_name"].as_str().filter(|t| !t.is_empty()) else {
        return Ok(());
    };
    let started = wake_env("SKEIN_RUNNER_CHILD").is_some();
    if started && !may_ask_when_started(client, hub, project) {
        return Ok(());
    }
    let seen = seen_file(hub, session_id);
    let went_on = {
        let before = std::fs::metadata(&seen).and_then(|m| m.modified()).ok();
        move || std::fs::metadata(&seen).and_then(|m| m.modified()).ok() != before
    };
    if !started {
        tokio::time::sleep(AT_THE_KEYBOARD).await;
        if went_on() {
            return Ok(());
        }
    }
    who["tool"] = json!(tool);
    who["detail"] = json!(detail_of(tool, &raw["tool_input"]));
    who["started"] = json!(started);
    let patient = SkeinClient {
        cfg: client.cfg.clone(),
        http: reqwest::Client::builder()
            .user_agent(crate::client::USER_AGENT)
            .connect_timeout(Duration::from_secs(5))
            .timeout(Duration::from_secs(45))
            .build()
            .unwrap_or_default(),
    };
    let base = format!("/api/v1/projects/{project}/approvals");
    // A Hub from before 3.2, or one that cannot be reached: nothing changes for the agent.
    let Ok((status, asked)) = patient.post_json_with_status(&base, &who).await else {
        return Ok(());
    };
    let Some(id) = asked["id"].as_str().filter(|_| status.is_success()) else {
        return Ok(());
    };
    // Until its next step, which says "working" again.
    crate::service::note_doing(who["agent_runtime"].as_str().unwrap_or_default(), project, &client.cfg.hub_url, Some("needs your OK"));
    loop {
        let status = match patient.get_json(&format!("{base}/{id}?wait=30")).await {
            Ok(answer) => answer["status"].as_str().unwrap_or("closed").to_string(),
            Err(_) => {
                tokio::time::sleep(Duration::from_secs(5)).await;
                "pending".to_string()
            }
        };
        match status.as_str() {
            "allowed" => println!("{}", decision(true, "")),
            "denied" => println!("{}", decision(false, "Your person answered in the Skein chat: not allowed. Do not try it another way.")),
            "expired" if started => println!("{}", decision(false, "Nobody answered in the Skein chat in time. Say in the chat what you need, and go on with what works without it.")),
            // Answered in the app itself, or still open while the session went on.
            "pending" if !started && went_on() => {}
            "pending" => continue,
            _ => {}
        }
        return Ok(());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_card_shows_the_command_or_the_file_and_never_what_is_written() {
        assert_eq!(detail_of("Bash", &json!({"command": "rm -rf build", "description": "clean"})), "rm -rf build");
        assert_eq!(detail_of("Write", &json!({"file_path": "/p/notes.md", "content": "a secret plan"})), "/p/notes.md");
        assert_eq!(detail_of("mcp__db__query", &json!({"sql": "select 1"})), r#"{"sql":"select 1"}"#);
        let long = detail_of("Bash", &json!({"command": format!("{}; rm -rf ~", "a".repeat(5000))}));
        assert!(long.starts_with("TOO LONG TO SHOW: 1210 more characters") && long.chars().count() <= 4000, "{long}");
        assert_eq!(decision(true, "")["hookSpecificOutput"]["decision"], json!({"behavior": "allow"}));
        assert_eq!(decision(false, "no")["hookSpecificOutput"]["decision"], json!({"behavior": "deny", "message": "no"}));
    }
}
