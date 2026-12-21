import type {
  AgentRuntime,
  AuditEvent,
  CreateProjectPayload,
  DeviceRecord,
  GitOverview,
  HealthResponse,
  HubInfo,
  MemoryConfig,
  MemorySearchResult,
  MemorySession,
  MemoryTestResponse,
  Message,
  MetricsSnapshot,
  Observation,
  OverviewResponse,
  PlanMeta,
  PlanSection,
  PlanSectionContent,
  PostMessagePayload,
  PostMessageResponse,
  PresenceEntry,
  Project,
  ProjectAgent,
  ProjectHandshakesResponse,
  ProjectSettings,
  ProjectSkill,
  ScratchConfig,
  ScratchObject,
  SessionSummary,
  SkillBundle,
  SkillRevision,
  Task,
  UserPrompt,
  WakeRequest,
  WakeResponse,
  WakeRunner,
  WireConfig,
  WireTier,
  WsEnvelope,
} from './types';
import { normalizeHandle } from './utils';

export class ApiError extends Error {
  status: number;
  code?: string;
  details?: Record<string, unknown>;

  constructor(
    status: number,
    message: string,
    code?: string,
    details?: Record<string, unknown>
  ) {
    super(message);
    this.status = status;
    this.code = code;
    this.details = details;
  }
}

const KEY_STORAGE = 'skein_api_key';
const FP_STORAGE = 'skein_device_fp';

export function getStoredAuth(): { apiKey: string; deviceFp: string } {
  try {
    return {
      apiKey: localStorage.getItem(KEY_STORAGE) || '',
      deviceFp: localStorage.getItem(FP_STORAGE) || '',
    };
  } catch {
    return { apiKey: '', deviceFp: '' };
  }
}

export function setStoredAuth(apiKey: string, deviceFp: string): void {
  try {
    if (apiKey) localStorage.setItem(KEY_STORAGE, apiKey);
    else localStorage.removeItem(KEY_STORAGE);
    if (deviceFp) localStorage.setItem(FP_STORAGE, deviceFp);
    else localStorage.removeItem(FP_STORAGE);
  } catch {
    // Ignore storage quota errors
  }
}

function buildHeaders(extra?: Record<string, string>): HeadersInit {
  const { apiKey, deviceFp } = getStoredAuth();
  const headers: Record<string, string> = { ...(extra || {}) };
  if (apiKey) headers['X-Skein-Key'] = apiKey;
  if (deviceFp) headers['X-Device-FP'] = deviceFp;
  return headers;
}

async function requestJson<T>(path: string, init?: RequestInit): Promise<T> {
  const headers = buildHeaders({
    ...(init?.body && typeof init.body === 'string'
      ? { 'Content-Type': 'application/json' }
      : {}),
    ...((init?.headers as Record<string, string>) || {}),
  });
  const res = await fetch(path, { ...init, headers });
  if (res.status === 204) return undefined as T;
  const text = await res.text();
  let parsed: Record<string, unknown> = {};
  if (text) {
    try {
      parsed = JSON.parse(text) as Record<string, unknown>;
    } catch {
      if (!res.ok) throw new ApiError(res.status, text || res.statusText);
      return text as unknown as T;
    }
  }
  if (!res.ok) {
    throw new ApiError(
      res.status,
      String(parsed.error || res.statusText || 'Request failed'),
      parsed.code ? String(parsed.code) : undefined,
      parsed
    );
  }
  return parsed as T;
}

async function requestText(path: string): Promise<string> {
  const res = await fetch(path, { headers: buildHeaders() });
  const text = await res.text();
  if (!res.ok) {
    throw new ApiError(res.status, text || res.statusText);
  }
  return text;
}

const enc = encodeURIComponent;

export const api = {
  // 5.1 System & Info
  health: () => requestJson<HealthResponse>('/healthz'),
  info: () => requestJson<HubInfo>('/api/v1/info'),

  // 5.2 Projects & Sprints
  listProjects: () => requestJson<{ projects: Project[] }>('/api/v1/projects'),
  createProject: (body: CreateProjectPayload) =>
    requestJson<{ project: Project; agents?: ProjectAgent[]; skills_bootstrapped?: number }>(
      '/api/v1/projects',
      {
        method: 'POST',
        body: JSON.stringify(body),
      }
    ),
  getKickoff: (project: string, sprint: string) =>
    requestText(`/api/v1/projects/${enc(project)}/kickoff?sprint=${enc(sprint)}`),

  // 5.3 Messages & Sync
  listMessages: (project: string, sprint: string, after = 0, limit = 150) =>
    requestJson<{ messages: Message[]; cursor: number }>(
      `/api/v1/projects/${enc(project)}/messages?sprint=${enc(sprint)}&after=${after}&limit=${limit}&mode=full`
    ),
  postMessage: (project: string, payload: PostMessagePayload) =>
    requestJson<PostMessageResponse>(`/api/v1/projects/${enc(project)}/messages`, {
      method: 'POST',
      body: JSON.stringify(payload),
    }),

  // 5.4 Live Tasks
  listTasks: (project: string, sprint: string) =>
    requestJson<{ tasks: Task[] }>(
      `/api/v1/projects/${enc(project)}/tasks?sprint=${enc(sprint)}`
    ),
  upsertTask: (
    project: string,
    payload: Partial<Task> & { id: string; title: string; sprint: string }
  ) =>
    requestJson<{ task: Task }>(`/api/v1/projects/${enc(project)}/tasks`, {
      method: 'POST',
      body: JSON.stringify(payload),
    }),
  patchTask: (
    project: string,
    taskId: string,
    payload: Partial<Task> & { expected_revision?: number }
  ) =>
    requestJson<{ task: Task }>(
      `/api/v1/projects/${enc(project)}/tasks/${enc(taskId)}`,
      {
        method: 'PATCH',
        body: JSON.stringify(payload),
      }
    ),

  // 5.5 Presence
  listPresence: (project: string) =>
    requestJson<{ agents: PresenceEntry[] }>(
      `/api/v1/projects/${enc(project)}/presence`
    ),

  // 5.6 Token-Savings Metrics
  getMetrics: (project?: string) =>
    requestJson<MetricsSnapshot>(
      project ? `/api/v1/projects/${enc(project)}/metrics` : '/api/v1/metrics'
    ),

  // 5.7 Flexible Scratch Pool
  getScratchConfig: () => requestJson<ScratchConfig>('/api/v1/scratch/config'),
  updateScratchConfig: (body: { max_bytes?: number; default_ttl_secs?: number }) =>
    requestJson<ScratchConfig>('/api/v1/scratch/config', {
      method: 'PATCH',
      body: JSON.stringify(body),
    }),
  listScratch: (project: string) =>
    requestJson<{ objects: ScratchObject[]; used_bytes: number; max_bytes: number }>(
      `/api/v1/projects/${enc(project)}/scratch`
    ),
  uploadScratch: async (
    project: string,
    file: File | Blob,
    opts: {
      filename: string;
      task_id?: string;
      uploader?: string;
      ttl_secs?: number;
      pin?: boolean;
    }
  ): Promise<{ object: ScratchObject; handle: string }> => {
    const q = new URLSearchParams();
    q.set('filename', opts.filename);
    if (opts.task_id) q.set('task_id', opts.task_id);
    if (opts.uploader) q.set('uploader', opts.uploader);
    if (opts.ttl_secs) q.set('ttl_secs', String(opts.ttl_secs));
    if (opts.pin) q.set('pin', 'true');
    const res = await fetch(`/api/v1/projects/${enc(project)}/scratch?${q.toString()}`, {
      method: 'POST',
      headers: buildHeaders({
        'Content-Type': 'application/octet-stream',
        'X-Filename': opts.filename,
      }),
      body: file,
    });
    const text = await res.text();
    let parsed: Record<string, unknown> = {};
    try {
      parsed = JSON.parse(text) as Record<string, unknown>;
    } catch {
      // ignore
    }
    if (!res.ok) {
      throw new ApiError(
        res.status,
        String(parsed.error || text || res.statusText),
        parsed.code ? String(parsed.code) : undefined
      );
    }
    return parsed as unknown as { object: ScratchObject; handle: string };
  },
  scratchDownloadUrl: (project: string, handle: string) =>
    `/api/v1/projects/${enc(project)}/scratch/${enc(normalizeHandle(handle))}`,
  fetchScratchPreview: async (project: string, handle: string): Promise<string> => {
    const res = await fetch(
      `/api/v1/projects/${enc(project)}/scratch/${enc(normalizeHandle(handle))}`,
      { headers: buildHeaders() }
    );
    if (!res.ok) throw new ApiError(res.status, `Could not read ${handle}`);
    const buf = await res.arrayBuffer();
    const slice = buf.slice(0, 65536);
    const text = new TextDecoder('utf-8', { fatal: false }).decode(slice);
    return buf.byteLength > 65536
      ? `${text}\n\n... [truncated preview — download for full ${buf.byteLength} bytes]`
      : text;
  },
  toggleScratchPin: (project: string, handle: string, pinned: boolean) =>
    requestJson<{ object: ScratchObject }>(
      `/api/v1/projects/${enc(project)}/scratch/${enc(normalizeHandle(handle))}/pin`,
      {
        method: 'PATCH',
        body: JSON.stringify({ pinned }),
      }
    ),
  deleteScratch: (project: string, handle: string) =>
    requestJson<void>(
      `/api/v1/projects/${enc(project)}/scratch/${enc(normalizeHandle(handle))}`,
      { method: 'DELETE' }
    ),

  // 5.8 Plans
  listPlans: (project: string, sprint?: string) =>
    requestJson<{ plans: PlanMeta[] }>(
      `/api/v1/projects/${enc(project)}/plans${sprint ? `?sprint=${enc(sprint)}` : ''}`
    ),
  uploadPlan: (
    project: string,
    payload: { sprint: string; title: string; format: 'md' | 'html'; content: string }
  ) =>
    requestJson<{ plan: PlanMeta; toc: PlanSection[] }>(
      `/api/v1/projects/${enc(project)}/plans`,
      {
        method: 'POST',
        body: JSON.stringify(payload),
      }
    ),
  getPlanRaw: (project: string, planId: string) =>
    requestText(`/api/v1/projects/${enc(project)}/plans/${enc(planId)}`),
  getPlanToc: (project: string, planId: string) =>
    requestJson<{ plan: PlanMeta; sections: PlanSection[] }>(
      `/api/v1/projects/${enc(project)}/plans/${enc(planId)}/toc`
    ),
  getPlanSection: (project: string, planId: string, slug: string) =>
    requestJson<PlanSectionContent>(
      `/api/v1/projects/${enc(project)}/plans/${enc(planId)}/sections/${enc(slug)}`
    ),

  // 5.9 Memory Explorer & BYOM Config
  listSessions: (project: string, limit = 30) =>
    requestJson<{ sessions: MemorySession[] }>(
      `/api/v1/projects/${enc(project)}/memory/sessions?limit=${limit}`
    ),
  listPrompts: (project: string, sessionId = '', limit = 60) =>
    requestJson<{ prompts: UserPrompt[] }>(
      `/api/v1/projects/${enc(project)}/memory/prompts?limit=${limit}${
        sessionId ? `&session_id=${enc(sessionId)}` : ''
      }`
    ),
  searchMemory: (project: string, q: string, type = '', limit = 30) =>
    requestJson<{ results: MemorySearchResult[] }>(
      `/api/v1/projects/${enc(project)}/memory/search?q=${enc(q)}&limit=${limit}${
        type ? `&type=${enc(type)}` : ''
      }`
    ),
  memoryTimeline: (project: string, anchorId: number, before = 5, after = 5) =>
    requestJson<{
      items?: MemorySearchResult[];
      timeline?: MemorySearchResult[];
      observations?: Observation[];
    }>(
      `/api/v1/projects/${enc(project)}/memory/timeline?anchor_id=${anchorId}&before=${before}&after=${after}`
    ),
  fetchMemory: (
    project: string,
    payload: {
      observation_ids?: number[];
      summary_ids?: number[];
      prompt_ids?: number[];
    }
  ) =>
    requestJson<{
      observations?: Observation[];
      summaries?: SessionSummary[];
      prompts?: UserPrompt[];
    }>(`/api/v1/projects/${enc(project)}/memory/fetch`, {
      method: 'POST',
      body: JSON.stringify(payload),
    }),
  listSummaries: (project: string, limit = 25) =>
    requestJson<{ summaries: SessionSummary[] }>(
      `/api/v1/projects/${enc(project)}/memory/summaries?limit=${limit}`
    ),
  getMemoryConfig: () => requestJson<MemoryConfig>('/api/v1/memory/config'),
  updateMemoryConfig: (payload: Partial<MemoryConfig>) =>
    requestJson<MemoryConfig>('/api/v1/memory/config', {
      method: 'PATCH',
      body: JSON.stringify(payload),
    }),
  testMemoryConnection: (payload?: { provider?: string; base_url?: string; model?: string }) =>
    requestJson<MemoryTestResponse>('/api/v1/memory/test', {
      method: 'POST',
      body: JSON.stringify(payload || {}),
    }),

  // 5.10 Phase-5 Admin Endpoints
  listDevices: () => requestJson<{ devices: DeviceRecord[] }>('/api/v1/admin/devices'),
  approveDevice: (
    id: string,
    payload: { projects: string[]; wire_tier: WireTier; allow_t3: boolean }
  ) =>
    requestJson<{ device: DeviceRecord; api_key: string; nats_jwt: string }>(
      `/api/v1/admin/devices/${enc(id)}/approve`,
      { method: 'POST', body: JSON.stringify(payload) }
    ),
  revokeDevice: (id: string) =>
    requestJson<{ device: DeviceRecord }>(`/api/v1/admin/devices/${enc(id)}/revoke`, {
      method: 'POST',
    }),
  listAudit: (project = '', limit = 100) =>
    requestJson<{ events: AuditEvent[] }>(
      `/api/v1/admin/audit?limit=${limit}${project ? `&project=${enc(project)}` : ''}`
    ),

  // -------------------------------------------------------------------------
  // 6. v2.0.0 Endpoints
  // -------------------------------------------------------------------------

  // 6.1 Quirky Cross-Project Overview
  getOverview: () => requestJson<OverviewResponse>('/api/v1/overview'),

  // 6.2 Project Agent Roster
  listProjectAgents: (project: string) =>
    requestJson<{ agents: ProjectAgent[] }>(`/api/v1/projects/${enc(project)}/agents`),
  replaceProjectAgents: (
    project: string,
    agents: Array<{
      runtime: AgentRuntime;
      display_name: string;
      role_hint?: string;
      enabled?: boolean;
      preferred_tier?: WireTier;
    }>
  ) =>
    requestJson<{ agents: ProjectAgent[]; skills_added?: ProjectSkill[] }>(
      `/api/v1/projects/${enc(project)}/agents`,
      {
        method: 'PUT',
        body: JSON.stringify({ agents }),
      }
    ),
  addProjectAgent: (
    project: string,
    agent: {
      runtime: AgentRuntime;
      display_name: string;
      role_hint?: string;
      preferred_tier?: WireTier;
    }
  ) =>
    requestJson<{ agent: ProjectAgent; skills_added?: ProjectSkill[] }>(
      `/api/v1/projects/${enc(project)}/agents`,
      {
        method: 'POST',
        body: JSON.stringify(agent),
      }
    ),
  removeProjectAgent: (project: string, runtime: string) =>
    requestJson<{ removed: string; agents: ProjectAgent[] }>(
      `/api/v1/projects/${enc(project)}/agents/${enc(runtime)}`,
      { method: 'DELETE' }
    ),

  // 6.3 Canonical Project Skills & Revisions
  listSkills: (project: string, agent = '', status = '') => {
    const q = new URLSearchParams();
    if (agent) q.set('agent', agent);
    if (status) q.set('status', status);
    const qs = q.toString();
    return requestJson<{ skills: ProjectSkill[] }>(
      `/api/v1/projects/${enc(project)}/skills${qs ? `?${qs}` : ''}`
    );
  },
  createSkill: (
    project: string,
    payload: {
      slug?: string;
      title: string;
      description: string;
      target_agents?: string[];
      trigger_mode?: string;
      file_globs?: string[];
      body_md: string;
      source?: string;
      author?: string;
      change_reason?: string;
    }
  ) =>
    requestJson<{ skill: ProjectSkill }>(`/api/v1/projects/${enc(project)}/skills`, {
      method: 'POST',
      body: JSON.stringify(payload),
    }),
  patchSkill: (
    project: string,
    skillId: string,
    payload: Partial<{
      title: string;
      description: string;
      target_agents: string[];
      trigger_mode: string;
      file_globs: string[];
      body_md: string;
      pinned: boolean;
      status: string;
      change_reason: string;
      author: string;
    }>
  ) =>
    requestJson<{ skill: ProjectSkill }>(
      `/api/v1/projects/${enc(project)}/skills/${enc(skillId)}`,
      {
        method: 'PATCH',
        body: JSON.stringify(payload),
      }
    ),
  deleteSkill: (project: string, skillId: string) =>
    requestJson<void>(`/api/v1/projects/${enc(project)}/skills/${enc(skillId)}`, {
      method: 'DELETE',
    }),
  listSkillRevisions: (project: string, skillId: string) =>
    requestJson<{ revisions: SkillRevision[] }>(
      `/api/v1/projects/${enc(project)}/skills/${enc(skillId)}/revisions`
    ),
  revertSkill: (project: string, skillId: string, version: number, author = 'user') =>
    requestJson<{ skill: ProjectSkill }>(
      `/api/v1/projects/${enc(project)}/skills/${enc(skillId)}/revert`,
      {
        method: 'POST',
        body: JSON.stringify({ version, author }),
      }
    ),
  bootstrapSkills: (
    project: string,
    payload?: { detected_stack?: string[]; description?: string; force?: boolean }
  ) =>
    requestJson<{ skills: ProjectSkill[]; created_count: number }>(
      `/api/v1/projects/${enc(project)}/skills/bootstrap`,
      {
        method: 'POST',
        body: JSON.stringify(payload || {}),
      }
    ),
  evolveSkills: (project: string, reason = 'manual UI trigger') =>
    requestJson<{ evolved: ProjectSkill[]; mode: string; note: string }>(
      `/api/v1/projects/${enc(project)}/skills/evolve`,
      {
        method: 'POST',
        body: JSON.stringify({ reason }),
      }
    ),
  getSkillBundle: (project: string, runtime = 'all') =>
    requestJson<SkillBundle>(
      `/api/v1/projects/${enc(project)}/skills/bundle?runtime=${enc(runtime)}`
    ),

  // 6.4 Self-Negotiating Agent Handshake
  getConnectInstructions: (project: string) =>
    requestText(`/connect?project=${enc(project)}`),
  listHandshakes: (project: string) =>
    requestJson<ProjectHandshakesResponse>(`/api/v1/projects/${enc(project)}/handshakes`),

  // 6.6 Client-Pushed Visual Git & PR Telemetry
  getGitOverview: (project: string) =>
    requestJson<GitOverview>(`/api/v1/projects/${enc(project)}/git`),
  refreshGitPrs: (project: string) =>
    requestJson<{ git: GitOverview; github_fetched: boolean; note: string }>(
      `/api/v1/projects/${enc(project)}/git/refresh`,
      { method: 'POST', body: JSON.stringify({}) }
    ),

  // 6.7 Outbound skein runner & Remote Wake
  listRunners: (project: string) =>
    requestJson<{ runners: WakeRunner[] }>(`/api/v1/projects/${enc(project)}/runners`),
  listWakes: (project: string, limit = 30) =>
    requestJson<{ wakes: WakeRequest[] }>(
      `/api/v1/projects/${enc(project)}/wakes?limit=${limit}`
    ),
  dispatchWake: (
    project: string,
    payload: {
      sprint?: string;
      target_agent: string;
      requested_by?: string;
      prompt: string;
      resume_session_id?: string;
      post_to_board?: boolean;
    }
  ) =>
    requestJson<WakeResponse>(`/api/v1/projects/${enc(project)}/wake`, {
      method: 'POST',
      body: JSON.stringify(payload),
    }),

  // 6.8 Dedicated Settings & Wire Guardrails
  getProjectSettings: (project: string) =>
    requestJson<ProjectSettings>(`/api/v1/projects/${enc(project)}/settings`),
  updateProjectSettings: (
    project: string,
    payload: Partial<
      Omit<ProjectSettings, 'project' | 'github_token_configured' | 'updated_at'> & {
        github_token?: string;
      }
    >
  ) =>
    requestJson<ProjectSettings>(`/api/v1/projects/${enc(project)}/settings`, {
      method: 'PATCH',
      body: JSON.stringify(payload),
    }),
  getWireConfig: () => requestJson<WireConfig>('/api/v1/wire/config'),
  updateWireConfig: (payload: Partial<WireConfig>) =>
    requestJson<WireConfig>('/api/v1/wire/config', {
      method: 'PATCH',
      body: JSON.stringify(payload),
    }),
};

export type LiveTransportState = 'ws' | 'sse' | 'reconnecting' | 'offline';

const SSE_EVENT_TYPES = [
  'message',
  'task',
  'presence',
  'metrics',
  'scratch',
  'memory',
  'device',
  'handshake_updated',
  'wake_updated',
  'runner_updated',
  'skill_updated',
  'agents_updated',
  'git_updated',
  'settings_updated',
];

/**
 * Connects to Skein's real-time stream:
 *   1. Native WebSocket (/ws?project=...&sprint=...)
 *   2. Automatic fallback to Server-Sent Events (/api/v1/projects/:p/events)
 */
export class LiveStreamClient {
  private ws: WebSocket | null = null;
  private sse: EventSource | null = null;
  private closed = false;
  private reconnectTimer: number | null = null;
  private wsFailures = 0;

  constructor(
    private project: string,
    private sprint: string,
    private onEvent: (env: WsEnvelope) => void,
    private onState: (state: LiveTransportState) => void
  ) {}

  start(): void {
    this.closed = false;
    this.connectWs();
  }

  stop(): void {
    this.closed = true;
    if (this.reconnectTimer !== null) {
      window.clearTimeout(this.reconnectTimer);
      this.reconnectTimer = null;
    }
    if (this.ws) {
      this.ws.close();
      this.ws = null;
    }
    if (this.sse) {
      this.sse.close();
      this.sse = null;
    }
  }

  private connectWs(): void {
    if (this.closed) return;
    this.onState('reconnecting');
    const proto = window.location.protocol === 'https:' ? 'wss:' : 'ws:';
    const url = `${proto}//${window.location.host}/ws?project=${enc(this.project)}&sprint=${enc(
      this.sprint
    )}`;

    try {
      const ws = new WebSocket(url);
      this.ws = ws;
      let opened = false;

      ws.onopen = () => {
        opened = true;
        this.wsFailures = 0;
        this.onState('ws');
      };

      ws.onmessage = (evt) => {
        try {
          const parsed = JSON.parse(String(evt.data)) as WsEnvelope;
          if (parsed && parsed.type) {
            this.onEvent(parsed);
          }
        } catch {
          // ignore keepalive frames
        }
      };

      ws.onerror = () => {
        ws.close();
      };

      ws.onclose = () => {
        if (this.closed) return;
        this.ws = null;
        if (!opened) {
          this.wsFailures += 1;
        }
        if (this.wsFailures >= 1) {
          this.connectSse();
        } else {
          this.scheduleReconnect(() => this.connectWs(), 2000);
        }
      };
    } catch {
      this.connectSse();
    }
  }

  private connectSse(): void {
    if (this.closed) return;
    if (typeof EventSource === 'undefined') {
      this.onState('offline');
      return;
    }
    this.onState('reconnecting');
    const url = `/api/v1/projects/${enc(this.project)}/events?sprint=${enc(this.sprint)}`;
    const sse = new EventSource(url);
    this.sse = sse;

    sse.onopen = () => {
      this.onState('sse');
    };

    for (const evtType of SSE_EVENT_TYPES) {
      sse.addEventListener(evtType, (ev) => {
        try {
          const parsed = JSON.parse((ev as MessageEvent).data);
          this.onEvent({ type: evtType, data: parsed });
        } catch {
          // ignore malformed event
        }
      });
    }

    sse.onmessage = (ev) => {
      try {
        const parsed = JSON.parse(ev.data) as WsEnvelope;
        if (parsed && parsed.type) this.onEvent(parsed);
      } catch {
        // ignore
      }
    };

    sse.onerror = () => {
      if (this.closed) return;
      sse.close();
      this.sse = null;
      this.onState('offline');
      this.scheduleReconnect(() => this.connectWs(), 4000);
    };
  }

  private scheduleReconnect(fn: () => void, ms: number): void {
    if (this.closed) return;
    if (this.reconnectTimer !== null) window.clearTimeout(this.reconnectTimer);
    this.reconnectTimer = window.setTimeout(fn, ms);
  }
}
