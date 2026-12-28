//! Single-project export (`skein.export.v1`) and import (`POST /api/v1/projects/import`).
//!
//! Kept in its own module to isolate project-import logic from concurrent Hub work.

use axum::{
    extract::{DefaultBodyLimit, FromRequest, Multipart, Query, Request, State},
    http::{header, HeaderMap, Method, StatusCode},
    routing::post,
    Json, Router,
};
use futures::StreamExt;
use serde::Deserialize;
use serde_json::{json, Value};
use std::sync::Arc;

use skein_core::{
    project_import::{
        ProjectImportError, ProjectImportOptions, ProjectImportResult, PROJECT_IMPORT_MAX_BYTES,
    },
    types::InviteScopes,
};

use crate::server::{authorize, HubState};

type ApiErr = (StatusCode, Json<Value>);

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

/// Builds the `skein.export.v1` project payload for both `/api/v1/export` and
/// `/api/v1/projects/{project}/export`.
/// `scopes` limits the export to what an invited person may read; `None` is the owner.
pub(crate) fn build_project_export(
    state: &HubState,
    project: &str,
    scopes: Option<&InviteScopes>,
) -> anyhow::Result<Value> {
    let may = |allowed: fn(&InviteScopes) -> bool| scopes.is_none_or(allowed);
    let mut obj = serde_json::Map::new();
    obj.insert("project".into(), json!(project));

    if may(|_| false) {
        obj.insert("settings".into(), json!(state.db.get_project_settings(project)?));
        obj.insert("agents".into(), json!(state.db.list_project_agents(project)?));
    }
    if may(|s| s.can_read_board || s.can_claim_tasks) {
        obj.insert("tasks".into(), json!(state.db.list_tasks(project, None, None, None)?));
    }
    if may(|s| s.can_read_plans) {
        obj.insert("plans".into(), json!(state.db.export_project_plans_with_content(project)?));
    }
    if may(|s| s.can_view_skills) {
        obj.insert("skills".into(), json!(state.db.list_skills(project, None, None)?));
    }
    if may(|s| s.can_use_scratch) {
        obj.insert("files".into(), json!(state.db.list_scratch(Some(project))?));
    }
    if may(|s| s.can_read_board) {
        let mut msgs = state.db.export_project_messages(project)?;
        state.open(project, msgs.iter_mut().map(|m| &mut m.text));
        obj.insert("messages".into(), json!(msgs));
    }
    if may(|s| s.can_read_memory) {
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

        obj.insert(
            "memory".into(),
            json!({
                "sessions": sessions,
                "prompts": prompts,
                "observations": observations,
                "summaries": summaries,
            }),
        );
    }

    Ok(Value::Object(obj))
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
                                format!("export file is larger than {} MiB", PROJECT_IMPORT_MAX_BYTES / (1024 * 1024)),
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

/// Imports a single-project `skein.export.v1` JSON file (raw body or multipart field `file`)
/// into a brand-new project with a free slug. Never writes into an existing project, never
/// wakes agents, never imports foreign vectors, and only wakes the local meaning indexer when
/// observations were imported so this Hub computes vectors itself.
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
    let result = tokio::task::spawn_blocking(move || {
        let _no_rotation = st.dek_lock.read().unwrap();
        st.db.import_project_bundle(&st.master_key, &received.bytes, &opts)
    })
    .await
    .map_err(err_500)?
    .map_err(|err| match err {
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
        ProjectImportError::Other(e) => err_500(e),
    })?;

    if result.counts.observations > 0 {
        state.memory_wake.notify_one(); // let this Hub compute meaning vectors for imported notes
    }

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

    Ok((StatusCode::CREATED, Json(result)))
}
