//! Single-project export (`skein.export.v1`) and import (`POST /api/v1/projects/import`).
//!
//! Kept in its own module to isolate project-import logic from concurrent Hub work.

use axum::{
    extract::{DefaultBodyLimit, FromRequest, Multipart, Query, Request, State},
    http::{header, HeaderMap, HeaderValue, Method, StatusCode},
    response::{IntoResponse, Response},
    routing::post,
    Json, Router,
};
use chrono::Utc;
use futures::StreamExt;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::sync::Arc;

use skein_core::{
    project_import::{
        prepare_project_import, ExportedPlan, ProjectImportError, ProjectImportOptions,
        ProjectImportResult, PROJECT_EXPORT_SCHEMA, PROJECT_IMPORT_MAX_BYTES,
    },
    types::{
        InviteScopes, MemorySession, Message, Observation, ProjectAgent, ProjectSettings,
        ProjectSkill, ScratchObject, SessionSummary, Task, UserPrompt,
    },
};

use crate::server::{authorize, HubState};

type ApiErr = (StatusCode, Json<Value>);

/// Header emitted on `GET /api/v1/projects/{project}/export` when the complete export exceeds
/// `PROJECT_IMPORT_MAX_BYTES` (100 MiB) so clients can warn the user it cannot be imported in one piece.
pub const EXPORT_TOO_LARGE_FOR_IMPORT_HEADER: &str = "x-skein-export-too-large-for-import";

fn api_err(status: StatusCode, code: &str, msg: impl Into<String>) -> ApiErr {
    (status, Json(json!({ "error": msg.into(), "code": code })))
}

fn err_500(e: impl std::fmt::Display) -> ApiErr {
    api_err(StatusCode::INTERNAL_SERVER_ERROR, "ERR:INTERNAL", e.to_string())
}

pub fn router() -> Router<Arc<HubState>> {
    // Allow 1 MiB headroom over PROJECT_IMPORT_MAX_BYTES for multipart form framing;
    // the streaming reader enforces the exact PROJECT_IMPORT_MAX_BYTES payload cap.
    Router::new().route(
        "/api/v1/projects/import",
        post(import_project).layer(DefaultBodyLimit::max(PROJECT_IMPORT_MAX_BYTES + 1024 * 1024)),
    )
}

#[derive(Serialize)]
struct ProjectMemoryExport {
    sessions: Vec<MemorySession>,
    prompts: Vec<UserPrompt>,
    observations: Vec<Observation>,
    summaries: Vec<SessionSummary>,
}

#[derive(Serialize)]
struct ProjectExportBundle {
    project: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    settings: Option<ProjectSettings>,
    #[serde(skip_serializing_if = "Option::is_none")]
    agents: Option<Vec<ProjectAgent>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tasks: Option<Vec<Task>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    plans: Option<Vec<ExportedPlan>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    skills: Option<Vec<ProjectSkill>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    files: Option<Vec<ScratchObject>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    messages: Option<Vec<Message>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    memory: Option<ProjectMemoryExport>,
}

#[derive(Serialize)]
struct SingleProjectExportEnvelope {
    schema: &'static str,
    exported_at: String,
    project: ProjectExportBundle,
}

fn collect_project_export(
    state: &HubState,
    project: &str,
    scopes: Option<&InviteScopes>,
) -> anyhow::Result<ProjectExportBundle> {
    let may = |allowed: fn(&InviteScopes) -> bool| scopes.is_none_or(allowed);

    let (settings, agents) = if may(|_| false) {
        (
            Some(state.db.get_project_settings(project)?),
            Some(state.db.list_project_agents(project)?),
        )
    } else {
        (None, None)
    };
    let tasks = if may(|s| s.can_read_board || s.can_claim_tasks) {
        Some(state.db.list_tasks(project, None, None, None)?)
    } else {
        None
    };
    let plans = if may(|s| s.can_read_plans) {
        Some(state.db.export_project_plans_with_content(project)?)
    } else {
        None
    };
    let skills = if may(|s| s.can_view_skills) {
        Some(state.db.list_skills(project, None, None)?)
    } else {
        None
    };
    let files = if may(|s| s.can_use_scratch) {
        Some(state.db.list_scratch(Some(project))?)
    } else {
        None
    };
    let messages = if may(|s| s.can_read_board) {
        let mut msgs = state.db.export_project_messages(project)?;
        state.open(project, msgs.iter_mut().map(|m| &mut m.text));
        Some(msgs)
    } else {
        None
    };
    let memory = if may(|s| s.can_read_memory) {
        let mut sessions = state.db.export_project_sessions(project)?;
        state.open(project, sessions.iter_mut().filter_map(|s| s.initial_prompt.as_mut()));

        let mut prompts = state.db.export_project_prompts(project)?;
        state.open(project, prompts.iter_mut().map(|p| &mut p.prompt_text));

        let mut observations = state.db.export_project_observations(project)?;
        state.open(project, observations.iter_mut().map(|o| &mut o.narrative));

        let mut summaries = state.db.export_project_summaries(project)?;
        state.open(
            project,
            summaries.iter_mut().flat_map(|s| {
                [
                    &mut s.request,
                    &mut s.investigated,
                    &mut s.learned,
                    &mut s.completed,
                    &mut s.next_steps,
                ]
            }),
        );

        Some(ProjectMemoryExport {
            sessions,
            prompts,
            observations,
            summaries,
        })
    } else {
        None
    };

    Ok(ProjectExportBundle {
        project: project.to_string(),
        settings,
        agents,
        tasks,
        plans,
        skills,
        files,
        messages,
        memory,
    })
}

/// Builds the `skein.export.v1` project payload for `/api/v1/export`.
/// `scopes` limits the export to what an invited person may read; `None` is the owner.
pub(crate) fn build_project_export(
    state: &HubState,
    project: &str,
    scopes: Option<&InviteScopes>,
) -> anyhow::Result<Value> {
    let bundle = collect_project_export(state, project, scopes)?;
    Ok(serde_json::to_value(bundle)?)
}

/// Serializes a complete single-project `skein.export.v1` response directly from typed structs
/// (avoiding an intermediate `serde_json::Value` DOM) and flags exports exceeding 100 MiB via
/// `X-Skein-Export-Too-Large-For-Import: 1`.
pub(crate) async fn export_one_project_response(
    state: Arc<HubState>,
    project: String,
    scopes: Option<InviteScopes>,
) -> std::result::Result<Response, ApiErr> {
    let bytes = tokio::task::spawn_blocking(move || -> anyhow::Result<Vec<u8>> {
        let bundle = collect_project_export(&state, &project, scopes.as_ref())?;
        let envelope = SingleProjectExportEnvelope {
            schema: PROJECT_EXPORT_SCHEMA,
            exported_at: Utc::now().to_rfc3339(),
            project: bundle,
        };
        Ok(serde_json::to_vec(&envelope)?)
    })
    .await
    .map_err(err_500)?
    .map_err(err_500)?;
    let mut headers = HeaderMap::new();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static("application/json"));
    if bytes.len() > PROJECT_IMPORT_MAX_BYTES {
        headers.insert(
            EXPORT_TOO_LARGE_FOR_IMPORT_HEADER,
            HeaderValue::from_static("1"),
        );
    }
    Ok((StatusCode::OK, headers, bytes).into_response())
}

#[derive(Debug, Default, Deserialize)]
struct ImportQuery {
    slug: Option<String>,
    name: Option<String>,
}

struct ReceivedProjectImport {
    bytes: Vec<u8>,
    slug: Option<String>,
    name: Option<String>,
}

async fn read_import_upload(
    headers: &HeaderMap,
    req: Request,
    query: ImportQuery,
) -> std::result::Result<ReceivedProjectImport, ApiErr> {
    let is_form = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.starts_with("multipart/form-data"));

    let mut slug = query.slug;
    let mut name = query.name;

    if is_form {
        let mut form = Multipart::from_request(req, &())
            .await
            .map_err(|e| api_err(StatusCode::BAD_REQUEST, "ERR:BAD_UPLOAD", format!("{e}")))?;
        let mut file_bytes: Option<Vec<u8>> = None;
        while let Some(mut field) = form
            .next_field()
            .await
            .map_err(|e| api_err(StatusCode::BAD_REQUEST, "ERR:BAD_UPLOAD", format!("{e}")))?
        {
            match field.name() {
                Some("file") => {
                    let mut buf = Vec::new();
                    while let Some(chunk) = field
                        .chunk()
                        .await
                        .map_err(|e| api_err(StatusCode::BAD_REQUEST, "ERR:BAD_UPLOAD", format!("{e}")))?
                    {
                        if buf.len().saturating_add(chunk.len()) > PROJECT_IMPORT_MAX_BYTES {
                            return Err(api_err(
                                StatusCode::PAYLOAD_TOO_LARGE,
                                "ERR:TOO_LARGE",
                                format!(
                                    "export file is larger than {} MiB",
                                    PROJECT_IMPORT_MAX_BYTES / (1024 * 1024)
                                ),
                            ));
                        }
                        buf.extend_from_slice(&chunk);
                    }
                    file_bytes = Some(buf);
                }
                Some("slug") => {
                    let text = field
                        .text()
                        .await
                        .map_err(|e| api_err(StatusCode::BAD_REQUEST, "ERR:BAD_UPLOAD", format!("{e}")))?;
                    if !text.trim().is_empty() {
                        slug = Some(text);
                    }
                }
                Some("name") => {
                    let text = field
                        .text()
                        .await
                        .map_err(|e| api_err(StatusCode::BAD_REQUEST, "ERR:BAD_UPLOAD", format!("{e}")))?;
                    if !text.trim().is_empty() {
                        name = Some(text);
                    }
                }
                _ => {
                    // Drain ignored fields with a small cap so extraneous fields cannot abuse memory.
                    let mut ignored = 0usize;
                    while let Some(chunk) = field
                        .chunk()
                        .await
                        .map_err(|e| api_err(StatusCode::BAD_REQUEST, "ERR:BAD_UPLOAD", format!("{e}")))?
                    {
                        ignored = ignored.saturating_add(chunk.len());
                        if ignored > 64 * 1024 {
                            return Err(api_err(
                                StatusCode::BAD_REQUEST,
                                "ERR:BAD_UPLOAD",
                                "unexpected large form field",
                            ));
                        }
                    }
                }
            }
        }
        let bytes = file_bytes.ok_or_else(|| {
            api_err(
                StatusCode::BAD_REQUEST,
                "ERR:BAD_UPLOAD",
                "no `file` field in the form",
            )
        })?;
        return Ok(ReceivedProjectImport { bytes, slug, name });
    }

    let mut stream = req.into_body().into_data_stream();
    let mut buf = Vec::new();
    while let Some(chunk) = stream.next().await {
        let chunk =
            chunk.map_err(|e| api_err(StatusCode::BAD_REQUEST, "ERR:BAD_UPLOAD", format!("{e}")))?;
        if buf.len().saturating_add(chunk.len()) > PROJECT_IMPORT_MAX_BYTES {
            return Err(api_err(
                StatusCode::PAYLOAD_TOO_LARGE,
                "ERR:TOO_LARGE",
                format!(
                    "export file is larger than {} MiB",
                    PROJECT_IMPORT_MAX_BYTES / (1024 * 1024)
                ),
            ));
        }
        buf.extend_from_slice(&chunk);
    }
    Ok(ReceivedProjectImport {
        bytes: buf,
        slug,
        name,
    })
}

fn map_import_err(err: ProjectImportError) -> ApiErr {
    match err {
        ProjectImportError::TooLarge(max) => api_err(
            StatusCode::PAYLOAD_TOO_LARGE,
            "ERR:TOO_LARGE",
            format!("export file exceeds {} MiB", max / (1024 * 1024)),
        ),
        ProjectImportError::BadSchema(msg) => {
            api_err(StatusCode::BAD_REQUEST, "ERR:BAD_SCHEMA", msg)
        }
        ProjectImportError::InvalidData(msg) => {
            api_err(StatusCode::BAD_REQUEST, "ERR:INVALID_EXPORT", msg)
        }
        ProjectImportError::ProjectExists(slug) => api_err(
            StatusCode::CONFLICT,
            "ERR:PROJECT_EXISTS",
            format!("project '{slug}' already exists"),
        ),
        ProjectImportError::ProjectDeleted(slug) => api_err(
            StatusCode::GONE,
            "ERR:PROJECT_DELETED",
            format!("Project '{slug}' was deleted. Only an owner can re-import that project name."),
        ),
        ProjectImportError::Other(e) => err_500(e),
    }
}

/// Imports a single-project `skein.export.v1` JSON file (raw body or multipart field `file`)
/// into a brand-new project with a free slug. Never writes into an existing project, never
/// wakes agents, never imports foreign vectors, does all CPU work outside the DB lock, and only
/// wakes the local meaning indexer when observations were imported so this Hub computes vectors itself.
async fn import_project(
    State(state): State<Arc<HubState>>,
    headers: HeaderMap,
    Query(query): Query<ImportQuery>,
    req: Request,
) -> std::result::Result<(StatusCode, Json<ProjectImportResult>), ApiErr> {
    // Only principals permitted to create projects may import (owner, admin key, or `*`-scoped key).
    // Like `import_claude_mem`, body bytes are not HMAC-signed because uploads may be large.
    let ctx = authorize(
        &state,
        &headers,
        &Method::POST,
        "/api/v1/projects/import",
        b"",
        None,
        false,
    )?;
    if !ctx.is_admin && !ctx.allowed_projects.iter().any(|p| p == "*") {
        return Err(api_err(
            StatusCode::FORBIDDEN,
            "ERR:PROJECT_FORBIDDEN",
            "only accounts or keys that may create projects can import a project",
        ));
    }

    let received = read_import_upload(&headers, req, query).await?;
    let byte_len = received.bytes.len();
    let opts = ProjectImportOptions {
        slug: received.slug,
        name: received.name,
    };

    let st = state.clone();
    let caller_is_admin = ctx.is_admin;
    let result = tokio::task::spawn_blocking(move || -> std::result::Result<ProjectImportResult, ApiErr> {
        // Parse, validate, serialize JSON fields, parse plan sections, and seal every text
        // BEFORE taking dek_lock or the SQLite connection lock!
        let prepared = prepare_project_import(&st.master_key, &received.bytes, &opts).map_err(map_import_err)?;
        drop(received.bytes);
        let _no_rotation = st.dek_lock.read().unwrap();
        st.db
            .commit_prepared_import_with_policy(prepared, caller_is_admin)
            .map_err(map_import_err)
    })
    .await
    .map_err(err_500)??;

    state
        .audit(
            &ctx,
            "hub",
            "http",
            "https",
            "project.import",
            &result.project.slug,
            format!("{byte_len} bytes").as_bytes(),
            0,
        )
        .await;

    if result.counts.observations > 0 {
        state.memory_wake.notify_one(); // let this Hub compute meaning vectors for imported notes
    }

    Ok((StatusCode::CREATED, Json(result)))
}
