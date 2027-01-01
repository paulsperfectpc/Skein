import { useEffect, useRef, useState } from 'preact/hooks';
import { api } from '../api';
import { agentName } from '../chat';
import type { Computer } from '../types';
import { formatTimeAgo } from '../utils';
import { AgentSwitches, StartWith } from './AgentSwitches';
import { ComputerCommand } from './ConnectComputer';
import { signInError } from './Gate';
import { LendSettings } from './Lending';
import { ConfirmButton } from './ui';

const SYSTEMS: Record<string, string> = { macos: 'Mac', windows: 'Windows', linux: 'Linux' };

/** The computers agents run on, and connecting one more with a code. */
export function ComputersPanel({
  tick,
  showOwner,
  onNotify,
}: {
  /** Changes whenever the Hub reports a computer. */
  tick: number;
  showOwner: boolean;
  onNotify: (msg: string, kind?: 'ok' | 'error' | 'info') => void;
}) {
  const [computers, setComputers] = useState<Computer[] | null>(null);
  const [connected, setConnected] = useState('');
  const known = useRef<Set<string> | null>(null);
  const fail = (err: unknown) => onNotify(signInError(err), 'error');

  async function load() {
    const list = (await api.listComputers()).computers;
    const added = known.current && list.find((c) => !known.current!.has(c.id));
    if (added) setConnected(added.name);
    known.current = new Set(list.map((c) => c.id));
    setComputers(list);
  }

  useEffect(() => void load().catch(fail), [tick]);

  // The Hub also reports a new computer by itself. This covers a lost connection.
  useEffect(() => {
    const timer = window.setInterval(() => void load().catch(() => {}), 5000);
    return () => window.clearInterval(timer);
  }, []);

  const ownProjects = [...new Set((computers || []).filter((c) => c.mine).flatMap((c) => c.projects.map((p) => p.slug)))];

  return (
    <>
      <section class="card">
        <h2 class="card-title">Computers and agents</h2>
        <p class="card-subtitle">
          Skein starts agents only on these computers, in the folders allowed there, and only the agents their owner
          turned on here. A new computer starts with every agent off. An agent you connected from a project has its
          own key and is in the list too.
        </p>
        {computers && !computers.length && <div class="empty-state">Nothing is connected yet.</div>}
        <ul class="rows">
          {computers?.map((c) => (
            <li key={c.id} class="row">
              <div class="row-main">
                <span>{c.name}</span>
                <small>
                  {[
                    SYSTEMS[c.os] || c.os,
                    showOwner && c.owner ? `of ${c.owner}` : '',
                    ...(c.agent_in
                      ? [`only in ${c.agent_in}`]
                      : [
                          c.agents.map((a) => agentName(a)).join(' and ') || 'no agents',
                          c.online ? 'connected' : `last seen ${formatTimeAgo(c.last_seen_at)}`,
                        ]),
                  ]
                    .filter(Boolean)
                    .join(', ')}
                </small>
                {c.connect_again && (
                  <small>Connect this computer again. Until then its agents are not started by messages.</small>
                )}
                {c.old_version && (
                  <small>
                    Skein {c.old_version} is too old here. Update it on this computer. Until then it starts no agents
                    for other people.
                  </small>
                )}
                {c.projects.map((p) => (
                  <div key={p.slug}>
                    <small>
                      {p.slug}: agents {p.can_edit ? 'can change files' : 'only read files'}
                    </small>
                    {!c.agent_in && c.runner_id && (
                      <AgentSwitches
                        runnerId={c.runner_id}
                        project={p.slug}
                        found={c.agents}
                        on={p.on || []}
                        mine={!!c.mine}
                        canTurnOff={showOwner}
                        onChanged={() => void load()}
                        onError={fail}
                      />
                    )}
                  </div>
                ))}
                {c.mine && !c.agent_in && c.runner_id && c.projects.length > 0 && (c.start_with || []).length > 0 && (
                  <StartWith runnerId={c.runner_id} project={c.projects[0].slug} choices={c.start_with || []} onChanged={() => void load()} onError={fail} />
                )}
              </div>
              <div class="row-actions">
                <ConfirmButton
                  label="Remove"
                  ask="It loses access at once. Skein itself stays on that computer: to take it off there too, type skein uninstall into a terminal on it."
                  onConfirm={() => void api.removeComputer(c.id).then(load).catch(fail)}
                />
              </div>
            </li>
          ))}
        </ul>
        {computers?.some((c) => c.projects.some((p) => !p.can_edit)) && (
          <p class="card-subtitle">
            Agents only read your files at first. To let them change files, type{' '}
            <code>skein runner allow-edits &lt;project&gt;</code> into a terminal on that computer (PowerShell on Windows). It
            cannot be changed from here, so nobody who gets into this Skein gets into your files.
          </p>
        )}
      </section>

      {ownProjects.length > 0 && <LendSettings projects={ownProjects} onError={fail} />}

      <section class="card stack" aria-live="polite">
        <div>
          <h2 class="card-title">Connect a computer</h2>
          <p class="card-subtitle">
            This installs Skein Connect, the small program that wakes your agents and opens your project folders to them.
            The computer calls your Skein, so you do not open any port on it.
          </p>
        </div>
        {connected && <div class="info-banner">{connected} is connected.</div>}
        <ComputerCommand />
      </section>
    </>
  );
}
