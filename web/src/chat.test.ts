import assert from 'node:assert/strict';
import { test } from 'node:test';
import { addedBy, agentName, isMine, madeWith, mergeSteps, modelName, sendHint, splitMessages, stepText, toAgents, wakeLines, whoWrote } from './chat.ts';
import type { Message, ProjectAgent, UserSummary, WakeRequest } from './types';

let id = 0;
const msg = (m: Partial<Message>): Message => ({
  id: ++id,
  sender: 'claude',
  sender_type: 'agent',
  recipient: 'User',
  text: 'hi',
  created_at: `2026-12-27T10:00:${String(id % 60).padStart(2, '0')}Z`,
  ...m,
});
const me = (m: Partial<Message>) => msg({ sender: 'Paul', sender_type: 'human', recipient: 'All', ...m });
const isMe = (m: Message) => m.sender_type === 'human';
const agent = (a: Partial<ProjectAgent>) =>
  ({ runtime: 'claude', display_name: 'Claude', computer: '', configured: true, enabled: true, state: 'offline', ...a }) as ProjectAgent;
const texts = (messages: Message[]) => splitMessages(messages, isMe).chat.map((c) => c.text);

test('the memory says who wrote something, and leaves out what nobody knows', () => {
  const from = { agent: 'Claude', computer: 'dt', person: 'Paul', how: 'recorded' };
  assert.equal(whoWrote(from), 'Claude on dt, for Paul');
  assert.equal(whoWrote({ ...from, agent: 'claude-coordinator', computer: '', how: 'saved' }), 'claude-coordinator in an app, for Paul');
  assert.equal(whoWrote({ ...from, computer: '', person: '' }), 'Claude');
  assert.equal(whoWrote(undefined, 'codex'), 'Codex');
  assert.equal(whoWrote({ ...from, helper: 'explorer' }), 'Claude (helper: explorer) on dt, for Paul');
  // A file says the same, with the model where it is known, and an old one says what it always said.
  assert.equal(addedBy({ uploader: 'claude', from: { ...from, helper: 'explorer' }, model: 'claude-haiku-5-5' }), 'Claude (helper: explorer) on dt, for Paul, Haiku 5.5');
  assert.equal(addedBy({ uploader: 'claude', from: { ...from, computer: '', how: 'saved' } }), 'Claude in an app, for Paul');
  assert.equal(addedBy({ uploader: 'webui' }), 'you');
  assert.equal(addedBy({ uploader: 'codex' }), 'Codex');
  const [byHelper] = splitMessages([msg({ sender: 'claude', made: { helper: 'explorer' } })], isMe).chat;
  assert.equal(byHelper.sender, 'Claude (helper: explorer)');
});

test('agents talking to each other stay out of the chat, anything a person should see stays in', () => {
  const { chat, internal } = splitMessages(
    [
      me({ text: 'to everyone' }),
      msg({ recipient: 'Paul', text: 'by name' }),
      msg({ recipient: 'user', text: 'by role' }),
      msg({ recipient: 'All', text: 'to all' }),
      msg({ recipient: 'Gemini', text: 'agent to agent' }),
      msg({ sender_type: 'system', recipient: 'All', text: 'system' }),
      msg({ sender: 'Alex (inv_1)', sender_type: 'guest', recipient: 'All', text: 'friend' }),
    ],
    isMe
  );
  assert.deepEqual(chat.map((c) => c.text), ['to everyone', 'by name', 'by role', 'to all', 'friend']);
  assert.deepEqual(internal.map((m) => m.text), ['agent to agent', 'system']);
  assert.equal(chat[4].sender, 'Alex');
  assert.equal(chat[4].mine, false);
});

test('a wake reply is hidden only when the same agent already answered that question', () => {
  const wake = (text: string) => msg({ sender: 'Claude Code / Desktop', tag: 'WAKE-REPLY', text: `[WAKE-REPLY] ${text}` });
  assert.deepEqual(texts([me({ text: 'q' }), wake('only answer')]), ['q', 'only answer']);
  assert.deepEqual(texts([me({ text: 'q' }), msg({ text: 'answer' }), wake('repeat')]), ['q', 'answer']);
  assert.deepEqual(texts([me({ text: 'q' }), msg({ sender: 'Codex', text: 'other' }), wake('kept')]), ['q', 'other', 'kept']);
  assert.deepEqual(
    texts([me({ text: 'q1' }), msg({ text: 'a1' }), me({ text: 'q2', recipient: 'claude' }), wake('a2')]),
    ['q1', 'a1', 'q2', 'a2']
  );
  // The v3 Hub removes repeats itself, so what it does post is a real answer.
  assert.deepEqual(
    texts([me({ text: 'q' }), msg({ text: 'answer' }), msg({ tag: 'WAKE-REPLY', wake_id: 'wk_1', text: 'second' })]),
    ['q', 'answer', 'second']
  );
});

test('cut messages keep their handle, and the marks around the text are removed', () => {
  const [cut, files] = splitMessages(
    [
      msg({ tag: 'WAKE-REPLY', spilled_handle: '#o94e51ade', text: '[WAKE-REPLY] body:#o94e51ade (588B spilled)' }),
      me({ text: 'See my list.\n\nFiles: #o207c27a7 #o1111aaaa' }),
    ],
    isMe
  ).chat;
  assert.equal(cut.text, '');
  assert.equal(cut.cutHandle, '#o94e51ade');
  assert.deepEqual(cut.files, []);
  assert.equal(files.text, 'See my list.');
  assert.deepEqual(files.files, ['#o207c27a7', '#o1111aaaa']);
});

test('a message names everyone it was sent to, and carries its files', () => {
  const agents = toAgents([
    agent({ agent_id: 'claude@studio', computer: 'studio' }),
    agent({ agent_id: 'claude@laptop', computer: 'laptop' }),
  ]);
  const { chat } = splitMessages(
    [
      me({ recipient: 'claude@studio, codex@studio', attachments: ['#o207c27a7'], text: 'look' }),
      me({ recipient: 'Everyone' }),
      msg({ sender: 'Claude', sender_agent_id: 'claude@laptop' }),
      msg({ sender: 'claude@studio', sender_type: 'system', tag: 'CONVERSATION', recipient: 'Everyone', text: 'New.' }),
    ],
    isMe,
    agents
  );
  assert.deepEqual(chat.map((c) => c.to), [['Claude on studio', 'Codex'], [], [], []]);
  assert.deepEqual(chat[0].files, ['#o207c27a7']);
  assert.equal(chat[2].sender, 'Claude on laptop');
  assert.deepEqual(chat.map((c) => c.line), [false, false, false, true]);
});

test('the computer is only named when two agents have the same name', () => {
  const agents = toAgents([
    agent({ agent_id: 'claude@studio', computer: 'studio', state: 'awake', display_name: 'Claude Code / Desktop' }),
    agent({ agent_id: 'claude@laptop', computer: 'laptop', state: 'wakeable' }),
    agent({ agent_id: 'gemini@studio', computer: 'studio', runtime: 'gemini', display_name: 'Mac-Neon', configured: false }),
    agent({ agent_id: 'codex', runtime: 'codex', display_name: 'Codex CLI / App', enabled: false }),
  ]);
  assert.deepEqual(
    agents.map((a) => [a.name, a.reach, a.configured]),
    [
      ['Claude on studio', 'awake', true],
      ['Claude on laptop', 'wakes', true],
      ['Mac-Neon', 'waits', false],
      ['Codex', 'waits', false],
    ]
  );
  // Also when the other computer is no longer in the list.
  const one = toAgents([agent({ agent_id: 'claude@studio', computer: 'studio' })]);
  assert.equal(agentName('claude@old-pc', one), 'Claude on old-pc');
  assert.equal(agentName('codex@old-pc', one), 'Codex');
});

test('wake lines show only the latest state, and forget wakes that never reported back', () => {
  const now = Date.parse('2026-12-27T12:00:00Z');
  const wake = (w: Partial<WakeRequest>) =>
    ({ id: 'w', target_agent: 'claude', runner_id: 'r', result_note: '', created_at: '2026-12-27T11:59:00Z', updated_at: '2026-12-27T11:59:00Z', ...w }) as WakeRequest;
  const lines = (...w: WakeRequest[]) => wakeLines(w, [], [], now).map((l) => l.text);
  assert.deepEqual(lines(wake({ status: 'running' })), ['Claude is working']);
  assert.deepEqual(lines(wake({ status: 'asking' })), ['Claude starts when the person whose agent it is says yes']);
  assert.deepEqual(lines(wake({ status: 'queued', runner_id: '' })), []);
  // From before version 3: it would wait for ever, so the chat says what to do.
  const old = toAgents([agent({ agent_id: 'claude', state: 'offline', connect_again: true })]);
  assert.deepEqual(
    wakeLines([wake({ status: 'queued', runner_id: '' })], [], old, now).map((l) => [l.doing, l.text]),
    [['failed', 'Claude cannot start. Connect its computer again in Settings, Computers.']]
  );
  assert.deepEqual(lines(wake({ status: 'running', updated_at: '2026-12-27T11:00:00Z' })), []);
  assert.deepEqual(lines(wake({ status: 'failed', result_note: 'not allowed' })), ['Claude did not answer: not allowed']);
  assert.deepEqual(lines(wake({ status: 'failed', result_note: 'Stopped by user' })), []);
  assert.deepEqual(
    lines(wake({ status: 'completed' }), wake({ status: 'running', created_at: '2026-12-27T11:50:00Z' })),
    []
  );
});

test('a model is shown as people call it, and what nobody knows is left out', () => {
  assert.equal(modelName('claude-haiku-5-5'), 'Haiku 5.5');
  assert.equal(modelName('claude-opus-5-6-20261101'), 'Opus 5.6');
  assert.equal(modelName('claude-fable-5'), 'Fable 5');
  assert.equal(modelName('gpt-5.2-codex'), 'gpt-5.2-codex');
  assert.equal(madeWith({ model: 'claude-haiku-5-5', effort: 'medium' }), 'Haiku 5.5, medium effort');
  assert.equal(madeWith({ effort: 'high' }), 'high effort');
  assert.equal(madeWith(undefined), '');
  const [claude] = toAgents([agent({ agent_id: 'claude@a', model: 'claude-sonnet-5-6' })]);
  assert.equal(claude.runsWith, 'Sonnet 5.6');
});

test('an open session that says it works gets the same line, and only one', () => {
  const now = Date.parse('2026-12-27T12:00:00Z');
  const agents = toAgents([
    agent({ agent_id: 'claude@a', computer: 'a', state: 'awake', activity: 'working' }),
    agent({ agent_id: 'codex@a', runtime: 'codex', display_name: 'Codex', computer: 'a', state: 'awake', activity: 'idle' }),
    agent({ agent_id: 'gemini@a', runtime: 'gemini', display_name: 'Gemini', computer: 'a', state: 'awake', activity: 'needs_ok' }),
  ]);
  assert.deepEqual(wakeLines([], [], agents, now).map((l) => [l.doing, l.text]), [['working', 'Claude is working']]);
  const started = { id: 'w', target_agent: 'claude', target_agent_id: 'claude@a', runner_id: 'r', result_note: '', status: 'running', created_at: '2026-12-27T11:59:00Z', updated_at: '2026-12-27T11:59:00Z' } as WakeRequest;
  assert.deepEqual(wakeLines([started], [], agents, now).filter((l) => l.runtime === 'claude').map((l) => l.id), ['w']);
});

test('a long job counts as working for as long as the Hub says so, and each computer has its own line', () => {
  const now = Date.parse('2026-12-27T12:00:00Z');
  const wake = (target_agent_id: string, status: string) =>
    ({ id: target_agent_id, target_agent: 'claude', target_agent_id, status, runner_id: 'r', created_at: '2026-12-27T11:00:00Z', updated_at: '2026-12-27T11:00:00Z' }) as WakeRequest;
  const agents = toAgents([
    agent({ agent_id: 'claude@a', computer: 'a', state: 'awake', conversation: { id: 'c', state: 'working', last_activity_at: '' } }),
    agent({ agent_id: 'claude@b', computer: 'b' }),
  ]);
  const lines = wakeLines([wake('claude@a', 'running'), wake('claude@b', 'running')], [], agents, now);
  assert.deepEqual(lines.map((l) => l.text), ['Claude on a is working']);

  const open = toAgents([agent({ agent_id: 'claude@a', state: 'awake', conversation: { id: 'c', state: 'ready', last_activity_at: '' } })]);
  const asked = { ...wake('claude@a', 'dispatched'), updated_at: '2026-12-27T12:00:00Z' };
  assert.deepEqual(wakeLines([asked], [], open, now).map((l) => l.text), ['Claude is working']);
});

test('steps are said in plain words, and a step that moves on replaces itself', () => {
  const step = (n: number, tool: string, text: string, done = true) => ({ n, kind: 'tool' as const, tool, text, done });
  const say = (s: Parameters<typeof stepText>[0]) => Object.values(stepText(s)).join(' ').trim();
  const steps = mergeSteps([step(1, 'Read', 'a.csv'), step(2, 'Bash', 'npm test', false)], [step(2, 'Bash', 'npm test')]);
  assert.deepEqual(steps.map(say), ['Read a.csv', 'Ran npm test']);
  assert.equal(say(step(1, 'replace_file_content', 'a.ts', false)), 'Changing a.ts');
  assert.equal(say(step(1, 'search_web', 'frost dates')), 'Looked up frost dates');
  assert.equal(say(step(1, 'mcp__skein__board_sync', '')), 'Used skein board_sync');
  assert.equal(say(step(1, 'TodoWrite', '')), 'Used TodoWrite');
  assert.equal(say({ n: 1, kind: 'thinking', text: '', done: true }), 'Thinking');
});

test('with accounts, only your own messages are yours', () => {
  const m = (user_id?: string, sender_type = 'human') => ({ user_id, sender_type }) as Message;
  const owner = { id: 'usr_1', role: 'owner' } as UserSummary;
  const friend = { id: 'usr_2', role: 'member' } as UserSummary;
  assert.deepEqual([m('usr_1'), m('usr_2'), m(), m('usr_1', 'agent')].map((x) => isMine(x, owner)), [true, false, true, false]);
  assert.deepEqual([m('usr_1'), m('usr_2'), m()].map((x) => isMine(x, friend)), [false, true, false]);
  assert.equal(isMine(m()), true);
  // The Hub sends a friend's messages with the type `guest`.
  assert.deepEqual([m('usr_2', 'guest'), m('usr_1', 'guest'), m(undefined, 'guest')].map((x) => isMine(x, friend)), [true, false, false]);
  assert.equal(isMine(m('usr_2', 'guest'), owner), false);
});

test('the line under the message box names who a message starts, and who is turned off', () => {
  const [claude, codex] = toAgents([
    agent({ agent_id: 'claude@studio', computer: 'studio', state: 'wakeable' }),
    agent({ agent_id: 'codex@studio', runtime: 'codex', display_name: 'Codex', computer: 'studio', turned_off: true, mine: true }),
  ]);
  assert.equal(sendHint([claude, codex], true, true), 'Starts Claude.');
  assert.equal(
    sendHint([codex], false, true),
    'Codex is turned off and will not be started. Turn them on under Settings, Computers.'
  );
  assert.match(sendHint([codex], true, true), /^Starts nobody: Codex is turned off\./);
  assert.match(sendHint([{ ...codex, mine: false }], false, true), /The owner of the computer can turn them on\.$/);
  // Somebody else's agent needs the OK of its owner. To everyone nobody is asked.
  const theirs = { ...claude, beforeStart: 'ask' as const };
  assert.equal(sendHint([theirs], false, true), 'Claude starts when the owner says yes.');
  assert.equal(sendHint([theirs], true, true), 'Claude will read it later.');
  // Somebody who may not start agents is not told that their message starts one.
  assert.equal(sendHint([claude], false, false), 'Claude will read it later.');
});
