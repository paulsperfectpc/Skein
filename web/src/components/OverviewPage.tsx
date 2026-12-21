import type {
  ActiveView,
  MetricsSnapshot,
  OverviewGitSummary,
  OverviewProjectSummary,
  OverviewResponse,
  Project,
} from '../types';
import { formatTimeAgo, formatTokens, formatUsd, runtimeMeta } from '../utils';

interface OverviewPageProps {
  overview: OverviewResponse | null;
  projects: Project[];
  currentProject: string;
  metrics: MetricsSnapshot | null;
  loading: boolean;
  onRefresh: () => void;
  onOpenProject: (slug: string, view?: ActiveView) => void;
  onOpenNewProject: () => void;
  onOpenConnect: () => void;
}

function renderGitPill(
  git: OverviewGitSummary | null,
  onClick: (e: Event) => void
) {
  if (!git || !git.connected) {
    return (
      <button type="button" class="git-pill" onClick={onClick} title="Open Repo / Git Explorer">
        <span class="dot dot-dim" />
        <span class="mono">Git not synced</span>
      </button>
    );
  }
  const dotClass =
    git.health_state === 'clean'
      ? 'dot-green'
      : git.health_state === 'dirty'
      ? 'dot-amber'
      : git.health_state === 'behind'
      ? 'dot-rose'
      : 'dot-active';

  return (
    <button
      type="button"
      class="git-pill"
      onClick={onClick}
      title={`${git.repo_name || 'Repo'} · ${git.health_label}`}
    >
      <span class={`dot ${dotClass}`} />
      <span class="mono">⎇ {git.current_branch || git.default_branch || 'main'}</span>
      {git.dirty_count > 0 && (
        <span class="badge badge-amber" style="padding:0 6px;font-size:10px">
          {git.dirty_count} edits
        </span>
      )}
      {git.open_pr_count > 0 && (
        <span class="badge badge-accent" style="padding:0 6px;font-size:10px">
          {git.open_pr_count} PR
        </span>
      )}
    </button>
  );
}

export function OverviewPage({
  overview,
  projects,
  currentProject,
  metrics,
  loading,
  onRefresh,
  onOpenProject,
  onOpenNewProject,
  onOpenConnect,
}: OverviewPageProps) {
  const recent = overview?.recent_project || null;
  const fav = overview?.favorite_agent || null;
  const savings = overview?.lifetime_savings;

  const totalSaved = savings?.tokens_saved ?? metrics?.tokens_saved ?? 0;
  const savedPct = savings?.saved_pct ?? metrics?.saved_pct ?? 0;
  const usdSaved = savings?.estimated_usd_saved ?? metrics?.estimated_usd_saved ?? 0;
  const primaryMemTok = savings?.primary_quota_mem_tokens ?? metrics?.primary_quota_mem_tokens ?? 0;
  const pollsAvoided = savings?.polls_avoided ?? metrics?.polls_avoided ?? 0;
  const funEquiv =
    savings?.fun_equivalent ||
    (totalSaved > 0
      ? `~${Math.max(1, Math.round(totalSaved / 300))} pages of noise kept off your wire`
      : 'Ready to guard your coding quota from turn #1');

  const summaryList: OverviewProjectSummary[] =
    overview?.projects_summary && overview.projects_summary.length > 0
      ? overview.projects_summary
      : projects.map((p) => ({
          slug: p.slug,
          name: p.name,
          default_sprint: p.default_sprint,
          last_activity_at: p.created_at,
          tasks_done: 0,
          tasks_total: 0,
          active_agents: [],
          skills_count: 0,
          online_runners: 0,
          git_summary: null,
        }));

  const recentSkills = overview?.recent_skill_updates || [];

  return (
    <div class="page-wrap">
      {/* Minimalist Hero Header */}
      <div class="page-header">
        <div>
          <h1 class="page-title">✦ Overview</h1>
          <p class="page-subtitle">
            Interwoven agent context — zero primary-quota memory burn, live skills &amp; remote
            wake across all your projects.
          </p>
        </div>
        <div style="display:flex;gap:8px;flex-wrap:wrap">
          <button type="button" class="btn" onClick={onRefresh} disabled={loading}>
            {loading ? 'Refreshing…' : '↻ Refresh'}
          </button>
          <button type="button" class="btn" onClick={onOpenConnect}>
            + Connect Agent
          </button>
          <button type="button" class="btn btn-primary" onClick={onOpenNewProject}>
            + New Project
          </button>
        </div>
      </div>

      {/* Top 3 Quirky Highlight Cards */}
      <div class="grid-3">
        {/* 1. Most Recent Project */}
        <section
          class={`card ${recent ? 'card-interactive' : ''}`}
          onClick={() => recent && onOpenProject(recent.slug, 'workspace')}
        >
          <div class="card-header" style="margin-bottom:10px">
            <span class="badge badge-accent">Most Recent Project</span>
            {recent && (
              <span style="font-size:11.5px;color:var(--text-dim)">
                {formatTimeAgo(recent.last_activity_at)}
              </span>
            )}
          </div>

          {recent ? (
            <div style="display:flex;flex-direction:column;gap:12px">
              <div>
                <div style="font-size:18px;font-weight:750;letter-spacing:-0.02em">
                  {recent.name}
                </div>
                <div class="mono" style="font-size:11.5px;color:var(--text-dim)">
                  {recent.slug} · sprint:{recent.default_sprint || 's1'}
                </div>
              </div>

              <div>
                {renderGitPill(recent.git_summary, (e) => {
                  e.stopPropagation();
                  onOpenProject(recent.slug, 'git');
                })}
              </div>

              <div>
                <div style="display:flex;justify-content:space-between;font-size:12px;margin-bottom:5px;color:var(--text-muted)">
                  <span>Sprint Progress</span>
                  <span class="mono">
                    {recent.tasks_done}/{recent.tasks_total} tasks
                  </span>
                </div>
                <div class="progress-track">
                  <div
                    class="progress-fill"
                    style={{
                      width: `${
                        recent.tasks_total > 0
                          ? Math.round((recent.tasks_done / recent.tasks_total) * 100)
                          : 0
                      }%`,
                    }}
                  />
                </div>
              </div>

              <div class="pill-row">
                {recent.active_agents.map((a) => {
                  const meta = runtimeMeta(a);
                  return (
                    <span class="badge" key={a}>
                      <span
                        class="dot"
                        style={{ background: meta.color, width: '6px', height: '6px' }}
                      />
                      {meta.short}
                    </span>
                  );
                })}
                <span class="badge">⚡ {recent.skills_count} skills</span>
                {recent.online_runners > 0 && (
                  <span class="badge badge-green">
                    ⚡ {recent.online_runners} runner{recent.online_runners > 1 ? 's' : ''}
                  </span>
                )}
              </div>
            </div>
          ) : (
            <div class="empty-state" style="padding:18px 8px">
              <div style="font-weight:600;color:var(--text);margin-bottom:6px">
                Fresh workspace ready
              </div>
              <button
                type="button"
                class="btn btn-sm btn-primary"
                onClick={() => onOpenProject(currentProject, 'workspace')}
              >
                Open Workspace →
              </button>
            </div>
          )}
        </section>

        {/* 2. Favorite / MVP Agent Quirk Card */}
        <section class="card">
          <div class="card-header" style="margin-bottom:10px">
            <span class="badge">MVP Agent</span>
            {fav && (
              <span class="badge badge-accent">{fav.preferred_tier || 'T1'}</span>
            )}
          </div>

          {fav ? (
            <div style="display:flex;flex-direction:column;gap:10px">
              <div style="display:flex;align-items:center;gap:10px">
                <div
                  style={{
                    width: '38px',
                    height: '38px',
                    borderRadius: '10px',
                    background: 'var(--bg-subtle)',
                    border: '1px solid var(--border-strong)',
                    display: 'flex',
                    alignItems: 'center',
                    justifyContent: 'center',
                    fontWeight: 800,
                    fontSize: '15px',
                    color: runtimeMeta(fav.runtime).color,
                  }}
                >
                  {fav.agent_name.slice(0, 2).toUpperCase()}
                </div>
                <div style="min-width:0">
                  <div style="font-size:17px;font-weight:750;overflow:hidden;text-overflow:ellipsis;white-space:nowrap">
                    {fav.agent_name}
                  </div>
                  <div class="mono" style="font-size:11.5px;color:var(--text-muted)">
                    {runtimeMeta(fav.runtime).label}
                  </div>
                </div>
              </div>

              <div>
                <span class="quirk-pill">✦ {fav.quirk_title}</span>
              </div>

              <p style="margin:0;font-size:12.5px;color:var(--text-muted);line-height:1.45">
                {fav.quirk_tagline}
              </p>

              <div class="pill-row" style="margin-top:auto">
                <span class="badge badge-green">
                  ⚡ {formatTokens(fav.tokens_saved)} saved
                </span>
                <span class="badge">{fav.tasks_done} tasks done</span>
                <span class="badge">{fav.messages} msgs</span>
              </div>
            </div>
          ) : (
            <div class="empty-state" style="padding:18px 8px">
              <div style="font-weight:600;color:var(--text);margin-bottom:4px">
                Crown awaiting a champion
              </div>
              <div style="font-size:12px;margin-bottom:10px">
                Connect your first coding agent to unlock telemetry-earned MVP badges.
              </div>
              <button type="button" class="btn btn-sm" onClick={onOpenConnect}>
                + Connect Agent
              </button>
            </div>
          )}
        </section>

        {/* 3. Token-Savings Trophy Case */}
        <section class="card">
          <div class="card-header" style="margin-bottom:10px">
            <span class="badge badge-green">Token-Savings Trophy Case</span>
            <span class={`badge ${primaryMemTok === 0 ? 'badge-green' : 'badge-rose'}`}>
              {primaryMemTok === 0
                ? '✓ 0 Primary Quota Burned'
                : `⚠ ${primaryMemTok} Primary Tok`}
            </span>
          </div>

          <div style="display:flex;flex-direction:column;gap:10px">
            <div style="display:flex;align-items:baseline;gap:10px;flex-wrap:wrap">
              <span class="trophy-number">{formatTokens(totalSaved)}</span>
              <span class="mono" style="font-size:14px;font-weight:700;color:var(--accent)">
                {savedPct.toFixed(1)}% cut · {formatUsd(usdSaved)}
              </span>
            </div>

            <div class="card-subtle" style="font-size:12.5px;color:var(--text)">
              📚 {funEquiv}
            </div>

            <div class="pill-row">
              <span class="badge">{pollsAvoided.toLocaleString()} polls avoided</span>
              <span class="badge">{savings?.total_projects ?? summaryList.length} projects</span>
              <span class="badge">{savings?.total_skills ?? 0} skills</span>
              <span class="badge">{savings?.total_memories ?? 0} memories</span>
              {(savings?.online_runners ?? 0) > 0 && (
                <span class="badge badge-green">
                  ⚡ {savings?.online_runners} runner{(savings?.online_runners ?? 0) > 1 ? 's' : ''}
                </span>
              )}
            </div>
          </div>
        </section>
      </div>

      {/* Projects Grid */}
      <section>
        <div class="card-header">
          <div>
            <h2 class="card-title">Your Projects ({summaryList.length})</h2>
            <p class="card-subtitle">
              Click any project to jump straight into its distraction-free Workspace.
            </p>
          </div>
        </div>

        <div class="grid-3">
          {summaryList.map((p) => {
            const pct =
              p.tasks_total > 0 ? Math.round((p.tasks_done / p.tasks_total) * 100) : 0;
            const isCurrent = p.slug === currentProject;
            return (
              <article
                key={p.slug}
                class="card card-interactive"
                style={isCurrent ? 'border-color:color-mix(in srgb, var(--accent) 45%, var(--border))' : ''}
                onClick={() => onOpenProject(p.slug, 'workspace')}
              >
                <div class="card-header" style="margin-bottom:8px">
                  <div style="min-width:0">
                    <div style="font-weight:700;font-size:15px;overflow:hidden;text-overflow:ellipsis;white-space:nowrap">
                      {p.name}
                    </div>
                    <div class="mono" style="font-size:11px;color:var(--text-dim)">
                      {p.slug}
                    </div>
                  </div>
                  {isCurrent && <span class="badge badge-accent">Active</span>}
                </div>

                <div style="margin-bottom:10px">
                  {renderGitPill(p.git_summary, (e) => {
                    e.stopPropagation();
                    onOpenProject(p.slug, 'git');
                  })}
                </div>

                <div style="margin-bottom:10px">
                  <div style="display:flex;justify-content:space-between;font-size:11.5px;color:var(--text-muted);margin-bottom:4px">
                    <span>
                      Tasks: {p.tasks_done}/{p.tasks_total}
                    </span>
                    <span class="mono">{pct}%</span>
                  </div>
                  <div class="progress-track">
                    <div class="progress-fill" style={{ width: `${pct}%` }} />
                  </div>
                </div>

                <div style="display:flex;justify-content:space-between;align-items:center;gap:6px;flex-wrap:wrap">
                  <div class="pill-row">
                    {p.active_agents.slice(0, 4).map((a) => (
                      <span class="badge" key={a} style="font-size:10.5px">
                        {runtimeMeta(a).short}
                      </span>
                    ))}
                    {p.skills_count > 0 && (
                      <span class="badge" style="font-size:10.5px">
                        ⚡ {p.skills_count}
                      </span>
                    )}
                  </div>
                  <span style="font-size:11px;color:var(--text-dim)">
                    {formatTimeAgo(p.last_activity_at)}
                  </span>
                </div>
              </article>
            );
          })}
        </div>
      </section>

      {/* Recent Auto-Skill Tweaks */}
      <section class="card">
        <div class="card-header">
          <div>
            <h2 class="card-title">⚡ Recent Auto-Skill Tweaks</h2>
            <p class="card-subtitle">
              Skills automatically bootstrapped or evolved from your sessions (0 primary coding
              quota spent).
            </p>
          </div>
          <button
            type="button"
            class="btn btn-sm"
            onClick={() => onOpenProject(currentProject, 'skills')}
          >
            Open Skills Studio →
          </button>
        </div>

        {recentSkills.length === 0 ? (
          <div class="empty-state" style="padding:18px 8px">
            No auto-skill updates yet — create a project or run a coding session to see skills
            evolve automatically.
          </div>
        ) : (
          <div class="task-list">
            {recentSkills.slice(0, 6).map((sk) => (
              <div
                key={`${sk.project}-${sk.skill_id}-${sk.version}`}
                class="task-row"
                style="grid-template-columns: minmax(0, 1fr) auto;align-items:center"
              >
                <div style="min-width:0">
                  <div style="display:flex;align-items:center;gap:7px;flex-wrap:wrap">
                    <span style="font-weight:650">{sk.title}</span>
                    <span class="badge badge-accent">v{sk.version}</span>
                    <span
                      class={`badge ${
                        sk.status === 'proposed' ? 'badge-amber' : 'badge-green'
                      }`}
                    >
                      {sk.source}
                    </span>
                    <span class="badge">{sk.project}</span>
                  </div>
                  {sk.change_reason && (
                    <div style="font-size:12.5px;color:var(--text-muted);margin-top:3px">
                      {sk.change_reason}
                    </div>
                  )}
                </div>

                <div style="display:flex;align-items:center;gap:8px">
                  <span style="font-size:11.5px;color:var(--text-dim)">
                    {formatTimeAgo(sk.updated_at)}
                  </span>
                  <button
                    type="button"
                    class="btn btn-sm"
                    onClick={() => onOpenProject(sk.project, 'skills')}
                  >
                    Inspect →
                  </button>
                </div>
              </div>
            ))}
          </div>
        )}
      </section>
    </div>
  );
}
