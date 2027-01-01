import { api } from '../api';
import { agentName } from '../chat';
import type { StartChoice } from '../types';

const EFFORT: Record<string, string> = { low: 'Low', medium: 'Medium', high: 'High', xhigh: 'Extra high', max: 'Maximum' };
const word = (w: string) => EFFORT[w] || `${w[0].toUpperCase()}${w.slice(1)}`;

/** For one computer: with which model and effort Skein starts an agent there. Only for the owner of the computer. */
export function StartWith({
  runnerId,
  project,
  choices,
  onChanged,
  onError,
}: {
  runnerId: string;
  /** Any project the computer works in: the Hub looks the computer up there. */
  project: string;
  choices: StartChoice[];
  onChanged: () => void;
  onError: (err: unknown) => void;
}) {
  const save = (c: StartChoice, change: Partial<StartChoice>) =>
    void api.startWith(runnerId, project, c.agent, change.model ?? c.model, change.effort ?? c.effort).then(onChanged).catch(onError);
  const pick = (c: StartChoice, what: 'model' | 'effort', list: string[]) =>
    list.length > 0 && (
      <label class="switch-row">
        <span>
          {agentName(c.agent)} {what}
        </span>
        <select class="input" value={c[what]} onChange={(e) => save(c, { [what]: (e.target as HTMLSelectElement).value })}>
          <option value="">As {agentName(c.agent)} decides</option>
          {list.map((w) => (
            <option key={w} value={w}>
              {word(w)}
            </option>
          ))}
        </select>
      </label>
    );
  return (
    <fieldset class="agent-switches">
      <legend>When Skein starts an agent here, it runs with</legend>
      <small>
        An agent that you opened yourself keeps its own model, and answers with that one while it is open. Change it in its own window, in
        Claude Code with /model.
      </small>
      {choices.map((c) => (
        <div key={c.agent} class="start-with">
          {pick(c, 'model', c.models)}
          {pick(c, 'effort', c.efforts)}
        </div>
      ))}
      <small>
        This counts from the next start. A conversation that Skein started before keeps what it has until you press "Start fresh" in the
        menu of the agent.
      </small>
    </fieldset>
  );
}

/** For one computer in one project: which agents a message may start. Only the owner of the computer can turn one on. */
export function AgentSwitches({
  runnerId,
  project,
  found,
  on,
  mine,
  canTurnOff,
  onChanged,
  onError,
}: {
  runnerId: string;
  project: string;
  /** Every agent the computer has. */
  found: string[];
  on: string[];
  mine: boolean;
  /** The owner of the Hub can turn off an agent on somebody else's computer. */
  canTurnOff: boolean;
  onChanged: () => void;
  onError: (err: unknown) => void;
}) {
  const set = (agent: string, to: boolean) =>
    void api.switchAgents(runnerId, project, { [agent]: to }).then(onChanged).catch(onError);
  return (
    <fieldset class="agent-switches">
      <legend>May be started by messages in {project}</legend>
      {found.map((agent) => {
        const isOn = on.includes(agent);
        const name = agentName(agent);
        return mine ? (
          <label key={agent} class="switch-row">
            <input type="checkbox" checked={isOn} onChange={(e) => set(agent, (e.target as HTMLInputElement).checked)} />
            <span>{name}</span>
          </label>
        ) : (
          <span key={agent} class="switch-row">
            {name}: {isOn ? 'on' : 'off'}
            {isOn && canTurnOff && (
              <button type="button" class="btn btn-sm" onClick={() => set(agent, false)}>
                Turn off<span class="visually-hidden"> {name}</span>
              </button>
            )}
          </span>
        );
      })}
      {!found.length && <small>No agent was found on this computer.</small>}
    </fieldset>
  );
}
