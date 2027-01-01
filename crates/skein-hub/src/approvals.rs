//! An agent asks whether it may use a tool (`skein hook permission-request`), and the chat shows a card.
//!
//! Only the person whose computer the agent runs on can answer, signed in, in a browser. Never a key, an invite or
//! another member, and the owner of the Hub only for their own computers. An answer belongs to one question, counts
//! once and runs out. A question that nobody answers is a no.

use std::sync::Arc;
use std::time::Duration;

use axum::{
    extract::{Path, Query, State},
    http::{HeaderMap, Method, StatusCode},
    routing::get,
    Json, Router,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use skein_core::{
    guardrails::redact_sensitive,
    types::{Approval, IdentityContext},
};

use crate::auth_routes::authenticate_session_cookie;
use crate::guest::{self, api_err, ApiErr};
use crate::server::{authorize, err_500, HubState};

pub fn router() -> Router<Arc<HubState>> {
    Router::new()
        .route("/api/v1/projects/{project}/approvals", get(list).post(ask))
        .route("/api/v1/projects/{project}/approvals/{id}", get(wait).post(answer))
}

#[derive(Deserialize, Serialize)]
struct Ask {
    session_id: String,
    agent_id: String,
    #[serde(default)]
    agent_name: String,
    #[serde(default)]
    agent_runtime: String,
    #[serde(default)]
    computer: String,
    #[serde(default)]
    device_fp: String,
    tool: String,
    /// The exact command or file.
    detail: String,
    /// Skein started this agent, so nobody sees its window.
    #[serde(default)]
    started: bool,
}

/// The computer a call comes from. Its key says so. Only a Hub without accounts has to believe the call.
fn computer_of(ctx: &IdentityContext, said: &str) -> String {
    if ctx.key_fp == "open" && !said.is_empty() { said.to_string() } else { ctx.device_fp.clone() }
}

/// Whether this caller can answer for that computer.
fn can_answer(state: &HubState, headers: &HeaderMap, ctx: &IdentityContext, device_fp: &str) -> bool {
    // shortcut: a Hub without accounts cannot tell its one person from a key, as for the switches of agents.
    if ctx.key_fp == "open" {
        return true;
    }
    let Ok(Some((user, _))) = authenticate_session_cookie(state, headers, &Method::GET, false) else {
        return false;
    };
    match state.db.owner_of_device(device_fp) {
        Ok(Some(owner)) if !owner.is_empty() => owner == user.id,
        // Connected with the Hub's own key, before computers had owners.
        Ok(_) => user.role == "owner",
        Err(_) => false,
    }
}

fn shown(state: &HubState, headers: &HeaderMap, ctx: &IdentityContext, mut a: Approval) -> Approval {
    a.mine = can_answer(state, headers, ctx, &a.device_fp);
    if a.mine {
        state.open(&a.project, [&mut a.detail]);
    } else {
        a.detail = String::new(); // a command is the business of whoever runs it
    }
    a
}

async fn ask(
    State(state): State<Arc<HubState>>,
    Path(project): Path<String>,
    headers: HeaderMap,
    Json(req): Json<Ask>,
) -> Result<(StatusCode, Json<Value>), ApiErr> {
    let path = format!("/api/v1/projects/{project}/approvals");
    let body = serde_json::to_vec(&req).unwrap_or_default();
    let ctx = authorize(&state, &headers, &Method::POST, &path, &body, Some(&project), false)?;
    if guest::is_link_guest(&ctx) || guest::is_borrowed(&ctx, &headers) {
        // Somebody else's words started this agent. A click of the owner would give those words more than they have.
        return Err(api_err(StatusCode::FORBIDDEN, "ERR:FORBIDDEN", "only an agent that works for the person at its own computer can ask"));
    }
    let runtime = skein_core::skills::canonical_runtime(&req.agent_runtime);
    let computer = skein_core::skills::slugify(&req.computer);
    let (agent_id, computer) = guest::own_agent(&state, &headers, &ctx, &runtime, req.agent_id.clone(), computer)?;
    let clip = |text: &str, most: usize| redact_sensitive(text).chars().take(most).collect::<String>();
    let detail = {
        let _no_rotation = state.dek_lock.read().unwrap();
        state.seal(&project, &clip(&req.detail, 4000)).map_err(err_500)?
    };
    let name = if req.agent_name.trim().is_empty() { skein_core::skills::default_display_name(&runtime) } else { clip(&req.agent_name, 60) };
    let asked = state
        .db
        .create_approval(&project, &agent_id, &name, &computer, &computer_of(&ctx, &req.device_fp), &req.session_id, &clip(&req.tool, 80), &detail, req.started)
        .map_err(err_500)?;
    state.emit_event("approval_updated", &project, json!({ "id": asked.id, "status": "pending" }));
    Ok((StatusCode::CREATED, Json(json!({ "id": asked.id, "expires_at_epoch": asked.expires_at_epoch }))))
}

async fn list(
    State(state): State<Arc<HubState>>,
    Path(project): Path<String>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiErr> {
    let path = format!("/api/v1/projects/{project}/approvals");
    let ctx = authorize(&state, &headers, &Method::GET, &path, b"", Some(&project), false)?;
    let open = state.db.pending_approvals(&project).map_err(err_500)?;
    let open: Vec<Approval> = open.into_iter().map(|a| shown(&state, &headers, &ctx, a)).collect();
    Ok(Json(json!({ "approvals": open })))
}

#[derive(Deserialize)]
struct WaitQuery {
    #[serde(default)]
    wait: u64,
}

/// The agent's side: holds the call until the question is answered, closed or out of time.
async fn wait(
    State(state): State<Arc<HubState>>,
    Path((project, id)): Path<(String, String)>,
    headers: HeaderMap,
    Query(q): Query<WaitQuery>,
) -> Result<Json<Value>, ApiErr> {
    let path = format!("/api/v1/projects/{project}/approvals/{id}");
    let ctx = authorize(&state, &headers, &Method::GET, &path, b"", Some(&project), false)?;
    let not_found = || api_err(StatusCode::NOT_FOUND, "ERR:NOT_FOUND", "no such question");
    let mut news = state.events_tx.subscribe();
    let until = tokio::time::Instant::now() + Duration::from_secs(q.wait.min(50));
    loop {
        let asked = state.db.get_approval(&project, &id).map_err(err_500)?.ok_or_else(not_found)?;
        // Only the computer that asked hears the answer.
        if ctx.key_fp != "open" && asked.device_fp != ctx.device_fp {
            return Err(not_found());
        }
        if asked.status != "pending" {
            return Ok(Json(json!({ "id": id, "status": asked.status })));
        }
        let changed = async {
            loop {
                match news.recv().await {
                    Ok(ev) if ev.event_type == "approval_updated" && ev.project == project => return,
                    Ok(_) => {}
                    Err(_) => return,
                }
            }
        };
        // Its time can run out while nobody does anything.
        let look_again = tokio::time::Instant::now() + Duration::from_secs(10);
        if tokio::time::timeout_at(until.min(look_again), changed).await.is_err() && tokio::time::Instant::now() >= until {
            return Ok(Json(json!({ "id": id, "status": "pending" })));
        }
    }
}

#[derive(Deserialize, Serialize)]
struct Answer {
    allow: bool,
}

async fn answer(
    State(state): State<Arc<HubState>>,
    Path((project, id)): Path<(String, String)>,
    headers: HeaderMap,
    Json(req): Json<Answer>,
) -> Result<Json<Value>, ApiErr> {
    let path = format!("/api/v1/projects/{project}/approvals/{id}");
    let body = serde_json::to_vec(&req).unwrap_or_default();
    // A session first: its Origin is checked for anything that changes something.
    let ctx = match authenticate_session_cookie(&state, &headers, &Method::POST, false)? {
        Some((user, _)) => crate::auth_routes::user_to_identity_context(&user, vec![project.clone()]),
        None => authorize(&state, &headers, &Method::POST, &path, &body, Some(&project), false)?,
    };
    let asked = state
        .db
        .get_approval(&project, &id)
        .map_err(err_500)?
        .ok_or_else(|| api_err(StatusCode::NOT_FOUND, "ERR:NOT_FOUND", "no such question"))?;
    if !can_answer(&state, &headers, &ctx, &asked.device_fp) {
        return Err(api_err(
            StatusCode::FORBIDDEN,
            "ERR:NOT_YOUR_COMPUTER",
            "Only the person whose computer the agent runs on can answer, signed in to the Hub in a browser.",
        ));
    }
    if !state.db.decide_approval(&project, &id, req.allow, &ctx.user_id).map_err(err_500)? {
        return Err(api_err(StatusCode::CONFLICT, "ERR:ALREADY_ANSWERED", "This was answered already, or its time ran out."));
    }
    let status = if req.allow { "allowed" } else { "denied" };
    state.emit_event("approval_updated", &project, json!({ "id": id, "status": status }));
    let action = if req.allow { "approval.allow" } else { "approval.deny" };
    state.audit(&ctx, &asked.agent_id, "http", "https", action, &project, format!("{id} {}", asked.tool).as_bytes(), 0).await;
    Ok(Json(json!({ "id": id, "status": status })))
}
