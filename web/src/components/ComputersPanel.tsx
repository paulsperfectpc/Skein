import { useEffect, useRef, useState } from 'preact/hooks';
import { api } from '../api';
import { agentName } from '../chat';
import type { Computer } from '../types';
import { copyText, formatTimeAgo } from '../utils';
import { ComputerCommand } from './ConnectComputer';
import { signInError } from './Gate';
import { ConfirmButton, InstallSkein } from './ui';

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
  const [code, setCode] = useState<{ command: string; until: number } | null>(null);
  const [connected, setConnected] = useState('');
  const known = useRef<Set<string>>(new Set());
  const fail = (err: unknown) => onNotify(signInError(err), 'error');

  async function load() {
    const list = (await api.listComputers()).computers;
    const added = code && list.find((c) => !known.current.has(c.id));
    if (added) {
      setConnected(added.name);
      setCode(null);
    }
    if (!code || added) known.current = new Set(list.map((c) => c.id));
    setComputers(list);
  }

  useEffect(() => void load().catch(fail), [tick]);

  // The Hub also reports a new computer by itself. This covers a lost connection, and the end of the code.
  useEffect(() => {
    if (!code) return;
    const timer = window.setInterval(() => {
      if (Date.now() > code.until) setCode(null);
      else void load().catch(() => {});
    }, 4000);
    return () => window.clearInterval(timer);
  }, [code]);

  const makeCode = () =>
    api.createComputerCode().then((c) => {
      setConnected('');
      setCode({ command: c.command, until: Date.now() + c.expires_in * 1000 });
    }, fail);

  return (
    <>
      <section class="card">
        <h2 class="card-title">Computers and agents</h2>
        <p class="card-subtitle">
          Agents can only be woken on these computers, in the folders allowed there. An agent you connected from a
          project has its own key and is in the list too.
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
                {c.projects.map((p) => (
                  <small key={p.slug}>
                    {p.slug}: agents {p.can_edit ? 'can change files' : 'only read files'}
                  </small>
                ))}
              </div>
              <div class="row-actions">
                <ConfirmButton
                  label="Remove"
                  ask="It loses access at once."
                  onConfirm={() => void api.removeComputer(c.id).then(load).catch(fail)}
                />
              </div>
            </li>
          ))}
        </ul>
        {computers?.some((c) => c.projects.some((p) => !p.can_edit)) && (
          <p class="card-subtitle">
            To let agents change files, run <code>skein runner allow-edits &lt;project&gt;</code> on that computer. It
            cannot be changed from here, so nobody who gets into this Hub gets into your files.
          </p>
        )}
      </section>

      <section class="card stack" aria-live="polite">
        <div>
          <h2 class="card-title">Connect a computer</h2>
          <p class="card-subtitle">
            This installs the worker, the small program that wakes your agents and opens your project folders to them.
            The computer calls the Hub, so you do not open any port on it.
          </p>
        </div>
        {connected && <div class="info-banner">{connected} is connected.</div>}
        <ComputerCommand />
        <div>
          <h3>With a one-time code</h3>
          <p class="card-subtitle">
            For a computer without a browser, or when Skein there does not know <code>setup</code> yet.{' '}
            <InstallSkein />.
          </p>
        </div>
        {code ? (
          <>
            <p>Run this on that computer, in the folder of your project:</p>
            <pre class="prompt-box">{code.command}</pre>
            {/\/\/(localhost|127\.|\[::1\])/.test(code.command) && (
              <p class="quiet">
                This address only works on the computer that runs the Hub. For another one, open this page with the
                address of that computer instead of localhost.
              </p>
            )}
            <div class="pill-row">
              <button
                type="button"
                class="btn btn-primary"
                onClick={async () => {
                  const ok = await copyText(code.command);
                  onNotify(ok ? 'Copied the command' : 'Select the text and copy it', ok ? 'ok' : 'info');
                }}
              >
                Copy command
              </button>
              <span class="quiet">Waiting for the computer. The code works once, for 10 minutes.</span>
            </div>
          </>
        ) : (
          <button type="button" class="btn" style="align-self:flex-start" onClick={() => void makeCode()}>
            Get a code
          </button>
        )}
      </section>
    </>
  );
}
