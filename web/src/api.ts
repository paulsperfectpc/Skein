import type {
  BackupContents,
  AccessChange,
  AccessSettings,
  AgentRuntime,
  AuditEvent,
  Computer,
  CreateProjectPayload,
  CreatedInvite,
  DeviceRecord,
  DeviceSignIn,
  EmailConfig,
  EncryptionStatus,
  GitOverview,
  GuestSession,
  HealthResponse,
  HubInfo,
  Invite,
  InviteScopes,
  MemoryComputer,
  MemoryConfig,
  MemoryImportCounts,
  ClutterNote,
  MemoryDelete,
  MemorySearchResult,
  OpenSession,
  MemorySession,
  MemoryTestResponse,
  Message,
  MetricsSnapshot,
  OverviewResponse,
  Person,
  PlanMeta,
  PlanSection,
  PlanSectionContent,
  Project,
  ProjectAccess,
  ProjectAgent,
  ProjectHandshakesResponse,
  ProjectImportResult,
  ProjectSettings,
  ProjectSkill,
  PublicAddressTest,
  ScratchConfig,
  ScratchObject,
  SendPayload,
  SendResponse,
  ServerModel,
  SetupSecrets,
  SignInProvider,
  SkillBundle,
  SkillRevision,
  StorageSummary,
  Task,
  Wrote,
  UserSummary,
  ViewerLink,
  Approval,
  LendAnswer,
  LendAsk,
  LendMode,
  Lent,
  WakeRequest,
  WakeRunner,
  WebSession,
  WireConfig,
  WireTier,
  WorkStep,
  WsEnvelope,
} from './types';
import { getInvite, isGuestPage } from './guest';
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

/** An account replaces the key this browser may have kept. Both at once would make signing out useless. */
export const forgetKey = () => setStoredAuth('', getStoredAuth().deviceFp);

function buildHeaders(path: string, extra?: Record<string, string>): HeadersInit {
  const headers: Record<string, string> = { ...(extra || {}) };
  if (isGuestPage) {
    if (SIGN_IN_PATHS.test(path)) return headers;
    headers['X-Skein-Invite'] = getInvite();
    return headers;
  }
  const { apiKey, deviceFp } = getStoredAuth();
  if (apiKey) headers['X-Skein-Key'] = apiKey;
  if (deviceFp) headers['X-Device-FP'] = deviceFp;
  return headers;
}

/** The sign-in page calls these itself and shows their errors. */
const SIGN_IN_PATHS = /^\/api\/v1\/(auth|setup|info|me|invites\/accept)(\/|$)/;

/** Sends the caller's key, and tells the page when the Hub does not accept it. */
async function hubFetch(path: string, init?: RequestInit): Promise<Response> {
  const res = await fetch(path, {
    ...init,
    headers: buildHeaders(path, init?.headers as Record<string, string>),
  });
  if (res.status !== 401 || SIGN_IN_PATHS.test(path)) return res;
  if (!isGuestPage) window.dispatchEvent(new Event('skein-signed-out'));
  else {
    const body = await res.clone().json().catch(() => ({}));
    window.dispatchEvent(
      new CustomEvent('skein-guest-ended', { detail: body.error || 'This guest key no longer works.' })
    );
  }
  return res;
}

async function requestJson<T>(path: string, init?: RequestInit): Promise<T> {
  const headers = {
    ...(init?.body && typeof init.body === 'string'
      ? { 'Content-Type': 'application/json' }
      : {}),
    ...((init?.headers as Record<string, string>) || {}),
  };
  const res = await hubFetch(path, { ...init, headers });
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
  const res = await hubFetch(path);
  const text = await res.text();
  if (!res.ok) {
    throw new ApiError(res.status, text || res.statusText);
  }
  return text;
}

const enc = encodeURIComponent;

const send = <T>(method: string, path: string, body?: unknown) =>
  requestJson<T>(path, { method, body: body === undefined ? undefined : JSON.stringify(body) });
const post = <T>(path: string, body: unknown) => send<T>('POST', path, body);

export const api = {
  // 5.1 System & Info
  health: () => requestJson<HealthResponse>('/healthz'),
  info: () => requestJson<HubInfo>('/api/v1/info'),

  // Setup and sign-in. The Hub keeps the session in a cookie this page cannot read.
  setupClaim: (code: string) => post<{ ok: boolean }>('/api/v1/setup/claim', { code }),
  setupSecrets: () => post<SetupSecrets>('/api/v1/setup/secrets', {}),
  setupFinish: (body: { recovery_key_end: string; name: string; password: string }) =>
    post<{ user: UserSummary }>('/api/v1/setup/finish', body),
  // A new Hub from a full backup. The file goes up in pieces, and a piece may be sent twice.
  restoreBegin: (body: { recovery_key_end: string; password: string }) =>
    post<{ piece_bytes: number }>('/api/v1/setup/restore', body),
  restorePiece: (number: number, part: Blob) =>
    requestJson<{ next: number; complete: boolean; contents: BackupContents | null }>(`/api/v1/setup/restore/${number}`, {
      method: 'PUT',
      headers: { 'Content-Type': 'application/octet-stream' },
      body: part,
    }),
  restoreFinish: () =>
    post<{ user: UserSummary; contents: BackupContents; missing_files: string[] }>('/api/v1/setup/restore/finish', {}),
  createBackup: (password: string) => post<{ url: string; contents: BackupContents }>('/api/v1/backup', { password }),
  signIn: (name: string, password: string) => post<{ user: UserSummary }>('/api/v1/auth/password', { name, password }),
  signInBackup: (password: string) => post<{ user: UserSummary }>('/api/v1/auth/backup', { password }),
  signOut: () => post<void>('/api/v1/auth/sign-out', {}),
  me: () => requestJson<{ user: UserSummary; choose_memory?: boolean; choose_computer?: boolean }>('/api/v1/me'),
  startDeviceSignIn: () => post<DeviceSignIn>('/api/v1/auth/github/device', {}),
  pollDeviceSignIn: (flow: string) =>
    post<{ user?: UserSummary; status?: string }>(`/api/v1/auth/github/device/${enc(flow)}`, {}),

  // My account
  renameMe: (name: string) => send<{ user: UserSummary }>('PATCH', '/api/v1/me', { name }),
  changePassword: (body: { current?: string; new: string }) => post<void>('/api/v1/me/password', body),
  unlinkProvider: (provider: string) => send<void>('DELETE', `/api/v1/me/identities/${enc(provider)}`),
  listMySessions: () => requestJson<{ sessions: WebSession[] }>('/api/v1/me/sessions'),
  /** Without an id: every session but this one. */
  endSession: (id?: string) => send<void>('DELETE', `/api/v1/me/sessions${id ? `/${enc(id)}` : ''}`),
  backgroundUrl: (version: string) => `/api/v1/me/background?v=${enc(version)}`,
  setBackground: (picture: Blob) =>
    requestJson<{ user: UserSummary }>('/api/v1/me/background', { method: 'PUT', body: picture }),
  removeBackground: () => send<{ user: UserSummary }>('DELETE', '/api/v1/me/background'),

  // Accounts of this Hub, owner only
  getSignInSettings: () =>
    requestJson<{ public_url: string; providers: SignInProvider[] }>('/api/v1/settings/sign-in'),
  saveProvider: (id: string, body: { enabled: boolean; client_id: string; secret?: string; tenant?: string }) =>
    send<{ provider: SignInProvider }>('PUT', `/api/v1/settings/sign-in/${enc(id)}`, body),
  testProvider: (id: string) => post<{ url: string }>(`/api/v1/settings/sign-in/${enc(id)}/test`, {}),
  listPeople: () => requestJson<{ people: Person[]; invites: Invite[] }>('/api/v1/people'),
  updatePerson: (id: string, projects: ProjectAccess[]) =>
    send<{ person: Person }>('PATCH', `/api/v1/people/${enc(id)}`, { projects }),
  removePerson: (id: string) => send<void>('DELETE', `/api/v1/people/${enc(id)}`),
  acceptInvite: (body: { token: string; name?: string; password?: string }) =>
    post<{ user: UserSummary; project: string }>('/api/v1/invites/accept', body),
  acceptInviteWith: (token: string, provider: string) =>
    post<{ url: string }>('/api/v1/invites/accept/oauth', { token, provider }),

  // Access from outside, encryption and storage, owner only
  getAccess: () => requestJson<AccessSettings>('/api/v1/settings/access'),
  updateAccess: (change: AccessChange) => send<AccessSettings>('PATCH', '/api/v1/settings/access', change),
  unblock: (ip: string, allow: boolean) =>
    post<AccessSettings>('/api/v1/settings/access/unblock', { ip, add_to_allowlist: allow }),
  testPublicAddress: (public_url: string) =>
    post<PublicAddressTest>('/api/v1/settings/access/test-public', { public_url }),
  getEmail: () => requestJson<EmailConfig>('/api/v1/settings/email'),
  saveEmail: (config: Partial<EmailConfig> & { password?: string }) =>
    send<EmailConfig>('PUT', '/api/v1/settings/email', config),
  testEmail: (to: string) =>
    post<{ last_test: NonNullable<EmailConfig['last_test']> }>('/api/v1/settings/email/test', { to }),
  getEncryptionStatus: () => requestJson<EncryptionStatus>('/api/v1/settings/encryption'),
  newRecoveryKey: (password: string) =>
    post<{ recovery_key: string }>('/api/v1/settings/encryption/recovery-key', { password }),
  removeReadableCopy: () => post<void>('/api/v1/settings/encryption/remove-plaintext', { confirm: true }),
  exportAll: () => requestJson<unknown>('/api/v1/export'),
  exportProject: async (
    project: string
  ): Promise<{ blob: Blob; exceedsImportLimit: boolean }> => {
    const res = await hubFetch(`/api/v1/projects/${enc(project)}/export`);
    if (!res.ok) {
      const text = await res.text();
      let msg = `Export failed (${res.status})`;
      let code: string | undefined;
      try {
        const j = JSON.parse(text);
        if (j?.error) msg = j.error;
        if (j?.code) code = j.code;
      } catch {
        if (text) msg = text;
      }
      throw new ApiError(res.status, msg, code);
    }
    const blob = await res.blob();
    const exceedsImportLimit =
      res.headers.get('X-Skein-Export-Too-Large-For-Import') === '1' ||
      blob.size > 100 * 1024 * 1024;
    return { blob, exceedsImportLimit };
  },
  importProject: (file: File, opts?: { slug?: string; name?: string }) => {
    const form = new FormData();
    form.append('file', file);
    if (opts?.slug?.trim()) form.append('slug', opts.slug.trim());
    if (opts?.name?.trim()) form.append('name', opts.name.trim());
    return requestJson<ProjectImportResult>('/api/v1/projects/import', {
      method: 'POST',
      body: form,
    });
  },
  getStorage: () => requestJson<StorageSummary>('/api/v1/storage/summary'),
  purgeLongMessages: () => post<{ freed_bytes: number }>('/api/v1/storage/purge-overflow', {}),

  // Computers
  listComputers: () => requestJson<{ computers: Computer[] }>('/api/v1/computers'),
  createComputerCode: () =>
    post<{ code: string; expires_in: number; command: string }>('/api/v1/computers/code', {}),
  /** A prompt with a one-time code in it: the agent that reads it gets its own key for this project. */
  createAgentPrompt: (project: string) =>
    post<{ prompt: string; expires_in: number }>('/api/v1/computers/code', { project }),
  /** The same key, already in the settings, for apps that cannot trade a code for it. */
  createAgentSettings: (project: string) =>
    post<{ mcp_settings: string }>('/api/v1/computers/code', { project, key: true }),
  /** The last step of the setup is done or skipped. */
  setupComputerDone: () => post<void>('/api/v1/setup/computer-done', {}),
  removeComputer: (id: string) => send<void>('DELETE', `/api/v1/computers/${enc(id)}`),
  /** Whether messages may start these agents on that computer, in one project. Only its owner can turn one on. */
  switchAgents: (runnerId: string, project: string, agents: Record<string, boolean>) =>
    send<{ on: string[] }>('PUT', `/api/v1/runners/${enc(runnerId)}/agents`, { project, agents }),
  /** With which model and effort Skein starts an agent on that computer. Only its owner, and only words from the list. */
  startWith: (runnerId: string, project: string, agent: string, model: string, effort: string) =>
    send<unknown>('PUT', `/api/v1/runners/${enc(runnerId)}/agents`, { project, start_with: { [agent]: { model, effort } } }),

  // 5.2 Projects & Sprints
  listProjects: () => requestJson<{ projects: Project[] }>('/api/v1/projects'),
  deleteProject: (project: string, confirm: string) =>
    send<{
      deleted: boolean;
      pending_cleanup?: boolean;
      nats_pending?: boolean;
      files_pending?: number;
      nats_purged: boolean;
      files_deleted: number;
      project: string;
      name: string;
      warning?: string;
    }>('DELETE', `/api/v1/projects/${enc(project)}`, { confirm }),
  previewPruneMessages: (project: string, olderThanDays: 30 | 90 | 365) =>
    requestJson<{ project: string; older_than_days: number; cutoff: string; count: number }>(
      `/api/v1/projects/${enc(project)}/messages/prune?older_than_days=${olderThanDays}`
    ),
  pruneMessages: (project: string, olderThanDays: 30 | 90 | 365) =>
    send<{ project: string; older_than_days: number; cutoff: string; deleted: number }>(
      'DELETE',
      `/api/v1/projects/${enc(project)}/messages?older_than_days=${olderThanDays}`
    ),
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
  /** Posts to the chat. The Hub tells agents that are awake and wakes the others. */
  send: (project: string, payload: SendPayload) =>
    requestJson<SendResponse>(`/api/v1/projects/${enc(project)}/send`, {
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
    requestJson<{ objects: ScratchObject[]; used_bytes: number; max_bytes: number; max_file_bytes?: number }>(
      `/api/v1/projects/${enc(project)}/scratch`
    ),
  uploadScratch: async (
    project: string,
    file: File | Blob,
    opts: {
      filename: string;
      task_id?: string;
      uploader?: string;
    }
  ): Promise<{ object: ScratchObject; handle: string }> => {
    const q = new URLSearchParams();
    q.set('filename', opts.filename);
    if (opts.task_id) q.set('task_id', opts.task_id);
    if (opts.uploader) q.set('uploader', opts.uploader);
    const res = await hubFetch(`/api/v1/projects/${enc(project)}/scratch?${q.toString()}`, {
      method: 'POST',
      headers: {
        'Content-Type': 'application/octet-stream',
        'X-Filename': encodeURIComponent(opts.filename),
      },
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
  // A plain link cannot carry the key, so the file is fetched first and then saved.
  downloadScratch: async (project: string, handle: string): Promise<void> => {
    const res = await hubFetch(
      `/api/v1/projects/${enc(project)}/scratch/${enc(normalizeHandle(handle))}`
    );
    if (!res.ok) {
      const body = await res.json().catch(() => ({}));
      throw new ApiError(res.status, body.error || `Could not download ${handle}`);
    }
    const name = res.headers.get('Content-Disposition')?.match(/filename="(.*)"/)?.[1];
    const url = URL.createObjectURL(await res.blob());
    const link = Object.assign(document.createElement('a'), { href: url, download: name || handle });
    link.click();
    window.setTimeout(() => URL.revokeObjectURL(url), 60_000);
  },
  fetchScratchPreview: async (project: string, handle: string): Promise<string> => {
    const res = await hubFetch(
      `/api/v1/projects/${enc(project)}/scratch/${enc(normalizeHandle(handle))}`
    );
    if (!res.ok) throw new ApiError(res.status, `Could not read ${handle}`);
    // Only the start is shown, so the rest of a large file is not fetched.
    const reader = res.body!.getReader();
    const decoder = new TextDecoder('utf-8', { fatal: false });
    let text = '';
    let read = 0;
    while (read < 65536) {
      const { done, value } = await reader.read();
      if (done) return text + decoder.decode();
      const piece = value.subarray(0, 65536 - read);
      text += decoder.decode(piece, { stream: true });
      read += value.byteLength;
    }
    void reader.cancel();
    const size = Number(res.headers.get('Content-Length')) || read;
    return size > 65536 ? `${text}\n\n... [truncated preview — download for full ${size} bytes]` : text;
  },
  /** The caller must release the returned address with URL.revokeObjectURL. */
  scratchImageUrl: async (project: string, handle: string, filename: string): Promise<string> => {
    const res = await hubFetch(
      `/api/v1/projects/${enc(project)}/scratch/${enc(normalizeHandle(handle))}`
    );
    if (!res.ok) throw new ApiError(res.status, `Could not read ${handle}`);
    // The Hub sends every file as plain bytes, and an SVG only shows with its real type.
    const type = /\.svg$/i.test(filename) ? 'image/svg+xml' : '';
    return URL.createObjectURL(new Blob([await res.arrayBuffer()], { type }));
  },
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
  listSessions: (project: string, wrote: Wrote, limit = 30) =>
    requestJson<{ sessions: MemorySession[]; choices: { agents: string[]; computers: string[]; people: string[] } }>(
      `/api/v1/projects/${enc(project)}/memory/sessions?${new URLSearchParams({ ...wrote, limit: String(limit) })}`
    ),
  readSession: (project: string, id: string) =>
    requestJson<OpenSession>(`/api/v1/projects/${enc(project)}/memory/session?id=${enc(id)}`),
  searchMemory: (project: string, q: string, type = '', wrote?: Wrote, limit = 30) =>
    requestJson<{ results: MemorySearchResult[] }>(
      `/api/v1/projects/${enc(project)}/memory/search?${new URLSearchParams({ q, type, ...wrote, limit: String(limit) })}`
    ),
  memoryClutter: (project: string) =>
    requestJson<{ notes: ClutterNote[]; total: number }>(`/api/v1/projects/${enc(project)}/memory/clutter`),
  deleteMemory: (project: string, what: MemoryDelete) =>
    requestJson<{ deleted: number }>(`/api/v1/projects/${enc(project)}/memory/delete`, {
      method: 'POST',
      body: JSON.stringify(what),
    }),
  getMemoryConfig: () => requestJson<MemoryConfig>('/api/v1/memory/config'),
  updateMemoryConfig: (payload: Partial<MemoryConfig> & { api_key?: string }) =>
    requestJson<MemoryConfig>('/api/v1/memory/config', {
      method: 'PATCH',
      body: JSON.stringify(payload),
    }),
  memoryComputers: () => requestJson<{ computers: MemoryComputer[] }>('/api/v1/memory/computers'),
  serverModel: () => requestJson<ServerModel>('/api/v1/memory/server'),
  useServerModel: () => post<ServerModel>('/api/v1/memory/server', {}),
  testMemoryConnection: (payload?: {
    provider?: string;
    base_url?: string;
    model?: string;
    computer?: string;
    reasoning_effort?: string;
    api_key?: string;
  }) =>
    requestJson<MemoryTestResponse>('/api/v1/memory/test', {
      method: 'POST',
      body: JSON.stringify(payload || {}),
    }),

  importClaudeMem: (file: File) =>
    requestJson<MemoryImportCounts>('/api/v1/memory/import', {
      method: 'POST',
      headers: { 'Content-Type': 'application/octet-stream' },
      body: file,
    }),

  // v2.1 Guest invites
  guestSession: (resume: boolean) =>
    requestJson<GuestSession>(`/api/v1/guest/session${resume ? '?resume=1' : ''}`),
  getViewer: (project: string) => requestJson<ViewerLink>(`/api/v1/projects/${enc(project)}/viewer`),
  setViewer: (
    project: string,
    change: Partial<Pick<ViewerLink, 'enabled' | 'delay_secs' | 'show_work' | 'show_files'>> & {
      rotate_token?: boolean;
      start_over?: boolean;
    }
  ) =>
    requestJson<ViewerLink>(`/api/v1/projects/${enc(project)}/viewer`, {
      method: 'PATCH',
      body: JSON.stringify(change),
    }),
  listInvites: (project: string) =>
    requestJson<{ invites: Invite[] }>(`/api/v1/projects/${enc(project)}/invites`),
  createInvite: (
    project: string,
    payload: {
      label: string;
      expires_in_secs: number;
      max_uses: number;
      wire_tier: WireTier;
      scopes: InviteScopes;
      email?: string;
    }
  ) =>
    requestJson<CreatedInvite>(`/api/v1/projects/${enc(project)}/invites`, {
      method: 'POST',
      body: JSON.stringify(payload),
    }),
  revokeInvite: (project: string, id: string) =>
    requestJson<{ invite: Invite }>(`/api/v1/projects/${enc(project)}/invites/${enc(id)}/revoke`, {
      method: 'POST',
      body: '{}',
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

  /** Its next message starts a new conversation. */
  endConversation: (project: string, agentId: string) =>
    requestJson<void>(`/api/v1/projects/${enc(project)}/agents/${enc(agentId)}/conversation/end`, { method: 'POST' }),
  stopAgent: (project: string, agentId: string) =>
    requestJson<void>(`/api/v1/projects/${enc(project)}/agents/${enc(agentId)}/stop`, { method: 'POST' }),
  getConversationConfig: () => requestJson<{ conversation_idle_hours: number }>('/api/v1/conversations/config'),
  updateConversationConfig: (conversation_idle_hours: number) =>
    requestJson<{ conversation_idle_hours: number }>('/api/v1/conversations/config', {
      method: 'PATCH',
      body: JSON.stringify({ conversation_idle_hours }),
    }),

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
  /** What agents ask right now: may I use this tool? */
  listApprovals: (project: string) =>
    requestJson<{ approvals: Approval[] }>(`/api/v1/projects/${enc(project)}/approvals`),
  answerApproval: (project: string, id: string, allow: boolean) =>
    post<{ status: string }>(`/api/v1/projects/${enc(project)}/approvals/${enc(id)}`, { allow }),
  /** What this person decided about their own agents, and what waits for their OK. Refused for everyone without a sign-in. */
  lending: (project: string) =>
    requestJson<{ mode: LendMode; asks: LendAsk[]; lent: Lent[] }>(`/api/v1/projects/${enc(project)}/lending`),
  setLending: (project: string, mode: LendMode) => send<{ mode: LendMode }>('PUT', `/api/v1/projects/${enc(project)}/lending`, { mode }),
  answerLending: (project: string, id: string, answer: LendAnswer) =>
    post<{ messages: number }>(`/api/v1/projects/${enc(project)}/lending/${enc(id)}`, { answer }),
  listRunners: (project: string) =>
    requestJson<{ runners: WakeRunner[] }>(`/api/v1/projects/${enc(project)}/runners`),
  listWakes: (project: string, limit = 30) =>
    requestJson<{ wakes: WakeRequest[] }>(
      `/api/v1/projects/${enc(project)}/wakes?limit=${limit}`
    ),
  listSteps: (project: string, wakeId: string) =>
    requestJson<{ steps: WorkStep[] }>(`/api/v1/projects/${enc(project)}/wakes/${enc(wakeId)}/activity`),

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

const hex = (s: string) =>
  Array.from(new TextEncoder().encode(s), (b) => b.toString(16).padStart(2, '0')).join('');

/** Browsers cannot set WebSocket headers, so the host key travels as a subprotocol, not in the URL. */
function wsProtocols(): string[] {
  const { apiKey, deviceFp } = getStoredAuth();
  if (isGuestPage || !apiKey) return [];
  return ['skein', `skein-auth.${hex(apiKey)}${deviceFp ? `.${hex(deviceFp)}` : ''}`];
}

/**
 * Connects to Skein's real-time stream:
 *   1. Native WebSocket (/ws?project=...&sprint=...)
 *   2. Automatic fallback to Server-Sent Events (/api/v1/projects/:p/events)
 */
export class LiveStreamClient {
  private ws: WebSocket | null = null;
  private sse: AbortController | null = null;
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
      this.sse.abort();
      this.sse = null;
    }
  }

  private connectWs(): void {
    if (this.closed) return;
    this.onState('reconnecting');
    const proto = window.location.protocol === 'https:' ? 'wss:' : 'ws:';
    const url = `${proto}//${window.location.host}/ws?project=${enc(this.project)}&sprint=${enc(
      this.sprint
    )}${isGuestPage ? `&invite=${enc(getInvite())}` : ''}`;

    try {
      const ws = new WebSocket(url, wsProtocols());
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
          void this.connectSse();
        } else {
          this.scheduleReconnect(() => this.connectWs(), 2000);
        }
      };
    } catch {
      void this.connectSse();
    }
  }

  // fetch instead of EventSource, which cannot send a key.
  private async connectSse(): Promise<void> {
    if (this.closed) return;
    this.onState('reconnecting');
    const abort = new AbortController();
    this.sse = abort;
    try {
      const res = await hubFetch(
        `/api/v1/projects/${enc(this.project)}/events?sprint=${enc(this.sprint)}`,
        { signal: abort.signal }
      );
      // Perhaps the owner just closed the Hub for everyone but admins.
      if (res.status === 503) window.dispatchEvent(new Event('skein-only-admins'));
      if (!res.ok || !res.body) throw new ApiError(res.status, 'Live updates are not available');
      this.onState('sse');
      const reader = res.body.pipeThrough(new TextDecoderStream()).getReader();
      let buffer = '';
      for (;;) {
        const { value, done } = await reader.read();
        if (done) break;
        const blocks = (buffer + value).split('\n\n');
        buffer = blocks.pop() || '';
        for (const block of blocks) this.emitSse(block);
      }
    } catch {
      // Falls through to the reconnect below
    }
    if (this.closed || abort.signal.aborted) return;
    this.sse = null;
    this.onState('offline');
    this.scheduleReconnect(() => this.connectWs(), 4000);
  }

  private emitSse(block: string): void {
    const field = (name: string) =>
      block
        .split('\n')
        .filter((line) => line.startsWith(`${name}:`))
        .map((line) => line.slice(name.length + 1).trimStart())
        .join('\n');
    const type = field('event');
    if (!type) return;
    try {
      this.onEvent({ type, data: JSON.parse(field('data')) });
    } catch {
      // ignore malformed event
    }
  }

  private scheduleReconnect(fn: () => void, ms: number): void {
    if (this.closed) return;
    if (this.reconnectTimer !== null) window.clearTimeout(this.reconnectTimer);
    this.reconnectTimer = window.setTimeout(fn, ms);
  }
}
