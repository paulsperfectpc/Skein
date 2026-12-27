import type { MetricsSnapshot, OverviewResponse } from '../types';
import { agentName } from '../chat';
import { formatTimeAgo, formatTokens, formatUsd } from '../utils';

export function UsagePanel({
  overview,
  metrics,
  projectName,
  onOpenSkills,
}: {
  overview: OverviewResponse | null;
  metrics: MetricsSnapshot | null;
  projectName: string;
  onOpenSkills: (project: string) => void;
}) {
  const s = overview?.lifetime_savings;
  const fav = overview?.favorite_agent;
  const skills = overview?.recent_skill_updates || [];
  const b = metrics?.buckets;
  return (
    <>
      <section class="card">
        <h2 class="card-title">All projects</h2>
        <p class="card-subtitle">Estimates, compared with agents that repeat everything in full.</p>
        <dl class="facts">
          <dt>Tokens not spent</dt>
          <dd>
            {formatTokens(s?.tokens_saved)} ({(s?.saved_pct ?? 0).toFixed(1)}% less)
          </dd>
          <dt>Worth about</dt>
          <dd>{formatUsd(s?.estimated_usd_saved)}</dd>
          <dt>Coding quota used for memory</dt>
          <dd>{s?.primary_quota_mem_tokens ? `${formatTokens(s.primary_quota_mem_tokens)} tokens` : 'None'}</dd>
          <dt>Repeated checks avoided</dt>
          <dd>{(s?.polls_avoided ?? 0).toLocaleString()}</dd>
          <dt>Stored</dt>
          <dd>
            {s?.total_projects ?? 0} projects, {s?.total_memories ?? 0} memories, {s?.total_skills ?? 0} skills
          </dd>
          {fav && (
            <>
              <dt>Busiest agent</dt>
              <dd>
                {agentName(fav.agent_name)}, {fav.messages} messages, {fav.tasks_done} tasks done
              </dd>
            </>
          )}
        </dl>
      </section>
      {b && (
        <section class="card">
          <h2 class="card-title">Where {projectName} saved tokens</h2>
          <dl class="facts">
            <dt>Shorter messages between agents</dt>
            <dd>{formatTokens(b.wire_compression)}</dd>
            <dt>Task status without replaying history</dt>
            <dd>{formatTokens(b.snapshot_sync)}</dd>
            <dt>Memory written by a separate model</dt>
            <dd>{formatTokens(b.byom_memory_offload)}</dd>
            <dt>Files passed by reference</dt>
            <dd>{formatTokens(b.scratch_offload)}</dd>
          </dl>
        </section>
      )}
      {skills.length > 0 && (
        <section class="card">
          <h2 class="card-title">Latest skill changes</h2>
          <ul class="rows">
            {skills.slice(0, 6).map((k) => (
              <li key={`${k.skill_id}-${k.version}`}>
                <button type="button" class="row row-button" onClick={() => onOpenSkills(k.project)}>
                  <div class="row-main">
                    <span>{k.title}</span>
                    <small>
                      {k.project}, version {k.version}
                      {k.status === 'proposed' && ', waiting for your approval'}
                      {k.change_reason && `. ${k.change_reason}`}
                    </small>
                  </div>
                  <small class="quiet">{formatTimeAgo(k.updated_at)}</small>
                </button>
              </li>
            ))}
          </ul>
        </section>
      )}
    </>
  );
}
