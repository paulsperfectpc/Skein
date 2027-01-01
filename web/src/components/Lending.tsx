import { useEffect, useState } from 'preact/hooks';
import { api } from '../api';
import { type Agent, agentName } from '../chat';
import type { LendAnswer, LendAsk, LendMode } from '../types';

const MODES: Array<{ id: LendMode; label: string; means: string }> = [
  { id: 'ask', label: 'Ask me', means: 'Nothing starts until you say yes in the chat: once, or for the session.' },
  { id: 'allow', label: 'Allow', means: 'Their messages start your agents and use your tokens.' },
  { id: 'never', label: 'Never', means: 'Their messages wait in the chat until you open the agent yourself.' },
];

/** What happens when other people want this person's agents to work. Everybody decides that alone. */
export function LendSettings({ projects, onError }: { projects: string[]; onError: (err: unknown) => void }) {
  return (
    <section class="card stack">
      <div>
        <h2 class="card-title">Other people and your agents</h2>
        <p class="card-subtitle">
          Your agents work with your tokens, so you decide whether a message of somebody else may start one. Only you can
          change this. Everybody can still talk in the chat.
        </p>
      </div>
      {projects.map((slug) => (
        <LendChoice key={slug} project={slug} onError={onError} />
      ))}
    </section>
  );
}

function LendChoice({ project, onError }: { project: string; onError: (err: unknown) => void }) {
  const [mode, setMode] = useState<LendMode | null>(null);
  useEffect(() => {
    let live = true;
    // Nobody is signed in here as a person: then there is nothing to choose.
    void api.lending(project).then((r) => live && setMode(r.mode)).catch(() => live && setMode(null));
    return () => {
      live = false;
    };
  }, [project]);
  if (!mode) return null;
  const choose = (next: LendMode) => {
    const before = mode;
    setMode(next);
    void api.setLending(project, next).catch((err) => {
      setMode(before);
      onError(err);
    });
  };
  return (
    <fieldset class="lend-choice">
      <legend>In {project}</legend>
      {MODES.map((m) => (
        <label key={m.id} class="switch-row">
          <input type="radio" name={`lend-${project}`} checked={mode === m.id} onChange={() => choose(m.id)} />
          <span>
            {m.label}
            <small>{m.means}</small>
          </span>
        </label>
      ))}
    </fieldset>
  );
}

/** Somebody else wants one of this person's agents to work. Messages of the same person to the same agent share a card. */
export function LendCards({
  asks,
  agents,
  onAnswer,
}: {
  asks: LendAsk[];
  agents: Agent[];
  onAnswer: (ask: LendAsk, answer: LendAnswer) => Promise<void>;
}) {
  const [busy, setBusy] = useState(false);
  const cards = new Map<string, LendAsk[]>();
  for (const a of asks) cards.set(a.conversation_id || a.id, [...(cards.get(a.conversation_id || a.id) || []), a]);
  return (
    <>
      {Array.from(cards, ([key, list]) => {
        const ask = list[0];
        const agent = agentName(ask.agent_id || ask.agent, agents);
        const give = (answer: LendAnswer) => () => {
          setBusy(true);
          void onAnswer(ask, answer).finally(() => setBusy(false));
        };
        return (
          <section key={key} class="approval" aria-label={`${ask.person} asks for your OK`}>
            <p>
              <strong>
                {ask.person} wants {agent} to work
              </strong>
            </p>
            <blockquote>{ask.text}</blockquote>
            <p class="quiet">
              {list.length > 1 && `${list.length - 1} more ${list.length > 2 ? 'messages wait' : 'message waits'} behind this one. `}
              It works with your tokens. Allowing the session covers everything {ask.person} writes to it until the
              conversation ends, 8 hours at most. You can stop it any time.
            </p>
            <div class="approval-actions">
              <button type="button" class="btn btn-primary" disabled={busy} onClick={give('once')}>
                Allow once
              </button>
              <button type="button" class="btn" disabled={busy} onClick={give('session')}>
                Allow for this session
              </button>
              <button type="button" class="btn" disabled={busy} onClick={give('no')}>
                Decline
              </button>
            </div>
          </section>
        );
      })}
    </>
  );
}
