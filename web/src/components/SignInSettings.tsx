import type { ComponentChildren } from 'preact';
import { useEffect, useState } from 'preact/hooks';
import { api } from '../api';
import type { SignInProvider } from '../types';
import { copyText, formatTimeAgo } from '../utils';
import { signInError } from './Gate';

type Notify = (msg: string, kind?: 'ok' | 'error' | 'info') => void;

/** Where to register, then each step. `R` stands for the return address, `H` for the address of this Hub. */
const GUIDES: Record<SignInProvider['id'], { url: string; place: string; steps: (p: SignInProvider) => string[] }> = {
  github: {
    url: 'https://github.com/settings/applications/new',
    place: 'Register an app at GitHub',
    steps: (p) => [
      'Application name: Skein. Homepage URL: H',
      'Authorization callback URL: R',
      ...(p.mode === 'device'
        ? ['Tick Enable Device Flow, then press Register application.', 'Copy the Client ID into the field below. No secret is needed.']
        : ['Press Register application and copy the Client ID into the field below.', 'Press Generate a new client secret and copy it, too. GitHub shows it only once.']),
    ],
  },
  google: {
    url: 'https://console.cloud.google.com/auth/clients',
    place: 'Open Clients in the Google Auth Platform',
    steps: () => [
      'Choose or create a project. The first time, Google asks for an app name and your email. Choose External as the audience.',
      'Press Create client and choose Web application.',
      'Under Authorized redirect URIs, press Add URI and enter: R',
      'Press Create and copy the client ID and the client secret into the fields below.',
    ],
  },
  microsoft: {
    url: 'https://entra.microsoft.com/#view/Microsoft_AAD_RegisteredApps/ApplicationsListBlade',
    place: 'Open App registrations in Microsoft Entra',
    steps: () => [
      'Press New registration. Name: Skein. For your own company, choose the single tenant option.',
      'Redirect URI: choose Web and enter: R',
      'Press Register. Copy the Application (client) ID and the Directory (tenant) ID into the fields below.',
      'Open Certificates & secrets, press New client secret, and copy the text under Value, not the Secret ID.',
      'The secret expires. Put the date in your calendar, because nobody can sign in with Microsoft after it.',
    ],
  },
};

const fillIn = (step: string, p: SignInProvider, home: string) => step.replace(/\bR$/, p.return_url).replace(/\bH$/, home);

export function SignInSettings({ onNotify }: { onNotify: Notify }) {
  const [providers, setProviders] = useState<SignInProvider[] | null>(null);
  const [home, setHome] = useState('');
  const [tested] = useState(() => new URLSearchParams(window.location.search).get('tested'));

  useEffect(() => {
    api.getSignInSettings().then(
      (s) => {
        setProviders(s.providers);
        setHome(s.public_url || window.location.origin);
      },
      (err) => onNotify(signInError(err), 'error')
    );
  }, []);

  return (
    <>
      <section class="card">
        <h2 class="card-title">Sign-in</h2>
        <p class="card-subtitle">
          The standard way is a name and a password. The name can be an email address. It works everywhere and needs no
          setup.
        </p>
        <p class="card-subtitle">
          GitHub, Google and Microsoft are extra. Google and Microsoft need an address for this Skein with your own domain
          and HTTPS, which you enter under Access from outside. GitHub also works without one, but then only in your own
          network. Only people you invited get in, whichever way they use.
        </p>
      </section>
      {providers?.map((p) => (
        <Provider
          key={p.id}
          provider={p}
          home={home}
          open={p.id === tested}
          onNotify={onNotify}
          onSaved={(saved) => setProviders((all) => all!.map((x) => (x.id === saved.id ? saved : x)))}
        />
      ))}
    </>
  );
}

function status(p: SignInProvider): ComponentChildren {
  if (!p.enabled) return p.needs_https ? 'Needs an HTTPS address' : 'Off';
  if (!p.last_test) return 'On, not tested yet';
  return p.last_test.ok ? 'On, tested' : <span class="error-text">On, but the last test failed</span>;
}

function Provider({
  provider: p,
  home,
  open,
  onNotify,
  onSaved,
}: {
  provider: SignInProvider;
  home: string;
  open: boolean;
  onNotify: Notify;
  onSaved: (p: SignInProvider) => void;
}) {
  const [enabled, setEnabled] = useState(p.enabled);
  const [clientId, setClientId] = useState(p.client_id);
  const [secret, setSecret] = useState('');
  const [tenant, setTenant] = useState(p.tenant);
  const [busy, setBusy] = useState(false);
  const guide = GUIDES[p.id];
  const steps = guide.steps(p).map((s) => fillIn(s, p, home));
  const usesSecret = p.mode !== 'device';
  const changed = enabled !== p.enabled || clientId.trim() !== p.client_id || !!secret || tenant.trim() !== p.tenant;
  const complete = !!clientId.trim() && (!usesSecret || p.secret_set || !!secret) && (p.id !== 'microsoft' || !!tenant.trim());

  async function act(run: () => Promise<void>) {
    setBusy(true);
    try {
      await run();
    } catch (err) {
      onNotify(signInError(err), 'error');
    } finally {
      setBusy(false);
    }
  }

  const copy = async (text: string, what: string) => {
    const ok = await copyText(text);
    onNotify(ok ? `Copied ${what}` : 'Copying is blocked here. Select the text instead.', ok ? 'ok' : 'info');
  };

  const prompt = `Help me set up signing in with ${p.name} for Skein, a server I run myself at ${home}. Guide me one step at a time and wait until I say that I am done. Never ask me to paste the client secret into this chat.

Start here: ${guide.url}
${steps.map((s, i) => `${i + 1}. ${s}`).join('\n')}

Afterwards I enter the values in Skein, under Settings, Sign-in, and press Test.`;

  return (
    <details class="card provider" open={open}>
      <summary>
        <strong>{p.name}</strong>
        <span class="quiet">{status(p)}</span>
      </summary>
      {p.needs_https ? (
        <div class="warning-banner">
          {p.name} only works when this Skein has an address with a domain and HTTPS, like https://skein.example.com. Set
          that up first. Until then, use a password{p.id === 'github' ? '' : ' or GitHub'}.
        </div>
      ) : (
        <form
          class="stack"
          onSubmit={(e) => {
            e.preventDefault();
            void act(async () => {
              const { provider } = await api.saveProvider(p.id, {
                enabled,
                client_id: clientId.trim(),
                secret: secret.trim() || undefined,
                tenant: p.id === 'microsoft' ? tenant.trim() : undefined,
              });
              setSecret('');
              onSaved(provider);
              onNotify(provider.enabled ? `Saved. Press Test to see if ${p.name} accepts it.` : 'Saved', 'ok');
            });
          }}
        >
          {p.last_test && (
            <div class={p.last_test.ok ? 'info-banner' : 'warning-banner'} role="status">
              {p.last_test.ok ? 'The test worked' : `The test failed: ${p.last_test.message}`},{' '}
              {formatTimeAgo(p.last_test.at)}
            </div>
          )}
          <ol class="steps">
            <li>
              <a href={guide.url} target="_blank" rel="noreferrer">
                {guide.place}
              </a>
            </li>
            {steps.map((s) => (
              <li key={s}>{s}</li>
            ))}
          </ol>
          <div class="pill-row">
            <button type="button" class="btn btn-sm" onClick={() => void copy(p.return_url, 'the return address')}>
              Copy return address
            </button>
            <button type="button" class="btn btn-sm" onClick={() => void copy(prompt, 'the prompt')}>
              Copy a prompt for your AI
            </button>
          </div>
          <div class="form-grid">
            <label class="field">
              <span>Client ID</span>
              <input
                class="input mono"
                autocomplete="off"
                spellcheck={false}
                value={clientId}
                onInput={(e) => setClientId((e.target as HTMLInputElement).value)}
              />
            </label>
            {usesSecret && (
              <label class="field">
                <span>Client secret</span>
                <input
                  class="input mono"
                  type="password"
                  autocomplete="off"
                  placeholder={p.secret_set ? 'Saved. Leave empty to keep it.' : ''}
                  value={secret}
                  onInput={(e) => setSecret((e.target as HTMLInputElement).value)}
                />
              </label>
            )}
            {p.id === 'microsoft' && (
              <label class="field">
                <span>Tenant ID. "common" allows every Microsoft account.</span>
                <input
                  class="input mono"
                  autocomplete="off"
                  spellcheck={false}
                  value={tenant}
                  onInput={(e) => setTenant((e.target as HTMLInputElement).value)}
                />
              </label>
            )}
          </div>
          <label class="switch-row">
            <input
              type="checkbox"
              checked={enabled}
              onChange={(e) => setEnabled((e.target as HTMLInputElement).checked)}
            />
            <span>Allow signing in with {p.name}</span>
          </label>
          <div class="pill-row form-end">
            <button
              type="button"
              class="btn"
              disabled={busy || changed || !complete}
              onClick={() => void act(async () => window.location.assign((await api.testProvider(p.id)).url))}
            >
              Test
            </button>
            <button type="submit" class="btn btn-primary" disabled={busy || !changed || (enabled && !complete)}>
              Save
            </button>
          </div>
        </form>
      )}
    </details>
  );
}
