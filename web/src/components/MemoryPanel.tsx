import { useEffect, useState } from 'preact/hooks';
import { api } from '../api';
import type {
  MemoryConfig,
  MemorySearchResult,
  MemorySession,
  Observation,
  SessionSummary,
  UserPrompt,
} from '../types';
import { formatEpoch, parseJsonArray } from '../utils';

interface MemoryPanelProps {
  project: string;
  onNotify: (msg: string, kind?: 'ok' | 'error' | 'info') => void;
}

type MemorySubTab = 'recall' | 'sessions' | 'prompts' | 'observations' | 'summaries' | 'byom';

const OLLAMA_PRESETS = [
  { model: 'qwen3:4b', note: '8 GB VRAM sweet spot' },
  { model: 'qwen2.5-coder:7b', note: 'Code-heavy 8 GB' },
  { model: 'qwen3:8b', note: '12–16 GB VRAM' },
  { model: 'qwen3:1.7b', note: 'CPU / shared laptop' },
];

export function MemoryPanel({ project, onNotify }: MemoryPanelProps) {
  const [subTab, setSubTab] = useState<MemorySubTab>('recall');
  const [sessions, setSessions] = useState<MemorySession[]>([]);
  const [prompts, setPrompts] = useState<UserPrompt[]>([]);
  const [summaries, setSummaries] = useState<SessionSummary[]>([]);
  const [observations, setObservations] = useState<Observation[]>([]);
  const [selectedSessionFilter, setSelectedSessionFilter] = useState<string>('');

  // Layer 1 -> 2 -> 3 Progressive Recall
  const [query, setQuery] = useState('');
  const [obsType, setObsType] = useState('');
  const [searchResults, setSearchResults] = useState<MemorySearchResult[]>([]);
  const [timeline, setTimeline] = useState<MemorySearchResult[]>([]);
  const [fetchedObs, setFetchedObs] = useState<Observation[]>([]);
  const [fetchedPrompts, setFetchedPrompts] = useState<UserPrompt[]>([]);
  const [fetchedSummaries, setFetchedSummaries] = useState<SessionSummary[]>([]);
  const [searching, setSearching] = useState(false);

  // BYOM Config
  const [memConfig, setMemConfig] = useState<MemoryConfig>({
    provider: 'ollama',
    base_url: 'http://127.0.0.1:11434',
    model: 'qwen3:4b',
    embedding_model: 'nomic-embed-text',
    enable_vectors: false,
    daily_token_cap: 250000,
    allow_oauth_bridge: false,
  });
  const [savingConfig, setSavingConfig] = useState(false);

  async function loadAll() {
    const [sessRes, promptRes, sumRes, searchRes, cfgRes] = await Promise.allSettled([
      api.listSessions(project, 30),
      api.listPrompts(project, selectedSessionFilter, 60),
      api.listSummaries(project, 25),
      api.searchMemory(project, query, obsType, 40),
      api.getMemoryConfig(),
    ]);

    if (sessRes.status === 'fulfilled') setSessions(sessRes.value.sessions || []);
    if (promptRes.status === 'fulfilled') setPrompts(promptRes.value.prompts || []);
    if (sumRes.status === 'fulfilled') setSummaries(sumRes.value.summaries || []);
    if (searchRes.status === 'fulfilled') {
      const results = searchRes.value.results || [];
      setSearchResults(results);
      // Hydrate full observations tab from Layer-1 observation IDs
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
    if (cfgRes.status === 'fulfilled') setMemConfig(cfgRes.value);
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

  async function saveByomConfig(e: Event) {
    e.preventDefault();
    setSavingConfig(true);
    try {
      const updated = await api.updateMemoryConfig(memConfig);
      setMemConfig(updated);
      onNotify(`Updated BYOM worker: ${updated.provider} (${updated.model})`, 'ok');
    } catch (err) {
      onNotify(err instanceof Error ? err.message : 'Failed to save BYOM config', 'error');
    } finally {
      setSavingConfig(false);
    }
  }

  return (
    <div style="display:flex;flex-direction:column;gap:16px">
      <section class="card">
        <div class="card-header">
          <div>
            <h2 class="card-title">
              Memory Explorer (`claude-mem` 4-Table Engine)
              <span class="badge badge-green">
                BYOM: {memConfig.provider} · {memConfig.model}
              </span>
            </h2>
            <p class="card-subtitle">
              Exact 5-hook capture pipeline (`sessions`, `user_prompts`, `observations`, 5-part
              `session_summaries`) with 3-layer progressive disclosure and 0 primary coding-quota
              burn.
            </p>
          </div>
          <button class="btn btn-sm" type="button" onClick={() => void loadAll()}>
            ↻ Refresh Memory
          </button>
        </div>

        <div class="pill-row" style="margin-bottom:0">
          {(
            [
              ['recall', `Progressive Recall (${searchResults.length})`],
              ['sessions', `Sessions (${sessions.length})`],
              ['prompts', `User Prompts (${prompts.length})`],
              ['observations', `Observations (${observations.length})`],
              ['summaries', `5-Part Summaries (${summaries.length})`],
              ['byom', 'BYOM Provider Settings'],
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
        <div class="overview-grid">
          <section class="card">
            <div class="card-header">
              <h3 class="card-title">Layer 1 — Compact Search Index (`mem_search`)</h3>
            </div>
            <form onSubmit={runSearch} class="composer-row" style="margin-bottom:12px">
              <input
                class="input"
                style="flex:1"
                placeholder="FTS5 search across observations, prompts & summaries…"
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
              <button class="btn btn-primary" type="submit" disabled={searching}>
                {searching ? 'Searching…' : 'Search'}
              </button>
            </form>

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
                    <div>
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
              <h3 class="card-title">Layer 2 &amp; 3 — Timeline &amp; Full Record (`mem_fetch`)</h3>
            </div>
            {fetchedObs.length === 0 &&
            fetchedPrompts.length === 0 &&
            fetchedSummaries.length === 0 ? (
              <div class="empty-state">
                Click any Layer-1 index entry on the left to inspect its chronological timeline and
                full record.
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
                      <div style="font-size:12px;color:var(--text-muted);margin-bottom:6px">
                        {o.subtitle}
                      </div>
                    )}
                    {o.narrative && <p class="msg-body">{o.narrative}</p>}
                    {parseJsonArray(o.facts).length > 0 && (
                      <ul style="margin:8px 0 0 16px;padding:0;font-size:12.5px">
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
                      <span style="font-weight:700">5-Part Session Summary #{s.id}</span>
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
                    <div style="font-size:11.5px;font-weight:700;color:var(--text-muted);text-transform:uppercase;margin-bottom:6px">
                      Chronological Neighborhood (`mem_timeline`)
                    </div>
                    <div class="task-list">
                      {timeline.map((t) => (
                        <div class="msg-item" key={`tl-${t.kind}-${t.id}`} style="padding:7px 10px">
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

      {/* 2. Sessions Table */}
      {subTab === 'sessions' && (
        <section class="card">
          <div class="card-header">
            <h3 class="card-title">Captured Sessions (`sessions`)</h3>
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
                          class={`badge ${s.status === 'completed' ? 'badge-green' : 'badge-accent'}`}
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
            <h3 class="card-title">
              User Prompts (`user_prompts`)
              {selectedSessionFilter && (
                <button
                  class="btn btn-sm"
                  type="button"
                  onClick={() => setSelectedSessionFilter('')}
                >
                  Clear filter: {selectedSessionFilter} ✕
                </button>
              )}
            </h3>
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
            <h3 class="card-title">Structured Tool Observations (`observations`)</h3>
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
                    {parseJsonArray(o.files_read).map((f) => (
                      <span class="badge" key={`r-${f}`}>
                        read: {f}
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
            <h3 class="card-title">5-Part Session Summaries (`session_summaries`)</h3>
          </div>
          {summaries.length === 0 ? (
            <div class="empty-state">
              No 5-part session summaries yet — synthesized automatically on `Stop` / `SessionEnd`
              by your BYOM worker.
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

      {/* 6. BYOM Provider Settings */}
      {subTab === 'byom' && (
        <section class="card">
          <div class="card-header">
            <div>
              <h3 class="card-title">BYOM Memory Summarizer Settings</h3>
              <p class="card-subtitle">
                Configure the backend LLM consuming `SKEIN_MEM_INGEST`. Zero coding-agent quota is
                spent when using Ollama, LM Studio, external APIs, or Deterministic mode.
              </p>
            </div>
          </div>

          <form onSubmit={saveByomConfig} style="display:flex;flex-direction:column;gap:14px">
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
                  Recommended Ollama models (`"think": false` + strict JSON schema enabled
                  automatically):
                </div>
                <div class="pill-row" style="margin-bottom:0">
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

            <div class="form-grid">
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
              <div class="field" style="justify-content:flex-end">
                <label style="display:flex;align-items:center;gap:8px;cursor:pointer;color:var(--text)">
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
                  Enable semantic vector search (`sqlite-vec` + `nomic-embed-text`)
                </label>
              </div>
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

            <div style="display:flex;justify-content:flex-end">
              <button class="btn btn-primary" type="submit" disabled={savingConfig}>
                {savingConfig ? 'Saving BYOM config…' : 'Save BYOM Provider Settings'}
              </button>
            </div>
          </form>
        </section>
      )}
    </div>
  );
}
