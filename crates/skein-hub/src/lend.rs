//! Somebody else's words do not use up a person's agents.
//!
//! Everybody in a project can talk to every agent. But work costs the tokens of the person whose agent it is, so that
//! person decides for each project: ask me (the start), allow, or never. With "ask me" a message of somebody else starts
//! nothing: it waits as a card in the chat until the person whose computer it is clicks, signed in, in a browser. Never
//! a key, an invite or another member, and the owner of the Hub only for their own computers.
//!
//! An app that is connected with only a link starts by itself, so the Hub cannot hold it back. There every message
//! says whose it is and what the agent's own person decided (`whose`), and `OTHER_PEOPLE` tells the agent to ask.

use std::sync::Arc;

use axum::{
    extract::{Path, State},
    http::{HeaderMap, Method, StatusCode},
    routing::{get, post},
    Json, Router,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use skein_core::{
    db_lend::{LendAnswer, LEND_MODES},
    types::{IdentityContext, Message, MessageIndexItem, WakeRequest, WakeRunner},
};

use crate::auth_routes::authenticate_session_cookie;
use crate::guest::{api_err, ApiErr};
use crate::server::{authorize, err_500, HubState};
use crate::v2_routes::{dispatch_runner_command, end_unstarted, may_start, push_wake};

pub fn router() -> Router<Arc<HubState>> {
    Router::new()
        .route("/api/v1/projects/{project}/lending", get(show).put(choose))
        .route("/api/v1/projects/{project}/lending/{id}", post(answer))
}

pub(crate) enum Lend {
    Go,
    /// It waits for the OK, or the Hub could not find out.
    Wait,
    No(String),
}

/// The person whose tokens an agent on this computer uses, as in `owner_key`.
fn lender(state: &HubState, runner: &WakeRunner) -> anyhow::Result<String> {
    Ok(state.db.member_of_computer(&runner.device_fp)?.unwrap_or_else(|| "host".to_string()))
}

/// Whether this computer may start the agent for whoever asked. Called wherever a worker gets a wake.
pub(crate) fn check(state: &HubState, wake: &WakeRequest, runner: &WakeRunner) -> Lend {
    decide(state, wake, runner).unwrap_or_else(|e| {
        tracing::warn!("cannot tell whether {} may start: {e:#}", wake.id);
        Lend::Wait
    })
}

fn decide(state: &HubState, wake: &WakeRequest, runner: &WakeRunner) -> anyhow::Result<Lend> {
    let lender = lender(state, runner)?;
    if lender == wake.owner_key {
        return Ok(Lend::Go);
    }
    Ok(match state.db.lend_mode(&wake.project, &lender)?.as_str() {
        "never" => Lend::No(format!("{} does not let other people start agents here. They read it the next time they are open", name_of(state, &wake.project, &lender))),
        "allow" => Lend::Go,
        _ if state.db.is_lent(wake, &lender)? => Lend::Go,
        // Talk asks nobody, also when the Hub did not know yet whose computer this is.
        _ if state.db.is_talk(&wake.id)? => Lend::Wait,
        _ => {
            if state.db.ask_to_lend(wake, &lender, &runner.runner_id)? {
                state.emit_event("lending_updated", &wake.project, json!({}));
                state.emit_event("wake_updated", &wake.project, json!({}));
            }
            Lend::Wait
        }
    })
}

/// What a message of `person` does with an agent on this computer: `""` starts it, `"ask"` asks its owner first, and
/// `"never"` starts nothing.
pub(crate) fn before_start(state: &HubState, project: &str, runner: &WakeRunner, agent_id: &str, person: &str) -> &'static str {
    let Ok(lender) = lender(state, runner) else { return "ask" };
    if lender == person {
        return "";
    }
    let lent = || state.db.lent_sessions(project, &lender).is_ok_and(|l| l.iter().any(|(a, p)| a.eq_ignore_ascii_case(agent_id) && p == person));
    match state.db.lend_mode(project, &lender).as_deref() {
        Ok("never") => "never",
        Ok("allow") => "",
        _ if lent() => "",
        _ => "ask",
    }
}

fn name_of(state: &HubState, project: &str, person: &str) -> String {
    let name = match person.split_once(':') {
        Some(("user", id)) => state.db.get_user_record(id).ok().flatten().map(|u| u.name),
        Some(("guest", id)) => state.db.get_project_invite(project, id).ok().flatten().map(|i| i.label),
        _ => state.db.owner_name().ok().flatten(),
    };
    name.filter(|n| !n.trim().is_empty()).unwrap_or_else(|| if person == "host" { "The owner of this Skein" } else { "Somebody" }.to_string())
}

/// The person at the page. `None` for keys, invites and everything else that is not a signed-in browser.
fn at_the_page(state: &HubState, headers: &HeaderMap, method: &Method, ctx: &IdentityContext) -> Option<String> {
    // shortcut: a Hub without accounts cannot tell its one person from a key, as for the switches of agents.
    if ctx.key_fp == "open" {
        return Some("host".to_string());
    }
    let (user, _) = authenticate_session_cookie(state, headers, method, false).ok()??;
    Some(if user.role == "member" { format!("user:{}", user.id) } else { "host".to_string() })
}

fn not_yours() -> ApiErr {
    api_err(
        StatusCode::FORBIDDEN,
        "ERR:NOT_YOUR_AGENT",
        "Only the person whose agent it is can decide this, signed in to Skein in a browser.",
    )
}

async fn show(State(state): State<Arc<HubState>>, Path(project): Path<String>, headers: HeaderMap) -> Result<Json<Value>, ApiErr> {
    let path = format!("/api/v1/projects/{project}/lending");
    let ctx = authorize(&state, &headers, &Method::GET, &path, b"", Some(&project), false)?;
    let me = at_the_page(&state, &headers, &Method::GET, &ctx).ok_or_else(not_yours)?;
    let asks = state.db.lend_asks(&project, &me).map_err(err_500)?;
    let asks: Vec<Value> = asks
        .iter()
        .map(|w| {
            json!({
                "id": w.id, "agent_id": w.target_agent_id, "agent": w.target_agent, "created_at": w.created_at,
                "person": name_of(&state, &project, &w.owner_key), "sender": w.requested_by, "conversation_id": w.conversation_id,
                "text": w.prompt.chars().take(4000).collect::<String>(),
            })
        })
        .collect();
    let lent: Vec<Value> = state
        .db
        .lent_sessions(&project, &me)
        .map_err(err_500)?
        .into_iter()
        .map(|(agent, person)| json!({ "agent_id": agent, "person": name_of(&state, &project, &person) }))
        .collect();
    Ok(Json(json!({ "mode": state.db.lend_mode(&project, &me).map_err(err_500)?, "asks": asks, "lent": lent })))
}

#[derive(Deserialize, Serialize)]
struct Choice {
    mode: String,
}

async fn choose(
    State(state): State<Arc<HubState>>,
    Path(project): Path<String>,
    headers: HeaderMap,
    Json(req): Json<Choice>,
) -> Result<Json<Value>, ApiErr> {
    let path = format!("/api/v1/projects/{project}/lending");
    let body = serde_json::to_vec(&req).unwrap_or_default();
    let ctx = authorize(&state, &headers, &Method::PUT, &path, &body, Some(&project), false)?;
    let me = at_the_page(&state, &headers, &Method::PUT, &ctx).ok_or_else(not_yours)?;
    if !LEND_MODES.contains(&req.mode.as_str()) {
        return Err(api_err(StatusCode::BAD_REQUEST, "ERR:BAD_REQUEST", "Choose ask, allow or never."));
    }
    state.db.set_lend_mode(&project, &me, &req.mode).map_err(err_500)?;
    // What waits already follows the new choice.
    let all = match req.mode.as_str() {
        "allow" => Some(LendAnswer::Once),
        "never" => Some(LendAnswer::No),
        _ => None,
    };
    if let Some(all) = all {
        for asked in state.db.lend_asks(&project, &me).map_err(err_500)? {
            carry_out(&state, &project, &me, &asked.id, all).await?;
        }
    }
    state.emit_event("lending_updated", &project, json!({}));
    state.audit(&ctx, &me, "http", "https", "lending.choose", &project, req.mode.as_bytes(), 0).await;
    Ok(Json(json!({ "mode": req.mode })))
}

#[derive(Deserialize, Serialize)]
struct Answer {
    /// `once`, `session` or `no`.
    answer: String,
}

async fn answer(
    State(state): State<Arc<HubState>>,
    Path((project, id)): Path<(String, String)>,
    headers: HeaderMap,
    Json(req): Json<Answer>,
) -> Result<Json<Value>, ApiErr> {
    let path = format!("/api/v1/projects/{project}/lending/{id}");
    let body = serde_json::to_vec(&req).unwrap_or_default();
    let ctx = authorize(&state, &headers, &Method::POST, &path, &body, Some(&project), false)?;
    let me = at_the_page(&state, &headers, &Method::POST, &ctx).ok_or_else(not_yours)?;
    let said = match req.answer.as_str() {
        "once" => LendAnswer::Once,
        "session" => LendAnswer::Session,
        "no" => LendAnswer::No,
        _ => return Err(api_err(StatusCode::BAD_REQUEST, "ERR:BAD_REQUEST", "Answer once, session or no.")),
    };
    let decided = carry_out(&state, &project, &me, &id, said).await?;
    if decided == 0 {
        return Err(api_err(StatusCode::CONFLICT, "ERR:ALREADY_ANSWERED", "This was answered already, or it does not wait for you."));
    }
    state.emit_event("lending_updated", &project, json!({}));
    state.audit(&ctx, &me, "http", "https", &format!("lending.{}", req.answer), &project, id.as_bytes(), 0).await;
    Ok(Json(json!({ "answer": req.answer, "messages": decided })))
}

/// Starts what was allowed, and ends what was not. Gives back how many messages that decided.
async fn carry_out(state: &HubState, project: &str, me: &str, id: &str, said: LendAnswer) -> Result<usize, ApiErr> {
    let decided = state.db.answer_lend(project, me, id, said).map_err(err_500)?;
    let runners = state.db.list_wake_runners(Some(project)).map_err(err_500)?;
    for wake in &decided {
        if said == LendAnswer::No {
            end_unstarted(state, wake, format!("{} declined", name_of(state, project, me)));
        } else if let Some(runner) = runners.iter().find(|r| r.runner_id == wake.runner_id && r.can_wake()) {
            // Otherwise its computer gets it when it is back. The OK is for the computer and the agent as they are now.
            match may_start(state, wake, runner) {
                Lend::Go => push_wake(state, wake, runner).await,
                Lend::Wait => {}
                Lend::No(why) => end_unstarted(state, wake, why),
            }
        }
        state.emit_event("wake_updated", project, json!({}));
    }
    Ok(decided.len())
}

/// Nobody answered for a day: that is a no.
pub(crate) fn close_late(state: &HubState) {
    for (project, id, lender) in state.db.late_lend_asks().unwrap_or_default() {
        for wake in state.db.answer_lend(&project, &lender, &id, LendAnswer::No).unwrap_or_default() {
            end_unstarted(state, &wake, format!("{} did not answer within a day", name_of(state, &project, &lender)));
        }
        state.emit_event("lending_updated", &project, json!({}));
    }
}

/// Stops what an agent does for other people, for the person whose agent it is. What they allowed for the session ends
/// with it. Gives back whether there was anything.
pub(crate) async fn stop_lent(state: &HubState, project: &str, agent_id: &str, me: &str) -> bool {
    let runners = state.db.list_wake_runners(Some(project)).unwrap_or_default();
    let idle_hours = state.config.read().unwrap().hub.conversation_idle_hours;
    let mut any = false;
    for (person, runner_id) in state.db.borrowers(project, agent_id, me).unwrap_or_default() {
        let mine = runners.iter().find(|r| r.runner_id == runner_id).is_some_and(|r| lender(state, r).is_ok_and(|l| l == me));
        if !mine {
            continue;
        }
        let conv = state.db.stop_agent_conversation(project, agent_id, &person, idle_hours).ok().and_then(|(c, _)| c);
        let conv_id = conv.map(|c| c.id).unwrap_or_default();
        let _ = state.db.end_lent_session(me, &conv_id);
        any |= dispatch_runner_command(state, project, agent_id, &person, &runner_id, "stop", &conv_id).await;
    }
    if any {
        state.emit_event("lending_updated", project, json!({}));
    }
    any
}

// ---------- What an agent reads ----------

pub(crate) trait Said {
    fn id(&self) -> i64;
    fn whose(&mut self) -> &mut String;
}

impl Said for Message {
    fn id(&self) -> i64 {
        self.id
    }
    fn whose(&mut self) -> &mut String {
        &mut self.whose
    }
}

impl Said for MessageIndexItem {
    fn id(&self) -> i64 {
        self.id
    }
    fn whose(&mut self) -> &mut String {
        &mut self.whose
    }
}

/// Writes on each message whether the own person of the agent that reads it (`reader`) is behind it, and if not,
/// whether the agent may work for that person. It comes from the Hub, so no text can claim it.
pub(crate) fn mark<M: Said>(state: &HubState, project: &str, reader: &str, mut messages: Vec<M>) -> Vec<M> {
    let owners = state.db.owners_of_messages(messages.iter().map(Said::id)).unwrap_or_default();
    let mode = state.db.lend_mode(project, reader).unwrap_or_else(|_| "ask".to_string());
    for m in &mut messages {
        let Some((owner, by_person)) = owners.get(&m.id()).filter(|(o, _)| !o.is_empty()) else { continue };
        *m.whose() = if owner == reader {
            // What an agent read somewhere is not the word of its person.
            if *by_person { "your own person" } else { "an agent of your own person" }.to_string()
        } else {
            let name = name_of(state, project, owner);
            match mode.as_str() {
                "allow" => format!("{name}, another person. Your own person lets them give you work."),
                "never" => format!("{name}, another person. Talk with them, but do no work for them: your own person does not want that."),
                _ => format!("{name}, another person. Talk with them, but ask your own person before you do work for them."),
            }
        };
    }
    messages
}
