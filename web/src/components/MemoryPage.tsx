import { useEffect, useState } from 'preact/hooks';
import { api } from '../api';
import { guest } from '../guest';
import type {
  HubInfo,
  MemorySearchResult,
  MemorySession,
  Observation,
  SessionSummary,
  UserPrompt,
} from '../types';
import { formatEpoch, parseJsonArray } from '../utils';

interface MemoryPageProps {
  project: string;
  info: HubInfo | null;
  onGoSettingsMemory: () => void;
  onNotify: (msg: string, kind?: 'ok' | 'error' | 'info') => void;
}

type MemorySubTab = 'recall' | 'sessions' | 'prompts' | 'observations' | 'summaries';

export function MemoryPage({
  project,
  info,
  onGoSettingsMemory,
  onNotify,
}: MemoryPageProps) {
  const [subTab, setSubTab] = useState<MemorySubTab>('recall');
  const [sessions, setSessions] = useState<MemorySession[]>([]);
  const [prompts, setPrompts] = useState<UserPrompt[]>([]);
  const [summaries, setSummaries] = useState<SessionSummary[]>([]);
  const [observations, setObservations] = useState<Observation[]>([]);
  const [selectedSessionFilter, setSelectedSessionFilter] = useState('');

  const [query, setQuery] = useState('');
  const [obsType, setObsType] = useState('');
  const [searchResults, setSearchResults] = useState<MemorySearchResult[]>([]);
  const [timeline, setTimeline] = useState<MemorySearchResult[]>([]);
  const [fetchedObs, setFetchedObs] = useState<Observation[]>([]);
  const [fetchedPrompts, setFetchedPrompts] = useState<UserPrompt[]>([]);
  const [fetchedSummaries, setFetchedSummaries] = useState<SessionSummary[]>([]);
  const [searching, setSearching] = useState(false);

  async function loadAll() {
    const [sessRes, promptRes, sumRes, searchRes] = await Promise.allSettled([
      api.listSessions(project, 30),
      api.listPrompts(project, selectedSessionFilter, 60),
      api.listSummaries(project, 25),
      api.searchMemory(project, query, obsType, 40),
    ]);

    if (sessRes.status === 'fulfilled') setSessions(sessRes.value.sessions || []);
    if (promptRes.status === 'fulfilled') setPrompts(promptRes.value.prompts || []);
    if (sumRes.status === 'fulfilled') setSummaries(sumRes.value.summaries || []);
    if (searchRes.status === 'fulfilled') {
      const results = searchRes.value.results || [];
      setSearchResults(results);
      const obsIds = results.filter((r) => r.kind === 'observation').map((r) => r.id);
      if (obsIds.length > 0) {
        api
          .fetchMemory(project, { observation_ids: obsIds.slice(0, 30) })
          .then((f) => setObservations(f.observations || []))
          .catch(() => {});
      } else {
        setObservations([]);
      }
    }
  }

  useEffect(() => {
    void loadAll();
  }, [project, selectedSessionFilter]);

  async function runSearch(e?: Event) {
    if (e) e.preventDefault();
    setSearching(true);
    try {
      const res = await api.searchMemory(project, query.trim(), obsType, 40);
      setSearchResults(res.results || []);
      setSubTab('recall');
    } catch (err) {
      onNotify(err instanceof Error ? err.message : 'Memory search failed', 'error');
    } finally {
      setSearching(false);
    }
  }

  async function inspectItem(item: MemorySearchResult) {
    try {
      const [tlRes, fetchRes] = await Promise.allSettled([
        api.memoryTimeline(project, item.id, 5, 5),
        api.fetchMemory(project, {
          observation_ids: item.kind === 'observation' ? [item.id] : [],
          prompt_ids: item.kind === 'prompt' ? [item.id] : [],
          summary_ids: item.kind === 'summary' ? [item.id] : [],
        }),
      ]);
      if (tlRes.status === 'fulfilled') {
        setTimeline(tlRes.value.items || tlRes.value.timeline || []);
      }
      if (fetchRes.status === 'fulfilled') {
        setFetchedObs(fetchRes.value.observations || []);
        setFetchedPrompts(fetchRes.value.prompts || []);
        setFetchedSummaries(fetchRes.value.summaries || []);
      }
    } catch (err) {
      onNotify(err instanceof Error ? err.message : 'Failed to fetch full record', 'error');
    }
  }

  return (
    <div class="page-wrap">
      {/* Header */}
      <div class="page-header">
        <div>
          <h1 class="page-title">
            ◈ Memory
            <span class="badge badge-green" hidden={!!guest()}>
              BYOM: {info?.byom_provider || 'ollama'} · {info?.byom_model || 'qwen3:4b'} (0 primary
              tok)
            </span>
          </h1>
          <p class="page-subtitle">
            Search-first 3-layer progressive recall across sessions, prompts, observations &amp;
            5-part summaries.
          </p>
        </div>

        <div style="display:flex;gap:8px;flex-wrap:wrap">
          <button type="button" class="btn" onClick={() => void loadAll()}>
            ↻ Refresh
          </button>
          <button type="button" class="btn btn-ghost" hidden={!!guest()} onClick={onGoSettingsMemory}>
            ⚙ Configure BYOM →
          </button>
        </div>
      </div>

      {/* Prominent Search-First Bar (ZERO BYOM Config Forms!) */}
      <section class="card" style="display:flex;flex-direction:column;gap:12px">
        <form onSubmit={runSearch} style="display:flex;gap:8px;flex-wrap:wrap">
          <input
            class="input"
            style="flex:1;min-width:220px;font-size:14px;padding:9px 13px"
            placeholder="Search project memory (FTS5 across observations, prompts & summaries)…"
            value={query}
            onInput={(e) => setQuery((e.target as HTMLInputElement).value)}
          />
          <select
            class="select"
            value={obsType}
            onChange={(e) => setObsType((e.target as HTMLSelectElement).value)}
          >
            <option value="">All types</option>
            <option value="bugfix">bugfix</option>
            <option value="feature">feature</option>
            <option value="refactor">refactor</option>
            <option value="discovery">discovery</option>
            <option value="decision">decision</option>
            <option value="change">change</option>
          </select>
          <button type="submit" class="btn btn-primary" disabled={searching}>
            {searching ? 'Searching…' : 'Search Memory'}
          </button>
        </form>

        <div class="pill-row">
          {(
            [
              ['recall', `Progressive Recall (${searchResults.length})`],
              ['sessions', `Sessions (${sessions.length})`],
              ['prompts', `User Prompts (${prompts.length})`],
              ['observations', `Observations (${observations.length})`],
              ['summaries', `5-Part Summaries (${summaries.length})`],
            ] as const
          ).map(([id, label]) => (
            <button
              key={id}
              type="button"
              class={`filter-pill ${subTab === id ? 'active' : ''}`}
              onClick={() => setSubTab(id)}
            >
              {label}
            </button>
          ))}
        </div>
      </section>

      {/* 1. Progressive 3-Layer Recall */}
      {subTab === 'recall' && (
        <div class="grid-2">
          <section class="card">
            <div class="card-header">
              <h2 class="card-title">Layer 1 — Compact Index</h2>
              <span class="badge">{searchResults.length} hits</span>
            </div>
            {searchResults.length === 0 ? (
              <div class="empty-state">No memory records matched yet.</div>
            ) : (
              <div class="task-list">
                {searchResults.map((r) => (
                  <button
                    key={`${r.kind}-${r.id}`}
                    type="button"
                    class="task-row"
                    style="text-align:left;cursor:pointer;width:100%"
                    onClick={() => void inspectItem(r)}
                  >
                    <span class="badge badge-accent">{r.type || r.kind}</span>
                    <div style="min-width:0">
                      <div style="font-weight:600">{r.title}</div>
                      <div class="task-meta">
                        <span class="mono">#{r.id}</span>
                        {r.agent_name && <span>{r.agent_name}</span>}
                        <span>{formatEpoch(r.created_at_epoch)}</span>
                      </div>
                    </div>
                    <span class="badge">~{r.est_tokens}t</span>
                  </button>
                ))}
              </div>
            )}
          </section>

          <section class="card">
            <div class="card-header">
              <h2 class="card-title">Layer 2 &amp; 3 — Timeline &amp; Full Record</h2>
            </div>
            {fetchedObs.length === 0 &&
            fetchedPrompts.length === 0 &&
            fetchedSummaries.length === 0 ? (
              <div class="empty-state">
                Click any Layer-1 search hit on the left to inspect its chronological timeline and
                full observation or summary.
              </div>
            ) : (
              <div style="display:flex;flex-direction:column;gap:12px">
                {fetchedObs.map((o) => (
                  <div class="msg-item" key={`obs-${o.id}`}>
                    <div class="msg-head">
                      <span style="font-weight:700">{o.title}</span>
                      <span class="badge badge-accent">{o.type}</span>
                    </div>
                    {o.subtitle && (
                      <div style="font-size:12px;color:var(--text-muted);margin-bottom:5px">
                        {o.subtitle}
                      </div>
                    )}
                    {o.narrative && <p class="msg-body">{o.narrative}</p>}
                    {parseJsonArray(o.facts).length > 0 && (
                      <ul style="margin:8px 0 0 18px;padding:0;font-size:12.5px">
                        {parseJsonArray(o.facts).map((f, idx) => (
                          <li key={idx}>{f}</li>
                        ))}
                      </ul>
                    )}
                    <div class="task-meta">
                      {parseJsonArray(o.concepts).map((c) => (
                        <span class="badge" key={c}>
                          {c}
                        </span>
                      ))}
                      {parseJsonArray(o.files_modified).map((f) => (
                        <span class="badge badge-amber" key={f}>
                          M {f}
                        </span>
                      ))}
                    </div>
                  </div>
                ))}

                {fetchedPrompts.map((p) => (
                  <div class="msg-item" key={`pr-${p.id}`}>
                    <div class="msg-head">
                      <span style="font-weight:700">User Prompt #{p.prompt_number}</span>
                      <span class="mono" style="font-size:11px">
                        {formatEpoch(p.created_at_epoch)}
                      </span>
                    </div>
                    <p class="msg-body">{p.prompt_text}</p>
                  </div>
                ))}

                {fetchedSummaries.map((s) => (
                  <div class="msg-item" key={`sm-${s.id}`}>
                    <div class="msg-head">
                      <span style="font-weight:700">5-Part Summary #{s.id}</span>
                      <span class="mono" style="font-size:11px">
                        {s.memory_session_id}
                      </span>
                    </div>
                    <div class="summary-grid">
                      <div class="summary-part">
                        <h5>Request</h5>
                        <p>{s.request || '—'}</p>
                      </div>
                      <div class="summary-part">
                        <h5>Investigated</h5>
                        <p>{s.investigated || '—'}</p>
                      </div>
                      <div class="summary-part">
                        <h5>Learned</h5>
                        <p>{s.learned || '—'}</p>
                      </div>
                      <div class="summary-part">
                        <h5>Completed</h5>
                        <p>{s.completed || '—'}</p>
                      </div>
                      <div class="summary-part">
                        <h5>Next Steps</h5>
                        <p>{s.next_steps || '—'}</p>
                      </div>
                    </div>
                  </div>
                ))}

                {timeline.length > 0 && (
                  <div>
                    <div style="font-size:11px;font-weight:700;color:var(--text-muted);text-transform:uppercase;margin-bottom:6px">
                      Chronological Neighborhood
                    </div>
                    <div class="task-list">
                      {timeline.map((t) => (
                        <div class="card-subtle" key={`tl-${t.kind}-${t.id}`} style="padding:7px 10px">
                          <span class="badge">{t.type || t.kind}</span>{' '}
                          <span style="font-size:12.5px">{t.title}</span>
                        </div>
                      ))}
                    </div>
                  </div>
                )}
              </div>
            )}
          </section>
        </div>
      )}

      {/* 2. Sessions */}
      {subTab === 'sessions' && (
        <section class="card">
          <div class="card-header">
            <h2 class="card-title">Captured Sessions ({sessions.length})</h2>
          </div>
          {sessions.length === 0 ? (
            <div class="empty-state">No sessions captured for `{project}` yet.</div>
          ) : (
            <div class="table-wrap">
              <table class="data-table">
                <thead>
                  <tr>
                    <th>Session</th>
                    <th>Agent / Runtime</th>
                    <th>Status</th>
                    <th>Prompts</th>
                    <th>Initial Prompt</th>
                    <th>Started</th>
                  </tr>
                </thead>
                <tbody>
                  {sessions.map((s) => (
                    <tr key={s.id}>
                      <td class="mono" style="font-size:12px">
                        <div>{s.content_session_id}</div>
                        <button
                          type="button"
                          class="btn btn-sm"
                          style="margin-top:4px"
                          onClick={() => {
                            setSelectedSessionFilter(s.content_session_id);
                            setSubTab('prompts');
                          }}
                        >
                          View Prompts
                        </button>
                      </td>
                      <td>
                        <div style="font-weight:600">{s.agent_name}</div>
                        <div class="mono" style="font-size:11px;color:var(--text-muted)">
                          {s.agent_runtime}
                        </div>
                      </td>
                      <td>
                        <span
                          class={`badge ${
                            s.status === 'completed' ? 'badge-green' : 'badge-accent'
                          }`}
                        >
                          {s.status}
                        </span>
                      </td>
                      <td class="mono">{s.prompt_counter}</td>
                      <td style="max-width:340px;font-size:12.5px">{s.initial_prompt || '—'}</td>
                      <td style="font-size:12px;color:var(--text-muted)">
                        {formatEpoch(s.started_at_epoch)}
                      </td>
                    </tr>
                  ))}
                </tbody>
              </table>
            </div>
          )}
        </section>
      )}

      {/* 3. User Prompts */}
      {subTab === 'prompts' && (
        <section class="card">
          <div class="card-header">
            <h2 class="card-title">
              User Prompts ({prompts.length})
              {selectedSessionFilter && (
                <button
                  type="button"
                  class="btn btn-sm"
                  onClick={() => setSelectedSessionFilter('')}
                >
                  Clear filter: {selectedSessionFilter} ✕
                </button>
              )}
            </h2>
          </div>
          {prompts.length === 0 ? (
            <div class="empty-state">No user prompts recorded yet.</div>
          ) : (
            <div class="task-list">
              {prompts.map((p) => (
                <div class="msg-item" key={p.id}>
                  <div class="msg-head">
                    <span class="badge badge-accent">Prompt #{p.prompt_number}</span>
                    <span class="mono" style="font-size:11px;color:var(--text-dim)">
                      session:{p.content_session_id} · {formatEpoch(p.created_at_epoch)}
                    </span>
                  </div>
                  <p class="msg-body">{p.prompt_text}</p>
                </div>
              ))}
            </div>
          )}
        </section>
      )}

      {/* 4. Observations */}
      {subTab === 'observations' && (
        <section class="card">
          <div class="card-header">
            <h2 class="card-title">Structured Observations ({observations.length})</h2>
          </div>
          {observations.length === 0 ? (
            <div class="empty-state">No structured observations extracted yet.</div>
          ) : (
            <div class="task-list">
              {observations.map((o) => (
                <div class="msg-item" key={o.id}>
                  <div class="msg-head">
                    <div style="display:flex;align-items:center;gap:6px;flex-wrap:wrap">
                      <span class="badge badge-accent">{o.type}</span>
                      <span style="font-weight:700">{o.title}</span>
                      <span class="badge">{o.agent_name}</span>
                    </div>
                    <span class="mono" style="font-size:11px;color:var(--text-dim)">
                      {o.discovery_tokens} discovery tok · {formatEpoch(o.created_at_epoch)}
                    </span>
                  </div>
                  {o.subtitle && (
                    <div style="font-size:12px;color:var(--text-muted);margin-bottom:4px">
                      {o.subtitle}
                    </div>
                  )}
                  {o.narrative && <p class="msg-body">{o.narrative}</p>}
                  {parseJsonArray(o.facts).length > 0 && (
                    <ul style="margin:6px 0 0 18px;padding:0;font-size:12.5px">
                      {parseJsonArray(o.facts).map((f, i) => (
                        <li key={i}>{f}</li>
                      ))}
                    </ul>
                  )}
                  <div class="task-meta">
                    {parseJsonArray(o.concepts).map((c) => (
                      <span class="badge" key={c}>
                        {c}
                      </span>
                    ))}
                    {parseJsonArray(o.files_modified).map((f) => (
                      <span class="badge badge-amber" key={`m-${f}`}>
                        mod: {f}
                      </span>
                    ))}
                  </div>
                </div>
              ))}
            </div>
          )}
        </section>
      )}

      {/* 5. 5-Part Session Summaries */}
      {subTab === 'summaries' && (
        <section class="card">
          <div class="card-header">
            <h2 class="card-title">5-Part Session Summaries ({summaries.length})</h2>
          </div>
          {summaries.length === 0 ? (
            <div class="empty-state">
              No 5-part session summaries yet — synthesized automatically on Stop / SessionEnd by
              your BYOM worker.
            </div>
          ) : (
            <div class="task-list">
              {summaries.map((s) => (
                <article class="msg-item" key={s.id}>
                  <div class="msg-head">
                    <span class="badge badge-green">Summary #{s.id}</span>
                    <span class="mono" style="font-size:11px;color:var(--text-dim)">
                      session:{s.memory_session_id} · {formatEpoch(s.created_at_epoch)}
                    </span>
                  </div>
                  <div class="summary-grid">
                    <div class="summary-part">
                      <h5>1. Request</h5>
                      <p>{s.request || '—'}</p>
                    </div>
                    <div class="summary-part">
                      <h5>2. Investigated</h5>
                      <p>{s.investigated || '—'}</p>
                    </div>
                    <div class="summary-part">
                      <h5>3. Learned</h5>
                      <p>{s.learned || '—'}</p>
                    </div>
                    <div class="summary-part">
                      <h5>4. Completed</h5>
                      <p>{s.completed || '—'}</p>
                    </div>
                    <div class="summary-part">
                      <h5>5. Next Steps</h5>
                      <p>{s.next_steps || '—'}</p>
                    </div>
                  </div>
                </article>
              ))}
            </div>
          )}
        </section>
      )}
    </div>
  );
}
