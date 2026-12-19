import { useState } from 'preact/hooks';
import type { LiveTransportState } from '../api';
import type { HubInfo, MetricsSnapshot, Project, WireTier } from '../types';
import { formatBytes, formatTokens, formatUsd } from '../utils';

interface HeaderBarProps {
  info: HubInfo | null;
  projects: Project[];
  project: string;
  sprint: string;
  metrics: MetricsSnapshot | null;
  transport: LiveTransportState;
  theme: 'dark' | 'light';
  onSelectProject: (slug: string) => void;
  onSelectSprint: (sprint: string) => void;
  onCreateProject: (slug: string, name: string, tier: WireTier) => Promise<void>;
  onCopyKickoff: () => Promise<void>;
  onToggleTheme: () => void;
  onRefresh: () => void;
}

export function HeaderBar({
  info,
  projects,
  project,
  sprint,
  metrics,
  transport,
  theme,
  onSelectProject,
  onSelectSprint,
  onCreateProject,
  onCopyKickoff,
  onToggleTheme,
  onRefresh,
}: HeaderBarProps) {
  const [showNewProject, setShowNewProject] = useState(false);
  const [newSlug, setNewSlug] = useState('');
  const [newName, setNewName] = useState('');
  const [newTier, setNewTier] = useState<WireTier>('T1');
  const [customSprint, setCustomSprint] = useState(sprint);
  const [creating, setCreating] = useState(false);

  const savedTok = metrics?.tokens_saved ?? 0;
  const savedPct = metrics?.saved_pct ?? 0;
  const usdSaved = metrics?.estimated_usd_saved ?? 0;
  const primaryMemTok = metrics?.primary_quota_mem_tokens ?? 0;
  const scratchUsed = metrics?.scratch_used_bytes ?? info?.scratch_used_bytes ?? 0;
  const scratchMax = metrics?.scratch_max_bytes ?? info?.scratch_max_bytes ?? 2147483648;

  const transportLabel =
    transport === 'ws'
      ? 'NATS WS'
      : transport === 'sse'
      ? 'SSE Live'
      : transport === 'reconnecting'
      ? 'Syncing…'
      : 'Offline';

  const transportDot =
    transport === 'ws' || transport === 'sse'
      ? 'dot-active'
      : transport === 'reconnecting'
      ? 'dot-idle'
      : 'dot-offline';

  async function handleCreate(e: Event) {
    e.preventDefault();
    const slug = newSlug.trim().toLowerCase().replace(/[^a-z0-9-_]/g, '-');
    if (!slug) return;
    setCreating(true);
    try {
      await onCreateProject(slug, newName.trim() || slug, newTier);
      setNewSlug('');
      setNewName('');
      setShowNewProject(false);
    } finally {
      setCreating(false);
    }
  }

  return (
    <>
      <header class="topbar">
        <div class="brand-group">
          <div class="brand-mark">
            <svg width="30" height="30" viewBox="0 0 32 32" aria-hidden="true">
              <defs>
                <linearGradient id="skeinGrad" x1="0" y1="0" x2="1" y2="1">
                  <stop offset="0%" stop-color="#38bdf8" />
                  <stop offset="100%" stop-color="#a78bfa" />
                </linearGradient>
              </defs>
              <rect width="32" height="32" rx="8" fill="#0b1020" />
              <path
                d="M7 21c3-8 6-10 9-5s6 3 9-5M7 11c3 8 6 10 9 5s6-3 9 5"
                fill="none"
                stroke="url(#skeinGrad)"
                stroke-width="2.6"
                stroke-linecap="round"
              />
            </svg>
            <div>
              <span class="brand-title">Skein</span>
              <span class="brand-sub">{info?.tagline || 'Interwoven agent context.'}</span>
            </div>
          </div>

          <div class="switcher-group">
            <select
              class="select"
              aria-label="Project"
              value={project}
              onChange={(e) => onSelectProject((e.target as HTMLSelectElement).value)}
            >
              {projects.length === 0 && <option value={project}>{project}</option>}
              {projects.map((p) => (
                <option key={p.slug} value={p.slug}>
                  {p.name} ({p.slug})
                </option>
              ))}
            </select>

            <input
              class="input mono"
              style="width: 82px"
              aria-label="Sprint"
              value={customSprint}
              placeholder="s1"
              onInput={(e) => setCustomSprint((e.target as HTMLInputElement).value)}
              onBlur={() => {
                const v = customSprint.trim() || 's1';
                if (v !== sprint) onSelectSprint(v);
              }}
              onKeyDown={(e) => {
                if (e.key === 'Enter') {
                  const v = customSprint.trim() || 's1';
                  onSelectSprint(v);
                }
              }}
            />

            <button
              class="btn btn-sm"
              type="button"
              onClick={() => setShowNewProject(true)}
              title="Create project"
            >
              + Project
            </button>

            <button
              class="btn btn-sm btn-primary"
              type="button"
              onClick={onCopyKickoff}
              title="Fetch and copy dynamic Kickoff Brief for current project & sprint"
            >
              Copy Kickoff Brief
            </button>
          </div>
        </div>

        {/* Always-Visible Token-Savings Odometer */}
        <div class="odometer-bar" role="status" aria-label="Token-Savings Odometer">
          <span class="odometer-pill">
            <span class={`dot ${transportDot}`} />
            {transportLabel}
          </span>
          <span class="odometer-sep">|</span>
          <span class="odometer-pill" title="Total tokens saved across all 4 auditable buckets">
            ⚡ Saved{' '}
            <span class="odometer-val">
              {formatTokens(savedTok)} tok ({savedPct.toFixed(1)}%)
            </span>
          </span>
          <span class="odometer-sep">·</span>
          <span class="odometer-pill" title="Estimated API savings">
            <span class="odometer-val">{formatUsd(usdSaved)}</span>
          </span>
          <span class="odometer-sep">|</span>
          <span
            class="odometer-pill"
            title="Primary coding-agent quota burned on memory summarization (Anti-49% Meter)"
          >
            Mem:{' '}
            <span class={primaryMemTok === 0 ? 'odometer-zero' : 'badge-rose'}>
              {primaryMemTok} primary tok
            </span>
          </span>
          <span class="odometer-sep">|</span>
          <span class="odometer-pill mono" title="Flexible Scratch Pool usage">
            {formatBytes(scratchUsed)} / {formatBytes(scratchMax)}
          </span>
        </div>

        <div class="switcher-group">
          <button class="btn btn-sm" type="button" onClick={onRefresh} title="Refresh state">
            ↻
          </button>
          <button
            class="btn btn-sm"
            type="button"
            onClick={onToggleTheme}
            title="Toggle dark/light mode"
          >
            {theme === 'dark' ? '☀ Light' : '☾ Dark'}
          </button>
        </div>
      </header>

      {showNewProject && (
        <div class="modal-backdrop" onClick={() => setShowNewProject(false)}>
          <div class="modal" style="max-width: 440px" onClick={(e) => e.stopPropagation()}>
            <div class="card-header">
              <h3 class="card-title">New Project Namespace</h3>
              <button class="btn btn-sm" onClick={() => setShowNewProject(false)}>
                ✕
              </button>
            </div>
            <form onSubmit={handleCreate} style="display:flex;flex-direction:column;gap:12px">
              <div class="field">
                <label>Project Slug (NATS namespace: skein.&lt;slug&gt;.*)</label>
                <input
                  class="input mono"
                  required
                  placeholder="my-repo"
                  value={newSlug}
                  onInput={(e) => setNewSlug((e.target as HTMLInputElement).value)}
                />
              </div>
              <div class="field">
                <label>Display Name</label>
                <input
                  class="input"
                  placeholder="My Repo"
                  value={newName}
                  onInput={(e) => setNewName((e.target as HTMLInputElement).value)}
                />
              </div>
              <div class="field">
                <label>Default Wire Tier</label>
                <select
                  class="select"
                  value={newTier}
                  onChange={(e) => setNewTier((e.target as HTMLSelectElement).value as WireTier)}
                >
                  <option value="T0">T0 — SIGIL (≤ 80 chars)</option>
                  <option value="T1">T1 — TERSE (≤ 280 chars · Recommended)</option>
                  <option value="T2">T2 — COMPACT (≤ 800 chars)</option>
                  <option value="T3">T3 — FULL (≤ 8,000 chars)</option>
                </select>
              </div>
              <div style="display:flex;justify-content:flex-end;gap:8px;margin-top:4px">
                <button class="btn" type="button" onClick={() => setShowNewProject(false)}>
                  Cancel
                </button>
                <button class="btn btn-primary" type="submit" disabled={creating}>
                  {creating ? 'Creating…' : 'Create Project'}
                </button>
              </div>
            </form>
          </div>
        </div>
      )}
    </>
  );
}
