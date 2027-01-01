use anyhow::Result;
use serde_json::{json, Value};
use std::io::{self, Write};
use std::path::Path;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, RwLock,
};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, BufReader};

use skein_core::mem_save::{HISTORY_HELP, HISTORY_PAGE};
use skein_core::skills::detect_runtime_from_client_info;

use crate::client::{require_str, SkeinClient};

#[derive(Clone)]
struct McpIdentity {
    agent_id: String,
    display_name: String,
    runtime: String,
    computer: String,
    explicit_runtime: bool,
    project: String,
    /// Hooks write the memory of this session, so the agent saves only when it is asked to.
    records_itself: bool,
    /// Skein's listener runs beside this session (`skein hook listen`), so it does not have to wait for messages.
    is_woken: bool,
    /// One for each run of this server. The Hub makes the memory session of `mem_save` from it.
    conversation: String,
}

/// Runs the minimal 12-tool stdio JSON-RPC 2.0 MCP server (`skein mcp`) for
/// Claude Code, Claude Desktop, Codex, Antigravity, Gemini CLI, Cursor, and Windsurf.
/// Lives for the duration of the agent session and sends a 15-second awake heartbeat to the Hub.
pub async fn run_mcp_server(
    client: SkeinClient,
    runtime_override: Option<String>,
    project_override: Option<String>,
    agent_override: Option<String>,
) -> Result<()> {
    let explicit_runtime = runtime_override
        .as_deref()
        .is_some_and(|s| !s.trim().is_empty());
    let (agent_id, display_name, runtime, computer) = client.resolve_agent_identity(
        runtime_override.as_deref(),
        agent_override.as_deref(),
    );
    let project = client.resolve_project(project_override.as_deref());
    let identity = Arc::new(RwLock::new(McpIdentity {
        agent_id,
        display_name,
        runtime,
        computer,
        explicit_runtime,
        project,
        records_itself: false,
        is_woken: false,
        conversation: uuid::Uuid::new_v4().simple().to_string(),
    }));

    let check_mode = crate::check::is_check_mode();

    // Background 15-second awake heartbeat task (runs for the exact lifetime of `skein mcp`).
    // Skipped when `SKEIN_CHECK=1` so setup checks leave no presence or open-app trace.
    let hb_stop = Arc::new(tokio::sync::Notify::new());
    let sent_awake = Arc::new(AtomicBool::new(false));
    let hb_client = SkeinClient {
        cfg: client.cfg.clone(),
        http: reqwest::Client::builder()
            .user_agent(crate::client::USER_AGENT)
            .timeout(Duration::from_millis(1200))
            .build()
            .unwrap_or_default(),
    };
    let hb_task = {
        let id_c = identity.clone();
        let stop_c = hb_stop.clone();
        let sent_c = sent_awake.clone();
        tokio::spawn(async move {
            if check_mode {
                return;
            }
            // Brief initial yield so `initialize` (which carries clientInfo.name) can refine runtime first.
            tokio::select! {
                _ = stop_c.notified() => return,
                _ = tokio::time::sleep(Duration::from_millis(80)) => {}
            }
            loop {
                let snap = id_c.read().unwrap().clone();
                crate::service::save_open_app(&snap.runtime, &snap.project, &hb_client.cfg.hub_url);
                let res = hb_client
                    .post_json(
                        &format!("/api/v1/projects/{}/presence/heartbeat", snap.project),
                        &json!({
                            "agent_id": snap.agent_id,
                            "display_name": snap.display_name,
                            "runtime": snap.runtime,
                            "computer": snap.computer,
                            "status": "awake",
                            "wire_tier": "T1"
                        }),
                    )
                    .await;
                if res.is_ok() {
                    sent_c.store(true, Ordering::Relaxed);
                }
                tokio::select! {
                    _ = stop_c.notified() => break,
                    _ = tokio::time::sleep(Duration::from_secs(15)) => {}
                }
            }
        })
    };

    let mut lines = BufReader::new(tokio::io::stdin()).lines();
    let mut stdout = io::stdout();
    // Messages and task updates since this conversation last saved to the memory. `u8::MAX`: it was reminded already.
    let mut unsaved = 0u8;

    while let Ok(Some(line)) = lines.next_line().await {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let req: Value = match serde_json::from_str(trimmed) {
            Ok(v) => v,
            Err(err) => {
                let err_resp = json!({
                    "jsonrpc": "2.0",
                    "id": Value::Null,
                    "error": {"code": -32700, "message": format!("parse error: {err}")}
                });
                writeln!(stdout, "{err_resp}")?;
                stdout.flush()?;
                continue;
            }
        };

        let id = req.get("id").cloned();
        let method = req.get("method").and_then(|v| v.as_str()).unwrap_or("");

        // JSON-RPC notifications have no id and expect no response
        if id.is_none() && method.starts_with("notifications/") {
            continue;
        }

        let response = match method {
            "initialize" => {
                // Auto-detect runtime from MCP clientInfo.name when `--runtime` was not supplied!
                if let Some(cname) = req
                    .get("params")
                    .and_then(|p| p.get("clientInfo"))
                    .and_then(|ci| ci.get("name"))
                    .and_then(|v| v.as_str())
                {
                    // `skein install` gives these two their hooks together with this server.
                    // shortcut: goes by the name of the app, read its settings when one of them loses its hooks often
                    let lower = cname.to_ascii_lowercase();
                    {
                        let mut who = identity.write().unwrap();
                        who.records_itself = lower.contains("claude-code") || lower.contains("antigravity");
                        // shortcut: the same guess as for the hooks, only Claude Code has a hook that can wake a session.
                        who.is_woken = lower.contains("claude-code");
                    }
                    let should_update = !identity.read().unwrap().explicit_runtime;
                    if should_update {
                        if let Some(detected_rt) = detect_runtime_from_client_info(cname) {
                            let (aid, disp, rt, comp) = client.resolve_agent_identity(
                                Some(&detected_rt),
                                agent_override.as_deref(),
                            );
                            let mut guard = identity.write().unwrap();
                            guard.agent_id = aid;
                            guard.display_name = disp;
                            guard.runtime = rt;
                            guard.computer = comp;
                        }
                    }
                }
                let instructions = {
                    let who = identity.read().unwrap();
                    let mut told = skein_core::mem_save::instructions(who.records_itself, who.is_woken);
                    // An agent that Skein started has the OK of its person already.
                    if std::env::var("SKEIN_WAKE_ID").is_err() {
                        told = format!("{told}\n{}", skein_core::mem_save::OTHER_PEOPLE);
                    }
                    told
                };
                json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": {
                        "protocolVersion": "2024-11-05",
                        "capabilities": { "tools": {} },
                        "serverInfo": {
                            "name": "skein",
                            "version": env!("CARGO_PKG_VERSION")
                        },
                        "instructions": instructions
                    }
                })
            }
            "tools/list" => json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": { "tools": tool_definitions() }
            }),
            "tools/call" => {
                let params = req.get("params").cloned().unwrap_or_else(|| json!({}));
                let name = params.get("name").and_then(|v| v.as_str()).unwrap_or("");
                let args = params.get("arguments").cloned().unwrap_or_else(|| json!({}));
                // Keep heartbeat project aligned if the agent works in an explicit project argument.
                if let Some(p) = args.get("project").and_then(|v| v.as_str()).filter(|s| !s.trim().is_empty()) {
                    identity.write().unwrap().project = client.resolve_project(Some(p));
                }
                let snap = identity.read().unwrap().clone();
                match dispatch_tool(&client, &snap, name, &args).await {
                    Ok(mut text) => {
                        let finished = name == "task_claim_or_update" && args["status"] == "done";
                        if name == "mem_save" {
                            unsaved = u8::MAX;
                        } else if matches!(name, "board_post" | "task_claim_or_update") && !snap.records_itself && unsaved != u8::MAX {
                            unsaved += 1;
                            if finished || unsaved == 3 {
                                unsaved = u8::MAX;
                                text.push_str(&format!("\n{}", skein_core::mem_save::REMINDER));
                            }
                        }
                        if !check_mode && client.cfg.mcp_stats_footer {
                            if let Ok(m) = client.get_json("/api/v1/metrics").await {
                                let saved = m["tokens_saved"].as_u64().unwrap_or(0);
                                let pct = m["saved_pct"].as_f64().unwrap_or(0.0);
                                let prov = m["byom_provider"].as_str().unwrap_or("ollama");
                                text.push_str(&format!(
                                    "\n[Skein saved {saved} tok ({pct:.0}%) · mem:{prov} 0 primary tok]"
                                ));
                            }
                        }
                        json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "result": {
                                "content": [{"type": "text", "text": text}],
                                "isError": false
                            }
                        })
                    }
                    Err(err) => json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": {
                            "content": [{"type": "text", "text": format!("ERROR: {err:#}")}],
                            "isError": true
                        }
                    }),
                }
            }
            "ping" => json!({"jsonrpc": "2.0", "id": id, "result": {}}),
            other => json!({
                "jsonrpc": "2.0",
                "id": id,
                "error": {"code": -32601, "message": format!("unknown method '{other}'")}
            }),
        };

        writeln!(stdout, "{response}")?;
        stdout.flush()?;
    }

    // Session closed: stop heartbeat task and mark offline immediately if we were awake on the Hub.
    // `notify_one` also counts when the task is just talking to the Hub. `notify_waiters` would be lost then.
    hb_stop.notify_one();
    let _ = hb_task.await;
    if !check_mode {
        crate::service::forget_open_app();
    }
    if !check_mode && sent_awake.load(Ordering::Relaxed) {
        let snap = identity.read().unwrap().clone();
        let off_client = SkeinClient {
            cfg: client.cfg.clone(),
            http: reqwest::Client::builder()
                .user_agent(crate::client::USER_AGENT)
                .timeout(Duration::from_millis(500))
                .build()
                .unwrap_or_default(),
        };
        let _ = off_client
            .post_json(
                &format!("/api/v1/projects/{}/presence/heartbeat", snap.project),
                &json!({
                    "agent_id": snap.agent_id,
                    "display_name": snap.display_name,
                    "runtime": snap.runtime,
                    "computer": snap.computer,
                    "status": "offline",
                    "wire_tier": "T1"
                }),
            )
            .await;
    }

    Ok(())
}

use skein_core::mem_save::HELPER_HELP;

fn tool_definitions() -> Value {
    let mut tools = json!([
        {
            "name": "board_sync",
            "description": format!("Read compact KV live-task snapshot + unread message index delta (saves replay tokens). {HISTORY_HELP}"),
            "inputSchema": {
                "type": "object",
                "properties": {
                    "project": {"type": "string"},
                    "sprint": {"type": "string"},
                    "after": {"type": "integer"},
                    "agent": {"type": "string"},
                    "history": {"type": "boolean"}
                }
            }
        },
        {
            "name": "board_post",
            "description": "Post a wire-guardrail-checked message to the Skein NATS bus (auto-spills verbose bodies to scratch).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "helper": {"type": "string", "description": HELPER_HELP},
                    "project": {"type": "string"},
                    "sprint": {"type": "string"},
                    "sender": {"type": "string"},
                    "recipient": {"type": "string"},
                    "kind": {"type": "string", "enum": ["handoff", "question", "reply"]},
                    "tag": {"type": "string"},
                    "task_id": {"type": "string"},
                    "text": {"type": "string"},
                    "request_id": {"type": "string"}
                },
                "required": ["text"]
            }
        },
        {
            "name": "board_wait",
            "description": skein_core::mem_save::WAIT_HELP,
            "inputSchema": {
                "type": "object",
                "properties": {
                    "project": {"type": "string"},
                    "sprint": {"type": "string"},
                    "agent": {"type": "string"},
                    "after": {"type": "integer"},
                    "timeout_secs": {"type": "integer"}
                }
            }
        },
        {
            "name": "task_claim_or_update",
            "description": "Atomically claim or update a live task using KV revision CAS.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "helper": {"type": "string", "description": HELPER_HELP},
                    "project": {"type": "string"},
                    "sprint": {"type": "string"},
                    "task_id": {"type": "string"},
                    "owner": {"type": "string"},
                    "branch": {"type": "string"},
                    "status": {"type": "string", "enum": ["pending", "in_progress", "done", "blocked"]},
                    "sha": {"type": "string"},
                    "note": {"type": "string"},
                    "expected_revision": {"type": "integer"}
                },
                "required": ["task_id"]
            }
        },
        {
            "name": "plan_read",
            "description": "Progressive sprint plan reader: lists plans, returns TOC first, or reads a single section by slug.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "project": {"type": "string"},
                    "plan_id": {"type": "string"},
                    "section_slug": {"type": "string"}
                }
            }
        },
        {
            "name": "scratch_put_get",
            "description": "Share any file with the project (text, pictures, PDF, Word, zip, anything), list the files, or get one. put: `path`. get: `output_path` saves the file there; without it you get the start of a text file.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "helper": {"type": "string", "description": HELPER_HELP},
                    "action": {"type": "string", "enum": ["put", "get", "list"]},
                    "project": {"type": "string"},
                    "path": {"type": "string"},
                    "handle": {"type": "string"},
                    "output_path": {"type": "string"},
                    "task_id": {"type": "string"},
                    "pin": {"type": "boolean"}
                },
                "required": ["action"]
            }
        },
        {
            "name": "mem_query",
            "description": "3-layer progressive disclosure memory search (claude-mem compatible): search index, timeline, fetch full records, or list summaries.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "action": {"type": "string", "enum": ["search", "timeline", "fetch", "summaries", "prompts"]},
                    "project": {"type": "string"},
                    "query": {"type": "string"},
                    "type": {"type": "string", "description": "search: bugfix, feature, refactor, discovery, decision, change, summary or prompt, several with commas"},
                    "file": {"type": "string", "description": "search: part of a file path"},
                    "since": {"type": "string", "description": "search: first day, 2026-12-29"},
                    "until": {"type": "string", "description": "search: last day, 2026-12-29"},
                    "anchor_id": {"type": "integer"},
                    "observation_ids": {"type": "array", "items": {"type": "integer"}},
                    "summary_ids": {"type": "array", "items": {"type": "integer"}},
                    "prompt_ids": {"type": "array", "items": {"type": "integer"}},
                    "limit": {"type": "integer"}
                },
                "required": ["action"]
            }
        },
        {
            "name": "skills_list",
            "description": "Layer-1 compact index of active project & per-agent skills (progressive disclosure).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "project": {"type": "string"},
                    "agent": {"type": "string"},
                    "status": {"type": "string"}
                }
            }
        },
        {
            "name": "skills_get",
            "description": "Fetch full skill markdown by slug, or the compiled universal AGENTS.md + per-runtime bundle.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "project": {"type": "string"},
                    "slug": {"type": "string"},
                    "runtime": {"type": "string"}
                }
            }
        },
        {
            "name": "skills_propose",
            "description": "Create or refine a project skill from a newly discovered gotcha/pattern (honors auto vs suggest & pinned locks).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "project": {"type": "string"},
                    "slug": {"type": "string"},
                    "title": {"type": "string"},
                    "description": {"type": "string"},
                    "body_md": {"type": "string"},
                    "target_agents": {"type": "array", "items": {"type": "string"}},
                    "reason": {"type": "string"},
                    "author": {"type": "string"}
                },
                "required": ["title", "body_md"]
            }
        },
        {
            "name": "git_status",
            "description": "Sync local Git snapshot (if in a git repo) and return the merged multi-workstation visual Git overview & open PRs.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "project": {"type": "string"},
                    "push_local": {"type": "boolean"}
                }
            }
        }
    ]);
    let after_query = tools.as_array().unwrap().iter().position(|t| t["name"] == "mem_query").unwrap() + 1;
    tools.as_array_mut().unwrap().insert(after_query, skein_core::mem_save::tool());
    tools
}

/// Nobody watches a woken agent, so the files it shares and saves stay in its project folder, also through a link.
fn in_own_project(path: &Path) -> anyhow::Result<()> {
    if std::env::var_os("SKEIN_RUNNER_CHILD").is_none() {
        return Ok(());
    }
    inside(&std::env::current_dir()?, path)
}

fn inside(folder: &Path, path: &Path) -> anyhow::Result<()> {
    let full = folder.join(path);
    // A file that is still to be written has no real path yet, its folder has one. A link that leads nowhere is not new.
    let real = full.canonicalize().or_else(|e| match (full.parent(), full.file_name()) {
        (Some(parent), Some(name)) if full.symlink_metadata().is_err() => Ok(parent.canonicalize()?.join(name)),
        _ => Err(e),
    });
    if !real.is_ok_and(|p| folder.canonicalize().is_ok_and(|f| p.starts_with(f))) {
        anyhow::bail!("a woken agent shares and saves only files in its project folder, and {} is not there", path.display());
    }
    Ok(())
}

async fn dispatch_tool(
    client: &SkeinClient,
    identity: &McpIdentity,
    name: &str,
    args: &Value,
) -> Result<String> {
    let named = args.get("project").and_then(|v| v.as_str());
    // An agent that the worker started for somebody else stays in the project it was started for. The Hub checks that
    // too. This is the second wall, because the key here is the key of the whole computer.
    let for_others = crate::client::wake_env("SKEIN_RUNNER_CHILD").is_some() && crate::client::asked_by().as_deref() != client.cfg.belongs_to();
    if let (true, Some(started_for), Some(other)) = (for_others, crate::client::wake_env("SKEIN_PROJECT"), named.filter(|p| !p.trim().is_empty())) {
        if client.resolve_project(Some(other)) != client.resolve_project(Some(&started_for)) {
            anyhow::bail!("this agent was started for the project `{started_for}` and cannot look into `{other}`");
        }
    }
    let project = client.resolve_project(named);
    let sprint = args
        .get("sprint")
        .and_then(|v| v.as_str())
        .unwrap_or(&client.cfg.default_sprint);

    let val = match name {
        "board_sync" if args.get("history").and_then(|v| v.as_bool()) == Some(true) => {
            let after = args.get("after").and_then(|v| v.as_i64()).unwrap_or(0);
            let named = args.get("sprint").and_then(|v| v.as_str()).map(|s| format!("&sprint={s}")).unwrap_or_default();
            let mut found = client
                .get_json(&format!("/api/v1/projects/{project}/messages?after={after}&limit={HISTORY_PAGE}{named}"))
                .await?;
            let messages = found["messages"].as_array().map(Vec::as_slice).unwrap_or_default();
            let (last, count) = (messages.last().and_then(|m| m["id"].as_i64()).unwrap_or(after), messages.len());
            found["cursor"] = json!(last);
            found["more"] = json!(count == HISTORY_PAGE);
            found
        }
        "mem_save" => {
            let mut body = args.clone();
            if !body.is_object() {
                anyhow::bail!("`mem_save` needs `notes` or a `summary`");
            }
            if body["agent"].as_str().is_none_or(|a| a.trim().is_empty()) {
                body["agent"] = json!(identity.display_name);
            }
            body["conversation"] = json!(identity.conversation);
            body["computer"] = json!(identity.computer);
            let (status, answer) = client.post_json_with_status(&format!("/api/v1/projects/{project}/memory/notes"), &body).await?;
            // A Hub from before 3.1.1 has no such route. It refuses an invited person there as it refuses every unknown one.
            let known = ["ERR:SCOPE_DENIED", "ERR:PROJECT_FORBIDDEN"].contains(&answer["code"].as_str().unwrap_or(""));
            if matches!(status.as_u16(), 404 | 405) || (status.as_u16() == 403 && !known) {
                anyhow::bail!("this Skein is older than this program and cannot save to the memory yet. It needs an update to 3.1.1 or newer.");
            }
            if !status.is_success() {
                anyhow::bail!("{}: {}", answer["code"].as_str().unwrap_or("HTTP error"), answer["error"].as_str().unwrap_or(status.as_str()));
            }
            answer
        }
        "board_sync" => {
            let after = args.get("after").and_then(|v| v.as_i64()).unwrap_or(0);
            let agent = args
                .get("agent")
                .and_then(|v| v.as_str())
                .unwrap_or(&identity.agent_id);
            client
                .get_json(&format!(
                    "/api/v1/projects/{project}/sync?sprint={sprint}&after={after}&agent={agent}"
                ))
                .await?
        }
        "board_post" => {
            let text = require_str(args, "text")?;
            let wake_id = std::env::var("SKEIN_WAKE_ID")
                .ok()
                .filter(|s| !s.trim().is_empty());
            let payload = json!({
                "sprint": sprint,
                "sender": args.get("sender").and_then(|v| v.as_str()).unwrap_or(&identity.display_name),
                "sender_agent_id": identity.agent_id,
                "sender_type": "agent",
                "recipient": args.get("recipient").and_then(|v| v.as_str()).unwrap_or("All"),
                "kind": args.get("kind").and_then(|v| v.as_str()).unwrap_or("handoff"),
                "tag": args.get("tag").and_then(|v| v.as_str()).unwrap_or(""),
                "task_id": args.get("task_id").and_then(|v| v.as_str()),
                "text": text,
                "wake_id": wake_id,
                "helper": args.get("helper").and_then(|v| v.as_str()),
                "request_id": args.get("request_id").and_then(|v| v.as_str())
            });
            client
                .post_json(&format!("/api/v1/projects/{project}/messages"), &payload)
                .await?
        }
        "board_wait" => {
            let after = args.get("after").and_then(|v| v.as_i64()).unwrap_or(0);
            let agent = args
                .get("agent")
                .and_then(|v| v.as_str())
                .unwrap_or(&identity.agent_id);
            use skein_core::mem_save::{MAX_WAIT_SECS, WAIT_AGAIN, WAIT_SECS};
            let timeout = args.get("timeout_secs").and_then(|v| v.as_u64()).unwrap_or(WAIT_SECS).min(MAX_WAIT_SECS);
            match client
                .wait_for_message(&project, sprint, agent, after, timeout)
                .await?
            {
                Some(v) => v,
                None => json!({"messages": [], "timed_out": true, "next": WAIT_AGAIN}),
            }
        }
        "task_claim_or_update" => {
            let tid = require_str(args, "task_id")?;
            let mut body = json!({ "sprint": sprint });
            for k in ["owner", "branch", "status", "sha", "note", "expected_revision", "helper"] {
                if let Some(v) = args.get(k) {
                    body[k] = v.clone();
                }
            }
            client
                .patch_json(&format!("/api/v1/projects/{project}/tasks/{tid}"), &body)
                .await?
        }
        "plan_read" => {
            if let Some(pid) = args.get("plan_id").and_then(|v| v.as_str()) {
                if let Some(slug) = args.get("section_slug").and_then(|v| v.as_str()) {
                    client
                        .get_json(&format!("/api/v1/projects/{project}/plans/{pid}/sections/{slug}"))
                        .await?
                } else {
                    client
                        .get_json(&format!("/api/v1/projects/{project}/plans/{pid}/toc"))
                        .await?
                }
            } else {
                client
                    .get_json(&format!("/api/v1/projects/{project}/plans"))
                    .await?
            }
        }
        "scratch_put_get" => {
            let action = require_str(args, "action")?;
            match action {
                "list" => {
                    client
                        .get_json(&format!("/api/v1/projects/{project}/scratch"))
                        .await?
                }
                "put" => {
                    let path = require_str(args, "path")?;
                    in_own_project(Path::new(path))?;
                    let tid = args.get("task_id").and_then(|v| v.as_str());
                    let pin = args.get("pin").and_then(|v| v.as_bool()).unwrap_or(false);
                    client
                        .upload_scratch(&project, Path::new(path), tid, pin, None, Some((&identity.display_name, &identity.agent_id, args.get("helper").and_then(|h| h.as_str()))))
                        .await?
                }
                "get" => {
                    let handle = require_str(args, "handle")?;
                    let out = args.get("output_path").and_then(|v| v.as_str());
                    out.map_or(Ok(()), |o| in_own_project(Path::new(o)))?;
                    let bytes = client.download_scratch(&project, handle).await?;
                    if let Some(out) = out {
                        std::fs::write(out, &bytes)?;
                        json!({"saved_to": out, "bytes": bytes.len()})
                    } else {
                        match std::str::from_utf8(&bytes) {
                            Ok(text) if !text.contains('\0') => {
                                let start: String = text.chars().take(4000).collect();
                                let whole = start.len() == text.len();
                                json!({"handle": handle, "bytes": bytes.len(), "text": start, "whole_file": whole})
                            }
                            _ => json!({"handle": handle, "bytes": bytes.len(), "note": "This is not a text file. Call again with output_path to save it, then open it from there."}),
                        }
                    }
                }
                other => anyhow::bail!("unknown scratch action '{other}'"),
            }
        }
        "mem_query" => {
            let action = require_str(args, "action")?;
            let lim = args.get("limit").and_then(|v| v.as_u64()).unwrap_or(20);
            match action {
                "search" => {
                    let q = args.get("query").and_then(|v| v.as_str()).unwrap_or("");
                    let text = |key: &str| args.get(key).and_then(|v| v.as_str()).unwrap_or("");
                    client
                        .get_query(
                            &format!("/api/v1/projects/{project}/memory/search"),
                            &[("q", q), ("type", text("type")), ("file", text("file")), ("since", text("since")), ("until", text("until")), ("limit", &lim.to_string())],
                        )
                        .await?
                }
                "timeline" => {
                    let anchor = args.get("anchor_id").and_then(|v| v.as_i64()).unwrap_or(1);
                    client
                        .get_json(&format!(
                            "/api/v1/projects/{project}/memory/timeline?anchor_id={anchor}&before=5&after=5"
                        ))
                        .await?
                }
                "fetch" => {
                    client
                        .post_json(
                            &format!("/api/v1/projects/{project}/memory/fetch"),
                            &json!({
                                "observation_ids": args.get("observation_ids").cloned().unwrap_or_else(|| json!([])),
                                "summary_ids": args.get("summary_ids").cloned().unwrap_or_else(|| json!([])),
                                "prompt_ids": args.get("prompt_ids").cloned().unwrap_or_else(|| json!([])),
                            }),
                        )
                        .await?
                }
                "summaries" => {
                    client
                        .get_json(&format!("/api/v1/projects/{project}/memory/summaries?limit={lim}"))
                        .await?
                }
                "prompts" => {
                    client
                        .get_json(&format!("/api/v1/projects/{project}/memory/prompts?limit={lim}"))
                        .await?
                }
                other => anyhow::bail!("unknown mem_query action '{other}'"),
            }
        }
        "skills_list" => {
            let agent = args.get("agent").and_then(|v| v.as_str()).unwrap_or("");
            let status = args.get("status").and_then(|v| v.as_str()).unwrap_or("active");
            client
                .get_json(&format!(
                    "/api/v1/projects/{project}/skills?agent={agent}&status={status}"
                ))
                .await?
        }
        "skills_get" => {
            if let Some(slug) = args.get("slug").and_then(|v| v.as_str()) {
                let all = client
                    .get_json(&format!("/api/v1/projects/{project}/skills"))
                    .await?;
                let found = all["skills"]
                    .as_array()
                    .and_then(|arr| {
                        arr.iter()
                            .find(|s| s["slug"] == slug || s["id"] == slug)
                            .cloned()
                    })
                    .ok_or_else(|| anyhow::anyhow!("skill '{slug}' not found"))?;
                found
            } else {
                let rt = args.get("runtime").and_then(|v| v.as_str()).unwrap_or("all");
                client
                    .get_json(&format!(
                        "/api/v1/projects/{project}/skills/bundle?runtime={rt}"
                    ))
                    .await?
            }
        }
        "skills_propose" => {
            let title = require_str(args, "title")?;
            let body_md = require_str(args, "body_md")?;
            let desc = args
                .get("description")
                .and_then(|v| v.as_str())
                .unwrap_or(title);
            let reason = args
                .get("reason")
                .and_then(|v| v.as_str())
                .unwrap_or("Agent-proposed refinement");
            let author = args
                .get("author")
                .and_then(|v| v.as_str())
                .unwrap_or(&client.cfg.agent_name);
            if let Some(slug) = args.get("slug").and_then(|v| v.as_str()) {
                let patch_res = client
                    .patch_json(
                        &format!("/api/v1/projects/{project}/skills/{slug}"),
                        &json!({
                            "title": title,
                            "description": desc,
                            "body_md": body_md,
                            "target_agents": args.get("target_agents"),
                            "change_reason": reason,
                            "author": author
                        }),
                    )
                    .await;
                match patch_res {
                    Ok(v) => v,
                    Err(_) => {
                        client
                            .post_json(
                                &format!("/api/v1/projects/{project}/skills"),
                                &json!({
                                    "slug": slug,
                                    "title": title,
                                    "description": desc,
                                    "body_md": body_md,
                                    "target_agents": args.get("target_agents").cloned().unwrap_or_else(|| json!(["*"])),
                                    "source": "agent_proposed",
                                    "author": author,
                                    "change_reason": reason
                                }),
                            )
                            .await?
                    }
                }
            } else {
                client
                    .post_json(
                        &format!("/api/v1/projects/{project}/skills"),
                        &json!({
                            "title": title,
                            "description": desc,
                            "body_md": body_md,
                            "target_agents": args.get("target_agents").cloned().unwrap_or_else(|| json!(["*"])),
                            "source": "agent_proposed",
                            "author": author,
                            "change_reason": reason
                        }),
                    )
                    .await?
            }
        }
        "git_status" => {
            if args.get("push_local").and_then(|v| v.as_bool()).unwrap_or(true) {
                if let Ok(cwd) = std::env::current_dir() {
                    let _ = crate::git_sync::push_git_snapshot(client, &project, &cwd).await;
                }
            }
            client
                .get_json(&format!("/api/v1/projects/{project}/git"))
                .await?
        }
        other => anyhow::bail!("unknown MCP tool '{other}'"),
    };

    Ok(serde_json::to_string_pretty(&val)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_woken_agent_shares_and_saves_only_in_its_project() {
        let tmp = skein_core::test_dir::TestDir::new("mcp_inside");
        let project = tmp.join("project");
        std::fs::create_dir_all(project.join("notes")).unwrap();
        std::fs::write(tmp.join("key"), "secret").unwrap();
        std::fs::write(project.join("a.txt"), "a").unwrap();
        let ok = |path: &str| inside(&project, Path::new(path)).is_ok();
        assert!(ok("a.txt") && ok("notes/new.txt") && ok(project.join("a.txt").to_str().unwrap()));
        assert!(!ok("../key") && !ok(tmp.join("key").to_str().unwrap()) && !ok("../new.txt") && !ok("missing/new.txt"));
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(tmp.join("key"), project.join("link")).unwrap();
            std::os::unix::fs::symlink(tmp.join("later"), project.join("dangling")).unwrap();
            assert!(!ok("link") && !ok("dangling"));
        }
    }
}
