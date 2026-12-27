//! v2.0.0 Hub Routes:
//! - Self-Negotiating Agent Handshake (`GET /connect`, `POST /api/v1/handshake`, `GET /api/v1/projects/:p/handshakes`)
//! - Hub-Native Streamable HTTP MCP (`POST /mcp`, `GET /mcp`)
//! - Quirky Cross-Project Overview (`GET /api/v1/overview`)
//! - Project Agents Roster & Carryover (`/api/v1/projects/:p/agents*`)
//! - Canonical Project Skills, Revisions, Evolution & Compiled Bundle (`/api/v1/projects/:p/skills*`)
//! - Client-Pushed Visual Git Telemetry & GitHub PR Poller (`/api/v1/projects/:p/git*`)
//! - Outbound `skein runner` & Workspace `@Mention` Remote Wake (`/api/v1/runners*`, `/api/v1/projects/:p/wake*`)
//! - Dedicated Settings, Wire Config & BYOM Live Test Connection

use axum::{
    extract::{Path, Query, State},
    http::{header, HeaderMap, Method, StatusCode},
    response::IntoResponse,
    routing::{delete, get, patch, post},
    Extension, Json, Router,
};
use serde::Deserialize;
use serde_json::{json, Value};
use std::sync::Arc;

use skein_core::{
    config::SecurityMode,
    db::DbError,
    guardrails::{count_tokens, redact_sensitive},
    security::{generate_wake_key, sign_wake_frame},
    skills::{
        build_gui_app_mcp_prompt, build_universal_connect_prompt, canonical_runtime,
        compile_skill_bundle, evaluate_handshake, git_overview_to_summary, parse_github_owner_repo,
        render_connect_instructions, scrub_git_url, skill_matches_runtime,
    },
    types::*,
};

use crate::guest::{self, api_err, guest_name, is_guest, Guest};
use crate::mcp_http::{get_mcp_info, post_mcp};
use crate::server::{authorize, err_500, HubState};

pub fn v2_router() -> Router<Arc<HubState>> {
    Router::new()
        // Self-Negotiating Agent Handshake + Native Streamable HTTP MCP
        .route("/connect", get(get_connect_prompt))
        .route("/mcp", get(get_mcp_info).post(post_mcp))
        .route("/api/v1/handshake", post(post_handshake))
        .route("/api/v1/projects/{project}/handshakes", get(list_handshakes))
        // Quirky Overview
        .route("/api/v1/overview", get(get_overview))
        // Project Agents Roster
        .route(
            "/api/v1/projects/{project}/agents",
            get(list_project_agents)
                .put(replace_project_agents)
                .post(add_project_agent),
        )
        .route(
            "/api/v1/projects/{project}/agents/{runtime}",
            delete(remove_project_agent),
        )
        // Canonical Skills IR, Revisions, Revert, Bootstrap, Evolve & Bundle
        .route(
            "/api/v1/projects/{project}/skills",
            get(list_skills).post(create_skill),
        )
        .route(
            "/api/v1/projects/{project}/skills/bootstrap",
            post(bootstrap_skills),
        )
        .route(
            "/api/v1/projects/{project}/skills/evolve",
            post(evolve_skills),
        )
        .route(
            "/api/v1/projects/{project}/skills/bundle",
            get(get_skills_bundle),
        )
        .route(
            "/api/v1/projects/{project}/skills/{id}",
            patch(update_skill).delete(delete_skill),
        )
        .route(
            "/api/v1/projects/{project}/skills/{id}/revisions",
            get(list_skill_revisions),
        )
        .route(
            "/api/v1/projects/{project}/skills/{id}/revert",
            post(revert_skill),
        )
        // Client-Pushed Visual Git & GitHub PR Poller
        .route("/api/v1/projects/{project}/git", get(get_git_overview))
        .route(
            "/api/v1/projects/{project}/git/snapshot",
            post(post_git_snapshot),
        )
        .route(
            "/api/v1/projects/{project}/git/refresh",
            post(refresh_git_prs),
        )
        // Outbound `skein runner` & Workspace @Mention Remote Wake
        .route("/api/v1/runners/heartbeat", post(post_runner_heartbeat))
        .route("/api/v1/admin/runners/{runner_id}/key", post(provision_runner_wake_key))
        .route("/api/v1/projects/{project}/runners", get(list_project_runners))
        .route("/api/v1/projects/{project}/wake", post(create_wake))
        .route("/api/v1/projects/{project}/wakes", get(list_wakes))
        .route(
            "/api/v1/projects/{project}/wakes/{id}/status",
            post(update_wake_status),
        )
        // Dedicated Settings, Wire Config & BYOM Live Test Connection
        .route(
            "/api/v1/projects/{project}/settings",
            get(get_project_settings).patch(update_project_settings),
        )
        .route(
            "/api/v1/wire/config",
            get(get_wire_config).patch(update_wire_config),
        )
        .route("/api/v1/memory/test", post(test_memory_connection))
}

pub(crate) fn hub_base_from_headers(headers: &HeaderMap, state: &HubState) -> String {
    if let Some(host) = headers.get(header::HOST).and_then(|v| v.to_str().ok()) {
        let proto = headers
            .get("x-forwarded-proto")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("http");
        return format!("{proto}://{host}");
    }
    let addr = state.config.read().unwrap().hub.http_addr.clone();
    format!("http://{}", addr.replace("0.0.0.0", "127.0.0.1"))
}

// ---------- Self-Negotiating Handshake ----------

#[derive(Deserialize)]
struct ConnectQuery {
    project: Option<String>,
}

async fn get_connect_prompt(
    State(state): State<Arc<HubState>>,
    headers: HeaderMap,
    guest: Option<Extension<Guest>>,
    Query(q): Query<ConnectQuery>,
) -> impl IntoResponse {
    let project = guest
        .map(|g| g.0 .0.project.clone())
        .or(q.project)
        .unwrap_or_else(|| "default".to_string());
    let base = guest::caller_base(&headers, &state);
    let mut text = render_connect_instructions(&base, &project, env!("CARGO_PKG_VERSION"));
    if let Some(token) = guest::header_token(&headers) {
        text = guest::scope_links(&text, &project, token);
    }
    ([(header::CONTENT_TYPE, "text/plain; charset=utf-8")], text)
}

async fn post_handshake(
    State(state): State<Arc<HubState>>,
    headers: HeaderMap,
    guest: Option<Extension<Guest>>,
    Json(mut req): Json<HandshakeRequest>,
) -> std::result::Result<Json<HandshakeResponse>, (StatusCode, Json<Value>)> {
    let guest = guest.map(|g| g.0 .0);
    if req.project.trim().is_empty() {
        req.project = guest.as_ref().map_or("default", |g| g.project.as_str()).to_string();
    }
    let body_bytes = serde_json::to_vec(&req).unwrap_or_default();
    let sec_mode = state.config.read().unwrap().security.mode;
    let auth_res = authorize(
        &state,
        &headers,
        &Method::POST,
        "/api/v1/handshake",
        &body_bytes,
        Some(&req.project),
        false,
    );
    if guest.is_some() {
        auth_res.as_ref().map_err(Clone::clone)?;
    }
    let requires_approval = sec_mode == SecurityMode::Strict && auth_res.is_err();
    let ctx = auth_res.unwrap_or_else(|_| IdentityContext::open_dev());
    req.agent_name = guest_name(&ctx, &req.agent_name);

    let base = guest::caller_base(&headers, &state);
    let (status, passed, missing, next_action) =
        evaluate_handshake(&base, env!("CARGO_PKG_VERSION"), &req, requires_approval);

    let record = state
        .db
        .upsert_handshake(
            &req.project,
            &req.agent_name,
            &req.runtime,
            &req.surface,
            &req.os,
            &status,
            &req.capabilities,
            &passed,
            &missing,
        )
        .map_err(err_500)?;

    // Ensure project exists, bootstrap starter skills if empty, and activate this runtime on the roster
    let existing_skills = state
        .db
        .list_skills(&req.project, None, None)
        .unwrap_or_default();
    if existing_skills.is_empty() && guest.is_none() {
        let _ = state
            .db
            .bootstrap_project_skills(&req.project, &[], None, false);
    }

    let is_ready = status == "ready" || status == "ready_http_mcp";
    // The roster is the host's: a guest's agent must not rename or enable entries in it.
    if is_ready && guest.is_none() {
        let _ = state.db.upsert_project_agent(
            &req.project,
            &ProjectAgentInput {
                runtime: canonical_runtime(&req.runtime),
                display_name: Some(req.agent_name.clone()),
                role_hint: None,
                enabled: true,
                preferred_tier: None,
            },
        );
    }

    let carryover_bundle = if is_ready {
        let settings = state.db.get_project_settings(&req.project).map_err(err_500)?;
        let agents = state.db.list_project_agents(&req.project).unwrap_or_default();
        let all_skills = state
            .db
            .list_skills(&req.project, None, Some("active"))
            .unwrap_or_default();
        let canon = canonical_runtime(&req.runtime);
        let bundle = compile_skill_bundle(&req.project, &settings, &agents, &all_skills, &canon);
        let matched_skills: Vec<ProjectSkill> = all_skills
            .into_iter()
            .filter(|s| skill_matches_runtime(s, &canon))
            .collect();
        let latest_summary = state
            .summaries(&req.project, 1)
            .ok()
            .and_then(|mut v| v.pop());
        let tasks = state
            .db
            .list_tasks(&req.project, Some(&settings.default_sprint), None, None)
            .unwrap_or_default();
        let unread_messages = state
            .message_index(&req.project, Some(&settings.default_sprint), 0, Some(&req.agent_name), 20)
            .unwrap_or_default();
        let git_summary = state
            .db
            .get_git_overview(&req.project)
            .ok()
            .as_ref()
            .and_then(git_overview_to_summary);

        let mut carry = CarryoverBundle {
            project: req.project.clone(),
            sprint: settings.default_sprint,
            agents_md_block: bundle.agents_md_block,
            skills: matched_skills,
            latest_summary,
            tasks,
            unread_messages,
            git_summary,
        };
        if let Some(scopes) = guest.as_ref().map(|g| &g.scopes) {
            if !scopes.can_view_skills {
                carry.agents_md_block.clear();
                carry.skills.clear();
            }
            if !scopes.can_read_memory {
                carry.latest_summary = None;
            }
            if !scopes.can_read_board {
                carry.unread_messages.clear();
                if !scopes.can_claim_tasks {
                    carry.tasks.clear();
                }
            }
            if !scopes.can_view_git {
                carry.git_summary = None;
            }
        }
        Some(carry)
    } else {
        None
    };

    state.emit_event(
        "handshake_updated",
        &req.project,
        serde_json::to_value(&record).unwrap_or(json!({})),
    );
    state
        .audit(
            &ctx,
            &req.agent_name,
            "http",
            "https",
            "handshake.check",
            &req.project,
            &body_bytes,
            0,
        )
        .await;

    let mcp_http_url = format!("{}/mcp?project={}", base.trim_end_matches('/'), req.project);
    let mut resp = HandshakeResponse {
        handshake: record,
        next_action,
        universal_prompt: build_universal_connect_prompt(&base, &req.project),
        gui_app_prompt: build_gui_app_mcp_prompt(&base, &req.project, "AI App"),
        mcp_http_url,
        carryover_bundle: None,
    };
    if let Some(token) = guest::header_token(&headers) {
        let text = serde_json::to_string(&resp).map_err(err_500)?;
        resp = serde_json::from_str(&guest::scope_links(&text, &req.project, token)).map_err(err_500)?;
    }
    resp.carryover_bundle = carryover_bundle;
    Ok(Json(resp))
}

async fn list_handshakes(
    State(state): State<Arc<HubState>>,
    Path(project): Path<String>,
    headers: HeaderMap,
) -> std::result::Result<Json<Value>, (StatusCode, Json<Value>)> {
    let path = format!("/api/v1/projects/{project}/handshakes");
    let _ctx = authorize(&state, &headers, &Method::GET, &path, b"", Some(&project), false)?;
    let list = state.db.list_handshakes(&project).map_err(err_500)?;
    let base = guest::caller_base(&headers, &state);
    let b = base.trim_end_matches('/');
    Ok(Json(json!({
        "handshakes": list,
        "connect_url": format!("{b}/connect?project={project}"),
        "mcp_http_url": format!("{b}/mcp?project={project}"),
        "universal_prompt": build_universal_connect_prompt(&base, &project),
        "gui_app_prompt": build_gui_app_mcp_prompt(&base, &project, "Claude Desktop / Antigravity / Cursor / Codex")
    })))
}

// ---------- Quirky Cross-Project Overview ----------

async fn get_overview(
    State(state): State<Arc<HubState>>,
    headers: HeaderMap,
) -> std::result::Result<Json<OverviewResponse>, (StatusCode, Json<Value>)> {
    let _ctx = authorize(&state, &headers, &Method::GET, "/api/v1/overview", b"", None, false)?;
    let (prov, model) = {
        let c = state.config.read().unwrap();
        (c.memory.provider.clone(), c.memory.model.clone())
    };
    let scratch_max = *state.scratch_max_bytes.read().unwrap();
    let nats_ok = state.nats.is_some();
    let ov = state
        .db
        .build_overview(
            nats_ok,
            if nats_ok { "nats" } else { "https" },
            &prov,
            &model,
            scratch_max,
        )
        .map_err(err_500)?;
    Ok(Json(ov))
}

// ---------- Project Agents Roster ----------

fn enrich_agents_live(state: &HubState, project: &str, mut agents: Vec<ProjectAgent>) -> Vec<ProjectAgent> {
    let pres = state.presence.read().unwrap();
    let runners = state.db.list_wake_runners(Some(project)).unwrap_or_default();
    for a in &mut agents {
        let canon = canonical_runtime(&a.runtime);
        if let Some(p) = pres.values().find(|p| {
            p.project == project
                && (canonical_runtime(&p.runtime) == canon
                    || canonical_runtime(&p.agent_id) == canon)
        }) {
            a.presence_status = p.status.clone();
        }
        a.runner_online = runners.iter().any(|r| {
            r.is_online
                && r.agents
                    .iter()
                    .any(|ra| ra == "*" || canonical_runtime(ra) == canon)
        });
    }
    agents
}

async fn list_project_agents(
    State(state): State<Arc<HubState>>,
    Path(project): Path<String>,
    headers: HeaderMap,
) -> std::result::Result<Json<Value>, (StatusCode, Json<Value>)> {
    let path = format!("/api/v1/projects/{project}/agents");
    let _ctx = authorize(&state, &headers, &Method::GET, &path, b"", Some(&project), false)?;
    let agents = state.db.list_project_agents(&project).map_err(err_500)?;
    let enriched = enrich_agents_live(&state, &project, agents);
    Ok(Json(json!({ "agents": enriched })))
}

async fn replace_project_agents(
    State(state): State<Arc<HubState>>,
    Path(project): Path<String>,
    headers: HeaderMap,
    Json(req): Json<ReplaceProjectAgentsRequest>,
) -> std::result::Result<Json<Value>, (StatusCode, Json<Value>)> {
    let path = format!("/api/v1/projects/{project}/agents");
    let body_bytes = serde_json::to_vec(&req).unwrap_or_default();
    let ctx = authorize(&state, &headers, &Method::PUT, &path, &body_bytes, Some(&project), false)?;
    let (agents, skills_added) = state
        .db
        .replace_project_agents(&project, &req.agents)
        .map_err(err_500)?;
    let enriched = enrich_agents_live(&state, &project, agents);
    state.emit_event("agents_updated", &project, json!({"agents": enriched}));
    for sk in &skills_added {
        state.emit_event("skill_updated", &project, serde_json::to_value(sk).unwrap_or(json!({})));
    }
    state
        .audit(&ctx, "hub", "http", "https", "agents.replace", &project, &body_bytes, 0)
        .await;
    Ok(Json(json!({ "agents": enriched, "skills_added": skills_added })))
}

async fn add_project_agent(
    State(state): State<Arc<HubState>>,
    Path(project): Path<String>,
    headers: HeaderMap,
    Json(req): Json<ProjectAgentInput>,
) -> std::result::Result<(StatusCode, Json<Value>), (StatusCode, Json<Value>)> {
    let path = format!("/api/v1/projects/{project}/agents");
    let body_bytes = serde_json::to_vec(&req).unwrap_or_default();
    let ctx = authorize(&state, &headers, &Method::POST, &path, &body_bytes, Some(&project), false)?;
    let (agent, skills_added) = state
        .db
        .upsert_project_agent(&project, &req)
        .map_err(err_500)?;
    state.emit_event("agents_updated", &project, json!({"agent": agent}));
    for sk in &skills_added {
        state.emit_event("skill_updated", &project, serde_json::to_value(sk).unwrap_or(json!({})));
    }
    state
        .audit(&ctx, "hub", "http", "https", "agents.add", &project, &body_bytes, 0)
        .await;
    Ok((
        StatusCode::CREATED,
        Json(json!({ "agent": agent, "skills_added": skills_added })),
    ))
}

async fn remove_project_agent(
    State(state): State<Arc<HubState>>,
    Path((project, runtime)): Path<(String, String)>,
    headers: HeaderMap,
) -> std::result::Result<Json<Value>, (StatusCode, Json<Value>)> {
    let path = format!("/api/v1/projects/{project}/agents/{runtime}");
    let ctx = authorize(&state, &headers, &Method::DELETE, &path, b"", Some(&project), false)?;
    let agents = state
        .db
        .remove_project_agent(&project, &runtime)
        .map_err(err_500)?;
    let enriched = enrich_agents_live(&state, &project, agents);
    state.emit_event("agents_updated", &project, json!({"agents": enriched}));
    state
        .audit(&ctx, "hub", "http", "https", "agents.remove", &project, runtime.as_bytes(), 0)
        .await;
    Ok(Json(json!({ "removed": canonical_runtime(&runtime), "agents": enriched })))
}

// ---------- Canonical Project Skills ----------

#[derive(Deserialize)]
struct SkillsListQuery {
    agent: Option<String>,
    status: Option<String>,
}

async fn list_skills(
    State(state): State<Arc<HubState>>,
    Path(project): Path<String>,
    headers: HeaderMap,
    Query(q): Query<SkillsListQuery>,
) -> std::result::Result<Json<Value>, (StatusCode, Json<Value>)> {
    let path = format!("/api/v1/projects/{project}/skills");
    let _ctx = authorize(&state, &headers, &Method::GET, &path, b"", Some(&project), false)?;
    let skills = state
        .db
        .list_skills(&project, q.agent.as_deref(), q.status.as_deref())
        .map_err(err_500)?;
    Ok(Json(json!({ "skills": skills })))
}

async fn create_skill(
    State(state): State<Arc<HubState>>,
    Path(project): Path<String>,
    headers: HeaderMap,
    Json(req): Json<CreateSkillRequest>,
) -> std::result::Result<(StatusCode, Json<Value>), (StatusCode, Json<Value>)> {
    let path = format!("/api/v1/projects/{project}/skills");
    let body_bytes = serde_json::to_vec(&req).unwrap_or_default();
    let ctx = authorize(&state, &headers, &Method::POST, &path, &body_bytes, Some(&project), false)?;
    let skill = state.db.create_skill(&project, &req).map_err(err_500)?;
    state.emit_event("skill_updated", &project, serde_json::to_value(&skill).unwrap_or(json!({})));
    state
        .audit(&ctx, "hub", "http", "https", "skill.create", &project, &body_bytes, 0)
        .await;
    Ok((StatusCode::CREATED, Json(json!({ "skill": skill }))))
}

async fn update_skill(
    State(state): State<Arc<HubState>>,
    Path((project, id)): Path<(String, String)>,
    headers: HeaderMap,
    Json(req): Json<UpdateSkillRequest>,
) -> std::result::Result<Json<Value>, (StatusCode, Json<Value>)> {
    let path = format!("/api/v1/projects/{project}/skills/{id}");
    let body_bytes = serde_json::to_vec(&req).unwrap_or_default();
    let ctx = authorize(&state, &headers, &Method::PATCH, &path, &body_bytes, Some(&project), false)?;
    let skill = state.db.update_skill(&project, &id, &req).map_err(|e| match e {
        DbError::NotFound(m) => (StatusCode::NOT_FOUND, Json(json!({"error": m, "code": "ERR:NOT_FOUND"}))),
        other => err_500(other),
    })?;
    state.emit_event("skill_updated", &project, serde_json::to_value(&skill).unwrap_or(json!({})));
    state
        .audit(&ctx, "hub", "http", "https", "skill.update", &project, &body_bytes, 0)
        .await;
    Ok(Json(json!({ "skill": skill })))
}

async fn delete_skill(
    State(state): State<Arc<HubState>>,
    Path((project, id)): Path<(String, String)>,
    headers: HeaderMap,
) -> std::result::Result<StatusCode, (StatusCode, Json<Value>)> {
    let path = format!("/api/v1/projects/{project}/skills/{id}");
    let ctx = authorize(&state, &headers, &Method::DELETE, &path, b"", Some(&project), false)?;
    let deleted = state.db.delete_skill(&project, &id).map_err(err_500)?;
    if !deleted {
        return Err((
            StatusCode::NOT_FOUND,
            Json(json!({"error": "skill not found", "code": "ERR:NOT_FOUND"})),
        ));
    }
    state.emit_event("skill_updated", &project, json!({"deleted": id}));
    state
        .audit(&ctx, "hub", "http", "https", "skill.delete", &project, id.as_bytes(), 0)
        .await;
    Ok(StatusCode::NO_CONTENT)
}

async fn list_skill_revisions(
    State(state): State<Arc<HubState>>,
    Path((project, id)): Path<(String, String)>,
    headers: HeaderMap,
) -> std::result::Result<Json<Value>, (StatusCode, Json<Value>)> {
    let path = format!("/api/v1/projects/{project}/skills/{id}/revisions");
    let _ctx = authorize(&state, &headers, &Method::GET, &path, b"", Some(&project), false)?;
    let revs = state.db.list_skill_revisions(&project, &id).map_err(|e| match e {
        DbError::NotFound(m) => (StatusCode::NOT_FOUND, Json(json!({"error": m, "code": "ERR:NOT_FOUND"}))),
        other => err_500(other),
    })?;
    Ok(Json(json!({ "revisions": revs })))
}

async fn revert_skill(
    State(state): State<Arc<HubState>>,
    Path((project, id)): Path<(String, String)>,
    headers: HeaderMap,
    Json(req): Json<RevertSkillRequest>,
) -> std::result::Result<Json<Value>, (StatusCode, Json<Value>)> {
    let path = format!("/api/v1/projects/{project}/skills/{id}/revert");
    let body_bytes = serde_json::to_vec(&req).unwrap_or_default();
    let ctx = authorize(&state, &headers, &Method::POST, &path, &body_bytes, Some(&project), false)?;
    let author = req.author.as_deref().unwrap_or("user");
    let skill = state
        .db
        .revert_skill(&project, &id, req.version, author)
        .map_err(|e| match e {
            DbError::NotFound(m) => (StatusCode::NOT_FOUND, Json(json!({"error": m, "code": "ERR:NOT_FOUND"}))),
            other => err_500(other),
        })?;
    state.emit_event("skill_updated", &project, serde_json::to_value(&skill).unwrap_or(json!({})));
    state
        .audit(&ctx, author, "http", "https", "skill.revert", &project, &body_bytes, 0)
        .await;
    Ok(Json(json!({ "skill": skill })))
}

async fn bootstrap_skills(
    State(state): State<Arc<HubState>>,
    Path(project): Path<String>,
    headers: HeaderMap,
    Json(req): Json<BootstrapSkillsRequest>,
) -> std::result::Result<Json<Value>, (StatusCode, Json<Value>)> {
    let path = format!("/api/v1/projects/{project}/skills/bootstrap");
    let body_bytes = serde_json::to_vec(&req).unwrap_or_default();
    let _ctx = authorize(&state, &headers, &Method::POST, &path, &body_bytes, Some(&project), false)?;
    let (skills, created_count) = state
        .db
        .bootstrap_project_skills(
            &project,
            &req.detected_stack,
            req.description.as_deref(),
            req.force,
        )
        .map_err(err_500)?;
    state.emit_event("skill_updated", &project, json!({"bootstrapped": created_count}));
    Ok(Json(json!({ "skills": skills, "created_count": created_count })))
}

/// Shared auto-evolution hook called both by `POST .../skills/evolve` and `Stop`/`SessionEnd` hooks.
pub async fn maybe_auto_evolve_skills(
    state: &HubState,
    project: &str,
    summary: Option<&SessionSummary>,
    observations: &[Observation],
    reason_hint: &str,
) -> (Vec<ProjectSkill>, String, String) {
    let settings = match state.db.get_project_settings(project) {
        Ok(s) => s,
        Err(_) => return (vec![], "manual".to_string(), "project settings unavailable".to_string()),
    };
    if settings.skill_evolve_mode == "manual" {
        return (
            vec![],
            "manual".to_string(),
            "Skill auto-evolution is set to manual.".to_string(),
        );
    }

    let mut skills = state.db.list_skills(project, None, None).unwrap_or_default();
    if skills.is_empty() && settings.auto_bootstrap_skills {
        if let Ok((booted, _)) = state.db.bootstrap_project_skills(project, &[], None, false) {
            skills = booted;
        }
    }

    let mem_cfg = state.config.read().unwrap().memory.clone();
    let Some((skill_id, new_body, reason)) = state
        .byom
        .evolve_skill_from_session(&mem_cfg, &skills, observations, summary, reason_hint)
        .await
    else {
        return (
            vec![],
            settings.skill_evolve_mode,
            "No new high-signal learnings to merge yet.".to_string(),
        );
    };

    let target_status = if settings.skill_evolve_mode == "suggest" {
        "proposed".to_string()
    } else {
        "active".to_string()
    };

    match state.db.update_skill(
        project,
        &skill_id,
        &UpdateSkillRequest {
            body_md: Some(new_body),
            status: Some(target_status),
            change_reason: Some(reason.clone()),
            author: Some("skein-auto".to_string()),
            ..Default::default()
        },
    ) {
        Ok(updated) => {
            state.emit_event(
                "skill_updated",
                project,
                serde_json::to_value(&updated).unwrap_or(json!({})),
            );
            (vec![updated], settings.skill_evolve_mode, reason)
        }
        Err(e) => (vec![], settings.skill_evolve_mode, format!("Evolution skipped: {e}")),
    }
}

async fn evolve_skills(
    State(state): State<Arc<HubState>>,
    Path(project): Path<String>,
    headers: HeaderMap,
    Json(req): Json<EvolveSkillsRequest>,
) -> std::result::Result<Json<Value>, (StatusCode, Json<Value>)> {
    let path = format!("/api/v1/projects/{project}/skills/evolve");
    let body_bytes = serde_json::to_vec(&req).unwrap_or_default();
    let _ctx = authorize(&state, &headers, &Method::POST, &path, &body_bytes, Some(&project), false)?;
    let summaries = state.summaries(&project, 1).unwrap_or_default();
    let latest_sum = summaries.first();
    let recent_items = state
        .db
        .search_memory_index(&project, None, None, 12)
        .unwrap_or_default();
    let obs_ids: Vec<i64> = recent_items.iter().map(|i| i.id).collect();
    let (obs, _, _) = state
        .fetch_memory(
            &project,
            &MemoryFetchRequest {
                observation_ids: obs_ids,
                ..Default::default()
            },
        )
        .unwrap_or_default();

    let (evolved, mode, note) = maybe_auto_evolve_skills(
        &state,
        &project,
        latest_sum,
        &obs,
        req.reason.as_deref().unwrap_or(""),
    )
    .await;
    Ok(Json(json!({ "evolved": evolved, "mode": mode, "note": note })))
}

#[derive(Deserialize)]
struct BundleQuery {
    runtime: Option<String>,
}

async fn get_skills_bundle(
    State(state): State<Arc<HubState>>,
    Path(project): Path<String>,
    headers: HeaderMap,
    Query(q): Query<BundleQuery>,
) -> std::result::Result<Json<SkillBundle>, (StatusCode, Json<Value>)> {
    let path = format!("/api/v1/projects/{project}/skills/bundle");
    let _ctx = authorize(&state, &headers, &Method::GET, &path, b"", Some(&project), false)?;
    let settings = state.db.get_project_settings(&project).map_err(err_500)?;
    let agents = state.db.list_project_agents(&project).unwrap_or_default();
    let skills = state
        .db
        .list_skills(&project, None, Some("active"))
        .unwrap_or_default();
    let bundle = compile_skill_bundle(
        &project,
        &settings,
        &agents,
        &skills,
        q.runtime.as_deref().unwrap_or("all"),
    );
    Ok(Json(bundle))
}

// ---------- Visual Git Telemetry & GitHub PR Poller ----------

async fn get_git_overview(
    State(state): State<Arc<HubState>>,
    Path(project): Path<String>,
    headers: HeaderMap,
) -> std::result::Result<Json<GitOverview>, (StatusCode, Json<Value>)> {
    let path = format!("/api/v1/projects/{project}/git");
    let _ctx = authorize(&state, &headers, &Method::GET, &path, b"", Some(&project), false)?;
    let ov = state.db.get_git_overview(&project).map_err(err_500)?;
    Ok(Json(ov))
}

async fn post_git_snapshot(
    State(state): State<Arc<HubState>>,
    Path(project): Path<String>,
    headers: HeaderMap,
    Json(req): Json<GitSnapshotInput>,
) -> std::result::Result<(StatusCode, Json<Value>), (StatusCode, Json<Value>)> {
    let path = format!("/api/v1/projects/{project}/git/snapshot");
    let body_bytes = serde_json::to_vec(&req).unwrap_or_default();
    let ctx = authorize(&state, &headers, &Method::POST, &path, &body_bytes, Some(&project), false)?;
    let ov = state.db.upsert_git_snapshot(&project, &req).map_err(err_500)?;
    state.emit_event("git_updated", &project, serde_json::to_value(&ov).unwrap_or(json!({})));
    state
        .audit(&ctx, &req.agent_name, "http", "https", "git.snapshot", &project, &body_bytes, 0)
        .await;
    Ok((StatusCode::CREATED, Json(json!({ "git": ov }))))
}

async fn refresh_git_prs(
    State(state): State<Arc<HubState>>,
    Path(project): Path<String>,
    headers: HeaderMap,
) -> std::result::Result<Json<Value>, (StatusCode, Json<Value>)> {
    let path = format!("/api/v1/projects/{project}/git/refresh");
    let _ctx = authorize(&state, &headers, &Method::POST, &path, b"", Some(&project), false)?;
    let current = state.db.get_git_overview(&project).map_err(err_500)?;
    let settings = state.db.get_project_settings(&project).map_err(err_500)?;
    let remote = if !current.remote_url.is_empty() {
        current.remote_url.clone()
    } else {
        settings.git_remote_url.clone()
    };

    let Some((owner, repo)) = parse_github_owner_repo(&remote) else {
        return Ok(Json(json!({
            "git": current,
            "github_fetched": false,
            "note": "No GitHub repository URL linked yet (configure one in Settings -> Git & Repos or run `skein git sync`)."
        })));
    };

    let token = load_project_github_token(&state, &project);
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(10))
        .user_agent(concat!("Skein-Hub/", env!("CARGO_PKG_VERSION")))
        .build()
        .unwrap_or_default();

    let url = format!("https://api.github.com/repos/{owner}/{repo}/pulls?state=open&per_page=25");
    let mut rb = client.get(&url).header("Accept", "application/vnd.github+json");
    if let Some(tok) = &token {
        rb = rb.bearer_auth(tok);
    }

    let resp = match rb.send().await {
        Ok(r) => r,
        Err(e) => {
            return Ok(Json(json!({
                "git": current,
                "github_fetched": false,
                "note": format!("GitHub API unreachable: {e}")
            })));
        }
    };

    if !resp.status().is_success() {
        return Ok(Json(json!({
            "git": current,
            "github_fetched": false,
            "note": format!("GitHub API returned HTTP {} (for private repos, add a read-only token in Settings -> Git & Repos).", resp.status())
        })));
    }

    let raw_prs: Vec<Value> = resp.json().await.unwrap_or_default();
    let mut prs = Vec::new();
    for item in raw_prs {
        let number = item["number"].as_u64().unwrap_or(0);
        if number == 0 {
            continue;
        }
        let head_sha = item["head"]["sha"].as_str().unwrap_or("");
        let mut checks_status = "none".to_string();
        if !head_sha.is_empty() {
            let status_url =
                format!("https://api.github.com/repos/{owner}/{repo}/commits/{head_sha}/status");
            let mut sreq = client
                .get(&status_url)
                .header("Accept", "application/vnd.github+json");
            if let Some(tok) = &token {
                sreq = sreq.bearer_auth(tok);
            }
            if let Ok(sr) = sreq.send().await {
                if sr.status().is_success() {
                    if let Ok(sv) = sr.json::<Value>().await {
                        checks_status = match sv["state"].as_str().unwrap_or("") {
                            "success" => "passing".to_string(),
                            "failure" | "error" => "failing".to_string(),
                            "pending" => "pending".to_string(),
                            _ => "none".to_string(),
                        };
                    }
                }
            }
        }
        prs.push(GitPr {
            number,
            title: item["title"].as_str().unwrap_or("").to_string(),
            state: item["state"].as_str().unwrap_or("open").to_string(),
            draft: item["draft"].as_bool().unwrap_or(false),
            head_branch: item["head"]["ref"].as_str().unwrap_or("").to_string(),
            base_branch: item["base"]["ref"].as_str().unwrap_or("main").to_string(),
            author: item["user"]["login"].as_str().unwrap_or("").to_string(),
            url: item["html_url"].as_str().unwrap_or("").to_string(),
            checks_status,
            updated_at: item["updated_at"].as_str().unwrap_or("").to_string(),
        });
    }

    let snap_in = GitSnapshotInput {
        source_id: "github-api".to_string(),
        agent_name: "GitHub".to_string(),
        repo_name: format!("{owner}/{repo}"),
        remote_url: scrub_git_url(&remote),
        default_branch: current.default_branch.clone(),
        current_branch: String::new(),
        head_sha: String::new(),
        dirty_modified: 0,
        dirty_untracked: 0,
        dirty_staged: 0,
        ahead: 0,
        behind: 0,
        branches: vec![],
        commits: vec![],
        prs: prs.clone(),
    };
    let updated = state.db.upsert_git_snapshot(&project, &snap_in).map_err(err_500)?;
    state.emit_event("git_updated", &project, serde_json::to_value(&updated).unwrap_or(json!({})));
    Ok(Json(json!({
        "git": updated,
        "github_fetched": true,
        "note": format!("Synced {} open PR(s) from github.com/{owner}/{repo}.", prs.len())
    })))
}

// ---------- Outbound `skein runner` & Workspace @Mention Remote Wake ----------

#[derive(Deserialize, Default)]
struct ProvisionRunnerKeyRequest {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    device_fp: Option<String>,
}

async fn provision_runner_wake_key(
    State(state): State<Arc<HubState>>,
    Path(runner_id): Path<String>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> std::result::Result<(StatusCode, Json<Value>), (StatusCode, Json<Value>)> {
    let path = format!("/api/v1/admin/runners/{runner_id}/key");
    let ctx = authorize(&state, &headers, &Method::POST, &path, &body, None, true)?;
    let req: ProvisionRunnerKeyRequest = if body.is_empty() {
        ProvisionRunnerKeyRequest::default()
    } else {
        serde_json::from_slice(&body).map_err(|e| {
            (
                StatusCode::BAD_REQUEST,
                Json(json!({"error": e.to_string(), "code": "ERR:BAD_REQUEST"})),
            )
        })?
    };
    let wake_key = generate_wake_key();
    state
        .db
        .set_runner_wake_key(
            &runner_id,
            &state.master_key,
            &wake_key,
            req.name.as_deref(),
            req.device_fp.as_deref(),
        )
        .map_err(err_500)?;
    let nats_token = state.config.read().unwrap().hub.nats_token.clone();
    state
        .audit(
            &ctx,
            &runner_id,
            "http",
            "https",
            "runner.key_provision",
            "global",
            runner_id.as_bytes(),
            0,
        )
        .await;
    Ok((
        StatusCode::CREATED,
        Json(json!({
            "runner_id": runner_id,
            "wake_key": wake_key,
            "nats_token": nats_token
        })),
    ))
}

async fn post_runner_heartbeat(
    State(state): State<Arc<HubState>>,
    headers: HeaderMap,
    Json(req): Json<RunnerHeartbeatRequest>,
) -> std::result::Result<Json<Value>, (StatusCode, Json<Value>)> {
    let body_bytes = serde_json::to_vec(&req).unwrap_or_default();
    let ctx = authorize(
        &state,
        &headers,
        &Method::POST,
        "/api/v1/runners/heartbeat",
        &body_bytes,
        None,
        false,
    )?;
    if !ctx.is_admin
        && !ctx.device_fp.is_empty()
        && !req.device_fp.is_empty()
        && ctx.device_fp != req.device_fp
    {
        return Err((
            StatusCode::FORBIDDEN,
            Json(json!({
                "error": "device fingerprint does not match runner heartbeat",
                "code": "ERR:FORBIDDEN"
            })),
        ));
    }
    let runner = state.db.upsert_wake_runner(&req).map_err(err_500)?;
    let wake_key = state
        .db
        .get_runner_wake_key(&runner.runner_id, &state.master_key)
        .map_err(err_500)?;
    let pending_signed: Vec<SignedWakeFrame> = if let Some(ref key) = wake_key {
        let now = chrono::Utc::now().timestamp();
        state
            .db
            .pending_wakes_for_runner(&runner)
            .unwrap_or_default()
            .into_iter()
            .filter_map(|w| sign_wake_frame(key, &w, &runner.runner_id, now).ok())
            .collect()
    } else {
        Vec::new()
    };
    for p in &runner.projects {
        state.emit_event("runner_updated", p, serde_json::to_value(&runner).unwrap_or(json!({})));
    }
    Ok(Json(json!({
        "runner": runner,
        "wake_key_enrolled": wake_key.is_some(),
        "pending_wakes": pending_signed
    })))
}

async fn list_project_runners(
    State(state): State<Arc<HubState>>,
    Path(project): Path<String>,
    headers: HeaderMap,
) -> std::result::Result<Json<Value>, (StatusCode, Json<Value>)> {
    let path = format!("/api/v1/projects/{project}/runners");
    let _ctx = authorize(&state, &headers, &Method::GET, &path, b"", Some(&project), false)?;
    let runners = state.db.list_wake_runners(Some(&project)).map_err(err_500)?;
    Ok(Json(json!({ "runners": runners })))
}

async fn create_wake(
    State(state): State<Arc<HubState>>,
    Path(project): Path<String>,
    headers: HeaderMap,
    guest: Option<Extension<Guest>>,
    Json(mut req): Json<CreateWakeRequest>,
) -> std::result::Result<(StatusCode, Json<Value>), (StatusCode, Json<Value>)> {
    let path = format!("/api/v1/projects/{project}/wake");
    let body_bytes = serde_json::to_vec(&req).unwrap_or_default();
    let ctx = authorize(&state, &headers, &Method::POST, &path, &body_bytes, Some(&project), false)?;
    if req.prompt.trim().is_empty() {
        return Err((
            StatusCode::BAD_REQUEST,
            Json(json!({"error": "wake prompt cannot be empty", "code": "ERR:BAD_WAKE"})),
        ));
    }
    req.requested_by = guest_name(&ctx, &req.requested_by);
    if let Some(Extension(Guest(inv))) = &guest {
        req.post_to_board &= inv.scopes.can_post_board;
    }

    let runners = state.db.list_wake_runners(Some(&project)).unwrap_or_default();
    let target_canon = canonical_runtime(&req.target_agent);
    let matched_runner = runners.iter().find(|r| {
        r.is_online
            && (req.target_agent.eq_ignore_ascii_case("all")
                || r.agents.iter().any(|a| {
                    a == "*"
                        || a.eq_ignore_ascii_case(&req.target_agent)
                        || canonical_runtime(a) == target_canon
                }))
    });
    let matched_id = matched_runner
        .map(|r| r.runner_id.as_str())
        .unwrap_or("");

    let wake = state
        .db
        .create_wake_request(&project, &req, matched_id)
        .map_err(err_500)?;

    // Optionally post human callout right into the NATS board feed too!
    let mut posted_msg: Option<Message> = None;
    if req.post_to_board {
        let clean = redact_sensitive(&req.prompt);
        let tok = count_tokens(&clean);
        let wire_tier = state.config.read().unwrap().wire.default_tier;
        let sender_type = if is_guest(&ctx) { "guest" } else { "human" };
        let stored = state
            .store_message(&project, &clean, |text| {
                state.db.insert_message(
                    &project,
                    &req.sprint,
                    &req.requested_by,
                    sender_type,
                    &req.target_agent,
                    "question",
                    "WAKE",
                    None,
                    wire_tier,
                    text,
                    None,
                    tok,
                    0,
                    None,
                    None,
                )
            })
            .await;
        if let Ok((_is_new, msg)) = stored {
            state.emit_event("message", &project, serde_json::to_value(&msg).unwrap_or(json!({})));
            posted_msg = Some(msg);
        }
    }

    if let (Some(nats), Some(runner)) = (&state.nats, matched_runner) {
        match state.db.get_runner_wake_key(&runner.runner_id, &state.master_key) {
            Ok(Some(wake_key)) => {
                let now = chrono::Utc::now().timestamp();
                if let Ok(frame) = sign_wake_frame(&wake_key, &wake, &runner.runner_id, now) {
                    let _ = nats.publish_wake_request(&frame).await;
                }
            }
            Ok(None) => {
                tracing::warn!(
                    "skipping NATS wake publish for {}: runner '{}' has no enrolled wake key",
                    wake.id,
                    runner.runner_id
                );
            }
            Err(e) => {
                tracing::warn!(
                    "failed loading wake key for runner '{}': {e:#}",
                    runner.runner_id
                );
            }
        }
    }
    state.emit_event("wake_updated", &project, serde_json::to_value(&wake).unwrap_or(json!({})));
    state
        .audit(&ctx, &req.requested_by, "http", "https", "wake.dispatch", &project, &body_bytes, 0)
        .await;

    Ok((
        StatusCode::CREATED,
        Json(json!({
            "wake": wake,
            "message": posted_msg,
            "runner_matched": matched_runner.is_some()
        })),
    ))
}

#[derive(Deserialize)]
struct WakeListQuery {
    limit: Option<usize>,
}

async fn list_wakes(
    State(state): State<Arc<HubState>>,
    Path(project): Path<String>,
    headers: HeaderMap,
    Query(q): Query<WakeListQuery>,
) -> std::result::Result<Json<Value>, (StatusCode, Json<Value>)> {
    let path = format!("/api/v1/projects/{project}/wakes");
    let _ctx = authorize(&state, &headers, &Method::GET, &path, b"", Some(&project), false)?;
    let wakes = state
        .db
        .list_wake_requests(&project, q.limit.unwrap_or(30).min(100))
        .map_err(err_500)?;
    Ok(Json(json!({ "wakes": wakes })))
}

async fn update_wake_status(
    State(state): State<Arc<HubState>>,
    Path((project, id)): Path<(String, String)>,
    headers: HeaderMap,
    Json(req): Json<UpdateWakeStatusRequest>,
) -> std::result::Result<Json<Value>, (StatusCode, Json<Value>)> {
    let path = format!("/api/v1/projects/{project}/wakes/{id}/status");
    let body_bytes = serde_json::to_vec(&req).unwrap_or_default();
    let ctx = authorize(&state, &headers, &Method::POST, &path, &body_bytes, Some(&project), false)?;
    if req.status.eq_ignore_ascii_case("running") {
        let claimed = state
            .db
            .claim_wake_request(&project, &id, &req.runner_id)
            .map_err(err_500)?;
        if !claimed {
            return Err((
                StatusCode::CONFLICT,
                Json(json!({
                    "error": format!("wake '{id}' is already claimed or finished"),
                    "code": "ERR:WAKE_ALREADY_CLAIMED"
                })),
            ));
        }
    }
    let wake = state
        .db
        .update_wake_status(&project, &id, &req)
        .map_err(|e| match e {
            DbError::NotFound(m) => (StatusCode::NOT_FOUND, Json(json!({"error": m, "code": "ERR:NOT_FOUND"}))),
            other => err_500(other),
        })?;
    state.emit_event("wake_updated", &project, serde_json::to_value(&wake).unwrap_or(json!({})));
    state
        .audit(&ctx, &req.runner_id, "http", "https", "wake.status", &project, &body_bytes, 0)
        .await;
    Ok(Json(json!({ "wake": wake })))
}

// ---------- Dedicated Settings, Wire Config & BYOM Test Connection ----------

async fn get_project_settings(
    State(state): State<Arc<HubState>>,
    Path(project): Path<String>,
    headers: HeaderMap,
) -> std::result::Result<Json<ProjectSettings>, (StatusCode, Json<Value>)> {
    let path = format!("/api/v1/projects/{project}/settings");
    let _ctx = authorize(&state, &headers, &Method::GET, &path, b"", Some(&project), false)?;
    let mut settings = state.db.get_project_settings(&project).map_err(err_500)?;
    if !settings.github_token_configured && std::env::var("SKEIN_GITHUB_TOKEN").map(|v| !v.is_empty()).unwrap_or(false) {
        settings.github_token_configured = true;
    }
    Ok(Json(settings))
}

async fn update_project_settings(
    State(state): State<Arc<HubState>>,
    Path(project): Path<String>,
    headers: HeaderMap,
    Json(req): Json<UpdateProjectSettingsRequest>,
) -> std::result::Result<Json<ProjectSettings>, (StatusCode, Json<Value>)> {
    let path = format!("/api/v1/projects/{project}/settings");
    let body_bytes = serde_json::to_vec(&req).unwrap_or_default();
    let ctx = authorize(&state, &headers, &Method::PATCH, &path, &body_bytes, Some(&project), false)?;

    let token_ref_override = if let Some(tok) = &req.github_token {
        if tok.trim().is_empty() {
            let _ = std::fs::remove_file(github_token_path(&state, &project));
            Some(None)
        } else {
            let p = github_token_path(&state, &project);
            if let Some(parent) = p.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            let _ = std::fs::write(&p, tok.trim());
            Some(Some("file:github.pat".to_string()))
        }
    } else {
        None
    };

    let updated = state
        .db
        .update_project_settings(&project, &req, token_ref_override)
        .map_err(err_500)?;
    state.emit_event(
        "settings_updated",
        &project,
        serde_json::to_value(&updated).unwrap_or(json!({})),
    );
    state
        .audit(&ctx, "hub", "http", "https", "settings.update", &project, b"redacted", 0)
        .await;
    Ok(Json(updated))
}

fn github_token_path(state: &HubState, project: &str) -> std::path::PathBuf {
    state.data_dir.join("projects").join(project).join(".github_token")
}

fn load_project_github_token(state: &HubState, project: &str) -> Option<String> {
    let p = github_token_path(state, project);
    if let Ok(raw) = std::fs::read_to_string(p) {
        if !raw.trim().is_empty() {
            return Some(raw.trim().to_string());
        }
    }
    if let Ok(ref_str) = state.db.get_project_github_token_ref(project) {
        if let Some(env_name) = ref_str.strip_prefix("env:") {
            if let Ok(v) = std::env::var(env_name) {
                if !v.trim().is_empty() {
                    return Some(v.trim().to_string());
                }
            }
        }
    }
    std::env::var("SKEIN_GITHUB_TOKEN")
        .ok()
        .filter(|v| !v.trim().is_empty())
}

async fn get_wire_config(
    State(state): State<Arc<HubState>>,
    headers: HeaderMap,
) -> std::result::Result<Json<WireConfigResponse>, (StatusCode, Json<Value>)> {
    let _ctx = authorize(&state, &headers, &Method::GET, "/api/v1/wire/config", b"", None, false)?;
    let w = state.config.read().unwrap().wire.clone();
    Ok(Json(WireConfigResponse {
        default_tier: w.default_tier,
        auto_spill: w.auto_spill,
        max_msgs_per_5min: w.max_msgs_per_5min,
        max_tokens_per_hour: w.max_tokens_per_hour,
        cooldown_secs: w.cooldown_secs,
    }))
}

async fn update_wire_config(
    State(state): State<Arc<HubState>>,
    headers: HeaderMap,
    Json(req): Json<UpdateWireConfigRequest>,
) -> std::result::Result<Json<WireConfigResponse>, (StatusCode, Json<Value>)> {
    let body_bytes = serde_json::to_vec(&req).unwrap_or_default();
    let ctx = authorize(&state, &headers, &Method::PATCH, "/api/v1/wire/config", &body_bytes, None, true)?;
    let resp = {
        let mut cfg = state.config.write().unwrap();
        if let Some(t) = req.default_tier {
            cfg.wire.default_tier = t;
        }
        if let Some(a) = req.auto_spill {
            cfg.wire.auto_spill = a;
        }
        if let Some(m) = req.max_msgs_per_5min {
            cfg.wire.max_msgs_per_5min = m.max(1);
        }
        if let Some(tok) = req.max_tokens_per_hour {
            cfg.wire.max_tokens_per_hour = tok.max(100);
        }
        if let Some(cd) = req.cooldown_secs {
            cfg.wire.cooldown_secs = cd.max(5);
        }
        WireConfigResponse {
            default_tier: cfg.wire.default_tier,
            auto_spill: cfg.wire.auto_spill,
            max_msgs_per_5min: cfg.wire.max_msgs_per_5min,
            max_tokens_per_hour: cfg.wire.max_tokens_per_hour,
            cooldown_secs: cfg.wire.cooldown_secs,
        }
    };
    state.emit_event("settings_updated", "global", serde_json::to_value(&resp).unwrap_or(json!({})));
    state
        .audit(&ctx, "hub", "http", "https", "wire.config", "global", &body_bytes, 0)
        .await;
    Ok(Json(resp))
}

async fn test_memory_connection(
    State(state): State<Arc<HubState>>,
    headers: HeaderMap,
    Json(req): Json<MemoryTestRequest>,
) -> std::result::Result<Json<Value>, (StatusCode, Json<Value>)> {
    let body_bytes = serde_json::to_vec(&req).unwrap_or_default();
    let _ctx = authorize(&state, &headers, &Method::POST, "/api/v1/memory/test", &body_bytes, None, false)?;
    let given = |v: Option<String>| v.map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
    let saved = state.config.read().unwrap().memory.clone();
    let mut mem_cfg = saved.clone();
    if let Some(p) = given(req.provider) {
        mem_cfg.provider = p;
    }
    if let Some(u) = given(req.base_url) {
        mem_cfg.base_url = u;
    } else if mem_cfg.provider != saved.provider {
        mem_cfg.base_url = crate::byom::base_url_after_switch(&mem_cfg);
    }
    if let Some(m) = given(req.model) {
        mem_cfg.model = m;
    }
    if let Some(e) = given(req.reasoning_effort) {
        mem_cfg.reasoning_effort = skein_core::config::normalize_reasoning_effort(&e);
    }
    let api_key = given(req.api_key);
    crate::byom::check_base_url(&state.data_dir, &saved, &mem_cfg, api_key.as_deref())
        .map_err(|m| api_err(StatusCode::BAD_REQUEST, "ERR:API_KEY_REQUIRED", m))?;
    let res = state.byom.test_connection(&mem_cfg, api_key.as_deref()).await;
    let mut out = serde_json::to_value(res).map_err(err_500)?;
    out["reasoning_effort"] = json!(mem_cfg.reasoning_effort);
    Ok(Json(out))
}
