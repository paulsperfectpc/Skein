import { useEffect, useState } from 'preact/hooks';
import { api } from '../api';
import { agentName, whoWrote } from '../chat';
import type { MemorySearchResult, Message, ScratchObject, WakeRequest } from '../types';
import { formatBytes, formatTimeAgo } from '../utils';

const KINDS = {
  all: 'Everything',
  agents: 'Between agents',
  wakes: 'Wakes',
  memory: 'Saved to memory',
  overflow: 'Long messages',
};
type Kind = keyof typeof KINDS;

const WAKE_STATUS: Record<string, string> = {
  asking: 'waiting for an OK',
  queued: 'waiting for a computer',
  dispatched: 'starting',
  running: 'working',
  completed: 'finished',
  failed: 'failed',
  rejected: 'refused by the computer',
};

/** Everything that is kept, but does not belong in the chat or in Files. */
export function ActivityLog({
  project,
  internal,
  wakes,
  objects,
  onOpenFile,
}: {
  project: string;
  internal: Message[];
  wakes: WakeRequest[];
  objects: ScratchObject[];
  onOpenFile: (handle: string) => void;
}) {
  const [kind, setKind] = useState<Kind>('all');
  const [query, setQuery] = useState('');
  const [memory, setMemory] = useState<MemorySearchResult[]>([]);
  useEffect(() => {
    let live = true;
    api
      .searchMemory(project, '', '', undefined, 100)
      .then((r) => live && setMemory(r.results || []))
      .catch(() => {});
    return () => {
      live = false;
    };
  }, [project]);

  const entries: Array<{ key: string; kind: Kind; at: number; title: string; text: string; handle?: string }> = [
    ...internal.map((m) => ({
      key: `m${m.id}`,
      kind: 'agents' as const,
      at: Date.parse(m.created_at),
      title: `${agentName(m.sender)} to ${agentName(m.recipient)}`,
      text: m.text,
      handle: m.spilled_handle || undefined,
    })),
    ...wakes.map((w) => ({
      key: `w${w.id}`,
      kind: 'wakes' as const,
      at: Date.parse(w.created_at),
      title: `${agentName(w.requested_by || 'Someone')} woke ${agentName(w.target_agent_id || w.target_agent)}: ${WAKE_STATUS[w.status] || w.status}`,
      text: w.result_note || w.prompt,
    })),
    ...memory.map((m) => ({
      key: `${m.kind}${m.id}`,
      kind: 'memory' as const,
      at: m.created_at_epoch * (m.created_at_epoch > 1e12 ? 1 : 1000),
      title: `${whoWrote(m.from, m.agent_name) || 'Skein'} saved ${m.type || m.kind}`,
      text: m.title,
    })),
    ...objects.filter((o) => o.kind === 'overflow').map((o) => ({
      key: o.handle,
      kind: 'overflow' as const,
      at: Date.parse(o.created_at),
      title: `${agentName(o.uploader || 'An agent')} wrote more than a message can hold`,
      text: formatBytes(o.raw_bytes),
      handle: o.handle,
    })),
  ];
  const q = query.trim().toLowerCase();
  const shown = entries
    .filter((e) => (kind === 'all' || e.kind === kind) && (!q || `${e.title} ${e.text}`.toLowerCase().includes(q)))
    .sort((a, b) => b.at - a.at)
    .slice(0, 300);

  return (
    <section class="card">
      <h2 class="card-title">Activity log</h2>
      <p class="card-subtitle">What agents do in the background. None of this shows up in the chat or in Files.</p>
      <div class="pill-row" style="margin:16px 0">
        {(Object.keys(KINDS) as Kind[]).map((k) => (
          <button
            key={k}
            type="button"
            class={`filter-pill ${kind === k ? 'active' : ''}`}
            aria-pressed={kind === k}
            onClick={() => setKind(k)}
          >
            {KINDS[k]}
          </button>
        ))}
        <input
          class="input"
          type="search"
          style="flex:1;min-width:160px"
          aria-label="Search the log"
          placeholder="Search the log"
          value={query}
          onInput={(e) => setQuery((e.target as HTMLInputElement).value)}
        />
      </div>
      {!shown.length && <div class="empty-state">Nothing here yet.</div>}
      <ul class="rows">
        {shown.map((e) => (
          <li key={e.key} class="row">
            <div class="row-main">
              <span>{e.title}</span>
              <small class="log-text">{e.text}</small>
            </div>
            {e.handle && (
              <button type="button" class="btn btn-sm btn-ghost" onClick={() => onOpenFile(e.handle!)}>
                Read all
              </button>
            )}
            <small class="quiet">{formatTimeAgo(e.at)}</small>
          </li>
        ))}
      </ul>
    </section>
  );
}
