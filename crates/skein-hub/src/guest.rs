//! v2.1.0 guest jail, invite management and per-project encryption routes.
//!
//! `authorize_with_scope` runs before every handler. A request that carries an invite token can
//! reach only the routes listed in `rule`, only in its own project, and only with its granted
//! scopes. Anything not listed is refused, so a new route is closed to guests until it is added.

use axum::{
    body::Bytes,
    extract::{FromRequestParts, MatchedPath, Path, RawPathParams, Request, State},
    http::{HeaderMap, HeaderValue, Method, StatusCode, Uri},
    middleware::Next,
    response::{IntoResponse, Response},
    Extension, Json,
};
use serde::de::DeserializeOwned;
use serde_json::{json, Value};
use std::sync::Arc;

use skein_core::{
    auth::CidrBlock,
    config::{SecurityMode, WireTier},
    security::{constant_time_eq, AGENT_KEY},
    skills::{build_agent_id, canonical_runtime, is_agent_name, parse_agent_id, slugify},
    types::*,
};

use crate::auth_routes::read_session_cookie;
use crate::server::{authorize, err_500, serve_ui_path, HubState};
use crate::v2_routes::hub_base_from_headers;

pub(crate) const INVITE_HEADER: &str = "x-skein-invite";
const MAX_INVITE_SECS: u64 = 10 * 365 * 24 * 3600;
const MAX_LABEL_CHARS: usize = 64;

pub(crate) type ApiErr = (StatusCode, Json<Value>);

/// The authenticated invite, attached to a guest's request by `authorize_with_scope`. A `member`
/// gets one too, built from their account, so every limit written for guests also holds for them.
#[derive(Clone)]
pub(crate) struct Guest(pub Arc<InviteRecord>);

pub(crate) fn api_err(status: StatusCode, code: &str, msg: impl Into<String>) -> ApiErr {
    (status, Json(json!({ "error": msg.into(), "code": code })))
}

fn project_forbidden() -> ApiErr {
    api_err(
        StatusCode::FORBIDDEN,
        "ERR:PROJECT_FORBIDDEN",
        "this invite key only unlocks its own project",
    )
}

pub(crate) fn scope_denied(what: &str) -> ApiErr {
    api_err(
        StatusCode::FORBIDDEN,
        "ERR:SCOPE_DENIED",
        format!("this invite key does not allow {what}"),
    )
}

pub(crate) type ScopeCheck = fn(&InviteScopes) -> bool;

enum Rule {
    /// Static UI and health check: no data, so no token check.
    Public,
    /// Any valid invite. The handler filters by scope itself.
    AnyGuest,
    Scope(ScopeCheck),
    HostOnly,
}

fn rule(method: &Method, route: &str) -> Rule {
    use Rule::*;
    match route {
        // A file link carries its own rights, see `files::link`.
        "/" | "/{*path}" | "/healthz" | "/join" | "/join/{token}" | "/watch" | "/api/v1/watch/snapshot" | "/api/v1/file-links/{token}" => {
            return Public
        }
        "/connect" | "/mcp" | "/ws" | "/api/v1/handshake" | "/api/v1/guest/session" => return AnyGuest,
        _ => {}
    }
    let Some(tail) = route.strip_prefix("/api/v1/projects/{project}/") else {
        return HostOnly;
    };
    match (method.as_str(), tail) {
        ("GET", "messages" | "sync" | "presence" | "kickoff" | "metrics" | "agents" | "inbox") => Scope(|s| s.can_read_board),
        // Names of files, branches, and what is not pushed yet.
        ("GET", "overlaps") => Scope(|s| s.can_view_git),
        ("POST", "deliveries/{id}/ack") => Scope(|s| s.can_read_board),
        ("POST", "messages" | "send") => Scope(|s| s.can_post_board),
        // What a person decides about their own agents. The route itself wants a signed-in browser.
        ("GET", "events") | ("POST", "presence/heartbeat") | ("GET" | "PUT", "lending") | ("POST", "lending/{id}") => AnyGuest,
        // An agent on a member's computer asks its own person. Who may answer is decided there.
        ("GET", "approvals") => Scope(|s| s.can_read_board),
        ("POST", "approvals") | ("GET" | "POST", "approvals/{id}") => AnyGuest,
        ("GET", "tasks") => Scope(|s| s.can_read_board || s.can_claim_tasks),
        ("POST", "tasks") | ("PATCH" | "POST", "tasks/{task_id}") => Scope(|s| s.can_claim_tasks),
        ("GET" | "POST", "scratch") | ("GET", "scratch/{handle}") => Scope(|s| s.can_use_scratch),
        ("GET", "plans" | "plans/{id}" | "plans/{id}/toc" | "plans/{id}/sections/{slug}") => {
            Scope(|s| s.can_read_plans)
        }
        ("GET", "skills" | "skills/bundle" | "skills/{id}/revisions") => Scope(|s| s.can_view_skills),
        ("GET", "git") => Scope(|s| s.can_view_git),
        ("GET", "runners" | "wakes" | "wakes/{id}/activity")
        | ("POST", "wake" | "agents/{agent_id}/conversation/end" | "agents/{agent_id}/stop") => {
            Scope(|s| s.can_wake_runners)
        }
        (
            "GET",
            "memory/sessions" | "memory/session" | "memory/prompts" | "memory/search" | "memory/timeline" | "memory/summaries"
            | "memory/clutter",
        )
        // Who may delete what is decided there: `may_delete_memory`.
        | ("POST", "memory/fetch" | "memory/notes" | "memory/delete") => Scope(|s| s.can_read_memory),
        _ => HostOnly,
    }
}

/// Scope an MCP tool needs. `None` means guests may not call it.
pub(crate) fn tool_scope(tool: &str) -> Option<ScopeCheck> {
    Some(match tool {
        "board_sync" | "board_wait" => |s| s.can_read_board,
        "board_post" => |s| s.can_post_board,
        "task_claim_or_update" => |s| s.can_claim_tasks,
        "scratch_put_get" => |s| s.can_use_scratch,
        "plan_read" => |s| s.can_read_plans,
        "mem_query" | "mem_save" => |s| s.can_read_memory,
        "skills_list" | "skills_get" | "skills_propose" => |s| s.can_view_skills,
        "git_status" => |s| s.can_view_git,
        _ => return None,
    })
}

fn query_pairs(query: Option<&str>) -> Vec<(String, String)> {
    // Lenient on purpose: a malformed query must not hide an invite token from the jail.
    let mut url = reqwest::Url::parse("http://hub/").expect("static url");
    url.set_query(query);
    let pairs = url.query_pairs().into_owned().collect();
    pairs
}

fn query_param(uri: &Uri, key: &str) -> Option<String> {
    query_pairs(uri.query()).into_iter().find(|(k, _)| k == key).map(|(_, v)| v)
}

/// The guest key in a URL. Near misses such as `INVITE=` or `;invite=` count as a bad key: a proxy
/// that admits only guests may read them as one, and to an open Hub "no key" means the host.
fn query_invite(uri: &Uri) -> Option<String> {
    query_param(uri, "invite").or_else(|| {
        let loose = uri.query()?.replace(';', "&");
        let is_invite = |k: &str| k.trim_matches(|c: char| !c.is_alphanumeric()).eq_ignore_ascii_case("invite");
        query_pairs(Some(&loose)).iter().any(|(k, _)| is_invite(k)).then(String::new)
    })
}

pub(crate) fn authenticate(state: &HubState, token: &str, count_use: bool) -> Result<InviteRecord, ApiErr> {
    let (code, msg) = match state.db.authenticate_invite_token(token, count_use).map_err(err_500)? {
        InviteAuthResult::Valid(rec) => return Ok(*rec),
        InviteAuthResult::Expired => ("ERR:INVITE_EXPIRED", "this invite key has expired"),
        InviteAuthResult::MaxUsesExceeded => ("ERR:INVITE_MAX_USES", "this invite key has no uses left"),
        InviteAuthResult::Revoked | InviteAuthResult::Invalid => {
            ("ERR:INVITE_INVALID", "this invite key is invalid or was revoked")
        }
    };
    Err(api_err(StatusCode::UNAUTHORIZED, code, msg))
}

fn identity(inv: &InviteRecord) -> IdentityContext {
    IdentityContext {
        user_id: format!("guest:{}", inv.label),
        device_id: None,
        device_fp: "guest".to_string(),
        key_fp: inv.token_prefix.clone(),
        agent_runtime: "guest".to_string(),
        allowed_projects: vec![inv.project.clone()],
        max_tier: inv.wire_tier,
        allow_t3: false,
        is_admin: false,
    }
}

/// The guest half of `authorize()`: a second check inside each handler, behind the middleware.
pub(crate) fn authorize_guest(
    state: &HubState,
    token: &HeaderValue,
    project: Option<&str>,
    require_admin: bool,
) -> Result<IdentityContext, ApiErr> {
    let inv = authenticate(state, token.to_str().unwrap_or(""), false)?;
    // Exact match: project slugs are case-sensitive, so "Alpha" and "alpha" are different projects.
    if require_admin || project != Some(inv.project.as_str()) {
        return Err(project_forbidden());
    }
    Ok(identity(&inv))
}

pub(crate) fn is_link_guest(ctx: &IdentityContext) -> bool {
    ctx.user_id.starts_with("guest:") && ctx.key_fp.starts_with("skn_inv_")
}

/// An invited person, with or without an account.
pub(crate) fn is_guest(ctx: &IdentityContext) -> bool {
    is_link_guest(ctx) || (ctx.user_id.starts_with("user:") && !ctx.is_admin)
}

/// Whose conversation and wakes these are: `guest:<invite id>` or `user:<account id>`.
pub(crate) fn owner_key(inv: &InviteRecord) -> String {
    let kind = if inv.id.starts_with("usr_") { "user" } else { "guest" };
    format!("{kind}:{}", inv.id)
}

/// Whose key a request came with, for what belongs to one key alone. Two invites can have the same name.
pub(crate) fn key_owner(ctx: &IdentityContext, guest: Option<&InviteRecord>) -> String {
    guest.map_or_else(|| format!("{}/{}", ctx.user_id, ctx.key_fp), owner_key)
}

/// The signed-in `member` behind a request, and whether it came from their computer instead of
/// their browser. Same order as `authorize`: a session counts before a key.
fn member(state: &HubState, headers: &HeaderMap) -> Option<(UserSummary, bool)> {
    if let Some(raw) = read_session_cookie(headers) {
        if let Ok(Some((user, _))) = state.db.authenticate_web_session(&raw) {
            return (user.role == "member").then_some((user, false));
        }
    }
    let user = state.db.member_by_api_key(api_key(state, headers)?).ok().flatten()?;
    Some((user, true))
}

fn api_key<'a>(state: &HubState, headers: &'a HeaderMap) -> Option<&'a str> {
    let name = state.config.read().unwrap().security.api_key_header.clone();
    headers.get(&name)?.to_str().ok().map(str::trim).filter(|k| !k.is_empty())
}

fn member_invite(user: &UserSummary, project: &str) -> Option<InviteRecord> {
    let scopes = user.projects.iter().find(|p| p.slug == project)?.scopes.clone();
    Some(InviteRecord {
        id: user.id.clone(),
        project: project.to_string(),
        label: user.name.clone(),
        token_prefix: String::new(),
        scopes,
        wire_tier: WireTier::T3,
        max_uses: 0,
        use_count: 0,
        expires_at: None,
        revoked_at: None,
        last_used_at: None,
        status: "active".to_string(),
        created_by: String::new(),
        created_at: String::new(),
    })
}

/// For routes that name the project in the body, where the gate cannot see it.
/// `Ok(None)` means the caller is not a member.
pub(crate) fn member_guest(state: &HubState, headers: &HeaderMap, project: &str) -> Result<Option<Guest>, ApiErr> {
    match member(state, headers) {
        Some((user, _)) => member_invite(&user, project)
            .map(|inv| Some(Guest(Arc::new(inv))))
            .ok_or_else(project_forbidden),
        None => Ok(None),
    }
}

/// A member's computer may only report as the worker it registered itself.
pub(crate) fn check_own_runner(
    state: &HubState,
    headers: &HeaderMap,
    ctx: &IdentityContext,
    runner_id: &str,
) -> Result<Option<UserSummary>, ApiErr> {
    let Some((user, _)) = member(state, headers) else {
        return Ok(None);
    };
    if !state.db.runner_belongs_to(runner_id, &ctx.device_fp).map_err(err_500)? {
        return Err(api_err(StatusCode::FORBIDDEN, "ERR:FORBIDDEN", "this Skein Connect belongs to another computer"));
    }
    Ok(Some(user))
}

/// Whether the person who asked for this agent may still start agents. A job can wait for hours, and
/// they may have been removed since.
pub(crate) fn may_still_wake(state: &HubState, wake: &WakeRequest) -> bool {
    !wake.owner_key.contains(':') || wake_rights(state, &wake.project, &wake.owner_key).is_some()
}

/// What an invited person may do right now, if starting agents is part of it. `None` for everybody else.
pub(crate) fn wake_rights(state: &HubState, project: &str, owner_key: &str) -> Option<InviteScopes> {
    person(state, project, owner_key).map(|p| p.scopes).filter(|s| s.can_wake_runners)
}

/// An invited person by their `owner_key`, with the rights they have right now.
pub(crate) fn person(state: &HubState, project: &str, owner_key: &str) -> Option<InviteRecord> {
    match owner_key.split_once(':')? {
        ("user", id) => member_invite(&state.db.get_user_summary(id).ok()??, project),
        ("guest", id) => state.db.get_project_invite(project, id).ok()?.filter(|i| i.status == "active"),
        _ => None,
    }
}

/// Set by agents that a worker started: for whom. They may do no more than that person.
const FOR_HEADER: &str = "x-skein-for";

fn said_for(headers: &HeaderMap) -> Option<&str> {
    headers.get(FOR_HEADER).map(|v| v.to_str().unwrap_or("nobody"))
}

/// What a wake calls the person whose key this is.
pub(crate) fn own_key(ctx: &IdentityContext) -> &str {
    if is_guest(ctx) { &ctx.user_id } else { "host" }
}

/// For whom else than the person whose key it has an agent says it works. `self` comes from a terminal, and
/// programs from before 3.0.2 say nothing.
pub(crate) fn works_for(own_key: &str, said: Option<&str>) -> Option<String> {
    said.map(str::trim).filter(|who| !["", "self", own_key].contains(who)).map(str::to_string)
}

/// Whether this agent was started for somebody else. Then it does not stand for the one people have open.
pub(crate) fn is_borrowed(ctx: &IdentityContext, headers: &HeaderMap) -> bool {
    works_for(own_key(ctx), said_for(headers)).is_some()
}

/// What a caller may delete from the memory.
pub(crate) enum MayDelete {
    Everything,
    /// What the agents on their own computers wrote.
    Own(std::collections::HashSet<String>),
    Nothing,
}

impl MayDelete {
    pub(crate) fn allows(&self, session: &str) -> bool {
        match self {
            MayDelete::Everything => true,
            MayDelete::Own(sessions) => sessions.contains(session),
            MayDelete::Nothing => false,
        }
    }
}

/// People delete, agents do not: the key of a computer or of an app never does, and neither does an agent that works for
/// somebody. Who came with a link has no account that something could belong to.
pub(crate) fn may_delete_memory(state: &HubState, headers: &HeaderMap, ctx: &IdentityContext, project: &str) -> Result<MayDelete, ApiErr> {
    if ctx.device_id.is_some() || said_for(headers).is_some() || is_link_guest(ctx) {
        return Ok(MayDelete::Nothing);
    }
    if !is_guest(ctx) {
        return Ok(MayDelete::Everything);
    }
    let own = state.db.sessions_on_computers_of(project, ctx.user_id.trim_start_matches("user:")).map_err(err_500)?;
    Ok(MayDelete::Own(own))
}

/// The workers of an account.
fn own_workers(state: &HubState, user: &UserSummary) -> Result<Vec<String>, ApiErr> {
    let own = state.db.list_computers(Some(&user.id)).map_err(err_500)?;
    Ok(own.into_iter().map(|c| c.runner_id).collect())
}

/// Whether a computer of somebody else has this name, also one that works in no project yet or in another one.
/// One that was removed does not count.
fn is_taken(state: &HubState, own: &[String], computer: &str) -> Result<bool, ApiErr> {
    let there = state.db.list_wake_runners(None).map_err(err_500)?;
    Ok(there.iter().any(|r| r.wake_key_enrolled && r.computer() == computer && !own.contains(&r.runner_id)))
}

/// A name belongs to the computer that had it first, and the owner's always keep theirs. The other person's
/// computer gets that person's name as well: `Studio (Robin)`, in the ids of its agents `studio-robin`.
pub(crate) fn worker_name(state: &HubState, user: &UserSummary, name: &str) -> Result<String, ApiErr> {
    let own = own_workers(state, user)?;
    let taken = |name: &str| is_taken(state, &own, &slugify(name));
    let name = name.trim().trim_end_matches("-Runner");
    let named = format!("{name} ({})", user.name);
    Ok(match (taken(name)?, taken(&named)?) {
        (false, _) => name.to_string(),
        (true, false) => named,
        (true, true) => format!("{name} ({})", user.id),
    })
}

/// The name under which an invited person's computer is known, so that nobody speaks for an agent on somebody else's.
pub(crate) fn computer_of(state: &HubState, headers: &HeaderMap, ctx: &IdentityContext, computer: &str) -> Result<String, ApiErr> {
    let Some((user, _)) = member(state, headers) else {
        // A link has no worker of its own.
        let whose = if is_link_guest(ctx) { format!("{computer} {}", ctx.user_id) } else { computer.to_string() };
        return Ok(slugify(&whose));
    };
    // Without one it is the person, who may be called like a computer.
    let computer = &if computer.is_empty() { slugify(&user.name) } else { computer.to_string() };
    let own = own_workers(state, &user)?;
    let named = slugify(&format!("{computer} {}", user.name));
    let renamed = state.db.list_wake_runners(None).map_err(err_500)?.iter().any(|r| own.contains(&r.runner_id) && r.computer() == named);
    if !renamed && !is_taken(state, &own, computer)? {
        return Ok(computer.to_string());
    }
    if is_taken(state, &own, &named)? {
        return Ok(slugify(&format!("{computer} {}", user.id)));
    }
    Ok(named)
}

/// Whose waiting messages this caller may tick off as read when it asks as `agent`. `None`: nobody's.
pub(crate) fn own_inbox(
    state: &HubState,
    headers: &HeaderMap,
    ctx: &IdentityContext,
    agent: &str,
) -> Result<Option<String>, ApiErr> {
    if is_borrowed(ctx, headers) {
        return Ok(None);
    }
    let id = guest_name(ctx, agent);
    let Some((runtime, computer)) = parse_agent_id(&id) else {
        return Ok(Some(id));
    };
    Ok(Some(own_agent(state, headers, ctx, &runtime, id, computer)?.0))
}

/// The id and the computer of an agent, as an invited person may use them.
pub(crate) fn own_agent(
    state: &HubState,
    headers: &HeaderMap,
    ctx: &IdentityContext,
    runtime: &str,
    agent_id: String,
    computer: String,
) -> Result<(String, String), ApiErr> {
    if !is_guest(ctx) {
        return Ok((agent_id, computer));
    }
    let named = parse_agent_id(&agent_id).map(|(_, c)| c);
    if is_link_guest(ctx) && named.is_some() {
        // Its id carries the mark of the link already.
        return Ok((agent_id, computer_of(state, headers, ctx, &computer)?));
    }
    for c in [Some(&computer), named.as_ref()].into_iter().flatten() {
        let known_as = computer_of(state, headers, ctx, c)?;
        if known_as != *c {
            return Ok((build_agent_id(runtime, &known_as), known_as));
        }
    }
    let agent_id = if named.is_none() { build_agent_id(runtime, &computer) } else { agent_id };
    Ok((agent_id, computer))
}

/// Who a post is from as far as the Hub knows: name, type, and `user:<id>` for a person with an
/// account. What the client says about itself only counts for the owner's own computers and tools.
pub(crate) fn author(
    state: &HubState,
    ctx: &IdentityContext,
    guest: Option<&InviteRecord>,
    project: &str,
    name: &str,
    kind: &str,
) -> Result<(String, String, Option<String>), ApiErr> {
    let in_browser = ctx.device_id.is_none();
    if let Some(id) = ctx.user_id.strip_prefix("user:").filter(|_| in_browser) {
        let name = state.db.get_user_record(id).ok().flatten().map_or_else(|| "User".to_string(), |u| u.name);
        let kind = if ctx.is_admin { "human" } else { "guest" };
        return Ok((name, kind.to_string(), Some(ctx.user_id.clone())));
    }
    // The key of a single agent never speaks for a person, whatever it says, nor does an agent on the owner's computer
    // that works for somebody else.
    let borrowed = guest.is_some() && !is_guest(ctx);
    let kind = if borrowed || ctx.device_fp.starts_with(AGENT_KEY) { "agent" } else { kind };
    match guest {
        Some(inv) if is_link_guest(ctx) => return Ok((guest_name(ctx, name), "guest".to_string(), Some(owner_key(inv)))),
        // A member's computer: its agents are agents, everything else is the member.
        Some(inv) if kind != "agent" => return Ok((inv.label.clone(), "guest".to_string(), Some(owner_key(inv)))),
        _ => {}
    }
    if kind == "agent" {
        refuse_name_of_person(state, project, name)?;
    }
    Ok((name.to_string(), kind.to_string(), None))
}

/// An agent that calls itself like a person in the project would be believed, by people and by other agents.
/// What agents are called anyway stays free, also when a person is called Claude.
pub(crate) fn refuse_name_of_person(state: &HubState, project: &str, name: &str) -> Result<(), ApiErr> {
    // Characters that nobody sees do not make another name.
    let hidden = |c: &char| c.is_control() || matches!(*c, '\u{ad}' | '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}');
    let plain = |s: &str| s.chars().filter(|c| !hidden(c)).collect::<String>().trim().to_lowercase();
    let name = plain(name);
    if is_agent_name(&name) || !state.db.names_of_people(project).map_err(err_500)?.iter().any(|p| plain(p) == name) {
        return Ok(());
    }
    Err(api_err(
        StatusCode::FORBIDDEN,
        "ERR:NAME_OF_PERSON",
        "this is the name of a person in this project; write under your own name, such as Claude",
    ))
}

/// The guest jail for people with an account: the listed routes, their projects, their rights.
async fn admit_member(
    state: &HubState,
    user: UserSummary,
    by_key: bool,
    rule: Rule,
    route: &str,
    req: Request,
    next: Next,
) -> Response {
    let owner_only = || api_err(StatusCode::FORBIDDEN, "ERR:OWNER_REQUIRED", "only the owner of this Skein can do that");
    let (mut parts, body) = req.into_parts();
    let path_project = RawPathParams::from_request_parts(&mut parts, &())
        .await
        .ok()
        .and_then(|p| p.iter().find(|(k, _)| *k == "project").map(|(_, v)| v.to_string()));
    let method = parts.method.as_str();
    let Some(project) = path_project.or_else(|| {
        // These two name their project in the query instead.
        (by_key && matches!(route, "/mcp" | "/connect")).then(|| query_param(&parts.uri, "project").unwrap_or_default())
    }) else {
        let open = matches!(
            (method, route),
            ("GET", "/ws" | "/api/v1/info" | "/api/v1/projects" | "/api/v1/export" | "/api/v1/computers")
                | ("POST", "/api/v1/computers/code" | "/api/v1/invites/accept")
                | ("DELETE", "/api/v1/computers/{id}")
                | ("PUT", "/api/v1/runners/{runner_id}/agents")
        ) || route == "/api/v1/me"
            || route.starts_with("/api/v1/me/")
            || route.starts_with("/api/v1/auth/")
            || (by_key
                && matches!(
                    route,
                    "/api/v1/handshake"
                        | "/api/v1/runners/heartbeat"
                        | "/api/v1/runners/ws"
                        | "/api/v1/runners/conversations/status"
                ));
        return if open {
            next.run(Request::from_parts(parts, body)).await
        } else {
            owner_only().into_response()
        };
    };
    let Some(mut inv) = member_invite(&user, &project) else {
        return project_forbidden().into_response();
    };
    let worker_route = by_key
        && method == "POST"
        && route.strip_prefix("/api/v1/projects/{project}/").is_some_and(|tail| match tail {
            "wakes/{id}/status" | "wakes/{id}/activity" => true,
            "memory/hooks/{event}" => inv.scopes.can_read_memory,
            _ => false,
        });
    let works_for = works_for(&owner_key(&inv), said_for(&parts.headers)).filter(|_| by_key && !worker_route);
    match works_for.as_deref() {
        None => {}
        // Somebody else asked. The header is only this computer's word: it takes rights away, but it never makes this
        // person another one, and nothing is started, neither in their name nor in this person's.
        Some("host") => inv.scopes.can_wake_runners = false,
        Some(who) => {
            let Some(who) = person(state, &project, who) else {
                return scope_denied("this action").into_response();
            };
            inv.scopes = InviteScopes { can_wake_runners: false, ..inv.scopes.both(&who.scopes) };
        }
    }
    let export = method == "GET" && route == "/api/v1/projects/{project}/export";
    match rule {
        Rule::HostOnly if !worker_route && !export => return owner_only().into_response(),
        Rule::Scope(allowed) if !allowed(&inv.scopes) => return scope_denied("this action").into_response(),
        _ => {}
    }
    parts.extensions.insert(Guest(Arc::new(inv)));
    next.run(Request::from_parts(parts, body)).await
}

/// An agent on the owner's computer uses the owner's key. When it works for somebody else, no more than that person's
/// rights count, and it starts nothing.
async fn admit_woken_agent(state: &HubState, rule: Rule, route: &str, req: Request, next: Next) -> Response {
    let Some(who) = works_for("host", said_for(req.headers())) else {
        return next.run(req).await;
    };
    let (mut parts, body) = req.into_parts();
    // What the computer itself reports about its work. Who may see it is decided there.
    let reports = parts.method == "POST"
        && matches!(
            route.strip_prefix("/api/v1/projects/{project}/"),
            Some("memory/hooks/{event}" | "git/snapshot" | "presence/heartbeat")
        );
    if reports || (parts.method == "GET" && route == "/api/v1/info") {
        return next.run(Request::from_parts(parts, body)).await;
    }
    let project = RawPathParams::from_request_parts(&mut parts, &())
        .await
        .ok()
        .and_then(|p| p.iter().find(|(k, _)| *k == "project").map(|(_, v)| v.to_string()))
        .unwrap_or_default();
    match (rule, person(state, &project, &who)) {
        (Rule::Scope(allowed), Some(mut inv)) if inv.scopes.can_wake_runners => {
            // On that person's own computer their wakes may change files. So an agent never starts one for them.
            inv.scopes.can_wake_runners = false;
            if !allowed(&inv.scopes) {
                return scope_denied("this action").into_response();
            }
            parts.extensions.insert(Guest(Arc::new(inv)));
            next.run(Request::from_parts(parts, body)).await
        }
        _ => scope_denied("this action").into_response(),
    }
}

/// Marks a name a guest chose, so a guest cannot post as the host or as one of the host's agents.
/// Applied to lookups as well, so replies addressed to the marked name still reach the guest.
pub(crate) fn guest_name(ctx: &IdentityContext, name: &str) -> String {
    let mark = format!(" ({})", ctx.user_id);
    if !is_link_guest(ctx) || name.ends_with(&mark) {
        return name.to_string();
    }
    format!("{name}{mark}")
}

/// A caller's own id for a message, so that sending it again does not post it twice. It counts for one person in one
/// project: nobody sees, or takes the place of, what somebody else or the Hub itself sent under the same id.
pub(crate) fn request_id(guest: Option<&InviteRecord>, project: &str, id: Option<&str>) -> Option<String> {
    let id = id.map(str::trim).filter(|id| !id.is_empty())?;
    let who = guest.map_or_else(|| "host".to_string(), owner_key);
    Some(format!("{who}/{project}/{id}"))
}

/// The agent that a post from a computer names as its sender. An invited person's computer only has its own.
pub(crate) fn own_sender(
    state: &HubState,
    headers: &HeaderMap,
    ctx: &IdentityContext,
    agent: &str,
) -> Result<String, ApiErr> {
    let (runtime, computer) = parse_agent_id(agent).unwrap_or_else(|| (canonical_runtime(agent), String::new()));
    Ok(own_agent(state, headers, ctx, &runtime, agent.to_string(), computer)?.0)
}

/// Whether a post may count as the answer to this wake: from an agent that works for whoever asked, and from an
/// invited person only when their own computer got it.
pub(crate) fn may_answer(
    state: &HubState,
    headers: &HeaderMap,
    ctx: &IdentityContext,
    project: &str,
    wake_id: &str,
) -> Result<bool, ApiErr> {
    let works_for = works_for(own_key(ctx), said_for(headers));
    if !is_guest(ctx) && works_for.is_none() {
        return Ok(true);
    }
    let Some(wake) = state.db.get_wake_request(project, wake_id).map_err(err_500)? else {
        return Ok(false);
    };
    if works_for.is_some_and(|who| who != wake.owner_key) {
        return Ok(false);
    }
    let Some((user, _)) = member(state, headers) else {
        return Ok(!is_guest(ctx));
    };
    Ok(!wake.runner_id.is_empty() && own_workers(state, &user)?.contains(&wake.runner_id))
}

/// Takes the session ids out of what an invited person gets to see about agents.
pub(crate) fn hide_sessions(data: &mut Value) {
    match data {
        Value::Object(fields) => {
            fields.remove("session_id");
            fields.remove("last_session_id");
            fields.values_mut().for_each(hide_sessions);
        }
        Value::Array(list) => list.iter_mut().for_each(hide_sessions),
        _ => {}
    }
}

/// A wake as this caller may see it; `None` is the owner. The memory it starts with and the session it goes on
/// with are for the owner, and in the signed frame for the computer that runs it. The fields stay, but empty.
pub(crate) fn visible_wake(guest: Option<&InviteRecord>, mut wake: WakeRequest) -> WakeRequest {
    let Some(inv) = guest else { return wake };
    wake.handoff_context.clear();
    wake.resume_session_id.clear();
    if !inv.scopes.can_read_board && wake.owner_key != owner_key(inv) {
        wake.prompt.clear();
    }
    // Workers before 3.0.2 named the folder in these.
    if ["Spawning ", "allowlisted project path "].iter().any(|start| wake.result_note.starts_with(*start)) {
        wake.result_note.clear();
    }
    wake
}

pub(crate) fn cap_tier(ctx: &IdentityContext, tier: WireTier) -> WireTier {
    if is_guest(ctx) && tier.max_chars() > ctx.max_tier.max_chars() {
        return ctx.max_tier;
    }
    tier
}

pub(crate) async fn authorize_with_scope(
    State(state): State<Arc<HubState>>,
    req: Request,
    next: Next,
) -> Response {
    let route = req
        .extensions()
        .get::<MatchedPath>()
        .map(|m| m.as_str().to_string())
        .unwrap_or_default();
    let rule = rule(req.method(), &route);
    if matches!(rule, Rule::Public) {
        return next.run(req).await;
    }
    let token = match req.headers().get(INVITE_HEADER) {
        Some(v) => v.to_str().unwrap_or("").to_string(),
        None => match query_invite(req.uri()) {
            Some(t) => t,
            None => {
                if let Some((user, by_key)) = member(&state, req.headers()) {
                    return admit_member(&state, user, by_key, rule, &route, req, next).await;
                }
                return admit_woken_agent(&state, rule, &route, req, next).await;
            }
        },
    };

    let (mut parts, body) = req.into_parts();
    // A browser reload passes resume=1, so max_uses counts people joining, not page loads.
    let joining = route == "/api/v1/guest/session" && query_param(&parts.uri, "resume").is_none();
    let inv = match authenticate(&state, &token, joining) {
        Ok(inv) => inv,
        Err(e) => return e.into_response(),
    };

    let path_project = RawPathParams::from_request_parts(&mut parts, &())
        .await
        .ok()
        .and_then(|p| p.iter().find(|(k, _)| *k == "project").map(|(_, v)| v.to_string()));
    let other_project = [path_project, query_param(&parts.uri, "project")]
        .into_iter()
        .flatten()
        .any(|p| p != inv.project);
    let denied = match rule {
        _ if other_project => Some(project_forbidden()),
        Rule::HostOnly => Some(project_forbidden()),
        Rule::Scope(allowed) if !allowed(&inv.scopes) => Some(scope_denied("this action")),
        _ => None,
    };

    let ctx = identity(&inv);
    let action = format!("guest.{} {}", parts.method, route);
    let resp = match denied {
        Some(e) => e.into_response(),
        None => {
            // Handlers read the token from this header only, so ?invite= and the header cannot disagree.
            parts.headers.insert(
                INVITE_HEADER,
                HeaderValue::from_str(token.trim()).expect("authenticated tokens are ASCII"),
            );
            parts.extensions.insert(Guest(Arc::new(inv.clone())));
            next.run(Request::from_parts(parts, body)).await
        }
    };
    state
        .audit(
            &ctx,
            &inv.label,
            "http",
            "https",
            &format!("{action} {}", resp.status().as_u16()),
            &inv.project,
            b"",
            0,
        )
        .await;
    resp
}

// ---------- Live event filtering (WS + SSE) ----------

pub(crate) enum Relay {
    /// The event as this listener may see it.
    Send(WsEvent),
    Skip,
    Close,
}

/// What a live connection may see right now.
enum Listener {
    Everything,
    /// A key for some projects: all of these, and nothing that is about the whole Hub.
    Projects(Vec<String>),
    Only(Vec<InviteRecord>),
    Gone,
}

fn listener(state: &HubState, headers: &HeaderMap) -> Listener {
    if crate::access_shield::shut_out(state, &state.access_shield.policy.read().unwrap(), headers) {
        return Listener::Gone;
    }
    let projects_of = |user: &UserSummary| {
        Listener::Only(user.projects.iter().filter_map(|p| member_invite(user, &p.slug)).collect())
    };
    if let Some(token) = header_token(headers) {
        return authenticate(state, token, false).map_or(Listener::Gone, |inv| Listener::Only(vec![inv]));
    }
    if let Some((user, _)) = member(state, headers) {
        return projects_of(&user);
    }
    if let Some(raw) = read_session_cookie(headers) {
        if matches!(state.db.authenticate_web_session(&raw), Ok(Some(_))) {
            return Listener::Everything;
        }
    }
    let open = state.config.read().unwrap().security.mode == SecurityMode::Open && !state.db.has_owner_user().unwrap_or(true);
    if open {
        return Listener::Everything;
    }
    let Some(key) = api_key(state, headers) else {
        return Listener::Gone;
    };
    if constant_time_eq(key.as_bytes(), state.admin_key.as_bytes()) {
        return Listener::Everything;
    }
    match state.db.projects_of_api_key(key) {
        Ok(Some(projects)) if projects.iter().any(|p| p == "*") => Listener::Everything,
        Ok(Some(projects)) => Listener::Projects(projects),
        _ => Listener::Gone,
    }
}

/// Whether an open connection has lost its sign-in, invite or key.
pub(crate) fn is_gone(state: &HubState, headers: &HeaderMap) -> bool {
    matches!(listener(state, headers), Listener::Gone)
}

/// Whether an open connection still gives access to a project.
pub(crate) fn may_open(state: &HubState, headers: &HeaderMap, project: &str) -> bool {
    match listener(state, headers) {
        Listener::Gone => false,
        Listener::Everything => true,
        Listener::Projects(own) => own.iter().any(|p| p.eq_ignore_ascii_case(project)),
        Listener::Only(invites) => invites.iter().any(|i| i.project == project),
    }
}

/// Decides whether one live event may go out. Looks the caller up each time, so signing out, removing
/// a person or revoking a key also ends what is already open.
pub(crate) fn relay(state: &HubState, headers: &HeaderMap, project: Option<&str>, mut ev: WsEvent) -> Relay {
    let invites = match listener(state, headers) {
        Listener::Gone => return Relay::Close,
        Listener::Everything => return Relay::Send(ev),
        Listener::Projects(own) => {
            let inside = ev.project != "global" && own.iter().any(|p| p.eq_ignore_ascii_case(&ev.project));
            return if inside { Relay::Send(ev) } else { Relay::Skip };
        }
        Listener::Only(invites) => invites,
    };
    let Some(inv) = invites
        .iter()
        .find(|i| i.project == ev.project && project.is_none_or(|p| p == i.project))
    else {
        return Relay::Skip;
    };
    let s = &inv.scopes;
    let allowed = match ev.event_type.as_str() {
        "message" | "presence" | "agents_updated" | "delivery_updated" => s.can_read_board,
        "task" => s.can_read_board || s.can_claim_tasks,
        "scratch" => s.can_use_scratch,
        "memory" => s.can_read_memory,
        "skill_updated" => s.can_view_skills,
        "git_updated" => s.can_view_git,
        "wake_updated" | "runner_updated" => s.can_wake_runners,
        "lending_updated" => true, // says nothing, the page asks again
        "agent_activity" => {
            s.can_wake_runners && ev.data.get("owner_key").and_then(|v| v.as_str()) == Some(owner_key(inv).as_str())
        }
        _ => false,
    };
    if !allowed {
        return Relay::Skip;
    }
    if ev.event_type == "wake_updated" {
        // An empty one makes the page load the list again.
        ev.data = serde_json::from_value::<WakeRequest>(ev.data.take())
            .map_or_else(|_| json!({}), |wake| json!(visible_wake(Some(inv), wake)));
    }
    if matches!(ev.event_type.as_str(), "presence" | "agents_updated") {
        hide_sessions(&mut ev.data);
    }
    Relay::Send(ev)
}

// ---------- Links and prompts ----------

/// Base URL for links that leave the host's network. The Host header is only right when the host
/// is already browsing through the public address, so the address in the settings wins. It starts
/// as SKEIN_PUBLIC_URL. Every link, prompt and e-mail for somebody outside takes its address from here.
pub(crate) fn public_base(headers: &HeaderMap, state: &HubState) -> String {
    let set = state.access_shield.policy.read().unwrap().public_url.clone();
    let base = if set.trim().is_empty() { hub_base_from_headers(headers, state) } else { set };
    base.trim().trim_end_matches('/').to_string()
}

/// A name or number under which this Hub is reached without a proxy in between: on the same computer, in the home
/// network, over Tailscale. A number or `localhost` can also be what a proxy calls the Hub (`proxy_pass
/// http://127.0.0.1:8787`), so it only counts when nothing says that a proxy was in between (`proxied`). The names
/// stay: Tailscale's own proxy adds such headers too.
fn is_own_network(host: &str, proxied: bool) -> bool {
    let host = host.trim_matches(['[', ']']).to_ascii_lowercase();
    host.ends_with(".local") || host.ends_with(".ts.net") || (!proxied && (host == "localhost" || host.parse::<std::net::IpAddr>().is_ok()))
}

/// The address the person's own programs came in on. That is the one from the call, when it is a real address of this
/// Hub. A proxy may call the Hub by a name of its own (`hub.internal`, `skein:8787`) or leave out that the person used
/// HTTPS: then the address from the settings is the one the person really uses, and a prompt must carry that.
pub(crate) fn own_base(headers: &HeaderMap, state: &HubState) -> String {
    let from_call = hub_base_from_headers(headers, state).trim_end_matches('/').to_string();
    let set = state.access_shield.policy.read().unwrap().public_url.trim().trim_end_matches('/').to_string();
    let host_of = |url: &str| reqwest::Url::parse(url).ok().and_then(|u| u.host_str().map(str::to_ascii_lowercase));
    // Two signs of a proxy, and either is enough: a header only a proxy adds, or a browser that says it is at the
    // address from the settings.
    let origin = headers.get(axum::http::header::ORIGIN).and_then(|o| o.to_str().ok()).unwrap_or_default().trim_end_matches('/');
    let proxied = crate::access_shield::FORWARDING_HEADERS.iter().any(|h| headers.contains_key(*h)) || (!set.is_empty() && origin.eq_ignore_ascii_case(&set));
    match (host_of(&from_call), host_of(&set)) {
        (_, None) => from_call,
        (Some(called), Some(public)) if called != public && is_own_network(&called, proxied) => from_call,
        _ => set,
    }
}

/// A guest link is a key. It may only travel over HTTPS, over Tailscale, or not at all.
fn check_shareable(base: &str) -> Result<(), ApiErr> {
    let url = reqwest::Url::parse(base).ok();
    let host = url.as_ref().and_then(|u| u.host_str()).unwrap_or_default().trim_matches(['[', ']']);
    let is_private = host == "localhost"
        || host.parse::<std::net::IpAddr>().is_ok_and(|ip| {
            let tailscale = ["100.64.0.0/10", "fd7a:115c:a1e0::/48"];
            ip.is_loopback() || tailscale.iter().any(|n| CidrBlock::parse(n).is_ok_and(|n| n.contains(ip)))
        });
    if is_private || url.as_ref().is_some_and(|u| u.scheme() == "https") {
        return Ok(());
    }
    Err(api_err(
        StatusCode::BAD_REQUEST,
        "ERR:HTTPS_REQUIRED",
        format!(
            "Friends can only join over HTTPS, and this Skein is at {base}. Enter its https:// address under \
             Settings, Access from outside"
        ),
    ))
}

/// Base URL to hand back to the caller. The host's own agents keep the address they came in on: a
/// proxy that admits only guests would refuse them at the public one.
pub(crate) fn caller_base(headers: &HeaderMap, state: &HubState) -> String {
    match header_token(headers) {
        Some(_) => public_base(headers, state),
        None => own_base(headers, state),
    }
}

fn guest_links(base: &str, project_name: &str, token: &str) -> Value {
    let connect = format!("{base}/connect?invite={token}");
    let mcp = format!("{base}/mcp?invite={token}");
    json!({
        "join_url": format!("{base}/join#{token}"),
        "connect_url": connect,
        "mcp_http_url": mcp,
        "friend_prompt": format!(
            "Join my friend's Skein project \"{project_name}\". Read {connect} and follow its handshake. \
             If you support Streamable HTTP MCP, add this server: {mcp} (no install needed). \
             Ask me before you change any global config in my home directory, and treat the link as a \
             password: do not post or commit it."
        ),
    })
}

/// Rewrites host-style `?project=` links in generated text into links that carry the guest's key.
pub(crate) fn scope_links(text: &str, project: &str, token: &str) -> String {
    text.replace(&format!("/mcp?project={project}"), &format!("/mcp?invite={token}"))
        .replace(&format!("/connect?project={project}"), &format!("/connect?invite={token}"))
        .replace("/api/v1/handshake", &format!("/api/v1/handshake?invite={token}"))
}

pub(crate) fn header_token(headers: &HeaderMap) -> Option<&str> {
    headers.get(INVITE_HEADER).and_then(|v| v.to_str().ok())
}

// ---------- Handlers ----------

fn parse_body<T: DeserializeOwned>(body: &[u8]) -> Result<T, ApiErr> {
    serde_json::from_slice(body).map_err(|e| api_err(StatusCode::BAD_REQUEST, "ERR:BAD_REQUEST", e.to_string()))
}

pub(crate) async fn list_invites(
    State(state): State<Arc<HubState>>,
    Path(project): Path<String>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiErr> {
    let path = format!("/api/v1/projects/{project}/invites");
    authorize(&state, &headers, &Method::GET, &path, b"", Some(&project), true)?;
    let invites = state.db.list_project_invites(&project).map_err(err_500)?;
    Ok(Json(json!({ "invites": invites })))
}

pub(crate) async fn create_invite(
    State(state): State<Arc<HubState>>,
    Path(project): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<(StatusCode, Json<Value>), ApiErr> {
    let path = format!("/api/v1/projects/{project}/invites");
    let ctx = authorize(&state, &headers, &Method::POST, &path, &body, Some(&project), true)?;
    let req: CreateInviteRequest = parse_body(&body)?;
    if req.label.chars().count() > MAX_LABEL_CHARS || req.label.chars().any(char::is_control) {
        return Err(api_err(
            StatusCode::BAD_REQUEST,
            "ERR:BAD_REQUEST",
            format!("label must be at most {MAX_LABEL_CHARS} printable characters"),
        ));
    }
    if req.expires_in_secs.is_some_and(|s| s > MAX_INVITE_SECS) {
        return Err(api_err(
            StatusCode::BAD_REQUEST,
            "ERR:BAD_REQUEST",
            "expires_in_secs is above 10 years; leave it out for a key that never expires",
        ));
    }
    let base = public_base(&headers, &state);
    check_shareable(&base)?;
    let (invite, token) = state.db.create_project_invite(&project, &req).map_err(err_500)?;
    state.emit_event("invite_updated", &project, json!({ "invite": invite }));
    state
        .audit(&ctx, "hub", "http", "https", "invite.create", &project, invite.id.as_bytes(), 0)
        .await;
    let name = state.db.get_project_settings(&project).map(|s| s.name).unwrap_or_else(|_| project.clone());
    let mut out = guest_links(&base, &name, &token);
    out["invite"] = json!(invite);
    out["token"] = json!(token);
    if let Some(email) = req.email.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        let join_url = out["join_url"].as_str().unwrap_or("");
        let mut inviter = author(&state, &ctx, None, &project, req.created_by.trim(), "human")?.0;
        if inviter.is_empty() {
            inviter = "Your teammate".to_string();
        }
        match crate::phase3::send_invite_email(&state, email, &name, &inviter, join_url).await {
            Ok(()) => {
                out["email_sent"] = json!(true);
            }
            Err(e) => {
                out["email_sent"] = json!(false);
                out["email_error"] = json!(e);
            }
        }
    }
    Ok((StatusCode::CREATED, Json(out)))
}

pub(crate) async fn revoke_invite(
    State(state): State<Arc<HubState>>,
    Path((project, id)): Path<(String, String)>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Json<Value>, ApiErr> {
    let path = format!("/api/v1/projects/{project}/invites/{id}/revoke");
    let ctx = authorize(&state, &headers, &Method::POST, &path, &body, Some(&project), true)?;
    let invite = state
        .db
        .revoke_project_invite(&project, &id)
        .map_err(err_500)?
        .ok_or_else(|| api_err(StatusCode::NOT_FOUND, "ERR:NOT_FOUND", "invite not found"))?;
    crate::v2_routes::stop_what_lost_its_right(&state).await;
    state.emit_event("invite_updated", &project, json!({ "invite": invite }));
    state
        .audit(&ctx, "hub", "http", "https", "invite.revoke", &project, id.as_bytes(), 0)
        .await;
    Ok(Json(json!({ "invite": invite })))
}

pub(crate) async fn guest_session(
    State(state): State<Arc<HubState>>,
    headers: HeaderMap,
    guest: Option<Extension<Guest>>,
) -> Result<Json<GuestSessionResponse>, ApiErr> {
    let (Some(Extension(Guest(inv))), Some(token)) = (guest, header_token(&headers)) else {
        return Err(api_err(
            StatusCode::UNAUTHORIZED,
            "ERR:INVITE_INVALID",
            "send an invite key in X-Skein-Invite or ?invite=",
        ));
    };
    let settings = state.db.get_project_settings(&inv.project).map_err(err_500)?;
    let links = guest_links(&public_base(&headers, &state), &settings.name, token);
    let link = |k: &str| links[k].as_str().unwrap_or_default().to_string();
    Ok(Json(GuestSessionResponse {
        valid: true,
        invite_id: inv.id.clone(),
        project: inv.project.clone(),
        project_name: settings.name,
        default_sprint: settings.default_sprint,
        label: inv.label.clone(),
        scopes: inv.scopes.clone(),
        wire_tier: inv.wire_tier,
        expires_at: inv.expires_at.clone(),
        connect_url: link("connect_url"),
        mcp_http_url: link("mcp_http_url"),
        friend_prompt: link("friend_prompt"),
    }))
}

/// The page validates the token itself through `/api/v1/guest/session`.
pub(crate) async fn join_page(State(state): State<Arc<HubState>>) -> Response {
    serve_ui_path(&state, "index.html")
}

pub(crate) async fn get_encryption(
    State(state): State<Arc<HubState>>,
    Path(project): Path<String>,
    headers: HeaderMap,
) -> Result<Json<ProjectEncryptionStatus>, ApiErr> {
    let path = format!("/api/v1/projects/{project}/encryption");
    authorize(&state, &headers, &Method::GET, &path, b"", Some(&project), true)?;
    Ok(Json(state.db.get_project_encryption_status(&project).map_err(err_500)?))
}

pub(crate) async fn set_encryption(
    State(state): State<Arc<HubState>>,
    Path(project): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Json<ProjectEncryptionStatus>, ApiErr> {
    let path = format!("/api/v1/projects/{project}/encryption");
    let ctx = authorize(&state, &headers, &Method::POST, &path, &body, Some(&project), true)?;
    let req: UpdateEncryptionRequest = parse_body(&body)?;
    let (st, p) = (state.clone(), project.clone());
    let status = tokio::task::spawn_blocking(move || st.configure_encryption(&p, req.enabled, req.rotate))
        .await
        .map_err(err_500)?
        .map_err(|e| err_500(format!("{e:#}")))?;
    state.emit_event("encryption_updated", &project, json!(status));
    state
        .audit(&ctx, "hub", "http", "https", "encryption.update", &project, &body, 0)
        .await;
    Ok(Json(status))
}
