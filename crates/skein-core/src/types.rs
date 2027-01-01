use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

use crate::config::{SecurityMode, WireTier};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HubInfo {
    pub app: String,
    pub tagline: String,
    pub version: String,
    pub nats_url: String,
    pub security_mode: SecurityMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub security_warning: Option<String>,
    pub wire_tier: WireTier,
    pub auto_spill: bool,
    pub scratch_max_bytes: u64,
    pub scratch_max_file_bytes: u64,
    pub scratch_used_bytes: u64,
    pub byom_provider: String,
    pub byom_model: String,
    #[serde(default = "default_conv_idle_hours_type")]
    pub conversation_idle_hours: u32,
}

fn default_conv_idle_hours_type() -> u32 {
    8
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Project {
    pub slug: String,
    pub name: String,
    pub default_sprint: String,
    pub wire_tier: WireTier,
    pub repo_fingerprint: String,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreateProjectRequest {
    pub slug: String,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub default_sprint: Option<String>,
    #[serde(default)]
    pub wire_tier: Option<WireTier>,
    #[serde(default)]
    pub repo_fingerprint: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub agents: Option<Vec<String>>,
    #[serde(default)]
    pub git_remote_url: Option<String>,
    #[serde(default)]
    pub git_default_branch: Option<String>,
    #[serde(default)]
    pub detected_stack: Option<Vec<String>>,
    #[serde(default)]
    pub auto_bootstrap_skills: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Message {
    pub id: i64,
    pub project: String,
    pub sprint: String,
    pub sender: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sender_agent_id: Option<String>,
    /// The account of the person who wrote it. Set by the Hub from the sign-in, never by the client.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user_id: Option<String>,
    pub sender_type: String, // agent | human | guest | system
    pub recipient: String,
    pub kind: String,        // question | reply | handoff | system
    pub tag: String,
    pub task_id: Option<String>,
    pub tier: WireTier,
    pub text: String,
    #[serde(default = "default_chat_audience")]
    pub audience: String, // chat | internal
    #[serde(default)]
    pub attachments: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wake_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conversation_id: Option<String>,
    pub spilled_handle: Option<String>,
    pub tokens_actual: u64,
    pub tokens_saved: u64,
    pub reply_to: Option<i64>,
    pub request_id: Option<String>,
    pub created_at: String,
    /// For the agent that reads it: whether its own person is behind this message, and whether it may work for the
    /// one who is. The Hub writes it with the answer, see `lend.rs`.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub whose: String,
    /// How an agent made it, as far as the Hub knew when it arrived. Missing on what people wrote.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub made: Option<Made>,
}

fn default_chat_audience() -> String {
    "chat".to_string()
}

fn default_file_kind() -> String {
    "file".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MessageIndexItem {
    pub id: i64,
    pub sender: String,
    pub recipient: String,
    pub tag: String,
    pub task_id: Option<String>,
    pub preview: String,
    pub est_tokens: u64,
    pub created_at: String,
    /// As in `Message`.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub whose: String,
}

/// What the Hub knows about how an agent made a message or a file. Every part is left out when nobody knows it.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Made {
    /// The model, as its program names it.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub model: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub effort: String,
    /// A helper inside the agent wrote it, and this is its kind.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub helper: String,
}

impl Made {
    pub fn is_empty(&self) -> bool {
        self == &Made::default()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PostMessageRequest {
    #[serde(default = "default_sprint")]
    pub sprint: String,
    pub sender: String,
    #[serde(default)]
    pub sender_agent_id: Option<String>,
    #[serde(default = "default_sender_type")]
    pub sender_type: String,
    #[serde(default = "default_recipient")]
    pub recipient: String,
    #[serde(default = "default_kind")]
    pub kind: String,
    #[serde(default)]
    pub tag: String,
    #[serde(default)]
    pub task_id: Option<String>,
    #[serde(default)]
    pub tier: Option<WireTier>,
    pub text: String,
    /// A helper inside the agent wrote it, and this is its kind. Only a mark for people: it gives no rights.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub helper: Option<String>,
    #[serde(default)]
    pub attachments: Vec<String>,
    #[serde(default)]
    pub wake_id: Option<String>,
    #[serde(default)]
    pub reply_to: Option<i64>,
    #[serde(default)]
    pub request_id: Option<String>,
}

fn default_sprint() -> String {
    "s1".to_string()
}
fn default_sender_type() -> String {
    "agent".to_string()
}
fn default_recipient() -> String {
    "All".to_string()
}
fn default_kind() -> String {
    "handoff".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PostMessageResponse {
    pub message: Message,
    pub spilled_handle: Option<String>,
    pub tokens_actual: u64,
    pub tokens_saved: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskStatus {
    #[default]
    Pending,
    InProgress,
    Done,
    Blocked,
}

impl TaskStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::InProgress => "in_progress",
            Self::Done => "done",
            Self::Blocked => "blocked",
        }
    }

    pub fn parse_str(s: &str) -> anyhow::Result<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "pending" => Ok(Self::Pending),
            "in_progress" | "in-progress" | "active" => Ok(Self::InProgress),
            "done" | "complete" | "completed" => Ok(Self::Done),
            "blocked" => Ok(Self::Blocked),
            other => anyhow::bail!("invalid task status '{other}'"),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Task {
    pub id: String,
    pub project: String,
    pub sprint: String,
    pub owner: String,
    pub branch: String,
    pub title: String,
    pub status: TaskStatus,
    pub sha: String,
    pub note: String,
    pub depends_on: Vec<String>,
    pub scratch_refs: Vec<String>,
    pub sort_order: i64,
    pub revision: u64,
    pub updated_at: String,
    /// The helper inside the owner's agent that wrote it last. Empty when the agent did it itself.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub helper: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpsertTaskRequest {
    pub id: String,
    #[serde(default = "default_sprint")]
    pub sprint: String,
    pub owner: String,
    #[serde(default)]
    pub branch: String,
    pub title: String,
    #[serde(default)]
    pub status: TaskStatus,
    #[serde(default)]
    pub sha: String,
    #[serde(default)]
    pub note: String,
    #[serde(default)]
    pub depends_on: Vec<String>,
    #[serde(default)]
    pub scratch_refs: Vec<String>,
    #[serde(default)]
    pub sort_order: i64,
    /// See `Task::helper`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub helper: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct UpdateTaskRequest {
    /// See `Task::helper`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub helper: Option<String>,
    #[serde(default)]
    pub sprint: Option<String>,
    #[serde(default)]
    pub owner: Option<String>,
    #[serde(default)]
    pub branch: Option<String>,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub status: Option<TaskStatus>,
    #[serde(default)]
    pub sha: Option<String>,
    #[serde(default)]
    pub note: Option<String>,
    #[serde(default)]
    pub depends_on: Option<Vec<String>>,
    #[serde(default)]
    pub scratch_refs: Option<Vec<String>>,
    #[serde(default)]
    pub sort_order: Option<i64>,
    #[serde(default)]
    pub expected_revision: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PresenceEntry {
    pub agent_id: String,
    #[serde(default)]
    pub display_name: String,
    pub project: String,
    pub status: String, // awake | active | busy | idle | paused_quota | offline
    pub model: String,
    pub runtime: String,
    #[serde(default)]
    pub computer: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    pub current_task: Option<String>,
    pub wire_tier: WireTier,
    pub device_fp: String,
    pub last_seen_epoch: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HeartbeatRequest {
    pub agent_id: String,
    #[serde(default)]
    pub display_name: Option<String>,
    #[serde(default = "default_active_status")]
    pub status: String,
    #[serde(default)]
    pub model: String,
    #[serde(default)]
    pub runtime: String,
    #[serde(default)]
    pub computer: Option<String>,
    #[serde(default)]
    pub session_id: Option<String>,
    #[serde(default)]
    pub current_task: Option<String>,
    #[serde(default)]
    pub wire_tier: WireTier,
}

fn default_active_status() -> String {
    "active".to_string()
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SavingsBuckets {
    pub wire_compression: u64,
    pub snapshot_sync: u64,
    pub byom_memory_offload: u64,
    pub scratch_offload: u64,
}

impl SavingsBuckets {
    pub fn total_saved(&self) -> u64 {
        self.wire_compression
            + self.snapshot_sync
            + self.byom_memory_offload
            + self.scratch_offload
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AgentMetrics {
    pub tokens_actual: u64,
    pub tokens_saved: u64,
    pub messages: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SavingsMetrics {
    pub connected: bool,
    pub transport: String,
    pub project: String,
    pub tokens_actual: u64,
    pub tokens_baseline: u64,
    pub tokens_saved: u64,
    pub saved_pct: f64,
    pub estimated_usd_saved: f64,
    pub buckets: SavingsBuckets,
    pub polls_avoided: u64,
    pub byom_provider: String,
    pub byom_model: String,
    pub primary_quota_mem_tokens: u64,
    pub scratch_used_bytes: u64,
    pub scratch_max_bytes: u64,
    pub tasks_done: usize,
    pub tasks_total: usize,
    pub by_agent: BTreeMap<String, AgentMetrics>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SyncSnapshot {
    pub project: String,
    pub sprint: String,
    pub tasks: Vec<Task>,
    pub presence: Vec<PresenceEntry>,
    pub unread_index: Vec<MessageIndexItem>,
    pub cursor: i64,
    pub tokens_actual: u64,
    pub tokens_saved: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScratchObject {
    pub handle: String,
    pub project: String,
    pub filename: String,
    pub sha256: String,
    pub raw_bytes: u64,
    pub stored_bytes: u64,
    pub task_id: Option<String>,
    pub uploader: String,
    #[serde(default = "default_file_kind")]
    pub kind: String, // file | overflow
    pub pinned: bool,
    pub ttl_secs: u64,
    pub expires_at_epoch: i64,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScratchConfigResponse {
    pub max_bytes: u64,
    pub min_bytes: u64,
    pub used_bytes: u64,
    pub default_ttl_secs: u64,
    pub object_count: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScratchResizeRequest {
    #[serde(default)]
    pub max_bytes: Option<u64>,
    #[serde(default)]
    pub max_size: Option<String>,
    #[serde(default)]
    pub default_ttl_secs: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlanMeta {
    pub id: String,
    pub project: String,
    pub sprint: String,
    pub version: i64,
    pub title: String,
    pub format: String, // md | html
    pub sha256: String,
    pub bytes: u64,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlanSection {
    pub slug: String,
    pub level: u8,
    pub heading: String,
    pub est_tokens: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub content: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UploadPlanRequest {
    #[serde(default = "default_sprint")]
    pub sprint: String,
    pub title: String,
    #[serde(default = "default_plan_format")]
    pub format: String,
    pub content: String,
}

fn default_plan_format() -> String {
    "md".to_string()
}

// --- Exact 4-table claude-mem-faithful models ---

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MemorySession {
    pub id: i64,
    pub content_session_id: String,
    pub memory_session_id: String,
    pub project: String,
    pub agent_runtime: String,
    pub agent_name: String,
    #[serde(default)]
    pub agent_id: String,
    #[serde(default)]
    pub computer: String,
    pub device_fp: String,
    pub initial_prompt: Option<String>,
    pub started_at_epoch: i64,
    pub ended_at_epoch: Option<i64>,
    pub status: String,
    pub prompt_counter: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UserPrompt {
    pub id: i64,
    pub content_session_id: String,
    pub project: String,
    pub prompt_number: i64,
    pub prompt_text: String,
    pub created_at_epoch: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Observation {
    pub id: i64,
    pub memory_session_id: String,
    pub project: String,
    pub agent_name: String,
    #[serde(rename = "type")]
    pub obs_type: String,
    pub title: String,
    pub subtitle: Option<String>,
    pub facts: Vec<String>,
    pub narrative: String,
    pub concepts: Vec<String>,
    pub files_read: Vec<String>,
    pub files_modified: Vec<String>,
    pub prompt_number: Option<i64>,
    pub discovery_tokens: u64,
    pub created_at_epoch: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionSummary {
    pub id: i64,
    pub memory_session_id: String,
    pub project: String,
    pub request: String,
    pub investigated: String,
    pub learned: String,
    pub completed: String,
    pub next_steps: String,
    pub created_at_epoch: i64,
}

/// Begins the last session in what a woken agent is told, so that its worker knows that it is there.
pub const LAST_SESSION: &str = "Latest summary from the project's memory";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HookEventPayload {
    pub session_id: String,
    /// The same event keeps its id when it is sent again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub event_id: Option<String>,
    #[serde(default)]
    pub agent_id: Option<String>,
    #[serde(default = "default_agent")]
    pub agent_name: String,
    #[serde(default = "default_runtime")]
    pub agent_runtime: String,
    #[serde(default)]
    pub computer: Option<String>,
    #[serde(default)]
    pub device_fp: String,
    /// For whom a worker started this agent. `host` in the owner's own terminal, nothing from workers before 3.0.2.
    #[serde(default)]
    pub asked_by: Option<String>,
    #[serde(default)]
    pub prompt_text: Option<String>,
    /// At the start of a session: the worker already gave it the summary of the last one, with its first message.
    #[serde(default)]
    pub has_last_session: bool,
    /// What the agent said at the end of its turn. The reasons for a decision are often only here.
    #[serde(default)]
    pub last_assistant_message: Option<String>,
    #[serde(default)]
    pub tool_name: Option<String>,
    /// Set when the event comes from a helper inside the agent: its kind, as the program names it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub helper: Option<String>,
    /// The model and the effort of the session, where the program says them with its hooks.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    #[serde(default)]
    pub tool_input: Option<serde_json::Value>,
    #[serde(default)]
    pub tool_output: Option<String>,
    #[serde(default)]
    pub is_error: bool,
    #[serde(default)]
    pub files_read: Vec<String>,
    #[serde(default)]
    pub files_modified: Vec<String>,
    #[serde(default)]
    pub repo_path: Option<String>,
    /// Only for `listen`: how long the Hub may hold the call while nothing arrives.
    #[serde(default)]
    pub wait_secs: u64,
}

fn default_agent() -> String {
    "agent".to_string()
}
fn default_runtime() -> String {
    "claude-code".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MemorySearchItem {
    pub id: i64,
    /// The session it was written in.
    #[serde(default)]
    pub session_id: String,
    pub kind: String, // observation | prompt | summary
    #[serde(rename = "type")]
    pub obs_type: String,
    pub title: String,
    pub agent_name: String,
    pub est_tokens: u64,
    pub created_at_epoch: i64,
}

/// Who wrote something into the memory, and where. It comes from the session, so what was saved before this existed has
/// it too. An empty field means that the Hub does not know.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Origin {
    pub agent: String,
    pub computer: String,
    pub person: String,
    /// `recorded` by the hooks, `saved` by the agent itself, or `imported`.
    pub how: String,
    /// The kinds of helpers that worked inside the agent in this session, such as `explorer`. Empty when it worked alone.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub helper: String,
}

impl std::fmt::Display for Origin {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.agent)?;
        if !self.helper.is_empty() {
            write!(f, " (helper: {})", self.helper)?;
        }
        match (&*self.computer, &*self.how) {
            ("", "saved") => write!(f, " in an app")?,
            ("", _) => {}
            (computer, _) => write!(f, " on {computer}")?,
        }
        if self.person.is_empty() { Ok(()) } else { write!(f, ", for {}", self.person) }
    }
}

/// What a memory session is called that `mem_save` made. No program can go on with one, it only holds notes.
pub const SAVED_SESSION: &str = "mcp-";

/// Narrows a memory search. An empty field narrows nothing.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct MemoryFilter {
    /// One kind or several with commas: `bugfix,decision`. Also `summary` and `prompt`.
    #[serde(default, rename = "type")]
    pub types: String,
    /// Part of the path of a file that was read or changed.
    #[serde(default)]
    pub file: String,
    /// First and last day, like 2026-12-29, in UTC.
    #[serde(default)]
    pub since: String,
    #[serde(default)]
    pub until: String,
    /// Only what was written in these sessions. The Hub fills it in.
    #[serde(skip)]
    pub sessions: Option<Vec<String>>,
}

impl MemoryFilter {
    /// First and last second of the time span.
    pub fn span(&self) -> anyhow::Result<(i64, i64)> {
        let day = |text: &str, open: i64, extra: i64| match text.trim() {
            "" => Ok(open),
            t => chrono::NaiveDate::parse_from_str(t, "%Y-%m-%d")
                .map(|d| d.and_time(chrono::NaiveTime::MIN).and_utc().timestamp() + extra)
                .map_err(|_| anyhow::anyhow!("`{t}` is not a day like 2026-12-29")),
        };
        Ok((day(&self.since, i64::MIN, 0)?, day(&self.until, i64::MAX, 86_399)?))
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct MemoryFetchRequest {
    #[serde(default)]
    pub observation_ids: Vec<i64>,
    #[serde(default)]
    pub summary_ids: Vec<i64>,
    #[serde(default)]
    pub prompt_ids: Vec<i64>,
}

// --- Phase-5 Security, Device Allowlist & Audit ---

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DeviceStatus {
    Pending,
    Approved,
    Revoked,
}

impl DeviceStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Approved => "approved",
            Self::Revoked => "revoked",
        }
    }

    pub fn parse_str(s: &str) -> Self {
        match s {
            "approved" => Self::Approved,
            "revoked" => Self::Revoked,
            _ => Self::Pending,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeviceRecord {
    pub id: String,
    pub device_name: String,
    pub agent_runtime: String,
    pub device_fp: String,
    pub public_nkey: String,
    pub api_key_prefix: String,
    pub status: DeviceStatus,
    pub projects: Vec<String>,
    pub wire_tier: WireTier,
    pub allow_t3: bool,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EnrollRequest {
    pub device_name: String,
    #[serde(default = "default_runtime")]
    pub agent_runtime: String,
    pub device_fp: String,
    #[serde(default)]
    pub public_nkey: String,
    #[serde(default)]
    pub runner_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ApproveDeviceRequest {
    #[serde(default = "default_all_projects")]
    pub projects: Vec<String>,
    #[serde(default)]
    pub wire_tier: WireTier,
    #[serde(default)]
    pub allow_t3: bool,
}

fn default_all_projects() -> Vec<String> {
    vec!["*".to_string()]
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AuditEvent {
    pub id: i64,
    pub timestamp_utc: String,
    pub user_id: String,
    pub agent_name: String,
    pub agent_runtime: String,
    pub device_fp: String,
    pub key_fp: String,
    pub source_ip: String,
    pub transport: String,
    pub action: String,
    pub project: String,
    pub payload_sha256: String,
    pub bytes: u64,
    pub tokens: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IdentityContext {
    pub user_id: String,
    pub device_id: Option<String>,
    pub device_fp: String,
    pub key_fp: String,
    pub agent_runtime: String,
    pub allowed_projects: Vec<String>,
    pub max_tier: WireTier,
    pub allow_t3: bool,
    pub is_admin: bool,
}

impl IdentityContext {
    pub fn open_dev() -> Self {
        Self {
            user_id: "local".to_string(),
            device_id: None,
            device_fp: "local-open".to_string(),
            key_fp: "open".to_string(),
            agent_runtime: "unknown".to_string(),
            allowed_projects: vec!["*".to_string()],
            max_tier: WireTier::T3,
            allow_t3: true,
            is_admin: true,
        }
    }

    /// Whether this is no key for some projects only.
    pub fn opens_everything(&self) -> bool {
        self.is_admin || self.allowed_projects.iter().any(|p| p == "*")
    }

    pub fn can_access_project(&self, project: &str) -> bool {
        self.is_admin
            || self
                .allowed_projects
                .iter()
                .any(|p| p == "*" || p.eq_ignore_ascii_case(project))
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WsEvent {
    #[serde(rename = "type")]
    pub event_type: String,
    pub project: String,
    pub data: serde_json::Value,
}

// =========================================================================
// v2.0.0 Domain Types: Auto-Skills, Handshake, Visual Git, Runner Wake, Overview & Settings
// =========================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentConversationSummary {
    pub id: String,
    pub state: String, // working | ready | saved
    pub last_activity_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ends_at: Option<String>,
    #[serde(default)]
    pub running: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentConversationRecord {
    pub id: String,
    pub project: String,
    pub agent_id: String,
    pub owner_key: String, // "host" | "guest:<invite_id>"
    pub runtime: String,
    pub runner_id: String,
    pub tool_session_id: String,
    pub state: String, // working | ready | saved | ended
    pub running: Vec<String>,
    pub started_at: String,
    pub last_activity_at: String,
    pub last_activity_epoch: i64,
    pub ends_at: Option<String>,
    pub ended_at: Option<String>,
    pub end_reason: String,
}

impl AgentConversationRecord {
    pub fn to_summary(&self) -> AgentConversationSummary {
        AgentConversationSummary {
            id: self.id.clone(),
            state: self.state.clone(),
            last_activity_at: self.last_activity_at.clone(),
            ends_at: self.ends_at.clone(),
            running: self.running.clone(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProjectAgent {
    pub project: String,
    #[serde(default)]
    pub agent_id: String,
    pub runtime: String, // claude | gemini | codex | opencode | cursor | windsurf
    pub display_name: String,
    #[serde(default)]
    pub computer: String,
    #[serde(default = "default_true_v2")]
    pub configured: bool,
    #[serde(default = "default_offline_status")]
    pub state: String, // awake | wakeable | offline
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_seen_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runner_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conversation: Option<AgentConversationSummary>,
    pub role_hint: String,
    pub enabled: bool,
    pub preferred_tier: WireTier,
    #[serde(default = "default_offline_status")]
    pub presence_status: String,
    #[serde(default)]
    pub runner_online: bool,
    /// Its computer checks in, but has to be connected again before a message starts anything there.
    #[serde(default)]
    pub connect_again: bool,
    /// Its computer is there and has the program, but its owner has not turned it on for messages in this project.
    #[serde(default)]
    pub turned_off: bool,
    /// It waits for messages right now: a message is read within seconds. For an app with only a link this is all the
    /// Hub knows about it, and without it nobody is listening.
    #[serde(default)]
    pub listening: bool,
    /// Nobody turned it on or off yet: its owner is asked once.
    #[serde(default)]
    pub undecided: bool,
    /// The model and the effort it runs with, as its program said it. Left out when nobody knows.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub model: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub effort: String,
    /// What it does right now: `working`, `idle` or `needs_ok` (it asked its person for an OK). Missing when Skein
    /// does not know, which is the normal case for an app with only a link that did not call in the last minute.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub activity: Option<String>,
    /// It runs on a computer of the person who asks, so they can turn it on and off.
    #[serde(default)]
    pub mine: bool,
    pub added_at: String,
}

fn default_offline_status() -> String {
    "offline".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProjectAgentInput {
    pub runtime: String,
    #[serde(default)]
    pub display_name: Option<String>,
    #[serde(default)]
    pub role_hint: Option<String>,
    #[serde(default = "default_true_v2")]
    pub enabled: bool,
    #[serde(default)]
    pub preferred_tier: Option<WireTier>,
}

fn default_true_v2() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReplaceProjectAgentsRequest {
    pub agents: Vec<ProjectAgentInput>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProjectSkill {
    pub id: String,
    pub project: String,
    pub slug: String,
    pub title: String,
    pub description: String,
    pub target_agents: Vec<String>,
    pub trigger_mode: String, // always_on | on_demand | file_glob
    pub file_globs: Vec<String>,
    pub body_md: String,
    pub version: i64,
    pub source: String, // auto_bootstrap | auto_evolved | user_edited | agent_proposed
    pub pinned: bool,
    pub status: String, // active | proposed | archived
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreateSkillRequest {
    #[serde(default)]
    pub slug: Option<String>,
    pub title: String,
    pub description: String,
    #[serde(default = "default_all_targets")]
    pub target_agents: Vec<String>,
    #[serde(default = "default_trigger_mode")]
    pub trigger_mode: String,
    #[serde(default)]
    pub file_globs: Vec<String>,
    pub body_md: String,
    #[serde(default)]
    pub source: Option<String>,
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub author: Option<String>,
    #[serde(default)]
    pub change_reason: Option<String>,
}

fn default_all_targets() -> Vec<String> {
    vec!["*".to_string()]
}
fn default_trigger_mode() -> String {
    "on_demand".to_string()
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct UpdateSkillRequest {
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub target_agents: Option<Vec<String>>,
    #[serde(default)]
    pub trigger_mode: Option<String>,
    #[serde(default)]
    pub file_globs: Option<Vec<String>>,
    #[serde(default)]
    pub body_md: Option<String>,
    #[serde(default)]
    pub pinned: Option<bool>,
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub change_reason: Option<String>,
    #[serde(default)]
    pub author: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SkillRevision {
    pub id: i64,
    pub skill_id: String,
    pub project: String,
    pub version: i64,
    pub body_md: String,
    pub description: String,
    pub change_reason: String,
    pub author: String,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RevertSkillRequest {
    pub version: i64,
    #[serde(default)]
    pub author: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct BootstrapSkillsRequest {
    #[serde(default)]
    pub detected_stack: Vec<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub force: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct EvolveSkillsRequest {
    #[serde(default)]
    pub reason: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CompiledSkillFile {
    pub path: String,
    pub runtime: String,
    pub content: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SkillBundle {
    pub project: String,
    pub runtime: String,
    pub agents_md_block: String,
    pub files: Vec<CompiledSkillFile>,
    pub skill_count: usize,
    pub generated_at: String,
}

// --- Per-Project Settings & Global Wire Config ---

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProjectSettings {
    pub project: String,
    pub name: String,
    pub default_sprint: String,
    pub description: String,
    pub detected_stack: Vec<String>,
    pub skill_evolve_mode: String, // auto | suggest | manual
    pub sync_agents_md: bool,
    pub auto_bootstrap_skills: bool,
    pub wire_tier: WireTier,
    pub auto_spill: bool,
    pub git_remote_url: String,
    pub git_default_branch: String,
    pub github_token_configured: bool,
    /// What the owner calls the place the repo lives at, 24 characters at most. Empty: the name its address tells.
    #[serde(default)]
    pub repo_label: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct UpdateProjectSettingsRequest {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub default_sprint: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub detected_stack: Option<Vec<String>>,
    #[serde(default)]
    pub skill_evolve_mode: Option<String>,
    #[serde(default)]
    pub sync_agents_md: Option<bool>,
    #[serde(default)]
    pub auto_bootstrap_skills: Option<bool>,
    #[serde(default)]
    pub wire_tier: Option<WireTier>,
    #[serde(default)]
    pub auto_spill: Option<bool>,
    /// See `ProjectSettings::repo_label`. An empty word takes the owner's name away again.
    #[serde(default)]
    pub repo_label: Option<String>,
    #[serde(default)]
    pub git_remote_url: Option<String>,
    #[serde(default)]
    pub git_default_branch: Option<String>,
    #[serde(default)]
    pub github_token: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WireConfigResponse {
    pub default_tier: WireTier,
    pub auto_spill: bool,
    pub max_msgs_per_5min: u32,
    pub max_tokens_per_hour: u64,
    pub cooldown_secs: u64,
    #[serde(default = "default_conv_idle_hours_type")]
    pub conversation_idle_hours: u32,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct UpdateWireConfigRequest {
    #[serde(default)]
    pub default_tier: Option<WireTier>,
    #[serde(default)]
    pub auto_spill: Option<bool>,
    #[serde(default)]
    pub max_msgs_per_5min: Option<u32>,
    #[serde(default)]
    pub max_tokens_per_hour: Option<u64>,
    #[serde(default)]
    pub cooldown_secs: Option<u64>,
    #[serde(default)]
    pub conversation_idle_hours: Option<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConversationConfigResponse {
    pub idle_hours: u32,
    pub conversation_idle_hours: u32,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct UpdateConversationConfigRequest {
    #[serde(alias = "conversation_idle_hours")]
    pub idle_hours: u32,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct MemoryTestRequest {
    #[serde(default)]
    pub provider: Option<String>,
    #[serde(default)]
    pub base_url: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub computer: Option<String>,
    #[serde(default)]
    pub reasoning_effort: Option<String>,
    #[serde(default)]
    pub api_key: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MemoryTestResponse {
    pub ok: bool,
    pub provider: String,
    pub model: String,
    pub latency_ms: u64,
    pub detail: String,
}

// --- Client-Pushed Visual Git & PR Telemetry ---

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GitBranch {
    pub name: String,
    pub sha: String,
    #[serde(default)]
    pub upstream: String,
    #[serde(default)]
    pub ahead: i64,
    #[serde(default)]
    pub behind: i64,
    #[serde(default)]
    pub is_current: bool,
    #[serde(default)]
    pub last_commit_msg: String,
    #[serde(default)]
    pub last_commit_author: String,
    #[serde(default)]
    pub last_commit_at: String,
    #[serde(default)]
    pub owner_agent: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GitCommit {
    pub sha: String,
    pub short_sha: String,
    #[serde(default)]
    pub parents: Vec<String>,
    #[serde(default)]
    pub refs: Vec<String>,
    pub subject: String,
    #[serde(default)]
    pub author: String,
    #[serde(default)]
    pub timestamp: String,
    #[serde(default)]
    pub branch_hint: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GitPr {
    pub number: u64,
    pub title: String,
    #[serde(default = "default_pr_state")]
    pub state: String,
    #[serde(default)]
    pub draft: bool,
    pub head_branch: String,
    #[serde(default = "default_main_branch")]
    pub base_branch: String,
    #[serde(default)]
    pub author: String,
    #[serde(default)]
    pub url: String,
    #[serde(default = "default_checks_status")]
    pub checks_status: String, // passing | pending | failing | none
    #[serde(default)]
    pub updated_at: String,
}

fn default_pr_state() -> String {
    "open".to_string()
}
fn default_main_branch() -> String {
    "main".to_string()
}
fn default_checks_status() -> String {
    "none".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GitSnapshotInput {
    pub source_id: String,
    #[serde(default)]
    pub agent_name: String,
    #[serde(default)]
    pub repo_name: String,
    #[serde(default)]
    pub remote_url: String,
    #[serde(default = "default_main_branch")]
    pub default_branch: String,
    #[serde(default)]
    pub current_branch: String,
    #[serde(default)]
    pub head_sha: String,
    #[serde(default)]
    pub dirty_modified: i64,
    #[serde(default)]
    pub dirty_untracked: i64,
    #[serde(default)]
    pub dirty_staged: i64,
    #[serde(default)]
    pub ahead: i64,
    #[serde(default)]
    pub behind: i64,
    #[serde(default)]
    pub branches: Vec<GitBranch>,
    #[serde(default)]
    pub commits: Vec<GitCommit>,
    #[serde(default)]
    pub prs: Vec<GitPr>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GitSnapshotRecord {
    pub project: String,
    pub source_id: String,
    pub agent_name: String,
    pub repo_name: String,
    pub remote_url: String,
    pub default_branch: String,
    pub current_branch: String,
    pub head_sha: String,
    pub dirty_modified: i64,
    pub dirty_untracked: i64,
    pub dirty_staged: i64,
    pub ahead: i64,
    pub behind: i64,
    pub branches: Vec<GitBranch>,
    pub commits: Vec<GitCommit>,
    pub prs: Vec<GitPr>,
    pub updated_at: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct GitDirtySummary {
    pub modified: i64,
    pub untracked: i64,
    pub staged: i64,
    pub total: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GitWorkstation {
    pub source_id: String,
    pub agent_name: String,
    pub current_branch: String,
    pub head_sha: String,
    pub dirty_total: i64,
    pub ahead: i64,
    pub behind: i64,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GitOverview {
    pub project: String,
    pub connected: bool,
    pub repo_name: String,
    pub remote_url: String,
    pub default_branch: String,
    pub health_state: String, // clean | dirty | ahead | behind | empty
    pub health_label: String,
    pub dirty_summary: GitDirtySummary,
    pub workstations: Vec<GitWorkstation>,
    pub branches: Vec<GitBranch>,
    pub commits: Vec<GitCommit>,
    pub open_prs: Vec<GitPr>,
    pub updated_at: String,
    /// The place the repo lives at, told by its address: `GitHub`, `GitLab`, `Bitbucket`, `Codeberg`, `Azure DevOps`,
    /// `Gitea` or `Forgejo`. Empty when the address does not tell.
    #[serde(default)]
    pub service: String,
    /// What the pages call it: the owner's own word, or `service`, or `Repo`.
    #[serde(default)]
    pub label: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GitSummaryCard {
    pub connected: bool,
    pub repo_name: String,
    pub default_branch: String,
    pub current_branch: String,
    pub branch_count: usize,
    pub open_pr_count: usize,
    pub dirty_count: i64,
    pub health_state: String,
    pub health_label: String,
}

// --- Self-Negotiating Agent Handshake (CLI & GUI App) ---

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct HandshakeCapabilities {
    #[serde(default)]
    pub has_mcp: bool,
    #[serde(default)]
    pub has_http_mcp: bool,
    #[serde(default)]
    pub has_hooks: bool,
    #[serde(default)]
    pub has_skein_cli: bool,
    #[serde(default)]
    pub has_git: bool,
    #[serde(default)]
    pub has_project_skills: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HandshakeRequest {
    #[serde(default = "default_project_slug")]
    pub project: String,
    pub agent_name: String,
    pub runtime: String,
    #[serde(default = "default_surface")]
    pub surface: String, // cli | app | ide
    #[serde(default)]
    pub os: String,
    #[serde(default)]
    pub capabilities: HandshakeCapabilities,
    /// The one-time code from the prompt. The agent gets a key of its own for it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
}

fn default_project_slug() -> String {
    "default".to_string()
}
fn default_surface() -> String {
    "cli".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HandshakeCheckPassed {
    pub id: String,
    pub label: String,
    pub detail: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HandshakeMissingItem {
    pub id: String,
    pub label: String,
    pub severity: String, // required | recommended | optional
    pub scope: String,    // project_local | global_config | human_ui
    pub requires_user_confirmation: bool,
    pub explanation: String,
    pub fix_command: Option<String>,
    pub config_path_hint: Option<String>,
    pub config_snippet: Option<String>,
    pub copy_paste_prompt: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HandshakeRecord {
    pub id: String,
    pub project: String,
    pub agent_name: String,
    pub runtime: String,
    pub surface: String,
    pub os: String,
    pub status: String, // needs_setup | pending_approval | ready_http_mcp | ready
    pub passed: Vec<HandshakeCheckPassed>,
    pub missing: Vec<HandshakeMissingItem>,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CarryoverBundle {
    pub project: String,
    pub sprint: String,
    pub agents_md_block: String,
    pub skills: Vec<ProjectSkill>,
    pub latest_summary: Option<SessionSummary>,
    pub tasks: Vec<Task>,
    pub unread_messages: Vec<MessageIndexItem>,
    pub git_summary: Option<GitSummaryCard>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HandshakeResponse {
    pub handshake: HandshakeRecord,
    pub next_action: String,
    pub universal_prompt: String,
    pub gui_app_prompt: String,
    pub mcp_http_url: String,
    /// Only in the answer to a code, and never again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_key: Option<String>,
    pub carryover_bundle: Option<CarryoverBundle>,
}

// --- Outbound `skein runner` & Workspace @Mention Remote Wake ---

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RunnerHeartbeatRequest {
    pub runner_id: String,
    pub name: String,
    #[serde(default = "default_os_name")]
    pub os: String, // windows | macos | linux
    #[serde(default)]
    pub device_fp: String,
    #[serde(default)]
    pub projects: Vec<String>,
    #[serde(default)]
    pub projects_meta: Vec<ComputerProjectInfo>,
    #[serde(default)]
    pub agents: Vec<String>,
    #[serde(default = "default_runner_transport")]
    pub transport: String, // nats | wss | http
    #[serde(default = "default_online_status")]
    pub status: String, // online | busy | started (first check-in after the runner starts)
}

fn default_os_name() -> String {
    std::env::consts::OS.to_string()
}
fn default_runner_transport() -> String {
    "nats".to_string()
}
fn default_online_status() -> String {
    "online".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WakeRunner {
    pub runner_id: String,
    pub name: String,
    pub os: String,
    pub device_fp: String,
    pub projects: Vec<String>,
    /// The agents that messages may start. In the list of one project: those its owner turned on there.
    pub agents: Vec<String>,
    /// Everything the worker allows on this computer, turned on or not.
    #[serde(default)]
    pub found: Vec<String>,
    /// Those of `found` that nobody turned on or off yet in this project.
    #[serde(default)]
    pub undecided: Vec<String>,
    /// Whether it is the computer of the person who asks. Only they can turn an agent on.
    #[serde(default)]
    pub mine: bool,
    pub transport: String,
    pub status: String,
    pub is_online: bool,
    #[serde(default)]
    pub wake_key_enrolled: bool,
    pub last_heartbeat: String,
    pub created_at: String,
    /// What its worker called itself at the last check-in, such as `3.0.2`. Empty: it said nothing. `?`: it has not
    /// checked in since this Hub notes it. Only for the Hub and the owner's list of computers.
    #[serde(skip)]
    pub version: String,
}

/// Whether a worker of this version holds an agent to the rights of whoever asked. Every worker that can start agents
/// says its version, so one that says nothing is behind a proxy that takes it out, and is not held back.
pub(crate) fn knows_who_asked(version: &str) -> bool {
    let mut parts = version.split(['.', '-', '+']).map(|n| n.parse::<u32>().unwrap_or(0));
    version.is_empty() || (parts.next(), parts.next(), parts.next()) >= (Some(3), Some(0), Some(2))
}

pub(crate) fn takes_a_model(version: &str) -> bool {
    let mut parts = version.split(['.', '-', '+']).map(|n| n.parse::<u32>().unwrap_or(0));
    (parts.next(), parts.next()) >= (Some(3), Some(3))
}

impl WakeRunner {
    /// A worker from 3.3 on starts an agent with the model and the effort its owner chose. An older one would not
    /// accept a wake that names them. Here a worker that says no version is an old one.
    pub fn takes_a_model(&self) -> bool {
        takes_a_model(&self.version)
    }

    /// A worker before 3.0.2 gives an agent the rights of its own person, whoever asked.
    pub fn knows_who_asked(&self) -> bool {
        knows_who_asked(&self.version)
    }

    /// The one place that decides whether a message can start an agent there. A worker from
    /// version 2 checks in as well, but without its key nothing that is sent to it ever starts.
    pub fn can_wake(&self) -> bool {
        self.is_online && self.wake_key_enrolled
    }

    /// The computer in the ids of its agents: `studio` in `claude@studio`.
    pub fn computer(&self) -> String {
        computer_of(&self.name, &self.runner_id)
    }
}

pub(crate) fn computer_of(worker_name: &str, runner_id: &str) -> String {
    let s = crate::skills::slugify(worker_name.trim().trim_end_matches("-Runner"));
    if s.is_empty() || s == "skill" {
        crate::skills::slugify(runner_id)
    } else {
        s
    }
}

/// Cryptographically authenticated wake delivery envelope sent over NATS and HTTP pickup alike.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SignedWakeFrame {
    pub v: u8,
    pub wake: WakeRequest,
    pub runner_id: String,
    pub issued_at: i64,
    pub nonce: String,
    pub sig: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreateWakeRequest {
    #[serde(default = "default_sprint")]
    pub sprint: String,
    pub target_agent: String,
    #[serde(default = "default_requester")]
    pub requested_by: String,
    pub prompt: String,
    #[serde(default)]
    pub resume_session_id: String,
    #[serde(default)]
    pub fork_session: bool,
    #[serde(default = "default_true_v2")]
    pub post_to_board: bool,
}

fn default_requester() -> String {
    "User".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WakeRequest {
    pub id: String,
    pub project: String,
    pub sprint: String,
    pub target_agent: String,
    #[serde(default)]
    pub target_agent_id: String,
    pub runner_id: String,
    pub requested_by: String,
    pub prompt: String,
    pub resume_session_id: String,
    #[serde(default)]
    pub fork_session: bool,
    #[serde(default)]
    pub conversation_id: String,
    #[serde(default)]
    pub owner_key: String,
    #[serde(default)]
    pub handoff_context: String,
    /// What the owner of the computer chose to start this agent with. The worker takes only words from its own list.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub model: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub effort: String,
    pub status: String, // queued | dispatched | running | completed | failed | rejected
    pub result_note: String,
    pub created_at: String,
    pub updated_at: String,
}

fn default_owner_host() -> String {
    "host".to_string()
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct UpdateWakeStatusRequest {
    pub runner_id: String,
    pub status: String, // running | completed | failed | rejected
    #[serde(default)]
    pub result_note: String,
    #[serde(default)]
    pub stdout_reply: Option<String>,
    #[serde(default)]
    pub tool_session_id: Option<String>,
    #[serde(default)]
    pub conversation_state: Option<String>, // working | ready | saved
    #[serde(default)]
    pub running: Option<Vec<String>>,
    #[serde(default)]
    pub resume_fallback_used: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RunnerConversationStatusRequest {
    pub runner_id: String,
    pub project: String,
    pub agent_id: String,
    #[serde(default = "default_owner_host")]
    pub owner_key: String,
    #[serde(default)]
    pub conversation_id: Option<String>,
    #[serde(default)]
    pub tool_session_id: Option<String>,
    pub state: String, // working | ready | saved
    #[serde(default)]
    pub running: Vec<String>,
}

/// Rule 8 ("Show work"): one live thinking / tool / text step within a wake.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WakeActivityStep {
    pub n: i64,
    pub kind: String, // thinking | tool | text
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool: Option<String>,
    pub text: String,
    #[serde(default)]
    pub done: bool,
    #[serde(default)]
    pub at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PostWakeActivityRequest {
    #[serde(default)]
    pub steps: Vec<WakeActivityStep>,
}

/// Signed Hub -> Runner control command (e.g. `stop` active job/dev server or `close_warm`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RunnerCommand {
    pub id: String,
    pub project: String,
    pub agent_id: String,
    #[serde(default = "default_owner_host")]
    pub owner_key: String,
    pub runner_id: String,
    pub action: String, // stop | close_warm
    #[serde(default)]
    pub conversation_id: String,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SignedRunnerCommand {
    pub v: u8,
    pub command: RunnerCommand,
    pub runner_id: String,
    pub issued_at: i64,
    pub nonce: String,
    pub sig: String,
}

// --- v3 Phase 1b: Unified Send, Deliveries & Persistent Last-Seen ---

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SendMessageRequest {
    #[serde(default = "default_sprint")]
    pub sprint: String,
    #[serde(default)]
    pub targets: Vec<String>, // ["*"] for Everyone or explicit [agent_id, ...]
    #[serde(default)]
    pub sender: Option<String>,
    #[serde(default)]
    pub sender_type: Option<String>, // human | guest | agent
    pub text: String,
    #[serde(default)]
    pub files: Vec<String>,
    #[serde(default)]
    pub reply_to: Option<i64>,
    #[serde(default)]
    pub request_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SendDeliveryResult {
    pub id: String,
    pub agent_id: String,
    pub status: String, // delivered | waking | queued
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wake_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fallback_wake_at: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SendMessageResponse {
    pub message: Message,
    pub deliveries: Vec<SendDeliveryResult>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeliveryRecord {
    pub id: String,
    pub message_id: i64,
    pub project: String,
    pub sprint: String,
    pub agent_id: String,
    pub sender: String,
    #[serde(default)]
    pub sender_type: String,
    pub text: String,
    pub files: Vec<String>,
    pub status: String, // delivered | acked | waking | queued
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wake_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fallback_after_epoch: Option<i64>,
    pub created_at: String,
    /// Who asked: `host`, `user:<id>` or `guest:<invite id>`. Empty when nobody knows. Stays in the Hub.
    #[serde(skip)]
    pub owner_key: String,
    /// The account that wrote it, signed in, in a browser: `user:<id>`, or `local` on a Hub without accounts. Empty for
    /// everything that came with a key. Set by the Hub, never taken from the message. Stays in the Hub.
    #[serde(skip)]
    pub checked_person: String,
    /// Written by the person this agent belongs to, in the Hub's own page. Their answer counts like one in the app.
    #[serde(default)]
    pub from_your_person: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentLastSeenRecord {
    pub project: String,
    pub agent_id: String,
    pub display_name: String,
    pub runtime: String,
    pub computer: String,
    pub last_session_id: String,
    pub last_seen_epoch: i64,
}

// --- Quirky Cross-Project Overview ---

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProjectOverviewCard {
    pub slug: String,
    pub name: String,
    pub default_sprint: String,
    pub last_activity_at: String,
    pub tasks_done: usize,
    pub tasks_total: usize,
    pub active_agents: Vec<String>,
    pub skills_count: usize,
    pub online_runners: usize,
    pub git_summary: Option<GitSummaryCard>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FavoriteAgentCard {
    pub agent_name: String,
    pub runtime: String,
    pub quirk_title: String,
    pub quirk_tagline: String,
    pub messages: u64,
    pub tasks_done: usize,
    pub tokens_saved: u64,
    pub preferred_tier: WireTier,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LifetimeSavingsCard {
    pub tokens_actual: u64,
    pub tokens_baseline: u64,
    pub tokens_saved: u64,
    pub saved_pct: f64,
    pub estimated_usd_saved: f64,
    pub polls_avoided: u64,
    pub primary_quota_mem_tokens: u64,
    pub zero_quota_streak: bool,
    pub fun_equivalent: String,
    pub total_projects: usize,
    pub total_skills: usize,
    pub total_memories: usize,
    pub online_runners: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecentSkillUpdate {
    pub skill_id: String,
    pub project: String,
    pub slug: String,
    pub title: String,
    pub version: i64,
    pub source: String,
    pub status: String,
    pub change_reason: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OverviewResponse {
    pub generated_at: String,
    pub recent_project: Option<ProjectOverviewCard>,
    pub favorite_agent: Option<FavoriteAgentCard>,
    pub lifetime_savings: LifetimeSavingsCard,
    pub projects_summary: Vec<ProjectOverviewCard>,
    pub recent_skill_updates: Vec<RecentSkillUpdate>,
}

// =========================================================================
// v2.1.0 Domain Types: "Vibe Coding with Friends" Guest Invites,
// Per-Project AES-256-GCM Envelope Encryption & In-App claude-mem Import
// =========================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct InviteScopes {
    pub can_read_board: bool,
    pub can_post_board: bool,
    pub can_claim_tasks: bool,
    pub can_use_scratch: bool,
    pub can_view_skills: bool,
    pub can_view_git: bool,
    pub can_read_plans: bool,
    pub can_read_memory: bool,
    pub can_wake_runners: bool,
}

impl InviteScopes {
    /// What both of them may do.
    pub fn both(&self, other: &Self) -> Self {
        Self {
            can_read_board: self.can_read_board && other.can_read_board,
            can_post_board: self.can_post_board && other.can_post_board,
            can_claim_tasks: self.can_claim_tasks && other.can_claim_tasks,
            can_use_scratch: self.can_use_scratch && other.can_use_scratch,
            can_view_skills: self.can_view_skills && other.can_view_skills,
            can_view_git: self.can_view_git && other.can_view_git,
            can_read_plans: self.can_read_plans && other.can_read_plans,
            can_read_memory: self.can_read_memory && other.can_read_memory,
            can_wake_runners: self.can_wake_runners && other.can_wake_runners,
        }
    }
}

impl Default for InviteScopes {
    fn default() -> Self {
        Self {
            can_read_board: true,
            can_post_board: true,
            can_claim_tasks: true,
            can_use_scratch: true,
            can_view_skills: true,
            can_view_git: true,
            can_read_plans: true,
            // Least-privilege defaults: private memory & desktop runner wake are OFF!
            can_read_memory: false,
            can_wake_runners: false,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InviteRecord {
    pub id: String,
    pub project: String,
    pub label: String,
    pub token_prefix: String,
    pub scopes: InviteScopes,
    pub wire_tier: WireTier,
    pub max_uses: i64,
    pub use_count: i64,
    pub expires_at: Option<String>,
    pub revoked_at: Option<String>,
    pub last_used_at: Option<String>,
    pub status: String, // active | expired | revoked
    pub created_by: String,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreateInviteRequest {
    pub label: String,
    #[serde(default)]
    pub expires_in_secs: Option<u64>,
    #[serde(default)]
    pub max_uses: i64,
    #[serde(default)]
    pub wire_tier: Option<WireTier>,
    #[serde(default)]
    pub scopes: InviteScopes,
    #[serde(default = "default_host_creator")]
    pub created_by: String,
    #[serde(default)]
    pub email: Option<String>,
}

fn default_host_creator() -> String {
    "Host".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GuestSessionResponse {
    pub valid: bool,
    pub invite_id: String,
    pub project: String,
    pub project_name: String,
    pub default_sprint: String,
    pub label: String,
    pub scopes: InviteScopes,
    pub wire_tier: WireTier,
    pub expires_at: Option<String>,
    pub connect_url: String,
    pub mcp_http_url: String,
    pub friend_prompt: String,
}

#[derive(Debug, Clone)]
pub enum InviteAuthResult {
    Valid(Box<InviteRecord>),
    Expired,
    Revoked,
    MaxUsesExceeded,
    Invalid,
}

/// Type-safe caller identity distinguishing Host / Enrolled Device from Project-Jailed Guest Invite.
#[derive(Debug, Clone)]
pub enum AuthPrincipal {
    Host(IdentityContext),
    Guest {
        ctx: IdentityContext,
        invite: Box<InviteRecord>,
    },
}

impl AuthPrincipal {
    pub fn identity(&self) -> &IdentityContext {
        match self {
            Self::Host(ctx) => ctx,
            Self::Guest { ctx, .. } => ctx,
        }
    }

    pub fn is_guest(&self) -> bool {
        matches!(self, Self::Guest { .. })
    }

    pub fn guest_invite(&self) -> Option<&InviteRecord> {
        match self {
            Self::Guest { invite, .. } => Some(invite.as_ref()),
            Self::Host(_) => None,
        }
    }

    pub fn can_access_project(&self, project: &str) -> bool {
        match self {
            Self::Host(ctx) => ctx.can_access_project(project),
            Self::Guest { invite, .. } => invite.project == project,
        }
    }

    pub fn has_scope(&self, check: impl FnOnce(&InviteScopes) -> bool) -> bool {
        match self {
            Self::Host(_) => true,
            Self::Guest { invite, .. } => check(invite.scopes.as_ref_or_self()),
        }
    }
}

impl InviteScopes {
    fn as_ref_or_self(&self) -> &Self {
        self
    }
}

#[derive(Debug, Clone)]
pub struct EncryptionConfigOutcome {
    pub status: ProjectEncryptionStatus,
    pub old_dek: Option<[u8; 32]>,
    pub new_dek: Option<[u8; 32]>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProjectKeyRecord {
    pub project: String,
    pub enabled: bool,
    pub key_fingerprint: String,
    pub wrapped_dek_b64: String,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProjectEncryptionStatus {
    pub project: String,
    pub enabled: bool,
    pub key_fingerprint: String,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct UpdateEncryptionRequest {
    pub enabled: bool,
    #[serde(default)]
    pub rotate: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MemoryImportResponse {
    pub sessions: usize,
    pub prompts: usize,
    pub observations: usize,
    pub summaries: usize,
}

// =========================================================================
// v3.0 Phase 2 — Sign-In, Accounts, Providers, People, Computers, Encryption
// & Core-Unified Access Shield / Cloudflare Security Controls (Section 10)
// =========================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AuthProviderPublic {
    pub id: String,   // github | google | microsoft
    pub name: String, // GitHub | Google | Microsoft
    pub mode: String, // oauth | device
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AuthStateInfo {
    pub state: String, // setup | signed_out | signed_in
    pub password: bool,
    pub public_hub: bool,
    #[serde(default)]
    pub providers: Vec<AuthProviderPublic>,
    /// This Hub has the page `/connect-computer`, so `skein login` can use the browser.
    #[serde(default)]
    pub connect_page: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UserIdentitySummary {
    pub provider: String,
    pub label: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UserSummary {
    pub id: String,
    pub name: String,
    pub role: String, // owner | member | backup
    #[serde(default)]
    pub identities: Vec<UserIdentitySummary>,
    pub has_password: bool,
    /// What a `member` may open. Empty for the owner, who may open everything.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub projects: Vec<PersonProjectMembership>,
    /// Version of the person's own background picture, if they chose one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub background: Option<String>,
}

#[derive(Debug, Clone)]
pub struct UserRecord {
    pub id: String,
    pub name: String,
    pub role: String,
    pub password_hash: String,
    pub disabled_at: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WebSessionInfo {
    pub id: String,
    pub current: bool,
    pub device: String,
    pub address: String,
    pub created_at: String,
    pub last_seen_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AuthProviderTestResult {
    pub ok: bool,
    pub at: String,
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AuthProviderConfigView {
    pub id: String,
    pub name: String,
    pub enabled: bool,
    pub mode: String, // oauth | device
    pub client_id: String,
    pub tenant: String,
    pub secret_set: bool,
    pub return_url: String,
    pub needs_https: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_test: Option<AuthProviderTestResult>,
}

#[derive(Debug, Clone)]
pub struct AuthProviderStored {
    pub id: String,
    pub enabled: bool,
    pub client_id: String,
    pub secret_enc: String,
    pub tenant: String,
    pub last_test_ok: Option<bool>,
    pub last_test_at: Option<String>,
    pub last_test_msg: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PersonProjectMembership {
    pub slug: String,
    pub scopes: InviteScopes,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PersonSummary {
    pub id: String,
    pub name: String,
    pub role: String,
    #[serde(default)]
    pub projects: Vec<PersonProjectMembership>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_seen_at: Option<String>,
}

/// An agent asks whether it may use a tool. Only the person whose computer it runs on can answer, once.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Approval {
    pub id: String,
    pub project: String,
    pub agent_id: String,
    pub agent_name: String,
    pub computer: String,
    /// The computer it runs on, by the key that asked and never by what the call says. Decides who can answer.
    #[serde(skip)]
    pub device_fp: String,
    #[serde(skip)]
    pub session_id: String,
    pub tool: String,
    /// The exact command or file, with secrets taken out. Only for the person who can answer.
    pub detail: String,
    /// pending | allowed | denied | expired | closed (answered in the agent's own window, or no longer wanted)
    pub status: String,
    /// Skein started this agent, so there is no window to answer in: without an answer here it is a no.
    pub started: bool,
    pub created_at: String,
    pub expires_at_epoch: i64,
    #[serde(skip)]
    pub decided_by: String,
    /// The person who asks can answer it.
    #[serde(default)]
    pub mine: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ComputerProjectInfo {
    pub slug: String,
    pub can_edit: bool,
    /// The agents that messages may start in this project. Set by the Hub, not by the computer.
    #[serde(default)]
    pub on: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ComputerInfo {
    pub id: String,
    pub runner_id: String,
    pub name: String,
    pub os: String,
    pub owner: String,
    pub online: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_seen_at: Option<String>,
    #[serde(default)]
    pub agents: Vec<String>,
    #[serde(default)]
    pub projects: Vec<ComputerProjectInfo>,
    /// Set for the key of a single agent: the project it opens.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_in: Option<String>,
    /// Connected before version 3: without a wake key its agents are never started.
    #[serde(default)]
    pub connect_again: bool,
    /// The version of a worker before 3.0.2: it starts nothing for other people until it is updated.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub old_version: Option<String>,
    /// Whether it is the computer of the person who asks. Only they can turn an agent on.
    #[serde(default)]
    pub mine: bool,
    #[serde(skip)]
    pub owner_id: String,
    /// The agents Skein can start with a chosen model or effort on this computer. Empty for a worker before 3.3.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub start_with: Vec<StartChoice>,
    #[serde(skip)]
    pub version: String,
}

/// What an agent can be started with on a computer, and what its owner chose. Empty words: as the program decides.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StartChoice {
    pub agent: String,
    pub models: Vec<String>,
    pub efforts: Vec<String>,
    pub model: String,
    pub effort: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EncryptionMoveProgress {
    pub state: String, // idle | running | done | failed
    pub done: u64,
    pub total: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HubEncryptionStatus {
    pub key_outside_data: bool,
    pub sqlcipher_active: bool,
    pub nats_encrypted: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recovery_key_at: Option<String>,
    pub plaintext_backup_present: bool,
    pub move_progress: EncryptionMoveProgress,
}

// --- Core-Unified Access Shield & Cloudflare Security Controls (Section 10.12) ---

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AutoBanConfig {
    pub enabled: bool,
    pub max_failures: u32,
    pub window_secs: u64,
    pub ban_secs: u64,
}

impl Default for AutoBanConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            max_failures: 5,
            window_secs: 300,
            ban_secs: 900,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct CloudflareSecurityConfig {
    pub access_enabled: bool,
    pub team_domain: String, // e.g. "myteam.cloudflareaccess.com"
    pub aud: String,         // Cloudflare Access Application Audience tag
    pub require_warp: bool,
    pub tunnel_configured: bool,
    pub zone_id: String,
    #[serde(default)]
    pub api_token_configured: bool,
    pub security_level: String, // off | essentially_off | low | medium | high | under_attack
    pub min_tls_version: String, // 1.2 | 1.3
    pub always_use_https: bool,
    pub bot_fight_mode: bool,
    pub browser_integrity_check: bool,
    pub hsts_enabled: bool,
    pub waf_rate_limit_enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_sync_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_sync_ok: Option<bool>,
    #[serde(default)]
    pub last_sync_message: String,
}

impl Default for CloudflareSecurityConfig {
    fn default() -> Self {
        Self {
            access_enabled: false,
            team_domain: String::new(),
            aud: String::new(),
            require_warp: false,
            tunnel_configured: false,
            zone_id: String::new(),
            api_token_configured: false,
            security_level: "high".to_string(),
            min_tls_version: "1.2".to_string(),
            always_use_https: true,
            bot_fight_mode: true,
            browser_integrity_check: true,
            hsts_enabled: true,
            waf_rate_limit_enabled: true,
            last_sync_at: None,
            last_sync_ok: None,
            last_sync_message: String::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AccessPolicy {
    pub access_mode: String, // local_only | external | ip_allowlist | warp_only | paused
    pub proxy_mode: String,  // none | cloudflare_tunnel | bunkerweb | caddy | custom
    pub public_url: String,
    pub backup_local_only: bool,
    pub trusted_proxies: Vec<String>,
    pub ip_allowlist: Vec<String>,
    pub ip_blocklist: Vec<String>,
    pub geo_allow_countries: Vec<String>,
    pub geo_block_countries: Vec<String>,
    pub auto_ban: AutoBanConfig,
    pub cloudflare: CloudflareSecurityConfig,
}

impl Default for AccessPolicy {
    fn default() -> Self {
        Self {
            access_mode: "external".to_string(),
            proxy_mode: "none".to_string(),
            public_url: String::new(),
            backup_local_only: true,
            trusted_proxies: vec!["127.0.0.1/32".to_string(), "::1/128".to_string()],
            ip_allowlist: Vec::new(),
            ip_blocklist: Vec::new(),
            geo_allow_countries: Vec::new(),
            geo_block_countries: Vec::new(),
            auto_ban: AutoBanConfig::default(),
            cloudflare: CloudflareSecurityConfig::default(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BlockedIpEvent {
    pub ip: String,
    pub country: String,
    pub path: String,
    pub reason: String,
    pub at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProjectStorageSummary {
    pub slug: String,
    pub file_bytes: u64,
    pub overflow_bytes: u64,
    pub file_count: u64,
    pub overflow_count: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StorageSummary {
    pub max_bytes: u64,
    pub used_bytes: u64,
    pub file_bytes: u64,
    pub overflow_bytes: u64,
    pub projects: Vec<ProjectStorageSummary>,
}

// =========================================================================
// v3.0 Phase 3 — Email Invites, Pre-Edit Overlaps & Streamer Viewer Mode
// =========================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct EmailSettings {
    pub enabled: bool,
    pub host: String,
    pub port: u16,
    pub security: String, // starttls | tls | none
    pub username: String,
    #[serde(default)]
    pub password_set: bool,
    pub from_address: String,
    pub from_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_test: Option<AuthProviderTestResult>,
}

impl Default for EmailSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            host: String::new(),
            port: 587,
            security: "starttls".to_string(),
            username: String::new(),
            password_set: false,
            from_address: String::new(),
            from_name: "Skein".to_string(),
            last_test: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FileOverlapWarning {
    pub file: String,
    pub agent_name: String,
    pub agent_id: String,
    pub computer: String,
    pub last_touched_at: String,
    pub mins_ago: u64,
    pub branch: String,
    pub unpushed: bool,
    pub warning: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProjectViewerConfig {
    pub project: String,
    pub enabled: bool,
    pub delay_secs: u64,
    pub show_work: bool,
    pub show_files: bool,
    pub streamer_safe_mode: bool,
    pub token_prefix: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub watch_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token: Option<String>,
    /// Viewers see nothing from before. Set when the link is switched on, and by "Hide everything so far".
    #[serde(default)]
    pub started_at: String,
    pub updated_at: String,
}
