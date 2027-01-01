//! Single-project export (`skein.export.v1`) and atomic, foreign-data-hardened project import.
//!
//! Security, completeness, and performance guarantees:
//! - Single-project export includes ALL rows with no hidden `LIMIT` truncation.
//! - Import accepts files up to `PROJECT_IMPORT_MAX_BYTES` (100 MiB) and deserializes directly into
//!   typed structs without allocating an intermediate `serde_json::Value` DOM.
//! - Import enforces only limits that exist on the normal save path (schema/enum/uniqueness/slug
//!   safety); otherwise the 100 MiB file cap is the sole size limit so honest exports are never
//!   refused.
//! - Always creates a brand-new project with a free slug; never writes into an existing project.
//! - All CPU-heavy work (JSON parsing, validation, plan section parsing, JSON serialization of
//!   lists, session ID remapping, and AES-256-GCM sealing with a fresh per-project DEK) runs BEFORE
//!   acquiring the SQLite connection lock.
//! - The database write runs all-or-nothing inside a single SQLite `IMMEDIATE` transaction using
//!   prepared statements.
//! - Treats the input as untrusted foreign data: credential scrubbing on `git_remote_url`, zero
//!   secrets or foreign `observation_vectors` imported, stripped foreign `user:`/`guest:` IDs, and
//!   zero active side effects (no wakes, no runners, no skill auto-bootstrap).

use anyhow::Result;
use chrono::Utc;
use rusqlite::{params, OptionalExtension, TransactionBehavior};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

use crate::config::WireTier;
use crate::crypto::{generate_dek, key_fingerprint, seal_text, wrap_dek, ENC_TEXT_PREFIX};
use crate::db::SkeinDb;
use crate::guardrails::{count_tokens, parse_markdown_sections};
use crate::security::sha256_hex;
use crate::skills::{scrub_git_url, slugify};
use crate::types::*;

pub const PROJECT_EXPORT_SCHEMA: &str = "skein.export.v1";

/// Hard upper bound for an uploaded single-project export file (100 MiB, matching Cloudflare's
/// single-request limit). Otherwise, no arbitrary per-field or per-table row cap is enforced.
pub const PROJECT_IMPORT_MAX_BYTES: usize = 100 * 1024 * 1024;

pub const MAX_SLUG_LEN: usize = 64;

#[derive(Debug, thiserror::Error)]
pub enum ProjectImportError {
    #[error("export file exceeds the {0}-byte limit")]
    TooLarge(usize),
    #[error("invalid export schema: {0}")]
    BadSchema(String),
    #[error("invalid project export data: {0}")]
    InvalidData(String),
    #[error("project '{0}' already exists")]
    ProjectExists(String),
    #[error("project '{0}' was deleted")]
    ProjectDeleted(String),
    #[error(transparent)]
    Other(#[from] anyhow::Error),
}

#[derive(Debug, Clone, Default)]
pub struct ProjectImportOptions {
    /// Optional explicit destination slug. If `Some`, must be free (otherwise `ProjectExists`).
    /// If `None`, derived from the export and suffixed (`-2`, `-3`, ...) until a free slug is found.
    pub slug: Option<String>,
    /// Optional explicit display name override.
    pub name: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExportedPlan {
    pub id: String,
    pub project: String,
    pub sprint: String,
    pub version: i64,
    pub title: String,
    pub format: String,
    pub sha256: String,
    pub bytes: u64,
    pub created_at: String,
    #[serde(default)]
    pub content: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ProjectImportCounts {
    pub agents: usize,
    pub tasks: usize,
    pub plans: usize,
    pub skills: usize,
    pub messages: usize,
    pub sessions: usize,
    pub prompts: usize,
    pub observations: usize,
    pub summaries: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProjectImportResult {
    pub project: Project,
    pub counts: ProjectImportCounts,
}

// ---------- Direct streaming/typed foreign-data deserialization types ----------
// No intermediate `serde_json::Value` DOM is allocated for the export payload.

#[derive(Debug, Deserialize)]
struct ForeignEnvelope {
    schema: Option<String>,
    project: Option<ForeignProjectBundle>,
    projects: Option<serde::de::IgnoredAny>,
}

#[derive(Debug, Deserialize)]
struct ForeignProjectBundle {
    #[serde(default)]
    project: String,
    #[serde(default)]
    settings: Option<ForeignSettings>,
    #[serde(default)]
    agents: Vec<ForeignAgent>,
    #[serde(default)]
    tasks: Vec<ForeignTask>,
    #[serde(default)]
    plans: Vec<ForeignPlan>,
    #[serde(default)]
    skills: Vec<ForeignSkill>,
    #[serde(default)]
    messages: Vec<ForeignMessage>,
    #[serde(default)]
    memory: Option<ForeignMemory>,
}

#[derive(Debug, Default, Deserialize)]
struct ForeignSettings {
    #[serde(default)]
    name: String,
    #[serde(default)]
    default_sprint: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    detected_stack: Vec<String>,
    #[serde(default)]
    skill_evolve_mode: String,
    #[serde(default = "default_true")]
    sync_agents_md: bool,
    #[serde(default = "default_true")]
    auto_bootstrap_skills: bool,
    #[serde(default)]
    wire_tier: Option<WireTier>,
    #[serde(default = "default_true")]
    auto_spill: bool,
    #[serde(default)]
    git_remote_url: String,
    #[serde(default)]
    git_default_branch: String,
    #[serde(default)]
    updated_at: String,
}

#[derive(Debug, Deserialize)]
struct ForeignAgent {
    runtime: String,
    #[serde(default)]
    display_name: String,
    #[serde(default)]
    role_hint: String,
    #[serde(default = "default_true")]
    enabled: bool,
    #[serde(default)]
    preferred_tier: Option<WireTier>,
    #[serde(default)]
    added_at: String,
}

#[derive(Debug, Deserialize)]
struct ForeignTask {
    id: String,
    #[serde(default = "default_sprint_str")]
    sprint: String,
    #[serde(default)]
    owner: String,
    #[serde(default)]
    branch: String,
    title: String,
    #[serde(default = "default_pending")]
    status: String,
    #[serde(default)]
    sha: String,
    #[serde(default)]
    note: String,
    #[serde(default)]
    depends_on: Vec<String>,
    #[serde(default)]
    scratch_refs: Vec<String>,
    #[serde(default)]
    sort_order: i64,
    #[serde(default = "default_one")]
    revision: u64,
    #[serde(default)]
    updated_at: String,
}

#[derive(Debug, Deserialize)]
struct ForeignPlan {
    #[serde(default)]
    sprint: String,
    #[serde(default = "default_one_i64")]
    version: i64,
    title: String,
    #[serde(default = "default_md")]
    format: String,
    #[serde(default)]
    content: String,
    #[serde(default)]
    created_at: String,
}

#[derive(Debug, Deserialize)]
struct ForeignSkill {
    slug: String,
    title: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    target_agents: Vec<String>,
    #[serde(default = "default_on_demand")]
    trigger_mode: String,
    #[serde(default)]
    file_globs: Vec<String>,
    #[serde(default)]
    body_md: String,
    #[serde(default = "default_one_i64")]
    version: i64,
    #[serde(default = "default_manual")]
    source: String,
    #[serde(default)]
    pinned: bool,
    #[serde(default = "default_active")]
    status: String,
    #[serde(default)]
    created_at: String,
    #[serde(default)]
    updated_at: String,
}

#[derive(Debug, Deserialize)]
struct ForeignMessage {
    #[serde(default)]
    id: Option<i64>,
    #[serde(default = "default_sprint_str")]
    sprint: String,
    #[serde(default)]
    sender: String,
    #[serde(default)]
    sender_agent_id: String,
    #[serde(default = "default_agent")]
    sender_type: String,
    #[serde(default)]
    recipient: String,
    #[serde(default = "default_handoff")]
    kind: String,
    #[serde(default)]
    tag: String,
    #[serde(default)]
    task_id: Option<String>,
    #[serde(default)]
    tier: Option<WireTier>,
    #[serde(default)]
    text: String,
    #[serde(default = "default_chat")]
    audience: String,
    #[serde(default)]
    attachments: Vec<String>,
    #[serde(default)]
    spilled_handle: Option<String>,
    #[serde(default)]
    tokens_actual: u64,
    #[serde(default)]
    tokens_saved: u64,
    #[serde(default)]
    reply_to: Option<i64>,
    #[serde(default)]
    created_at: String,
}

#[derive(Debug, Default, Deserialize)]
struct ForeignMemory {
    #[serde(default)]
    sessions: Vec<ForeignSession>,
    #[serde(default)]
    prompts: Vec<ForeignPrompt>,
    #[serde(default)]
    observations: Vec<ForeignObservation>,
    #[serde(default)]
    summaries: Vec<ForeignSummary>,
}

#[derive(Debug, Deserialize)]
struct ForeignSession {
    content_session_id: String,
    memory_session_id: String,
    #[serde(default)]
    agent_runtime: String,
    #[serde(default)]
    agent_name: String,
    #[serde(default)]
    agent_id: String,
    #[serde(default)]
    computer: String,
    #[serde(default)]
    device_fp: String,
    #[serde(default)]
    initial_prompt: Option<String>,
    #[serde(default)]
    started_at_epoch: i64,
    #[serde(default)]
    ended_at_epoch: Option<i64>,
    #[serde(default = "default_completed")]
    status: String,
    #[serde(default)]
    prompt_counter: i64,
}

#[derive(Debug, Deserialize)]
struct ForeignPrompt {
    content_session_id: String,
    #[serde(default)]
    prompt_number: i64,
    #[serde(default)]
    prompt_text: String,
    #[serde(default)]
    created_at_epoch: i64,
}

#[derive(Debug, Deserialize)]
struct ForeignObservation {
    memory_session_id: String,
    #[serde(default)]
    agent_name: String,
    #[serde(default = "default_discovery", rename = "type", alias = "obs_type")]
    obs_type: String,
    #[serde(default)]
    title: String,
    #[serde(default)]
    subtitle: Option<String>,
    #[serde(default)]
    facts: Vec<String>,
    #[serde(default)]
    narrative: String,
    #[serde(default)]
    concepts: Vec<String>,
    #[serde(default)]
    files_read: Vec<String>,
    #[serde(default)]
    files_modified: Vec<String>,
    #[serde(default)]
    prompt_number: Option<i64>,
    #[serde(default)]
    discovery_tokens: u64,
    #[serde(default)]
    created_at_epoch: i64,
}

#[derive(Debug, Deserialize)]
struct ForeignSummary {
    memory_session_id: String,
    #[serde(default)]
    request: String,
    #[serde(default)]
    investigated: String,
    #[serde(default)]
    learned: String,
    #[serde(default)]
    completed: String,
    #[serde(default)]
    next_steps: String,
    #[serde(default)]
    created_at_epoch: i64,
}

// ---------- Pre-computed, ready-to-insert structs (built entirely outside DB lock) ----------

struct PreparedAgent {
    runtime: String,
    display_name: String,
    role_hint: String,
    enabled: i64,
    tier: &'static str,
    added_at: String,
}

struct PreparedTask {
    sprint: String,
    id: String,
    owner: String,
    branch: String,
    title: String,
    status: String,
    sha: String,
    note: String,
    depends_on_json: String,
    scratch_refs_json: String,
    sort_order: i64,
    revision: i64,
    updated_at: String,
}

struct PreparedPlan {
    id: String,
    sprint: String,
    version: i64,
    title: String,
    format: String,
    sha256: String,
    bytes: i64,
    content: String,
    created_at: String,
    sections: Vec<PlanSection>,
}

struct PreparedSkill {
    id: String,
    slug: String,
    title: String,
    description: String,
    target_agents_json: String,
    trigger_mode: String,
    file_globs_json: String,
    body_md: String,
    version: i64,
    source: String,
    pinned: i64,
    status: String,
    created_at: String,
    updated_at: String,
}

struct PreparedMessage {
    old_id: Option<i64>,
    old_reply_to: Option<i64>,
    sprint: String,
    sender: String,
    sender_agent_id: String,
    sender_type: String,
    recipient: String,
    kind: String,
    tag: String,
    task_id: Option<String>,
    tier: &'static str,
    sealed_text: String,
    audience: String,
    attachments_json: String,
    spilled_handle: Option<String>,
    tokens_actual: i64,
    tokens_saved: i64,
    created_at: String,
}

struct PreparedSession {
    content_session_id: String,
    memory_session_id: String,
    agent_runtime: String,
    agent_name: String,
    agent_id: String,
    computer: String,
    device_fp: String,
    sealed_initial_prompt: Option<String>,
    started_at_epoch: i64,
    ended_at_epoch: Option<i64>,
    status: String,
    prompt_counter: i64,
}

struct PreparedPrompt {
    content_session_id: String,
    prompt_number: i64,
    sealed_prompt_text: String,
    created_at_epoch: i64,
}

struct PreparedObservation {
    memory_session_id: String,
    agent_name: String,
    obs_type: String,
    title: String,
    subtitle: Option<String>,
    facts_json: String,
    sealed_narrative: String,
    concepts_json: String,
    files_read_json: String,
    files_modified_json: String,
    prompt_number: Option<i64>,
    discovery_tokens: i64,
    created_at_epoch: i64,
}

struct PreparedSummary {
    memory_session_id: String,
    sealed_request: String,
    sealed_investigated: String,
    sealed_learned: String,
    sealed_completed: String,
    sealed_next_steps: String,
    created_at_epoch: i64,
}

/// Fully validated, serialized, ID-remapped, and encrypted project import ready to commit
/// inside a brief, atomic SQLite transaction.
pub struct PreparedProjectImport {
    explicit_slug: Option<String>,
    fallback_slug: String,
    explicit_name: Option<String>,
    settings_name: String,
    default_sprint: String,
    wire_tier: WireTier,
    now: String,
    key_fingerprint: String,
    wrapped_dek_b64: String,
    description: String,
    detected_stack_json: String,
    skill_evolve_mode: String,
    sync_agents_md: i64,
    auto_bootstrap_skills: i64,
    auto_spill: i64,
    git_remote_url: String,
    git_default_branch: String,
    settings_updated_at: String,
    agents: Vec<PreparedAgent>,
    tasks: Vec<PreparedTask>,
    plans: Vec<PreparedPlan>,
    skills: Vec<PreparedSkill>,
    messages: Vec<PreparedMessage>,
    sessions: Vec<PreparedSession>,
    prompts: Vec<PreparedPrompt>,
    observations: Vec<PreparedObservation>,
    summaries: Vec<PreparedSummary>,
}

fn default_true() -> bool {
    true
}
fn default_one() -> u64 {
    1
}
fn default_one_i64() -> i64 {
    1
}
fn default_sprint_str() -> String {
    "s1".to_string()
}
fn default_pending() -> String {
    "pending".to_string()
}
fn default_md() -> String {
    "md".to_string()
}
fn default_on_demand() -> String {
    "on_demand".to_string()
}
fn default_manual() -> String {
    "manual".to_string()
}
fn default_active() -> String {
    "active".to_string()
}
fn default_agent() -> String {
    "agent".to_string()
}
fn default_handoff() -> String {
    "handoff".to_string()
}
fn default_chat() -> String {
    "chat".to_string()
}
fn default_completed() -> String {
    "completed".to_string()
}
fn default_discovery() -> String {
    "discovery".to_string()
}

pub fn is_valid_project_slug(slug: &str) -> bool {
    let bytes = slug.as_bytes();
    if bytes.is_empty() || bytes.len() > MAX_SLUG_LEN {
        return false;
    }
    if !matches!(bytes[0], b'a'..=b'z' | b'0'..=b'9') {
        return false;
    }
    bytes
        .iter()
        .all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_'))
}

fn seal_imported_text(dek: &[u8; 32], text: &str) -> Result<String> {
    if text.starts_with(ENC_TEXT_PREFIX) {
        // Mirror HubState::seal: prefix a space so literal `ENC:v1:` text cannot masquerade as an envelope.
        seal_text(dek, &format!(" {text}"))
    } else {
        seal_text(dek, text)
    }
}

fn sanitize_imported_sender_agent_id(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.starts_with("user:") || trimmed.starts_with("guest:") {
        // Never bind imported messages to another Hub's user/guest IDs.
        String::new()
    } else {
        trimmed.to_string()
    }
}

/// Validates structural invariants, enums, and DB uniqueness constraints ONLY.
/// Enforces no arbitrary field lengths or row caps beyond the save path and 100 MiB file limit.
fn validate_bundle(bundle: &ForeignProjectBundle) -> std::result::Result<(), ProjectImportError> {
    if let Some(s) = &bundle.settings {
        if !s.skill_evolve_mode.is_empty()
            && !matches!(s.skill_evolve_mode.as_str(), "auto" | "suggest" | "manual")
        {
            return Err(ProjectImportError::InvalidData(format!(
                "invalid settings.skill_evolve_mode '{}'",
                s.skill_evolve_mode
            )));
        }
    }

    let mut seen_agents = HashSet::with_capacity(bundle.agents.len());
    for a in &bundle.agents {
        let rt = a.runtime.trim().to_ascii_lowercase();
        if rt.is_empty()
            || !rt
                .bytes()
                .all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_'))
        {
            return Err(ProjectImportError::InvalidData(format!(
                "invalid agent runtime '{}'",
                a.runtime
            )));
        }
        if !seen_agents.insert(rt) {
            return Err(ProjectImportError::InvalidData(format!(
                "duplicate agent runtime '{}'",
                a.runtime
            )));
        }
    }

    let mut seen_tasks = HashSet::with_capacity(bundle.tasks.len());
    for t in &bundle.tasks {
        let tid = t.id.trim();
        let sprint = if t.sprint.trim().is_empty() {
            "s1"
        } else {
            t.sprint.trim()
        };
        if tid.is_empty() {
            return Err(ProjectImportError::InvalidData("invalid task id".into()));
        }
        if !seen_tasks.insert((sprint, tid)) {
            return Err(ProjectImportError::InvalidData(format!(
                "duplicate task '{tid}' in sprint '{sprint}'"
            )));
        }
    }

    let mut seen_plans = HashSet::with_capacity(bundle.plans.len());
    for p in &bundle.plans {
        let sprint = if p.sprint.trim().is_empty() {
            "s1"
        } else {
            p.sprint.trim()
        };
        if p.version <= 0 {
            return Err(ProjectImportError::InvalidData(
                "plan version must be positive".into(),
            ));
        }
        if !matches!(p.format.to_ascii_lowercase().as_str(), "md" | "html") {
            return Err(ProjectImportError::InvalidData(format!(
                "invalid plan format '{}' (expected md or html)",
                p.format
            )));
        }
        if !seen_plans.insert((sprint, p.version)) {
            return Err(ProjectImportError::InvalidData(format!(
                "duplicate plan version {} in sprint '{}'",
                p.version, sprint
            )));
        }
    }

    let mut seen_skills = HashSet::with_capacity(bundle.skills.len());
    for s in &bundle.skills {
        let slug = s.slug.trim();
        if slug.is_empty() || slug.contains('/') || slug.contains('\\') || slug.contains("..") || slug.contains('\0') {
            return Err(ProjectImportError::InvalidData(format!(
                "invalid skill slug '{}'",
                s.slug
            )));
        }
        if !seen_skills.insert(slug) {
            return Err(ProjectImportError::InvalidData(format!(
                "duplicate skill slug '{}'",
                s.slug
            )));
        }
        if !matches!(s.trigger_mode.as_str(), "always_on" | "on_demand" | "file_glob") {
            return Err(ProjectImportError::InvalidData(format!(
                "invalid skill trigger_mode '{}'",
                s.trigger_mode
            )));
        }
        if !matches!(s.status.as_str(), "active" | "proposed" | "archived" | "disabled") {
            return Err(ProjectImportError::InvalidData(format!(
                "invalid skill status '{}'",
                s.status
            )));
        }
    }

    let mut seen_msg_ids = HashSet::with_capacity(bundle.messages.len());
    for m in &bundle.messages {
        if let Some(mid) = m.id {
            if !seen_msg_ids.insert(mid) {
                return Err(ProjectImportError::InvalidData(format!(
                    "duplicate message id {mid}"
                )));
            }
        }
        if !matches!(m.sender_type.as_str(), "agent" | "human" | "guest" | "system") {
            return Err(ProjectImportError::InvalidData(format!(
                "invalid message sender_type '{}'",
                m.sender_type
            )));
        }
        if !matches!(m.audience.as_str(), "chat" | "internal") {
            return Err(ProjectImportError::InvalidData(format!(
                "invalid message audience '{}'",
                m.audience
            )));
        }
    }

    if let Some(mem) = &bundle.memory {
        let mut seen_cs = HashSet::with_capacity(mem.sessions.len());
        let mut seen_ms = HashSet::with_capacity(mem.sessions.len());
        for s in &mem.sessions {
            if s.content_session_id.trim().is_empty() || s.memory_session_id.trim().is_empty() {
                return Err(ProjectImportError::InvalidData(
                    "memory session is missing content_session_id or memory_session_id".into(),
                ));
            }
            if !seen_cs.insert(s.content_session_id.as_str()) {
                return Err(ProjectImportError::InvalidData(format!(
                    "duplicate content_session_id '{}'",
                    s.content_session_id
                )));
            }
            if !seen_ms.insert(s.memory_session_id.as_str()) {
                return Err(ProjectImportError::InvalidData(format!(
                    "duplicate memory_session_id '{}'",
                    s.memory_session_id
                )));
            }
        }

        for p in &mem.prompts {
            if p.content_session_id.trim().is_empty() {
                return Err(ProjectImportError::InvalidData(
                    "memory prompt missing content_session_id".into(),
                ));
            }
        }

        for o in &mem.observations {
            if o.memory_session_id.trim().is_empty() {
                return Err(ProjectImportError::InvalidData(
                    "memory observation missing memory_session_id".into(),
                ));
            }
        }

        let mut seen_sum_ms = HashSet::with_capacity(mem.summaries.len());
        for s in &mem.summaries {
            if s.memory_session_id.trim().is_empty() {
                return Err(ProjectImportError::InvalidData(
                    "memory summary missing memory_session_id".into(),
                ));
            }
            if !seen_sum_ms.insert(s.memory_session_id.as_str()) {
                return Err(ProjectImportError::InvalidData(format!(
                    "duplicate summary memory_session_id '{}'",
                    s.memory_session_id
                )));
            }
        }
    }

    Ok(())
}

fn parse_and_validate_export(
    raw_json: &[u8],
) -> std::result::Result<ForeignProjectBundle, ProjectImportError> {
    if raw_json.len() > PROJECT_IMPORT_MAX_BYTES {
        return Err(ProjectImportError::TooLarge(PROJECT_IMPORT_MAX_BYTES));
    }
    let env: ForeignEnvelope = serde_json::from_slice(raw_json)
        .map_err(|e| ProjectImportError::BadSchema(format!("malformed export JSON: {e}")))?;

    match env.schema.as_deref() {
        Some(PROJECT_EXPORT_SCHEMA) => {}
        _ => {
            return Err(ProjectImportError::BadSchema(
                "This file is not a project export that this Skein can read.".into(),
            ));
        }
    }

    let bundle = match env.project {
        Some(b) => b,
        None if env.projects.is_some() => {
            return Err(ProjectImportError::BadSchema(
                "this file is a full backup of a Skein; export a single project from Project Settings instead"
                    .into(),
            ));
        }
        None => {
            return Err(ProjectImportError::BadSchema(
                "missing 'project' object in export file".into(),
            ));
        }
    };

    validate_bundle(&bundle)?;
    Ok(bundle)
}

/// Performs ALL CPU work needed for project import WITHOUT touching SQLite:
/// direct JSON deserialization, validation, fresh DEK generation & wrapping, URL scrubbing,
/// plan section parsing, JSON serialization of list columns, session ID remapping, and
/// AES-256-GCM sealing of every confidential text field.
pub fn prepare_project_import(
    master_key: &[u8; 32],
    raw_json: &[u8],
    opts: &ProjectImportOptions,
) -> std::result::Result<PreparedProjectImport, ProjectImportError> {
    if let Some(raw) = opts.slug.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        let normalized = raw.to_ascii_lowercase();
        if !is_valid_project_slug(&normalized) {
            return Err(ProjectImportError::InvalidData(format!(
                "invalid project slug '{raw}' (use lowercase letters, numbers, '-' or '_')"
            )));
        }
    }

    let bundle = parse_and_validate_export(raw_json)?;
    let now = Utc::now().to_rfc3339();

    let settings_in = bundle.settings.unwrap_or_default();
    let fallback_slug = if !bundle.project.trim().is_empty() {
        bundle.project.clone()
    } else if !settings_in.name.trim().is_empty() {
        settings_in.name.clone()
    } else {
        "imported-project".to_string()
    };

    let explicit_slug = opts
        .slug
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_ascii_lowercase);
    let explicit_name = opts
        .name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);

    let default_sprint = if settings_in.default_sprint.trim().is_empty() {
        "s1".to_string()
    } else {
        settings_in.default_sprint.trim().to_string()
    };
    let wire_tier = settings_in.wire_tier.unwrap_or(WireTier::T1);

    // Mint a fresh per-project DEK wrapped with THIS Hub's master key.
    let new_dek = generate_dek();
    let key_fp = key_fingerprint(&new_dek);
    let wrapped_dek_b64 = wrap_dek(master_key, &new_dek)?;

    let skill_evolve_mode = if settings_in.skill_evolve_mode.is_empty() {
        "auto".to_string()
    } else {
        settings_in.skill_evolve_mode
    };
    let git_remote_url = scrub_git_url(settings_in.git_remote_url.trim());
    let git_default_branch = if settings_in.git_default_branch.trim().is_empty() {
        "main".to_string()
    } else {
        settings_in.git_default_branch.trim().to_string()
    };
    let detected_stack_json =
        serde_json::to_string(&settings_in.detected_stack).map_err(anyhow::Error::from)?;
    let settings_updated_at = if settings_in.updated_at.trim().is_empty() {
        now.clone()
    } else {
        settings_in.updated_at.trim().to_string()
    };

    let mut agents = Vec::with_capacity(bundle.agents.len());
    for a in bundle.agents {
        let rt = a.runtime.trim().to_ascii_lowercase();
        let display_name = if a.display_name.trim().is_empty() {
            rt.clone()
        } else {
            a.display_name
        };
        let tier = a.preferred_tier.unwrap_or(wire_tier).as_str();
        let added_at = if a.added_at.trim().is_empty() {
            now.clone()
        } else {
            a.added_at.trim().to_string()
        };
        agents.push(PreparedAgent {
            runtime: rt,
            display_name,
            role_hint: a.role_hint,
            enabled: if a.enabled { 1 } else { 0 },
            tier,
            added_at,
        });
    }

    let mut tasks = Vec::with_capacity(bundle.tasks.len());
    for t in bundle.tasks {
        let sprint = if t.sprint.trim().is_empty() {
            default_sprint.clone()
        } else {
            t.sprint.trim().to_string()
        };
        let depends_on_json =
            serde_json::to_string(&t.depends_on).map_err(anyhow::Error::from)?;
        let scratch_refs_json =
            serde_json::to_string(&t.scratch_refs).map_err(anyhow::Error::from)?;
        let updated_at = if t.updated_at.trim().is_empty() {
            now.clone()
        } else {
            t.updated_at.trim().to_string()
        };
        tasks.push(PreparedTask {
            sprint,
            id: t.id.trim().to_string(),
            owner: t.owner,
            branch: t.branch,
            title: t.title,
            status: t.status,
            sha: t.sha,
            note: t.note,
            depends_on_json,
            scratch_refs_json,
            sort_order: t.sort_order,
            revision: t.revision.max(1) as i64,
            updated_at,
        });
    }

    let mut plans = Vec::with_capacity(bundle.plans.len());
    for p in bundle.plans {
        let id = format!("plan_{}", Uuid::new_v4().simple());
        let sprint = if p.sprint.trim().is_empty() {
            default_sprint.clone()
        } else {
            p.sprint.trim().to_string()
        };
        let format = p.format.to_ascii_lowercase();
        let sha256 = sha256_hex(p.content.as_bytes());
        let bytes = p.content.len() as i64;
        let created_at = if p.created_at.trim().is_empty() {
            now.clone()
        } else {
            p.created_at.trim().to_string()
        };
        let sections = if format == "md" {
            parse_markdown_sections(&p.content)
        } else {
            vec![PlanSection {
                slug: "full".to_string(),
                level: 1,
                heading: p.title.clone(),
                est_tokens: count_tokens(&p.content),
                content: Some(p.content.clone()),
            }]
        };
        plans.push(PreparedPlan {
            id,
            sprint,
            version: p.version,
            title: p.title,
            format,
            sha256,
            bytes,
            content: p.content,
            created_at,
            sections,
        });
    }

    let mut skills = Vec::with_capacity(bundle.skills.len());
    for s in bundle.skills {
        let id = format!("sk_{}", Uuid::new_v4().simple());
        let ta = if s.target_agents.is_empty() {
            vec!["*".to_string()]
        } else {
            s.target_agents
        };
        let target_agents_json = serde_json::to_string(&ta).map_err(anyhow::Error::from)?;
        let file_globs_json = serde_json::to_string(&s.file_globs).map_err(anyhow::Error::from)?;
        let created_at = if s.created_at.trim().is_empty() {
            now.clone()
        } else {
            s.created_at.trim().to_string()
        };
        let updated_at = if s.updated_at.trim().is_empty() {
            created_at.clone()
        } else {
            s.updated_at.trim().to_string()
        };
        skills.push(PreparedSkill {
            id,
            slug: s.slug.trim().to_string(),
            title: s.title,
            description: s.description,
            target_agents_json,
            trigger_mode: s.trigger_mode,
            file_globs_json,
            body_md: s.body_md,
            version: s.version.max(1),
            source: s.source,
            pinned: if s.pinned { 1 } else { 0 },
            status: s.status,
            created_at,
            updated_at,
        });
    }

    let mut raw_messages: Vec<(usize, ForeignMessage)> =
        bundle.messages.into_iter().enumerate().collect();
    raw_messages.sort_by_key(|(idx, m)| (m.id.unwrap_or(i64::MAX), *idx));
    let mut messages = Vec::with_capacity(raw_messages.len());
    for (_, m) in raw_messages {
        let sprint = if m.sprint.trim().is_empty() {
            default_sprint.clone()
        } else {
            m.sprint.trim().to_string()
        };
        let tier = m.tier.unwrap_or(wire_tier).as_str();
        let sealed_text = seal_imported_text(&new_dek, &m.text)?;
        let attachments_json =
            serde_json::to_string(&m.attachments).map_err(anyhow::Error::from)?;
        let created_at = if m.created_at.trim().is_empty() {
            now.clone()
        } else {
            m.created_at.trim().to_string()
        };
        let sender_agent_id = sanitize_imported_sender_agent_id(&m.sender_agent_id);
        messages.push(PreparedMessage {
            old_id: m.id,
            old_reply_to: m.reply_to,
            sprint,
            sender: m.sender,
            sender_agent_id,
            sender_type: m.sender_type,
            recipient: m.recipient,
            kind: m.kind,
            tag: m.tag,
            task_id: m.task_id,
            tier,
            sealed_text,
            audience: m.audience,
            attachments_json,
            spilled_handle: m.spilled_handle,
            tokens_actual: m.tokens_actual as i64,
            tokens_saved: m.tokens_saved as i64,
            created_at,
        });
    }

    let mut sessions = Vec::new();
    let mut prompts = Vec::new();
    let mut observations = Vec::new();
    let mut summaries = Vec::new();

    if let Some(mem) = bundle.memory {
        let mut content_sid_map: HashMap<String, String> = HashMap::with_capacity(mem.sessions.len());
        let mut memory_sid_map: HashMap<String, String> = HashMap::with_capacity(mem.sessions.len());

        let mut remap_content_sid = |old: String| -> String {
            content_sid_map
                .entry(old)
                .or_insert_with(|| format!("imp-cs-{}", Uuid::new_v4().simple()))
                .clone()
        };
        let mut remap_memory_sid = |old: String| -> String {
            memory_sid_map
                .entry(old)
                .or_insert_with(|| format!("imp-ms-{}", Uuid::new_v4().simple()))
                .clone()
        };

        sessions.reserve(mem.sessions.len());
        for s in mem.sessions {
            let content_session_id = remap_content_sid(s.content_session_id);
            let memory_session_id = remap_memory_sid(s.memory_session_id);
            let sealed_initial_prompt = match s.initial_prompt {
                Some(ip) => Some(seal_imported_text(&new_dek, &ip)?),
                None => None,
            };
            sessions.push(PreparedSession {
                content_session_id,
                memory_session_id,
                agent_runtime: s.agent_runtime,
                agent_name: s.agent_name,
                agent_id: s.agent_id,
                computer: s.computer,
                device_fp: s.device_fp,
                sealed_initial_prompt,
                started_at_epoch: s.started_at_epoch,
                ended_at_epoch: s.ended_at_epoch,
                status: s.status,
                prompt_counter: s.prompt_counter,
            });
        }

        prompts.reserve(mem.prompts.len());
        for p in mem.prompts {
            let content_session_id = remap_content_sid(p.content_session_id);
            let sealed_prompt_text = seal_imported_text(&new_dek, &p.prompt_text)?;
            prompts.push(PreparedPrompt {
                content_session_id,
                prompt_number: p.prompt_number,
                sealed_prompt_text,
                created_at_epoch: p.created_at_epoch,
            });
        }

        observations.reserve(mem.observations.len());
        for o in mem.observations {
            let memory_session_id = remap_memory_sid(o.memory_session_id);
            let facts_json = serde_json::to_string(&o.facts).map_err(anyhow::Error::from)?;
            let concepts_json = serde_json::to_string(&o.concepts).map_err(anyhow::Error::from)?;
            let files_read_json =
                serde_json::to_string(&o.files_read).map_err(anyhow::Error::from)?;
            let files_modified_json =
                serde_json::to_string(&o.files_modified).map_err(anyhow::Error::from)?;
            let sealed_narrative = seal_imported_text(&new_dek, &o.narrative)?;
            observations.push(PreparedObservation {
                memory_session_id,
                agent_name: o.agent_name,
                obs_type: o.obs_type,
                title: o.title,
                subtitle: o.subtitle,
                facts_json,
                sealed_narrative,
                concepts_json,
                files_read_json,
                files_modified_json,
                prompt_number: o.prompt_number,
                discovery_tokens: o.discovery_tokens as i64,
                created_at_epoch: o.created_at_epoch,
            });
        }

        summaries.reserve(mem.summaries.len());
        for s in mem.summaries {
            let memory_session_id = remap_memory_sid(s.memory_session_id);
            let sealed_request = seal_imported_text(&new_dek, &s.request)?;
            let sealed_investigated = seal_imported_text(&new_dek, &s.investigated)?;
            let sealed_learned = seal_imported_text(&new_dek, &s.learned)?;
            let sealed_completed = seal_imported_text(&new_dek, &s.completed)?;
            let sealed_next_steps = seal_imported_text(&new_dek, &s.next_steps)?;
            summaries.push(PreparedSummary {
                memory_session_id,
                sealed_request,
                sealed_investigated,
                sealed_learned,
                sealed_completed,
                sealed_next_steps,
                created_at_epoch: s.created_at_epoch,
            });
        }
    }

    Ok(PreparedProjectImport {
        explicit_slug,
        fallback_slug,
        explicit_name,
        settings_name: settings_in.name,
        default_sprint,
        wire_tier,
        now,
        key_fingerprint: key_fp,
        wrapped_dek_b64,
        description: settings_in.description,
        detected_stack_json,
        skill_evolve_mode,
        sync_agents_md: if settings_in.sync_agents_md { 1 } else { 0 },
        auto_bootstrap_skills: if settings_in.auto_bootstrap_skills { 1 } else { 0 },
        auto_spill: if settings_in.auto_spill { 1 } else { 0 },
        git_remote_url,
        git_default_branch,
        settings_updated_at,
        agents,
        tasks,
        plans,
        skills,
        messages,
        sessions,
        prompts,
        observations,
        summaries,
    })
}

fn pick_free_slug(
    tx: &rusqlite::Transaction<'_>,
    explicit: Option<&str>,
    fallback_raw: &str,
) -> std::result::Result<String, ProjectImportError> {
    let mut exists_stmt = tx
        .prepare("SELECT 1 FROM projects WHERE slug = ?1 LIMIT 1")
        .map_err(anyhow::Error::from)?;
    let mut exists = |candidate: &str| -> std::result::Result<bool, ProjectImportError> {
        let hit: Option<i64> = exists_stmt
            .query_row(params![candidate], |r| r.get(0))
            .optional()
            .map_err(anyhow::Error::from)?;
        Ok(hit.is_some())
    };

    if let Some(normalized) = explicit {
        if !is_valid_project_slug(normalized) {
            return Err(ProjectImportError::InvalidData(format!(
                "invalid project slug '{normalized}' (use lowercase letters, numbers, '-' or '_')"
            )));
        }
        if exists(normalized)? {
            return Err(ProjectImportError::ProjectExists(normalized.to_string()));
        }
        return Ok(normalized.to_string());
    }

    let mut base = slugify(fallback_raw);
    if base.len() > MAX_SLUG_LEN - 5 {
        base.truncate(MAX_SLUG_LEN - 5);
        base = base.trim_end_matches(['-', '_']).to_string();
    }
    if base.is_empty() || !is_valid_project_slug(&base) {
        base = "imported-project".to_string();
    }
    if !exists(&base)? {
        return Ok(base);
    }
    for n in 2..=999 {
        let candidate = format!("{base}-{n}");
        if !exists(&candidate)? {
            return Ok(candidate);
        }
    }
    Err(ProjectImportError::ProjectExists(base))
}

impl SkeinDb {
    /// Exports every plan of a project including its full `content` body (no LIMIT).
    pub fn export_project_plans_with_content(&self, project: &str) -> Result<Vec<ExportedPlan>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT id, project, sprint, version, title, format, sha256, bytes, created_at, content
             FROM plans
             WHERE project = ?1
             ORDER BY version DESC, created_at DESC, id ASC",
        )?;
        let rows = stmt.query_map(params![project], |r| {
            Ok(ExportedPlan {
                id: r.get(0)?,
                project: r.get(1)?,
                sprint: r.get(2)?,
                version: r.get(3)?,
                title: r.get(4)?,
                format: r.get(5)?,
                sha256: r.get(6)?,
                bytes: r.get::<_, i64>(7)? as u64,
                created_at: r.get(8)?,
                content: r.get(9)?,
            })
        })?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    /// Exports ALL board messages of a project in ascending ID order (no LIMIT).
    pub fn export_project_messages(&self, project: &str) -> Result<Vec<Message>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT id, project, sprint, sender, sender_agent_id, sender_type, recipient, kind, tag,
                    task_id, tier, text, audience, attachments_json, wake_id, conversation_id,
                    spilled_handle, tokens_actual, tokens_saved, reply_to, request_id, created_at
             FROM messages
             WHERE project = ?1
             ORDER BY id ASC",
        )?;
        let rows = stmt.query_map(params![project], |r| {
            let said: String = r.get(4)?;
            let tier_s: String = r.get(10)?;
            let att_s: String = r.get(13)?;
            let user_id = said.strip_prefix("user:").map(str::to_string);
            let is_person = user_id.is_some() || said.starts_with("guest:");
            Ok(Message {
                id: r.get(0)?,
                project: r.get(1)?,
                sprint: r.get(2)?,
                sender: r.get(3)?,
                sender_agent_id: (!said.is_empty() && !is_person).then_some(said),
                user_id,
                sender_type: r.get(5)?,
                recipient: r.get(6)?,
                kind: r.get(7)?,
                tag: r.get(8)?,
                task_id: r.get(9)?,
                tier: WireTier::parse_str(&tier_s).unwrap_or(WireTier::T1),
                text: r.get(11)?,
                audience: r.get(12)?,
                attachments: serde_json::from_str(&att_s).unwrap_or_default(),
                wake_id: r.get(14)?,
                conversation_id: r.get(15)?,
                spilled_handle: r.get(16)?,
                tokens_actual: r.get::<_, i64>(17)? as u64,
                tokens_saved: r.get::<_, i64>(18)? as u64,
                reply_to: r.get(19)?,
                request_id: r.get(20)?,
                created_at: r.get(21)?,
                whose: String::new(),
                made: None,
            })
        })?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    /// Exports ALL memory sessions of a project (ordered deterministically, no LIMIT).
    pub fn export_project_sessions(&self, project: &str) -> Result<Vec<MemorySession>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT id, content_session_id, memory_session_id, project, agent_runtime, agent_name,
                    agent_id, computer, device_fp, initial_prompt, started_at_epoch,
                    ended_at_epoch, status, prompt_counter
             FROM sessions
             WHERE project = ?1
             ORDER BY started_at_epoch DESC, id ASC",
        )?;
        let rows = stmt.query_map(params![project], |r| {
            Ok(MemorySession {
                id: r.get(0)?,
                content_session_id: r.get(1)?,
                memory_session_id: r.get(2)?,
                project: r.get(3)?,
                agent_runtime: r.get(4)?,
                agent_name: r.get(5)?,
                agent_id: r.get(6)?,
                computer: r.get(7)?,
                device_fp: r.get(8)?,
                initial_prompt: r.get(9)?,
                started_at_epoch: r.get(10)?,
                ended_at_epoch: r.get(11)?,
                status: r.get(12)?,
                prompt_counter: r.get(13)?,
            })
        })?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    /// Exports ALL user prompts of a project (ordered deterministically, no LIMIT).
    pub fn export_project_prompts(&self, project: &str) -> Result<Vec<UserPrompt>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT id, content_session_id, project, prompt_number, prompt_text, created_at_epoch
             FROM user_prompts
             WHERE project = ?1
             ORDER BY created_at_epoch DESC, prompt_number ASC, id ASC",
        )?;
        let rows = stmt.query_map(params![project], |r| {
            Ok(UserPrompt {
                id: r.get(0)?,
                content_session_id: r.get(1)?,
                project: r.get(2)?,
                prompt_number: r.get(3)?,
                prompt_text: r.get(4)?,
                created_at_epoch: r.get(5)?,
            })
        })?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    /// Exports ALL observations of a project (ordered deterministically, no LIMIT).
    pub fn export_project_observations(&self, project: &str) -> Result<Vec<Observation>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT id, memory_session_id, project, agent_name, type, title, subtitle, facts,
                    narrative, concepts, files_read, files_modified, prompt_number,
                    discovery_tokens, created_at_epoch
             FROM observations
             WHERE project = ?1
             ORDER BY created_at_epoch DESC, id ASC",
        )?;
        let rows = stmt.query_map(params![project], |r| {
            let facts_s: String = r.get(7)?;
            let concepts_s: String = r.get(9)?;
            let fr_s: String = r.get(10)?;
            let fm_s: String = r.get(11)?;
            Ok(Observation {
                id: r.get(0)?,
                memory_session_id: r.get(1)?,
                project: r.get(2)?,
                agent_name: r.get(3)?,
                obs_type: r.get(4)?,
                title: r.get(5)?,
                subtitle: r.get(6)?,
                facts: serde_json::from_str(&facts_s).unwrap_or_default(),
                narrative: r.get(8)?,
                concepts: serde_json::from_str(&concepts_s).unwrap_or_default(),
                files_read: serde_json::from_str(&fr_s).unwrap_or_default(),
                files_modified: serde_json::from_str(&fm_s).unwrap_or_default(),
                prompt_number: r.get(12)?,
                discovery_tokens: r.get::<_, i64>(13)? as u64,
                created_at_epoch: r.get(14)?,
            })
        })?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    /// Exports ALL session summaries of a project (ordered deterministically, no LIMIT).
    pub fn export_project_summaries(&self, project: &str) -> Result<Vec<SessionSummary>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT id, memory_session_id, project, request, investigated, learned,
                    completed, next_steps, created_at_epoch
             FROM session_summaries
             WHERE project = ?1
             ORDER BY created_at_epoch DESC, id ASC",
        )?;
        let rows = stmt.query_map(params![project], |r| {
            Ok(SessionSummary {
                id: r.get(0)?,
                memory_session_id: r.get(1)?,
                project: r.get(2)?,
                request: r.get(3)?,
                investigated: r.get(4)?,
                learned: r.get(5)?,
                completed: r.get(6)?,
                next_steps: r.get(7)?,
                created_at_epoch: r.get(8)?,
            })
        })?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    /// Commits a pre-validated, pre-serialized, pre-encrypted `PreparedProjectImport` inside ONE
    /// SQLite `IMMEDIATE` transaction using prepared statements. Holds the DB lock ONLY for the
    /// raw SQL inserts and commit.
    pub fn commit_prepared_import(
        &self,
        prep: PreparedProjectImport,
    ) -> std::result::Result<ProjectImportResult, ProjectImportError> {
        self.commit_prepared_import_with_policy(prep, true)
    }

    /// Same as `commit_prepared_import`, optionally refusing to clear a `deleted_projects` marker
    /// unless `allow_recreate_deleted` is true (owners/admins only).
    pub fn commit_prepared_import_with_policy(
        &self,
        prep: PreparedProjectImport,
        allow_recreate_deleted: bool,
    ) -> std::result::Result<ProjectImportResult, ProjectImportError> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(anyhow::Error::from)?;

        let new_slug = pick_free_slug(&tx, prep.explicit_slug.as_deref(), &prep.fallback_slug)?;
        if !allow_recreate_deleted {
            let deleted: Option<i64> = tx
                .query_row(
                    "SELECT 1 FROM deleted_projects WHERE slug = ?1 LIMIT 1",
                    params![new_slug],
                    |r| r.get(0),
                )
                .optional()
                .map_err(anyhow::Error::from)?;
            if deleted.is_some() {
                return Err(ProjectImportError::ProjectDeleted(new_slug));
            }
        }
        let display_name = match (prep.explicit_name, prep.settings_name.trim()) {
            (Some(name), _) => name,
            (None, "") => new_slug.clone(),
            // Two projects with one name cannot be told apart in the list.
            (None, name) => {
                let mut free = name.to_string();
                for n in 2.. {
                    let taken = tx
                        .query_row("SELECT 1 FROM projects WHERE name = ?1", [&free], |_| Ok(()))
                        .optional()
                        .map_err(anyhow::Error::from)?;
                    if taken.is_none() {
                        break;
                    }
                    free = format!("{name} {n}");
                }
                free
            }
        };

        tx.execute("DELETE FROM deleted_projects WHERE slug = ?1", params![new_slug])
            .map_err(anyhow::Error::from)?;

        tx.execute(
            "INSERT INTO projects (slug, name, default_sprint, wire_tier, repo_fingerprint, created_at)
             VALUES (?1, ?2, ?3, ?4, '', ?5)",
            params![
                new_slug,
                display_name,
                prep.default_sprint,
                prep.wire_tier.as_str(),
                prep.now
            ],
        )
        .map_err(anyhow::Error::from)?;

        tx.execute(
            "INSERT INTO project_keys (project, enabled, key_fingerprint, wrapped_dek_b64, created_at, updated_at)
             VALUES (?1, 1, ?2, ?3, ?4, ?4)",
            params![new_slug, prep.key_fingerprint, prep.wrapped_dek_b64, prep.now],
        )
        .map_err(anyhow::Error::from)?;

        tx.execute(
            "INSERT INTO project_settings (
                project, description, detected_stack, skill_evolve_mode, sync_agents_md,
                auto_bootstrap_skills, wire_tier, auto_spill, git_remote_url,
                git_default_branch, github_token_ref, updated_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, '', ?11)",
            params![
                new_slug,
                prep.description,
                prep.detected_stack_json,
                prep.skill_evolve_mode,
                prep.sync_agents_md,
                prep.auto_bootstrap_skills,
                prep.wire_tier.as_str(),
                prep.auto_spill,
                prep.git_remote_url,
                prep.git_default_branch,
                prep.settings_updated_at
            ],
        )
        .map_err(anyhow::Error::from)?;

        let counts = ProjectImportCounts {
            agents: prep.agents.len(),
            tasks: prep.tasks.len(),
            plans: prep.plans.len(),
            skills: prep.skills.len(),
            messages: prep.messages.len(),
            sessions: prep.sessions.len(),
            prompts: prep.prompts.len(),
            observations: prep.observations.len(),
            summaries: prep.summaries.len(),
        };

        if !prep.agents.is_empty() {
            let mut stmt = tx
                .prepare(
                    "INSERT INTO project_agents (project, runtime, display_name, role_hint, enabled, preferred_tier, added_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                )
                .map_err(anyhow::Error::from)?;
            for a in &prep.agents {
                stmt.execute(params![
                    new_slug,
                    a.runtime,
                    a.display_name,
                    a.role_hint,
                    a.enabled,
                    a.tier,
                    a.added_at
                ])
                .map_err(anyhow::Error::from)?;
            }
        }

        if !prep.tasks.is_empty() {
            let mut stmt = tx
                .prepare(
                    "INSERT INTO tasks (
                        project, sprint, id, owner, branch, title, status, sha, note,
                        depends_on, scratch_refs, sort_order, revision, updated_at
                     ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
                )
                .map_err(anyhow::Error::from)?;
            for t in &prep.tasks {
                stmt.execute(params![
                    new_slug,
                    t.sprint,
                    t.id,
                    t.owner,
                    t.branch,
                    t.title,
                    t.status,
                    t.sha,
                    t.note,
                    t.depends_on_json,
                    t.scratch_refs_json,
                    t.sort_order,
                    t.revision,
                    t.updated_at
                ])
                .map_err(anyhow::Error::from)?;
            }
        }

        if !prep.plans.is_empty() {
            let mut plan_stmt = tx
                .prepare(
                    "INSERT INTO plans (id, project, sprint, version, title, format, sha256, bytes, content, created_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
                )
                .map_err(anyhow::Error::from)?;
            let mut sec_stmt = tx
                .prepare(
                    "INSERT OR REPLACE INTO plan_sections (plan_id, idx, slug, level, heading, est_tokens, content)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                )
                .map_err(anyhow::Error::from)?;
            for p in &prep.plans {
                plan_stmt
                    .execute(params![
                        p.id,
                        new_slug,
                        p.sprint,
                        p.version,
                        p.title,
                        p.format,
                        p.sha256,
                        p.bytes,
                        p.content,
                        p.created_at
                    ])
                    .map_err(anyhow::Error::from)?;
                for (idx, sec) in p.sections.iter().enumerate() {
                    sec_stmt
                        .execute(params![
                            p.id,
                            idx as i64,
                            sec.slug,
                            sec.level as i64,
                            sec.heading,
                            sec.est_tokens as i64,
                            sec.content.as_deref().unwrap_or("")
                        ])
                        .map_err(anyhow::Error::from)?;
                }
            }
        }

        if !prep.skills.is_empty() {
            let mut sk_stmt = tx
                .prepare(
                    "INSERT INTO project_skills (
                        id, project, slug, title, description, target_agents, trigger_mode,
                        file_globs, body_md, version, source, pinned, status, created_at, updated_at
                     ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)",
                )
                .map_err(anyhow::Error::from)?;
            let mut rev_stmt = tx
                .prepare(
                    "INSERT INTO skill_revisions (skill_id, project, version, body_md, description, change_reason, author, created_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, 'imported', 'import', ?6)",
                )
                .map_err(anyhow::Error::from)?;
            for s in &prep.skills {
                sk_stmt
                    .execute(params![
                        s.id,
                        new_slug,
                        s.slug,
                        s.title,
                        s.description,
                        s.target_agents_json,
                        s.trigger_mode,
                        s.file_globs_json,
                        s.body_md,
                        s.version,
                        s.source,
                        s.pinned,
                        s.status,
                        s.created_at,
                        s.updated_at
                    ])
                    .map_err(anyhow::Error::from)?;
                rev_stmt
                    .execute(params![
                        s.id,
                        new_slug,
                        s.version,
                        s.body_md,
                        s.description,
                        s.updated_at
                    ])
                    .map_err(anyhow::Error::from)?;
            }
        }

        if !prep.messages.is_empty() {
            let mut msg_stmt = tx
                .prepare(
                    "INSERT INTO messages (
                        project, sprint, sender, sender_agent_id, sender_type, recipient, kind, tag,
                        task_id, tier, text, audience, attachments_json, wake_id, conversation_id,
                        spilled_handle, tokens_actual, tokens_saved, reply_to, request_id, created_at
                     ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, NULL, NULL, ?14, ?15, ?16, NULL, NULL, ?17)",
                )
                .map_err(anyhow::Error::from)?;
            let mut msg_id_map: HashMap<i64, i64> = HashMap::with_capacity(prep.messages.len());
            let mut pending_replies: Vec<(i64, i64)> = Vec::new();

            for m in &prep.messages {
                msg_stmt
                    .execute(params![
                        new_slug,
                        m.sprint,
                        m.sender,
                        m.sender_agent_id,
                        m.sender_type,
                        m.recipient,
                        m.kind,
                        m.tag,
                        m.task_id,
                        m.tier,
                        m.sealed_text,
                        m.audience,
                        m.attachments_json,
                        m.spilled_handle,
                        m.tokens_actual,
                        m.tokens_saved,
                        m.created_at
                    ])
                    .map_err(anyhow::Error::from)?;
                let new_msg_id = tx.last_insert_rowid();
                if let Some(old_id) = m.old_id {
                    msg_id_map.insert(old_id, new_msg_id);
                }
                if let Some(old_reply) = m.old_reply_to {
                    pending_replies.push((new_msg_id, old_reply));
                }
            }

            if !pending_replies.is_empty() {
                let mut reply_stmt = tx
                    .prepare("UPDATE messages SET reply_to = ?1 WHERE id = ?2")
                    .map_err(anyhow::Error::from)?;
                for (new_msg_id, old_reply) in pending_replies {
                    if let Some(&new_reply) = msg_id_map.get(&old_reply) {
                        if new_reply != new_msg_id {
                            reply_stmt
                                .execute(params![new_reply, new_msg_id])
                                .map_err(anyhow::Error::from)?;
                        }
                    }
                }
            }
        }

        if !prep.sessions.is_empty() {
            let mut stmt = tx
                .prepare(
                    "INSERT INTO sessions (
                        content_session_id, memory_session_id, project, agent_runtime, agent_name,
                        agent_id, computer, device_fp, initial_prompt, started_at_epoch,
                        ended_at_epoch, status, prompt_counter, asked_by
                     ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, 'elsewhere')", // The file does not say for whom.
                )
                .map_err(anyhow::Error::from)?;
            for s in &prep.sessions {
                stmt.execute(params![
                    s.content_session_id,
                    s.memory_session_id,
                    new_slug,
                    s.agent_runtime,
                    s.agent_name,
                    s.agent_id,
                    s.computer,
                    s.device_fp,
                    s.sealed_initial_prompt,
                    s.started_at_epoch,
                    s.ended_at_epoch,
                    s.status,
                    s.prompt_counter
                ])
                .map_err(anyhow::Error::from)?;
            }
        }

        if !prep.prompts.is_empty() {
            let mut stmt = tx
                .prepare(
                    "INSERT INTO user_prompts (content_session_id, project, prompt_number, prompt_text, created_at_epoch)
                     VALUES (?1, ?2, ?3, ?4, ?5)",
                )
                .map_err(anyhow::Error::from)?;
            for p in &prep.prompts {
                stmt.execute(params![
                    p.content_session_id,
                    new_slug,
                    p.prompt_number,
                    p.sealed_prompt_text,
                    p.created_at_epoch
                ])
                .map_err(anyhow::Error::from)?;
            }
        }

        if !prep.observations.is_empty() {
            let mut stmt = tx
                .prepare(
                    "INSERT INTO observations (
                        memory_session_id, project, agent_name, type, title, subtitle, facts,
                        narrative, concepts, files_read, files_modified, prompt_number,
                        discovery_tokens, created_at_epoch
                     ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
                )
                .map_err(anyhow::Error::from)?;
            for o in &prep.observations {
                stmt.execute(params![
                    o.memory_session_id,
                    new_slug,
                    o.agent_name,
                    o.obs_type,
                    o.title,
                    o.subtitle,
                    o.facts_json,
                    o.sealed_narrative,
                    o.concepts_json,
                    o.files_read_json,
                    o.files_modified_json,
                    o.prompt_number,
                    o.discovery_tokens,
                    o.created_at_epoch
                ])
                .map_err(anyhow::Error::from)?;
            }
        }

        if !prep.summaries.is_empty() {
            let mut stmt = tx
                .prepare(
                    "INSERT INTO session_summaries (
                        memory_session_id, project, request, investigated, learned,
                        completed, next_steps, created_at_epoch
                     ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                )
                .map_err(anyhow::Error::from)?;
            for s in &prep.summaries {
                stmt.execute(params![
                    s.memory_session_id,
                    new_slug,
                    s.sealed_request,
                    s.sealed_investigated,
                    s.sealed_learned,
                    s.sealed_completed,
                    s.sealed_next_steps,
                    s.created_at_epoch
                ])
                .map_err(anyhow::Error::from)?;
            }
        }

        let project = Project {
            slug: new_slug,
            name: display_name,
            default_sprint: prep.default_sprint,
            wire_tier: prep.wire_tier,
            repo_fingerprint: String::new(),
            created_at: prep.now,
        };

        tx.commit().map_err(anyhow::Error::from)?;
        Ok(ProjectImportResult { project, counts })
    }

    /// Convenience helper: prepares everything lock-free and then commits atomically in one
    /// SQLite `IMMEDIATE` transaction.
    pub fn import_project_bundle(
        &self,
        master_key: &[u8; 32],
        raw_json: &[u8],
        opts: &ProjectImportOptions,
    ) -> std::result::Result<ProjectImportResult, ProjectImportError> {
        let prepared = prepare_project_import(master_key, raw_json, opts)?;
        self.commit_prepared_import(prepared)
    }
}
