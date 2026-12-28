//! Single-project export (`skein.export.v1`) and atomic, foreign-data-hardened project import.
//!
//! Security and integrity guarantees:
//! - Always creates a brand-new project with a free slug; never writes into an existing project.
//! - Runs all-or-nothing inside a single SQLite `IMMEDIATE` transaction.
//! - Mints brand-new IDs for plans, skills, messages, and memory sessions/records, remapping all
//!   internal references (`messages.reply_to`, `plan_sections.plan_id`, `skill_revisions.skill_id`,
//!   `user_prompts.content_session_id`, `observations.memory_session_id`,
//!   `session_summaries.memory_session_id`).
//! - Creates a fresh per-project AES-256-GCM DEK wrapped with the Hub's master key and seals every
//!   confidential text field (`messages.text`, `sessions.initial_prompt`, `user_prompts.prompt_text`,
//!   `observations.narrative`, `session_summaries.*`) with that new project key.
//! - Treats the input as untrusted foreign data: strict schema check, size & row-count caps,
//!   credential scrubbing on `git_remote_url`, zero secrets imported, and zero active side effects
//!   (no wakes, no runners, no skill auto-bootstrap, no memory jobs).

use anyhow::Result;
use chrono::Utc;
use rusqlite::{params, OptionalExtension, TransactionBehavior};
use serde::{Deserialize, Serialize};
use serde_json::Value;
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

/// Hard upper bound for an uploaded single-project export file (32 MiB).
pub const PROJECT_IMPORT_MAX_BYTES: usize = 32 * 1024 * 1024;

pub const MAX_IMPORT_AGENTS: usize = 64;
pub const MAX_IMPORT_TASKS: usize = 5_000;
pub const MAX_IMPORT_PLANS: usize = 200;
pub const MAX_IMPORT_PLAN_BYTES: usize = 2 * 1024 * 1024;
pub const MAX_IMPORT_SKILLS: usize = 500;
pub const MAX_IMPORT_SKILL_BYTES: usize = 256 * 1024;
pub const MAX_IMPORT_MESSAGES: usize = 20_000;
pub const MAX_IMPORT_MESSAGE_BYTES: usize = 256 * 1024;
pub const MAX_IMPORT_SESSIONS: usize = 2_000;
pub const MAX_IMPORT_PROMPTS: usize = 10_000;
pub const MAX_IMPORT_OBSERVATIONS: usize = 20_000;
pub const MAX_IMPORT_SUMMARIES: usize = 2_000;
pub const MAX_IMPORT_TEXT_BYTES: usize = 64 * 1024;
pub const MAX_IMPORT_SHORT_STR: usize = 512;
pub const MAX_IMPORT_LIST_ITEMS: usize = 200;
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

// ---------- Foreign-data deserialization types ----------

#[derive(Debug, Deserialize)]
struct ForeignEnvelope {
    schema: Option<String>,
    project: Option<Value>,
    projects: Option<Value>,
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

fn check_str_len(field: &str, val: &str, max: usize) -> std::result::Result<(), ProjectImportError> {
    if val.len() > max {
        return Err(ProjectImportError::InvalidData(format!(
            "{field} exceeds maximum length of {max} bytes"
        )));
    }
    if val.contains('\0') {
        return Err(ProjectImportError::InvalidData(format!(
            "{field} contains a null byte"
        )));
    }
    Ok(())
}

fn check_vec_str(
    field: &str,
    items: &[String],
    max_items: usize,
    max_item_len: usize,
) -> std::result::Result<(), ProjectImportError> {
    if items.len() > max_items {
        return Err(ProjectImportError::InvalidData(format!(
            "{field} has too many items (max {max_items})"
        )));
    }
    for s in items {
        check_str_len(field, s, max_item_len)?;
    }
    Ok(())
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

fn validate_bundle(bundle: &ForeignProjectBundle) -> std::result::Result<(), ProjectImportError> {
    if bundle.agents.len() > MAX_IMPORT_AGENTS {
        return Err(ProjectImportError::InvalidData(format!(
            "too many agents (max {MAX_IMPORT_AGENTS})"
        )));
    }
    if bundle.tasks.len() > MAX_IMPORT_TASKS {
        return Err(ProjectImportError::InvalidData(format!(
            "too many tasks (max {MAX_IMPORT_TASKS})"
        )));
    }
    if bundle.plans.len() > MAX_IMPORT_PLANS {
        return Err(ProjectImportError::InvalidData(format!(
            "too many plans (max {MAX_IMPORT_PLANS})"
        )));
    }
    if bundle.skills.len() > MAX_IMPORT_SKILLS {
        return Err(ProjectImportError::InvalidData(format!(
            "too many skills (max {MAX_IMPORT_SKILLS})"
        )));
    }
    if bundle.messages.len() > MAX_IMPORT_MESSAGES {
        return Err(ProjectImportError::InvalidData(format!(
            "too many messages (max {MAX_IMPORT_MESSAGES})"
        )));
    }

    check_str_len("project", &bundle.project, MAX_IMPORT_SHORT_STR)?;

    if let Some(s) = &bundle.settings {
        check_str_len("settings.name", &s.name, MAX_IMPORT_SHORT_STR)?;
        check_str_len("settings.default_sprint", &s.default_sprint, 128)?;
        check_str_len("settings.description", &s.description, MAX_IMPORT_TEXT_BYTES)?;
        check_vec_str("settings.detected_stack", &s.detected_stack, MAX_IMPORT_LIST_ITEMS, 128)?;
        if !s.skill_evolve_mode.is_empty()
            && !matches!(s.skill_evolve_mode.as_str(), "auto" | "suggest" | "manual")
        {
            return Err(ProjectImportError::InvalidData(format!(
                "invalid settings.skill_evolve_mode '{}'",
                s.skill_evolve_mode
            )));
        }
        check_str_len("settings.git_remote_url", &s.git_remote_url, 1024)?;
        check_str_len("settings.git_default_branch", &s.git_default_branch, 256)?;
    }

    let mut seen_agents = HashSet::new();
    for a in &bundle.agents {
        let rt = a.runtime.trim().to_ascii_lowercase();
        if rt.is_empty()
            || rt.len() > 64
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
        check_str_len("agent.display_name", &a.display_name, MAX_IMPORT_SHORT_STR)?;
        check_str_len("agent.role_hint", &a.role_hint, MAX_IMPORT_SHORT_STR)?;
    }

    let mut seen_tasks = HashSet::new();
    for t in &bundle.tasks {
        let tid = t.id.trim();
        let sprint = if t.sprint.trim().is_empty() {
            "s1"
        } else {
            t.sprint.trim()
        };
        if tid.is_empty() || tid.len() > 128 {
            return Err(ProjectImportError::InvalidData("invalid task id".into()));
        }
        check_str_len("task.id", tid, 128)?;
        check_str_len("task.sprint", sprint, 128)?;
        if !seen_tasks.insert((sprint.to_string(), tid.to_string())) {
            return Err(ProjectImportError::InvalidData(format!(
                "duplicate task '{tid}' in sprint '{sprint}'"
            )));
        }
        check_str_len("task.owner", &t.owner, 256)?;
        check_str_len("task.branch", &t.branch, 256)?;
        check_str_len("task.title", &t.title, 1024)?;
        check_str_len("task.status", &t.status, 64)?;
        check_str_len("task.sha", &t.sha, 128)?;
        check_str_len("task.note", &t.note, MAX_IMPORT_TEXT_BYTES)?;
        check_vec_str("task.depends_on", &t.depends_on, MAX_IMPORT_LIST_ITEMS, 128)?;
        check_vec_str("task.scratch_refs", &t.scratch_refs, MAX_IMPORT_LIST_ITEMS, 256)?;
    }

    let mut seen_plans = HashSet::new();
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
        check_str_len("plan.sprint", sprint, 128)?;
        check_str_len("plan.title", &p.title, MAX_IMPORT_SHORT_STR)?;
        check_str_len("plan.content", &p.content, MAX_IMPORT_PLAN_BYTES)?;
        if !seen_plans.insert((sprint.to_string(), p.version)) {
            return Err(ProjectImportError::InvalidData(format!(
                "duplicate plan version {} in sprint '{}'",
                p.version, sprint
            )));
        }
    }

    let mut seen_skills = HashSet::new();
    for s in &bundle.skills {
        let slug = s.slug.trim();
        if slug.is_empty() || slug.len() > 128 || slug.contains('/') || slug.contains("..") {
            return Err(ProjectImportError::InvalidData(format!(
                "invalid skill slug '{}'",
                s.slug
            )));
        }
        if !seen_skills.insert(slug.to_string()) {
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
        check_str_len("skill.title", &s.title, MAX_IMPORT_SHORT_STR)?;
        check_str_len("skill.description", &s.description, 4096)?;
        check_vec_str("skill.target_agents", &s.target_agents, 64, 64)?;
        check_vec_str("skill.file_globs", &s.file_globs, MAX_IMPORT_LIST_ITEMS, 256)?;
        check_str_len("skill.body_md", &s.body_md, MAX_IMPORT_SKILL_BYTES)?;
        check_str_len("skill.source", &s.source, 64)?;
    }

    let mut seen_msg_ids = HashSet::new();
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
        check_str_len("message.sprint", &m.sprint, 128)?;
        check_str_len("message.sender", &m.sender, 256)?;
        check_str_len("message.sender_agent_id", &m.sender_agent_id, 256)?;
        check_str_len("message.recipient", &m.recipient, 256)?;
        check_str_len("message.kind", &m.kind, 64)?;
        check_str_len("message.tag", &m.tag, 128)?;
        if let Some(tid) = &m.task_id {
            check_str_len("message.task_id", tid, 128)?;
        }
        check_str_len("message.text", &m.text, MAX_IMPORT_MESSAGE_BYTES)?;
        check_vec_str("message.attachments", &m.attachments, MAX_IMPORT_LIST_ITEMS, 256)?;
        if let Some(sp) = &m.spilled_handle {
            check_str_len("message.spilled_handle", sp, 256)?;
        }
    }

    if let Some(mem) = &bundle.memory {
        if mem.sessions.len() > MAX_IMPORT_SESSIONS {
            return Err(ProjectImportError::InvalidData(format!(
                "too many memory sessions (max {MAX_IMPORT_SESSIONS})"
            )));
        }
        if mem.prompts.len() > MAX_IMPORT_PROMPTS {
            return Err(ProjectImportError::InvalidData(format!(
                "too many memory prompts (max {MAX_IMPORT_PROMPTS})"
            )));
        }
        if mem.observations.len() > MAX_IMPORT_OBSERVATIONS {
            return Err(ProjectImportError::InvalidData(format!(
                "too many memory observations (max {MAX_IMPORT_OBSERVATIONS})"
            )));
        }
        if mem.summaries.len() > MAX_IMPORT_SUMMARIES {
            return Err(ProjectImportError::InvalidData(format!(
                "too many memory summaries (max {MAX_IMPORT_SUMMARIES})"
            )));
        }

        let mut seen_cs = HashSet::new();
        let mut seen_ms = HashSet::new();
        for s in &mem.sessions {
            if s.content_session_id.trim().is_empty() || s.memory_session_id.trim().is_empty() {
                return Err(ProjectImportError::InvalidData(
                    "memory session is missing content_session_id or memory_session_id".into(),
                ));
            }
            check_str_len("session.content_session_id", &s.content_session_id, 256)?;
            check_str_len("session.memory_session_id", &s.memory_session_id, 256)?;
            if !seen_cs.insert(s.content_session_id.clone()) {
                return Err(ProjectImportError::InvalidData(format!(
                    "duplicate content_session_id '{}'",
                    s.content_session_id
                )));
            }
            if !seen_ms.insert(s.memory_session_id.clone()) {
                return Err(ProjectImportError::InvalidData(format!(
                    "duplicate memory_session_id '{}'",
                    s.memory_session_id
                )));
            }
            check_str_len("session.agent_runtime", &s.agent_runtime, 128)?;
            check_str_len("session.agent_name", &s.agent_name, 256)?;
            check_str_len("session.agent_id", &s.agent_id, 256)?;
            check_str_len("session.computer", &s.computer, 256)?;
            check_str_len("session.device_fp", &s.device_fp, 256)?;
            check_str_len("session.status", &s.status, 64)?;
            if let Some(ip) = &s.initial_prompt {
                check_str_len("session.initial_prompt", ip, MAX_IMPORT_TEXT_BYTES)?;
            }
        }

        for p in &mem.prompts {
            if p.content_session_id.trim().is_empty() {
                return Err(ProjectImportError::InvalidData(
                    "memory prompt missing content_session_id".into(),
                ));
            }
            check_str_len("prompt.content_session_id", &p.content_session_id, 256)?;
            check_str_len("prompt.prompt_text", &p.prompt_text, MAX_IMPORT_TEXT_BYTES)?;
        }

        for o in &mem.observations {
            if o.memory_session_id.trim().is_empty() {
                return Err(ProjectImportError::InvalidData(
                    "memory observation missing memory_session_id".into(),
                ));
            }
            check_str_len("observation.memory_session_id", &o.memory_session_id, 256)?;
            check_str_len("observation.agent_name", &o.agent_name, 256)?;
            check_str_len("observation.type", &o.obs_type, 64)?;
            check_str_len("observation.title", &o.title, 1024)?;
            if let Some(sub) = &o.subtitle {
                check_str_len("observation.subtitle", sub, 1024)?;
            }
            check_vec_str("observation.facts", &o.facts, MAX_IMPORT_LIST_ITEMS, 4096)?;
            check_str_len("observation.narrative", &o.narrative, MAX_IMPORT_TEXT_BYTES)?;
            check_vec_str("observation.concepts", &o.concepts, MAX_IMPORT_LIST_ITEMS, 128)?;
            check_vec_str("observation.files_read", &o.files_read, MAX_IMPORT_LIST_ITEMS, 512)?;
            check_vec_str(
                "observation.files_modified",
                &o.files_modified,
                MAX_IMPORT_LIST_ITEMS,
                512,
            )?;
        }

        let mut seen_sum_ms = HashSet::new();
        for s in &mem.summaries {
            if s.memory_session_id.trim().is_empty() {
                return Err(ProjectImportError::InvalidData(
                    "memory summary missing memory_session_id".into(),
                ));
            }
            check_str_len("summary.memory_session_id", &s.memory_session_id, 256)?;
            if !seen_sum_ms.insert(s.memory_session_id.clone()) {
                return Err(ProjectImportError::InvalidData(format!(
                    "duplicate summary memory_session_id '{}'",
                    s.memory_session_id
                )));
            }
            check_str_len("summary.request", &s.request, MAX_IMPORT_TEXT_BYTES)?;
            check_str_len("summary.investigated", &s.investigated, MAX_IMPORT_TEXT_BYTES)?;
            check_str_len("summary.learned", &s.learned, MAX_IMPORT_TEXT_BYTES)?;
            check_str_len("summary.completed", &s.completed, MAX_IMPORT_TEXT_BYTES)?;
            check_str_len("summary.next_steps", &s.next_steps, MAX_IMPORT_TEXT_BYTES)?;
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
        .map_err(|e| ProjectImportError::BadSchema(format!("malformed JSON: {e}")))?;

    match env.schema.as_deref() {
        Some(PROJECT_EXPORT_SCHEMA) => {}
        Some(other) => {
            return Err(ProjectImportError::BadSchema(format!(
                "unsupported schema '{other}' (expected '{PROJECT_EXPORT_SCHEMA}')"
            )));
        }
        None => {
            return Err(ProjectImportError::BadSchema(format!(
                "missing schema field (expected '{PROJECT_EXPORT_SCHEMA}')"
            )));
        }
    }

    let proj_val = match env.project {
        Some(v) if v.is_object() => v,
        Some(_) => {
            return Err(ProjectImportError::BadSchema(
                "expected 'project' to be an object".into(),
            ));
        }
        None if env.projects.is_some() => {
            return Err(ProjectImportError::BadSchema(
                "this file contains a full Hub export; export a single project from Project Settings instead"
                    .into(),
            ));
        }
        None => {
            return Err(ProjectImportError::BadSchema(
                "missing 'project' object in export file".into(),
            ));
        }
    };

    let bundle: ForeignProjectBundle = serde_json::from_value(proj_val)
        .map_err(|e| ProjectImportError::BadSchema(format!("invalid project structure: {e}")))?;
    validate_bundle(&bundle)?;
    Ok(bundle)
}

fn pick_free_slug(
    tx: &rusqlite::Transaction<'_>,
    explicit: Option<&str>,
    fallback_raw: &str,
) -> std::result::Result<String, ProjectImportError> {
    let exists = |candidate: &str| -> std::result::Result<bool, ProjectImportError> {
        let hit: Option<i64> = tx
            .query_row(
                "SELECT 1 FROM projects WHERE slug = ?1 LIMIT 1",
                params![candidate],
                |r| r.get(0),
            )
            .optional()
            .map_err(anyhow::Error::from)?;
        Ok(hit.is_some())
    };

    if let Some(raw) = explicit.map(str::trim).filter(|s| !s.is_empty()) {
        let normalized = raw.to_ascii_lowercase();
        if !is_valid_project_slug(&normalized) {
            return Err(ProjectImportError::InvalidData(format!(
                "invalid project slug '{raw}' (use lowercase letters, numbers, '-' or '_')"
            )));
        }
        if exists(&normalized)? {
            return Err(ProjectImportError::ProjectExists(normalized));
        }
        return Ok(normalized);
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
    /// Exports every plan of a project including its full `content` body (ordered deterministically).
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

    /// Exports all board messages of a project in ascending ID order (up to `MAX_IMPORT_MESSAGES`).
    pub fn export_project_messages(&self, project: &str) -> Result<Vec<Message>> {
        self.list_messages_filtered(project, None, 0, None, Some("all"), MAX_IMPORT_MESSAGES)
    }

    /// Exports all memory sessions of a project (ordered deterministically).
    pub fn export_project_sessions(&self, project: &str) -> Result<Vec<MemorySession>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT id, content_session_id, memory_session_id, project, agent_runtime, agent_name,
                    agent_id, computer, device_fp, initial_prompt, started_at_epoch,
                    ended_at_epoch, status, prompt_counter
             FROM sessions
             WHERE project = ?1
             ORDER BY started_at_epoch DESC, id ASC
             LIMIT ?2",
        )?;
        let rows = stmt.query_map(params![project, MAX_IMPORT_SESSIONS as i64], |r| {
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

    /// Exports all user prompts of a project (ordered deterministically).
    pub fn export_project_prompts(&self, project: &str) -> Result<Vec<UserPrompt>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT id, content_session_id, project, prompt_number, prompt_text, created_at_epoch
             FROM user_prompts
             WHERE project = ?1
             ORDER BY created_at_epoch DESC, prompt_number ASC, id ASC
             LIMIT ?2",
        )?;
        let rows = stmt.query_map(params![project, MAX_IMPORT_PROMPTS as i64], |r| {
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

    /// Exports all observations of a project (ordered deterministically).
    pub fn export_project_observations(&self, project: &str) -> Result<Vec<Observation>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT id, memory_session_id, project, agent_name, type, title, subtitle, facts,
                    narrative, concepts, files_read, files_modified, prompt_number,
                    discovery_tokens, created_at_epoch
             FROM observations
             WHERE project = ?1
             ORDER BY created_at_epoch DESC, id ASC
             LIMIT ?2",
        )?;
        let rows = stmt.query_map(params![project, MAX_IMPORT_OBSERVATIONS as i64], |r| {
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

    /// Exports all session summaries of a project (ordered deterministically).
    pub fn export_project_summaries(&self, project: &str) -> Result<Vec<SessionSummary>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT id, memory_session_id, project, request, investigated, learned,
                    completed, next_steps, created_at_epoch
             FROM session_summaries
             WHERE project = ?1
             ORDER BY created_at_epoch DESC, id ASC
             LIMIT ?2",
        )?;
        let rows = stmt.query_map(params![project, MAX_IMPORT_SUMMARIES as i64], |r| {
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

    /// Atomically imports a single-project `skein.export.v1` JSON payload into a brand-new project.
    ///
    /// Everything happens inside ONE SQLite `IMMEDIATE` transaction: if any validation or insert
    /// fails, the database is rolled back completely and no project or key is left behind.
    pub fn import_project_bundle(
        &self,
        master_key: &[u8; 32],
        raw_json: &[u8],
        opts: &ProjectImportOptions,
    ) -> std::result::Result<ProjectImportResult, ProjectImportError> {
        let bundle = parse_and_validate_export(raw_json)?;
        let now = Utc::now().to_rfc3339();

        let mut conn = self.conn.lock().unwrap();
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(anyhow::Error::from)?;

        // 1. Pick a guaranteed-free project slug and insert strictly (never into an existing project!).
        let fallback_slug = if !bundle.project.trim().is_empty() {
            bundle.project.as_str()
        } else if let Some(s) = &bundle.settings {
            s.name.as_str()
        } else {
            "imported-project"
        };
        let new_slug = pick_free_slug(&tx, opts.slug.as_deref(), fallback_slug)?;

        let settings_in = bundle.settings.unwrap_or_default();
        let display_name = opts
            .name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .or_else(|| {
                let n = settings_in.name.trim();
                (!n.is_empty()).then(|| n.to_string())
            })
            .unwrap_or_else(|| new_slug.clone());
        check_str_len("name", &display_name, MAX_IMPORT_SHORT_STR)?;

        let default_sprint = if settings_in.default_sprint.trim().is_empty() {
            "s1".to_string()
        } else {
            settings_in.default_sprint.trim().to_string()
        };
        let wire_tier = settings_in.wire_tier.unwrap_or(WireTier::T1);

        tx.execute(
            "INSERT INTO projects (slug, name, default_sprint, wire_tier, repo_fingerprint, created_at)
             VALUES (?1, ?2, ?3, ?4, '', ?5)",
            params![new_slug, display_name, default_sprint, wire_tier.as_str(), now],
        )
        .map_err(anyhow::Error::from)?;

        // 2. Mint a fresh per-project DEK wrapped with THIS Hub's master key so every imported
        //    confidential text is sealed with the NEW project's key inside the same transaction!
        let new_dek = generate_dek();
        let fp = key_fingerprint(&new_dek);
        let wrapped_dek = wrap_dek(master_key, &new_dek)?;
        tx.execute(
            "INSERT INTO project_keys (project, enabled, key_fingerprint, wrapped_dek_b64, created_at, updated_at)
             VALUES (?1, 1, ?2, ?3, ?4, ?4)",
            params![new_slug, fp, wrapped_dek, now],
        )
        .map_err(anyhow::Error::from)?;

        // 3. Insert sanitized project_settings (credentials scrubbed; github_token_ref ALWAYS empty).
        let evolve_mode = if settings_in.skill_evolve_mode.is_empty() {
            "auto"
        } else {
            settings_in.skill_evolve_mode.as_str()
        };
        let git_remote = scrub_git_url(settings_in.git_remote_url.trim());
        let git_branch = if settings_in.git_default_branch.trim().is_empty() {
            "main"
        } else {
            settings_in.git_default_branch.trim()
        };
        let stack_json = serde_json::to_string(&settings_in.detected_stack)
            .map_err(anyhow::Error::from)?;
        let settings_updated_at = if settings_in.updated_at.trim().is_empty() {
            now.as_str()
        } else {
            settings_in.updated_at.trim()
        };
        tx.execute(
            "INSERT INTO project_settings (
                project, description, detected_stack, skill_evolve_mode, sync_agents_md,
                auto_bootstrap_skills, wire_tier, auto_spill, git_remote_url,
                git_default_branch, github_token_ref, updated_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, '', ?11)",
            params![
                new_slug,
                settings_in.description,
                stack_json,
                evolve_mode,
                if settings_in.sync_agents_md { 1 } else { 0 },
                if settings_in.auto_bootstrap_skills { 1 } else { 0 },
                wire_tier.as_str(),
                if settings_in.auto_spill { 1 } else { 0 },
                git_remote,
                git_branch,
                settings_updated_at
            ],
        )
        .map_err(anyhow::Error::from)?;

        let mut counts = ProjectImportCounts::default();

        // 4. Insert passive project_agents roster rows (zero runners started, zero auto-bootstrap!).
        for a in &bundle.agents {
            let rt = a.runtime.trim().to_ascii_lowercase();
            let dname = if a.display_name.trim().is_empty() {
                rt.clone()
            } else {
                a.display_name.clone()
            };
            let tier = a.preferred_tier.unwrap_or(wire_tier);
            let added = if a.added_at.trim().is_empty() {
                now.as_str()
            } else {
                a.added_at.trim()
            };
            tx.execute(
                "INSERT INTO project_agents (project, runtime, display_name, role_hint, enabled, preferred_tier, added_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                params![
                    new_slug,
                    rt,
                    dname,
                    a.role_hint,
                    if a.enabled { 1 } else { 0 },
                    tier.as_str(),
                    added
                ],
            )
            .map_err(anyhow::Error::from)?;
            counts.agents += 1;
        }

        // 5. Insert tasks (scoped by new_slug; depends_on and scratch_refs preserved).
        for t in &bundle.tasks {
            let sprint = if t.sprint.trim().is_empty() {
                default_sprint.as_str()
            } else {
                t.sprint.trim()
            };
            let dep_json = serde_json::to_string(&t.depends_on).map_err(anyhow::Error::from)?;
            let sr_json = serde_json::to_string(&t.scratch_refs).map_err(anyhow::Error::from)?;
            let updated = if t.updated_at.trim().is_empty() {
                now.as_str()
            } else {
                t.updated_at.trim()
            };
            tx.execute(
                "INSERT INTO tasks (
                    project, sprint, id, owner, branch, title, status, sha, note,
                    depends_on, scratch_refs, sort_order, revision, updated_at
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
                params![
                    new_slug,
                    sprint,
                    t.id.trim(),
                    t.owner,
                    t.branch,
                    t.title,
                    t.status,
                    t.sha,
                    t.note,
                    dep_json,
                    sr_json,
                    t.sort_order,
                    t.revision.max(1) as i64,
                    updated
                ],
            )
            .map_err(anyhow::Error::from)?;
            counts.tasks += 1;
        }

        // 6. Insert plans with NEW IDs and rebuilt plan_sections (plan_sections.plan_id follows!).
        for p in &bundle.plans {
            let new_plan_id = format!("plan_{}", Uuid::new_v4().simple());
            let sprint = if p.sprint.trim().is_empty() {
                default_sprint.as_str()
            } else {
                p.sprint.trim()
            };
            let fmt = p.format.to_ascii_lowercase();
            let sha = sha256_hex(p.content.as_bytes());
            let bytes = p.content.len() as i64;
            let created = if p.created_at.trim().is_empty() {
                now.as_str()
            } else {
                p.created_at.trim()
            };
            tx.execute(
                "INSERT INTO plans (id, project, sprint, version, title, format, sha256, bytes, content, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
                params![
                    new_plan_id,
                    new_slug,
                    sprint,
                    p.version,
                    p.title,
                    fmt,
                    sha,
                    bytes,
                    p.content,
                    created
                ],
            )
            .map_err(anyhow::Error::from)?;

            let sections = if fmt == "md" {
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
            for (idx, sec) in sections.iter().enumerate() {
                tx.execute(
                    "INSERT OR REPLACE INTO plan_sections (plan_id, idx, slug, level, heading, est_tokens, content)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                    params![
                        new_plan_id,
                        idx as i64,
                        sec.slug,
                        sec.level as i64,
                        sec.heading,
                        sec.est_tokens as i64,
                        sec.content.as_deref().unwrap_or("")
                    ],
                )
                .map_err(anyhow::Error::from)?;
            }
            counts.plans += 1;
        }

        // 7. Insert skills with NEW IDs and matching initial skill_revisions (skill_revisions.skill_id follows!).
        for s in &bundle.skills {
            let new_skill_id = format!("sk_{}", Uuid::new_v4().simple());
            let ta = if s.target_agents.is_empty() {
                vec!["*".to_string()]
            } else {
                s.target_agents.clone()
            };
            let ta_json = serde_json::to_string(&ta).map_err(anyhow::Error::from)?;
            let gl_json = serde_json::to_string(&s.file_globs).map_err(anyhow::Error::from)?;
            let created = if s.created_at.trim().is_empty() {
                now.as_str()
            } else {
                s.created_at.trim()
            };
            let updated = if s.updated_at.trim().is_empty() {
                created
            } else {
                s.updated_at.trim()
            };
            let ver = s.version.max(1);
            tx.execute(
                "INSERT INTO project_skills (
                    id, project, slug, title, description, target_agents, trigger_mode,
                    file_globs, body_md, version, source, pinned, status, created_at, updated_at
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)",
                params![
                    new_skill_id,
                    new_slug,
                    s.slug.trim(),
                    s.title,
                    s.description,
                    ta_json,
                    s.trigger_mode,
                    gl_json,
                    s.body_md,
                    ver,
                    s.source,
                    if s.pinned { 1 } else { 0 },
                    s.status,
                    created,
                    updated
                ],
            )
            .map_err(anyhow::Error::from)?;
            tx.execute(
                "INSERT INTO skill_revisions (skill_id, project, version, body_md, description, change_reason, author, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, 'imported', 'import', ?6)",
                params![new_skill_id, new_slug, ver, s.body_md, s.description, updated],
            )
            .map_err(anyhow::Error::from)?;
            counts.skills += 1;
        }

        // 8. Insert messages in original ID order, sealing `text` with `&new_dek`, and remapping `reply_to`!
        let mut msg_order: Vec<usize> = (0..bundle.messages.len()).collect();
        msg_order.sort_by_key(|&i| (bundle.messages[i].id.unwrap_or(i64::MAX), i));

        let mut msg_id_map: HashMap<i64, i64> = HashMap::with_capacity(bundle.messages.len());
        let mut pending_replies: Vec<(i64, i64)> = Vec::new();

        for idx in msg_order {
            let m = &bundle.messages[idx];
            let sprint = if m.sprint.trim().is_empty() {
                default_sprint.as_str()
            } else {
                m.sprint.trim()
            };
            let tier = m.tier.unwrap_or(wire_tier);
            let sealed_text = seal_imported_text(&new_dek, &m.text)?;
            let att_json = serde_json::to_string(&m.attachments).map_err(anyhow::Error::from)?;
            let created = if m.created_at.trim().is_empty() {
                now.as_str()
            } else {
                m.created_at.trim()
            };
            let said = sanitize_imported_sender_agent_id(&m.sender_agent_id);

            tx.execute(
                "INSERT INTO messages (
                    project, sprint, sender, sender_agent_id, sender_type, recipient, kind, tag,
                    task_id, tier, text, audience, attachments_json, wake_id, conversation_id,
                    spilled_handle, tokens_actual, tokens_saved, reply_to, request_id, created_at
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, NULL, NULL, ?14, ?15, ?16, NULL, NULL, ?17)",
                params![
                    new_slug,
                    sprint,
                    m.sender,
                    said,
                    m.sender_type,
                    m.recipient,
                    m.kind,
                    m.tag,
                    m.task_id,
                    tier.as_str(),
                    sealed_text,
                    m.audience,
                    att_json,
                    m.spilled_handle,
                    m.tokens_actual as i64,
                    m.tokens_saved as i64,
                    created
                ],
            )
            .map_err(anyhow::Error::from)?;
            let new_msg_id = tx.last_insert_rowid();
            if let Some(old_id) = m.id {
                msg_id_map.insert(old_id, new_msg_id);
            }
            if let Some(old_reply) = m.reply_to {
                pending_replies.push((new_msg_id, old_reply));
            }
            counts.messages += 1;
        }
        // Second pass inside the same transaction so both backward and forward reply_to refs follow!
        for (new_msg_id, old_reply) in pending_replies {
            if let Some(&new_reply) = msg_id_map.get(&old_reply) {
                tx.execute(
                    "UPDATE messages SET reply_to = ?1 WHERE id = ?2",
                    params![new_reply, new_msg_id],
                )
                .map_err(anyhow::Error::from)?;
            }
        }

        // 9. Insert memory (sessions, prompts, observations, summaries) with brand-new session IDs
        //    and all confidential fields sealed with `&new_dek`!
        if let Some(mem) = &bundle.memory {
            let mut content_sid_map: HashMap<String, String> = HashMap::new();
            let mut memory_sid_map: HashMap<String, String> = HashMap::new();

            let mut remap_content_sid = |old: &str| -> String {
                content_sid_map
                    .entry(old.to_string())
                    .or_insert_with(|| format!("imp-cs-{}", Uuid::new_v4().simple()))
                    .clone()
            };
            let mut remap_memory_sid = |old: &str| -> String {
                memory_sid_map
                    .entry(old.to_string())
                    .or_insert_with(|| format!("imp-ms-{}", Uuid::new_v4().simple()))
                    .clone()
            };

            for s in &mem.sessions {
                let new_cs = remap_content_sid(&s.content_session_id);
                let new_ms = remap_memory_sid(&s.memory_session_id);
                let sealed_initial = match &s.initial_prompt {
                    Some(ip) => Some(seal_imported_text(&new_dek, ip)?),
                    None => None,
                };
                tx.execute(
                    "INSERT INTO sessions (
                        content_session_id, memory_session_id, project, agent_runtime, agent_name,
                        agent_id, computer, device_fp, initial_prompt, started_at_epoch,
                        ended_at_epoch, status, prompt_counter
                     ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
                    params![
                        new_cs,
                        new_ms,
                        new_slug,
                        s.agent_runtime,
                        s.agent_name,
                        s.agent_id,
                        s.computer,
                        s.device_fp,
                        sealed_initial,
                        s.started_at_epoch,
                        s.ended_at_epoch,
                        s.status,
                        s.prompt_counter
                    ],
                )
                .map_err(anyhow::Error::from)?;
                counts.sessions += 1;
            }

            for p in &mem.prompts {
                let new_cs = remap_content_sid(&p.content_session_id);
                let sealed_prompt = seal_imported_text(&new_dek, &p.prompt_text)?;
                tx.execute(
                    "INSERT INTO user_prompts (content_session_id, project, prompt_number, prompt_text, created_at_epoch)
                     VALUES (?1, ?2, ?3, ?4, ?5)",
                    params![
                        new_cs,
                        new_slug,
                        p.prompt_number,
                        sealed_prompt,
                        p.created_at_epoch
                    ],
                )
                .map_err(anyhow::Error::from)?;
                counts.prompts += 1;
            }

            for o in &mem.observations {
                let new_ms = remap_memory_sid(&o.memory_session_id);
                let facts_json = serde_json::to_string(&o.facts).map_err(anyhow::Error::from)?;
                let concepts_json =
                    serde_json::to_string(&o.concepts).map_err(anyhow::Error::from)?;
                let fr_json = serde_json::to_string(&o.files_read).map_err(anyhow::Error::from)?;
                let fm_json =
                    serde_json::to_string(&o.files_modified).map_err(anyhow::Error::from)?;
                let sealed_narrative = seal_imported_text(&new_dek, &o.narrative)?;
                tx.execute(
                    "INSERT INTO observations (
                        memory_session_id, project, agent_name, type, title, subtitle, facts,
                        narrative, concepts, files_read, files_modified, prompt_number,
                        discovery_tokens, created_at_epoch
                     ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
                    params![
                        new_ms,
                        new_slug,
                        o.agent_name,
                        o.obs_type,
                        o.title,
                        o.subtitle,
                        facts_json,
                        sealed_narrative,
                        concepts_json,
                        fr_json,
                        fm_json,
                        o.prompt_number,
                        o.discovery_tokens as i64,
                        o.created_at_epoch
                    ],
                )
                .map_err(anyhow::Error::from)?;
                counts.observations += 1;
            }

            for s in &mem.summaries {
                let new_ms = remap_memory_sid(&s.memory_session_id);
                let req = seal_imported_text(&new_dek, &s.request)?;
                let inv = seal_imported_text(&new_dek, &s.investigated)?;
                let lrn = seal_imported_text(&new_dek, &s.learned)?;
                let cmp = seal_imported_text(&new_dek, &s.completed)?;
                let nxt = seal_imported_text(&new_dek, &s.next_steps)?;
                tx.execute(
                    "INSERT INTO session_summaries (
                        memory_session_id, project, request, investigated, learned,
                        completed, next_steps, created_at_epoch
                     ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                    params![
                        new_ms,
                        new_slug,
                        req,
                        inv,
                        lrn,
                        cmp,
                        nxt,
                        s.created_at_epoch
                    ],
                )
                .map_err(anyhow::Error::from)?;
                counts.summaries += 1;
            }
        }

        let project = Project {
            slug: new_slug,
            name: display_name,
            default_sprint,
            wire_tier,
            repo_fingerprint: String::new(),
            created_at: now,
        };

        tx.commit().map_err(anyhow::Error::from)?;
        Ok(ProjectImportResult { project, counts })
    }
}
