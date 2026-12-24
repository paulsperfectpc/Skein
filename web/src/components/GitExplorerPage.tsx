import { useMemo, useState } from 'preact/hooks';
import { api } from '../api';
import { guest } from '../guest';
import type { GitCommit, GitOverview } from '../types';
import { copyText, formatTimeAgo } from '../utils';

interface GitExplorerPageProps {
  project: string;
  git: GitOverview | null;
  onGitUpdated: (next: GitOverview) => void;
  onGoSettingsGit: () => void;
  onNotify: (msg: string, kind?: 'ok' | 'error' | 'info') => void;
}

const LANE_COLORS = [
  '#38bdf8', // Lane 0: main / default branch trunk
  '#34d399', // Lane 1
  '#a78bfa', // Lane 2
  '#fbbf24', // Lane 3
  '#fb7185', // Lane 4
  '#22d3ee', // Lane 5
  '#f97316', // Lane 6
];

interface MetroNode {
  commit: GitCommit;
  row: number;
  lane: number;
  color: string;
  laneName: string;
}

interface MetroEdge {
  x1: number;
  y1: number;
  x2: number;
  y2: number;
  color: string;
}

function buildMetroGraph(commits: GitCommit[], defaultBranch: string) {
  const laneOrder: string[] = [defaultBranch || 'main'];
  const getLaneIndex = (name: string): number => {
    const clean = (name || defaultBranch || 'main').replace(/^origin\//, '').replace(/^HEAD -> /, '');
    const existing = laneOrder.indexOf(clean);
    if (existing !== -1) return existing;
    laneOrder.push(clean);
    return laneOrder.length - 1;
  };

  const nodes: MetroNode[] = [];
  const bySha = new Map<string, MetroNode>();

  commits.forEach((c, idx) => {
    let hint = c.branch_hint || '';
    if (!hint && c.refs && c.refs.length > 0) {
      const defRef = c.refs.find(
        (r) =>
          r === defaultBranch ||
          r === `origin/${defaultBranch}` ||
          r === `HEAD -> ${defaultBranch}`
      );
      hint = defRef ? defaultBranch : c.refs[0];
    }
    if (!hint) hint = defaultBranch || 'main';
    const lane = getLaneIndex(hint);
    const color = LANE_COLORS[lane % LANE_COLORS.length];
    const node: MetroNode = {
      commit: c,
      row: idx,
      lane,
      color,
      laneName: laneOrder[lane] || defaultBranch || 'main',
    };
    nodes.push(node);
    bySha.set(c.sha, node);
    if (c.short_sha) bySha.set(c.short_sha, node);
  });

  const laneSpacing = 26;
  const rowHeight = 42;
  const padX = 24;
  const padY = 24;

  const edges: MetroEdge[] = [];
  for (const node of nodes) {
    const x1 = padX + node.lane * laneSpacing;
    const y1 = padY + node.row * rowHeight;
    for (const pSha of node.commit.parents || []) {
      const target = bySha.get(pSha) || bySha.get(pSha.slice(0, 7));
      if (!target) continue;
      const x2 = padX + target.lane * laneSpacing;
      const y2 = padY + target.row * rowHeight;
      edges.push({
        x1,
        y1,
        x2,
        y2,
        color: node.lane === target.lane ? node.color : node.color,
      });
    }
  }

  const graphWidth = Math.max(120, padX * 2 + Math.max(1, laneOrder.length) * laneSpacing + 16);
  const svgWidth = Math.max(760, graphWidth + 560);
  const svgHeight = Math.max(120, padY * 2 + Math.max(1, nodes.length - 1) * rowHeight + 18);

  return {
    nodes,
    edges,
    laneOrder,
    laneSpacing,
    rowHeight,
    padX,
    padY,
    graphWidth,
    svgWidth,
    svgHeight,
  };
}

function safeRepoHref(url: string): string | null {
  const trimmed = (url || '').trim();
  if (/^https?:\/\//i.test(trimmed)) return trimmed.replace(/\.git$/, '');
  return null;
}

export function GitExplorerPage({
  project,
  git,
  onGitUpdated,
  onGoSettingsGit,
  onNotify,
}: GitExplorerPageProps) {
  const [refreshing, setRefreshing] = useState(false);
  const [selectedSha, setSelectedSha] = useState<string>('');
  const [hoveredSha, setHoveredSha] = useState<string>('');

  const commits = git?.commits || [];
  const branches = git?.branches || [];
  const openPrs = git?.open_prs || [];
  const workstations = git?.workstations || [];
  const defaultBranch = git?.default_branch || 'main';

  const metro = useMemo(
    () => buildMetroGraph(commits, defaultBranch),
    [commits, defaultBranch]
  );

  const activeCommit = useMemo(() => {
    const target = hoveredSha || selectedSha;
    if (!target) return commits[0] || null;
    return commits.find((c) => c.sha === target) || commits[0] || null;
  }, [commits, hoveredSha, selectedSha]);

  async function handleRefreshPrs() {
    setRefreshing(true);
    try {
      const res = await api.refreshGitPrs(project);
      if (res.git) onGitUpdated(res.git);
      onNotify(
        res.note || (res.github_fetched ? 'Refreshed PRs & CI from GitHub' : 'Git status refreshed'),
        'ok'
      );
    } catch (err) {
      onNotify(err instanceof Error ? err.message : 'GitHub PR refresh failed', 'error');
    } finally {
      setRefreshing(false);
    }
  }

  async function copySyncCmd() {
    const cmd = `skein git sync --project ${project}`;
    await copyText(cmd);
    onNotify(`Copied: ${cmd}`, 'ok');
  }

  const healthState = git?.health_state || 'empty';
  const healthLabel =
    git?.health_label ||
    (healthState === 'clean'
      ? 'All Clean & Synced'
      : healthState === 'dirty'
      ? `${git?.dirty_summary?.total || 0} Unsaved Edits`
      : healthState === 'ahead'
      ? 'Ready to Push'
      : healthState === 'behind'
      ? 'Updates Available'
      : 'No Git Snapshot Synced Yet');

  const healthSubtitle =
    healthState === 'clean'
      ? 'Every tracked workstation is clean and up to date with its remote branch.'
      : healthState === 'dirty'
      ? `${git?.dirty_summary?.modified || 0} modified · ${git?.dirty_summary?.staged || 0} staged · ${
          git?.dirty_summary?.untracked || 0
        } untracked files across synced workstations.`
      : healthState === 'ahead'
      ? 'You have local commits ready to push upstream.'
      : healthState === 'behind'
      ? 'Remote has new commits — pull before branching or merging.'
      : 'Run `skein git sync` in your repo (or let Skein hooks push automatically on session start/stop).';

  const repoHref = safeRepoHref(git?.remote_url || '');

  return (
    <div class="page-wrap">
      {/* Header */}
      <div class="page-header">
        <div>
          <h1 class="page-title">
            ⎇ Repo / Git
            <span class="badge">Read-Only Explorer</span>
          </h1>
          <p class="card-subtitle">
            Visual multi-machine branch metro-map, plain-English repo health, and open PRs —
            powered by client-pushed snapshots (works even on remote Docker / Portainer hubs).
          </p>
        </div>

        {!guest() && (<div style="display:flex;gap:8px;flex-wrap:wrap">
          <button type="button" class="btn" onClick={() => void copySyncCmd()}>
            📋 Copy `skein git sync`
          </button>
          <button
            type="button"
            class="btn"
            onClick={() => void handleRefreshPrs()}
            disabled={refreshing}
          >
            {refreshing ? 'Refreshing PRs…' : '↻ Refresh PRs & CI'}
          </button>
          <button type="button" class="btn btn-ghost" onClick={onGoSettingsGit}>
            ⚙ Repo Settings
          </button>
        </div>)}
      </div>

      {/* Plain-English Health Banner */}
      <section class={`health-banner health-${healthState}`}>
        <div style="display:flex;align-items:center;gap:12px">
          <span
            class={`dot ${
              healthState === 'clean'
                ? 'dot-green'
                : healthState === 'dirty'
                ? 'dot-amber'
                : healthState === 'behind'
                ? 'dot-rose'
                : healthState === 'ahead'
                ? 'dot-active'
                : 'dot-dim'
            }`}
            style="width:12px;height:12px"
          />
          <div>
            <div style="font-weight:750;font-size:16px">{healthLabel}</div>
            <div style="font-size:12.5px;color:var(--text-muted)">{healthSubtitle}</div>
          </div>
        </div>

        <div style="display:flex;align-items:center;gap:8px;flex-wrap:wrap">
          {git?.repo_name &&
            (repoHref ? (
              <a
                href={repoHref}
                target="_blank"
                rel="noopener noreferrer"
                class="badge badge-accent"
              >
                ↗ {git.repo_name}
              </a>
            ) : (
              <span class="badge badge-accent">{git.repo_name}</span>
            ))}
          <span class="badge">default: {defaultBranch}</span>
          <span class="badge">{branches.length} branches</span>
          <span class="badge">{openPrs.length} open PRs</span>
          {git?.updated_at && (
            <span style="font-size:11.5px;color:var(--text-dim)">
              synced {formatTimeAgo(git.updated_at)}
            </span>
          )}
        </div>
      </section>

      {/* Friendly Empty State for Blank / Unlinked Folders */}
      {!git?.connected && commits.length === 0 && branches.length === 0 ? (
        <section class="card" style="text-align:center;padding:36px 24px">
          <div style="font-size:28px;margin-bottom:8px">⎇</div>
          <h2 style="margin:0 0 6px;font-size:18px">No Git Repository Synced Yet</h2>
          <p style="margin:0 auto 18px;max-width:540px;color:var(--text-muted);font-size:13.5px">
            Because Skein Hub can run anywhere (local laptop, Portainer, or a remote VPS), your
            workstation pushes lightweight ~2 KB read-only git snapshots in under 25 ms — with all
            embedded credentials scrubbed automatically.
          </p>
          <pre
            class="prompt-box"
            style="max-width:460px;margin:0 auto 14px;text-align:left"
          >{`# Inside your project repository:
skein git sync --project ${project}`}</pre>
          <div
            style="display:flex;justify-content:center;gap:8px;flex-wrap:wrap"
            hidden={!!guest()}
          >
            <button type="button" class="btn btn-primary" onClick={() => void copySyncCmd()}>
              Copy Sync Command
            </button>
            <button type="button" class="btn" onClick={onGoSettingsGit}>
              Configure Repo URL / GitHub PAT →
            </button>
          </div>
        </section>
      ) : (
        <>
          {/* Interactive SVG Branch Metro-Map */}
          <section class="card">
            <div class="card-header">
              <div>
                <h2 class="card-title">Interactive Branch Metro-Map</h2>
                <p class="card-subtitle">
                  Hover or click any commit dot to inspect its SHA, author, refs, and parent
                  lineage.
                </p>
              </div>
              <div class="pill-row">
                {metro.laneOrder.slice(0, 7).map((laneName, idx) => (
                  <span class="badge" key={laneName}>
                    <span
                      class="dot"
                      style={{
                        background: LANE_COLORS[idx % LANE_COLORS.length],
                        width: '7px',
                        height: '7px',
                        boxShadow: 'none',
                      }}
                    />
                    {laneName}
                  </span>
                ))}
              </div>
            </div>

            {commits.length === 0 ? (
              <div class="empty-state">No commits captured in the latest git snapshot yet.</div>
            ) : (
              <>
                <div class="metro-container">
                  <svg
                    width={metro.svgWidth}
                    height={metro.svgHeight}
                    viewBox={`0 0 ${metro.svgWidth} ${metro.svgHeight}`}
                    style="display:block;min-width:100%"
                    role="img"
                    aria-label="Interactive Git Branch Metro-Map"
                  >
                    {/* Subtle lane guide rails */}
                    {metro.laneOrder.map((laneName, idx) => {
                      const x = metro.padX + idx * metro.laneSpacing;
                      return (
                        <line
                          key={`rail-${laneName}`}
                          x1={x}
                          y1={metro.padY - 8}
                          x2={x}
                          y2={metro.svgHeight - 14}
                          stroke={LANE_COLORS[idx % LANE_COLORS.length]}
                          stroke-opacity="0.18"
                          stroke-width="2"
                          stroke-dasharray="4 4"
                        />
                      );
                    })}

                    {/* Commit parent-child curved metro connections */}
                    {metro.edges.map((e, i) => {
                      const midY = (e.y1 + e.y2) / 2;
                      const d =
                        e.x1 === e.x2
                          ? `M ${e.x1} ${e.y1} L ${e.x2} ${e.y2}`
                          : `M ${e.x1} ${e.y1} C ${e.x1} ${midY}, ${e.x2} ${midY}, ${e.x2} ${e.y2}`;
                      return (
                        <path
                          key={`edge-${i}`}
                          d={d}
                          fill="none"
                          stroke={e.color}
                          stroke-width="2.6"
                          stroke-opacity="0.82"
                          stroke-linecap="round"
                        />
                      );
                    })}

                    {/* Clickable Commit Station Rows */}
                    {metro.nodes.map((node) => {
                      const cx = metro.padX + node.lane * metro.laneSpacing;
                      const cy = metro.padY + node.row * metro.rowHeight;
                      const isActive = activeCommit?.sha === node.commit.sha;
                      const textX = metro.graphWidth;
                      const refLabel = (node.commit.refs || []).slice(0, 2).join(', ');
                      const subj =
                        node.commit.subject.length > 68
                          ? `${node.commit.subject.slice(0, 65)}…`
                          : node.commit.subject;

                      return (
                        <g
                          key={node.commit.sha}
                          onMouseEnter={() => setHoveredSha(node.commit.sha)}
                          onMouseLeave={() => setHoveredSha('')}
                          onClick={() => setSelectedSha(node.commit.sha)}
                        >
                          <rect
                            x="4"
                            y={cy - 18}
                            width={metro.svgWidth - 8}
                            height="36"
                            rx="7"
                            class="metro-row-bg"
                            fill={isActive ? 'rgba(56, 189, 248, 0.11)' : 'transparent'}
                          />

                          {/* Station Dot */}
                          <circle
                            cx={cx}
                            cy={cy}
                            r={isActive ? 7.5 : 5.5}
                            fill={node.color}
                            stroke="var(--bg)"
                            stroke-width="2.5"
                          >
                            <title>
                              {node.commit.short_sha} · {node.commit.subject} ({node.commit.author})
                            </title>
                          </circle>

                          {/* Short SHA */}
                          <text
                            x={textX}
                            y={cy + 4}
                            fill={node.color}
                            font-family="var(--font-mono)"
                            font-size="11.5"
                            font-weight="700"
                          >
                            {node.commit.short_sha || node.commit.sha.slice(0, 7)}
                          </text>

                          {/* Commit Subject */}
                          <text
                            x={textX + 68}
                            y={cy + 4}
                            fill="var(--text)"
                            font-size="12.5"
                            font-weight={isActive ? '650' : '500'}
                          >
                            {subj}
                          </text>

                          {/* Ref / Author right column */}
                          <text
                            x={metro.svgWidth - 16}
                            y={cy + 4}
                            text-anchor="end"
                            fill="var(--text-dim)"
                            font-size="11"
                            font-family="var(--font-mono)"
                          >
                            {refLabel ? `[${refLabel}] · ` : ''}
                            {node.commit.author} · {formatTimeAgo(node.commit.timestamp)}
                          </text>
                        </g>
                      );
                    })}
                  </svg>
                </div>

                {/* Selected / Hovered Commit Inspector */}
                {activeCommit && (
                  <div
                    class="card-subtle"
                    style="margin-top:12px;display:flex;justify-content:space-between;align-items:center;gap:12px;flex-wrap:wrap"
                  >
                    <div style="min-width:0">
                      <div style="display:flex;align-items:center;gap:7px;flex-wrap:wrap">
                        <span class="badge badge-accent">{activeCommit.short_sha}</span>
                        <span style="font-weight:700">{activeCommit.subject}</span>
                        {(activeCommit.refs || []).map((r) => (
                          <span class="badge badge-green" key={r}>
                            {r}
                          </span>
                        ))}
                      </div>
                      <div style="font-size:12px;color:var(--text-muted);margin-top:4px">
                        Author: <strong>{activeCommit.author}</strong> ·{' '}
                        {formatTimeAgo(activeCommit.timestamp)}
                        {activeCommit.parents?.length > 0 && (
                          <span class="mono">
                            {' '}
                            · parents: {activeCommit.parents.map((p) => p.slice(0, 7)).join(', ')}
                          </span>
                        )}
                      </div>
                    </div>
                    <button
                      type="button"
                      class="btn btn-sm"
                      onClick={async () => {
                        await copyText(activeCommit.sha);
                        onNotify(`Copied commit SHA ${activeCommit.short_sha}`, 'ok');
                      }}
                    >
                      Copy Full SHA
                    </button>
                  </div>
                )}
              </>
            )}
          </section>

          {/* Active Branches & Open PRs */}
          <div class="grid-2">
            {/* Active Branches Grid */}
            <section class="card">
              <div class="card-header">
                <h2 class="card-title">Active Branches ({branches.length})</h2>
              </div>
              {branches.length === 0 ? (
                <div class="empty-state">No branches reported yet.</div>
              ) : (
                <div class="task-list">
                  {branches.map((b) => (
                    <div class="card-subtle" key={b.name} style="display:flex;flex-direction:column;gap:6px">
                      <div style="display:flex;align-items:center;justify-content:space-between;gap:8px;flex-wrap:wrap">
                        <div style="display:flex;align-items:center;gap:6px;flex-wrap:wrap">
                          <span class="mono" style="font-weight:700;font-size:13px">
                            ⎇ {b.name}
                          </span>
                          {b.is_current && <span class="badge badge-green">HEAD</span>}
                          {b.owner_agent && <span class="badge badge-accent">{b.owner_agent}</span>}
                        </div>
                        <div style="display:flex;gap:5px">
                          {b.ahead > 0 && (
                            <span class="badge badge-accent">↑ {b.ahead} ahead</span>
                          )}
                          {b.behind > 0 && (
                            <span class="badge badge-amber">↓ {b.behind} behind</span>
                          )}
                          {b.ahead === 0 && b.behind === 0 && (
                            <span class="badge badge-green">Synced</span>
                          )}
                        </div>
                      </div>
                      <div style="font-size:12.5px;color:var(--text-muted)">
                        {b.last_commit_msg || '—'}
                      </div>
                      <div style="font-size:11.5px;color:var(--text-dim);display:flex;justify-content:space-between">
                        <span>
                          {b.last_commit_author || 'unknown'} ·{' '}
                          <span class="mono">{b.sha?.slice(0, 7)}</span>
                        </span>
                        <span>{formatTimeAgo(b.last_commit_at)}</span>
                      </div>
                    </div>
                  ))}
                </div>
              )}
            </section>

            {/* Open Pull Requests Cards */}
            <section class="card">
              <div class="card-header">
                <h2 class="card-title">Open Pull Requests ({openPrs.length})</h2>
                <button
                  type="button"
                  class="btn btn-sm"
                  onClick={() => void handleRefreshPrs()}
                  disabled={refreshing}
                >
                  ↻ Sync PRs
                </button>
              </div>
              {openPrs.length === 0 ? (
                <div class="empty-state">
                  No open pull requests tracked yet. Click <strong>↻ Sync PRs</strong> or run{' '}
                  <code class="mono">skein git sync</code> with <code class="mono">gh</code> CLI.
                </div>
              ) : (
                <div class="task-list">
                  {openPrs.map((pr) => {
                    const ciDot =
                      pr.checks_status === 'passing'
                        ? 'dot-green'
                        : pr.checks_status === 'failing'
                        ? 'dot-rose'
                        : pr.checks_status === 'pending'
                        ? 'dot-amber'
                        : 'dot-dim';
                    return (
                      <div
                        class="card-subtle"
                        key={pr.number}
                        style="display:flex;flex-direction:column;gap:6px"
                      >
                        <div style="display:flex;align-items:center;justify-content:space-between;gap:8px;flex-wrap:wrap">
                          <div style="display:flex;align-items:center;gap:6px;flex-wrap:wrap">
                            <span class="mono" style="font-weight:700;color:var(--accent)">
                              #{pr.number}
                            </span>
                            <span style="font-weight:650">{pr.title}</span>
                            {pr.draft && <span class="badge">Draft</span>}
                          </div>
                          <span class="badge" title={`CI checks: ${pr.checks_status}`}>
                            <span class={`dot ${ciDot}`} style="width:6px;height:6px;box-shadow:none" />
                            CI: {pr.checks_status || 'none'}
                          </span>
                        </div>
                        <div style="display:flex;justify-content:space-between;align-items:center;gap:8px;font-size:12px;color:var(--text-muted);flex-wrap:wrap">
                          <span class="mono">
                            {pr.head_branch} → {pr.base_branch}
                          </span>
                          <div style="display:flex;align-items:center;gap:8px">
                            <span>by {pr.author}</span>
                            <span>{formatTimeAgo(pr.updated_at)}</span>
                            {pr.url && (
                              <a
                                href={pr.url}
                                target="_blank"
                                rel="noopener noreferrer"
                                class="btn btn-sm"
                              >
                                Open ↗
                              </a>
                            )}
                          </div>
                        </div>
                      </div>
                    );
                  })}
                </div>
              )}
            </section>
          </div>

          {/* Connected Workstations Telemetry */}
          {workstations.length > 0 && (
            <section class="card">
              <div class="card-header">
                <h3 class="card-title">Synced Workstations ({workstations.length})</h3>
              </div>
              <div class="kpi-grid">
                {workstations.map((ws) => (
                  <div class="card-subtle" key={ws.source_id}>
                    <div style="font-weight:650;font-size:13px">
                      {ws.agent_name || ws.source_id}
                    </div>
                    <div class="mono" style="font-size:11.5px;color:var(--accent);margin:3px 0">
                      ⎇ {ws.current_branch} @ {ws.head_sha?.slice(0, 7)}
                    </div>
                    <div style="font-size:11.5px;color:var(--text-muted)">
                      {ws.dirty_total > 0 ? `${ws.dirty_total} unsaved` : 'clean'} · ↑{ws.ahead} ↓
                      {ws.behind} · {formatTimeAgo(ws.updated_at)}
                    </div>
                  </div>
                ))}
              </div>
            </section>
          )}
        </>
      )}
    </div>
  );
}
