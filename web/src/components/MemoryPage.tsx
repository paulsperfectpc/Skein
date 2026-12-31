import { useEffect, useState } from 'preact/hooks';
import { api } from '../api';
import { isHost } from '../guest';
import type {
  MemorySearchResult,
  MemorySession,
  Observation,
  SessionSummary,
  UserPrompt,
} from '../types';
import { agentName } from '../chat';
import { formatEpoch, parseJsonArray } from '../utils';

interface MemoryPageProps {
  project: string;
  onGoSettingsMemory: () => void;
  onNotify: (msg: string, kind?: 'ok' | 'error' | 'info') => void;
}

type MemorySubTab = 'recall' | 'sessions' | 'prompts' | 'observations' | 'summaries';

export function MemoryPage({
  project,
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
  const [problem, setProblem] = useState('');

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

  useEffect(() => {
    if (isHost()) api.getMemoryConfig().then((cfg) => setProblem(cfg.problem || ''), () => {});
  }, []);

  async function runSearch(e?: Event) {
    if (e) e.preventDefault();
    setSearching(true);
    try {
      const res = await api.searchMemory(project, query.trim(), obsType, 40);
      setSearchResults(res.results || []);
      setSubTab('recall');
    } catch (err) {
      onNotify(err instanceof Error ? err.message : 'Could not search the memory', 'error');
    } finally {
      setSearching(false);
    }
  }

  async function inspectItem(item: MemorySearchResult) {
    try {
      const [tlRes, fetchRes] = await Promise.allSettled([
        item.kind === 'observation' ? api.memoryTimeline(project, item.id, 5, 5) : { items: [], timeline: [] },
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
      onNotify(err instanceof Error ? err.message : 'Could not open this entry', 'error');
    }
  }

  const opened = fetchedObs.length + fetchedPrompts.length + fetchedSummaries.length > 0;
  return (
    <div class="page-wrap">
      <form class="page-header" onSubmit={runSearch}>
        <input
          class="input"
          type="search"
          style="flex:1;min-width:200px"
          aria-label="Search the memory"
          placeholder="What do the agents remember about…"
          value={query}
          onInput={(e) => setQuery((e.target as HTMLInputElement).value)}
        />
        <select
          class="select"
          aria-label="Kind"
          value={obsType}
          onChange={(e) => setObsType((e.target as HTMLSelectElement).value)}
        >
          <option value="">Every kind</option>
          <option value="bugfix">Bug fixes</option>
          <option value="feature">Features</option>
          <option value="refactor">Refactors</option>
          <option value="discovery">Discoveries</option>
          <option value="decision">Decisions</option>
          <option value="change">Changes</option>
          <option value="summary">Sessions</option>
          <option value="prompt">Prompts</option>
        </select>
        <button type="submit" class="btn btn-primary" disabled={searching}>
          {searching ? 'Searching…' : 'Search'}
        </button>
      </form>

      <div class="pill-row">
        {(
          [
            ['recall', 'Results'],
            ['sessions', 'Sessions'],
            ['prompts', 'Prompts'],
            ['observations', 'Notes'],
            ['summaries', 'Summaries'],
          ] as const
        ).map(([id, label]) => (
          <button
            key={id}
            type="button"
            class={`filter-pill ${subTab === id ? 'active' : ''}`}
            aria-pressed={subTab === id}
            onClick={() => setSubTab(id)}
          >
            {label}
          </button>
        ))}
        <span class="glance-gap" />
        <button type="button" class="btn btn-ghost btn-sm" onClick={() => void loadAll()}>
          Refresh
        </button>
        <button type="button" class="btn btn-ghost btn-sm" hidden={!isHost()} onClick={onGoSettingsMemory}>
          Choose the memory model
        </button>
      </div>

      {problem && (
        <div class="warning-banner" role="status">
          The model did not write the last note, so Skein used its fixed rules. {problem}
        </div>
      )}

      {subTab === 'recall' && (
        <div class={searchResults.length || opened ? 'split' : ''}>
          <section>
            {searchResults.length === 0 && (
              <div class="empty-state">
                {query.trim() ? (
                  'Nothing found. Try fewer words.'
                ) : (
                  <>
                    Nothing saved yet. Agents connected with <code>skein setup</code> record their work by themselves.
                    An app connected by MCP saves the important points, or when you ask it to: "Save what we
                    decided."
                  </>
                )}
              </div>
            )}
            <ul class="rows">
              {searchResults.map((r) => (
                <li key={`${r.kind}-${r.id}`}>
                  <button type="button" class="row row-button" onClick={() => void inspectItem(r)}>
                    <div class="row-main">
                      <span>{r.title}</span>
                      <small>
                        {[r.type || r.kind, r.agent_name && agentName(r.agent_name), formatEpoch(r.created_at_epoch)]
                          .filter(Boolean)
                          .join(', ')}
                      </small>
                    </div>
                  </button>
                </li>
              ))}
            </ul>
          </section>
          <section class="card split-side" aria-live="polite" hidden={!searchResults.length && !opened}>
            {!opened && <div class="empty-state">Choose a result to read all of it.</div>}
            <div class="stack">
              {fetchedObs.map((o) => (
                <Note key={o.id} note={o} />
              ))}
              {fetchedPrompts.map((p) => (
                <Prompt key={p.id} prompt={p} />
              ))}
              {fetchedSummaries.map((x) => (
                <Summary key={x.id} summary={x} />
              ))}
              {timeline.length > 0 && (
                <div>
                  <h3 class="card-title">What happened around it</h3>
                  <ul class="rows">
                    {timeline.map((t) => (
                      <li key={`${t.kind}-${t.id}`} class="row">
                        <div class="row-main">
                          <span>{t.title}</span>
                          <small>{t.type || t.kind}</small>
                        </div>
                      </li>
                    ))}
                  </ul>
                </div>
              )}
            </div>
          </section>
        </div>
      )}

      {subTab === 'sessions' && (
        <>
          {sessions.length === 0 && <div class="empty-state">No sessions saved yet.</div>}
          <ul class="rows">
            {sessions.map((x) => (
              <li key={x.id} class="row">
                <div class="row-main">
                  <span>{x.initial_prompt || 'Started without a prompt'}</span>
                  <small>
                    {agentName(x.agent_runtime)}, {formatEpoch(x.started_at_epoch)}, {x.prompt_counter}{' '}
                    {x.prompt_counter === 1 ? 'prompt' : 'prompts'}
                    {x.status === 'active' && ', not finished'}
                  </small>
                </div>
                <button
                  type="button"
                  class="btn btn-sm btn-ghost"
                  onClick={() => {
                    setSelectedSessionFilter(x.content_session_id);
                    setSubTab('prompts');
                  }}
                >
                  Show prompts
                </button>
              </li>
            ))}
          </ul>
        </>
      )}

      {subTab === 'prompts' && (
        <div class="stack">
          {selectedSessionFilter && (
            <div class="pill-row">
              <span class="quiet">Only one session is shown.</span>
              <button type="button" class="btn btn-sm" onClick={() => setSelectedSessionFilter('')}>
                Show all
              </button>
            </div>
          )}
          {prompts.length === 0 && <div class="empty-state">No prompts saved yet.</div>}
          {prompts.map((p) => (
            <Prompt key={p.id} prompt={p} />
          ))}
        </div>
      )}

      {subTab === 'observations' && (
        <div class="stack">
          {observations.length === 0 && <div class="empty-state">No notes saved yet.</div>}
          {observations.map((o) => (
            <Note key={o.id} note={o} />
          ))}
        </div>
      )}

      {subTab === 'summaries' && (
        <div class="stack">
          {summaries.length === 0 && (
            <div class="empty-state">No summaries yet. The memory model writes one when a session ends.</div>
          )}
          {summaries.map((x) => (
            <Summary key={x.id} summary={x} />
          ))}
        </div>
      )}
    </div>
  );
}

function Prompt({ prompt: p }: { prompt: UserPrompt }) {
  return (
    <article class="msg-item">
      <p class="msg-body">{p.prompt_text}</p>
      <small class="quiet">{formatEpoch(p.created_at_epoch)}</small>
    </article>
  );
}

function Note({ note: o }: { note: Observation }) {
  const facts = parseJsonArray(o.facts);
  const files = parseJsonArray(o.files_modified);
  const topics = parseJsonArray(o.concepts);
  return (
    <article class="msg-item">
      <h3 class="card-title">{o.title}</h3>
      {o.subtitle && <p class="card-subtitle">{o.subtitle}</p>}
      {o.narrative && <p class="msg-body">{o.narrative}</p>}
      {facts.length > 0 && (
        <ul>
          {facts.map((f, i) => (
            <li key={i}>{f}</li>
          ))}
        </ul>
      )}
      <small class="quiet">
        {o.type}, {agentName(o.agent_name)}, {formatEpoch(o.created_at_epoch)}
        {topics.length > 0 && `. About ${topics.join(', ')}`}
        {files.length > 0 && `. Changed ${files.join(', ')}`}
      </small>
    </article>
  );
}

function Summary({ summary: x }: { summary: SessionSummary }) {
  const parts: Array<[string, string]> = [
    ['Asked for', x.request],
    ['Looked at', x.investigated],
    ['Learned', x.learned],
    ['Finished', x.completed],
    ['Next', x.next_steps],
  ];
  return (
    <article class="msg-item">
      <dl class="facts">
        {parts
          .filter(([, text]) => text)
          .map(([label, text]) => [<dt key={label}>{label}</dt>, <dd key={`${label}-text`}>{text}</dd>])}
      </dl>
      <small class="quiet">{formatEpoch(x.created_at_epoch)}</small>
    </article>
  );
}
