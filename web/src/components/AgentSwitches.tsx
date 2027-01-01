import { api } from '../api';
import { agentName } from '../chat';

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
