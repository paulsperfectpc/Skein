import { useEffect, useState } from 'preact/hooks';
import { api } from '../api';
import type {
  AgentRuntime,
  HubInfo,
  MemoryConfig,
  MemoryTestResponse,
  ProjectAgent,
  ProjectSettings,
  ScratchConfig,
  SettingsSection,
  WakeRequest,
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
} from '../utils';
import { SecurityPanel } from './SecurityPanel';

interface SettingsPageProps {
  project: string;
  info: HubInfo | null;
  section: SettingsSection;
  projectAgents: ProjectAgent[];
  runners: WakeRunner[];
  wakes: WakeRequest[];
  scratchConfig: ScratchConfig | null;
  onSelectSection: (s: SettingsSection) => void;
  onAgentsChanged: (agents: ProjectAgent[]) => void;
  onRefreshScratch: () => Promise<void>;
  onRefreshRunnersAndWakes: () => Promise<void>;
  onRefreshAll: () => Promise<void>;
  onOpenConnect: () => void;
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
  { label: '2 GiB (Default)', bytes: 2 * GIB },
  { label: '5 GiB', bytes: 5 * GIB },
  { label: '10 GiB', bytes: 10 * GIB },
  { label: '25 GiB', bytes: 25 * GIB },
  { label: '50 GiB', bytes: 50 * GIB },
];

const TTL_OPTIONS = [
  { label: '1 hour', secs: 3600 },
  { label: '24 hours', secs: 86400 },
  { label: '72 hours (Default)', secs: 259200 },
  { label: '7 days', secs: 604800 },
  { label: '30 days', secs: 2592000 },
];

const OLLAMA_PRESETS = [
  { model: 'qwen3:4b', note: '8 GB VRAM sweet spot' },
  { model: 'qwen2.5-coder:7b', note: 'Code-heavy 8 GB' },
  { model: 'qwen3:8b', note: '12–16 GB VRAM' },
  { model: 'qwen3:1.7b', note: 'CPU / shared laptop' },
];

function bytesToSlider(bytes: number): number {
  const clamped = Math.max(256 * MIB, Math.min(64 * GIB, bytes));
  return Math.round(((Math.log2(clamped) - MIN_LOG) / (MAX_LOG - MIN_LOG)) * 1000);
}

function sliderToBytes(pos: number): number {
  const raw = Math.pow(2, MIN_LOG + (pos / 1000) * (MAX_LOG - MIN_LOG));
  return Math.max(256 * MIB, Math.round(raw / (64 * MIB)) * (64 * MIB));
}

const SECTIONS: Array<{ id: SettingsSection; icon: string; label: string }> = [
  { id: 'general', icon: '◈', label: 'General & Agents' },
  { id: 'wake', icon: '⚡', label: 'Remote Wake & Runners' },
  { id: 'skills', icon: '✦', label: 'Skills & Harness' },
  { id: 'git', icon: '⎇', label: 'Git & Repos' },
  { id: 'scratch', icon: '◫', label: 'Scratch Storage' },
  { id: 'wire', icon: '▤', label: 'Wire Guardrails' },
  { id: 'memory', icon: '◉', label: 'Memory & BYOM' },
  { id: 'security', icon: '🛡', label: 'Security & Audit' },
];

export function SettingsPage({
  project,
  info,
  section,
  projectAgents,
  runners,
  wakes,
  scratchConfig,
  onSelectSection,
  onAgentsChanged,
  onRefreshScratch,
  onRefreshRunnersAndWakes,
  onRefreshAll,
  onOpenConnect,
  onNotify,
}: SettingsPageProps) {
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
  const [githubPatInput, setGithubPatInput] = useState('');
  const [savingSettings, setSavingSettings] = useState(false);

  // Roster toggles
  const [selectedRuntimes, setSelectedRuntimes] = useState<AgentRuntime[]>(() =>
    projectAgents.filter((a) => a.enabled).map((a) => a.runtime)
  );
  const [savingAgents, setSavingAgents] = useState(false);

  // Remote Wake OS Helper Tab
  const [wakeOsTab, setWakeOsTab] = useState<'macos' | 'windows' | 'linux' | 'mesh'>('macos');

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
    embedding_model: 'nomic-embed-text',
    enable_vectors: false,
    daily_token_cap: 250000,
    allow_oauth_bridge: false,
  });
  const [savingMem, setSavingMem] = useState(false);
  const [testingMem, setTestingMem] = useState(false);
  const [memTestResult, setMemTestResult] = useState<MemoryTestResponse | null>(null);

  useEffect(() => {
    setSelectedRuntimes(projectAgents.filter((a) => a.enabled).map((a) => a.runtime));
  }, [projectAgents]);

  useEffect(() => {
    setTargetBytes(currentMax);
    setCustomGb((currentMax / GIB).toFixed(2));
    setTargetTtl(currentTtl);
  }, [currentMax, currentTtl]);

  useEffect(() => {
    Promise.allSettled([
      api.getProjectSettings(project),
      api.getWireConfig(),
      api.getMemoryConfig(),
    ]).then(([projRes, wireRes, memRes]) => {
      if (projRes.status === 'fulfilled') setSettings(projRes.value);
      if (wireRes.status === 'fulfilled') setWireConfig(wireRes.value);
      if (memRes.status === 'fulfilled') setMemConfig(memRes.value);
    });
  }, [project]);

  async function saveProjectSettings(
    patch: Partial<
      Omit<ProjectSettings, 'project' | 'github_token_configured' | 'updated_at'> & {
        github_token?: string;
      }
    >,
    toastLabel = 'Saved project settings'
  ) {
    setSavingSettings(true);
    try {
      const updated = await api.updateProjectSettings(project, patch);
      setSettings(updated);
      setGithubPatInput('');
      onNotify(toastLabel, 'ok');
      void onRefreshAll();
    } catch (err) {
      onNotify(err instanceof Error ? err.message : 'Failed to save settings', 'error');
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
      onNotify(`Saved ${res.agents.length} active agent(s) with 100% context carryover`, 'ok');
    } catch (err) {
      onNotify(err instanceof Error ? err.message : 'Could not update agents', 'error');
    } finally {
      setSavingAgents(false);
    }
  }

  async function saveScratchQuota() {
    if (targetBytes < 256 * MIB) {
      onNotify('Minimum scratch quota floor is 256 MiB.', 'error');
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
        `Resized Scratch Workspace live to ${formatBytes(targetBytes)} (TTL ${formatTtl(targetTtl)})`,
        'ok'
      );
    } catch (err) {
      onNotify(err instanceof Error ? err.message : 'Scratch resize failed', 'error');
    } finally {
      setSavingScratch(false);
    }
  }

  async function saveWireGuardrails(e: Event) {
    e.preventDefault();
    setSavingWire(true);
    try {
      const [hubUpdated] = await Promise.all([
        api.updateWireConfig(wireConfig),
        api.updateProjectSettings(project, {
          wire_tier: settings.wire_tier,
          auto_spill: settings.auto_spill,
        }),
      ]);
      setWireConfig(hubUpdated);
      onNotify('Updated Wire Guardrails & Circuit Breaker settings', 'ok');
      void onRefreshAll();
    } catch (err) {
      onNotify(err instanceof Error ? err.message : 'Could not save wire config', 'error');
    } finally {
      setSavingWire(false);
    }
  }

  async function saveByom(e: Event) {
    e.preventDefault();
    setSavingMem(true);
    try {
      const updated = await api.updateMemoryConfig(memConfig);
      setMemConfig(updated);
      onNotify(`Saved BYOM worker: ${updated.provider} (${updated.model})`, 'ok');
      void onRefreshAll();
    } catch (err) {
      onNotify(err instanceof Error ? err.message : 'Failed to save BYOM settings', 'error');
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
      });
      setMemTestResult(res);
      onNotify(
        res.ok
          ? `BYOM reachable (${res.latency_ms} ms): ${res.detail}`
          : `BYOM check failed: ${res.detail}`,
        res.ok ? 'ok' : 'error'
      );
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

  async function copySnippet(text: string, label: string) {
    await copyText(text);
    onNotify(`Copied ${label}`, 'ok');
  }

  const origin = buildHubOrigin();
  const natsUrl = info?.nats_url || 'nats://127.0.0.1:4222';
  const usagePct = currentMax > 0 ? Math.min(100, (usedBytes / currentMax) * 100) : 0;

  const osSetupCommands: Record<'macos' | 'windows' | 'linux' | 'mesh', { title: string; cmd: string; note: string }> = {
    macos: {
      title: 'macOS (Outbound skein runner + LaunchAgent)',
      note: 'Opens an outbound connection to your Hub — zero inbound ports, zero SSH keys on the server, and strict local folder/agent allowlist in ~/.skein/runner.toml.',
      cmd: `# 1. Initialize strict local allowlist (~/.skein/runner.toml)
skein runner init --hub ${origin} --nats ${natsUrl} --project ${project} --dir "$PWD"

# 2. Run foreground test (verify it turns green above!)
skein runner start

# 3. Auto-start at login: see docs/REMOTE_WAKE_SECURITY.md for LaunchAgent plist`,
    },
    windows: {
      title: 'Windows 11 & Windows Server (Outbound skein runner + Scheduled Task)',
      note: 'Run inside your interactive Windows user session so both CLI agents (claude/codex/agy) and GUI desktop notifications work cleanly with zero OpenSSH exposure.',
      cmd: `# PowerShell (Windows 11 or Windows Server):
skein.exe runner init --hub ${origin} --nats ${natsUrl} --project ${project} --dir "$PWD"
skein.exe runner start

# Optional auto-start at logon (runs as current user, no inbound firewall rules!):
$Action = New-ScheduledTaskAction -Execute "$env:USERPROFILE\\.skein\\bin\\skein.exe" -Argument "runner start"
$Trigger = New-ScheduledTaskTrigger -AtLogOn -User $env:USERNAME
Register-ScheduledTask -TaskName "SkeinRunner" -Action $Action -Trigger $Trigger`,
    },
    linux: {
      title: 'Linux Desktop / Workstation (Outbound skein runner + systemd --user)',
      note: 'Uses systemd user units with loginctl enable-linger so your workstation stays wakeable without root privileges or open SSH ports.',
      cmd: `# 1. Create allowlist (~/.skein/runner.toml)
skein runner init --hub ${origin} --nats ${natsUrl} --project ${project} --dir "$PWD"

# 2. Start & verify
skein runner start

# 3. Persistent user service: see docs/REMOTE_WAKE_SECURITY.md for ~/.config/systemd/user/skein-runner.service`,
    },
    mesh: {
      title: 'Self-Hosted Cloud / VPS (Tailscale, NetBird, or WireGuard Mesh)',
      note: 'Never expose raw NATS port 4222 to the public internet! Join your VPS + desktops to a private Tailscale/NetBird/WireGuard mesh, or point skein runner at HTTPS/WSS behind Caddy/Traefik.',
      cmd: `# Recommended: bind Hub/NATS to your private Tailscale/NetBird/WireGuard interface
# Example runner.toml pointing at a private mesh host:
#   hub_url  = "https://skein.your-tailnet.ts.net"
#   nats_url = "nats://100.x.y.z:4222"   # Private mesh IP only!
# Full Tailscale, NetBird, WireGuard & hardened optional SSH guides: docs/REMOTE_WAKE_SECURITY.md`,
    },
  };

  return (
    <div class="page-wrap">
      <div class="page-header">
        <div>
          <h1 class="page-title">
            ⚙ Settings
            <span class="badge badge-accent">{project}</span>
          </h1>
          <p class="page-subtitle">
            All project configuration, remote wake runners, storage quotas, wire guardrails, BYOM
            summarizers, and security controls in one calm hub.
          </p>
        </div>
      </div>

      <div class="two-col-sidebar">
        {/* Left Settings Navigation */}
        <aside class="card" style="padding:10px">
          <nav class="settings-nav" aria-label="Settings Sections">
            {SECTIONS.map((s) => (
              <button
                key={s.id}
                type="button"
                class={`settings-nav-btn ${section === s.id ? 'active' : ''}`}
                onClick={() => onSelectSection(s.id)}
              >
                <span style="width:18px;text-align:center">{s.icon}</span>
                <span>{s.label}</span>
              </button>
            ))}
          </nav>
        </aside>

        {/* Right Active Settings Section */}
        <div style="display:flex;flex-direction:column;gap:16px;min-width:0">
          {/* 1. General & Agents */}
          {section === 'general' && (
            <>
              <section class="card">
                <div class="card-header">
                  <div>
                    <h2 class="card-title">General Project Settings</h2>
                    <p class="card-subtitle">
                      Metadata &amp; stack hints used to keep skills and summaries razor-sharp.
                    </p>
                  </div>
                </div>
                <form
                  onSubmit={(e) => {
                    e.preventDefault();
                    void saveProjectSettings(
                      {
                        name: settings.name,
                        default_sprint: settings.default_sprint,
                        description: settings.description,
                        detected_stack: settings.detected_stack,
                      },
                      'Saved General settings'
                    );
                  }}
                  style="display:flex;flex-direction:column;gap:12px"
                >
                  <div class="form-grid">
                    <div class="field">
                      <label>Display Name</label>
                      <input
                        class="input"
                        value={settings.name}
                        onInput={(e) =>
                          setSettings({ ...settings, name: (e.target as HTMLInputElement).value })
                        }
                      />
                    </div>
                    <div class="field">
                      <label>Default Sprint</label>
                      <input
                        class="input mono"
                        value={settings.default_sprint}
                        onInput={(e) =>
                          setSettings({
                            ...settings,
                            default_sprint: (e.target as HTMLInputElement).value,
                          })
                        }
                      />
                    </div>
                  </div>

                  <div class="field">
                    <label>Project Description</label>
                    <textarea
                      class="textarea"
                      style="min-height:68px"
                      value={settings.description}
                      onInput={(e) =>
                        setSettings({
                          ...settings,
                          description: (e.target as HTMLTextAreaElement).value,
                        })
                      }
                    />
                  </div>

                  <div class="field">
                    <label>Detected Stack Tags</label>
                    <div class="pill-row">
                      {STACK_PRESETS.map((st) => {
                        const on = (settings.detected_stack || []).includes(st);
                        return (
                          <button
                            key={st}
                            type="button"
                            class={`filter-pill ${on ? 'active' : ''}`}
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
                  </div>

                  <div style="display:flex;justify-content:flex-end">
                    <button type="submit" class="btn btn-primary" disabled={savingSettings}>
                      {savingSettings ? 'Saving…' : 'Save General Settings'}
                    </button>
                  </div>
                </form>
              </section>

              <section class="card">
                <div class="card-header">
                  <div>
                    <h2 class="card-title">Active Project Agents</h2>
                    <p class="card-subtitle">
                      Switch agents anytime — 100% of tasks, comms, memory, scratch, git snapshots
                      &amp; skills carry over automatically.
                    </p>
                  </div>
                  <button type="button" class="btn btn-sm btn-accent" onClick={onOpenConnect}>
                    + Connect / Swap Modal
                  </button>
                </div>

                <div class="agent-pick-grid" style="margin-bottom:12px">
                  {AGENT_CATALOG.map((agent) => {
                    const active = selectedRuntimes.includes(agent.id);
                    return (
                      <button
                        key={agent.id}
                        type="button"
                        class={`agent-pick-card ${active ? 'selected' : ''}`}
                        onClick={() =>
                          setSelectedRuntimes((prev) =>
                            prev.includes(agent.id)
                              ? prev.filter((x) => x !== agent.id)
                              : [...prev, agent.id]
                          )
                        }
                      >
                        <div style="display:flex;justify-content:space-between;align-items:center">
                          <span style="font-weight:650">{agent.short}</span>
                          <span class="mono" style="font-size:11px;color:var(--accent)">
                            {active ? '✓ Active' : '+ Add'}
                          </span>
                        </div>
                        <span style="font-size:11.5px;color:var(--text-muted)">{agent.tagline}</span>
                      </button>
                    );
                  })}
                </div>

                <div style="display:flex;justify-content:flex-end">
                  <button
                    type="button"
                    class="btn btn-primary"
                    disabled={savingAgents}
                    onClick={() => void saveAgents()}
                  >
                    {savingAgents ? 'Syncing Roster…' : 'Save Active Agents'}
                  </button>
                </div>
              </section>
            </>
          )}

          {/* 2. Remote Wake & Runners */}
          {section === 'wake' && (
            <>
              <section class="card">
                <div class="card-header">
                  <div>
                    <h2 class="card-title">
                      ⚡ Connected Outbound Runners ({runners.length})
                    </h2>
                    <p class="card-subtitle">
                      Outbound <code class="mono">skein runner</code> daemons let you wake idle CLI
                      or GUI agents from Workspace with <strong>zero inbound SSH</strong> and a
                      strict local allowlist.
                    </p>
                  </div>
                  <button
                    type="button"
                    class="btn btn-sm"
                    onClick={() => void onRefreshRunnersAndWakes()}
                  >
                    ↻ Refresh
                  </button>
                </div>

                {runners.length === 0 ? (
                  <div class="card-subtle empty-state">
                    No <code class="mono">skein runner</code> connected for{' '}
                    <code class="mono">{project}</code> yet. Follow the OS setup helper below to
                    connect a Mac, Windows 11/Server, or Linux machine in 30 seconds.
                  </div>
                ) : (
                  <div class="table-wrap">
                    <table class="data-table">
                      <thead>
                        <tr>
                          <th>Runner</th>
                          <th>Status</th>
                          <th>OS / Transport</th>
                          <th>Allowed Agents</th>
                          <th>Allowed Projects</th>
                          <th>Heartbeat</th>
                        </tr>
                      </thead>
                      <tbody>
                        {runners.map((r) => {
                          const online = r.is_online !== false && r.status !== 'offline';
                          return (
                            <tr key={r.runner_id}>
                              <td>
                                <div style="font-weight:650">{r.name}</div>
                                <div class="mono" style="font-size:11px;color:var(--text-dim)">
                                  {r.runner_id}
                                </div>
                              </td>
                              <td>
                                <span
                                  class={`badge ${
                                    online
                                      ? r.status === 'busy'
                                        ? 'badge-amber'
                                        : 'badge-green'
                                      : 'badge-rose'
                                  }`}
                                >
                                  {online ? r.status : 'offline'}
                                </span>
                              </td>
                              <td class="mono" style="font-size:12px">
                                {r.os} · {r.transport}
                              </td>
                              <td>
                                <div class="pill-row">
                                  {(r.agents || []).map((ag) => (
                                    <span class="badge" key={ag}>
                                      {ag}
                                    </span>
                                  ))}
                                </div>
                              </td>
                              <td class="mono" style="font-size:12px">
                                {(r.projects || []).join(', ') || '*'}
                              </td>
                              <td style="font-size:12px;color:var(--text-muted)">
                                {formatTimeAgo(r.last_heartbeat)}
                              </td>
                            </tr>
                          );
                        })}
                      </tbody>
                    </table>
                  </div>
                )}
              </section>

              {/* OS Setup Helper */}
              <section class="card">
                <div class="card-header">
                  <div>
                    <h3 class="card-title">Outbound `skein runner` OS Setup Helper</h3>
                    <p class="card-subtitle">
                      Safe <code class="mono">argv</code>-only spawning (zero{' '}
                      <code class="mono">sh -c</code>/<code class="mono">cmd /c</code>), local{' '}
                      <code class="mono">runner.toml</code> directory/agent allowlist, and full{' '}
                      <code class="mono">SKEIN_AUDIT</code> logging. See{' '}
                      <code class="mono">docs/REMOTE_WAKE_SECURITY.md</code> for complete guides.
                    </p>
                  </div>
                </div>

                <div class="pill-row" style="margin-bottom:12px">
                  {(
                    [
                      ['macos', 'macOS'],
                      ['windows', 'Windows 11 / Server'],
                      ['linux', 'Linux'],
                      ['mesh', 'Cloud (Tailscale / NetBird / WG)'],
                    ] as const
                  ).map(([id, label]) => (
                    <button
                      key={id}
                      type="button"
                      class={`filter-pill ${wakeOsTab === id ? 'active' : ''}`}
                      onClick={() => setWakeOsTab(id)}
                    >
                      {label}
                    </button>
                  ))}
                </div>

                <div style="display:flex;flex-direction:column;gap:8px">
                  <div style="font-weight:650;font-size:13.5px">
                    {osSetupCommands[wakeOsTab].title}
                  </div>
                  <div style="font-size:12.5px;color:var(--text-muted)">
                    {osSetupCommands[wakeOsTab].note}
                  </div>
                  <pre class="prompt-box">{osSetupCommands[wakeOsTab].cmd}</pre>
                  <div style="display:flex;justify-content:flex-end">
                    <button
                      type="button"
                      class="btn btn-sm btn-primary"
                      onClick={() =>
                        void copySnippet(
                          osSetupCommands[wakeOsTab].cmd,
                          osSetupCommands[wakeOsTab].title
                        )
                      }
                    >
                      📋 Copy Setup Commands
                    </button>
                  </div>
                </div>
              </section>

              {/* Wake History Log */}
              <section class="card">
                <div class="card-header">
                  <h3 class="card-title">Recent Wake Requests ({wakes.length})</h3>
                </div>
                {wakes.length === 0 ? (
                  <div class="empty-state">
                    No wake requests dispatched yet. Use <strong>⚡ Send &amp; Wake</strong> in
                    Workspace to summon an agent!
                  </div>
                ) : (
                  <div class="table-wrap">
                    <table class="data-table">
                      <thead>
                        <tr>
                          <th>ID</th>
                          <th>Target</th>
                          <th>Status</th>
                          <th>Prompt</th>
                          <th>Runner / Note</th>
                          <th>Updated</th>
                        </tr>
                      </thead>
                      <tbody>
                        {wakes.map((w) => (
                          <tr key={w.id}>
                            <td class="mono" style="font-size:11.5px">
                              {w.id}
                            </td>
                            <td style="font-weight:650">@{w.target_agent}</td>
                            <td>
                              <span
                                class={`badge ${
                                  w.status === 'completed'
                                    ? 'badge-green'
                                    : w.status === 'rejected' || w.status === 'failed'
                                    ? 'badge-rose'
                                    : 'badge-amber'
                                }`}
                              >
                                {w.status}
                              </span>
                            </td>
                            <td style="max-width:260px;font-size:12.5px">
                              {w.prompt.slice(0, 120)}
                              {w.prompt.length > 120 ? '…' : ''}
                            </td>
                            <td style="font-size:12px;color:var(--text-muted)">
                              {w.runner_id && <div class="mono">{w.runner_id}</div>}
                              <div>{w.result_note || '—'}</div>
                            </td>
                            <td style="font-size:11.5px;color:var(--text-dim)">
                              {formatTimeAgo(w.updated_at)}
                            </td>
                          </tr>
                        ))}
                      </tbody>
                    </table>
                  </div>
                )}
              </section>
            </>
          )}

          {/* 3. Skills & Harness */}
          {section === 'skills' && (
            <section class="card">
              <div class="card-header">
                <div>
                  <h2 class="card-title">Skills &amp; Universal Harness</h2>
                  <p class="card-subtitle">
                    Controls how Skein evolves skills asynchronously (0 primary quota burn) and
                    compiles <code class="mono">AGENTS.md</code> managed fences.
                  </p>
                </div>
              </div>

              <form
                onSubmit={(e) => {
                  e.preventDefault();
                  void saveProjectSettings(
                    {
                      skill_evolve_mode: settings.skill_evolve_mode,
                      sync_agents_md: settings.sync_agents_md,
                      auto_bootstrap_skills: settings.auto_bootstrap_skills,
                    },
                    'Saved Skills & Harness settings'
                  );
                }}
                style="display:flex;flex-direction:column;gap:14px"
              >
                <div class="field">
                  <label>Skill Evolution Mode</label>
                  <select
                    class="select"
                    value={settings.skill_evolve_mode}
                    onChange={(e) =>
                      setSettings({
                        ...settings,
                        skill_evolve_mode: (e.target as HTMLSelectElement).value,
                      })
                    }
                  >
                    <option value="auto">Auto — automatically apply refinements (skip pinned)</option>
                    <option value="suggest">Suggest — create Proposed skills for 1-click review</option>
                    <option value="manual">Manual — evolve only when triggered explicitly</option>
                  </select>
                </div>

                <label style="display:flex;align-items:center;gap:8px;cursor:pointer;font-size:13px">
                  <input
                    type="checkbox"
                    checked={settings.sync_agents_md}
                    onChange={(e) =>
                      setSettings({
                        ...settings,
                        sync_agents_md: (e.target as HTMLInputElement).checked,
                      })
                    }
                  />
                  <span>
                    Compile managed <code class="mono">&lt;!-- SKEIN:MANAGED:START/END --&gt;</code>{' '}
                    fence in <code class="mono">AGENTS.md</code> (never overwrites user text)
                  </span>
                </label>

                <label style="display:flex;align-items:center;gap:8px;cursor:pointer;font-size:13px">
                  <input
                    type="checkbox"
                    checked={settings.auto_bootstrap_skills}
                    onChange={(e) =>
                      setSettings({
                        ...settings,
                        auto_bootstrap_skills: (e.target as HTMLInputElement).checked,
                      })
                    }
                  />
                  <span>Auto-bootstrap per-agent starter skills when adding new runtimes</span>
                </label>

                <div class="field">
                  <label>CLI Wiring &amp; Antigravity Native Installer</label>
                  <pre class="prompt-box">{`skein install --claude --codex --gemini --antigravity --vscode
skein skills sync --project ${project}
skein doctor --project ${project}`}</pre>
                </div>

                <div style="display:flex;justify-content:space-between;align-items:center">
                  <button
                    type="button"
                    class="btn btn-sm"
                    onClick={() =>
                      void copySnippet(
                        `skein install --claude --codex --gemini --antigravity --vscode && skein skills sync --project ${project}`,
                        'CLI install command'
                      )
                    }
                  >
                    📋 Copy Install Command
                  </button>
                  <button type="submit" class="btn btn-primary" disabled={savingSettings}>
                    {savingSettings ? 'Saving…' : 'Save Skills Settings'}
                  </button>
                </div>
              </form>
            </section>
          )}

          {/* 4. Git & Repos */}
          {section === 'git' && (
            <section class="card">
              <div class="card-header">
                <div>
                  <h2 class="card-title">Git &amp; Repo Integration</h2>
                  <p class="card-subtitle">
                    Remote URLs are always credential-scrubbed. Optional read-only GitHub PATs are
                    stored hub-locally and NEVER returned in API responses.
                  </p>
                </div>
                {settings.github_token_configured && (
                  <span class="badge badge-green">✓ GitHub PAT Configured</span>
                )}
              </div>

              <form
                onSubmit={(e) => {
                  e.preventDefault();
                  void saveProjectSettings(
                    {
                      git_remote_url: settings.git_remote_url,
                      git_default_branch: settings.git_default_branch,
                      ...(githubPatInput.trim() ? { github_token: githubPatInput.trim() } : {}),
                    },
                    'Saved Git & Repo settings'
                  );
                }}
                style="display:flex;flex-direction:column;gap:14px"
              >
                <div class="form-grid">
                  <div class="field">
                    <label>Git Remote URL (public or private GitHub repo)</label>
                    <input
                      class="input mono"
                      placeholder="https://github.com/owner/repo"
                      value={settings.git_remote_url}
                      onInput={(e) =>
                        setSettings({
                          ...settings,
                          git_remote_url: (e.target as HTMLInputElement).value,
                        })
                      }
                    />
                  </div>
                  <div class="field">
                    <label>Default Branch (Metro-Map Trunk)</label>
                    <input
                      class="input mono"
                      placeholder="main"
                      value={settings.git_default_branch}
                      onInput={(e) =>
                        setSettings({
                          ...settings,
                          git_default_branch: (e.target as HTMLInputElement).value,
                        })
                      }
                    />
                  </div>
                </div>

                <div class="field">
                  <label>
                    Optional Read-Only GitHub PAT (for private PR/CI status refresh — leave blank
                    for public repos or to keep existing token)
                  </label>
                  <input
                    class="input mono"
                    type="password"
                    autocomplete="off"
                    placeholder={
                      settings.github_token_configured
                        ? '•••••••• (already configured — enter new token to replace)'
                        : 'github_pat_... (read-only Pull Requests & Checks scope)'
                    }
                    value={githubPatInput}
                    onInput={(e) => setGithubPatInput((e.target as HTMLInputElement).value)}
                  />
                </div>

                <div class="card-subtle" style="font-size:12.5px">
                  <strong>Multi-Machine Sync Tip:</strong> Run{' '}
                  <code class="mono">skein git sync --project {project}</code> from any workstation
                  (also runs automatically on <code class="mono">SessionStart</code> /{' '}
                  <code class="mono">Stop</code> hooks in &lt;25 ms).
                </div>

                <div style="display:flex;justify-content:flex-end">
                  <button type="submit" class="btn btn-primary" disabled={savingSettings}>
                    {savingSettings ? 'Saving…' : 'Save Git Settings'}
                  </button>
                </div>
              </form>
            </section>
          )}

          {/* 5. Scratch Storage (Quota Slider + TTL moved cleanly here!) */}
          {section === 'scratch' && (
            <section class="card">
              <div class="card-header">
                <div>
                  <h2 class="card-title">
                    Scratch Storage Quota &amp; TTL
                    <span class="badge badge-accent">{formatBytes(currentMax)} cap</span>
                  </h2>
                  <p class="card-subtitle">
                    Dedicated decoupled <code class="mono">skein_scratch</code> volume (`zstd` +
                    SHA-256). Resize live from 256 MiB up to 64 GiB with zero data wipe — shrinking
                    gracefully LRU-evicts oldest unpinned artifacts.
                  </p>
                </div>
                <span class="mono" style="font-size:13px;font-weight:700">
                  {formatBytes(usedBytes)} / {formatBytes(currentMax)} ({usagePct.toFixed(1)}%)
                </span>
              </div>

              <div class="progress-track" style="height:9px;margin-bottom:16px">
                <div
                  class={`progress-fill ${usagePct > 85 ? 'warn' : ''}`}
                  style={{ width: `${usagePct}%` }}
                />
              </div>

              <div style="display:flex;flex-direction:column;gap:14px">
                <div>
                  <div style="display:flex;justify-content:space-between;font-size:12px;margin-bottom:5px">
                    <span style="color:var(--text-muted)">
                      Live Quota Slider (256 MiB – 64 GiB)
                    </span>
                    <span class="mono" style="font-weight:700;color:var(--accent)">
                      Target: {formatBytes(targetBytes)}
                    </span>
                  </div>
                  <input
                    type="range"
                    class="quota-slider"
                    min="0"
                    max="1000"
                    value={bytesToSlider(targetBytes)}
                    onInput={(e) => {
                      const next = sliderToBytes(Number((e.target as HTMLInputElement).value));
                      setTargetBytes(next);
                      setCustomGb((next / GIB).toFixed(2));
                    }}
                  />
                </div>

                <div class="pill-row">
                  {QUOTA_PRESETS.map((p) => (
                    <button
                      key={p.label}
                      type="button"
                      class={`filter-pill ${targetBytes === p.bytes ? 'active' : ''}`}
                      onClick={() => {
                        setTargetBytes(p.bytes);
                        setCustomGb((p.bytes / GIB).toFixed(2));
                      }}
                    >
                      {p.label}
                    </button>
                  ))}
                </div>

                <div class="form-grid" style="align-items:end">
                  <div class="field">
                    <label>Custom Quota (GiB)</label>
                    <input
                      class="input mono"
                      type="number"
                      step="0.25"
                      min="0.25"
                      value={customGb}
                      onInput={(e) => {
                        const val = (e.target as HTMLInputElement).value;
                        setCustomGb(val);
                        const num = parseFloat(val);
                        if (Number.isFinite(num) && num >= 0.25) {
                          setTargetBytes(Math.round(num * GIB));
                        }
                      }}
                    />
                  </div>
                  <div class="field">
                    <label>Default Artifact TTL</label>
                    <select
                      class="select"
                      value={String(targetTtl)}
                      onChange={(e) => setTargetTtl(Number((e.target as HTMLSelectElement).value))}
                    >
                      {TTL_OPTIONS.map((o) => (
                        <option key={o.secs} value={String(o.secs)}>
                          {o.label}
                        </option>
                      ))}
                    </select>
                  </div>
                  <div style="display:flex;justify-content:flex-end">
                    <button
                      type="button"
                      class="btn btn-primary"
                      disabled={savingScratch}
                      onClick={() => void saveScratchQuota()}
                    >
                      {savingScratch ? 'Applying Resize…' : 'Apply Quota & TTL'}
                    </button>
                  </div>
                </div>
              </div>
            </section>
          )}

          {/* 6. Wire Guardrails */}
          {section === 'wire' && (
            <section class="card">
              <div class="card-header">
                <div>
                  <h2 class="card-title">Wire Guardrails &amp; Circuit Breaker</h2>
                  <p class="card-subtitle">
                    Compiled-in verbosity caps (<code class="mono">T0–T3</code>), automatic scratch
                    spilling, and runaway loop protection.
                  </p>
                </div>
              </div>

              <form onSubmit={saveWireGuardrails} style="display:flex;flex-direction:column;gap:14px">
                <div class="form-grid">
                  <div class="field">
                    <label>Project Default Wire Tier</label>
                    <select
                      class="select"
                      value={settings.wire_tier}
                      onChange={(e) => {
                        const t = (e.target as HTMLSelectElement).value as WireTier;
                        setSettings({ ...settings, wire_tier: t });
                        setWireConfig({ ...wireConfig, default_tier: t });
                      }}
                    >
                      <option value="T0">T0 SIGIL (≤ 80 chars)</option>
                      <option value="T1">T1 TERSE (≤ 280 chars · Default)</option>
                      <option value="T2">T2 COMPACT (≤ 800 chars)</option>
                      <option value="T3">T3 FULL (≤ 8,000 chars)</option>
                    </select>
                  </div>

                  <div class="field">
                    <label>Max Agent Messages / 5 min (Loop Breaker)</label>
                    <input
                      class="input mono"
                      type="number"
                      min="3"
                      max="500"
                      value={wireConfig.max_msgs_per_5min}
                      onInput={(e) =>
                        setWireConfig({
                          ...wireConfig,
                          max_msgs_per_5min: Number((e.target as HTMLInputElement).value) || 15,
                        })
                      }
                    />
                  </div>

                  <div class="field">
                    <label>Max Wire Tokens / Hour</label>
                    <input
                      class="input mono"
                      type="number"
                      min="250"
                      step="250"
                      value={wireConfig.max_tokens_per_hour}
                      onInput={(e) =>
                        setWireConfig({
                          ...wireConfig,
                          max_tokens_per_hour: Number((e.target as HTMLInputElement).value) || 2500,
                        })
                      }
                    />
                  </div>

                  <div class="field">
                    <label>Circuit Cooldown (seconds)</label>
                    <input
                      class="input mono"
                      type="number"
                      min="10"
                      max="600"
                      value={wireConfig.cooldown_secs}
                      onInput={(e) =>
                        setWireConfig({
                          ...wireConfig,
                          cooldown_secs: Number((e.target as HTMLInputElement).value) || 60,
                        })
                      }
                    />
                  </div>
                </div>

                <label style="display:flex;align-items:center;gap:8px;cursor:pointer;font-size:13px">
                  <input
                    type="checkbox"
                    checked={settings.auto_spill}
                    onChange={(e) => {
                      const val = (e.target as HTMLInputElement).checked;
                      setSettings({ ...settings, auto_spill: val });
                      setWireConfig({ ...wireConfig, auto_spill: val });
                    }}
                  />
                  <span>
                    <strong>Auto-Spill oversized agent posts</strong> to Scratch Pool as{' '}
                    <code class="mono">#o&lt;handle&gt;</code> stubs (when off, returns{' '}
                    <code class="mono">422 ERR:MAX_CHARS</code>)
                  </span>
                </label>

                <div style="display:flex;justify-content:flex-end">
                  <button type="submit" class="btn btn-primary" disabled={savingWire}>
                    {savingWire ? 'Saving Guardrails…' : 'Save Wire Guardrails'}
                  </button>
                </div>
              </form>
            </section>
          )}

          {/* 7. Memory & BYOM (+ Live Test Connection!) */}
          {section === 'memory' && (
            <section class="card">
              <div class="card-header">
                <div>
                  <h2 class="card-title">Memory &amp; BYOM Summarizer</h2>
                  <p class="card-subtitle">
                    Offload background memory extraction &amp; skill evolution to Ollama, LM Studio,
                    separate APIs, or Deterministic Tier-0 — <strong>0 primary coding quota</strong>{' '}
                    burned!
                  </p>
                </div>
                <button
                  type="button"
                  class="btn btn-accent"
                  disabled={testingMem}
                  onClick={() => void runByomTest()}
                >
                  {testingMem ? 'Testing…' : '⚡ Test Connection'}
                </button>
              </div>

              {memTestResult && (
                <div
                  class={memTestResult.ok ? 'info-banner' : 'warning-banner'}
                  style="margin-bottom:14px;display:flex;justify-content:space-between;align-items:center;gap:8px;flex-wrap:wrap"
                >
                  <span>
                    <strong>{memTestResult.ok ? '✓ Connected' : '✕ Connection Failed'}</strong> (
                    {memTestResult.provider} · {memTestResult.model}) — {memTestResult.detail}
                  </span>
                  {memTestResult.latency_ms > 0 && (
                    <span class="badge badge-green">{memTestResult.latency_ms} ms</span>
                  )}
                </div>
              )}

              <form onSubmit={saveByom} style="display:flex;flex-direction:column;gap:14px">
                <div class="form-grid">
                  <div class="field">
                    <label>Provider</label>
                    <select
                      class="select"
                      value={memConfig.provider}
                      onChange={(e) => {
                        const provider = (e.target as HTMLSelectElement).value;
                        const defaultUrl =
                          provider === 'ollama'
                            ? 'http://127.0.0.1:11434'
                            : provider === 'lmstudio'
                            ? 'http://127.0.0.1:1234/v1'
                            : provider === 'openrouter'
                            ? 'https://openrouter.ai/api/v1'
                            : provider === 'openai'
                            ? 'https://api.openai.com/v1'
                            : provider === 'gemini'
                            ? 'https://generativelanguage.googleapis.com'
                            : provider === 'anthropic'
                            ? 'https://api.anthropic.com'
                            : '';
                        setMemConfig({ ...memConfig, provider, base_url: defaultUrl });
                      }}
                    >
                      <option value="ollama">Ollama (Local · Recommended)</option>
                      <option value="lmstudio">LM Studio (Local OpenAI-compatible)</option>
                      <option value="gemini">Google Gemini API</option>
                      <option value="openrouter">OpenRouter</option>
                      <option value="openai">OpenAI API</option>
                      <option value="anthropic">Anthropic API (Separate Key)</option>
                      <option value="deterministic">Deterministic (Tier-0 · Zero LLM)</option>
                    </select>
                  </div>

                  <div class="field">
                    <label>Base URL</label>
                    <input
                      class="input mono"
                      value={memConfig.base_url}
                      placeholder="http://127.0.0.1:11434"
                      onInput={(e) =>
                        setMemConfig({ ...memConfig, base_url: (e.target as HTMLInputElement).value })
                      }
                    />
                  </div>

                  <div class="field">
                    <label>Model</label>
                    <input
                      class="input mono"
                      value={memConfig.model}
                      placeholder="qwen3:4b"
                      onInput={(e) =>
                        setMemConfig({ ...memConfig, model: (e.target as HTMLInputElement).value })
                      }
                    />
                  </div>

                  <div class="field">
                    <label>Daily Token Cap</label>
                    <input
                      class="input mono"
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
                  </div>
                </div>

                {memConfig.provider === 'ollama' && (
                  <div>
                    <div style="font-size:11.5px;color:var(--text-muted);margin-bottom:6px">
                      Recommended Ollama models (<code class="mono">"think": false</code> + strict
                      JSON schema enabled automatically):
                    </div>
                    <div class="pill-row">
                      {OLLAMA_PRESETS.map((p) => (
                        <button
                          key={p.model}
                          type="button"
                          class={`filter-pill ${memConfig.model === p.model ? 'active' : ''}`}
                          onClick={() => setMemConfig({ ...memConfig, model: p.model })}
                        >
                          <span class="mono">{p.model}</span> · {p.note}
                        </button>
                      ))}
                    </div>
                  </div>
                )}

                <div class="form-grid" style="align-items:end">
                  <div class="field">
                    <label>Optional Embedding Model (`sqlite-vec`)</label>
                    <input
                      class="input mono"
                      value={memConfig.embedding_model}
                      placeholder="nomic-embed-text"
                      onInput={(e) =>
                        setMemConfig({
                          ...memConfig,
                          embedding_model: (e.target as HTMLInputElement).value,
                        })
                      }
                    />
                  </div>
                  <label style="display:flex;align-items:center;gap:8px;cursor:pointer;font-size:13px">
                    <input
                      type="checkbox"
                      checked={memConfig.enable_vectors}
                      onChange={(e) =>
                        setMemConfig({
                          ...memConfig,
                          enable_vectors: (e.target as HTMLInputElement).checked,
                        })
                      }
                    />
                    Enable semantic vector search (`sqlite-vec`)
                  </label>
                </div>

                <div class="warning-banner">
                  <label style="display:flex;align-items:center;gap:8px;cursor:pointer;font-weight:600">
                    <input
                      type="checkbox"
                      checked={memConfig.allow_oauth_bridge}
                      onChange={(e) =>
                        setMemConfig({
                          ...memConfig,
                          allow_oauth_bridge: (e.target as HTMLInputElement).checked,
                        })
                      }
                    />
                    Allow interactive OAuth CLI bridge (OFF by default — burns primary coding
                    subscription quota!)
                  </label>
                </div>

                <div style="display:flex;justify-content:flex-end;gap:8px">
                  <button
                    type="button"
                    class="btn"
                    disabled={testingMem}
                    onClick={() => void runByomTest()}
                  >
                    {testingMem ? 'Testing…' : 'Test Connection'}
                  </button>
                  <button type="submit" class="btn btn-primary" disabled={savingMem}>
                    {savingMem ? 'Saving BYOM…' : 'Save BYOM Settings'}
                  </button>
                </div>
              </form>
            </section>
          )}

          {/* 8. Security & Audit */}
          {section === 'security' && (
            <SecurityPanel
              project={project}
              securityMode={info?.security_mode || 'open'}
              onNotify={onNotify}
            />
          )}
        </div>
      </div>
    </div>
  );
}
