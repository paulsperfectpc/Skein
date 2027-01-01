import { useMemo, useState } from 'preact/hooks';
import { api } from '../api';
import { isHost } from '../guest';
import { agentName } from '../chat';
import type { GitBranch, GitCommit, GitOverview } from '../types';
import { copyText, formatTimeAgo, runtimeMeta, requestWord } from '../utils';
import { InstallSkein } from './ui';

interface GitExplorerPageProps {
  project: string;
  git: GitOverview | null;
  onGitUpdated: (next: GitOverview) => void;
  onGoSettingsGit: () => void;
  onNotify: (msg: string, kind?: 'ok' | 'error' | 'info') => void;
}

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

function buildMetroGraph(commits: GitCommit[], defaultBranch: string, branches: GitBranch[]) {
  const laneOrder: string[] = [defaultBranch || 'main'];
  // A branch has the color of the agent that works on it.
  const laneColor = (lane: number): string => {
    const owner = branches.find((b) => b.name === laneOrder[lane])?.owner_agent;
    return lane > 0 && owner ? runtimeMeta(owner).color : 'var(--text-dim)';
  };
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
    const color = laneColor(lane);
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
        color: node.color,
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
    laneColor,
    laneSpacing,
    rowHeight,
    padX,
    padY,
    graphWidth,
    svgWidth,
    svgHeight,
  };
}

/** Git marks the checked out branch as "HEAD -> name". */
const refNames = (c: GitCommit) => (c.refs || []).map((r) => r.replace(/^HEAD -> /, ''));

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
  // GitHub, GitLab and so on, or the owner's own word. Skein itself reads pull requests only from GitHub.
  const place = git?.label || 'Repo';
  const requests = requestWord(git?.service);
  const readsRequests = !git?.service || git.service === 'GitHub';
  const workstations = git?.workstations || [];
  const defaultBranch = git?.default_branch || 'main';

  const metro = useMemo(
    () => buildMetroGraph(commits, defaultBranch, branches),
    [commits, defaultBranch, branches]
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
        res.note || (res.github_fetched ? 'Pull requests are up to date' : 'Up to date'),
        'ok'
      );
    } catch (err) {
      onNotify(err instanceof Error ? err.message : 'Could not reach GitHub', 'error');
    } finally {
      setRefreshing(false);
    }
  }

  async function copySyncCmd() {
    const cmd = `skein git sync --project ${project}`;
    await copyText(cmd);
    onNotify(`Copied: ${cmd}`, 'ok');
  }

  const dirty = git?.dirty_summary;
  const files = (n: number) => `${n} ${n === 1 ? 'file' : 'files'}`;
  const [health, advice] = (
    {
      clean: ['Everything is saved and up to date', ''],
      dirty: [
        `${files(dirty?.total || 0)} not committed yet`,
        `${dirty?.modified || 0} changed, ${dirty?.staged || 0} staged, ${dirty?.untracked || 0} new.`,
      ],
      ahead: ['Commits are waiting to be pushed', ''],
      behind: [`${place} has newer commits`, 'Pull before you branch or merge.'],
    } as Record<string, [string, string]>
  )[git?.health_state || ''] || [git?.health_label || 'No repo connected yet', ''];

  const repoHref = safeRepoHref(git?.remote_url || '');

  return (
    <div class="page-wrap">
      {git?.connected && (
        <div class="page-header">
          <div>
            <h2 class="page-title">{health}</h2>
            <p class="page-subtitle">
              {advice}{' '}
              {repoHref ? (
                <a href={repoHref} target="_blank" rel="noopener noreferrer">
                  {git.repo_name}
                </a>
              ) : (
                git.repo_name
              )}
              , checked {formatTimeAgo(git.updated_at)}
            </p>
          </div>
          {isHost() && (
            <div class="pill-row">
              {readsRequests && (
                <button type="button" class="btn" onClick={() => void handleRefreshPrs()} disabled={refreshing}>
                  {refreshing ? 'Checking…' : 'Check GitHub'}
                </button>
              )}
              <button type="button" class="btn btn-ghost" onClick={onGoSettingsGit}>
                {place} settings
              </button>
            </div>
          )}
        </div>
      )}

      {/* Friendly Empty State for Blank / Unlinked Folders */}
      {!git?.connected && commits.length === 0 && branches.length === 0 ? (
        <section class="empty-state">
          <h2>No repo connected yet</h2>
          <p>
            A repo is the folder with your code and the history of its changes, kept by a tool called Git. A computer that
            has it reports its branches and commits here, so everybody sees what changed and where. This happens by itself
            when a connected agent starts there. To do it now, type this into a terminal in that folder (<InstallSkein />):
          </p>
          <pre class="prompt-box">{`skein git sync --project ${project}`}</pre>
          {isHost() && (
            <div class="pill-row" style="justify-content:center">
              <button type="button" class="btn btn-primary" onClick={() => void copySyncCmd()}>
                Copy command
              </button>
              <button type="button" class="btn" onClick={onGoSettingsGit}>
                Repo settings
              </button>
            </div>
          )}
        </section>
      ) : (
        <>
          <section>
            <div class="card-header">
              <h2 class="card-title">Commits</h2>
              <div class="pill-row quiet">
                {metro.laneOrder.slice(0, 7).map((laneName, idx) => (
                  <span class="legend" key={laneName}>
                    <span class="dot" style={{ background: metro.laneColor(idx) }} />
                    {laneName}
                  </span>
                ))}
              </div>
            </div>

            {commits.length === 0 ? (
              <div class="empty-state">No commits reported yet.</div>
            ) : (
              <>
                <div class="metro-container">
                  <svg
                    width={metro.svgWidth}
                    height={metro.svgHeight}
                    viewBox={`0 0 ${metro.svgWidth} ${metro.svgHeight}`}
                    style="display:block"
                    role="img"
                    aria-label="Commits by branch"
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
                          stroke={metro.laneColor(idx)}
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
                      const refLabel = refNames(node.commit).slice(0, 2).join(', ');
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
                            fill={isActive ? 'var(--bg-hover)' : 'transparent'}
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
                              {node.commit.short_sha} {node.commit.subject} ({node.commit.author})
                            </title>
                          </circle>

                          {/* Short SHA */}
                          <text
                            x={textX}
                            y={cy + 4}
                            fill="var(--text-muted)"
                            font-family="var(--font-mono)"
                            font-size="11.5"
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
                            font-size="12"
                          >
                            {refLabel ? `${refLabel}, ` : ''}
                            {agentName(node.commit.author)}, {formatTimeAgo(node.commit.timestamp)}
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
                        <strong>{activeCommit.subject}</strong>
                        {refNames(activeCommit).map((r) => (
                          <span class="badge" key={r}>
                            {r}
                          </span>
                        ))}
                      </div>
                      <div style="font-size:12px;color:var(--text-muted);margin-top:4px">
                        {agentName(activeCommit.author)}, {formatTimeAgo(activeCommit.timestamp)}
                        {activeCommit.parents?.length > 0 &&
                          `, follows ${activeCommit.parents.map((p) => p.slice(0, 7)).join(' and ')}`}
                      </div>
                    </div>
                    <button
                      type="button"
                      class="btn btn-sm"
                      onClick={async () => {
                        await copyText(activeCommit.sha);
                        onNotify(`Copied ${activeCommit.short_sha}`, 'ok');
                      }}
                    >
                      Copy commit ID
                    </button>
                  </div>
                )}
              </>
            )}
          </section>

          <div class="grid-2">
            <section>
              <h2 class="card-title">Branches</h2>
              {branches.length === 0 && <div class="empty-state">No branches reported yet.</div>}
              <ul class="rows">
                {branches.map((b) => (
                  <li key={b.name} class="row">
                    <div class="row-main">
                      <span>
                        {b.name} {b.is_current && <span class="badge">Checked out</span>}
                      </span>
                      <small>
                        {b.last_commit_msg || 'No commits'}, {agentName(b.last_commit_author || 'unknown')},{' '}
                        {formatTimeAgo(b.last_commit_at)}
                      </small>
                    </div>
                    <small class="quiet">
                      {[b.ahead > 0 && `${b.ahead} to push`, b.behind > 0 && `${b.behind} to pull`]
                        .filter(Boolean)
                        .join(', ') || 'Up to date'}
                    </small>
                  </li>
                ))}
              </ul>
            </section>

            <section>
              <h2 class="card-title">Open {requests}</h2>
              {openPrs.length === 0 && (
                <div class="empty-state">
                  {readsRequests ? 'None open.' : `Skein cannot read ${requests} from ${git?.service} yet. It shows the branches and commits your computers report.`}
                </div>
              )}
              <ul class="rows">
                {openPrs.map((pr) => (
                  <li key={pr.number} class="row">
                    <div class="row-main">
                      {pr.url ? (
                        <a href={pr.url} target="_blank" rel="noopener noreferrer">
                          {pr.title}
                        </a>
                      ) : (
                        <span>{pr.title}</span>
                      )}
                      <small>
                        {pr.draft && 'Draft '}#{pr.number}, {pr.head_branch} into {pr.base_branch}, by{' '}
                        {agentName(pr.author)}, {formatTimeAgo(pr.updated_at)}
                      </small>
                    </div>
                    <small class={pr.checks_status === 'failing' ? 'error-text' : 'quiet'}>
                      {{ passing: 'Checks passed', failing: 'Checks failed', pending: 'Checks running' }[
                        pr.checks_status as 'passing'
                      ] || 'No checks'}
                    </small>
                  </li>
                ))}
              </ul>
            </section>
          </div>

          {workstations.length > 0 && (
            <section>
              <h2 class="card-title">Computers with a copy of this repo</h2>
              <ul class="rows">
                {workstations.map((ws) => (
                  <li key={ws.source_id} class="row">
                    <div class="row-main">
                      <span>{ws.source_id}</span>
                      <small>
                        {agentName(ws.agent_name)}, {ws.current_branch} at {ws.head_sha?.slice(0, 7)}, checked{' '}
                        {formatTimeAgo(ws.updated_at)}
                      </small>
                    </div>
                    <small class="quiet">
                      {ws.dirty_total > 0 ? `${files(ws.dirty_total)} not committed` : 'Nothing uncommitted'}
                    </small>
                  </li>
                ))}
              </ul>
            </section>
          )}
        </>
      )}
    </div>
  );
}
