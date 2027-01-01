import { useEffect, useState } from 'preact/hooks';
import { App } from '../App';
import { ApiError, api } from '../api';
import { expiresIn, findInvite, getInvite, setGuest, setInvite } from '../guest';
import type { AuthInfo, GuestSession } from '../types';
import { copyText } from '../utils';
import { GatePage, PasswordField, SignInPage, signInError } from './Gate';
import { Dialog, DialogHeader } from './ui';

/** Everything under /join: asks for a key if there is none, then opens the one shared project. */
export function GuestRoom() {
  const [session, setSession] = useState<GuestSession | null>(null);
  const [key, setKey] = useState('');
  const [error, setError] = useState('');
  const [busy, setBusy] = useState(true);
  const [invited, setInvited] = useState<{ token: string; auth: AuthInfo } | null>(null);

  function leave(message: string) {
    setInvite('');
    setGuest(null);
    setSession(null);
    setError(message);
  }

  async function join(token: string) {
    setBusy(true);
    setError('');
    const resume = token === getInvite();
    setInvite(token);
    try {
      const joined = await api.guestSession(resume);
      setGuest(joined);
      setSession(joined);
    } catch (err) {
      // Only a refusal ends the visit. After a network error the same key can be tried again.
      if (err instanceof ApiError && err.status === 401) leave(err.message);
      else if (err instanceof ApiError && err.code === 'ERR:HUB_PAUSED') setError(signInError(err));
      else setError('Could not reach the Hub. Check your connection and try again.');
      setKey(token);
    } finally {
      setBusy(false);
    }
  }

  /** A new invite makes an account, if this Hub has them. */
  async function open(token: string) {
    const auth = await api.info().then((i) => i.auth, () => undefined);
    if (!auth) return join(token);
    setInvited({ token, auth });
  }

  useEffect(() => {
    const fromUrl = findInvite(window.location.pathname + window.location.hash);
    // The key must not stay in the address bar, the history or a screenshot.
    window.history.replaceState({}, '', `/join${window.location.search}`);
    const token = fromUrl || getInvite();
    if (fromUrl) void open(fromUrl);
    else if (token) void join(token);
    else setBusy(false);

    const onEnded = (e: Event) => leave((e as CustomEvent<string>).detail);
    window.addEventListener('skein-guest-ended', onEnded);
    return () => window.removeEventListener('skein-guest-ended', onEnded);
  }, []);

  if (session) return <App />;
  if (invited) return <JoinPage token={invited.token} auth={invited.auth} />;

  return (
    <GatePage>
      <form
        class="card"
        onSubmit={(e) => {
          e.preventDefault();
          const token = findInvite(key);
          if (token) void open(token);
          else setError('That does not look like a guest key. It starts with skn_inv_.');
        }}
      >
        <h1 class="card-title">Join a Skein project</h1>
        <p class="card-subtitle">Paste the guest key or link your friend sent you.</p>
        <div class="field">
          <label for="guest-key">Guest key</label>
          <input
            id="guest-key"
            class="input mono"
            type="password"
            autocomplete="off"
            value={key}
            onInput={(e) => setKey((e.target as HTMLInputElement).value)}
          />
        </div>
        {error && (
          <div class="warning-banner" role="alert">
            {error}
          </div>
        )}
        <button type="submit" class="btn btn-primary" disabled={busy || !key.trim()}>
          {busy ? 'Joining…' : 'Join'}
        </button>
      </form>
    </GatePage>
  );
}

/** An invite is accepted by making an account, or with the account someone already has here. */
function JoinPage({ token, auth: first }: { token: string; auth: AuthInfo }) {
  const [auth, setAuth] = useState(first);
  const [signingIn, setSigningIn] = useState(false);
  const [name, setName] = useState('');
  const [password, setPassword] = useState('');
  const [error, setError] = useState('');
  const [busy, setBusy] = useState(false);
  const known = auth.state === 'signed_in';

  async function act(run: () => Promise<string>) {
    setBusy(true);
    setError('');
    try {
      window.location.assign(await run());
    } catch (err) {
      setError(signInError(err));
      setBusy(false);
    }
  }

  if (signingIn && !known) {
    // Other ways than a password lead away from this page and would lose the invite.
    return <SignInPage auth={{ ...auth, providers: [] }} onDone={() => setAuth({ ...auth, state: 'signed_in' })} />;
  }

  return (
    <GatePage part={known ? 'known' : 'new'}>
      <form
        class="card"
        onSubmit={(e) => {
          e.preventDefault();
          void act(async () => {
            const { project } = await api.acceptInvite(known ? { token } : { token, name: name.trim(), password });
            return `/?project=${encodeURIComponent(project)}`;
          });
        }}
      >
        <div>
          <h1 class="card-title">You are invited to a project</h1>
          <p class="card-subtitle">
            {known
              ? 'It will be added to your account.'
              : 'Create an account to join. You use it to come back later, the link works only for joining.'}
          </p>
        </div>
        {!known && (
          <>
            {auth.providers
              .filter((p) => p.mode === 'oauth')
              .map((p) => (
                <button
                  key={p.id}
                  type="button"
                  class="btn"
                  disabled={busy}
                  onClick={() => void act(async () => (await api.acceptInviteWith(token, p.id)).url)}
                >
                  Join with {p.name}
                </button>
              ))}
            <div class="field">
              <label for="join-name">Name</label>
              <input
                id="join-name"
                class="input"
                autocomplete="username"
                maxLength={40}
                autofocus
                value={name}
                onInput={(e) => setName((e.target as HTMLInputElement).value)}
              />
            </div>
            <PasswordField id="join-password" label="Password" value={password} onInput={setPassword} fresh />
          </>
        )}
        {error && (
          <div class="warning-banner" role="alert">
            {error}
          </div>
        )}
        <button
          type="submit"
          class="btn btn-primary"
          disabled={busy || (!known && (!name.trim() || password.length < 12))}
        >
          {busy ? 'Joining…' : 'Join'}
        </button>
        {!known && (
          <button type="button" class="btn btn-sm btn-ghost" onClick={() => setSigningIn(true)}>
            I already have an account here
          </button>
        )}
      </form>
    </GatePage>
  );
}

export function GuestBanner({ session }: { session: GuestSession }) {
  const [, tick] = useState(0);
  useEffect(() => {
    const timer = window.setInterval(() => tick((n) => n + 1), 60_000);
    return () => window.clearInterval(timer);
  }, []);
  return (
    <div class="guest-banner" role="status">
      You are a guest here, {session.label}. Your access {session.expires_at ? expiresIn(session.expires_at) : 'does not expire'}.
    </div>
  );
}

export function GuestConnectModal({
  session,
  onClose,
  onNotify,
}: {
  session: GuestSession;
  onClose: () => void;
  onNotify: (msg: string, kind?: 'ok' | 'error' | 'info') => void;
}) {
  const config = JSON.stringify({ mcpServers: { skein: { url: session.mcp_http_url } } }, null, 2);
  const blocks = [
    { label: 'Prompt for your agent', text: session.friend_prompt },
    { label: 'Settings for apps with a settings file (they call it MCP servers)', text: config },
    { label: 'Instructions page', text: session.connect_url },
  ];
  return (
    <Dialog label="Connect my agent" onClose={onClose}>
      <DialogHeader
        title="Connect my agent"
        subtitle={`Paste the prompt into Claude, Codex, Gemini or Grok Build (formerly Cursor). Your agent gets the same access as you, only in ${session.project_name}.`}
        onClose={onClose}
      />
        {blocks.map((b) => (
          <div key={b.label} style="margin-bottom:14px">
            <div class="card-header" style="margin-bottom:6px">
              <strong>{b.label}</strong>
              <button
                type="button"
                class="btn btn-sm btn-primary"
                onClick={async () => {
                  const ok = await copyText(b.text);
                  onNotify(ok ? 'Copied' : 'Select the text and copy it', ok ? 'ok' : 'info');
                }}
              >
                Copy
              </button>
            </div>
            <pre class="prompt-box">{b.text}</pre>
          </div>
        ))}
        <div class="warning-banner">These contain your guest key. Do not post or commit them.</div>
    </Dialog>
  );
}
