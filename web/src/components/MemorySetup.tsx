import { useEffect, useState } from 'preact/hooks';
import { api } from '../api';
import type { MemoryComputer, MemoryConfig, ServerModel } from '../types';
import { formatBytes } from '../utils';
import { GatePage, signInError } from './Gate';
import { InstallSkein, Secret } from './ui';

/** Whether this Hub runs on a machine of its owner, which can run a model too. */
export const OWN_SERVER = true;

const KEY_PROVIDERS = [
  { id: 'anthropic', label: 'Anthropic (Claude)', keys: 'https://platform.claude.com/settings/keys' },
  { id: 'openai', label: 'OpenAI (ChatGPT)', keys: 'https://platform.openai.com/api-keys' },
  { id: 'gemini', label: 'Google Gemini', keys: 'https://aistudio.google.com/apikey' },
  { id: 'openrouter', label: 'OpenRouter', keys: 'https://openrouter.ai/settings/keys' },
  { id: 'opencode', label: 'OpenCode', keys: 'https://opencode.ai/console' },
  { id: 'lmstudio', label: 'Another address', keys: '' },
];

const WAYS = [
  ...(OWN_SERVER
    ? [{ id: 'server', label: 'This server', hint: 'Free, and the notes never leave it. Skein downloads the model for you.' }]
    : []),
  {
    id: 'computer',
    label: 'My computer',
    hint: 'Skein checks whether it can run a free model. Claude Code or Codex work too, with the plan you already have there.',
  },
  { id: 'key', label: 'An API key', hint: 'For Claude, ChatGPT, Gemini, OpenRouter, OpenCode and others. You pay them for what the notes use.' },
];

/** Fourth step of the setup. It comes back at the next sign-in until the owner has chosen. */
export function MemorySetup({ onDone }: { onDone: () => void }) {
  const [way, setWay] = useState(WAYS[0].id);
  const [ready, setReady] = useState(false);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState('');

  async function skip() {
    try {
      await api.updateMemoryConfig({ provider: 'deterministic' });
      onDone();
    } catch (err) {
      setError(signInError(err));
    }
  }

  return (
    <GatePage part="memory">
      <section class="card stack memory-setup">
        <div>
          <p class="card-subtitle">Step 4 of 5</p>
          <h1 class="card-title" tabIndex={-1} autofocus>
            Give your agents a memory
          </h1>
          <p class="card-subtitle">
            While your agents work, a small AI model writes short notes. That way Claude knows tomorrow what Codex did
            today.{WAYS.length > 1 && ' Where should this model run?'}
          </p>
        </div>
        {WAYS.length > 1 && (
          <fieldset class="plain stack" disabled={loading || ready}>
            <legend class="visually-hidden">Where the model runs</legend>
            {WAYS.map((w) => (
              <label class="switch-row" key={w.id}>
                <input type="radio" name="memory-way" checked={way === w.id} onChange={() => setWay(w.id)} />
                <span>
                  {w.label}
                  <small class="quiet">{w.hint}</small>
                </span>
              </label>
            ))}
          </fieldset>
        )}
        {way === 'server' && <OwnServerModel onLoading={setLoading} onReady={() => setReady(true)} />}
        {way === 'computer' && <ComputerModel onReady={() => setReady(true)} />}
        {way === 'key' && <KeyForm ready={ready} onReady={() => setReady(true)} />}
        {error && (
          <div class="warning-banner" role="alert">
            {error}
          </div>
        )}
        {ready || loading ? (
          <button type="button" class="btn btn-primary" onClick={onDone}>
            Continue
          </button>
        ) : (
          <div class="skip">
            <button type="button" class="btn btn-sm btn-ghost" onClick={() => void skip()}>
              Skip for now
            </button>
            <small class="quiet">
              Skein then writes simpler notes by fixed rules, without AI. You can change this in Settings, Brain.
            </small>
          </div>
        )}
      </section>
    </GatePage>
  );
}

/** Finds Ollama on the machine of the Hub and has it download a model. */
export function OwnServerModel({ onLoading, onReady }: { onLoading?: (yes: boolean) => void; onReady: () => void }) {
  const [now, setNow] = useState<ServerModel | null>(null);
  const [started, setStarted] = useState(false);
  const [error, setError] = useState('');
  const download = now?.download;
  const loading = !!download && !download.done && !download.error;
  const done = started && !!download?.done;

  useEffect(() => {
    if (done) return;
    let stopped = false;
    let timer = 0;
    const look = () =>
      api
        .serverModel()
        .then((next) => {
          if (stopped) return;
          setNow(next);
          setError('');
          // Also when this page was closed during the download and opened again.
          if (next.download && !next.download.done && !next.download.error) setStarted(true);
        })
        .catch((err) => !stopped && setError(signInError(err)))
        .finally(() => {
          if (!stopped) timer = window.setTimeout(look, 2000);
        });
    void look();
    return () => {
      stopped = true;
      window.clearTimeout(timer);
    };
  }, [done]);

  useEffect(() => onLoading?.(loading), [loading]);
  useEffect(() => {
    if (done) onReady();
  }, [done]);

  async function start() {
    setError('');
    try {
      setNow(await api.useServerModel());
      setStarted(true);
    } catch (err) {
      setError(signInError(err));
    }
  }

  const problem = error || (started && download?.error) || '';
  return (
    <div class="stack" aria-live="polite">
      {!now && !error && <p class="card-subtitle">Checking what this server can run…</p>}
      {now && !loading && !done && (
        <p>
          Checked this server: {now.machine}, {now.threads} processor threads.{' '}
          {!now.model ? (
            'That is too little for a model next to Skein. Nothing was downloaded. Let one of your computers write the notes, or use an API key.'
          ) : now.in_use ? (
            <>
              <strong>{now.model}</strong> writes the notes here.
            </>
          ) : now.download_bytes ? (
            <>
              <strong>{now.model}</strong> should run well on it. It is a download of {formatBytes(now.download_bytes)}.
            </>
          ) : (
            <>
              <strong>{now.model}</strong> is already there.
            </>
          )}
        </p>
      )}
      {now?.model && !now.ollama && <InstallOllama docker={now.docker} />}
      {now?.model && now.ollama && !now.in_use && !loading && !done && (
        <>
          <button type="button" class="btn btn-primary" onClick={() => void start()}>
            {problem ? 'Try again' : now.download_bytes ? 'Download and use it' : 'Use it'}
          </button>
        </>
      )}
      {loading && (
        <div>
          <div class="progress-track">
            <div
              class="progress-fill"
              style={{ width: `${download.total ? (100 * download.completed) / download.total : 0}%` }}
            />
          </div>
          <p class="card-subtitle">
            {now?.download_bytes
              ? `${formatBytes(download.completed)} of ${formatBytes(download.total)}. `
              : `${download.model} writes a test note. The first one can take a few minutes. `}
            You can open Skein meanwhile, the server finishes this by itself.
          </p>
        </div>
      )}
      {done && <div class="info-banner">It works. {download?.model} writes the notes from now on.</div>}
      {problem && (
        <div class="warning-banner" role="alert">
          {problem}
        </div>
      )}
    </div>
  );
}

/** Lets a model on a computer of the owner write the notes. The computer calls the Hub, never the other way. */
export function ComputerModel({ onReady }: { onReady: () => void }) {
  const [ready, setReady] = useState<MemoryComputer[] | null>(null);
  const [command, setCommand] = useState('');
  const [used, setUsed] = useState<MemoryComputer | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState('');

  useEffect(() => {
    if (used) return;
    const look = () =>
      api.memoryComputers().then(
        (r) => setReady(r.computers),
        (err) => setError(signInError(err))
      );
    void look();
    const timer = window.setInterval(look, 3000);
    return () => window.clearInterval(timer);
  }, [used]);

  async function makeCommand() {
    try {
      const code = await api.createComputerCode();
      setCommand(`${code.command} --memory`);
      window.setTimeout(() => setCommand(''), code.expires_in * 1000);
    } catch (err) {
      setError(signInError(err));
    }
  }

  async function use(computer: MemoryComputer) {
    setBusy(true);
    setError('');
    const choice = { provider: 'computer', computer: computer.runner_id };
    try {
      const test = await api.testMemoryConnection(choice);
      if (!test.ok) return setError(test.detail);
      await api.updateMemoryConfig(choice);
      setUsed(computer);
      onReady();
    } catch (err) {
      setError(signInError(err));
    } finally {
      setBusy(false);
    }
  }

  if (used)
    return (
      <div class="info-banner">
        It works. {used.name} writes the notes with {used.model}, as long as it is on. Otherwise fixed rules write them.
      </div>
    );
  return (
    <div class="stack" aria-live="polite">
      {ready?.map((c) => (
        <div key={c.runner_id}>
          <button type="button" class="btn btn-primary" disabled={busy} onClick={() => void use(c)}>
            {busy ? 'Writing a test note…' : `Use ${c.name} with ${c.model}`}
          </button>
          {c.about && <p class="card-subtitle">{c.about}</p>}
        </div>
      ))}
      {ready && !ready.length && (
        <>
          <p>
            Run one command on your computer. It connects the computer to this Skein, looks at its memory, processor and
            graphics card, and offers a free AI model that fits. You can also choose Claude Code or Codex there. Your
            sign-in stays on that computer.
          </p>
          {command ? (
            <Secret label="Command" value={command}>
              Works once, for 10 minutes. This page notices when the computer is ready.
            </Secret>
          ) : (
            <button type="button" class="btn" onClick={() => void makeCommand()}>
              Get the command
            </button>
          )}
          <p class="card-subtitle">
            Is it connected already? Then <code>skein runner memory on</code> is enough. Skein Connect is not on it yet?{' '}
            <InstallSkein />.
          </p>
        </>
      )}
      {error && (
        <div class="warning-banner" role="alert">
          {error}
        </div>
      )}
    </div>
  );
}

function InstallOllama({ docker }: { docker: boolean }) {
  if (!docker) {
    return (
      <p>
        The model needs Ollama, a free program that runs AI models. Get it from{' '}
        <a href="https://ollama.com/download" target="_blank" rel="noreferrer">
          ollama.com
        </a>{' '}
        and start it. This page notices when it runs.
      </p>
    );
  }
  return (
    <>
      <p>
        The model needs Ollama, a free program that runs AI models. This command puts it next to Skein. It downloads
        several GB, and this page notices when it runs.
      </p>
      <Secret label="Command" value="docker compose --profile ollama up -d">
        Type it in a terminal, in the folder with Skein's docker-compose.yml.
      </Secret>
      <p class="card-subtitle">
        With Portainer: add the variable <code>COMPOSE_PROFILES</code> with the value <code>ollama</code> to the stack,
        then update the stack.
      </p>
      <details>
        <summary>I have Ollama on this computer already</summary>
        <p class="card-subtitle">
          With Docker Desktop on a Mac or on Windows, start it, and this page finds it. On Linux, Docker cannot reach it.
          The command above is the easy way there: Skein gets an Ollama of its own, and yours stays as it is. You can
          also{' '}
          <a
            href="https://github.com/paulsperfectpc/Skein/blob/main/docs/OLLAMA_SETUP.md#docker"
            target="_blank"
            rel="noreferrer"
          >
            let Docker use yours
          </a>
          .
        </p>
      </details>
    </>
  );
}

function KeyForm({ ready, onReady }: { ready: boolean; onReady: () => void }) {
  const [cfg, setCfg] = useState<MemoryConfig | null>(null);
  const [provider, setProvider] = useState(KEY_PROVIDERS[0]);
  const [key, setKey] = useState('');
  const [address, setAddress] = useState('');
  const [model, setModel] = useState('');
  const [error, setError] = useState('');
  const [busy, setBusy] = useState(false);
  const other = provider.id === 'lmstudio';
  const models = (!other && cfg?.provider_presets?.[provider.id]?.models) || [];

  useEffect(() => {
    api.getMemoryConfig().then(setCfg, (err) => setError(signInError(err)));
  }, []);

  async function save(e: Event) {
    e.preventDefault();
    setBusy(true);
    setError('');
    const choice = {
      provider: provider.id,
      base_url: other ? address.trim() : cfg?.provider_presets?.[provider.id]?.default_base_url,
      model: model.trim() || models[0],
      reasoning_effort: 'off' as const,
      api_key: key.trim() || undefined,
    };
    try {
      const test = await api.testMemoryConnection(choice);
      if (!test.ok) return setError(test.detail);
      await api.updateMemoryConfig(choice);
      setKey('');
      onReady();
    } catch (err) {
      setError(signInError(err));
    } finally {
      setBusy(false);
    }
  }

  if (ready) return <div class="info-banner">It works. {model.trim() || models[0]} writes the notes from now on.</div>;
  return (
    <form class="stack" onSubmit={save}>
      <div class="field">
        <label for="memory-provider">Provider</label>
        <select
          id="memory-provider"
          class="select"
          value={provider.id}
          onChange={(e) => {
            setProvider(KEY_PROVIDERS.find((p) => p.id === (e.target as HTMLSelectElement).value)!);
            setKey('');
            setModel('');
            setError('');
          }}
        >
          {KEY_PROVIDERS.map((p) => (
            <option key={p.id} value={p.id}>
              {p.label}
            </option>
          ))}
        </select>
      </div>
      {other && (
        <div class="field">
          <label for="memory-address">Address</label>
          <input
            id="memory-address"
            class="input"
            type="url"
            placeholder="https://models.example.com/v1"
            value={address}
            onInput={(e) => setAddress((e.target as HTMLInputElement).value)}
          />
          <small class="quiet">Any server that speaks the OpenAI format, such as LM Studio or Ollama with /v1 at the end.</small>
        </div>
      )}
      <div class="field">
        <label for="memory-key">{other ? 'API key, if it needs one' : 'API key'}</label>
        <input
          id="memory-key"
          class="input"
          type="password"
          autocomplete="off"
          value={key}
          onInput={(e) => setKey((e.target as HTMLInputElement).value)}
        />
        <small class="quiet">
          Stored encrypted and never shown again.{' '}
          {provider.keys && (
            <a href={provider.keys} target="_blank" rel="noreferrer">
              Get a key
            </a>
          )}
        </small>
      </div>
      <div class="field">
        <label for="memory-model">Model</label>
        <input
          id="memory-model"
          class="input"
          list="memory-setup-models"
          placeholder={models[0]}
          value={model}
          onInput={(e) => setModel((e.target as HTMLInputElement).value)}
        />
        <datalist id="memory-setup-models">
          {models.map((m) => (
            <option key={m} value={m} />
          ))}
        </datalist>
        {!other && <small class="quiet">Leave it empty for {models[0]}. It is small and cheap, which is enough for notes.</small>}
      </div>
      {error && (
        <div class="warning-banner" role="alert">
          {error}
        </div>
      )}
      <button
        type="submit"
        class="btn btn-primary"
        disabled={busy || !cfg || (other ? !address.trim() || !model.trim() : !key.trim() && !cfg.api_keys_configured?.[provider.id])}
      >
        {busy ? 'Writing a test note…' : 'Test and use it'}
      </button>
    </form>
  );
}
