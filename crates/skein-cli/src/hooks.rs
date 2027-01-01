use anyhow::Result;
use serde_json::{json, Value};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::time::Duration;

use skein_core::config::{hub_home_dir, ClientConfig};
use skein_core::guardrails::{redact_sensitive, tidy_event};

use crate::client::{asked_by, detect_project_slug_from_cwd, wake_env, SkeinClient};

/// Executes a non-blocking, claude-mem-compatible lifecycle hook (<5ms local path,
/// tight timeout, automatic offline disk spool + replay on reconnect, Antigravity protojson support,
/// and silent Git snapshot push on SessionStart/Stop).
pub async fn run_hook(
    event: &str,
    project_override: Option<&str>,
    runtime_override: Option<&str>,
    format_override: Option<&str>,
) -> Result<()> {
    let is_antigravity = format_override
        .map(|f| f.eq_ignore_ascii_case("antigravity"))
        .unwrap_or_else(|| {
            runtime_override
                .map(|r| r.to_ascii_lowercase().contains("antigravity"))
                .unwrap_or(false)
        });
    if crate::check::is_check_mode() {
        let _ = ClientConfig::load_from(&hub_home_dir());
        println!("{}", crate::check::CHECK_OK_LINE);
        return Ok(());
    }
    // This tool only writes a memory note. Reporting that would make the next note.
    if std::env::var_os(crate::memory_run::NOTE_ONLY).is_some() {
        if is_antigravity {
            println!("{{}}");
        }
        return Ok(());
    }

    // Read stdin JSON (Claude Code / Codex / Antigravity camelCase protojson) without hanging if empty
    let mut stdin_buf = String::new();
    if !atty_stdin() {
        let _ = io::stdin().read_to_string(&mut stdin_buf);
    }
    // PowerShell puts a mark in front of what it pipes.
    let raw: Value = serde_json::from_str(stdin_buf.trim_start_matches('\u{feff}').trim()).unwrap_or_else(|_| json!({}));

    let session = raw.get("session_id").or_else(|| raw.get("conversationId")).and_then(|v| v.as_str());
    let hub = crate::hubs::hub_dir_of_session(session, event.eq_ignore_ascii_case("session-end"));
    let client = &SkeinClient::from_config(ClientConfig::load_from(&hub));
    let payload_folder = hook_payload_folder(&raw);
    let folder = payload_folder
        .clone()
        .or_else(|| std::env::current_dir().ok())
        .unwrap_or_default();
    let opened = crate::hubs::open_project(&hub, &folder);
    // Hooks fire in every folder. What we type and do is not for somebody else's Hub, except in the
    // folders that were opened to it. Nor for any Hub once we signed out of the one this session began on.
    let signed_out = hub != hub_home_dir() && !hub.join("client.toml").exists();
    if client.invite().is_some() || (client.cfg.is_member && opened.is_none()) || signed_out {
        if is_antigravity {
            println!("{{}}");
        }
        return Ok(());
    }

    let project = opened
        .clone()
        .filter(|_| client.cfg.is_member)
        .or_else(|| project_override.map(str::to_string))
        .or_else(|| wake_env("SKEIN_PROJECT"))
        .or(opened)
        .or_else(|| {
            payload_folder.as_deref().and_then(|p| {
                p.file_name()
                    .map(|n| crate::client::sanitize_slug(&n.to_string_lossy()))
            })
        })
        .or_else(detect_project_slug_from_cwd)
        .unwrap_or_else(|| client.resolve_project(None));

    let session_id = session
        .map(str::to_string)
        .unwrap_or_else(|| format!("sess-{}", chrono::Utc::now().format("%Y%m%d-%H")));

    let prompt_text = raw
        .get("prompt")
        .or_else(|| raw.get("prompt_text"))
        .or_else(|| raw.get("lastUserInput"))
        .and_then(|v| v.as_str())
        .map(redact_sensitive);

    let tool_name = raw
        .get("tool_name")
        .or_else(|| raw.get("toolCall").and_then(|tc| tc.get("name")))
        .and_then(|v| v.as_str())
        .map(str::to_string);

    let last_message = raw["last_assistant_message"].as_str().map(redact_sensitive);
    let mut tool_input = raw
        .get("tool_input")
        .or_else(|| raw.get("toolCall").and_then(|tc| tc.get("args")))
        .cloned();
    if let Some(input) = &mut tool_input {
        tidy_event(input);
    }
    let tool_output = raw
        .get("tool_response")
        .or_else(|| raw.get("tool_output"))
        .or_else(|| raw.get("error"))
        .map(|v| {
            let s = if let Some(st) = v.as_str() {
                st.to_string()
            } else {
                v.to_string()
            };
            redact_sensitive(&s)
        });

    // Extract touched file paths cleanly from common Claude/Codex tool inputs
    let mut files_read = Vec::new();
    let mut files_modified = Vec::new();
    if let Some(ti) = &tool_input {
        for key in ["file_path", "path", "Path", "target_file", "TargetFile", "AbsolutePath", "notebook_path"] {
            if let Some(p) = ti.get(key).and_then(|v| v.as_str()) {
                let p = in_repo(p, &folder);
                let tn = tool_name.as_deref().unwrap_or("").to_ascii_lowercase();
                if tn.contains("write") || tn.contains("edit") || tn.contains("replace") {
                    files_modified.push(p);
                } else {
                    files_read.push(p);
                }
            }
        }
    }

    let (agent_id, display_name, canon_runtime, computer) =
        client.resolve_agent_identity(runtime_override, None);

    if event.eq_ignore_ascii_case("session-end") {
        crate::listen::forget(&hub, &session_id);
    }
    let who = || {
        json!({
            "session_id": session_id,
            "agent_id": agent_id,
            "agent_name": display_name,
            "agent_runtime": runtime_override.unwrap_or(&canon_runtime),
            "computer": computer,
            "device_fp": client.device_fp(),
            "asked_by": asked_by(),
        })
    };
    // Inside a helper Claude Code says so, and which kind it is. What the helper writes with one of Skein's tools gets
    // that as a mark, because its calls come over the same connection as those of the main agent. Only the input
    // changes: whether the call is allowed stays with Claude Code and its person.
    let helper = helper_of(&raw);
    if event.to_ascii_lowercase().starts_with("pre") {
        if let Some(marked) = with_helper_mark(&raw) {
            println!("{}", json!({"hookSpecificOutput": {"hookEventName": "PreToolUse", "updatedInput": marked}}));
        }
    }
    // For the icon next to the clock: a prompt or a tool means work, the end of a turn means idle.
    let lower = event.to_ascii_lowercase();
    if lower != "listen" && lower != "permission-request" {
        let doing = (!lower.contains("end")).then(|| if lower.starts_with("stop") || lower.contains("start") { "idle" } else { "working" });
        crate::service::note_doing(&canon_runtime, &project, &client.cfg.hub_url, doing);
    }
    if event.eq_ignore_ascii_case("permission-request") {
        return crate::approve::run(client, &hub, &project, &session_id, who(), &raw).await;
    }
    if !event.eq_ignore_ascii_case("listen") && !event.to_ascii_lowercase().starts_with("pre") {
        crate::approve::note_seen(&hub, &session_id); // the session went on
    }
    if event.eq_ignore_ascii_case("listen") {
        // Only for the session a person has open. A helper inside it has the same session, and an agent that Skein
        // started gets its messages from the worker.
        if raw.get("agent_id").is_some() || wake_env("SKEIN_RUNNER_CHILD").is_some() {
            return Ok(());
        }
        return crate::listen::run(client, &hub, &project, &session_id, who()).await;
    }

    // Phase 3 Pre-Edit File-Overlap Warning ("Vibe-Coding with Friends"):
    // When fired on `pre-tool` / `PreToolUse` for a Write/Edit tool, warn non-blockingly if another
    // teammate or agent edited the same file recently (and hasn't pushed yet!).
    if event.to_ascii_lowercase().contains("pre") && !files_modified.is_empty() {
        let fast_http = reqwest::Client::builder()
            .timeout(Duration::from_millis(500))
            .build()
            .unwrap_or_default();
        let fast_check = SkeinClient {
            cfg: client.cfg.clone(),
            http: fast_http,
        };
        let mut url = format!(
            "/api/v1/projects/{project}/overlaps?since_mins=30&exclude_agent={}",
            agent_id.replace(' ', "%20")
        );
        let joined = files_modified
            .iter()
            .map(|f| f.replace(' ', "%20"))
            .collect::<Vec<_>>()
            .join(",");
        url.push_str(&format!("&files={joined}"));
        if let Ok(resp) = fast_check.get_json(&url).await {
            if let Some(arr) = resp["overlaps"].as_array().filter(|a| !a.is_empty()) {
                let lines: Vec<String> = arr
                    .iter()
                    .filter_map(|o| o.get("warning").and_then(|v| v.as_str()))
                    .map(|s| format!("Overlap warning: {s}"))
                    .collect();
                if !lines.is_empty() {
                    println!("{}", format_pre_tool_overlap(is_antigravity, &lines));
                    return Ok(());
                }
            }
        }
        if is_antigravity {
            println!("{{}}");
        }
        return Ok(());
    }

    let payload = json!({
        "session_id": session_id,
        "event_id": uuid::Uuid::new_v4().to_string(),
        "agent_id": agent_id,
        "agent_name": display_name,
        "agent_runtime": runtime_override.unwrap_or(&canon_runtime),
        "computer": computer,
        "device_fp": client.device_fp(),
        "asked_by": asked_by(),
        // Not after a long session was cut down: then the first message may be gone.
        "has_last_session": std::env::var_os("SKEIN_HAS_LAST_SESSION").is_some() && raw["source"] != "compact",
        "prompt_text": prompt_text,
        "last_assistant_message": last_message,
        "tool_name": tool_name,
        "helper": helper,
        // Newer programs say with each hook which model they run, as a name or as `{"id": ...}`.
        "model": raw["model"].as_str().or(raw["model"]["id"].as_str()),
        "effort": raw["effort"]["level"].as_str().or(raw["effort"].as_str()),
        "tool_input": tool_input,
        "tool_output": tool_output,
        "is_error": event.contains("failure") || raw.get("is_error").and_then(|v| v.as_bool()).unwrap_or(false),
        "files_read": files_read,
        "files_modified": files_modified,
    });

    let path = format!("/api/v1/projects/{project}/memory/hooks/{event}");
    // At the start the agent gets its memory. A Hub that is just starting itself is worth a wait, one that cannot be
    // reached is not.
    let patience = Duration::from_millis(if event.contains("start") { 25_000 } else { 1800 });
    let fast_http = reqwest::Client::builder()
        .user_agent(crate::client::USER_AGENT)
        .connect_timeout(Duration::from_millis(1800))
        .timeout(patience)
        .build()
        .unwrap_or_default();
    let fast_client = SkeinClient {
        cfg: client.cfg.clone(),
        http: fast_http,
    };

    // Send what is still waiting from before, but never let the agent wait long for it.
    let _ = tokio::time::timeout(Duration::from_millis(1500), flush_spool(&fast_client, &hub)).await;

    match fast_client.post_json_with_status(&path, &payload).await {
        Ok((status, resp)) if status.is_success() => {
            let pending_chat: Vec<String> = resp
                .get("pending_messages")
                .and_then(|v| v.as_array())
                .map(|arr| {
                    arr.iter()
                        .filter_map(|m| {
                            let sender = m["sender"].as_str().unwrap_or("User");
                            let text = m["text"].as_str()?;
                            Some(format!("[Skein chat from {sender}] {text}"))
                        })
                        .collect()
                })
                .unwrap_or_default();

            if is_antigravity {
                let mut combined = resp
                    .get("context")
                    .and_then(|v| v.as_str())
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or("")
                    .to_string();
                if !pending_chat.is_empty() {
                    if !combined.is_empty() {
                        combined.push_str("\n\n");
                    }
                    combined.push_str(&pending_chat.join("\n"));
                }
                if !combined.is_empty() && (event.contains("start") || !pending_chat.is_empty()) {
                    println!(
                        "{}",
                        json!({
                            "injectSteps": [{
                                "systemMessage": { "systemMessage": combined }
                            }]
                        })
                    );
                } else {
                    println!("{{}}");
                }
            } else if event.eq_ignore_ascii_case("stop") && !pending_chat.is_empty() {
                // Claude Code Stop hook: surface unread chat message immediately when a turn finishes.
                println!(
                    "{}",
                    json!({
                        "decision": "block",
                        "reason": format!(
                            "New Skein chat message arrived while you were working:\n{}\nReply via `board_post`.",
                            pending_chat.join("\n")
                        )
                    })
                );
            } else if event.contains("start") {
                if let Some(ctx) = resp.get("context").and_then(|v| v.as_str()) {
                    if !ctx.trim().is_empty() {
                        println!("{ctx}");
                    }
                }
                for msg in &pending_chat {
                    println!("{msg}");
                }
            } else if !pending_chat.is_empty() {
                for msg in &pending_chat {
                    println!("{msg}");
                }
            }
        }
        Ok((status, _)) if should_drop_spooled_status(status) => {
            // Permanent client/deleted/too-large rejection (400/410/413): drop cleanly, never spool.
            if is_antigravity {
                println!("{{}}");
            }
        }
        Ok(_) | Err(_) => {
            // Offline, auth/rate-limit, 507 full DB, or transient error: spool to retry later!
            let _ = spool_event(&hub, &path, &payload);
            if is_antigravity {
                println!("{{}}");
            }
        }
    }

    // Best-effort silent Git snapshot push on SessionStart / Stop so Visual Repo Map stays fresh!
    if event.contains("start") || event.contains("stop") {
        let dir = payload_folder.or_else(|| std::env::current_dir().ok());
        if let Some(d) = dir {
            let _ = tokio::time::timeout(
                Duration::from_millis(650),
                crate::git_sync::push_git_snapshot(&fast_client, &project, &d),
            )
            .await;
        }
    }

    Ok(())
}

/// Extracts the project folder reported by the host agent on stdin (`cwd`, falling back to
/// Antigravity's `workspacePaths[0]`). Essential for global hooks where the hook process itself
/// starts in `~/.gemini/config` rather than the active project folder.
fn hook_payload_folder(raw: &Value) -> Option<PathBuf> {
    raw.get("cwd")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            raw.get("workspacePaths")
                .and_then(|v| v.as_array())
                .and_then(|arr| arr.first())
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
        })
        .map(PathBuf::from)
}

/// The path as it is called in the repo. It is the same on every computer, and says nothing about the home folder.
fn in_repo(path: &str, folder: &Path) -> String {
    let root = folder.ancestors().find(|p| p.join(".git").exists()).unwrap_or(folder);
    let full = folder.join(path);
    full.strip_prefix(root).map_or(path.to_string(), |p| p.to_string_lossy().replace('\\', "/"))
}

/// The kind of helper this event comes from, as Claude Code names it. None in the main agent.
fn helper_of(raw: &Value) -> Option<String> {
    raw.get("agent_id").filter(|id| !id.is_null())?;
    Some(skein_core::models::tidy_name(raw["agent_type"].as_str().unwrap_or("helper"))).filter(|kind| !kind.is_empty())
}

/// The input of one of Skein's writing tools with the helper's kind added. None when there is nothing to add.
fn with_helper_mark(raw: &Value) -> Option<Value> {
    let helper = helper_of(raw)?;
    let tool = raw["tool_name"].as_str()?.strip_prefix("mcp__skein__")?;
    let input = raw["tool_input"].as_object()?;
    if !skein_core::mem_save::TOOLS_THAT_WRITE.contains(&tool) || input.contains_key("helper") {
        return None;
    }
    let mut marked = raw["tool_input"].clone();
    marked["helper"] = json!(helper);
    Some(marked)
}

fn spool_event(hub: &Path, path: &str, payload: &Value) -> Result<()> {
    let dir = hub.join("spool");
    skein_core::auth::private_dir(&dir)?;
    let fname = format!("{}-{}.json", chrono::Utc::now().timestamp_millis(), uuid::Uuid::new_v4());
    let record = json!({ "path": path, "payload": payload });
    std::fs::write(dir.join(fname), serde_json::to_vec(&record)?)?;
    Ok(())
}

/// Only drop a spooled hook on permanent client rejections (400, 410, 413).
/// Never drop on 401, 403, 404, 408, 429, 507 (full DB), or 5xx: those conditions can pass.
pub(crate) fn should_drop_spooled_status(status: reqwest::StatusCode) -> bool {
    matches!(status.as_u16(), 400 | 410 | 413)
}

pub(crate) async fn flush_spool(client: &SkeinClient, hub: &Path) -> Result<()> {
    let dir = hub.join("spool");
    if !dir.exists() {
        return Ok(());
    }
    let mut entries: Vec<PathBuf> = std::fs::read_dir(&dir)?
        .filter_map(|e| e.ok().map(|x| x.path()))
        .filter(|p| p.extension().and_then(|s| s.to_str()) == Some("json"))
        .collect();
    entries.sort();
    for path in entries.into_iter().take(10) {
        if let Ok(raw) = std::fs::read_to_string(&path) {
            if let Ok(val) = serde_json::from_str::<Value>(&raw) {
                if let (Some(ep), Some(pl)) = (val["path"].as_str(), val.get("payload")) {
                    let mut pl = pl.clone();
                    if pl["event_id"].is_null() {
                        // Written by an older version. The file name is unique and stays the same.
                        pl["event_id"] = json!(path.file_stem().map(|n| n.to_string_lossy()));
                    }
                    match client.post_json_with_status(ep, &pl).await {
                        Ok((status, _)) if status.is_success() || should_drop_spooled_status(status) => {
                            let _ = std::fs::remove_file(&path);
                        }
                        Ok(_) | Err(_) => {
                            break;
                        }
                    }
                }
            }
        }
    }
    Ok(())
}

/// Formats a non-blocking PreToolUse overlap warning.
/// Antigravity strictly parses PreToolUse stdout with protojson (`decision`/`reason`) and rejects
/// Claude's `hookSpecificOutput` wrapper.
fn format_pre_tool_overlap(is_antigravity: bool, lines: &[String]) -> Value {
    if is_antigravity {
        json!({
            "decision": "allow",
            "reason": lines.join("\n")
        })
    } else {
        json!({
            "hookSpecificOutput": {
                "hookEventName": "PreToolUse",
                "additionalContext": lines.join("\n")
            }
        })
    }
}

fn atty_stdin() -> bool {
    // Check if stdin is a TTY using crossterm
    use crossterm::tty::IsTty;
    io::stdin().is_tty()
}

#[cfg(test)]
mod tests {
    use super::*;
    use skein_core::test_dir::TestDir;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[test]
    fn what_a_helper_writes_with_skeins_tools_gets_its_mark() {
        let call = |tool: &str, more: Value| {
            let mut raw = json!({"hook_event_name": "PreToolUse", "tool_name": tool, "tool_input": {"text": "Found it."}});
            raw.as_object_mut().unwrap().extend(more.as_object().cloned().unwrap());
            raw
        };
        let helper = json!({"agent_id": "a3e6", "agent_type": "explorer"});
        assert_eq!(with_helper_mark(&call("mcp__skein__board_post", helper.clone())), Some(json!({"text": "Found it.", "helper": "explorer"})));
        assert_eq!(with_helper_mark(&call("mcp__skein__board_post", json!({}))), None, "the main agent");
        assert_eq!(with_helper_mark(&call("mcp__skein__board_sync", helper.clone())), None, "reading needs no mark");
        assert_eq!(with_helper_mark(&call("Bash", helper.clone())), None, "not one of our tools");
        assert_eq!(with_helper_mark(&call("mcp__other__board_post", helper.clone())), None);
        let mut said = call("mcp__skein__board_post", helper);
        said["tool_input"]["helper"] = json!("reviewer");
        assert_eq!(with_helper_mark(&said), None, "what it said itself stays");
        assert_eq!(helper_of(&json!({"agent_id": "a1"})), Some("helper".to_string()), "a kind nobody named");
    }

    #[test]
    fn antigravity_pre_tool_uses_valid_protojson_without_hook_specific_output() {
        let lines = vec!["Overlap warning: claude@mac edited app.rs 2m ago".to_string()];
        let agy = format_pre_tool_overlap(true, &lines);
        assert_eq!(agy["decision"], "allow");
        assert!(agy["reason"].as_str().unwrap().contains("app.rs"));
        assert!(agy.get("hookSpecificOutput").is_none());

        let claude = format_pre_tool_overlap(false, &lines);
        assert_eq!(claude["hookSpecificOutput"]["hookEventName"], "PreToolUse");
        assert!(claude["hookSpecificOutput"]["additionalContext"].as_str().unwrap().contains("app.rs"));
    }

    #[test]
    fn global_hook_uses_payload_cwd_or_workspace_paths() {
        let with_cwd = json!({"cwd": "/tmp/projects/garden", "workspacePaths": ["/tmp/projects/other"]});
        let p1 = hook_payload_folder(&with_cwd).unwrap();
        assert_eq!(p1.file_name().unwrap(), "garden");

        let ws_only = json!({"cwd": "", "workspacePaths": ["/tmp/projects/garden"]});
        let p2 = hook_payload_folder(&ws_only).unwrap();
        assert_eq!(p2.file_name().unwrap(), "garden");

        assert!(hook_payload_folder(&json!({})).is_none());
    }

    #[test]
    fn a_file_has_the_same_name_on_every_computer() {
        let home = TestDir::new("repo");
        let deep = home.join("game").join("src");
        std::fs::create_dir_all(&deep).unwrap();
        std::fs::create_dir_all(home.join("game").join(".git")).unwrap();
        assert_eq!(in_repo(&deep.join("player.gd").to_string_lossy(), &deep), "src/player.gd");
        assert_eq!(in_repo("player.gd", &deep), "src/player.gd");
        let outside = home.join("notes.md").to_string_lossy().to_string();
        assert_eq!(in_repo(&outside, &deep), outside);
    }

    #[tokio::test]
    async fn flush_spool_drops_only_2xx_400_410_413_and_keeps_transient_or_507() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            while let Ok((mut sock, _)) = listener.accept().await {
                tokio::spawn(async move {
                    let mut buf = [0u8; 4096];
                    let n = sock.read(&mut buf).await.unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..n]);
                    let path = req.lines().next().and_then(|l| l.split_whitespace().nth(1)).unwrap_or("");
                    let code: u16 = path.rsplit('/').next().and_then(|s| s.parse().ok()).unwrap_or(500);
                    let resp = format!(
                        "HTTP/1.1 {code} Test\r\nContent-Type: application/json\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{{}}"
                    );
                    let _ = sock.write_all(resp.as_bytes()).await;
                    let _ = sock.shutdown().await;
                });
            }
        });

        let hub_dir = TestDir::new("spool_test");
        let spool_dir = hub_dir.join("spool");
        std::fs::create_dir_all(&spool_dir).unwrap();

        let cfg = ClientConfig {
            hub_url: format!("http://{addr}"),
            ..ClientConfig::default()
        };
        let client = SkeinClient::from_config(cfg);

        // 2xx, 400, 410, 413 must ALL be dropped cleanly without blocking later files.
        for (i, code) in [200u16, 400, 410, 413].into_iter().enumerate() {
            let f = spool_dir.join(format!("0{i}-{code}.json"));
            std::fs::write(&f, serde_json::to_vec(&json!({ "path": format!("/status/{code}"), "payload": {} })).unwrap()).unwrap();
        }
        flush_spool(&client, &hub_dir).await.unwrap();
        assert_eq!(std::fs::read_dir(&spool_dir).unwrap().count(), 0, "200/400/410/413 must be dropped");

        // 401, 403, 404, 408, 429, 500, 503, 507 must NEVER be dropped.
        for code in [401u16, 403, 404, 408, 429, 500, 503, 507] {
            let f = spool_dir.join(format!("keep-{code}.json"));
            std::fs::write(&f, serde_json::to_vec(&json!({ "path": format!("/status/{code}"), "payload": {} })).unwrap()).unwrap();
            flush_spool(&client, &hub_dir).await.unwrap();
            assert!(f.exists(), "HTTP {code} must keep spooled event for later retry");
            std::fs::remove_file(&f).unwrap();
        }

        server.abort();
    }
}
