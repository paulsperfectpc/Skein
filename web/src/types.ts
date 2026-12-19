export type WireTier = 'T0' | 'T1' | 'T2' | 'T3';
export type TaskStatus = 'pending' | 'in_progress' | 'done' | 'blocked';
export type PresenceStatus = 'active' | 'idle' | 'paused_quota' | 'offline';
export type ObservationType =
  | 'bugfix'
  | 'feature'
  | 'refactor'
  | 'discovery'
  | 'decision'
  | 'change';

export interface HealthResponse {
  ok: boolean;
  nats: 'connected' | 'degraded' | string;
  version: string;
}

export interface HubInfo {
  app: string;
  tagline: string;
  version: string;
  nats_url: string;
  security_mode: 'open' | 'strict' | string;
  wire_tier: WireTier;
  auto_spill: boolean;
  scratch_max_bytes: number;
  scratch_used_bytes: number;
  byom_provider: string;
  byom_model: string;
}

export interface Project {
  slug: string;
  name: string;
  default_sprint: string;
  wire_tier: WireTier;
  created_at: string;
}

export interface Message {
  id: number | string;
  seq?: number;
  project?: string;
  sprint?: string;
  sender: string;
  sender_type?: 'agent' | 'human' | 'system' | string;
  recipient: string;
  kind?: string;
  tag?: string;
  task_id?: string | null;
  tier?: WireTier;
  text: string;
  spilled_handle?: string | null;
  tokens_actual?: number;
  tokens_saved?: number;
  reply_to?: number | string | null;
  created_at: string;
}

export interface PostMessagePayload {
  sprint: string;
  sender: string;
  sender_type: 'agent' | 'human';
  recipient: string;
  kind: string;
  tag?: string;
  task_id?: string | null;
  tier?: WireTier;
  text: string;
  reply_to?: number | null;
  request_id?: string;
}

export interface PostMessageResponse {
  message: Message;
  spilled_handle?: string | null;
  tokens_actual?: number;
  tokens_saved?: number;
}

export interface Task {
  id: string;
  project: string;
  sprint: string;
  owner: string;
  branch: string;
  title: string;
  status: TaskStatus;
  sha: string;
  note: string;
  depends_on: string[];
  scratch_refs: string[];
  sort_order: number;
  revision: number;
  updated_at: string;
}

export interface PresenceEntry {
  agent_id: string;
  status: PresenceStatus;
  model?: string;
  runtime?: string;
  current_task?: string;
  wire_tier?: WireTier;
  last_seen?: string;
  updated_at?: string;
}

export interface AgentMetrics {
  tokens_actual: number;
  tokens_saved: number;
  messages: number;
}

export interface MetricsBuckets {
  wire_compression: number;
  snapshot_sync: number;
  byom_memory_offload: number;
  scratch_offload: number;
}

export interface MetricsSnapshot {
  connected: boolean;
  transport: string;
  project: string;
  tokens_actual: number;
  tokens_baseline: number;
  tokens_saved: number;
  saved_pct: number;
  estimated_usd_saved: number;
  buckets: MetricsBuckets;
  polls_avoided: number;
  byom_provider: string;
  byom_model: string;
  primary_quota_mem_tokens: number;
  scratch_used_bytes: number;
  scratch_max_bytes: number;
  tasks_done: number;
  tasks_total: number;
  by_agent: Record<string, AgentMetrics>;
}

export interface ScratchConfig {
  max_bytes: number;
  min_bytes: number;
  used_bytes: number;
  default_ttl_secs: number;
  object_count: number;
}

export interface ScratchObject {
  handle: string;
  key?: string;
  project?: string;
  filename: string;
  raw_bytes: number;
  stored_bytes?: number;
  size_bytes?: number;
  compressed_bytes?: number;
  sha256?: string;
  task_id?: string | null;
  uploader?: string;
  ttl_secs?: number;
  pinned: boolean;
  created_at: string;
  expires_at?: string | null;
  expires_at_epoch?: number;
}

export interface PlanMeta {
  id: string;
  project?: string;
  sprint: string;
  title: string;
  format: 'md' | 'html' | string;
  version?: number;
  bytes?: number;
  size_bytes?: number;
  created_at: string;
}

export interface PlanSection {
  slug: string;
  level: number;
  heading: string;
  est_tokens: number;
}

export interface PlanSectionContent {
  slug: string;
  heading: string;
  content: string;
}

export interface MemorySession {
  id: number;
  content_session_id: string;
  memory_session_id: string;
  project: string;
  agent_runtime: string;
  agent_name: string;
  device_fp: string;
  initial_prompt?: string | null;
  started_at_epoch: number;
  ended_at_epoch?: number | null;
  status: string;
  prompt_counter: number;
}

export interface UserPrompt {
  id: number;
  content_session_id: string;
  project: string;
  prompt_number: number;
  prompt_text: string;
  created_at_epoch: number;
}

export interface Observation {
  id: number;
  memory_session_id: string;
  project: string;
  agent_name: string;
  type: ObservationType | string;
  title: string;
  subtitle?: string | null;
  facts: string[] | string;
  narrative: string;
  concepts: string[] | string;
  files_read: string[] | string;
  files_modified: string[] | string;
  prompt_number?: number | null;
  discovery_tokens: number;
  created_at_epoch: number;
}

export interface SessionSummary {
  id: number;
  memory_session_id: string;
  project: string;
  request: string;
  investigated: string;
  learned: string;
  completed: string;
  next_steps: string;
  created_at_epoch: number;
}

export interface MemorySearchResult {
  id: number;
  kind: 'observation' | 'prompt' | 'summary' | string;
  type?: string;
  title: string;
  agent_name?: string;
  est_tokens: number;
  created_at_epoch: number;
}

export interface MemoryConfig {
  provider:
    | 'ollama'
    | 'lmstudio'
    | 'openai'
    | 'gemini'
    | 'anthropic'
    | 'openrouter'
    | 'deterministic'
    | string;
  base_url: string;
  model: string;
  embedding_model: string;
  enable_vectors: boolean;
  daily_token_cap: number;
  allow_oauth_bridge: boolean;
}

export interface DeviceRecord {
  id: string;
  device_name: string;
  agent_runtime: string;
  device_fp: string;
  public_nkey?: string;
  status: 'pending' | 'approved' | 'revoked' | string;
  projects?: string[];
  wire_tier?: WireTier;
  allow_t3?: boolean;
  created_at?: string;
  updated_at?: string;
}

export interface AuditEvent {
  id?: number | string;
  timestamp_utc: string;
  user_id?: string;
  agent_name?: string;
  agent_runtime?: string;
  device_fp?: string;
  key_fp?: string;
  source_ip?: string;
  transport?: string;
  action: string;
  project?: string;
  payload_sha256?: string;
  bytes?: number;
  tokens?: number;
}

export interface WsEnvelope {
  type:
    | 'message'
    | 'task'
    | 'presence'
    | 'metrics'
    | 'scratch'
    | 'memory'
    | 'device'
    | 'audit'
    | string;
  data: unknown;
}

export type ActiveTab =
  | 'overview'
  | 'tasks'
  | 'feed'
  | 'metrics'
  | 'plans'
  | 'scratch'
  | 'memory'
  | 'security';
