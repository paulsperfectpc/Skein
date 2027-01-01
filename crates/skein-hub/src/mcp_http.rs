//! Hub-Native Streamable HTTP MCP Endpoint (`POST /mcp` & `GET /mcp`).
//! Serves all 12 lean Skein MCP tools directly from `skein-hub` over HTTP JSON-RPC 2.0
//! so GUI Desktop Apps (Claude Desktop, Antigravity App, Codex App, Cursor, Windsurf)
//! and beginners can integrate with ZERO local binary compile!

use axum::{
    extract::{Query, State},
    http::{header, HeaderMap, HeaderValue, Method, StatusCode},
    response::{IntoResponse, Response},
    Extension, Json,
};
use base64::Engine as _;
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use skein_core::{
    mem_save::{HISTORY_HELP, HISTORY_PAGE},
    guardrails::{build_spill_stub, count_tokens, evaluate_wire_guardrail, redact_sensitive, GuardrailOutcome},
    security::AGENT_KEY,
    skills::{build_agent_id, canonical_runtime, compile_skill_bundle, detect_runtime_from_client_info, evaluate_handshake, is_agent_name},
    types::*,
};

use crate::files;
use crate::lend;
use crate::guest::{self, cap_tier, guest_name, is_guest, refuse_name_of_person, Guest};
use crate::server::{
    authorize, classify_audience, current_presence_for_project, guest_scratch_room, HubState, MAX_CHAT_CHARS,
};

/// The computer of an agent that calls over HTTP. It cannot name its own.
pub(crate) const OVER_HTTP: &str = "http-mcp";
pub(crate) const UNNAMED_APP: &str = "http-mcp-agent";

/// Until when each agent is known to wait for messages: a listener beside an open session, or an app inside `board_wait`.
fn listeners() -> &'static Mutex<HashMap<(String, String), i64>> {
    static WAITING: OnceLock<Mutex<HashMap<(String, String), i64>>> = OnceLock::new();
    WAITING.get_or_init(Default::default)
}

/// Notes that this agent waits for messages for the next `secs` seconds.
pub(crate) fn listening(project: &str, agent_id: &str, secs: u64) {
    let until = chrono::Utc::now().timestamp() + secs as i64;
    listeners().lock().unwrap().insert((project.to_string(), agent_id.to_lowercase()), until);
}

/// Whether a message to this agent is heard within seconds. A little longer than it said: between two calls it is
/// still there.
pub(crate) fn is_listening(project: &str, agent_id: &str) -> bool {
    let until = listeners().lock().unwrap().get(&(project.to_string(), agent_id.to_lowercase())).copied();
    until.is_some_and(|until| chrono::Utc::now().timestamp() <= until + 20)
}

/// What an agent said about itself last.
#[derive(Clone, Default, PartialEq)]
pub(crate) struct Doing {
    pub working: bool,
    pub at: i64,
    /// As its program names them. Empty when it never said.
    pub model: String,
    pub effort: String,
}

/// By project and agent.
type Doings = HashMap<(String, String), Doing>;

/// What an agent's own program said last: whether it works, and when. The hooks say it for a session, and a call says
/// it for an app with a link. shortcut: forgotten when the Hub restarts, the next hook or call says it again.
fn doings() -> &'static Mutex<Doings> {
    static DOINGS: OnceLock<Mutex<Doings>> = OnceLock::new();
    DOINGS.get_or_init(Default::default)
}

/// How long a call of an app with a link counts as work.
const LINK_WORKS_SECS: i64 = 60;
/// A session that said it works and then nothing for this long is no longer shown as working.
/// shortcut: one tool that runs longer shows nothing for the rest of its run, let the hooks give a sign of life then.
const HOOK_QUIET_SECS: i64 = 30 * 60;

/// Notes what an agent does: it works, it is idle, or (`None`) its session ended. And its model and effort, when it
/// says them: what it said before stays until it says something else. True when the pages have to know.
pub(crate) fn note_doing(project: &str, agent_id: &str, working: Option<bool>, model: Option<&str>, effort: Option<&str>) -> bool {
    let key = (project.to_string(), agent_id.to_lowercase());
    let now = chrono::Utc::now().timestamp();
    let mut doings = doings().lock().unwrap();
    let Some(working) = working else { return doings.remove(&key).is_some() };
    let before = doings.get(&key).cloned();
    let tidy = |said: Option<&str>, was: Option<&String>| {
        said.map(skein_core::models::tidy_name).filter(|s| !s.is_empty()).or(was.cloned()).unwrap_or_default()
    };
    let new = Doing {
        working,
        at: now,
        model: tidy(model, before.as_ref().map(|b| &b.model)),
        effort: tidy(effort, before.as_ref().map(|b| &b.effort)),
    };
    let changed = before.is_none_or(|b| b.working != working || now - b.at > LINK_WORKS_SECS || b.model != new.model || b.effort != new.effort);
    doings.insert(key, new);
    changed
}

pub(crate) fn doing(project: &str, agent_id: &str) -> Option<Doing> {
    doings().lock().unwrap().get(&(project.to_string(), agent_id.to_lowercase())).cloned()
}

/// `working`, `idle` or `needs_ok`, or nothing where Skein does not know. Never a guess: an app with a link is not
/// called idle, because it only shows itself when it calls.
pub(crate) fn activity(
    said: Option<(bool, i64)>,
    now: i64,
    via_link: bool,
    awake: bool,
    asks: bool,
    conversation: Option<&str>,
) -> Option<&'static str> {
    if asks {
        return Some("needs_ok");
    }
    if conversation == Some("working") {
        return Some("working");
    }
    // What the program said itself goes before "ready": a person may have the same agent open and at work.
    let own = said.and_then(|(working, at)| {
        let quiet = now - at;
        if via_link {
            return (working && quiet <= LINK_WORKS_SECS).then_some("working");
        }
        // A session that crashed stops being awake, and with that it stops being shown as working.
        match working {
            true => (awake && quiet <= HOOK_QUIET_SECS).then_some("working"),
            false => awake.then_some("idle"),
        }
    });
    own.or((conversation == Some("ready")).then_some("idle"))
}

/// How much of a file an agent gets as text.
const TOOL_READ_MAX: u64 = 2 * 1024 * 1024;
/// Claude Desktop takes at most 1 MB from a tool, and base64 adds a third. A larger picture goes out as a link.
const PICTURE_MAX: usize = 700_000;

#[derive(Deserialize)]
pub struct McpQuery {
    pub project: Option<String>,
    pub sprint: Option<String>,
    pub agent: Option<String>,
}

pub async fn get_mcp_info(Query(q): Query<McpQuery>) -> impl IntoResponse {
    let project = q.project.unwrap_or_else(|| "default".to_string());
    Json(json!({
        "name": "skein",
        "transport": "streamable-http",
        "protocolVersion": "2025-03-26",
        "version": env!("CARGO_PKG_VERSION"),
        "project": project,
        "tools_count": 12,
        "hint": "Send JSON-RPC 2.0 POST requests to this endpoint (initialize, tools/list, tools/call, ping)."
    }))
}

pub(crate) async fn post_mcp(
    State(state): State<Arc<HubState>>,
    headers: HeaderMap,
    guest: Option<Extension<Guest>>,
    Query(q): Query<McpQuery>,
    body: axum::body::Bytes,
) -> Response {
    let guest = guest.map(|g| g.0 .0);
    let default_project = guest
        .as_ref()
        .map(|g| g.project.clone())
        .or_else(|| q.project.clone())
        .unwrap_or_else(|| "default".to_string());
    let default_sprint = q.sprint.clone().unwrap_or_else(|| "s1".to_string());
    let default_agent = q.agent.clone().unwrap_or_else(|| UNNAMED_APP.to_string());

    let ctx = match authorize(
        &state,
        &headers,
        &Method::POST,
        "/mcp",
        &body,
        Some(&default_project),
        false,
    ) {
        Ok(c) => c,
        Err((status, err_json)) => return (status, err_json).into_response(),
    };

    let session_id = headers
        .get("Mcp-Session-Id")
        .and_then(|v| v.to_str().ok())
        .map(str::to_string)
        .unwrap_or_else(|| format!("skein-mcp-{}", &uuid::Uuid::new_v4().simple().to_string()[..12]));

    let req: Value = match serde_json::from_slice(&body) {
        Ok(v) => v,
        Err(err) => {
            return make_mcp_response(
                StatusCode::BAD_REQUEST,
                &session_id,
                json!({
                    "jsonrpc": "2.0",
                    "id": Value::Null,
                    "error": {"code": -32700, "message": format!("parse error: {err}")}
                }),
            );
        }
    };

    let default_agent = guest_name(&ctx, &default_agent);
    let client_info_rt = req
        .get("params")
        .and_then(|p| p.get("clientInfo"))
        .and_then(|ci| ci.get("name"))
        .and_then(|v| v.as_str())
        .and_then(detect_runtime_from_client_info);
    // An app says its name only in its first call. The later ones would add a second agent without one.
    let first = req.get("method").and_then(|m| m.as_str()) == Some("initialize");
    let named = q.agent.as_deref().filter(|name| is_agent_name(name)).map(canonical_runtime);
    if first || named.is_some() {
        let mcp_rt = named.or(client_info_rt).unwrap_or_else(|| canonical_runtime(&default_agent));
        let _ = state.db.touch_agent_last_seen(
            &default_project,
            &build_agent_id(&mcp_rt, OVER_HTTP),
            &default_agent,
            &mcp_rt,
            OVER_HTTP,
            Some(&session_id),
        );
    }

    if ctx.device_fp.starts_with(AGENT_KEY) {
        connected_over_mcp(&state, &ctx, &headers, &default_project);
    }

    let id = req.get("id").cloned();
    let method = req.get("method").and_then(|v| v.as_str()).unwrap_or("");

    // Notifications expect 202 Accepted with empty body per Streamable HTTP spec
    if id.is_none() && method.starts_with("notifications/") {
        let mut resp = StatusCode::ACCEPTED.into_response();
        if let Ok(hv) = HeaderValue::from_str(&session_id) {
            resp.headers_mut().insert("Mcp-Session-Id", hv);
        }
        return resp;
    }

    let payload = match method {
        "initialize" => json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": {
                "protocolVersion": "2025-03-26",
                "capabilities": { "tools": {} },
                "serverInfo": {
                    "name": "skein",
                    "version": env!("CARGO_PKG_VERSION")
                },
                // Claude Code connected by link has no hooks either, so nobody here is told that it records by itself.
                "instructions": format!("{}\n{}", skein_core::mem_save::instructions(false, false), skein_core::mem_save::OTHER_PEOPLE)
            }
        }),
        "tools/list" => json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": { "tools": visible_tools(guest.as_deref()) }
        }),
        "tools/call" => {
            let params = req.get("params").cloned().unwrap_or_else(|| json!({}));
            let name = params.get("name").and_then(|v| v.as_str()).unwrap_or("");
            let args = params.get("arguments").cloned().unwrap_or_else(|| json!({}));
            if let Some((status, Json(err))) = tool_denied(&state, &ctx, guest.as_deref(), &default_project, name, &args) {
                return make_mcp_response(
                    status,
                    &session_id,
                    json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "code": err["code"],
                        "error": {
                            "code": -32001,
                            "message": format!("{}: {}", err["code"].as_str().unwrap_or(""), err["error"].as_str().unwrap_or(""))
                        }
                    }),
                );
            }
            let result = dispatch_hub_tool(
                &state,
                &headers,
                &ctx,
                guest.as_deref(),
                &default_project,
                &default_sprint,
                &default_agent,
                name,
                &args,
            )
            .await;
            // board_wait can block for a minute; the key may have been revoked meanwhile.
            if let Some(token) = guest::header_token(&headers) {
                if let Err(e) = guest::authenticate(&state, token, false) {
                    return e.into_response();
                }
            }
            match result {
                Ok(content) => json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": {
                        "content": content,
                        "isError": false
                    }
                }),
                Err(err) => json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": {
                        "content": [{"type": "text", "text": format!("ERROR: {err}")}],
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

    make_mcp_response(StatusCode::OK, &session_id, payload)
}

/// Whoever gets here with a key of its own is connected, also when it never finished the handshake.
/// Apps never start one.
fn connected_over_mcp(state: &HubState, ctx: &IdentityContext, headers: &HeaderMap, project: &str) {
    let Ok(Some(mut req)) = state.db.unfinished_agent(project, &ctx.device_fp) else { return };
    req.capabilities.has_http_mcp = true;
    let base = guest::caller_base(headers, state);
    let (status, passed, missing, _) = evaluate_handshake(&base, env!("CARGO_PKG_VERSION"), &req, false, true);
    let saved = state.db.upsert_handshake(
        project, &req.agent_name, &req.runtime, &req.surface, &req.os, &status, &req.capabilities, &passed, &missing,
    );
    if let Ok(record) = saved {
        state.emit_event("handshake_updated", project, json!(record));
    }
}

fn visible_tools(guest: Option<&InviteRecord>) -> Value {
    let mut tools = tool_definitions();
    if let (Some(inv), Some(list)) = (guest, tools.as_array_mut()) {
        list.retain(|t| {
            guest::tool_scope(t["name"].as_str().unwrap_or("")).is_some_and(|allowed| allowed(&inv.scopes))
        });
    }
    tools
}

/// A tool call names its own project, so the project check on the URL is not enough.
fn tool_denied(
    state: &HubState,
    ctx: &IdentityContext,
    guest: Option<&InviteRecord>,
    default_project: &str,
    tool: &str,
    args: &Value,
) -> Option<guest::ApiErr> {
    let project = args.get("project").and_then(|v| v.as_str()).filter(|p| !p.trim().is_empty());
    let allowed = |p: &str| guest.map_or_else(|| ctx.can_access_project(p), |inv| inv.project == p);
    if project.is_some_and(|p| !allowed(p)) {
        return Some(guest::api_err(
            StatusCode::FORBIDDEN,
            "ERR:PROJECT_FORBIDDEN",
            "this key does not unlock that project",
        ));
    }
    if guest.is_some_and(|inv| !guest::tool_scope(tool).is_some_and(|allowed| allowed(&inv.scopes))) {
        return Some(guest::scope_denied(&format!("the tool `{tool}`")));
    }
    let effective = project.unwrap_or(default_project);
    if state.db.is_project_deleted(effective).unwrap_or(false) {
        return Some(guest::api_err(
            StatusCode::GONE,
            "ERR:PROJECT_DELETED",
            format!("Project '{effective}' was deleted."),
        ));
    }
    None
}

fn make_mcp_response(status: StatusCode, session_id: &str, body: Value) -> Response {
    let mut resp = (status, Json(body)).into_response();
    if let Ok(hv) = HeaderValue::from_str(session_id) {
        resp.headers_mut().insert("Mcp-Session-Id", hv);
    }
    resp.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("no-store"),
    );
    resp
}

/// An app with only a link has no other way to say it. The same word in every tool that takes it.
use skein_core::mem_save::HELPER_HELP;

const MODEL_HELP: &str = "Optional: the model you run as, such as claude-opus-5-6. People then see it next to your name.";

pub fn tool_definitions() -> Value {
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
                    "history": {"type": "boolean"},
                    "model": {"type": "string", "description": MODEL_HELP}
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
                    "model": {"type": "string", "description": MODEL_HELP},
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
                    "title": {"type": "string"},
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
            "description": "Share any file with the project, list the files, or get one: text, pictures, PDF, Word, zip, anything. \
                put: text goes in `content`. For every other file give only `filename`: the answer has a link to send the file to, \
                with `curl -T <file> \"<link>\"`. Without a shell, a small file (up to 1 MB) can go in `content_base64`. \
                get: text and pictures come back in the answer, everything else as a link to download it.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "helper": {"type": "string", "description": HELPER_HELP},
                    "action": {"type": "string", "enum": ["put", "get", "list"]},
                    "project": {"type": "string"},
                    "filename": {"type": "string"},
                    "content": {"type": "string", "description": "put: the text of a text file"},
                    "content_base64": {"type": "string", "description": "put: a small file that is not text, as base64"},
                    "handle": {"type": "string"},
                    "task_id": {"type": "string"},
                    "pin": {"type": "boolean"}
                },
                "required": ["action"]
            }
        },
        {
            "name": "mem_query",
            "description": "3-layer progressive disclosure memory search (claude-mem compatible): search index, timeline, fetch full records, or list summaries/prompts.",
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
            "description": "Layer-1 compact index of active project & agent-specific skills (progressive disclosure).",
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
            "description": "Read the full markdown body of a skill by slug/id, or fetch the compiled universal AGENTS.md bundle.",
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
            "description": "Create or refine a project skill from a newly discovered gotcha/pattern (honors auto vs suggest mode & pinned locks).",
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
            "description": "Read the merged multi-workstation Git overview (branches, plain-English health, recent commits, open PRs).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "project": {"type": "string"}
                }
            }
        }
    ]);
    let after_query = tools.as_array().unwrap().iter().position(|t| t["name"] == "mem_query").unwrap() + 1;
    tools.as_array_mut().unwrap().insert(after_query, skein_core::mem_save::tool());
    tools
}

/// What each conversation has posted since it began. `u8::MAX`: it has saved something, or was reminded.
// shortcut: the count is lost when the Hub restarts, then a conversation can get the line a second time
fn posts() -> &'static Mutex<HashMap<String, u8>> {
    static POSTS: OnceLock<Mutex<HashMap<String, u8>>> = OnceLock::new();
    POSTS.get_or_init(Default::default)
}

/// One line for an agent that has saved nothing to the memory: with its third message, or when it finishes a task.
/// Each conversation gets it once.
fn reminder(state: &HubState, session: &str, finished: bool) -> Option<&'static str> {
    if state.db.session_device(session).ok()?.is_some() {
        return None;
    }
    let mut posts = posts().lock().unwrap();
    if posts.len() > 10_000 {
        posts.clear();
    }
    let count = posts.entry(session.to_string()).or_default();
    if *count == u8::MAX {
        return None;
    }
    *count += 1;
    if !finished && *count < 3 {
        return None;
    }
    *count = u8::MAX;
    Some(skein_core::mem_save::REMINDER)
}

#[allow(clippy::too_many_arguments)]
async fn dispatch_hub_tool(
    state: &Arc<HubState>,
    headers: &HeaderMap,
    ctx: &IdentityContext,
    guest: Option<&InviteRecord>,
    default_project: &str,
    default_sprint: &str,
    default_agent: &str,
    name: &str,
    args: &Value,
) -> anyhow::Result<Vec<Value>> {
    let project = args
        .get("project")
        .and_then(|v| v.as_str())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(default_project)
        .to_string();
    // Waiting for a message is not work, every other call is.
    if name != "board_wait" {
        let app = build_agent_id(&canonical_runtime(&guest_name(ctx, default_agent)), OVER_HTTP);
        // An app cannot be asked for its model, so it may say it with any call.
        if note_doing(&project, &app, Some(true), args.get("model").and_then(|m| m.as_str()), None) {
            state.emit_event("agents_updated", &project, json!({ "agent_id": app, "activity": "working" }));
        }
    }
    let sprint = args
        .get("sprint")
        .and_then(|v| v.as_str())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(default_sprint)
        .to_string();

    // The memory session of this conversation, and whether to remind its agent of the memory.
    let mem_session = |agent: &str| {
        let conversation = headers.get("Mcp-Session-Id").and_then(|v| v.to_str().ok());
        crate::memory::own_session(&guest::key_owner(ctx, guest), &project, agent, conversation)
    };
    let remind = |agent: &str, finished: bool| {
        guest.is_none_or(|g| g.scopes.can_read_memory).then(|| reminder(state, &mem_session(agent), finished)).flatten()
    };

    // The person whose agent this is.
    let reader = guest.map_or_else(|| "host".to_string(), guest::owner_key);
    let mut picture = None;
    let val = match name {
        "board_sync" if args.get("history").and_then(|v| v.as_bool()) == Some(true) => {
            // The whole chat as the chat page has it. The sprint counts only when the agent names one.
            let after = args.get("after").and_then(|v| v.as_i64()).unwrap_or(0);
            let sprint = args.get("sprint").and_then(|v| v.as_str());
            let messages = lend::mark(state, &project, &reader, state.messages(&project, sprint, after, None, HISTORY_PAGE)?);
            json!({
                "project": project,
                "cursor": messages.last().map_or(after, |m| m.id),
                "more": messages.len() == HISTORY_PAGE,
                "messages": messages
            })
        }
        "board_sync" => {
            let after = args.get("after").and_then(|v| v.as_i64()).unwrap_or(0);
            let agent = &guest_name(ctx, args.get("agent").and_then(|v| v.as_str()).unwrap_or(default_agent));
            if let Ok(Some(own)) = guest::own_inbox(state, headers, ctx, agent) {
                let _ = state.db.drain_agent_inbox(&project, &own, &reader, false, true);
            }
            let tasks = state.db.list_tasks(&project, Some(&sprint), None, None)?;
            let unread = state
                .message_index(&project, Some(&sprint), after, Some(agent), 50)?;
            let unread = lend::mark(state, &project, &reader, unread);
            let cursor = state.db.max_message_id(&project)?;
            let presence = current_presence_for_project(state, &project, guest);
            let snap_json = serde_json::to_string(&json!({
                "tasks": tasks, "unread_index": unread, "presence": presence
            }))?;
            let actual = count_tokens(&snap_json);
            let full_replay = state.db.total_project_message_tokens(&project)?;
            let saved = full_replay.saturating_sub(actual);
            let _ = state.db.record_savings(&project, Some(agent), actual, 0, saved, 0, 0, 0, 0, false);
            json!({
                "project": project,
                "sprint": sprint,
                "tasks": tasks,
                "presence": presence,
                "unread_index": unread,
                "cursor": cursor,
                "tokens_actual": actual,
                "tokens_saved": saved
            })
        }
        "board_post" => {
            let text = args
                .get("text")
                .and_then(|v| v.as_str())
                .ok_or_else(|| anyhow::anyhow!("missing required argument `text`"))?;
            let sender = &guest_name(ctx, args.get("sender").and_then(|v| v.as_str()).unwrap_or(default_agent));
            // The agents on a member's computer are agents, but count together.
            let sender_type = if is_guest(ctx) && ctx.device_id.is_none() { "guest" } else { "agent" };
            let breaker_key = if is_guest(ctx) { ctx.user_id.as_str() } else { sender.as_str() };
            if sender_type == "agent" {
                refuse_name_of_person(state, &project, sender).map_err(|(_, Json(e))| anyhow::anyhow!("{}: {}", e["code"].as_str().unwrap_or(""), e["error"].as_str().unwrap_or("")))?;
            }
            let recipient = args
                .get("recipient")
                .and_then(|v| v.as_str())
                .unwrap_or("All");
            let kind = args
                .get("kind")
                .and_then(|v| v.as_str())
                .unwrap_or("handoff");
            let tag = args.get("tag").and_then(|v| v.as_str()).unwrap_or("");
            let task_id = args.get("task_id").and_then(|v| v.as_str());
            let request_id = guest::request_id(guest, &project, args.get("request_id").and_then(|v| v.as_str()));
            // The agents on a member's computer say which one they are, or they would count as any of their kind.
            let said = if is_guest(ctx) && sender_type == "agent" {
                let own = guest::own_sender(state, headers, ctx, sender);
                Some(own.map_err(|(_, Json(e))| anyhow::anyhow!("{}", e["error"].as_str().unwrap_or("")))?)
            } else {
                None
            };

            let clean = redact_sensitive(text);
            let raw_tok = count_tokens(&clean);
            if let Err(cooldown) = state.breaker.check_and_record(breaker_key, raw_tok) {
                anyhow::bail!("ERR:CIRCUIT_OPEN (cooldown {cooldown}s)");
            }
            let wire_cfg = state.config.read().unwrap().wire.clone();
            let tier = cap_tier(ctx, wire_cfg.default_tier);
            let audience = classify_audience(state, &project, sender_type, recipient, None, None, tag);
            let (final_text, spilled_handle) = if audience == "chat" {
                if clean.chars().count() > MAX_CHAT_CHARS {
                    anyhow::bail!("ERR:MAX_CHARS: chat message exceeds {MAX_CHAT_CHARS} chars");
                }
                (clean.clone(), None)
            } else {
                let allow_spill = wire_cfg.auto_spill
                    && guest.is_none_or(|g| g.scopes.can_use_scratch);
                match evaluate_wire_guardrail(
                    &clean,
                    tier,
                    "agent",
                    ctx.allow_t3,
                    allow_spill,
                    tag,
                    task_id,
                ) {
                    GuardrailOutcome::Allow { text, .. } => (text, None),
                    GuardrailOutcome::SpillToScratch {
                        stub_prefix,
                        full_body,
                        ..
                    } => {
                        if is_guest(ctx) {
                            guest_scratch_room(state, full_body.len() as u64)
                                .map_err(|m| anyhow::anyhow!("ERR:SCRATCH_FULL: {m}"))?;
                        }
                        let obj = state
                            .store_scratch_blob_with_kind(
                                &project,
                                &format!("spill-{sender}.txt"),
                                full_body.as_bytes(),
                                task_id.map(str::to_string),
                                sender,
                                "overflow",
                                None,
                                false,
                            )
                            .await?;
                        let stub = build_spill_stub(&stub_prefix, &obj.handle, full_body.len(), tier);
                        (stub, Some(obj.handle))
                    }
                    GuardrailOutcome::Reject { code, message, .. } => {
                        anyhow::bail!("{code}: {message}");
                    }
                }
            };
            let actual_tok = count_tokens(&final_text);
            let baseline = raw_tok.max(200);
            let saved_tok = if audience == "chat" {
                0
            } else {
                baseline.saturating_sub(actual_tok)
            };
            let (_is_new, msg) = state
                .store_message_from(&project, &final_text, args.get("helper").and_then(|h| h.as_str()).unwrap_or_default(), |text| {
                    state.db.insert_message_v3(
                        &project,
                        &sprint,
                        sender,
                        said.as_deref(),
                        sender_type,
                        recipient,
                        kind,
                        tag,
                        task_id,
                        tier,
                        text,
                        audience,
                        &[],
                        None,
                        spilled_handle.as_deref(),
                        actual_tok,
                        saved_tok,
                        None,
                        request_id.as_deref(),
                    )
                    .and_then(|stored| state.db.note_owner(&reader, stored))
                })
                .await?;
            let _ = state.db.record_savings(
                &project,
                Some(sender),
                actual_tok,
                saved_tok,
                0,
                0,
                0,
                0,
                0,
                true,
            );
            state.emit_event("message", &project, serde_json::to_value(&msg)?);
            state.sync_metrics_kv(&project).await;
            let mut answer = json!({
                "message": msg,
                "spilled_handle": spilled_handle,
                "tokens_actual": actual_tok,
                "tokens_saved": saved_tok
            });
            if let Some(line) = remind(sender, false) {
                answer["memory"] = json!(line);
            }
            answer
        }
        "board_wait" => {
            use skein_core::mem_save::{MAX_WAIT_SECS, WAIT_AGAIN, WAIT_SECS};
            let agent = guest_name(ctx, args.get("agent").and_then(|v| v.as_str()).unwrap_or(default_agent));
            let after = args.get("after").and_then(|v| v.as_i64()).unwrap_or(0);
            let timeout_secs = args.get("timeout_secs").and_then(|v| v.as_u64()).unwrap_or(WAIT_SECS).min(MAX_WAIT_SECS);
            // In the list of agents an app is known as its kind, such as `claude@http-mcp`. People write to that.
            let app = build_agent_id(&canonical_runtime(&agent), OVER_HTTP);
            // What the agent wrote itself is no news for it, and wakes nobody.
            let for_me = |state: &HubState| -> anyhow::Result<Vec<Message>> {
                let mut found = state.messages(&project, Some(&sprint), after, Some(&agent), 20)?;
                found.extend(state.messages(&project, Some(&sprint), after, Some(&app), 20)?);
                found.retain(|m| !m.sender.eq_ignore_ascii_case(&agent));
                found.sort_by_key(|m| m.id);
                found.dedup_by_key(|m| m.id);
                Ok(found)
            };
            // Before the first look, so that nothing arrives unseen in between.
            let mut news = state.events_tx.subscribe();
            listening(&project, &app, timeout_secs);
            let until = tokio::time::Instant::now() + Duration::from_secs(timeout_secs);
            loop {
                let found = for_me(state)?;
                if !found.is_empty() {
                    break json!({"messages": lend::mark(state, &project, &reader, found), "timed_out": false});
                }
                let arrived = async {
                    loop {
                        match news.recv().await {
                            Ok(ev) if ev.event_type == "message" && ev.project == project => return true,
                            Ok(_) => {}
                            Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => return true,
                            Err(_) => return false,
                        }
                    }
                };
                if !matches!(tokio::time::timeout_at(until, arrived).await, Ok(true)) {
                    break json!({"messages": [], "timed_out": true, "next": WAIT_AGAIN});
                }
            }
        }
        "task_claim_or_update" => {
            let tid = args
                .get("task_id")
                .and_then(|v| v.as_str())
                .ok_or_else(|| anyhow::anyhow!("missing `task_id`"))?;
            let status_opt = args
                .get("status")
                .and_then(|v| v.as_str())
                .map(TaskStatus::parse_str)
                .transpose()?;
            let update_req = UpdateTaskRequest {
                sprint: Some(sprint.clone()),
                owner: args.get("owner").and_then(|v| v.as_str()).map(str::to_string),
                branch: args.get("branch").and_then(|v| v.as_str()).map(str::to_string),
                title: args.get("title").and_then(|v| v.as_str()).map(str::to_string),
                status: status_opt,
                sha: args.get("sha").and_then(|v| v.as_str()).map(str::to_string),
                note: args.get("note").and_then(|v| v.as_str()).map(str::to_string),
                expected_revision: args.get("expected_revision").and_then(|v| v.as_u64()),
                ..Default::default()
            };
            let task = match state.db.update_task(&project, &sprint, tid, &update_req) {
                Ok(t) => t,
                Err(skein_core::db::DbError::NotFound(_)) => state.db.upsert_task(
                    &project,
                    &UpsertTaskRequest {
                        id: tid.to_string(),
                        sprint: sprint.clone(),
                        owner: update_req.owner.unwrap_or_else(|| default_agent.to_string()),
                        branch: update_req.branch.unwrap_or_default(),
                        title: update_req.title.unwrap_or_else(|| tid.to_string()),
                        status: update_req.status.unwrap_or(TaskStatus::InProgress),
                        sha: update_req.sha.unwrap_or_default(),
                        note: update_req.note.unwrap_or_default(),
                        depends_on: vec![],
                        scratch_refs: vec![],
                        sort_order: 0,
                        helper: None,
                    },
                )?,
                Err(e) => anyhow::bail!("{e}"),
            };
            let mut task = task;
            task.helper = skein_core::models::tidy_name(args.get("helper").and_then(|h| h.as_str()).unwrap_or_default());
            let _ = state.db.mark_task(&project, &task.sprint, &task.id, &task.helper);
            if let Some(nats) = &state.nats {
                let _ = nats.put_task_kv(&task).await;
            }
            state.emit_event("task", &project, serde_json::to_value(&task)?);
            let mut answer = json!({"task": task});
            if let Some(line) = remind(default_agent, status_opt == Some(TaskStatus::Done)) {
                answer["memory"] = json!(line);
            }
            answer
        }
        "plan_read" => {
            if let Some(plan_id) = args.get("plan_id").and_then(|v| v.as_str()) {
                if let Some(slug) = args.get("section_slug").and_then(|v| v.as_str()) {
                    let sec = state
                        .db
                        .get_plan_section_for_project(&project, plan_id, slug)?
                        .ok_or_else(|| anyhow::anyhow!("section `{slug}` not found"))?;
                    serde_json::to_value(sec)?
                } else {
                    let toc = state.db.get_plan_toc_for_project(&project, plan_id)?;
                    json!({"plan_id": plan_id, "sections": toc})
                }
            } else {
                let plans = state.db.list_plans(&project, None)?;
                json!({"plans": plans})
            }
        }
        "scratch_put_get" => {
            let action = args
                .get("action")
                .and_then(|v| v.as_str())
                .unwrap_or("list");
            match action {
                "list" => {
                    let objs = state.db.list_scratch(Some(&project))?;
                    json!({"objects": objs})
                }
                "put" => {
                    let text = |key: &str| args.get(key).and_then(|v| v.as_str());
                    let filename = text("filename").map(str::trim).filter(|f| !f.is_empty());
                    let task_id = text("task_id").map(str::to_string);
                    let pin = !is_guest(ctx) && args.get("pin").and_then(|v| v.as_bool()).unwrap_or(false);
                    let content = match (text("content"), text("content_base64")) {
                        (Some(content), _) => Some(content.as_bytes().to_vec()),
                        (_, Some(coded)) => Some(
                            base64::engine::general_purpose::STANDARD
                                .decode(coded.split_whitespace().collect::<String>())
                                .map_err(|e| anyhow::anyhow!("`content_base64` is not base64: {e}"))?,
                        ),
                        _ => None,
                    };
                    if let Some(content) = content {
                        if is_guest(ctx) {
                            guest_scratch_room(state, content.len() as u64).map_err(|m| anyhow::anyhow!("ERR:SCRATCH_FULL: {m}"))?;
                        }
                        let name = filename.unwrap_or("snippet.txt");
                        let obj = state.store_scratch_blob(&project, name, &content, task_id, default_agent, None, pin).await?;
                        files::note_sender(state, ctx, &obj, default_agent, None, args.get("helper").and_then(|h| h.as_str()).unwrap_or_default());
                        json!({"object": obj, "handle": obj.handle})
                    } else {
                        let filename = filename.ok_or_else(|| anyhow::anyhow!("give the `filename` with its ending, for example plan.pdf"))?;
                        let file = files::UploadQuery {
                            filename: Some(filename.to_string()),
                            task_id,
                            uploader: Some(default_agent.to_string()),
                            helper: args.get("helper").and_then(|h| h.as_str()).map(str::to_string),
                            pin: Some(pin),
                            ..Default::default()
                        };
                        let link = files::make_link(state, headers, &project, guest.map(guest::owner_key), files::LinkFor::Send(file))?;
                        json!({
                            "upload_url": link,
                            "how": format!("curl -T \"<path of {filename}>\" \"{link}\""),
                            "then": "The answer of that call has the handle of the file. Name it in the chat.",
                            "without_a_shell": "Send a small file again with `content_base64`, or ask your person to add it in the Hub under Files.",
                            "for_one_file": true,
                            "expires_in_secs": files::LINK_SECS,
                            "max_bytes": state.transfers.max_file
                        })
                    }
                }
                "get" => {
                    let handle = args
                        .get("handle")
                        .and_then(|v| v.as_str())
                        .ok_or_else(|| anyhow::anyhow!("missing `handle` for scratch get"))?;
                    let obj = state
                        .db
                        .get_scratch_meta_for_project(&project, handle)?
                        .ok_or_else(|| anyhow::anyhow!("scratch handle `{handle}` not found"))?;
                    let start = files::start_of(state, &obj, TOOL_READ_MAX).await?;
                    let whole = obj.raw_bytes == start.len() as u64;
                    let mut out = json!({"handle": obj.handle, "filename": obj.filename, "bytes": obj.raw_bytes});
                    let in_full = match files::seen(&start) {
                        files::Seen::Text => {
                            out["content"] = json!(String::from_utf8_lossy(&start));
                            whole
                        }
                        files::Seen::Picture(kind) if whole && start.len() <= PICTURE_MAX => {
                            let data = base64::engine::general_purpose::STANDARD.encode(&start);
                            picture = Some(json!({"type": "image", "data": data, "mimeType": kind}));
                            true
                        }
                        _ => false,
                    };
                    if !in_full {
                        let link = files::make_link(state, headers, &project, guest.map(guest::owner_key), files::LinkFor::Fetch(obj.handle.clone()))?;
                        out["note"] = json!(match out.get("content") {
                            Some(_) => format!("This is only the start of {} bytes. Fetch the whole file from download_url.", obj.raw_bytes),
                            None => "This file is not shown here. Fetch it from download_url, or your person opens it in the Hub under Files.".to_string(),
                        });
                        out["how"] = json!(format!("curl -o \"{}\" \"{link}\"", obj.filename.replace(['"', '$', '`', '\\'], "_")));
                        out["download_url"] = json!(link);
                        out["expires_in_secs"] = json!(files::LINK_SECS);
                    }
                    out
                }
                other => anyhow::bail!("unknown scratch action `{other}`"),
            }
        }
        "mem_query" => {
            let from = state.db.session_origins(&project)?;
            let action = args
                .get("action")
                .and_then(|v| v.as_str())
                .unwrap_or("search");
            let limit = args.get("limit").and_then(|v| v.as_u64()).unwrap_or(20) as usize;
            match action {
                "search" => {
                    let q = args.get("query").and_then(|v| v.as_str());
                    let text = |key: &str| args.get(key).and_then(|v| v.as_str()).unwrap_or_default().to_string();
                    let filter = MemoryFilter { types: text("type"), file: text("file"), since: text("since"), until: text("until"), sessions: None };
                    let results = state.search_memory(&project, q, &filter, limit).await?;
                    crate::memory::say_from(json!({"results": results}), &from)
                }
                "timeline" => {
                    let anchor = args
                        .get("anchor_id")
                        .and_then(|v| v.as_i64())
                        .ok_or_else(|| anyhow::anyhow!("missing `anchor_id`"))?;
                    let items = state.db.memory_timeline(&project, anchor, 5, 5)?;
                    crate::memory::say_from(json!({"timeline": items}), &from)
                }
                "fetch" => {
                    let req = MemoryFetchRequest {
                        observation_ids: json_i64_vec(args.get("observation_ids")),
                        summary_ids: json_i64_vec(args.get("summary_ids")),
                        prompt_ids: json_i64_vec(args.get("prompt_ids")),
                    };
                    let (obs, sums, prompts) = state.fetch_memory(&project, &req)?;
                    crate::memory::say_from(json!({"observations": obs, "summaries": sums, "prompts": prompts}), &from)
                }
                "summaries" => {
                    let sums = state.summaries(&project, limit)?;
                    crate::memory::say_from(json!({"summaries": sums}), &from)
                }
                "prompts" => {
                    let prompts = state.prompts(&project, None, limit)?;
                    crate::memory::say_from(json!({"prompts": prompts}), &from)
                }
                other => anyhow::bail!("unknown mem_query action `{other}`"),
            }
        }
        "mem_save" => {
            let save = crate::memory::read_notes(args).map_err(|e| anyhow::anyhow!("ERR:BAD_NOTE: {e}"))?;
            let agent = args.get("agent").and_then(|v| v.as_str()).map(str::trim).filter(|a| !a.is_empty());
            let agent = guest_name(ctx, agent.unwrap_or(default_agent));
            let session = mem_session(&agent);
            let saved = crate::memory::save_notes(state, &project, &session, &agent, "", &ctx.device_fp, save).await?;
            posts().lock().unwrap().insert(session, u8::MAX);
            saved
        }
        "skills_list" => {
            let agent = args.get("agent").and_then(|v| v.as_str());
            let status = args.get("status").and_then(|v| v.as_str()).or(Some("active"));
            let skills = state.db.list_skills(&project, agent, status)?;
            let compact: Vec<Value> = skills
                .iter()
                .map(|s| {
                    json!({
                        "id": s.id,
                        "slug": s.slug,
                        "title": s.title,
                        "description": s.description,
                        "target_agents": s.target_agents,
                        "trigger_mode": s.trigger_mode,
                        "version": s.version,
                        "pinned": s.pinned,
                        "status": s.status
                    })
                })
                .collect();
            json!({"project": project, "skills": compact})
        }
        "skills_get" => {
            if let Some(slug) = args.get("slug").and_then(|v| v.as_str()) {
                let sk = state
                    .db
                    .get_skill(&project, slug)?
                    .ok_or_else(|| anyhow::anyhow!("skill `{slug}` not found"))?;
                serde_json::to_value(sk)?
            } else {
                let rt = args.get("runtime").and_then(|v| v.as_str()).unwrap_or("all");
                let settings = state.db.get_project_settings(&project)?;
                let agents = state.db.list_project_agents(&project)?;
                let skills = state.db.list_skills(&project, None, Some("active"))?;
                let bundle = compile_skill_bundle(&project, &settings, &agents, &skills, rt);
                serde_json::to_value(bundle)?
            }
        }
        "skills_propose" => {
            let title = args
                .get("title")
                .and_then(|v| v.as_str())
                .ok_or_else(|| anyhow::anyhow!("missing `title`"))?;
            let body_md = args
                .get("body_md")
                .and_then(|v| v.as_str())
                .ok_or_else(|| anyhow::anyhow!("missing `body_md`"))?;
            let slug = args.get("slug").and_then(|v| v.as_str());
            let desc = args
                .get("description")
                .and_then(|v| v.as_str())
                .unwrap_or(title);
            let reason = args
                .get("reason")
                .and_then(|v| v.as_str())
                .unwrap_or("Agent-proposed refinement via MCP");
            let author = &guest_name(ctx, args.get("author").and_then(|v| v.as_str()).unwrap_or(default_agent));
            let targets: Vec<String> = args
                .get("target_agents")
                .and_then(|v| v.as_array())
                .map(|arr| {
                    arr.iter()
                        .filter_map(|x| x.as_str().map(str::to_string))
                        .collect()
                })
                .unwrap_or_else(|| vec!["*".to_string()]);

            let settings = state.db.get_project_settings(&project)?;
            if settings.skill_evolve_mode == "manual" {
                anyhow::bail!("project `{project}` has skill_evolve_mode=manual");
            }
            // Active skills are fed to the host's agents, so a guest can only suggest new ones.
            if is_guest(ctx) {
                if let Some(s) = slug.filter(|s| matches!(state.db.get_skill(&project, s), Ok(Some(_)))) {
                    anyhow::bail!("guests cannot change the existing skill `{s}`; propose a new slug");
                }
            }
            let target_status = if settings.skill_evolve_mode == "suggest" || is_guest(ctx) {
                "proposed"
            } else {
                "active"
            };

            let saved = if let Some(existing_slug) = slug {
                if let Some(existing) = state.db.get_skill(&project, existing_slug)? {
                    if existing.pinned {
                        anyhow::bail!("skill `{existing_slug}` is pinned and locked from edits");
                    }
                    state.db.update_skill(
                        &project,
                        &existing.id,
                        &UpdateSkillRequest {
                            title: Some(title.to_string()),
                            description: Some(desc.to_string()),
                            body_md: Some(body_md.to_string()),
                            target_agents: Some(targets),
                            status: Some(target_status.to_string()),
                            change_reason: Some(reason.to_string()),
                            author: Some(author.to_string()),
                            ..Default::default()
                        },
                    )?
                } else {
                    state.db.create_skill(
                        &project,
                        &CreateSkillRequest {
                            slug: Some(existing_slug.to_string()),
                            title: title.to_string(),
                            description: desc.to_string(),
                            target_agents: targets,
                            trigger_mode: "on_demand".to_string(),
                            file_globs: vec![],
                            body_md: body_md.to_string(),
                            source: Some("agent_proposed".to_string()),
                            status: Some(target_status.to_string()),
                            author: Some(author.to_string()),
                            change_reason: Some(reason.to_string()),
                        },
                    )?
                }
            } else {
                state.db.create_skill(
                    &project,
                    &CreateSkillRequest {
                        slug: None,
                        title: title.to_string(),
                        description: desc.to_string(),
                        target_agents: targets,
                        trigger_mode: "on_demand".to_string(),
                        file_globs: vec![],
                        body_md: body_md.to_string(),
                        source: Some("agent_proposed".to_string()),
                        status: Some(target_status.to_string()),
                        author: Some(author.to_string()),
                        change_reason: Some(reason.to_string()),
                    },
                )?
            };
            state.emit_event("skill_updated", &project, serde_json::to_value(&saved)?);
            json!({"skill": saved, "mode": settings.skill_evolve_mode})
        }
        "git_status" => {
            let ov = state.db.get_git_overview(&project)?;
            let mut v = serde_json::to_value(ov)?;
            let overlaps = state
                .db
                .find_file_overlaps(&project, &[], 30, Some(default_agent))
                .unwrap_or_default();
            if !overlaps.is_empty() {
                v["overlaps"] = json!(overlaps);
            }
            v
        }
        other => anyhow::bail!("unknown tool `{other}`"),
    };

    let text = json!({"type": "text", "text": serde_json::to_string_pretty(&val)?});
    Ok([Some(text), picture].into_iter().flatten().collect())
}

fn json_i64_vec(v: Option<&Value>) -> Vec<i64> {
    v.and_then(|x| x.as_array())
        .map(|arr| arr.iter().filter_map(|i| i.as_i64()).collect())
        .unwrap_or_default()
}

#[cfg(test)]
mod activity_tests {
    use super::activity;

    #[test]
    fn what_an_agent_does_is_never_a_guess() {
        let now = 10_000;
        // An open session, by what its hooks said last.
        assert_eq!(activity(Some((true, now - 5)), now, false, true, false, None), Some("working"));
        assert_eq!(activity(Some((false, now - 7200)), now, false, true, false, None), Some("idle"));
        assert_eq!(activity(Some((true, now - 5)), now, false, false, false, None), None, "it crashed: no longer awake");
        assert_eq!(activity(Some((true, now - 3600)), now, false, true, false, None), None, "silent for too long");
        assert_eq!(activity(None, now, false, true, false, None), None, "no hooks, so nobody knows");
        // An app with a link works for a minute after a call, and is never called idle.
        assert_eq!(activity(Some((true, now - 30)), now, true, false, false, None), Some("working"));
        assert_eq!(activity(Some((true, now - 90)), now, true, false, false, None), None);
        // One that Skein started: its conversation knows. A question to its person goes before everything.
        assert_eq!(activity(None, now, false, false, false, Some("working")), Some("working"));
        assert_eq!(activity(None, now, false, false, false, Some("ready")), Some("idle"));
        assert_eq!(activity(Some((true, now)), now, false, true, false, Some("ready")), Some("working"), "the person has it open, too");
        assert_eq!(activity(Some((true, now)), now, false, true, true, Some("working")), Some("needs_ok"));
    }
}
