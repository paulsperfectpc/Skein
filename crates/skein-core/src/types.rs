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
    pub wire_tier: WireTier,
    pub auto_spill: bool,
    pub scratch_max_bytes: u64,
    pub scratch_used_bytes: u64,
    pub byom_provider: String,
    pub byom_model: String,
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
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Message {
    pub id: i64,
    pub project: String,
    pub sprint: String,
    pub sender: String,
    pub sender_type: String, // agent | human | system
    pub recipient: String,
    pub kind: String,        // question | reply | handoff | system
    pub tag: String,
    pub task_id: Option<String>,
    pub tier: WireTier,
    pub text: String,
    pub spilled_handle: Option<String>,
    pub tokens_actual: u64,
    pub tokens_saved: u64,
    pub reply_to: Option<i64>,
    pub request_id: Option<String>,
    pub created_at: String,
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
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PostMessageRequest {
    #[serde(default = "default_sprint")]
    pub sprint: String,
    pub sender: String,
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskStatus {
    Pending,
    InProgress,
    Done,
    Blocked,
}

impl Default for TaskStatus {
    fn default() -> Self {
        Self::Pending
    }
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
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct UpdateTaskRequest {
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
    pub project: String,
    pub status: String, // active | idle | paused_quota
    pub model: String,
    pub runtime: String,
    pub current_task: Option<String>,
    pub wire_tier: WireTier,
    pub device_fp: String,
    pub last_seen_epoch: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HeartbeatRequest {
    pub agent_id: String,
    #[serde(default = "default_active_status")]
    pub status: String,
    #[serde(default)]
    pub model: String,
    #[serde(default)]
    pub runtime: String,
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

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HookEventPayload {
    pub session_id: String,
    #[serde(default = "default_agent")]
    pub agent_name: String,
    #[serde(default = "default_runtime")]
    pub agent_runtime: String,
    #[serde(default)]
    pub device_fp: String,
    #[serde(default)]
    pub prompt_text: Option<String>,
    #[serde(default)]
    pub tool_name: Option<String>,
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
    pub kind: String, // observation | prompt | summary
    #[serde(rename = "type")]
    pub obs_type: String,
    pub title: String,
    pub agent_name: String,
    pub est_tokens: u64,
    pub created_at_epoch: i64,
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
