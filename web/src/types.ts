export type WireTier = 'T0' | 'T1' | 'T2' | 'T3';
export type TaskStatus = 'pending' | 'in_progress' | 'done' | 'blocked';
export type ObservationType =
  | 'bugfix'
  | 'feature'
  | 'refactor'
  | 'discovery'
  | 'decision'
  | 'change';

export type AgentRuntime =
  | 'claude'
  | 'gemini'
  | 'codex'
  | 'opencode'
  | 'cursor'
  | 'windsurf'
  | string;

export type ActiveView =
  | 'home'
  | 'files'
  | 'git'
  | 'memory'
  | 'skills'
  | 'plans'
  /** Settings of the open project. */
  | 'settings'
  | 'projects'
  /** Settings of the whole Hub. */
  | 'global';

export type ProjectSection = 'general' | 'agents' | 'sharing' | 'git' | 'skills' | 'activity';
export type GlobalSection =
  | 'account'
  | 'people'
  | 'sign-in'
  | 'access'
  | 'encryption'
  | 'computers'
  | 'memory'
  | 'storage'
  | 'limits'
  | 'security'
  | 'usage';
export type SettingsSection = ProjectSection | GlobalSection;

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
  /** Set when anyone who can reach the Hub may use it. */
  security_warning?: string;
  wire_tier: WireTier;
  auto_spill: boolean;
  scratch_max_bytes: number;
  scratch_used_bytes: number;
  byom_provider: string;
  byom_model: string;
  /** Missing on a Hub from before accounts. Signed out, only this and the version are sent. */
  auth?: AuthInfo;
}

/** What is in a full backup. */
export interface BackupContents {
  created_at: string;
  skein_version: string;
  people: number;
  projects: number;
  messages: number;
  memories: number;
  files: number;
  file_bytes: number;
  /** Notes that no model had read yet. They are not in the file. */
  waiting_notes: number;
}

export interface AuthInfo {
  state: 'setup' | 'signed_out' | 'signed_in';
  /** Signing in with name and password is allowed. */
  password: boolean;
  public_hub: boolean;
  providers: { id: string; name: string; mode: 'oauth' | 'device' }[];
}

export interface UserSummary {
  id: string;
  name: string;
  role: 'owner' | 'member' | 'backup';
  identities: { provider: string; label: string }[];
  has_password: boolean;
  /** What a member may do, by project. Not sent for the owner, who may do everything. */
  projects?: ProjectAccess[];
  /** Version of their own background picture. Missing while they use Skein's. */
  background?: string;
}

export interface ProjectAccess {
  slug: string;
  scopes: InviteScopes;
}

export interface WebSession {
  id: string;
  current: boolean;
  device: string;
  address: string;
  created_at: string;
  last_seen_at: string;
}

export interface SignInProvider {
  id: 'github' | 'google' | 'microsoft';
  name: string;
  enabled: boolean;
  mode: 'oauth' | 'device';
  client_id: string;
  tenant: string;
  secret_set: boolean;
  return_url: string;
  needs_https: boolean;
  last_test: { ok: boolean; at: string; message: string } | null;
}

export interface Person {
  id: string;
  name: string;
  role: UserSummary['role'];
  projects: ProjectAccess[];
  last_seen_at: string | null;
}

export interface Computer {
  id: string;
  runner_id: string;
  name: string;
  os: string;
  owner: string;
  online: boolean;
  last_seen_at: string;
  agents: string[];
  /** `on`: the agents that messages may start in that project. */
  projects: { slug: string; can_edit: boolean; on?: string[] }[];
  /** The computer of the person who is signed in. Only they can turn an agent on. */
  mine?: boolean;
  /** Not a computer but the key of one agent, for this project. */
  agent_in?: string;
  /** From before version 3: its agents are not started until it is connected again. */
  connect_again?: boolean;
  /** Set when its Skein is too old to start agents for other people. */
  old_version?: string;
  /** Agents that Skein can start with a chosen model or effort there. Missing when its Skein is older than 3.3. */
  start_with?: StartChoice[];
}

/** What an agent can be started with on a computer, and what its owner chose. An empty word: as the program decides. */
export interface StartChoice {
  agent: string;
  models: string[];
  efforts: string[];
  model: string;
  effort: string;
}

/** How an agent made a message, as far as the Hub knew. */
export interface Made {
  model?: string;
  effort?: string;
  /** A helper inside the agent wrote it, and this is its kind. */
  helper?: string;
}

export interface DeviceSignIn {
  flow_id: string;
  user_code: string;
  verification_uri: string;
  expires_in: number;
  interval: number;
}

export interface SetupSecrets {
  backup_password: string;
  recovery_key: string;
}

export interface Project {
  slug: string;
  name: string;
  default_sprint: string;
  wire_tier: WireTier;
  created_at: string;
}

export interface CreateProjectPayload {
  slug: string;
  name?: string;
  default_sprint?: string;
  wire_tier?: WireTier;
  description?: string;
  agents?: AgentRuntime[];
  git_remote_url?: string;
  git_default_branch?: string;
  detected_stack?: string[];
  auto_bootstrap_skills?: boolean;
}

export interface Message {
  id: number | string;
  seq?: number;
  project?: string;
  sprint?: string;
  sender: string;
  sender_agent_id?: string;
  /** The account that wrote it. Missing on messages from before accounts. */
  user_id?: string;
  sender_type?: 'agent' | 'human' | 'guest' | 'system' | string;
  recipient: string;
  kind?: string;
  tag?: string;
  task_id?: string | null;
  tier?: WireTier;
  text: string;
  /** Handles of the files sent with it. */
  attachments?: string[];
  /** The wake this message answers. */
  wake_id?: string;
  spilled_handle?: string | null;
  tokens_actual?: number;
  tokens_saved?: number;
  reply_to?: number | string | null;
  request_id?: string | null;
  created_at: string;
  /** Only on what an agent wrote, and only what the Hub knew then. */
  made?: Made;
}

export interface SendPayload {
  sprint: string;
  /** Agent ids, or "*" for everyone. */
  targets: string[];
  sender: string;
  text: string;
  files: string[];
}

export interface SendResponse {
  message: Message;
  deliveries: Array<{ agent_id: string; status: 'delivered' | 'waking' | 'queued'; wake_id?: string }>;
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
  /** The helper inside the owner's agent that wrote it last. */
  helper?: string;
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
  /** "overflow" is the body of a message that was too long, not a file someone shared. */
  kind: 'file' | 'overflow';
  raw_bytes: number;
  stored_bytes?: number;
  size_bytes?: number;
  compressed_bytes?: number;
  sha256?: string;
  task_id?: string | null;
  uploader?: string;
  /** Who sent it and from where, as the Hub knew it from the key. Missing on files from before 3.3 and on those a person added in the browser. */
  from?: Origin;
  /** The model of the agent that sent it, when its program said so. */
  model?: string;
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

/** Who wrote something into the memory, and where. An empty field is not known. */
export interface Origin {
  agent: string;
  computer: string;
  person: string;
  how: 'recorded' | 'saved' | 'imported' | string;
  /** The kinds of helpers that worked inside the agent in that session. Missing when it worked alone. */
  helper?: string;
}

/** Narrows the memory to one agent, computer or person. */
export type Wrote = Pick<Origin, 'agent' | 'computer' | 'person'>;

export interface MemorySession {
  id: number;
  title: string;
  prompts: number;
  notes: number;
  may_delete: boolean;
  from?: Origin;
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

/** Everything about one session. */
export interface OpenSession {
  session: MemorySession;
  prompts: UserPrompt[];
  notes: Observation[];
  summary: SessionSummary | null;
}

export interface MemoryDelete {
  observation_ids?: number[];
  prompt_ids?: number[];
  session_ids?: string[];
}

/** A note that Skein would not write any more. */
export interface ClutterNote {
  id: number;
  title: string;
  created_at_epoch: number;
  from?: Origin;
}

export interface MemorySearchResult {
  id: number;
  session_id: string;
  from?: Origin;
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
    | 'opencode'
    | 'computer'
    | 'deterministic'
    | string;
  base_url: string;
  model: string;
  /** The worker whose computer writes the notes, for the provider "computer". */
  computer?: string;
  reasoning_effort: ReasoningEffort;
  embedding_model: string;
  enable_vectors: boolean;
  daily_token_cap: number;
  /** Why the model did not write the last note. */
  problem?: string | null;
  /** For each provider, whether the Hub has a key. The keys themselves are never returned. */
  api_keys_configured?: Record<string, boolean>;
  provider_presets?: Record<
    string,
    { default_base_url: string; models: string[]; supports_effort: boolean; requires_api_key: boolean }
  >;
}

/** A computer of the owner that is ready to write the notes. */
export interface MemoryComputer {
  runner_id: string;
  name: string;
  /** The tool and its model, like "claude haiku". */
  model: string;
  /** Its hardware and how long a note takes, when it runs the model itself. */
  about: string;
}

/** The memory model on the machine of the Hub. */
export interface ServerModel {
  /** Where Ollama answers. */
  ollama: string | null;
  docker: boolean;
  /** Its processor, memory and graphics card, as far as the Hub sees them. */
  machine: string;
  threads: number;
  /** `model` writes the notes already. */
  in_use: boolean;
  memory_bytes: number | null;
  /** The model that fits this machine, and how much of it is still to be downloaded. */
  model: string | null;
  download_bytes: number | null;
  download: { model: string; completed: number; total: number; done: boolean; error: string | null } | null;
}

export type ReasoningEffort = 'off' | 'low' | 'medium' | 'high';

export interface MemoryImportCounts {
  sessions: number;
  prompts: number;
  observations: number;
  summaries: number;
}

export interface InviteScopes {
  can_read_board: boolean;
  can_post_board: boolean;
  can_claim_tasks: boolean;
  can_use_scratch: boolean;
  can_view_skills: boolean;
  can_view_git: boolean;
  can_read_plans: boolean;
  can_read_memory: boolean;
  can_wake_runners: boolean;
}

export interface Invite {
  id: string;
  project: string;
  label: string;
  token_prefix: string;
  scopes: InviteScopes;
  wire_tier: WireTier;
  max_uses: number;
  use_count: number;
  expires_at: string | null;
  last_used_at: string | null;
  status: 'active' | 'expired' | 'revoked' | string;
}

export interface CreatedInvite {
  invite: Invite;
  token: string;
  join_url: string;
  friend_prompt: string;
  /** Only when it was to be sent by email. */
  email_sent?: boolean;
  email_error?: string;
}

export interface GuestSession {
  project: string;
  project_name: string;
  default_sprint: string;
  label: string;
  scopes: InviteScopes;
  wire_tier: WireTier;
  expires_at: string | null;
  connect_url: string;
  mcp_http_url: string;
  friend_prompt: string;
}

export type AccessMode = 'external' | 'local_only' | 'ip_allowlist' | 'warp_only' | 'paused';

export interface CloudflareSettings {
  tunnel_configured: boolean;
}

interface AccessRules {
  access_mode: AccessMode;
  public_url: string;
  trusted_proxies: string[];
  ip_allowlist: string[];
  ip_blocklist: string[];
  geo_allow_countries: string[];
  geo_block_countries: string[];
  auto_ban: { enabled: boolean; max_failures: number; window_secs: number; ban_secs: number };
}

export interface AccessSettings extends AccessRules {
  caller_ip: string;
  caller_country: string;
  /** A proxy in between that the owner has not confirmed. */
  unknown_proxy: string | null;
  cloudflare: CloudflareSettings;
  recently_blocked: { ip: string; country: string; path: string; reason: string; at: string }[];
}

export interface AccessChange extends Partial<AccessRules> {
  cloudflare?: Partial<CloudflareSettings>;
  /** Save it even if it shuts out the person saving it. */
  force?: boolean;
}

export interface PublicAddressTest {
  ok: boolean;
  step: 'ok' | 'invalid_url' | 'https_required' | 'dns_failed' | 'tls_failed' | 'unreachable' | 'wrong_service';
}

export interface EmailConfig {
  enabled: boolean;
  host: string;
  port: number;
  security: 'starttls' | 'tls' | 'none';
  username: string;
  password_set: boolean;
  from_address: string;
  from_name: string;
  last_test?: { ok: boolean; at: string; message: string };
}

export interface EncryptionStatus {
  key_outside_data: boolean;
  sqlcipher_active: boolean;
  nats_encrypted: boolean;
  recovery_key_at: string | null;
  plaintext_backup_present: boolean;
}

export interface StorageSummary {
  overflow_bytes: number;
  projects: {
    slug: string;
    file_bytes: number;
    overflow_bytes: number;
    file_count: number;
    overflow_count: number;
  }[];
}

export interface MemoryTestResponse {
  ok: boolean;
  provider: string;
  model: string;
  reasoning_effort?: ReasoningEffort;
  latency_ms: number;
  detail: string;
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

// ---------------------------------------------------------------------------
// v2.0.0 Contracts (CONTRACTS.md §6)
// ---------------------------------------------------------------------------

export interface OverviewGitSummary {
  connected: boolean;
  repo_name: string;
  default_branch: string;
  current_branch: string;
  branch_count: number;
  open_pr_count: number;
  dirty_count: number;
  health_state: 'clean' | 'dirty' | 'ahead' | 'behind' | 'empty' | string;
  health_label: string;
}

export interface OverviewProjectSummary {
  slug: string;
  name: string;
  default_sprint: string;
  last_activity_at: string;
  tasks_done: number;
  tasks_total: number;
  active_agents: string[];
  skills_count: number;
  online_runners: number;
  git_summary: OverviewGitSummary | null;
}

export interface FavoriteAgent {
  agent_name: string;
  runtime: string;
  quirk_title: string;
  quirk_tagline: string;
  messages: number;
  tasks_done: number;
  tokens_saved: number;
  preferred_tier: WireTier | string;
}

export interface LifetimeSavings {
  tokens_actual: number;
  tokens_baseline: number;
  tokens_saved: number;
  saved_pct: number;
  estimated_usd_saved: number;
  polls_avoided: number;
  primary_quota_mem_tokens: number;
  zero_quota_streak: boolean;
  fun_equivalent: string;
  total_projects: number;
  total_skills: number;
  total_memories: number;
  online_runners: number;
}

export interface RecentSkillUpdate {
  skill_id: string;
  project: string;
  slug: string;
  title: string;
  version: number;
  source: 'auto_bootstrap' | 'auto_evolved' | 'user_edited' | 'agent_proposed' | string;
  status: 'active' | 'proposed' | 'archived' | string;
  change_reason: string;
  updated_at: string;
}

export interface OverviewResponse {
  generated_at: string;
  recent_project: OverviewProjectSummary | null;
  favorite_agent: FavoriteAgent | null;
  lifetime_savings: LifetimeSavings;
  projects_summary: OverviewProjectSummary[];
  recent_skill_updates: RecentSkillUpdate[];
}

/** What an agent still remembers, and what it is doing. */
export interface Conversation {
  id: string;
  /** "ready" means its program is still open, "saved" that it continues from disk. */
  state: 'working' | 'ready' | 'saved';
  last_activity_at: string;
  /** Missing when conversations never end by themselves. */
  ends_at?: string | null;
  running?: string[];
}

export interface ProjectAgent {
  project: string;
  /** One agent on one computer, such as "claude@studio-mac". */
  agent_id: string;
  computer: string;
  configured: boolean;
  state: 'awake' | 'wakeable' | 'offline';
  /** Its computer is from before version 3: nothing starts there until it is connected again. */
  connect_again?: boolean;
  /** Its computer has the program, but the owner of that computer has not turned it on for messages. */
  turned_off?: boolean;
  /** It waits for messages right now, so one is read within seconds. */
  listening?: boolean;
  /** What it does right now. Missing when the Hub does not know, it never guesses. */
  activity?: 'working' | 'idle' | 'needs_ok';
  /** The model and the effort it runs with, as its program said. Missing when nobody knows. */
  model?: string;
  effort?: string;
  /** Nobody turned it on or off yet. */
  undecided?: boolean;
  /** It runs on a computer of the person who is signed in. */
  mine?: boolean;
  /** What comes before this person's message starts it: its owner is asked, or does not want it at all. */
  before_start?: '' | 'ask' | 'never';
  /** The worker of its computer. */
  runner_id?: string;
  last_seen_at?: string;
  conversation?: Conversation | null;
  runtime: AgentRuntime;
  display_name: string;
  role_hint: string;
  enabled: boolean;
  preferred_tier: WireTier;
  added_at: string;
}

export interface ProjectSkill {
  id: string;
  project: string;
  slug: string;
  title: string;
  description: string;
  target_agents: string[];
  trigger_mode: 'always_on' | 'on_demand' | 'file_glob' | string;
  file_globs: string[];
  body_md: string;
  version: number;
  source: 'auto_bootstrap' | 'auto_evolved' | 'user_edited' | 'agent_proposed' | string;
  pinned: boolean;
  status: 'active' | 'proposed' | 'archived' | string;
  created_at: string;
  updated_at: string;
}

export interface SkillRevision {
  id: number;
  skill_id: string;
  project: string;
  version: number;
  body_md: string;
  description: string;
  change_reason: string;
  author: string;
  created_at: string;
}

export interface SkillBundleFile {
  path: string;
  runtime: string;
  content: string;
}

export interface SkillBundle {
  project: string;
  runtime: string;
  agents_md_block: string;
  files: SkillBundleFile[];
  skill_count: number;
  generated_at: string;
}

export interface HandshakeCheck {
  id: string;
  label: string;
  detail: string;
}

export interface HandshakeMissingItem {
  id: string;
  label: string;
  severity: 'required' | 'recommended' | 'optional' | string;
  scope: 'project_local' | 'global_config' | string;
  requires_user_confirmation: boolean;
  explanation: string;
  fix_command?: string | null;
  config_path_hint?: string | null;
  config_snippet?: string | null;
  copy_paste_prompt: string;
}

export interface HandshakeRecord {
  id: string;
  project: string;
  agent_name: string;
  runtime: string;
  surface: 'cli' | 'app' | 'ide' | string;
  os: string;
  status: 'needs_setup' | 'pending_approval' | 'ready_http_mcp' | 'ready' | string;
  passed: HandshakeCheck[];
  missing: HandshakeMissingItem[];
  updated_at: string;
  created_at?: string;
}

export interface ProjectHandshakesResponse {
  handshakes: HandshakeRecord[];
  mcp_http_url: string;
  connect_url: string;
  universal_prompt: string;
  gui_app_prompt: string;
}

export interface GitBranch {
  name: string;
  sha: string;
  upstream?: string;
  ahead: number;
  behind: number;
  is_current: boolean;
  last_commit_msg: string;
  last_commit_author: string;
  last_commit_at: string;
  owner_agent?: string;
}

export interface GitCommit {
  sha: string;
  short_sha: string;
  parents: string[];
  refs: string[];
  subject: string;
  author: string;
  timestamp: string;
  branch_hint?: string;
}

export interface GitPr {
  number: number;
  title: string;
  state: string;
  draft: boolean;
  head_branch: string;
  base_branch: string;
  author: string;
  url: string;
  checks_status: 'passing' | 'pending' | 'failing' | 'none' | string;
  updated_at: string;
}

export interface GitWorkstation {
  source_id: string;
  agent_name: string;
  current_branch: string;
  head_sha: string;
  dirty_total: number;
  ahead: number;
  behind: number;
  updated_at: string;
}

export interface GitDirtySummary {
  modified: number;
  untracked: number;
  staged: number;
  total: number;
}

export interface GitOverview {
  project: string;
  connected: boolean;
  repo_name: string;
  remote_url: string;
  default_branch: string;
  health_state: 'clean' | 'dirty' | 'ahead' | 'behind' | 'empty' | string;
  health_label: string;
  dirty_summary: GitDirtySummary;
  workstations: GitWorkstation[];
  branches: GitBranch[];
  commits: GitCommit[];
  open_prs: GitPr[];
  updated_at: string;
  /** GitHub, GitLab, Bitbucket, Codeberg, Azure DevOps, Gitea or Forgejo, told by the address. Empty when it does not tell. */
  service?: string;
  /** What the pages call the repo: the owner's own word, or the service, or "Repo". */
  label?: string;
}

/** An agent asks whether it may use a tool. Only the person whose computer it runs on can answer, once. */
export interface Approval {
  id: string;
  agent_id: string;
  agent_name: string;
  computer: string;
  tool: string;
  /** The exact command or file. Empty for everybody who cannot answer. */
  detail: string;
  /** Skein started this agent: it has no window, so without an answer here it is a no. */
  started: boolean;
  expires_at_epoch: number;
  /** The person who is signed in can answer it. */
  mine: boolean;
}

/** What happens when other people want this person's agents to work. */
export type LendMode = 'ask' | 'allow' | 'never';
export type LendAnswer = 'once' | 'session' | 'no';

/** Somebody who may give an agent of this person work until the session ends. */
export interface Lent {
  agent_id: string;
  person: string;
}

/** Somebody else's message that waits for the OK of the person whose agent it is for. */
export interface LendAsk {
  id: string;
  agent_id: string;
  agent: string;
  /** Who asks. */
  person: string;
  /** What the message is from: the person, or an agent of theirs. */
  sender: string;
  text: string;
  conversation_id: string;
  created_at: string;
}

export interface WakeRunner {
  runner_id: string;
  name: string;
  os: 'windows' | 'macos' | 'linux' | string;
  device_fp: string;
  projects: string[];
  /** In the list of one project: the agents that messages may start there. */
  agents: string[];
  /** Everything the computer has and allows, turned on or not. */
  found?: string[];
  mine?: boolean;
  transport: 'nats' | 'wss' | 'http' | string;
  status: 'online' | 'busy' | 'offline' | string;
  is_online?: boolean;
  last_heartbeat: string;
  created_at?: string;
}

export interface WakeRequest {
  id: string;
  project: string;
  sprint: string;
  target_agent: string;
  target_agent_id?: string;
  runner_id: string;
  requested_by: string;
  prompt: string;
  resume_session_id?: string;
  status: 'asking' | 'queued' | 'dispatched' | 'running' | 'completed' | 'failed' | 'rejected' | string;
  result_note: string;
  created_at: string;
  updated_at: string;
}

/** One thing an agent thought or did while it worked on an answer. */
export interface WorkStep {
  /** Counts up. The same number again replaces the step. */
  n: number;
  kind: 'thinking' | 'tool' | 'text';
  tool?: string;
  text: string;
  done: boolean;
}

/** The link for viewers of a stream. */
export interface ViewerLink {
  enabled: boolean;
  delay_secs: number;
  show_work: boolean;
  show_files: boolean;
  /** Empty while there was never a link. */
  token_prefix: string;
  /** Viewers see nothing from before. */
  started_at: string;
  /** Only in the answer that made the link. */
  watch_url?: string;
}

/** What a viewer gets. */
export interface WatchSnapshot {
  project_name: string;
  delay_secs: number;
  agents: Array<{ display_name: string; runtime: string; working: boolean }>;
  messages: Array<{ id: string; sender: string; sender_type: string; text: string; created_at: string }>;
  files?: Array<{ filename: string; raw_bytes: number }>;
  activity?: Array<{ wake_id: string; agent: string; steps: WorkStep[] }>;
}

export interface ProjectSettings {
  project: string;
  name: string;
  default_sprint: string;
  description: string;
  detected_stack: string[];
  skill_evolve_mode: 'auto' | 'suggest' | 'manual' | string;
  sync_agents_md: boolean;
  auto_bootstrap_skills: boolean;
  wire_tier: WireTier;
  auto_spill: boolean;
  git_remote_url: string;
  git_default_branch: string;
  github_token_configured: boolean;
  /** The owner's own word for the place the repo lives at. Empty: the name its address tells. */
  repo_label?: string;
  updated_at: string;
}

export interface WireConfig {
  default_tier: WireTier;
  auto_spill: boolean;
  max_msgs_per_5min: number;
  max_tokens_per_hour: number;
  cooldown_secs: number;
}

export interface ProjectImportCounts {
  agents: number;
  tasks: number;
  plans: number;
  skills: number;
  messages: number;
  sessions: number;
  prompts: number;
  observations: number;
  summaries: number;
}

export interface ProjectImportResult {
  project: Project;
  counts: ProjectImportCounts;
}

export interface WsEnvelope {
  type:
    | 'message'
    | 'task'
    | 'agent_activity'
    | 'metrics'
    | 'scratch'
    | 'memory'
    | 'device'
    | 'audit'
    | 'handshake_updated'
    | 'wake_updated'
    | 'runner_updated'
    | 'skill_updated'
    | 'agents_updated'
    | 'git_updated'
    | 'settings_updated'
    | string;
  project?: string;
  data: unknown;
}
