import { useEffect, useRef, useState } from 'preact/hooks';
import { api } from '../api';
import { whoWrote } from '../chat';
import { isHost } from '../guest';
import type { ClutterNote, MemoryDelete, MemorySearchResult, MemorySession, Observation, OpenSession, UserPrompt, Wrote } from '../types';
import { parseJsonArray } from '../utils';
import { ConfirmButton } from './ui';

interface MemoryPageProps {
  project: string;
  onGoSettingsMemory: () => void;
  onNotify: (msg: string, kind?: 'ok' | 'error' | 'info') => void;
}

const KINDS: Record<string, string> = {
  bugfix: 'Bug fix',
  feature: 'Feature',
  refactor: 'Refactor',
  discovery: 'Discovery',
  decision: 'Decision',
  change: 'Change',
  summary: 'Session',
  prompt: 'Prompt',
};
const HOW: Record<string, string> = {
  recorded: 'Recorded while the agent worked',
  saved: 'Saved by the agent itself',
  imported: 'Imported',
};
const EVERYONE: Wrote = { agent: '', computer: '', person: '' };

const day = (epoch: number) => new Date(epoch * 1000).toDateString();
/** Date and time, or only the time for something on the same day as `since`. */
function when(epoch: number, since?: number): string {
  const sameDay = since !== undefined && day(epoch) === day(since);
  return new Date(epoch * 1000).toLocaleString([], sameDay ? { timeStyle: 'short' } : { dateStyle: 'medium', timeStyle: 'short' });
}
const count = (n: number, one: string) => `${n} ${n === 1 ? one : `${one}s`}`;
const said = (err: unknown, fallback: string) => (err instanceof Error ? err.message : fallback);

export function MemoryPage({ project, onGoSettingsMemory, onNotify }: MemoryPageProps) {
  const [typed, setTyped] = useState('');
  const [asked, setAsked] = useState('');
  const [kind, setKind] = useState('');
  const [wrote, setWrote] = useState<Wrote>(EVERYONE);
  const [limit, setLimit] = useState(30);
  const [sessions, setSessions] = useState<MemorySession[]>([]);
  const [choices, setChoices] = useState<{ agents: string[]; computers: string[]; people: string[] }>();
  const [results, setResults] = useState<MemorySearchResult[]>([]);
  const [open, setOpen] = useState<OpenSession | null>(null);
  const [entry, setEntry] = useState('');
  const [clutter, setClutter] = useState<{ notes: ClutterNote[]; total: number }>({ notes: [], total: 0 });
  const [cleaning, setCleaning] = useState(false);
  const [problem, setProblem] = useState('');
  const [loaded, setLoaded] = useState(false);
  const [round, setRound] = useState(0);
  const side = useRef<HTMLElement>(null);
  const searching = Boolean(asked || kind);

  useEffect(() => {
    let current = true;
    const list = api.listSessions(project, wrote, limit).then((r) => {
      if (!current) return;
      setSessions(r.sessions);
      setChoices(r.choices);
    });
    const found = searching
      ? api.searchMemory(project, asked, kind, wrote, 60).then((r) => current && setResults(r.results))
      : Promise.resolve();
    Promise.all([list, found])
      .catch((err) => current && onNotify(said(err, 'Could not read the memory'), 'error'))
      .finally(() => current && setLoaded(true));
    return () => {
      current = false;
    };
  }, [project, asked, kind, wrote, limit, round]);

  useEffect(() => {
    let current = true;
    api.memoryClutter(project).then((r) => current && setClutter(r), () => {});
    return () => {
      current = false;
    };
  }, [project, round]);

  useEffect(() => {
    if (isHost()) api.getMemoryConfig().then((cfg) => setProblem(cfg.problem || ''), () => {});
  }, []);

  useEffect(() => {
    if (!open && !cleaning) return;
    const target = entry && side.current?.querySelector(`[data-entry="${entry}"]`);
    (target || side.current)?.scrollIntoView({ block: 'nearest' });
  }, [open, entry, cleaning]);

  async function openSession(id: string, at = '') {
    try {
      const session = await api.readSession(project, id);
      setCleaning(false);
      setOpen(session);
      setEntry(at);
    } catch (err) {
      onNotify(said(err, 'Could not open this session'), 'error');
    }
  }

  async function remove(what: MemoryDelete, done: string) {
    try {
      await api.deleteMemory(project, what);
      onNotify(done, 'ok');
      // A session with nothing left in it is gone too.
      setOpen(open && !what.session_ids ? await api.readSession(project, open.session.content_session_id).catch(() => null) : null);
      setCleaning(false);
      setRound((n) => n + 1);
    } catch (err) {
      onNotify(said(err, 'Could not delete it'), 'error');
    }
  }

  const filters: Array<[keyof Wrote, string, string[]]> = [
    ['agent', 'Every agent', choices?.agents ?? []],
    ['computer', 'Every computer', choices?.computers ?? []],
    ['person', 'Everyone', choices?.people ?? []],
  ];
  const filtered = Object.values(wrote).some(Boolean);
  const empty = loaded && (searching ? results.length === 0 : sessions.length === 0);

  return (
    <div class="page-wrap">
      <form
        class="page-header"
        onSubmit={(e) => {
          e.preventDefault();
          setAsked(typed.trim());
        }}
      >
        <input
          class="input"
          type="search"
          style="flex:1;min-width:200px"
          aria-label="Search the memory"
          placeholder="What do the agents remember about…"
          value={typed}
          onInput={(e) => {
            const text = e.currentTarget.value;
            setTyped(text);
            if (!text) setAsked('');
          }}
        />
        <button type="submit" class="btn btn-primary">
          Search
        </button>
      </form>

      <div class="pill-row">
        <select class="select" aria-label="Kind" value={kind} onChange={(e) => setKind(e.currentTarget.value)}>
          <option value="">Every kind</option>
          {Object.entries(KINDS).map(([id, label]) => (
            <option key={id} value={id}>
              {label}
            </option>
          ))}
        </select>
        {filters.map(
          ([field, all, names]) =>
            (names.length > 1 || wrote[field]) && (
              <select
                key={field}
                class="select"
                aria-label={all}
                value={wrote[field]}
                onChange={(e) => setWrote({ ...wrote, [field]: e.currentTarget.value })}
              >
                <option value="">{all}</option>
                {names.map((name) => (
                  <option key={name} value={name}>
                    {name}
                  </option>
                ))}
              </select>
            )
        )}
        <span class="glance-gap" />
        {clutter.total > 0 && (
          <button
            type="button"
            class="btn btn-ghost btn-sm"
            onClick={() => {
              setOpen(null);
              setCleaning(true);
            }}
          >
            Clean up {count(clutter.total, 'note')}
          </button>
        )}
        <button type="button" class="btn btn-ghost btn-sm" onClick={() => setRound((n) => n + 1)}>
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

      {empty && !searching && !filtered && (
        <div class="empty-state">
          Nothing saved yet. Agents on a computer you connected record their work by themselves. An app that you connected
          with settings or a link saves the important points, or when you ask it to: "Save what we decided."
        </div>
      )}
      {empty && (searching || filtered) && (
        <div class="empty-state">
          <p>Nothing found. {asked ? 'Try fewer words, or look at everything.' : 'Look at everything instead.'}</p>
          <button
            type="button"
            class="btn btn-sm"
            onClick={() => {
              setTyped('');
              setAsked('');
              setKind('');
              setWrote(EVERYONE);
            }}
          >
            Show everything
          </button>
        </div>
      )}

      {(!empty || open || cleaning) && (
        <div class="split">
          <section aria-label={searching ? 'Results' : 'Sessions'}>
            <ul class="rows">
              {searching
                ? results.map((r) => (
                    <Line
                      key={`${r.kind}-${r.id}`}
                      title={r.title}
                      about={[KINDS[r.type || ''] || KINDS[r.kind], whoWrote(r.from, r.agent_name), when(r.created_at_epoch)]}
                      active={entry === `${r.kind}-${r.id}`}
                      onOpen={() => void openSession(r.session_id, `${r.kind}-${r.id}`)}
                    />
                  ))
                : sessions.map((s) => (
                    <Line
                      key={s.id}
                      title={s.title || 'Without a name'}
                      about={[
                        whoWrote(s.from, s.agent_name),
                        when(s.started_at_epoch),
                        [s.prompts > 0 && count(s.prompts, 'prompt'), s.notes > 0 && count(s.notes, 'note')].filter(Boolean).join(', '),
                      ]}
                      active={open?.session.id === s.id}
                      onOpen={() => void openSession(s.content_session_id)}
                    />
                  ))}
            </ul>
            {!searching && sessions.length === limit && limit < 200 && (
              <button type="button" class="btn btn-sm btn-ghost" onClick={() => setLimit(limit + 60)}>
                Show more
              </button>
            )}
          </section>
          <section class="card split-side memory-side" aria-live="polite" ref={side}>
            {cleaning ? (
              <CleanUp clutter={clutter} onDelete={(ids) => void remove({ observation_ids: ids }, `Deleted ${count(ids.length, 'note')}`)} />
            ) : open ? (
              <Session key={open.session.id} open={open} entry={entry} onDelete={(what, done) => void remove(what, done)} />
            ) : (
              <div class="empty-state">Choose {searching ? 'a result' : 'a session'} to read all of it.</div>
            )}
          </section>
        </div>
      )}
    </div>
  );
}

function Line({ title, about, active, onOpen }: { title: string; about: Array<string | false>; active: boolean; onOpen: () => void }) {
  return (
    <li>
      <button type="button" class="row row-button" aria-current={active} onClick={onOpen}>
        <div class="row-main">
          <span class="memory-title">{title}</span>
          <small>{about.filter(Boolean).join('. ')}</small>
        </div>
      </button>
    </li>
  );
}

/** One session: what it came to, and under it every prompt and note in the order they happened. */
function Session({ open, entry, onDelete }: { open: OpenSession; entry: string; onDelete: (what: MemoryDelete, done: string) => void }) {
  const { session: s, summary } = open;
  const may = s.may_delete;
  const steps = [
    ...open.prompts.map((p) => ({ at: p.created_at_epoch, id: `prompt-${p.id}`, prompt: p, note: undefined })),
    ...open.notes.map((n) => ({ at: n.created_at_epoch, id: `observation-${n.id}`, prompt: undefined, note: n })),
  ].sort((a, b) => a.at - b.at);
  const parts: Array<[string, string]> = summary
    ? [
        // The prompts below say it in the person's own words.
        ['Asked for', open.prompts.length ? '' : summary.request],
        ['Looked at', summary.investigated],
        ['Learned', summary.learned],
        ['Finished', summary.completed],
        ['Next', summary.next_steps],
      ]
    : [];
  return (
    <div class="stack">
      <header>
        <h2 class="card-title memory-title">{s.title || 'Without a name'}</h2>
        <p class="card-subtitle">
          {whoWrote(s.from, s.agent_name)}
        </p>
        <div class="memory-foot">
          <small class="quiet">
            {when(s.started_at_epoch)}. {HOW[s.from?.how ?? '']}
          </small>
          {may && (
            <ConfirmButton
              label="Delete session"
              ask="Delete it with everything in it?"
              onConfirm={() => onDelete({ session_ids: [s.content_session_id] }, 'Deleted the session')}
            />
          )}
        </div>
      </header>
      {parts.some(([, text]) => text) && (
        <dl class="facts" data-entry={`summary-${summary?.id}`}>
          {parts
            .filter(([, text]) => text)
            .map(([label, text]) => [<dt key={label}>{label}</dt>, <dd key={`${label}-text`}>{text}</dd>])}
        </dl>
      )}
      <ul class="rows">
        {steps.map((step) => (
          <li key={step.id} data-entry={step.id}>
            {step.prompt ? (
              <Prompt prompt={step.prompt} session={s} onDelete={may ? onDelete : undefined} />
            ) : (
              <Note note={step.note!} session={s} unfolded={entry === step.id || open.notes.length < 4} onDelete={may ? onDelete : undefined} />
            )}
          </li>
        ))}
      </ul>
    </div>
  );
}

type OnDelete = ((what: MemoryDelete, done: string) => void) | undefined;

function Prompt({ prompt: p, session: s, onDelete }: { prompt: UserPrompt; session: MemorySession; onDelete: OnDelete }) {
  return (
    <div class="memory-step">
      <p class="msg-body">{p.prompt_text}</p>
      <div class="memory-foot">
        <small class="quiet">
          {s.from?.person ? `${s.from.person} asked` : 'Prompt'}, {when(p.created_at_epoch, s.started_at_epoch)}
        </small>
        {onDelete && (
          <ConfirmButton
            label="Delete"
            ask="Delete it? The summary may still mention it."
            onConfirm={() => onDelete({ prompt_ids: [p.id] }, 'Deleted the prompt')}
          />
        )}
      </div>
    </div>
  );
}

function Note({ note: n, session: s, unfolded, onDelete }: { note: Observation; session: MemorySession; unfolded: boolean; onDelete: OnDelete }) {
  const facts = parseJsonArray(n.facts);
  const files = [...new Set([...parseJsonArray(n.files_modified), ...parseJsonArray(n.files_read)])];
  const topics = parseJsonArray(n.concepts);
  return (
    <details class="memory-step" open={unfolded}>
      <summary>
        {n.title}
        <small class="quiet">
          {KINDS[n.type] || n.type}, {when(n.created_at_epoch, s.started_at_epoch)}
        </small>
      </summary>
      {n.subtitle && !n.subtitle.startsWith('tool=') && <p class="card-subtitle">{n.subtitle}</p>}
      {n.narrative && <p class="msg-body">{n.narrative}</p>}
      {facts.length > 0 && (
        <ul class="plain-list">
          {facts.map((f, i) => (
            <li key={i}>{f}</li>
          ))}
        </ul>
      )}
      <div class="memory-foot">
        <small class="quiet">
          {[files.length > 0 && `Files: ${files.join(', ')}`, topics.length > 0 && `About ${topics.join(', ')}`].filter(Boolean).join('. ')}
        </small>
        {onDelete && (
          <ConfirmButton label="Delete" ask="Delete for good?" onConfirm={() => onDelete({ observation_ids: [n.id] }, 'Deleted the note')} />
        )}
      </div>
    </details>
  );
}

/** What older versions noted without need. Everything is ticked, and nothing goes before the person says so. */
function CleanUp({ clutter, onDelete }: { clutter: { notes: ClutterNote[]; total: number }; onDelete: (ids: number[]) => void }) {
  const [keep, setKeep] = useState<Set<number>>(new Set());
  const ids = clutter.notes.map((n) => n.id).filter((id) => !keep.has(id));
  return (
    <div class="stack">
      <header>
        <h2 class="card-title">Clean up</h2>
        <p class="card-subtitle">
          These notes only say that a tool was used. Skein does not write such notes any more. Untick what you want to keep.
          {clutter.total > clutter.notes.length && ` These are the newest ${clutter.notes.length} of ${clutter.total}.`}
        </p>
      </header>
      <div class="row-actions">
        <ConfirmButton
          label={`Delete ${count(ids.length, 'note')}`}
          ask="Delete for good?"
          disabled={ids.length === 0}
          onConfirm={() => onDelete(ids)}
        />
      </div>
      <ul class="rows">
        {clutter.notes.map((n) => (
          <li key={n.id}>
            <label class="row">
              <input
                type="checkbox"
                checked={!keep.has(n.id)}
                onChange={(e) => {
                  const next = new Set(keep);
                  if (e.currentTarget.checked) next.delete(n.id);
                  else next.add(n.id);
                  setKeep(next);
                }}
              />
              <div class="row-main">
                <span>{n.title}</span>
                <small>{[whoWrote(n.from), when(n.created_at_epoch)].filter(Boolean).join('. ')}</small>
              </div>
            </label>
          </li>
        ))}
      </ul>
    </div>
  );
}
