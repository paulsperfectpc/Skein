import type { Conversation, Message, Origin, ProjectAgent, UserSummary, WakeRequest, WakeRunner, WorkStep } from './types';
import { displayHandle, extractScratchHandles, runtimeMeta } from './utils.ts';

/** What happens to a message sent to this agent: read now, wakes it, or waits for its next start. */
export type Reach = 'awake' | 'wakes' | 'waits';

export interface Agent {
  /** One agent on one computer, such as "claude@studio-mac". */
  id: string;
  name: string;
  runtime: string;
  computer: string;
  reach: Reach;
  /** Its computer has to be connected again before a message starts anything there. */
  connectAgain?: boolean;
  /** Its computer has it, but messages do not start it until the owner of that computer turns it on. */
  off?: boolean;
  /** It waits for messages right now. */
  listening?: boolean;
  /** What it does right now, as its own program said it. Missing when nobody knows. */
  activity?: 'working' | 'idle' | 'needs_ok';
  /** "Haiku 5.5, medium effort", as its program said. Empty when nobody knows. */
  runsWith: string;
  /** An app that is connected with only a link. Nothing can wake it, and Skein only knows when it last called. */
  viaLink?: boolean;
  /** Nobody chose yet whether messages may start it. */
  undecided?: boolean;
  /** On a computer of the person who is signed in. */
  mine?: boolean;
  /** Somebody else's agent: its owner says yes first, or wants no start at all. */
  beforeStart?: '' | 'ask' | 'never';
  runnerId?: string;
  configured: boolean;
  /** Milliseconds, 0 when it was never seen. */
  lastSeen: number;
  conversation?: Conversation | null;
}

export interface ChatMessage {
  key: string;
  mine: boolean;
  person: boolean;
  sender: string;
  runtime: string;
  /** Not said by anyone: an agent started a new conversation. */
  line: boolean;
  /** Names of the agents it was sent to. Empty means everyone. */
  to: string[];
  text: string;
  /** The wake it answers, to look up how the agent got there. */
  wakeId: string;
  /** The Hub cut this message. The whole text is stored under this handle. */
  cutHandle: string;
  files: string[];
  at: number;
  /** With what an agent wrote it: "Haiku 5.5, medium effort". Empty when the Hub did not know. */
  madeWith: string;
}

/** "claude-haiku-5-5" is what a program calls its model, "Haiku 5.5" is what people call it. Other names stay. */
export function modelName(id = ''): string {
  const claude = id.match(/^claude-([a-z]+)-(\d+)(?:-(\d{1,2}))?(?:-\d{6,})?$/);
  if (!claude) return id;
  return `${claude[1][0].toUpperCase()}${claude[1].slice(1)} ${claude[2]}${claude[3] ? `.${claude[3]}` : ''}`;
}

/** Model and effort in a few words, and nothing for what nobody knows. */
export const madeWith = (made?: { model?: string; effort?: string }) =>
  [modelName(made?.model), made?.effort && `${made.effort} effort`].filter(Boolean).join(', ');

export const runtimeOf = (name: string) => runtimeMeta(name).id;
export const isPerson = (m: Message) => m.sender_type === 'human' || m.sender_type === 'guest';
export const isOnline = (r: WakeRunner) => r.is_online !== false && r.status !== 'offline';
const isEveryone = (name: string) => /^(all|everyone|\*)?$/i.test(name.trim());

/** "Claude Code / Desktop" is a product name, "Claude" is who you are talking to. */
export function agentName(raw: string, agents: Agent[] = []): string {
  const known = agents.find((a) => a.id.toLowerCase() === raw.toLowerCase());
  if (known) return known.name;
  const meta = runtimeMeta(raw);
  const [plain, computer] = raw.toLowerCase().split('@');
  const generic = plain === meta.id || plain === meta.label.toLowerCase() || plain === `${meta.id}-code`;
  if (!generic) return raw;
  return computer && agents.some((a) => a.name === meta.short) ? `${meta.short} on ${computer}` : meta.short;
}

/** "Claude on dt, for Paul". Says only what the Hub knows. */
export function whoWrote(from?: Origin, fallback = ''): string {
  if (!from) return fallback && agentName(fallback);
  const where = from.computer ? ` on ${from.computer}` : from.how === 'saved' ? ' in an app' : '';
  return `${withHelper(agentName(from.agent), from.helper)}${where}${from.person && `, for ${from.person}`}`;
}

/** Who put a file there: "Claude (helper: explorer) on dt, for Paul, Haiku 5.5". A file from before says what is known. */
export function addedBy(file: { uploader?: string; from?: Origin; model?: string }): string {
  if (file.from) return [whoWrote(file.from), modelName(file.model)].filter(Boolean).join(', ');
  if (/^(webui|user|human)$/i.test(file.uploader || '')) return 'you';
  return agentName(file.uploader?.replace(/^local$/, '') || 'an agent');
}

/** "Claude (helper: explorer)": a helper inside the agent wrote it. The same words wherever it shows. */
export const withHelper = (name: string, helper?: string) => (helper ? `${name} (helper: ${helper})` : name);

const REACH: Record<ProjectAgent['state'], Reach> = { awake: 'awake', wakeable: 'wakes', offline: 'waits' };

/** Everyone who works or ever worked in the project, one entry per agent and computer. */
export function toAgents(roster: ProjectAgent[]): Agent[] {
  const list = roster.map((a) => ({
    id: a.agent_id,
    name: agentName(a.display_name || a.runtime),
    runtime: runtimeOf(a.runtime),
    computer: a.computer,
    // An app that waits on the board reads a message as fast as an open session.
    reach: a.listening && a.state === 'offline' ? 'awake' : REACH[a.state],
    listening: a.listening,
    activity: a.activity,
    runsWith: madeWith(a),
    viaLink: a.computer.startsWith('http-mcp'),
    connectAgain: a.connect_again,
    off: a.turned_off,
    undecided: a.undecided,
    mine: a.mine,
    beforeStart: a.before_start,
    runnerId: a.runner_id,
    configured: a.configured && a.enabled,
    lastSeen: Date.parse(a.last_seen_at || '') || 0,
    conversation: a.conversation,
  }));
  // The computer only matters when the name alone does not say who is meant.
  const twice = (a: Agent) => a.computer && list.some((b) => b.id !== a.id && b.name === a.name);
  return list.map((a) => (twice(a) ? { ...a, name: `${a.name} on ${a.computer}` } : a));
}

/** Removes what the Hub puts around a message: the tag, the cut mark, and the list of files. */
function cleanText(m: Message): string {
  let text = m.text;
  if (m.tag && text.startsWith(`[${m.tag}]`)) text = text.slice(m.tag.length + 2);
  if (m.spilled_handle) text = text.replace(/body:#?o\w+.*$/s, '');
  return text.replace(/\n+Files:(\s+#o[a-f0-9]+)+\s*$/i, '').trim();
}

/** Messages from before accounts belong to the owner of the Hub, who was the only person then. */
export const isMine = (m: Message, user?: UserSummary) =>
  isPerson(m) && (user && m.user_id ? m.user_id === user.id : m.sender_type === 'human' && user?.role !== 'member');

/**
 * Splits the board into the conversation (people, and agents talking to people or to everyone)
 * and the rest (agents talking to each other, repeats, system notes), which goes to the activity log.
 */
export function splitMessages(
  messages: Message[],
  isMe: (m: Message) => boolean,
  agents: Agent[] = []
): { chat: ChatMessage[]; internal: Message[] } {
  const people = new Set(['user', 'human', 'you']);
  for (const m of messages) if (isPerson(m)) people.add(m.sender.toLowerCase());

  const isLine = (m: Message) => m.sender_type === 'system' && m.tag === 'CONVERSATION';
  const inChat = (m: Message) =>
    isPerson(m) ||
    isLine(m) ||
    (m.sender_type !== 'system' &&
      (isEveryone(m.recipient) || people.has(m.recipient.toLowerCase())));

  // Before v3, a computer posted an agent's output also when the agent had already answered itself.
  const isRepeat = (i: number) => {
    if (messages[i].tag !== 'WAKE-REPLY' || messages[i].wake_id) return false;
    const runtime = runtimeOf(messages[i].sender);
    for (let j = i - 1; j >= 0; j--) {
      const m = messages[j];
      if (isPerson(m)) {
        if (isEveryone(m.recipient) || runtimeOf(m.recipient) === runtime) return false;
      } else if (inChat(m) && m.tag !== 'WAKE-REPLY' && runtimeOf(m.sender) === runtime) {
        return true;
      }
    }
    return false;
  };

  const chat: ChatMessage[] = [];
  const internal: Message[] = [];
  messages.forEach((m, i) => {
    if (!inChat(m) || isRepeat(i)) {
      internal.push(m);
      return;
    }
    const person = isPerson(m);
    const cutHandle = m.spilled_handle ? displayHandle(m.spilled_handle) : '';
    chat.push({
      key: String(m.id),
      mine: isMe(m),
      person,
      // Before v3, guests were stored as "Alex (inv_123)".
      sender: withHelper(person ? m.sender.replace(/ \([^)]*\)$/, '') : agentName(m.sender_agent_id || m.sender, agents), m.made?.helper),
      runtime: runtimeOf(m.sender_agent_id || m.sender),
      line: isLine(m),
      to: person && !isEveryone(m.recipient) ? m.recipient.split(', ').map((r) => agentName(r, agents)) : [],
      text: cleanText(m),
      wakeId: (!person && m.wake_id) || '',
      cutHandle,
      files: [...new Set([...(m.attachments || []).map(displayHandle), ...extractScratchHandles(m.text)])].filter(
        (h) => h !== cutHandle
      ),
      at: Date.parse(m.created_at) || 0,
      madeWith: madeWith(m.made),
    });
  });
  return { chat, internal };
}

const WAKE_LIMIT_MS = 15 * 60_000; // Without news for this long, a computer is not going to answer.

/** One line per agent that is starting, working, or failed to start. */
export function wakeLines(
  wakes: WakeRequest[],
  chat: ChatMessage[],
  agents: Agent[],
  now = Date.now()
): Array<{ id: string; agent: string; runtime: string; name: string; doing: 'waking up' | 'working' | 'waiting' | 'failed'; text: string }> {
  const latest = new Map<string, WakeRequest>();
  for (const w of wakes) {
    const agent = w.target_agent_id || w.target_agent;
    const known = latest.get(agent);
    if (!known || Date.parse(w.created_at) > Date.parse(known.created_at)) latest.set(agent, w);
  }
  const lastChat = chat.length ? chat[chat.length - 1].at : 0;
  const lines = Array.from(latest, ([agent, w]) => {
    const name = isEveryone(agent) ? 'An agent' : agentName(agent, agents);
    const updated = Date.parse(w.updated_at) || 0;
    const recent = now - updated < WAKE_LIMIT_MS;
    const line = (doing: 'waking up' | 'working' | 'waiting' | 'failed', text = `${name} is ${doing}`) => [
      { id: w.id, agent, runtime: runtimeOf(agent), name, doing, text },
    ];
    const known = agents.find((a) => a.id === agent);
    if (w.status === 'queued' && !w.runner_id && known?.connectAgain) {
      return line('failed', `${name} cannot start. Connect its computer again in Settings, Computers.`);
    }
    const talk = known?.conversation?.state;
    if (talk === 'working') return line('working');
    if (w.status === 'asking') return line('waiting', `${name} starts when the person whose agent it is says yes`);
    if (w.status === 'failed' || w.status === 'rejected') {
      if (updated < lastChat) return [];
      if (w.result_note === 'Stopped by user') return [];
      return line('failed', `${name} did not answer${w.result_note ? `: ${w.result_note}` : ''}`);
    }
    if (recent && w.status === 'running') return line('working');
    if (recent && (w.status === 'dispatched' || (w.status === 'queued' && w.runner_id))) {
      // Its program is still open, so there is nothing to wait for.
      return line(talk === 'ready' ? 'working' : 'waking up');
    }
    return [];
  });
  const all = lines.flat();
  // A session that a person opened, or an app with a link, says itself that it works. Still one line for each agent.
  // One that waits for an OK has its card in the chat already.
  for (const a of agents) {
    if (a.activity !== 'working') continue;
    if (all.some((l) => (l.agent === a.id || l.agent === a.runtime) && l.doing !== 'failed')) continue;
    const name = agentName(a.id, agents);
    all.push({ id: `doing:${a.id}`, agent: a.id, runtime: a.runtime, name, doing: 'working', text: `${name} is working` });
  }
  return all;
}

/** Later steps win: they are the same step, further along. */
export const mergeSteps = (a: WorkStep[], b: WorkStep[]): WorkStep[] =>
  [...new Map([...a, ...b].map((s) => [s.n, s])).values()].sort((x, y) => x.n - y.n);

const TOOLS: Array<[RegExp, string, string]> = [
  [/web|url|fetch/i, 'Looking up', 'Looked up'],
  [/read|view/i, 'Reading', 'Read'],
  [/edit|write|replace|patch/i, 'Changing', 'Changed'],
  [/bash|command|shell/i, 'Running', 'Ran'],
  [/grep|glob|search|find|list/i, 'Searching', 'Searched'],
];

/** Every tool has its own names for the same few things, so this says them in plain words. */
export function stepText(s: WorkStep): { does: string; what: string } {
  if (s.kind !== 'tool') return { does: s.text || 'Thinking', what: '' };
  const tool = s.tool || 'a tool';
  const known = s.text && !tool.startsWith('mcp__') ? TOOLS.find(([names]) => names.test(tool)) : undefined;
  if (known) return { does: known[s.done ? 2 : 1], what: s.text };
  return { does: `${s.done ? 'Used' : 'Using'} ${tool.replace(/^mcp__/, '').replace(/__/g, ' ')}`, what: s.text };
}

const names = (list: Agent[]) => list.map((a) => a.name).join(', ').replace(/, ([^,]*)$/, ' and $1');

/** Says what pressing Send will do: who is started, and who is not because they are turned off. */
export function sendHint(targets: Agent[], everyone: boolean, mayStart: boolean): string {
  const of = (reach: Reach) => targets.filter((a) => a.reach === reach);
  const wakes = mayStart ? of('wakes').filter((a) => !a.beforeStart) : [];
  // A message to everyone is talk and asks nobody.
  const asks = mayStart && !everyone ? of('wakes').filter((a) => a.beforeStart === 'ask') : [];
  const off = targets.filter((a) => a.off);
  const later = targets.filter((a) => a.reach !== 'awake' && !wakes.includes(a) && !asks.includes(a) && !a.off);
  const are = (list: Agent[]) => `${names(list)} ${list.length > 1 ? 'are' : 'is'}`;
  const where = off.every((a) => a.mine) ? 'Turn them on under Settings, Computers.' : 'The owner of the computer can turn them on.';
  return [
    wakes.length && `Starts ${names(wakes)}.`,
    asks.length && `${names(asks)} ${asks.length > 1 ? 'start' : 'starts'} when the owner says yes.`,
    later.length && `${names(later)} will read it later.`,
    // To everyone, the ones that are off are only named when nobody else gets the message.
    off.length && !everyone && `${are(off)} turned off and will not be started. ${where}`,
    off.length && everyone && !wakes.length && !of('awake').length && `Starts nobody: ${are(off)} turned off. ${where}`,
  ]
    .filter(Boolean)
    .join(' ');
}
