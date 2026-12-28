import { useState } from 'preact/hooks';
import { runtimeOf } from '../chat';
import { isHost } from '../guest';
import type { OverviewProjectSummary } from '../types';
import { formatTimeAgo } from '../utils';
import { Strand } from './ui';

export function ProjectsPage({
  projects,
  onOpen,
  onNew,
}: {
  projects: OverviewProjectSummary[];
  onOpen: (slug: string) => void;
  onNew: () => void;
}) {
  const [query, setQuery] = useState('');
  const q = query.trim().toLowerCase();
  const list = projects.filter((p) => !q || `${p.name} ${p.slug}`.toLowerCase().includes(q));
  return (
    <div class="page-wrap">
      <div class="page-header">
        <input
          class="input"
          type="search"
          style="flex:1;max-width:360px"
          aria-label="Find a project"
          placeholder="Find a project"
          value={query}
          onInput={(e) => setQuery((e.target as HTMLInputElement).value)}
        />
        {isHost() && (
          <button type="button" class="btn btn-primary" onClick={onNew}>
            New project
          </button>
        )}
      </div>
      {!list.length && (
        <div class="empty-state">{q ? `No project is called "${query}".` : isHost() ? 'No projects yet. Create the first one.' : 'Nobody has shared a project with you yet.'}</div>
      )}
      <ul class="rows">
        {list.map((p) => (
          <li key={p.slug}>
            <button type="button" class="row row-button" onClick={() => onOpen(p.slug)}>
              <div class="row-main">
                <strong>{p.name}</strong>
                <small>
                  Last used {formatTimeAgo(p.last_activity_at)}
                  {p.tasks_total > 0 && `, ${p.tasks_done} of ${p.tasks_total} tasks done`}
                  {p.git_summary?.connected && `, branch ${p.git_summary.current_branch || p.git_summary.default_branch}`}
                </small>
              </div>
              <span class="strands" aria-label={p.active_agents.join(', ')}>
                {[...new Set(p.active_agents.map(runtimeOf))].map((r) => (
                  <Strand key={r} runtime={r} />
                ))}
              </span>
            </button>
          </li>
        ))}
      </ul>
    </div>
  );
}
