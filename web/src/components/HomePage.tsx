import type { ComponentChildren } from 'preact';
import { useEffect, useMemo, useRef, useState } from 'preact/hooks';
import { api, type LiveTransportState } from '../api';
import { addedBy, type Agent, type ChatMessage, type Reach, sendHint, wakeLines } from '../chat';
import { can, guest } from '../guest';
import type { GitOverview, ScratchObject, Task, TaskStatus, WakeRequest, WorkStep, Approval, LendAnswer, LendAsk, Lent } from '../types';
import { displayHandle, formatTimeAgo, renderMarkdownSafe } from '../utils';
import { LendCards } from './Lending';
import { ShowWork } from './ShowWork';
import { TasksPanel } from './TasksPanel';
import { Icon, Strand, useDismiss } from './ui';

export interface OutgoingMessage {
  text: string;
  files: string[];
  /** Empty means everyone. */
  to: Agent[];
}

interface HomePageProps {
  project: string;
  projectName: string;
  sprint: string;
  agents: Agent[];
  chat: ChatMessage[];
  wakes: WakeRequest[];
  /** Steps of agents at work, by wake. */
  work: Map<string, WorkStep[]>;
  tasks: Task[];
  git: GitOverview | null;
  files: ScratchObject[];
  loaded: boolean;
  transport: LiveTransportState;
  onSelectSprint: (sprint: string) => void;
  onSend: (msg: OutgoingMessage) => Promise<boolean>;
  onAgent: (agent: Agent, action: 'fresh' | 'stop') => Promise<void>;
  /** Whether messages may start these agents. Each one counts as decided afterwards. */
  onSwitch: (choice: { agent: Agent; on: boolean }[]) => Promise<void>;
  /** Agents that ask whether they may use a tool. */
  approvals: Approval[];
  onApproval: (asked: Approval, allow: boolean) => Promise<void>;
  /** Other people who want an agent of this person to work. */
  lendAsks: LendAsk[];
  /** Who may give their agents work for the session. */
  lent: Lent[];
  onLending: (ask: LendAsk, answer: LendAnswer) => Promise<void>;
  onUpload: (files: File[]) => Promise<string[]>;
  onOpenFile: (handle: string) => void;
  onOpenConnect: () => void;
  onGoGit: () => void;
  onSetTask: (task: Task, next: TaskStatus) => Promise<void>;
  onCreateTask: (payload: { id: string; title: string; owner: string; branch: string; note: string }) => Promise<void>;
}

const PAGE = 150;
const REACH_LONG: Record<Reach, string> = {
  awake: 'Awake',
  wakes: 'Asleep, wakes when you send',
  waits: 'Not running, reads it at its next start',
};

const reachText = (a: Agent) =>
  a.off
    ? a.mine
      ? 'Turned off. Messages do not start it until you turn it on'
      : 'Turned off. Only the owner of its computer can let messages start it'
    : a.activity === 'needs_ok'
    ? a.mine
      ? 'Waits for your OK. Answer in the chat, or in its own window'
      : 'Waits for an OK from its person'
    : a.activity === 'working'
    ? 'Working right now'
    : a.activity === 'idle'
    ? a.listening
      ? 'Idle and listening, reads your message within seconds'
      : 'Idle. Its program is open and it is not working'
    : a.viaLink && !a.listening
    ? 'Not listening. Say "watch the board" to it in its app. Until then it reads your message the next time you talk to it there'
    : a.listening
    ? 'Listening, reads your message within seconds'
    : a.connectAgain && a.reach === 'waits'
    ? 'Cannot start. Connect its computer again in Settings, Computers'
    : a.reach === 'wakes' && !can('can_wake_runners')
      ? 'Asleep, reads it at its next start'
      : a.reach === 'wakes' && a.beforeStart
      ? a.beforeStart === 'ask'
        ? 'Asleep. Its owner says yes before your message starts it'
        : 'Asleep, reads it at its next start. Its owner lets nobody else start it'
      : REACH_LONG[a.reach];

/** Skein cannot see whether a program without a worker is open, only when it last called. */
function reachShort(a: Agent): string {
  if (a.off) return 'off';
  if (a.activity === 'needs_ok') return a.mine ? 'needs your OK' : 'needs an OK';
  if (a.activity === 'working') return 'working';
  if (a.activity === 'idle') return a.listening ? 'idle, listening' : 'idle';
  if (a.listening) return 'listening';
  if (a.viaLink) return 'not listening';
  if (a.reach === 'waits' && a.connectAgain) return 'connect again';
  if (a.reach === 'waits') return a.lastSeen ? `seen ${formatTimeAgo(a.lastSeen)}` : 'not here yet';
  return a.reach === 'awake' ? 'awake' : 'asleep';
}

const names = (list: Agent[]) =>
  list.map((a) => a.name).join(', ').replace(/, ([^,]*)$/, ' and $1');

const time = (at: number) => new Date(at).toLocaleTimeString([], { hour: 'numeric', minute: '2-digit' });

const until = (at: number) =>
  new Date(at).toDateString() === new Date().toDateString() ? time(at) : `${dayName(at)} at ${time(at)}`;
const dayName = (at: number) => new Date(at).toLocaleDateString([], { weekday: 'long' });

function dayLabel(at: number): string {
  const day = new Date(at).toDateString();
  if (day === new Date().toDateString()) return 'Today';
  if (day === new Date(Date.now() - 86_400_000).toDateString()) return 'Yesterday';
  return new Date(at).toLocaleDateString([], { weekday: 'long', month: 'long', day: 'numeric' });
}

export function HomePage(props: HomePageProps) {
  const { agents, chat, wakes, tasks, git, files, transport } = props;
  const [picked, setPicked] = useState<string[]>(() => {
    // Set once by the last step of the setup, for the first hello.
    const key = `skein_to_${props.project}`;
    const first = sessionStorage.getItem(key);
    sessionStorage.removeItem(key);
    return first ? [first] : [];
  });
  const [search, setSearch] = useState<string | null>(null);
  const [shown, setShown] = useState(PAGE);
  const [tasksOpen, setTasksOpen] = useState(false);
  const [, tick] = useState(0);

  // "Is working" must also disappear when a computer never reports back.
  useEffect(() => {
    const timer = window.setInterval(() => tick((n) => n + 1), 60_000);
    return () => window.clearInterval(timer);
  }, []);

  // Search has to see all of a long message, not only the start that the Hub left in the chat.
  // shortcut: one request per long message, search on the Hub when a project has thousands of them.
  const [whole, setWhole] = useState<Map<string, string> | null>(null);
  const searching = search !== null;
  useEffect(() => {
    if (!searching) return;
    let live = true;
    const handles = chat.map((m) => m.cutHandle).filter(Boolean);
    void Promise.allSettled(handles.map((h) => loadWhole(props.project, h))).then((all) => {
      if (live) setWhole(new Map(all.flatMap((r, i) => (r.status === 'fulfilled' ? [[handles[i], r.value]] : []))));
    });
    return () => {
      live = false;
    };
  }, [searching, chat]);

  const query = (search || '').trim().toLowerCase();
  const found = useMemo(
    () =>
      query
        ? chat.filter((m) =>
            `${m.sender} ${m.to.join(' ')} ${whole?.get(m.cutHandle) ?? m.text}`.toLowerCase().includes(query)
          )
        : chat,
    [chat, query, whole]
  );
  const visible = found.slice(-shown);
  // What waits for the person at this page is a card, and does not hide what the agent does meanwhile.
  const lines = wakeLines(wakes.filter((w) => !props.lendAsks.some((a) => a.id === w.id)), chat, agents);

  // Only agents that belong here or can be reached. Past ones are listed in the project settings.
  // "Mine" also for an OK that this person can give: the Hub decided that when it made the card.
  const active = agents
    .filter((a) => a.configured || a.connectAgain || a.off || a.reach !== 'waits')
    .map((a) => (a.activity === 'needs_ok' && props.approvals.some((asked) => asked.mine && asked.agent_id.toLowerCase() === a.id.toLowerCase()) ? { ...a, mine: true } : a));
  // Agents Skein found on a computer of this person, and nobody chose yet whether messages may start them.
  const toChoose = agents.filter((a) => a.undecided && a.mine && a.runnerId);
  const targets = active.filter((a) => picked.includes(a.id));

  const scroller = useRef<HTMLDivElement>(null);
  const last = chat.length ? chat[chat.length - 1] : undefined;
  // The list is a reversed column, so the browser keeps it at the newest message and 0 is the end.
  useEffect(() => {
    if (last?.mine || query) scroller.current?.scrollTo(0, 0);
  }, [last?.key, query]);

  const branch = git?.connected
    ? git.branches?.find((b) => b.is_current)?.name || git.workstations?.[0]?.current_branch || git.default_branch
    : '';
  const dirty = git?.dirty_summary?.total || 0;
  const done = tasks.filter((t) => t.status === 'done').length;

  return (
    <div class="home">
      <div class="glance">
        {active.map((a) => (
          <AgentButton
            key={a.id}
            agent={a}
            doing={lines.find((l) => (l.agent === a.id || l.agent === a.runtime) && l.doing !== 'failed' && l.doing !== 'waiting')?.doing}
            onWrite={() => {
              setPicked([a.id]);
              document.querySelector<HTMLElement>('.composer textarea')?.focus();
            }}
            lentTo={props.lent.filter((l) => l.agent_id.toLowerCase() === a.id.toLowerCase()).map((l) => l.person)}
            onAct={(action) => props.onAgent(a, action)}
            onSwitch={(on) => props.onSwitch([{ agent: a, on }])}
          />
        ))}
        <button type="button" class="glance-item quiet" onClick={props.onOpenConnect}>
          <Icon name="plus" size={16} />
          {guest() ? 'Connect my agent' : 'Connect an agent'}
        </button>
        <div class="glance-end">
          {can('can_view_git') && branch && (
            <button type="button" class="glance-item" onClick={props.onGoGit}>
              <Icon name="branch" size={16} />
              <span class="clip">{branch}</span>
              {dirty > 0 && (
                <span class="quiet">
                  {dirty} uncommitted {dirty === 1 ? 'file' : 'files'}
                </span>
              )}
            </button>
          )}
          {(can('can_read_board') || can('can_claim_tasks')) && (
            <button type="button" class="glance-item" onClick={() => setTasksOpen(true)}>
              {tasks.length ? `${done} of ${tasks.length} tasks done` : 'Tasks'}
            </button>
          )}
          <button
            type="button"
            class="icon-btn"
            aria-label="Search messages"
            aria-expanded={search !== null}
            onClick={() => setSearch(search === null ? '' : null)}
          >
            <Icon name="search" />
          </button>
        </div>
      </div>

      {toChoose.length > 0 && <ChooseAgents key={toChoose.map((a) => a.id).join()} agents={toChoose} onSave={props.onSwitch} />}

      {search !== null && (
        <div class="chat-search">
          <input
            class="input"
            type="search"
            ref={(el) => {
              if (el && !search) el.focus();
            }}
            aria-label="Search messages"
            placeholder="Search messages"
            value={search}
            onInput={(e) => setSearch((e.target as HTMLInputElement).value)}
            onKeyDown={(e) => e.key === 'Escape' && setSearch(null)}
          />
        </div>
      )}

      <div class="chat-scroll" ref={scroller}>
        <div class="chat">
          {found.length > shown && (
            <button type="button" class="btn btn-ghost chat-more" onClick={() => setShown((n) => n + PAGE)}>
              Show earlier messages
            </button>
          )}

          <div class="chat-log" role="log" aria-label="Messages">
            {visible.map((m, i) => (
              <Bubble
                key={m.key}
                project={props.project}
                message={m}
                before={visible[i - 1]}
                files={files}
                onOpenFile={props.onOpenFile}
              >
                {m.wakeId &&
                  can('can_wake_runners') &&
                  !lines.some((l) => l.id === m.wakeId) &&
                  !visible.slice(i + 1).some((later) => later.wakeId === m.wakeId) && (
                    <ShowWork project={props.project} wakeId={m.wakeId} live={false} news={props.work.get(m.wakeId) || []} />
                  )}
              </Bubble>
            ))}
            {props.loaded && !visible.length && (
              <div class="chat-empty">
                {query ? (
                  <p>{whole ? `No message contains "${search}".` : 'Searching…'}</p>
                ) : !can('can_read_board') ? (
                  <p>You can write here, but your friend has not given you access to the messages.</p>
                ) : active.length && active.every((a) => a.off) ? (
                  <>
                    <h2>No agent is turned on yet</h2>
                    <p>
                      Skein found {names(active)}, and a message starts none of them until the owner of the computer
                      turns it on. You can also open one yourself: it listens either way.
                    </p>
                  </>
                ) : active.length ? (
                  <>
                    <h2>What should {props.projectName} do next?</h2>
                    <p>
                      Write to {names(active.filter((a) => !a.off))}. You do not have to check who is running: whoever
                      is asleep and turned on wakes up.
                    </p>
                  </>
                ) : (
                  <>
                    <h2>No agents work here yet</h2>
                    <p>Connect one and it appears at the top. Then write to it here.</p>
                    <button type="button" class="btn btn-primary" onClick={props.onOpenConnect}>
                      {guest() ? 'Connect my agent' : 'Connect an agent'}
                    </button>
                  </>
                )}
              </div>
            )}
            {!query &&
              props.approvals.map((asked) => <ApprovalCard key={asked.id} asked={asked} onAnswer={props.onApproval} />)}
            {!query && <LendCards asks={props.lendAsks} agents={agents} onAnswer={props.onLending} />}
            {!query &&
              lines.map((l) => (
                <div key={l.id}>
                  <p class={`wake-line ${l.doing === 'failed' ? 'wake-failed' : ''}`} role="status">
                    <span class={l.doing === 'failed' || l.doing === 'waiting' ? '' : 'working'}>
                      <Strand runtime={l.runtime} reach={l.doing === 'failed' || l.doing === 'waiting' ? 'waits' : 'awake'} size={18} />
                    </span>
                    {l.text}
                  </p>
                  {l.doing === 'working' && !l.id.startsWith('doing:') && (
                    <ShowWork project={props.project} wakeId={l.id} live news={props.work.get(l.id) || []} />
                  )}
                </div>
              ))}
          </div>

          {can('can_post_board') && (
            <Composer
              key={props.project}
              project={props.project}
              agents={active}
              targets={targets}
              files={files}
              offline={transport === 'offline'}
              onPick={setPicked}
              onSend={props.onSend}
              onUpload={props.onUpload}
            />
          )}
        </div>
      </div>

      {tasksOpen && (
        <TasksPanel
          sprint={props.sprint}
          tasks={tasks}
          agents={active}
          onClose={() => setTasksOpen(false)}
          onSelectSprint={props.onSelectSprint}
          onSetTask={props.onSetTask}
          onCreateTask={props.onCreateTask}
          onOpenFile={props.onOpenFile}
        />
      )}
    </div>
  );
}

const TOOL_WORDS: Record<string, string> = { Bash: 'run a command', Write: 'write a file', Edit: 'change a file', WebFetch: 'open a web page' };

/** An agent asks whether it may use a tool. Only the person whose computer it runs on gets the buttons. */
function ApprovalCard({ asked, onAnswer }: { asked: Approval; onAnswer: HomePageProps['onApproval'] }) {
  const [busy, setBusy] = useState(false);
  const who = `${asked.agent_name}${asked.computer ? ` on ${asked.computer}` : ''}`;
  const what = TOOL_WORDS[asked.tool] || `use ${asked.tool}`;
  const answer = (allow: boolean) => {
    setBusy(true);
    void onAnswer(asked, allow).finally(() => setBusy(false));
  };
  if (!asked.mine) {
    return (
      <p class="wake-line" role="status">
        {who} wants to {what} and waits for the OK of the person whose computer it runs on.
      </p>
    );
  }
  return (
    <section class="approval" aria-label={`${who} asks for your OK`}>
      <p>
        <strong>{who} wants to {what}</strong>
      </p>
      <pre>
        <code>{asked.detail}</code>
      </pre>
      <p class="quiet">
        {asked.started
          ? `Nobody sees its window, so it waits for you here until ${time(asked.expires_at_epoch * 1000)}. No answer means no.`
          : 'The same question is open in its window. Whoever answers first counts.'}
      </p>
      <div class="approval-actions">
        <button type="button" class="btn btn-primary" disabled={busy} onClick={() => answer(true)}>
          Allow once
        </button>
        <button type="button" class="btn" disabled={busy} onClick={() => answer(false)}>
          Don&apos;t allow
        </button>
      </div>
    </section>
  );
}

/** Asks the owner of a computer once which of the agents found there a message may start. None is ticked. */
function ChooseAgents({ agents, onSave }: { agents: Agent[]; onSave: HomePageProps['onSwitch'] }) {
  const [on, setOn] = useState<string[]>([]);
  const [saving, setSaving] = useState(false);
  return (
    <form
      class="choose-agents"
      onSubmit={(e) => {
        e.preventDefault();
        setSaving(true);
        void onSave(agents.map((agent) => ({ agent, on: on.includes(agent.id) }))).finally(() => setSaving(false));
      }}
    >
      <fieldset class="plain">
        <legend>
          <strong>Choose which agents Skein may start</strong>
          <small>
            Skein found these on your {new Set(agents.map((a) => a.computer)).size > 1 ? 'computers' : 'computer'}. A
            message here starts only the ones you tick, and each start uses your plan with that agent. An agent you
            opened yourself listens either way. You can change this any time under Settings, Computers.
          </small>
        </legend>
        {agents.map((a) => (
          <label key={a.id} class="switch-row">
            <input
              type="checkbox"
              checked={on.includes(a.id)}
              onChange={(e) =>
                setOn((e.target as HTMLInputElement).checked ? [...on, a.id] : on.filter((id) => id !== a.id))
              }
            />
            <span>
              {a.name}
              {!a.name.includes(' on ') && a.computer && <span class="quiet"> on {a.computer}</span>}
            </span>
          </label>
        ))}
      </fieldset>
      <button type="submit" class="btn btn-primary" disabled={saving}>
        {saving ? 'Saving…' : on.length ? 'Save' : 'Start none of them'}
      </button>
    </form>
  );
}

/** An agent and how it is doing. Its menu has everything that is only about this agent. */
function AgentButton({
  agent: a,
  doing,
  lentTo,
  onWrite,
  onAct,
  onSwitch,
}: {
  agent: Agent;
  doing?: string;
  /** The people who may give it work for the session. */
  lentTo: string[];
  onWrite: () => void;
  onAct: (action: 'fresh' | 'stop') => Promise<void>;
  onSwitch: (on: boolean) => Promise<void>;
}) {
  const menu = useRef<HTMLDivElement>(null);
  const talk = a.conversation;
  const running = talk?.running || [];
  /** It is this person's agent, and somebody else uses it or may use it. */
  const forOthers = lentTo.length > 0 || (a.mine && doing === 'working' && talk?.state !== 'working');
  const id = `agent-${a.id}`;
  const act = (run: () => unknown) => () => {
    menu.current?.hidePopover();
    void run();
  };
  return (
    <>
      <button
        type="button"
        class="glance-item"
        popovertarget={id}
        onClick={(e) => {
          // The browser opens the menu above everything else, so it has to be told where the button is.
          const at = e.currentTarget.getBoundingClientRect();
          menu.current!.style.top = `${at.bottom + 6}px`;
          menu.current!.style.left = `${Math.max(12, Math.min(at.left, window.innerWidth - 312))}px`;
        }}
      >
        <Strand runtime={a.runtime} reach={doing ? 'awake' : a.reach} />
        <span>{a.name}</span>
        <span class="quiet">{doing || (!a.activity && talk?.state === 'ready' ? 'ready' : reachShort(a))}</span>
      </button>
      <div id={id} popover="auto" ref={menu} class="menu menu-agent" aria-label={a.name}>
        <p class="menu-note">
          {doing ? `${doing[0].toUpperCase()}${doing.slice(1)}` : !a.activity && talk?.state === 'ready' ? 'Ready, answers right away' : reachText(a)}
          {a.computer && ` (${a.computer})`}.
          {!doing && a.reach !== 'awake' && a.lastSeen > 0 && ` Last worked here ${formatTimeAgo(a.lastSeen)}.`}
          {a.runsWith && ` Runs with ${a.runsWith}.`}
          {a.runsWith && a.mine && !talk && ' To change that, use its own window, in Claude Code with /model.'}
        </p>
        {running.length > 0 && (
          <p class="menu-note">
            Still running: <code>{running.join(', ')}</code>
          </p>
        )}
        {talk && (
          <p class="menu-note">
            {talk.ends_at
              ? `Remembers this conversation until ${until(Date.parse(talk.ends_at))}. Each message extends that.`
              : 'Remembers this conversation until you start fresh.'}
          </p>
        )}
        {lentTo.length > 0 && (
          <p class="menu-note">You let {lentTo.join(' and ')} give it work for this session.</p>
        )}
        {can('can_post_board') && (
          <button type="button" class="menu-item" onClick={act(onWrite)}>
            <span class="menu-label">Write to {a.name}</span>
          </button>
        )}
        {a.mine && a.runnerId && (a.off || a.reach === 'wakes') && (
          <button type="button" class="menu-item" onClick={act(() => onSwitch(!!a.off))}>
            <span class="menu-label">
              {a.off ? 'Turn on' : 'Turn off'}
              <small>{a.off ? 'Messages in this project may start it on your computer' : 'Messages no longer start it. You can still open it yourself'}</small>
            </span>
          </button>
        )}
        {forOthers && (
          <button type="button" class="menu-item" onClick={act(() => onAct('stop'))}>
            <span class="menu-label">
              Stop
              <small>Ends its work for other people too. Their next message asks you again</small>
            </span>
          </button>
        )}
        {talk && can('can_wake_runners') && (
          <>
            {talk.state !== 'saved' && !forOthers && (
              <button type="button" class="menu-item" onClick={act(() => onAct('stop'))}>
                <span class="menu-label">
                  Stop
                  <small>
                    {talk.state === 'working'
                      ? 'Ends what it is doing now. It remembers the conversation'
                      : running.length
                      ? 'Also ends what is still running'
                      : 'Closes the program. It remembers the conversation'}
                  </small>
                </span>
              </button>
            )}
            {talk.state !== 'working' && (
              <button type="button" class="menu-item" onClick={act(() => onAct('fresh'))}>
                <span class="menu-label">
                  Start fresh
                  <small>Your next message starts a new conversation with a short summary</small>
                </span>
              </button>
            )}
          </>
        )}
      </div>
    </>
  );
}

export function Bubble({
  project,
  message: m,
  before,
  files,
  onOpenFile,
  children,
}: {
  project: string;
  message: ChatMessage;
  before?: ChatMessage;
  files: ScratchObject[];
  onOpenFile: (handle: string) => void;
  children?: ComponentChildren;
}) {
  const newDay = !before || dayLabel(before.at) !== dayLabel(m.at);
  const sameSender =
    !newDay &&
    !before.line &&
    before.sender === m.sender &&
    before.person === m.person &&
    before.to.join() === m.to.join() &&
    m.at - before.at < 5 * 60_000;
  if (m.line) {
    return (
      <>
        {newDay && <div class="chat-day">{dayLabel(m.at)}</div>}
        <p class="chat-line">{m.text}</p>
      </>
    );
  }
  return (
    <>
      {newDay && <div class="chat-day">{dayLabel(m.at)}</div>}
      <article class={`chat-item ${m.mine ? 'chat-mine' : ''} ${sameSender ? 'chat-next' : ''}`}>
        {!sameSender && (
          <header class="chat-who">
            {!m.person && <Strand runtime={m.runtime} size={20} />}
            {m.person && !m.mine && (
              <span class="avatar" aria-hidden="true">
                {m.sender.slice(0, 1).toUpperCase()}
              </span>
            )}
            <strong class={m.mine ? 'visually-hidden' : ''}>{m.mine ? 'You' : m.sender}</strong>
            {m.to.length > 0 && <span class="quiet">to {m.to.join(', ')}</span>}
            {m.madeWith && <span class="quiet">{m.madeWith}</span>}
            <time class="quiet" dateTime={new Date(m.at).toISOString()}>
              {time(m.at)}
            </time>
          </header>
        )}
        <div class="chat-text">
          {m.cutHandle ? (
            <CutText project={project} message={m} />
          ) : m.person ? (
            m.text && <p class="chat-plain">{m.text}</p>
          ) : (
            <Markdown text={m.text} />
          )}
          {m.files.length > 0 && (
            <div class="file-chips">
              {m.files.map((h) => {
                const file = files.find((f) => displayHandle(f.handle) === h);
                return (
                  <button key={h} type="button" class="file-chip" title={file && `Added by ${addedBy(file)}`} onClick={() => onOpenFile(h)}>
                    <Icon name="file" size={15} />
                    {file?.filename || 'Shared file'}
                  </button>
                );
              })}
            </div>
          )}
        </div>
        {children}
      </article>
    </>
  );
}

const Markdown = ({ text }: { text: string }) => (
  <div class="md-view" dangerouslySetInnerHTML={{ __html: renderMarkdownSafe(text) }} />
);

/** The Hub shortens long messages. This puts the whole text back where it belongs. */
const wholeTexts = new Map<string, Promise<string>>();

function loadWhole(project: string, handle: string): Promise<string> {
  const key = `${project}/${handle}`;
  const known = wholeTexts.get(key);
  if (known) return known;
  const whole = api.fetchScratchPreview(project, handle);
  wholeTexts.set(key, whole);
  whole.catch(() => wholeTexts.delete(key));
  return whole;
}

function CutText({ project, message: m }: { project: string; message: ChatMessage }) {
  const [text, setText] = useState<string | null>(null);
  const [failed, setFailed] = useState(false);
  useEffect(() => {
    let live = true;
    loadWhole(project, m.cutHandle).then(
      (t) => live && setText(t),
      () => live && setFailed(true)
    );
    return () => {
      live = false;
    };
  }, [project, m.cutHandle]);
  if (text !== null) return m.person ? <p class="chat-plain">{text}</p> : <Markdown text={text} />;
  return (
    <p class="chat-plain">
      {m.text}{' '}
      <span class="quiet">
        {!failed
          ? 'Loading the message…'
          : can('can_use_scratch')
          ? 'The rest of this message is no longer stored on the Hub.'
          : 'The rest of this message is not included in your access.'}
      </span>
    </p>
  );
}

function Composer({
  project,
  agents,
  targets,
  files,
  offline,
  onPick,
  onSend,
  onUpload,
}: {
  project: string;
  agents: Agent[];
  targets: Agent[];
  files: ScratchObject[];
  offline: boolean;
  onPick: (ids: string[]) => void;
  onSend: (msg: OutgoingMessage) => Promise<boolean>;
  onUpload: (files: File[]) => Promise<string[]>;
}) {
  const draftKey = `skein_draft_${project}`;
  const [text, setText] = useState(() => sessionStorage.getItem(draftKey) || '');
  const [attached, setAttached] = useState<string[]>([]);
  const [busy, setBusy] = useState<'' | 'sending' | 'uploading'>('');
  const [menuOpen, setMenuOpen] = useState(false);
  const [dragging, setDragging] = useState(false);
  const input = useRef<HTMLTextAreaElement>(null);
  const menu = useRef<HTMLDivElement>(null);
  useDismiss(menu, menuOpen, () => setMenuOpen(false));

  useEffect(() => {
    if (window.matchMedia('(min-width: 901px)').matches) input.current?.focus();
  }, []);
  useEffect(() => {
    try {
      sessionStorage.setItem(draftKey, text);
    } catch {
      // A draft larger than the browser's storage is only lost when the page closes.
    }
  }, [text]);

  async function attach(list?: FileList | null) {
    const picked = Array.from(list || []);
    if (!picked.length || !can('can_use_scratch')) return;
    setBusy('uploading');
    const handles = await onUpload(picked);
    setAttached((prev) => [...new Set([...prev, ...handles])]);
    setBusy('');
    input.current?.focus();
  }

  async function send(e?: Event) {
    e?.preventDefault();
    if (busy || (!text.trim() && !attached.length)) return;
    setBusy('sending');
    const ok = await onSend({ text: text.trim(), files: attached, to: targets });
    setBusy('');
    if (ok) {
      setText('');
      setAttached([]);
    }
    input.current?.focus();
  }

  const everyone = targets.length === 0;
  return (
    <form
      class={`composer glass ${dragging ? 'dragging' : ''}`}
      onSubmit={send}
      onDragOver={(e) => {
        e.preventDefault();
        setDragging(true);
      }}
      onDragLeave={() => setDragging(false)}
      onDrop={(e) => {
        e.preventDefault();
        setDragging(false);
        void attach(e.dataTransfer?.files);
      }}
    >
      {attached.length > 0 && (
        <div class="file-chips">
          {attached.map((h) => (
            <span class="file-chip" key={h}>
              <Icon name="file" size={15} />
              {files.find((f) => displayHandle(f.handle) === h)?.filename || 'File'}
              <button
                type="button"
                aria-label="Remove from this message"
                onClick={() => setAttached(attached.filter((x) => x !== h))}
              >
                <Icon name="close" size={14} />
              </button>
            </span>
          ))}
        </div>
      )}
      <textarea
        ref={input}
        rows={1}
        aria-label="Message"
        placeholder={everyone ? 'Message everyone' : `Message ${names(targets)}`}
        value={text}
        onInput={(e) => setText((e.target as HTMLTextAreaElement).value)}
        onKeyDown={(e) => {
          // Touch keyboards have no Shift+Enter, so Enter stays a new line there.
          const touch = window.matchMedia('(pointer: coarse)').matches;
          if (e.key === 'Enter' && !e.shiftKey && !e.isComposing && !touch) void send(e);
        }}
        onPaste={(e) => {
          if (e.clipboardData?.files.length) {
            e.preventDefault();
            void attach(e.clipboardData.files);
          }
        }}
      />
      <div class="composer-bar">
        <div class="menu-wrap" ref={menu}>
          <button
            type="button"
            class="composer-to"
            aria-expanded={menuOpen}
            onClick={() => setMenuOpen(!menuOpen)}
          >
            <span class="quiet">To</span>
            {everyone ? 'Everyone' : names(targets)}
            <Icon name="down" size={15} />
          </button>
          {menuOpen && (
            <div class="menu menu-up" role="group" aria-label="Send to">
              <button type="button" class="menu-item" aria-pressed={everyone} onClick={() => onPick([])}>
                <span class="menu-label">Everyone</span>
                {everyone && <Icon name="check" size={16} />}
              </button>
              {agents.map((a) => {
                const on = targets.includes(a);
                const ids = targets.map((t) => t.id);
                return (
                  <button
                    key={a.id}
                    type="button"
                    class="menu-item"
                    aria-pressed={on}
                    onClick={() => onPick(on ? ids.filter((x) => x !== a.id) : [...ids, a.id])}
                  >
                    <Strand runtime={a.runtime} reach={a.reach} />
                    <span class="menu-label">
                      {a.name}
                      <small>{reachText(a)}</small>
                    </span>
                    {on && <Icon name="check" size={16} />}
                  </button>
                );
              })}
              {!agents.length && <p class="menu-note">No agents work here yet.</p>}
            </div>
          )}
        </div>
        {can('can_use_scratch') && (
          <label class="icon-btn" title="Attach files">
            <Icon name="clip" />
            <span class="visually-hidden">Attach files</span>
            <input
              type="file"
              multiple
              class="visually-hidden"
              onChange={(e) => {
                const el = e.target as HTMLInputElement;
                void attach(el.files).then(() => (el.value = ''));
              }}
            />
          </label>
        )}
        <span class="composer-hint" aria-live="polite">
          {offline
            ? 'Not connected to the Hub. Trying again…'
            : busy === 'uploading'
            ? 'Uploading…'
            : sendHint(everyone ? agents : targets, everyone, can('can_wake_runners'))}
        </span>
        <button
          type="submit"
          class="send-btn"
          aria-label="Send"
          title="Send"
          disabled={!!busy || (!text.trim() && !attached.length)}
        >
          <Icon name="send" />
        </button>
      </div>
    </form>
  );
}
