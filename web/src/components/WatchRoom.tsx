import { useEffect, useState } from 'preact/hooks';
import { type ChatMessage, agentName, runtimeOf, stepText } from '../chat';
import type { WatchSnapshot } from '../types';
import { formatBytes, store, delayText } from '../utils';
import { GatePage } from './Gate';
import { Bubble } from './HomePage';
import { Icon, Strand } from './ui';

/** Viewers are behind anyway, so asking more often would only cost the Hub. */
const EVERY_MS = 10_000;
/** The link is off, or the Hub sleeps. */
const LATER_MS = 60_000;

const toChat = (m: WatchSnapshot['messages'][number]): ChatMessage => {
  const person = m.sender_type === 'human' || m.sender_type === 'guest';
  return {
    key: String(m.id),
    mine: false,
    person,
    sender: person ? m.sender || 'Somebody' : agentName(m.sender),
    runtime: runtimeOf(m.sender),
    line: false,
    to: [],
    text: m.text,
    wakeId: '',
    cutHandle: '',
    files: [],
    at: Date.parse(m.created_at) || 0,
    madeWith: '', // viewers see the words, not how they were made
  };
};

/** The page behind the link for viewers of a stream. It reads one address and nothing else of the Hub. */
export function WatchRoom() {
  // It stays in the address bar, so the page can be loaded again. A browser does not send this part to anyone.
  const token = window.location.hash.slice(1);
  const [seen, setSeen] = useState<WatchSnapshot | null>(null);
  const [trouble, setTrouble] = useState<'' | 'off' | 'away'>('');

  useEffect(() => {
    const reload = () => window.location.reload();
    window.addEventListener('hashchange', reload);
    if (!token) return () => window.removeEventListener('hashchange', reload);

    let timer = 0;
    let busy = false;
    let opened = false;
    // What this page has already. With nothing new the Hub answers 304 and sends nothing again.
    let have = '';
    async function look() {
      // Opened in the background, it still loads once.
      if (busy || (opened && document.hidden)) return;
      busy = opened = true;
      window.clearTimeout(timer);
      let wait = EVERY_MS;
      try {
        // Without cookies: the owner of the Hub sees here what everybody sees.
        const headers: Record<string, string> = { 'X-Skein-Watch': token, ...(have ? { 'If-None-Match': have } : {}) };
        const res = await fetch('/api/v1/watch/snapshot', { headers, credentials: 'omit', cache: 'no-store' });
        const same = res.status === 304;
        if (res.ok) {
          have = res.headers.get('ETag') || '';
          setSeen(await res.json());
        } else if (!same) wait = LATER_MS;
        if (res.status === 401) setSeen(null);
        setTrouble(res.ok || same ? '' : res.status === 401 ? 'off' : 'away');
      } catch {
        setTrouble('away');
      }
      busy = false;
      // Not all at the same moment.
      timer = window.setTimeout(look, wait + Math.random() * 2000);
    }
    void look();
    document.addEventListener('visibilitychange', look);
    return () => {
      window.clearTimeout(timer);
      busy = true;
      document.removeEventListener('visibilitychange', look);
      window.removeEventListener('hashchange', reload);
    };
  }, [token]);

  useEffect(() => {
    document.title = seen ? `${seen.project_name}, live on Skein` : 'Skein';
  }, [seen?.project_name]);

  if (!seen) {
    const [title, text] = !token
      ? ['This link is not complete', 'Ask the streamer for the whole link. It ends with a long code.']
      : trouble === 'off'
        ? [
            'This stream link is off',
            'The streamer turned it off or made a new one. If it is turned on again, this page goes on by itself.',
          ]
        : trouble
          ? ['Nothing is running right now', 'This Skein sleeps or cannot be reached. This page keeps trying.']
          : ['Opening the stream…', 'This takes a moment.'];
    return (
      <GatePage>
        <section class="card watch-note" role="status">
          <h1 class="card-title">{title}</h1>
          <p class="card-subtitle">{text}</p>
        </section>
      </GatePage>
    );
  }

  const chat = seen.messages.map(toChat);
  // The same program on two computers is one agent here, because viewers do not get the names of computers.
  const byName = new Map<string, WatchSnapshot['agents']>();
  for (const a of seen.agents) {
    const name = agentName(a.display_name || a.runtime);
    byName.set(name, [...(byName.get(name) ?? []), a]);
  }
  const agents = [...byName];
  const behind = seen.delay_secs ? `${delayText(seen.delay_secs)} behind` : 'Live';

  return (
    <div class="watch">
      <header class="watch-head">
        <div>
          <h1>{seen.project_name}</h1>
          <p class="quiet" role="status">
            {trouble ? 'Skein does not answer right now. This page keeps trying.' : behind}
          </p>
        </div>
        <a class="btn btn-sm btn-ghost" href="https://skein.chat/" target="_blank" rel="noopener noreferrer">
          What is Skein?
        </a>
        <button
          type="button"
          class="icon-btn"
          aria-label="Switch between light and dark"
          onClick={() => {
            const root = document.documentElement;
            root.dataset.theme = root.dataset.theme === 'light' ? 'dark' : 'light';
            store('skein_theme', root.dataset.theme);
          }}
        >
          <Icon name="moon" />
        </button>
      </header>

      <aside class="watch-side" aria-label="Agents and their work">
        <ul class="watch-agents">
          {!agents.length && <li class="quiet">No agents yet</li>}
          {agents.map(([name, same]) => {
            const working = same.some((a) => a.working);
            return (
              <li key={name} class={working ? 'working' : ''}>
                <Strand runtime={runtimeOf(same[0].runtime)} reach={working ? 'awake' : 'wakes'} />
                {name}
                <span class="quiet">{working ? 'working' : 'idle'}</span>
              </li>
            );
          })}
        </ul>
        {seen.activity?.map((a) => (
          <section key={a.wake_id} class="watch-work">
            <h2>What {agentName(a.agent)} did</h2>
            <div class="work-steps">
              <ol>
                {a.steps.map((s) => {
                  const { does, what } = stepText(s);
                  return (
                    <li key={s.n} class={`work-${s.kind}`}>
                      {does} {what && <code>{what}</code>}
                    </li>
                  );
                })}
              </ol>
            </div>
          </section>
        ))}
        {!!seen.files?.length && (
          <section>
            <h2>Shared files</h2>
            <ul class="watch-files">
              {seen.files.map((f, i) => (
                <li key={i}>
                  {f.filename} <span class="quiet">{formatBytes(f.raw_bytes)}</span>
                </li>
              ))}
            </ul>
          </section>
        )}
      </aside>

      <main class="chat-scroll">
        <div class="chat">
          {chat.length ? (
            <div class="chat-log">
              {chat.map((m, i) => (
                <Bubble key={m.key} project="" message={m} before={chat[i - 1]} files={[]} onOpenFile={() => {}} />
              ))}
            </div>
          ) : (
            <div class="chat-empty">
              <h2>Nothing to see yet</h2>
              <p>
                {seen.delay_secs
                  ? `Messages show up here ${delayText(seen.delay_secs)} after they are written.`
                  : 'Messages show up here as soon as they are written.'}
              </p>
            </div>
          )}
        </div>
      </main>
    </div>
  );
}
