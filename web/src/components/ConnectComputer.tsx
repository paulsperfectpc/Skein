import { useEffect, useState } from 'preact/hooks';
import { api } from '../api';
import { type Agent, toAgents } from '../chat';
import type { Computer, UserSummary } from '../types';
import { type ConnectRequest, answerAddress, forgetConnectRequest } from '../utils';
import { GatePage, signInError } from './Gate';
import { Secret, WhereToType } from './ui';

/** The script that belongs to this Hub's version, so a change on `main` never reaches a Hub that is already running. */
const scripts = (version: string) =>
  `https://raw.githubusercontent.com/paulsperfectpc/Skein/${/^\d+\.\d+\.\d+$/.test(version) ? `v${version}` : 'main'}/scripts`;
/** By its full path: a terminal that was open before the installation does not know `skein` yet. */
const COMMANDS = {
  unix: (hub: string, version: string) => `curl -fsSL ${scripts(version)}/install.sh | sh && ~/.local/bin/skein setup ${hub}`,
  windows: (hub: string, version: string) => `irm ${scripts(version)}/install.ps1 | iex; if ($?) { skein setup ${hub} }`,
};

/** One line that installs the worker and starts `skein setup`, for the system in front of the person. */
export function ComputerCommand() {
  const [system, setSystem] = useState<keyof typeof COMMANDS>(/win/i.test(navigator.platform) ? 'windows' : 'unix');
  const [code, setCode] = useState('');
  const [error, setError] = useState('');
  const [version, setVersion] = useState<string | null>(null);

  useEffect(() => {
    api.info().then(
      (info) => setVersion(info.version),
      () => setVersion(''),
    );
  }, []);

  async function makeCode() {
    try {
      const made = await api.createComputerCode();
      setError('');
      setCode(made.command);
      window.setTimeout(() => setCode(''), made.expires_in * 1000);
    } catch (err) {
      setError(signInError(err));
    }
  }

  const pick = (id: typeof system, label: string) => (
    <button
      type="button"
      class={`filter-pill ${system === id ? 'active' : ''}`}
      aria-pressed={system === id}
      onClick={() => setSystem(id)}
    >
      {label}
    </button>
  );
  return (
    <div class="stack">
      <div class="pill-row">
        {pick('unix', 'Mac or Linux')}
        {pick('windows', 'Windows')}
      </div>
      {version !== null && (
        <Secret label="Command" value={COMMANDS[system](window.location.origin, version)}>
          {`Paste it into ${system === 'windows' ? 'PowerShell' : 'a terminal'} on the computer your agents work on. It installs Skein Connect, opens this page in the browser, and asks for the folder with your projects.`}
        </Secret>
      )}
      <WhereToType system={system} />
      {/^(localhost|127\.|\[::1\])/.test(window.location.hostname) && (
        <small class="quiet">
          This address only works on the computer that runs Skein Server. For another one, open this page with the address of
          that computer instead of localhost.
        </small>
      )}
      <details>
        <summary>No browser on that computer, or its Skein does not know “setup”?</summary>
        <div class="stack">
          <p class="card-subtitle">
            Connect it with a one-time code. Run this in the folder of your project. Skein then says what comes next.
          </p>
          {code ? (
            <Secret label="With a code" value={code}>
              Works once, for 10 minutes.
            </Secret>
          ) : (
            <button type="button" class="btn" onClick={() => void makeCode()}>
              Get a code
            </button>
          )}
          {error && (
            <div class="warning-banner" role="alert">
              {error}
            </div>
          )}
        </div>
      </details>
    </div>
  );
}

/** Last step of the setup. It comes back at the next sign-in until the owner has finished or skipped it. */
export function ComputerStep({ onDone }: { onDone: () => void }) {
  const [computer, setComputer] = useState<Computer | null>(null);
  const [agent, setAgent] = useState<Agent | null>(null);
  /** Agents the computer has. A message starts none of them until the owner turns it on. */
  const [found, setFound] = useState<Agent[]>([]);
  const [error, setError] = useState('');
  const project = computer?.projects[0]?.slug;

  useEffect(() => {
    let stopped = false;
    const look = async () => {
      const mine = (await api.listComputers()).computers.filter((c) => !c.agent_in);
      const best = mine.find((c) => c.projects.length && c.online) || mine.find((c) => c.projects.length) || mine[0];
      const slug = best?.projects[0]?.slug;
      const roster = slug ? toAgents((await api.listProjectAgents(slug)).agents || []) : [];
      if (stopped) return;
      setError('');
      setComputer(best || null);
      setAgent(roster.find((a) => a.reach !== 'waits') || null);
      setFound(roster.filter((a) => a.off));
    };
    const tick = () => void look().catch((err) => !stopped && setError(signInError(err)));
    tick();
    const timer = window.setInterval(tick, 3000);
    return () => {
      stopped = true;
      window.clearInterval(timer);
    };
  }, []);

  async function finish(hello?: Agent) {
    try {
      // A folder that was opened by hand can belong to a project the Hub has never heard of.
      if (project && !(await api.listProjects()).projects.some((p) => p.slug === project)) {
        await api.createProject({ slug: project, name: project });
      }
      await api.setupComputerDone();
    } catch (err) {
      return setError(signInError(err));
    }
    if (project) window.history.replaceState({}, '', `/?view=home&project=${encodeURIComponent(project)}`);
    if (project && hello) {
      sessionStorage.setItem(`skein_draft_${project}`, 'Say hello in one sentence, and tell me which folder you are in.');
      sessionStorage.setItem(`skein_to_${project}`, hello.id);
    }
    onDone();
  }

  return (
    <GatePage part="computer">
      <section class="card stack memory-setup">
        <div>
          <p class="card-subtitle">Step 5 of 5</p>
          <h1 class="card-title" tabIndex={-1} autofocus>
            Connect your computer
          </h1>
          <p class="card-subtitle">
            Your Skein is the room your agents share. Skein Connect is a small program on your computer: it wakes your agents
            when a message comes in, and opens the project folders you pick. It calls your Skein, so no port is opened.
          </p>
        </div>
        {!computer && <ComputerCommand />}
        <ol class="connect-steps" aria-live="polite">
          <li class={computer ? 'done' : 'now'}>
            {computer ? `${computer.name} is connected` : 'Waiting for your computer'}
          </li>
          <li class={project ? 'done' : computer ? 'now' : ''}>
            {project
              ? `Open to your agents: ${computer!.projects.map((p) => p.slug).join(', ')}`
              : 'Pick your projects in the terminal'}
          </li>
          <li class={agent ? 'now' : ''}>
            {agent || !project
              ? 'Wake an agent with a message'
              : found.length
                ? `Found ${found.map((a) => a.name).join(', ')}. Skein starts none of them until you say so: in the chat you tick the ones a message may start`
                : 'No AI tool was found there yet. The terminal says why'}
          </li>
        </ol>
        {error && (
          <div class="warning-banner" role="alert">
            {error}
          </div>
        )}
        {agent && (
          <button type="button" class="btn btn-primary" onClick={() => void finish(agent)}>
            Say hello to {agent.name}
          </button>
        )}
        <div class="skip">
          <button type="button" class="btn btn-sm btn-ghost" onClick={() => void finish()}>
            {project ? 'Open Skein' : 'Skip for now'}
          </button>
          {!project && (
            <small class="quiet">
              Chat and memory work without it. But messages cannot wake your agents until you connect a computer under
              Settings, Computers.
            </small>
          )}
        </div>
      </section>
    </GatePage>
  );
}

/** `skein setup` and `skein login` open this page. The code goes back to this computer only. */
export function ApproveComputer({ request, user }: { request: ConnectRequest; user?: UserSummary }) {
  const [error, setError] = useState('');
  const [busy, setBusy] = useState(false);

  async function answer(connect: boolean) {
    setBusy(true);
    setError('');
    try {
      const code = connect ? (await api.createComputerCode()).code : undefined;
      forgetConnectRequest();
      window.location.assign(answerAddress(request, window.location.origin, code));
    } catch (err) {
      setError(signInError(err));
      setBusy(false);
    }
  }

  return (
    <GatePage part="approve">
      <section class="card stack memory-setup">
        <div>
          <h1 class="card-title" tabIndex={-1} autofocus>
            Connect this computer?
          </h1>
          <p class="card-subtitle">
            {request.name ? <strong>{request.name}</strong> : 'This computer'} wants to join{' '}
            <strong>{window.location.host}</strong>
            {user && (
              <>
                {' '}
                as <strong>{user.name}</strong>
              </>
            )}
            .
          </p>
        </div>
        <p>
          Messages can then wake AI agents there, only in the folders you open on that computer. They can read these
          folders, and change files only if you allow it there.
        </p>
        <p class="card-subtitle">Did you not just start Skein on this computer yourself? Then do not connect.</p>
        {error && (
          <div class="warning-banner" role="alert">
            {error}
          </div>
        )}
        <div class="pill-row">
          <button type="button" class="btn btn-primary" disabled={busy} onClick={() => void answer(true)}>
            Connect this computer
          </button>
          <button type="button" class="btn" disabled={busy} onClick={() => void answer(false)}>
            Do not connect
          </button>
        </div>
      </section>
    </GatePage>
  );
}
