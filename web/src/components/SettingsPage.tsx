import type { ComponentChildren } from 'preact';
import { useEffect, useState } from 'preact/hooks';
import { api } from '../api';
import { type Agent, agentName, isOnline, runtimeOf } from '../chat';
import { isHost } from '../guest';
import type {
  AgentRuntime,
  HubInfo,
  MemoryConfig,
  MemoryImportCounts,
  MemoryTestResponse,
  OverviewProjectSummary,
  ProjectAgent,
  ProjectSettings,
  ReasoningEffort,
  ScratchConfig,
  SettingsSection,
  UserSummary,
  WakeRunner,
  WireConfig,
  WireTier,
} from '../types';
import {
  AGENT_CATALOG,
  STACK_PRESETS,
  buildHubOrigin,
  copyText,
  formatBytes,
  formatTimeAgo,
  formatTtl,
  runtimeMeta,
  saveAsFile, repoService, requestWord } from '../utils';
import { AccessPanel } from './AccessPanel';
import { AccountPanel } from './AccountPanel';
import { AgentSwitches } from './AgentSwitches';
import { ComputersPanel } from './ComputersPanel';
import { EncryptionPanel } from './EncryptionPanel';
import { LendSettings } from './Lending';
import { ComputerModel, OWN_SERVER, OwnServerModel } from './MemorySetup';
import { PeoplePanel } from './PeoplePanel';
import { SecurityPanel } from './SecurityPanel';
import { SharePanel } from './SharePanel';
import { SignInSettings } from './SignInSettings';
import { StorageUse } from './StorageUse';
import { InstallSkein, Strand } from './ui';

interface SettingsPageProps {
  /** "project" shows the open project's settings, "global" the settings of the whole Hub. */
  scope: 'project' | 'global';
  project: string;
  projects: OverviewProjectSummary[];
  info: HubInfo | null;
  section: SettingsSection;
  /** Missing on a Hub without accounts. */
  user?: UserSummary;
  onUserChanged?: (user: UserSummary) => void;
  onInvite: (project: string) => void;
  agents: Agent[];
  projectAgents: ProjectAgent[];
  scratchConfig: ScratchConfig | null;
  inviteTick: number;
  activity: ComponentChildren;
  usage: ComponentChildren;
  onSelectSection: (s: SettingsSection) => void;
  onAgentsChanged: (agents: ProjectAgent[]) => void;
  onRefreshScratch: () => Promise<void>;
  onRefreshAll: () => Promise<void>;
  onOpenConnect: () => void;
  onImportedProject?: (slug: string) => void;
  onDeletedProject?: (slug: string, warning?: string) => void;
  onNotify: (msg: string, kind?: 'ok' | 'error' | 'info') => void;
}

const MIB = 1024 * 1024;
const GIB = 1024 * MIB;
const MIN_LOG = Math.log2(256 * MIB);
const MAX_LOG = Math.log2(64 * GIB);

const QUOTA_PRESETS = [
  { label: '256 MiB', bytes: 256 * MIB },
  { label: '512 MiB', bytes: 512 * MIB },
  { label: '1 GiB', bytes: 1 * GIB },
  { label: '2 GiB (default)', bytes: 2 * GIB },
  { label: '5 GiB', bytes: 5 * GIB },
  { label: '10 GiB', bytes: 10 * GIB },
  { label: '25 GiB', bytes: 25 * GIB },
  { label: '50 GiB', bytes: 50 * GIB },
];

const TTL_OPTIONS = [
  { label: '1 hour', secs: 3600 },
  { label: '24 hours', secs: 86400 },
  { label: '3 days (default)', secs: 259200 },
  { label: '7 days', secs: 604800 },
  { label: '30 days', secs: 2592000 },
];

const EFFORTS: ReasoningEffort[] = ['off', 'low', 'medium', 'high'];

const PROVIDERS = [
  { id: 'ollama', label: 'Ollama (recommended)' },
  { id: 'lmstudio', label: 'LM Studio or another address' },
  { id: 'computer', label: 'One of my computers' },
  { id: 'gemini', label: 'Google Gemini' },
  { id: 'openrouter', label: 'OpenRouter' },
  { id: 'openai', label: 'OpenAI' },
  { id: 'anthropic', label: 'Anthropic' },
  { id: 'opencode', label: 'OpenCode' },
  { id: 'deterministic', label: 'No model, simple rules only' },
];

/** Ollama next to the Hub. Every other address is somebody's own choice. */
const isThisServer = (address: string) =>
  /^http:\/\/(127\.0\.0\.1|localhost|host\.docker\.internal|ollama|172\.17\.0\.1)(:\d+)?\/?$/.test(address.trim());

function bytesToSlider(bytes: number): number {
  const clamped = Math.max(256 * MIB, Math.min(64 * GIB, bytes));
  return Math.round(((Math.log2(clamped) - MIN_LOG) / (MAX_LOG - MIN_LOG)) * 1000);
}

function sliderToBytes(pos: number): number {
  const raw = Math.pow(2, MIN_LOG + (pos / 1000) * (MAX_LOG - MIN_LOG));
  return Math.max(256 * MIB, Math.round(raw / (64 * MIB)) * (64 * MIB));
}

const SECTIONS: Record<SettingsPageProps['scope'], Array<{ id: SettingsSection; label: string }>> = {
  project: [
    { id: 'general', label: 'General' },
    { id: 'agents', label: 'Agents' },
    { id: 'sharing', label: 'Sharing' },
    { id: 'git', label: 'Repo and token' },
    { id: 'skills', label: 'Skill rules' },
    { id: 'activity', label: 'Activity log' },
  ],
  global: [
    { id: 'account', label: 'My account' },
    { id: 'people', label: 'People' },
    { id: 'sign-in', label: 'Sign-in' },
    { id: 'access', label: 'Access from outside' },
    { id: 'encryption', label: 'Backup and keys' },
    { id: 'computers', label: 'Computers' },
    { id: 'memory', label: 'Memory model' },
    { id: 'storage', label: 'Storage' },
    { id: 'limits', label: 'Message limits' },
    { id: 'security', label: 'Security and audit' },
    { id: 'usage', label: 'Usage' },
  ],
};

const NEEDS_ACCOUNTS: SettingsSection[] = ['account', 'people', 'sign-in'];
const FOR_MEMBERS: SettingsSection[] = ['account', 'computers'];

const TIERS: Array<{ id: WireTier; label: string }> = [
  { id: 'T0', label: 'Very short, 80 characters' },
  { id: 'T1', label: 'Short, 280 characters (default)' },
  { id: 'T2', label: 'Medium, 800 characters' },
  { id: 'T3', label: 'Long, 8,000 characters' },
];

const REACH = { awake: 'Awake', wakes: 'Asleep, a message wakes it', waits: 'Offline' };
const TURNED_OFF = 'Turned off: messages do not start it. Its owner changes that under Settings, Computers';
const SYSTEMS: Record<string, string> = { macos: 'Mac', windows: 'Windows', linux: 'Linux' };

function Field({ label, hidden, children }: { label: ComponentChildren; hidden?: boolean; children: ComponentChildren }) {
  return (
    <label class="field" hidden={hidden}>
      <span>{label}</span>
      {children}
    </label>
  );
}

function Check({ on, set, children }: { on: boolean; set: (v: boolean) => void; children: ComponentChildren }) {
  return (
    <label class="switch-row">
      <input type="checkbox" checked={on} onChange={(e) => set((e.target as HTMLInputElement).checked)} />
      <span>{children}</span>
    </label>
  );
}

export function SettingsPage({
  scope,
  project,
  projects,
  info,
  section: wanted,
  user,
  onUserChanged,
  onInvite,
  agents,
  projectAgents,
  scratchConfig,
  inviteTick,
  activity,
  usage,
  onSelectSection,
  onAgentsChanged,
  onRefreshScratch,
  onRefreshAll,
  onOpenConnect,
  onImportedProject,
  onDeletedProject,
  onNotify,
}: SettingsPageProps) {
  const sections = SECTIONS[scope].filter(
    (s) => (user || !NEEDS_ACCOUNTS.includes(s.id)) && (isHost() || FOR_MEMBERS.includes(s.id))
  );
  const section = sections.some((s) => s.id === wanted) ? wanted : sections[0].id;

  // Project Settings
  const [settings, setSettings] = useState<ProjectSettings>({
    project,
    name: project,
    default_sprint: 's1',
    description: '',
    detected_stack: [],
    skill_evolve_mode: 'auto',
    sync_agents_md: true,
    auto_bootstrap_skills: true,
    wire_tier: info?.wire_tier || 'T1',
    auto_spill: info?.auto_spill ?? true,
    git_remote_url: '',
    git_default_branch: 'main',
    github_token_configured: false,
    updated_at: '',
  });
  // What the address tells, while the owner types it. Skein reads pull requests itself only from GitHub, so only
  // there a token has a use.
  const repoPlace = repoService(settings.git_remote_url);
  const repoTitle = `${settings.repo_label?.trim() || repoPlace || 'Repo'}${!repoPlace || repoPlace === 'GitHub' ? ' and token' : ''}`;
  const [githubPatInput, setGithubPatInput] = useState('');
  const [savingSettings, setSavingSettings] = useState(false);
  const [exportingProject, setExportingProject] = useState(false);
  const [importingProject, setImportingProject] = useState(false);
  const [exportSizeWarning, setExportSizeWarning] = useState<string | null>(null);

  // Old message pruning (owner only)
  const [pruneDays, setPruneDays] = useState<30 | 90 | 365>(90);
  const [pruneCount, setPruneCount] = useState<number | null>(null);
  const [loadingPruneCount, setLoadingPruneCount] = useState(false);
  const [confirmingPrune, setConfirmingPrune] = useState(false);
  const [pruningMessages, setPruningMessages] = useState(false);

  // Project deletion (owner only, last section of Project Settings -> General)
  const [deleteConfirm, setDeleteConfirm] = useState('');
  const [deletingProject, setDeletingProject] = useState(false);
  const [deleteError, setDeleteError] = useState<string | null>(null);

  // Roster toggles
  const [selectedRuntimes, setSelectedRuntimes] = useState<AgentRuntime[]>(() =>
    [...new Set(projectAgents.filter((a) => a.configured && a.enabled).map((a) => a.runtime))]
  );
  const [savingAgents, setSavingAgents] = useState(false);

  // Computers
  /** `per`: the same computer as each of its projects sees it, with what is turned on there. */
  const [computers, setComputers] = useState<(WakeRunner & { per: [string, WakeRunner][] })[] | null>(null);
  const [system, setSystem] = useState<'macos' | 'windows' | 'linux' | 'mesh'>(
    /win/i.test(navigator.platform) ? 'windows' : /linux/i.test(navigator.platform) ? 'linux' : 'macos'
  );
  const [setupProject, setSetupProject] = useState(project);

  // shortcut: one request per project, until the Hub can list all computers at once.
  async function loadComputers() {
    const lists = await Promise.all(
      projects.map((p) =>
        api.listRunners(p.slug).then((r) => (r.runners || []).map((x): [string, WakeRunner] => [p.slug, x]), () => [])
      )
    );
    const all = lists.flat();
    const each = [...new Map(all.map(([, r]) => [r.runner_id, r])).values()];
    setComputers(each.map((r) => ({ ...r, per: all.filter(([, x]) => x.runner_id === r.runner_id) })));
  }
  const [idleHours, setIdleHours] = useState<number | null>(null);
  const showComputers = section === 'computers' && isHost();
  useEffect(() => {
    if (showComputers) {
      if (!user) void loadComputers();
      api.getConversationConfig().then((c) => setIdleHours(c.conversation_idle_hours), () => {});
    }
  }, [showComputers, projects.length]);

  async function saveIdleHours(hours: number) {
    try {
      setIdleHours((await api.updateConversationConfig(hours)).conversation_idle_hours);
      onNotify('Saved', 'ok');
    } catch (err) {
      onNotify(err instanceof Error ? err.message : 'Could not save this', 'error');
    }
  }

  // Wire Guardrails (Hub-level)
  const [wireConfig, setWireConfig] = useState<WireConfig>({
    default_tier: info?.wire_tier || 'T1',
    auto_spill: info?.auto_spill ?? true,
    max_msgs_per_5min: 15,
    max_tokens_per_hour: 2500,
    cooldown_secs: 60,
  });
  const [savingWire, setSavingWire] = useState(false);

  // Scratch Quota Slider
  const currentMax = scratchConfig?.max_bytes ?? 2 * GIB;
  const usedBytes = scratchConfig?.used_bytes ?? 0;
  const currentTtl = scratchConfig?.default_ttl_secs ?? 259200;
  const [targetBytes, setTargetBytes] = useState(currentMax);
  const [customGb, setCustomGb] = useState((currentMax / GIB).toFixed(2));
  const [targetTtl, setTargetTtl] = useState(currentTtl);
  const [savingScratch, setSavingScratch] = useState(false);

  // Memory & BYOM Config + Live Test Connection
  const [memConfig, setMemConfig] = useState<MemoryConfig>({
    provider: info?.byom_provider || 'ollama',
    base_url: 'http://127.0.0.1:11434',
    model: info?.byom_model || 'qwen3:4b',
    reasoning_effort: 'off',
    embedding_model: 'nomic-embed-text',
    enable_vectors: false,
    daily_token_cap: 250000,
  });
  const [savedMem, setSavedMem] = useState<MemoryConfig | null>(null);
  const [apiKey, setApiKey] = useState('');
  const [importing, setImporting] = useState(false);
  const [imported, setImported] = useState<MemoryImportCounts | null>(null);
  const [savingMem, setSavingMem] = useState(false);
  /** Ollama on the server of the Hub or somewhere else. Until somebody chooses, the address says it. */
  const [ollamaHere, setOllamaHere] = useState<boolean | null>(null);
  const [testingMem, setTestingMem] = useState(false);
  const [memTestResult, setMemTestResult] = useState<MemoryTestResponse | null>(null);

  useEffect(() => {
    setExportSizeWarning(null);
    setDeleteConfirm('');
    setDeleteError(null);
    setConfirmingPrune(false);
  }, [project]);

  useEffect(() => {
    if (scope !== 'project' || section !== 'general' || !isHost()) return;
    let cancelled = false;
    setLoadingPruneCount(true);
    setConfirmingPrune(false);
    api
      .previewPruneMessages(project, pruneDays)
      .then((res) => {
        if (!cancelled) setPruneCount(res.count);
      })
      .catch(() => {
        if (!cancelled) setPruneCount(null);
      })
      .finally(() => {
        if (!cancelled) setLoadingPruneCount(false);
      });
    return () => {
      cancelled = true;
    };
  }, [scope, section, project, pruneDays]);

  useEffect(() => {
    setSelectedRuntimes([...new Set(projectAgents.filter((a) => a.configured && a.enabled).map((a) => a.runtime))]);
  }, [projectAgents]);

  useEffect(() => {
    setTargetBytes(currentMax);
    setCustomGb((currentMax / GIB).toFixed(2));
    setTargetTtl(currentTtl);
  }, [currentMax, currentTtl]);

  useEffect(() => {
    if (!isHost()) return;
    Promise.allSettled([
      api.getProjectSettings(project),
      api.getWireConfig(),
      api.getMemoryConfig(),
    ]).then(([projRes, wireRes, memRes]) => {
      if (projRes.status === 'fulfilled') setSettings(projRes.value);
      if (wireRes.status === 'fulfilled') setWireConfig(wireRes.value);
      if (memRes.status === 'fulfilled') {
        setMemConfig(memRes.value);
        setSavedMem(memRes.value);
      }
    });
  }, [project]);

  async function saveProjectSettings(
    patch: Partial<
      Omit<ProjectSettings, 'project' | 'github_token_configured' | 'updated_at'> & {
        github_token?: string;
      }
    >,
    toastLabel = 'Saved'
  ) {
    setSavingSettings(true);
    try {
      const updated = await api.updateProjectSettings(project, patch);
      setSettings(updated);
      setGithubPatInput('');
      onNotify(toastLabel, 'ok');
      void onRefreshAll();
    } catch (err) {
      onNotify(err instanceof Error ? err.message : 'Could not save the settings', 'error');
    } finally {
      setSavingSettings(false);
    }
  }

  async function saveAgents() {
    setSavingAgents(true);
    try {
      const payload = selectedRuntimes.map((rt) => {
        const ex = projectAgents.find((a) => a.runtime === rt);
        return {
          runtime: rt,
          display_name: ex?.display_name || runtimeMeta(rt).label,
          role_hint: ex?.role_hint || '',
          enabled: true,
          preferred_tier: ex?.preferred_tier || settings.wire_tier || 'T1',
        };
      });
      const res = await api.replaceProjectAgents(project, payload);
      onAgentsChanged(res.agents || []);
      onNotify('Saved the agents of this project', 'ok');
    } catch (err) {
      onNotify(err instanceof Error ? err.message : 'Could not update agents', 'error');
    } finally {
      setSavingAgents(false);
    }
  }

  async function saveScratchQuota() {
    if (targetBytes < 256 * MIB) {
      onNotify('The smallest possible size is 256 MiB.', 'error');
      return;
    }
    setSavingScratch(true);
    try {
      await api.updateScratchConfig({
        max_bytes: targetBytes,
        default_ttl_secs: targetTtl,
      });
      await onRefreshScratch();
      onNotify(
        `Files may now use up to ${formatBytes(targetBytes)}`,
        'ok'
      );
    } catch (err) {
      onNotify(err instanceof Error ? err.message : 'Could not change the storage size', 'error');
    } finally {
      setSavingScratch(false);
    }
  }

  async function saveWireGuardrails(e: Event) {
    e.preventDefault();
    setSavingWire(true);
    try {
      setWireConfig(await api.updateWireConfig(wireConfig));
      onNotify('Saved the message limits', 'ok');
      void onRefreshAll();
    } catch (err) {
      onNotify(err instanceof Error ? err.message : 'Could not save the message limits', 'error');
    } finally {
      setSavingWire(false);
    }
  }

  const preset = memConfig.provider_presets?.[memConfig.provider];
  const onComputer = memConfig.provider === 'computer';
  const onServer =
    OWN_SERVER && memConfig.provider === 'ollama' && (ollamaHere ?? isThisServer(memConfig.base_url));
  // What Skein sets up by itself is saved by itself. The rest of the form belongs to it afterwards.
  const waitsForSetup =
    (onComputer && savedMem?.provider !== 'computer') ||
    (onServer && !(savedMem?.provider === 'ollama' && isThisServer(savedMem.base_url)));
  const keySaved = !!memConfig.api_keys_configured?.[memConfig.provider];

  function selectOllama(here: boolean) {
    const saved = savedMem?.provider === 'ollama' && isThisServer(savedMem.base_url) === here ? savedMem : null;
    setOllamaHere(here);
    setMemTestResult(null);
    setMemConfig({
      ...memConfig,
      base_url: saved?.base_url ?? (here ? 'http://127.0.0.1:11434' : ''),
      model: saved?.model ?? memConfig.model,
    });
  }

  function selectProvider(provider: string) {
    const next = memConfig.provider_presets?.[provider];
    const saved = savedMem?.provider === provider ? savedMem : null;
    setApiKey('');
    setMemTestResult(null);
    setOllamaHere(null);
    setMemConfig({
      ...memConfig,
      provider,
      // The preset for Ollama is its Docker address; most people run it on this machine.
      base_url:
        saved?.base_url ??
        (provider === 'ollama' ? 'http://127.0.0.1:11434' : next?.default_base_url || ''),
      model: saved?.model ?? (next?.models[0] || ''),
    });
  }

  function reloadMemory() {
    void api.getMemoryConfig().then((cfg) => {
      setMemConfig(cfg);
      setSavedMem(cfg);
    });
  }

  async function saveByom(e: Event | null, key = apiKey.trim() || undefined) {
    e?.preventDefault();
    setSavingMem(true);
    try {
      const { provider, base_url, model, reasoning_effort, embedding_model } = memConfig;
      const { enable_vectors, daily_token_cap } = memConfig;
      const updated = await api.updateMemoryConfig({
        provider,
        base_url,
        model,
        reasoning_effort,
        embedding_model,
        enable_vectors,
        daily_token_cap,
        api_key: key,
      });
      setMemConfig(updated);
      setSavedMem(updated);
      setApiKey('');
      onNotify('Saved the memory model', 'ok');
      void onRefreshAll();
    } catch (err) {
      onNotify(err instanceof Error ? err.message : 'Could not save the memory model', 'error');
    } finally {
      setSavingMem(false);
    }
  }

  async function runByomTest() {
    setTestingMem(true);
    setMemTestResult(null);
    try {
      const res = await api.testMemoryConnection({
        provider: memConfig.provider,
        base_url: memConfig.base_url,
        model: memConfig.model,
        reasoning_effort: memConfig.reasoning_effort,
        api_key: apiKey.trim() || undefined,
      });
      setMemTestResult(res);
    } catch (err) {
      const msg = err instanceof Error ? err.message : 'Connection test failed';
      setMemTestResult({
        ok: false,
        provider: memConfig.provider,
        model: memConfig.model,
        latency_ms: 0,
        detail: msg,
      });
      onNotify(msg, 'error');
    } finally {
      setTestingMem(false);
    }
  }

  async function exportCurrentProject() {
    setExportingProject(true);
    setExportSizeWarning(null);
    try {
      const { blob, exceedsImportLimit } = await api.exportProject(project);
      saveAsFile(`skein-${project}.json`, blob);
      if (exceedsImportLimit) {
        const mib = (blob.size / (1024 * 1024)).toFixed(1);
        const warning = `This export is ${mib} MiB (over the 100 MiB import limit), so it cannot be imported back in one piece.`;
        setExportSizeWarning(warning);
        onNotify(warning, 'info');
      } else {
        onNotify(`Exported ${settings.name || project}`, 'ok');
      }
    } catch (err) {
      onNotify(err instanceof Error ? err.message : 'Could not export this project', 'error');
    } finally {
      setExportingProject(false);
    }
  }

  async function importProjectFile(file?: File) {
    if (!file) return;
    setImportingProject(true);
    try {
      const res = await api.importProject(file);
      onNotify(`Imported project "${res.project.name}" (${res.project.slug})`, 'ok');
      await onRefreshAll();
      onImportedProject?.(res.project.slug);
    } catch (err) {
      onNotify(err instanceof Error ? err.message : 'Project import failed', 'error');
    } finally {
      setImportingProject(false);
    }
  }

  async function confirmPruneOldMessages() {
    setPruningMessages(true);
    try {
      const res = await api.pruneMessages(project, pruneDays);
      setConfirmingPrune(false);
      setPruneCount(0);
      onNotify(
        res.deleted === 1
          ? `Deleted 1 message older than ${pruneDays} days`
          : `Deleted ${res.deleted} messages older than ${pruneDays} days`,
        'ok'
      );
      await onRefreshAll();
    } catch (err) {
      onNotify(err instanceof Error ? err.message : 'Could not delete old messages', 'error');
    } finally {
      setPruningMessages(false);
    }
  }

  async function confirmDeleteCurrentProject() {
    const expectedName = settings.name.trim() || project;
    if (deleteConfirm.trim() !== expectedName) return;
    setDeletingProject(true);
    setDeleteError(null);
    try {
      const res = await api.deleteProject(project, deleteConfirm.trim());
      if (res.warning || !res.deleted) {
        onNotify(res.warning || 'Cleanup is still pending and will retry at the next Hub start.', 'info');
      } else {
        onNotify(`Deleted "${expectedName}"`, 'ok');
      }
      onDeletedProject?.(project, res.warning);
    } catch (err) {
      const msg = err instanceof Error ? err.message : 'Could not delete this project';
      setDeleteError(msg);
      onNotify(msg, 'error');
    } finally {
      setDeletingProject(false);
    }
  }

  async function importClaudeMem(file?: File) {
    if (!file) return;
    setImporting(true);
    setImported(null);
    try {
      setImported(await api.importClaudeMem(file));
      void onRefreshAll();
    } catch (err) {
      onNotify(err instanceof Error ? err.message : 'Import failed', 'error');
    } finally {
      setImporting(false);
    }
  }

  async function copySnippet(text: string, label: string) {
    await copyText(text);
    onNotify(`Copied ${label}`, 'ok');
  }

  const origin = buildHubOrigin();
  const natsUrl = info?.nats_url || 'nats://127.0.0.1:4222';
  const usagePct = currentMax > 0 ? Math.min(100, (usedBytes / currentMax) * 100) : 0;

  const connect = `skein connect ${origin} --nats ${natsUrl}
skein runner init --project ${setupProject} --path "$PWD"

# Agents you wake can read this project, not change it. To allow changes, remove the # below
# skein runner allow-edits ${setupProject}

# Start now and at every login (remove with: skein runner uninstall-service)
skein runner install-service`;
  const setup: Record<typeof system, { note: string; cmd: string }> = {
    macos: {
      note: 'Run this in Terminal, in the project folder. The computer calls the Hub, so no port has to be opened on it.',
      cmd: connect,
    },
    windows: {
      note: 'Run this in PowerShell, in the project folder, signed in as the user who works with the agents.',
      cmd: connect,
    },
    linux: {
      note: 'Run this in the project folder. It needs no root access.',
      cmd: `${connect}

# Optional: keep it running while you are logged out
loginctl enable-linger`,
    },
    mesh: {
      note: 'Put the server and your computers on one private network (Tailscale, NetBird or WireGuard). Never open port 4222 to the internet. The full guide is docs/REMOTE_WAKE_SECURITY.md.',
      cmd: `# runner.toml on each computer, with the server's private address:
hub_url  = "https://skein.your-tailnet.ts.net"
nats_url = "nats://100.x.y.z:4222"`,
    },
  };

  const skillCommands = `skein install
skein skills sync --project ${project}
skein doctor --project ${project}`;

  const roster = [...new Set([...agents.map((a) => a.runtime), ...AGENT_CATALOG.map((c) => String(c.id))])].map(
    (runtime) => {
      const here = agents.filter((a) => a.runtime === runtime);
      return { runtime, name: here.length === 1 ? here[0].name : agentName(runtime), here };
    }
  );
  const picked = selectedRuntimes.map(runtimeOf);

  return (
    <div class="page-wrap settings">
      <nav class="settings-nav" aria-label="Settings">
        {sections.map((s) => (
          <button
            key={s.id}
            type="button"
            class="settings-nav-btn"
            aria-current={section === s.id ? 'page' : undefined}
            onClick={() => onSelectSection(s.id)}
          >
            {s.id === 'git' ? repoTitle : s.label}
          </button>
        ))}
      </nav>

      <div class="settings-body">
        {section === 'general' && (
          <form
            class="card stack"
            onSubmit={(e) => {
              e.preventDefault();
              void saveProjectSettings({
                name: settings.name,
                default_sprint: settings.default_sprint,
                description: settings.description,
                detected_stack: settings.detected_stack,
              });
            }}
          >
            <h2 class="card-title">General</h2>
            <div class="form-grid">
              <Field label="Name">
                <input
                  class="input"
                  value={settings.name}
                  onInput={(e) => setSettings({ ...settings, name: (e.target as HTMLInputElement).value })}
                />
              </Field>
              <Field label="Sprint that opens first">
                <input
                  class="input"
                  value={settings.default_sprint}
                  onInput={(e) =>
                    setSettings({ ...settings, default_sprint: (e.target as HTMLInputElement).value })
                  }
                />
                <small class="quiet">A sprint is one round of work, with its own chat and tasks.</small>
              </Field>
            </div>
            <Field label="What is this project about? Agents read this.">
              <textarea
                class="textarea"
                value={settings.description}
                onInput={(e) =>
                  setSettings({ ...settings, description: (e.target as HTMLTextAreaElement).value })
                }
              />
            </Field>
            <fieldset class="plain">
              <legend>Built with</legend>
              <div class="pill-row">
                {STACK_PRESETS.map((st) => {
                  const on = (settings.detected_stack || []).includes(st);
                  return (
                    <button
                      key={st}
                      type="button"
                      class={`filter-pill ${on ? 'active' : ''}`}
                      aria-pressed={on}
                      onClick={() =>
                        setSettings({
                          ...settings,
                          detected_stack: on
                            ? settings.detected_stack.filter((x) => x !== st)
                            : [...(settings.detected_stack || []), st],
                        })
                      }
                    >
                      {st}
                    </button>
                  );
                })}
              </div>
            </fieldset>
            <button type="submit" class="btn btn-primary form-save" disabled={savingSettings}>
              {savingSettings ? 'Saving…' : 'Save'}
            </button>
          </form>
        )}

        {section === 'general' && isHost() && (
          <section class="card stack">
            <div>
              <h2 class="card-title">Export and import</h2>
              <p class="card-subtitle">
                Export saves this project&apos;s settings, agents, tasks, plans, skills, chats and
                memory as one unencrypted JSON file. Import creates a new project from a project
                export file without changing existing projects.
              </p>
            </div>
            <div class="row-actions">
              <button
                type="button"
                class="btn"
                disabled={exportingProject || importingProject}
                onClick={() => void exportCurrentProject()}
              >
                {exportingProject ? 'Exporting…' : 'Export'}
              </button>
              <label class={`btn ${importingProject ? 'disabled' : ''}`}>
                {importingProject ? 'Importing…' : 'Import project'}
                <input
                  type="file"
                  accept=".json,application/json"
                  class="visually-hidden"
                  disabled={exportingProject || importingProject}
                  onChange={(e) => {
                    const el = e.target as HTMLInputElement;
                    const f = el.files?.[0];
                    el.value = '';
                    void importProjectFile(f);
                  }}
                />
              </label>
            </div>
            {exportSizeWarning && <p class="card-subtitle">{exportSizeWarning}</p>}
          </section>
        )}

        {section === 'general' && isHost() && (
          <section class="card stack">
            <div>
              <h2 class="card-title">Delete old messages</h2>
              <p class="card-subtitle">
                Remove messages in this project older than the chosen age. Tasks, plans, notes and
                files stay.
              </p>
            </div>
            <div class="pill-row" role="group" aria-label="Message age">
              {([30, 90, 365] as const).map((days) => (
                <button
                  key={days}
                  type="button"
                  class={`filter-pill ${pruneDays === days ? 'active' : ''}`}
                  aria-pressed={pruneDays === days}
                  disabled={pruningMessages}
                  onClick={() => setPruneDays(days)}
                >
                  Older than {days} days
                </button>
              ))}
            </div>
            <p class="card-subtitle" role="status">
              {loadingPruneCount
                ? 'Counting messages…'
                : pruneCount === null
                  ? 'Could not count old messages right now.'
                  : pruneCount === 0
                    ? `No messages older than ${pruneDays} days.`
                    : pruneCount === 1
                      ? `1 message is older than ${pruneDays} days.`
                      : `${pruneCount} messages are older than ${pruneDays} days.`}
            </p>
            {confirmingPrune ? (
              <div class="warning-banner stack" role="alert">
                <p>
                  Delete {pruneCount === 1 ? '1 message' : `${pruneCount} messages`} older than{' '}
                  {pruneDays} days from {settings.name.trim() || project}? Tasks, plans and notes
                  stay. This cannot be undone.
                </p>
                <div class="row-actions">
                  <button
                    type="button"
                    class="btn btn-danger"
                    disabled={pruningMessages}
                    onClick={() => void confirmPruneOldMessages()}
                  >
                    {pruningMessages ? 'Deleting…' : 'Confirm delete'}
                  </button>
                  <button
                    type="button"
                    class="btn"
                    disabled={pruningMessages}
                    onClick={() => setConfirmingPrune(false)}
                  >
                    Cancel
                  </button>
                </div>
              </div>
            ) : (
              <div class="row-actions">
                <button
                  type="button"
                  class="btn btn-danger"
                  disabled={loadingPruneCount || !pruneCount || pruningMessages}
                  onClick={() => setConfirmingPrune(true)}
                >
                  Delete old messages
                </button>
              </div>
            )}
          </section>
        )}

        {section === 'general' && isHost() && (() => {
          const expectedName = settings.name.trim() || project;
          const isLastProject = projects.length <= 1;
          const confirmed = deleteConfirm.trim() === expectedName;
          return (
            <section class="card stack">
              <div>
                <h2 class="card-title">Delete project</h2>
                <p class="card-subtitle">
                  Deletes this project and all of its chats, tasks, plans, notes, skills, files and
                  invite links. This cannot be undone. The Hub remembers the name{' '}
                  <code>{project}</code>, so that a computer that still sends notes does not bring the
                  project back. You can create a new one with that name yourself.
                </p>
              </div>
              {isLastProject ? (
                <p class="card-subtitle">
                  This is the only project on the Hub. The last project cannot be deleted.
                </p>
              ) : (
                <>
                  <Field label={`Type "${expectedName}" to confirm`}>
                    <input
                      class="input"
                      value={deleteConfirm}
                      placeholder={expectedName}
                      disabled={deletingProject}
                      onInput={(e) => {
                        setDeleteConfirm((e.target as HTMLInputElement).value);
                        setDeleteError(null);
                      }}
                    />
                  </Field>
                  {deleteError && (
                    <div class="warning-banner" role="alert">
                      {deleteError}
                    </div>
                  )}
                </>
              )}
              <div class="row-actions">
                <button
                  type="button"
                  class="btn"
                  disabled={exportingProject || deletingProject}
                  onClick={() => void exportCurrentProject()}
                >
                  {exportingProject ? 'Downloading…' : 'Download the project first'}
                </button>
                {!isLastProject && (
                  <button
                    type="button"
                    class="btn btn-danger"
                    disabled={!confirmed || deletingProject}
                    onClick={() => void confirmDeleteCurrentProject()}
                  >
                    {deletingProject ? 'Deleting…' : 'Delete project'}
                  </button>
                )}
              </div>
            </section>
          );
        })()}

        {section === 'agents' && (
          <section class="card">
            <div class="card-header">
              <div>
                <h2 class="card-title">Agents</h2>
                <p class="card-subtitle">
                  Everyone who works here or ever did. Tasks, files, memory and skills stay when you
                  switch. This list only decides who is shown in the chat. Whether a message may start an agent is
                  set for each computer under Settings, Computers.
                </p>
              </div>
              <button type="button" class="btn" onClick={onOpenConnect}>
                Connect an agent
              </button>
            </div>
            <ul class="rows">
              {roster.map((a) => (
                <li key={a.runtime} class="row">
                  <Strand runtime={a.runtime} reach={(a.here.find((h) => h.reach !== 'waits') || a.here[0])?.reach || 'waits'} />
                  <div class="row-main">
                    <span>{a.name}</span>
                    {!a.here.length && <small>Never worked here</small>}
                    {a.here.map((h) => (
                      <small key={h.id}>
                        {h.computer && `${h.computer}: `}
                        {h.off ? TURNED_OFF : REACH[h.reach]}
                        {h.lastSeen > 0 && `. Last worked here ${formatTimeAgo(h.lastSeen)}`}
                      </small>
                    ))}
                  </div>
                  <Check
                    on={picked.includes(a.runtime)}
                    set={(on) =>
                      setSelectedRuntimes(
                        on
                          ? [...selectedRuntimes, a.runtime]
                          : selectedRuntimes.filter((r) => runtimeOf(r) !== a.runtime)
                      )
                    }
                  >
                    <span class="visually-hidden">{a.name} </span>Show in the chat
                  </Check>
                </li>
              ))}
            </ul>
            <button
              type="button"
              class="btn btn-primary form-save"
              style="margin-top:16px"
              disabled={savingAgents}
              onClick={() => void saveAgents()}
            >
              {savingAgents ? 'Saving…' : 'Save'}
            </button>
          </section>
        )}

        {section === 'agents' && user && (
          <LendSettings
            projects={[project]}
            onError={(err) => onNotify(err instanceof Error ? err.message : 'That did not work. Try again.', 'error')}
          />
        )}

        {section === 'sharing' && (
          <SharePanel
            project={project}
            securityMode={info?.security_mode || 'open'}
            inviteTick={inviteTick}
            onNotify={onNotify}
          />
        )}

        {section === 'git' && (
          <form
            class="card stack"
            onSubmit={(e) => {
              e.preventDefault();
              void saveProjectSettings({
                git_remote_url: settings.git_remote_url,
                git_default_branch: settings.git_default_branch,
                repo_label: settings.repo_label || '',
                ...(githubPatInput.trim() ? { github_token: githubPatInput.trim() } : {}),
              });
            }}
          >
            <div>
              <h2 class="card-title">{repoTitle}</h2>
              <p class="card-subtitle">
                Skein only reads. Computers report the state of the repo when an agent starts or
                stops there. To do it by hand, run{' '}
                <code>skein git sync --project {project}</code>.
              </p>
            </div>
            <div class="form-grid">
              <Field label="Address of the repo">
                <input
                  class="input"
                  placeholder="https://github.com/owner/repo"
                  value={settings.git_remote_url}
                  onInput={(e) =>
                    setSettings({ ...settings, git_remote_url: (e.target as HTMLInputElement).value })
                  }
                />
              </Field>
              <Field label="Main branch">
                <input
                  class="input"
                  placeholder="main"
                  value={settings.git_default_branch}
                  onInput={(e) =>
                    setSettings({ ...settings, git_default_branch: (e.target as HTMLInputElement).value })
                  }
                />
              </Field>
            </div>
            <Field label={`What to call it here, if not ${repoPlace || 'Repo'}`}>
              <input
                class="input"
                maxLength={24}
                placeholder={repoPlace || 'Repo'}
                value={settings.repo_label || ''}
                onInput={(e) => setSettings({ ...settings, repo_label: (e.target as HTMLInputElement).value })}
              />
            </Field>
            {repoPlace && repoPlace !== 'GitHub' && (
              <p class="card-subtitle">
                Skein shows the branches and commits that your computers report. It cannot read {requestWord(repoPlace)} and checks from{' '}
                {repoPlace} yet, so there is no token to set here.
              </p>
            )}
            <Field
              hidden={!!repoPlace && repoPlace !== 'GitHub'}
              label={
                <>
                  GitHub token, only needed for private repos{' '}
                  {settings.github_token_configured && <span class="badge badge-green">Saved</span>}
                </>
              }
            >
              <input
                class="input"
                type="password"
                autocomplete="off"
                placeholder={
                  settings.github_token_configured ? 'Paste a new token to replace the saved one' : 'github_pat_…'
                }
                value={githubPatInput}
                onInput={(e) => setGithubPatInput((e.target as HTMLInputElement).value)}
              />
            </Field>
            <p class="card-subtitle" hidden={!!repoPlace && repoPlace !== 'GitHub'}>
              Read access to pull requests and checks is enough. The token stays on the Hub and is
              never shown again.
            </p>
            <button type="submit" class="btn btn-primary form-save" disabled={savingSettings}>
              {savingSettings ? 'Saving…' : 'Save'}
            </button>
          </form>
        )}

        {section === 'skills' && (
          <form
            class="card stack"
            onSubmit={(e) => {
              e.preventDefault();
              void saveProjectSettings({
                skill_evolve_mode: settings.skill_evolve_mode,
                sync_agents_md: settings.sync_agents_md,
                auto_bootstrap_skills: settings.auto_bootstrap_skills,
              });
            }}
          >
            <h2 class="card-title">Skill rules</h2>
            <Field label="When Skein learns something new from a session">
              <select
                class="select"
                value={settings.skill_evolve_mode}
                onChange={(e) =>
                  setSettings({ ...settings, skill_evolve_mode: (e.target as HTMLSelectElement).value })
                }
              >
                <option value="auto">Update the skills, except pinned ones</option>
                <option value="suggest">Suggest a change and wait for my approval</option>
                <option value="manual">Do nothing until I ask</option>
              </select>
            </Field>
            <Check on={settings.sync_agents_md} set={(v) => setSettings({ ...settings, sync_agents_md: v })}>
              Keep Skein's section of <code>AGENTS.md</code> up to date. Your own text in that file is
              never changed.
            </Check>
            <Check
              on={settings.auto_bootstrap_skills}
              set={(v) => setSettings({ ...settings, auto_bootstrap_skills: v })}
            >
              Give new agents starter skills
            </Check>
            <div>
              <p class="card-subtitle" style="margin-bottom:8px">
                To set up the agents on a computer by hand, run this in the project folder (<InstallSkein />):
              </p>
              <pre class="prompt-box">{skillCommands}</pre>
            </div>
            <div class="form-save pill-row">
              <button type="button" class="btn" onClick={() => void copySnippet(skillCommands, 'the commands')}>
                Copy commands
              </button>
              <button type="submit" class="btn btn-primary" disabled={savingSettings}>
                {savingSettings ? 'Saving…' : 'Save'}
              </button>
            </div>
          </form>
        )}

        {section === 'activity' && activity}

        {section === 'account' && user && info?.auth && (
          <AccountPanel user={user} auth={info.auth} onUserChanged={onUserChanged!} onNotify={onNotify} />
        )}
        {section === 'people' && (
          <PeoplePanel projects={projects} project={project} tick={inviteTick} onInvite={onInvite} onNotify={onNotify} />
        )}
        {section === 'sign-in' && <SignInSettings onNotify={onNotify} />}
        {section === 'access' && <AccessPanel onNotify={onNotify} />}
        {section === 'encryption' && (
          <EncryptionPanel user={user} onImportedProject={onImportedProject} onNotify={onNotify} />
        )}

        {section === 'computers' && (
          <>
            {user && <ComputersPanel tick={inviteTick} showOwner={isHost()} onNotify={onNotify} />}
            {!user && <section class="card">
              <div class="card-header">
                <div>
                  <h2 class="card-title">Computers</h2>
                  <p class="card-subtitle">
                    Skein starts agents only on these computers, in the folders you allowed there, and only the
                    agents you turned on here. A new computer starts with every agent off.
                  </p>
                </div>
                <button type="button" class="btn" onClick={() => void loadComputers()}>
                  Refresh
                </button>
              </div>
              {computers && !computers.length && (
                <div class="empty-state">
                  No computer is connected yet. Follow the steps below on the one your agents run on.
                </div>
              )}
              <ul class="rows">
                {(computers || []).map((r) => (
                  <li key={r.runner_id} class="row">
                    <div class="row-main">
                      <span>{r.name}</span>
                      <small>{SYSTEMS[r.os] || r.os}</small>
                      {r.per.map(([slug, here]) => (
                        <AgentSwitches
                          key={slug}
                          runnerId={r.runner_id}
                          project={slug}
                          found={here.found || []}
                          on={here.agents || []}
                          mine={!!here.mine}
                          canTurnOff
                          onChanged={() => void loadComputers()}
                          onError={(err) => onNotify(err instanceof Error ? err.message : 'That did not work. Try again.', 'error')}
                        />
                      ))}
                    </div>
                    <small class="quiet">
                      {isOnline(r)
                        ? r.status === 'busy'
                          ? 'Working'
                          : 'Connected'
                        : `Last seen ${formatTimeAgo(r.last_heartbeat)}`}
                    </small>
                  </li>
                ))}
              </ul>
            </section>}

            {idleHours !== null && (
              <section class="card stack">
                <div>
                  <h2 class="card-title">Conversations</h2>
                  <p class="card-subtitle">
                    A woken agent remembers what you talked about, also after its program closed or the computer
                    restarted. After a quiet time it starts fresh with a short summary.
                  </p>
                </div>
                <Field label="Start fresh after">
                  <select
                    class="select"
                    value={String(idleHours)}
                    onChange={(e) => void saveIdleHours(Number((e.target as HTMLSelectElement).value))}
                  >
                    <option value="1">1 hour without a message</option>
                    <option value="8">8 hours without a message (default)</option>
                    <option value="24">24 hours without a message</option>
                    <option value="0">Only when I say so</option>
                  </select>
                </Field>
              </section>
            )}

            {!user && <section class="card stack">
              <h2 class="card-title">Connect a computer</h2>
              <div class="form-grid">
                <Field label="System">
                  <select
                    class="select"
                    value={system}
                    onChange={(e) => setSystem((e.target as HTMLSelectElement).value as typeof system)}
                  >
                    <option value="macos">Mac</option>
                    <option value="windows">Windows</option>
                    <option value="linux">Linux</option>
                    <option value="mesh">The Hub is on a rented server</option>
                  </select>
                </Field>
                {system !== 'mesh' && (
                  <Field label="Project">
                    <select
                      class="select"
                      value={setupProject}
                      onChange={(e) => setSetupProject((e.target as HTMLSelectElement).value)}
                    >
                      {projects.map((p) => (
                        <option key={p.slug} value={p.slug}>
                          {p.name}
                        </option>
                      ))}
                    </select>
                  </Field>
                )}
              </div>
              <p class="card-subtitle">
                {setup[system].note} <InstallSkein />.
              </p>
              <pre class="prompt-box">{setup[system].cmd}</pre>
              <button
                type="button"
                class="btn btn-primary form-save"
                onClick={() => void copySnippet(setup[system].cmd, 'the commands')}
              >
                Copy commands
              </button>
            </section>}
          </>
        )}

        {section === 'memory' && (
          <>
            <form class="card stack" onSubmit={saveByom}>
              <div>
                <h2 class="card-title">Memory model</h2>
                <p class="card-subtitle">
                  This model writes the summaries agents read when they start.{' '}
                  {onComputer
                    ? 'Unless you use Ollama on that computer, it uses a little of the plan you have there.'
                    : 'It is separate from your coding agents, so their quota is not touched.'}
                </p>
              </div>
              {savedMem?.problem && (
                <div class="warning-banner" role="status">
                  The model did not write the last note, so Skein used its fixed rules. {savedMem.problem}
                </div>
              )}
              <div class="form-grid">
                <Field label="Where it runs">
                  <select
                    class="select"
                    value={memConfig.provider}
                    onChange={(e) => selectProvider((e.target as HTMLSelectElement).value)}
                  >
                    {PROVIDERS.map((p) => (
                      <option key={p.id} value={p.id}>
                        {p.label}
                      </option>
                    ))}
                  </select>
                </Field>
                {OWN_SERVER && memConfig.provider === 'ollama' && (
                  <Field label="Which Ollama">
                    <select
                      class="select"
                      value={onServer ? 'here' : 'custom'}
                      onChange={(e) => selectOllama((e.target as HTMLSelectElement).value === 'here')}
                    >
                      <option value="here">This server, Skein sets it up</option>
                      <option value="custom">Another address</option>
                    </select>
                  </Field>
                )}
                {memConfig.provider !== 'deterministic' && !waitsForSetup && (
                  <>
                    <Field label="Address" hidden={onComputer || onServer}>
                      <input
                        class="input"
                        value={memConfig.base_url}
                        placeholder="http://127.0.0.1:11434"
                        onInput={(e) =>
                          setMemConfig({ ...memConfig, base_url: (e.target as HTMLInputElement).value })
                        }
                      />
                    </Field>
                    <Field label="Model" hidden={onComputer || onServer}>
                      <input
                        class="input"
                        list="memory-models"
                        value={memConfig.model}
                        placeholder="qwen3:4b"
                        onInput={(e) =>
                          setMemConfig({ ...memConfig, model: (e.target as HTMLInputElement).value })
                        }
                      />
                    </Field>
                    <datalist id="memory-models">
                      {(preset?.models || []).map((m) => (
                        <option key={m} value={m} />
                      ))}
                    </datalist>
                    <Field label="Most tokens per day, 0 for no limit">
                      <input
                        class="input"
                        type="number"
                        min="0"
                        step="10000"
                        value={memConfig.daily_token_cap}
                        onInput={(e) =>
                          setMemConfig({
                            ...memConfig,
                            daily_token_cap: Number((e.target as HTMLInputElement).value) || 0,
                          })
                        }
                      />
                    </Field>
                    {preset?.supports_effort !== false && (
                      <Field label="Thinking">
                        <select
                          class="select"
                          value={memConfig.reasoning_effort}
                          onChange={(e) =>
                            setMemConfig({
                              ...memConfig,
                              reasoning_effort: (e.target as HTMLSelectElement).value as ReasoningEffort,
                            })
                          }
                        >
                          {EFFORTS.map((level) => (
                            <option key={level} value={level}>
                              {level[0].toUpperCase() + level.slice(1)}
                            </option>
                          ))}
                        </select>
                      </Field>
                    )}
                  </>
                )}
              </div>

              {memConfig.provider !== 'deterministic' && !onComputer && !onServer && (
                <div class="field">
                  <label for="byom-key">
                    API key{' '}
                    {keySaved ? (
                      <span class="badge badge-green">Saved</span>
                    ) : (
                      !preset?.requires_api_key && '(usually not needed on your own machine)'
                    )}
                  </label>
                  <div style="display:flex;gap:8px">
                    <input
                      id="byom-key"
                      class="input"
                      style="flex:1;min-width:0"
                      type="password"
                      autocomplete="new-password"
                      value={apiKey}
                      placeholder={keySaved ? 'Paste a new key to replace the saved one' : 'Paste your key'}
                      onInput={(e) => setApiKey((e.target as HTMLInputElement).value)}
                    />
                    {keySaved && (
                      <button
                        type="button"
                        class="btn btn-danger"
                        disabled={savingMem}
                        onClick={() => void saveByom(null, '')}
                      >
                        Remove key
                      </button>
                    )}
                  </div>
                  <span class="card-subtitle">Encrypted on the Hub and never shown again.</span>
                </div>
              )}

              <details hidden={memConfig.provider !== 'ollama' || waitsForSetup}>
                <summary>Advanced</summary>
                <div class="stack" style="margin-top:12px">
                  <Check on={memConfig.enable_vectors} set={(v) => setMemConfig({ ...memConfig, enable_vectors: v })}>
                    Search by meaning with a model from Ollama instead of the built-in one
                  </Check>
                  {memConfig.enable_vectors && (
                    <Field label="Model for search by meaning">
                      <input
                        class="input"
                        value={memConfig.embedding_model}
                        placeholder="nomic-embed-text"
                        onInput={(e) =>
                          setMemConfig({ ...memConfig, embedding_model: (e.target as HTMLInputElement).value })
                        }
                      />
                    </Field>
                  )}
                </div>
              </details>

              {memTestResult && (
                <div class={memTestResult.ok ? 'info-banner' : 'warning-banner'} role="status">
                  {memTestResult.ok
                    ? `It works. ${memTestResult.model || memTestResult.provider} answered in ${memTestResult.latency_ms} ms.`
                    : `It does not answer. ${memTestResult.detail}`}
                </div>
              )}

              {onComputer && savedMem?.provider === 'computer' && (
                <p>The notes are written with {savedMem.model}.</p>
              )}

              <div class="form-save pill-row" hidden={waitsForSetup}>
                <button type="button" class="btn" disabled={testingMem} onClick={() => void runByomTest()}>
                  {testingMem ? 'Testing…' : 'Test'}
                </button>
                <button type="submit" class="btn btn-primary" disabled={savingMem}>
                  {savingMem ? 'Saving…' : 'Save'}
                </button>
              </div>
            </form>

            {onComputer && (
              <section class="card stack">
                <h2 class="card-title">Choose the computer</h2>
                <ComputerModel onReady={reloadMemory} />
              </section>
            )}

            {onServer && (
              <section class="card stack">
                <h2 class="card-title">Ollama on this server</h2>
                <OwnServerModel onReady={reloadMemory} />
              </section>
            )}

            <section class="card">
              <h2 class="card-title">Bring your claude-mem history</h2>
              <p class="card-subtitle">
                Usually at <code>~/.claude-mem/claude-mem.db</code>. Your file is not changed, and
                importing it twice adds nothing.
              </p>
              <label class={`btn ${importing ? 'disabled' : ''}`} style="margin-top:12px">
                {importing ? 'Importing…' : 'Choose the file'}
                <input
                  type="file"
                  accept=".db,.sqlite,.sqlite3"
                  class="visually-hidden"
                  disabled={importing}
                  onChange={(e) => {
                    const input = e.target as HTMLInputElement;
                    void importClaudeMem(input.files?.[0]);
                    input.value = '';
                  }}
                />
              </label>
              {imported && (
                <div class="info-banner" role="status" style="margin-top:12px">
                  Added {imported.sessions} sessions, {imported.prompts} prompts,{' '}
                  {imported.observations} observations and {imported.summaries} summaries.
                </div>
              )}
            </section>
          </>
        )}

        {section === 'storage' && (
          <section class="card stack">
            <div>
              <h2 class="card-title">Storage</h2>
              <p class="card-subtitle">
                For shared files and long messages between agents, in all projects together. Files stay
                until you delete them. When it is full, old agent messages go first.
              </p>
            </div>
            <div>
              <div class="progress-track">
                <div class={`progress-fill ${usagePct > 85 ? 'warn' : ''}`} style={{ width: `${usagePct}%` }} />
              </div>
              <p class="card-subtitle">
                {formatBytes(usedBytes)} of {formatBytes(currentMax)} in use
              </p>
            </div>
            <Field label={`New size: ${formatBytes(targetBytes)}`}>
              <input
                type="range"
                class="quota-slider"
                min="0"
                max="1000"
                aria-valuetext={formatBytes(targetBytes)}
                value={bytesToSlider(targetBytes)}
                onInput={(e) => {
                  const next = sliderToBytes(Number((e.target as HTMLInputElement).value));
                  setTargetBytes(next);
                  setCustomGb((next / GIB).toFixed(2));
                }}
              />
            </Field>
            <div class="pill-row">
              {QUOTA_PRESETS.map((p) => (
                <button
                  key={p.label}
                  type="button"
                  class={`filter-pill ${targetBytes === p.bytes ? 'active' : ''}`}
                  aria-pressed={targetBytes === p.bytes}
                  onClick={() => {
                    setTargetBytes(p.bytes);
                    setCustomGb((p.bytes / GIB).toFixed(2));
                  }}
                >
                  {p.label}
                </button>
              ))}
            </div>
            <div class="form-grid">
              <Field label="Exact size in GiB">
                <input
                  class="input"
                  type="number"
                  step="0.25"
                  min="0.25"
                  value={customGb}
                  onInput={(e) => {
                    const val = (e.target as HTMLInputElement).value;
                    setCustomGb(val);
                    const num = parseFloat(val);
                    if (Number.isFinite(num) && num >= 0.25) setTargetBytes(Math.round(num * GIB));
                  }}
                />
              </Field>
              <Field label="Delete long messages between agents after">
                <select
                  class="select"
                  value={String(targetTtl)}
                  onChange={(e) => setTargetTtl(Number((e.target as HTMLSelectElement).value))}
                >
                  {!TTL_OPTIONS.some((o) => o.secs === targetTtl) && (
                    <option value={String(targetTtl)}>{formatTtl(targetTtl)}</option>
                  )}
                  {TTL_OPTIONS.map((o) => (
                    <option key={o.secs} value={String(o.secs)}>
                      {o.label}
                    </option>
                  ))}
                </select>
              </Field>
            </div>
            <button
              type="button"
              class="btn btn-primary form-save"
              disabled={savingScratch}
              onClick={() => void saveScratchQuota()}
            >
              {savingScratch ? 'Saving…' : 'Save'}
            </button>
          </section>
        )}
        {section === 'storage' && (
          <StorageUse
            names={Object.fromEntries(projects.map((p) => [p.slug, p.name]))}
            onChanged={onRefreshScratch}
            onNotify={onNotify}
          />
        )}

        {section === 'limits' && (
          <form class="card stack" onSubmit={saveWireGuardrails}>
            <div>
              <h2 class="card-title">Message limits</h2>
              <p class="card-subtitle">
                These keep agents from talking to each other forever. Your own messages are not
                limited.
              </p>
            </div>
            <div class="form-grid">
              <Field label="Longest message between agents">
                <select
                  class="select"
                  value={wireConfig.default_tier}
                  onChange={(e) =>
                    setWireConfig({
                      ...wireConfig,
                      default_tier: (e.target as HTMLSelectElement).value as WireTier,
                    })
                  }
                >
                  {TIERS.map((t) => (
                    <option key={t.id} value={t.id}>
                      {t.label}
                    </option>
                  ))}
                </select>
              </Field>
              {(
                [
                  ['max_msgs_per_5min', 'Messages per agent in 5 minutes', 3, 500, 1, 15],
                  ['max_tokens_per_hour', 'Tokens per agent in an hour', 250, undefined, 250, 2500],
                  ['cooldown_secs', 'Pause after reaching a limit, in seconds', 10, 600, 1, 60],
                ] as const
              ).map(([key, label, min, max, step, fallback]) => (
                <Field key={key} label={label}>
                  <input
                    class="input"
                    type="number"
                    min={min}
                    max={max}
                    step={step}
                    value={wireConfig[key]}
                    onInput={(e) =>
                      setWireConfig({
                        ...wireConfig,
                        [key]: Number((e.target as HTMLInputElement).value) || fallback,
                      })
                    }
                  />
                </Field>
              ))}
            </div>
            <Check on={wireConfig.auto_spill} set={(v) => setWireConfig({ ...wireConfig, auto_spill: v })}>
              Store the rest of a longer message, instead of refusing it
            </Check>
            <button type="submit" class="btn btn-primary form-save" disabled={savingWire}>
              {savingWire ? 'Saving…' : 'Save'}
            </button>
          </form>
        )}

        {section === 'security' && (
          <SecurityPanel project={project} securityMode={info?.security_mode || 'open'} onNotify={onNotify} />
        )}

        {section === 'usage' && usage}
      </div>
    </div>
  );
}
