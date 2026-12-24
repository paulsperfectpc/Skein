import { useEffect, useState } from 'preact/hooks';
import { App } from '../App';
import { ApiError, api } from '../api';
import { expiresIn, findInvite, getInvite, setGuest, setInvite } from '../guest';
import type { GuestSession } from '../types';
import { copyText } from '../utils';

/** Everything under /join: asks for a key if there is none, then opens the one shared project. */
export function GuestRoom() {
  const [session, setSession] = useState<GuestSession | null>(null);
  const [key, setKey] = useState('');
  const [error, setError] = useState('');
  const [busy, setBusy] = useState(true);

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
      else setError('Could not reach the Hub. Check your connection and try again.');
      setKey(token);
    } finally {
      setBusy(false);
    }
  }

  useEffect(() => {
    const fromUrl = findInvite(window.location.pathname);
    // The key must not stay in the address bar, the history or a screenshot.
    window.history.replaceState({}, '', `/join${window.location.search}`);
    const token = fromUrl || getInvite();
    if (token) void join(token);
    else setBusy(false);

    const onEnded = (e: Event) => leave((e as CustomEvent<string>).detail);
    window.addEventListener('skein-guest-ended', onEnded);
    return () => window.removeEventListener('skein-guest-ended', onEnded);
  }, []);

  if (session) return <App />;

  return (
    <main class="guest-gate">
      <form
        class="card"
        onSubmit={(e) => {
          e.preventDefault();
          const token = findInvite(key);
          if (token) void join(token);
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
    </main>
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
      Guest Session · {session.label} · {expiresIn(session.expires_at)}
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
    { label: 'MCP config, for apps with a settings file', text: config },
    { label: 'Instructions page', text: session.connect_url },
  ];
  return (
    <div class="modal-backdrop" onClick={onClose}>
      <div class="modal" role="dialog" aria-label="Connect My Agent" onClick={(e) => e.stopPropagation()}>
        <div class="card-header">
          <div>
            <h2 class="card-title">Connect My Agent</h2>
            <p class="card-subtitle">
              Paste the prompt into Claude, Codex, Gemini or Cursor. Your agent gets the same access
              as you, only in {session.project_name}.
            </p>
          </div>
          <button type="button" class="icon-btn" onClick={onClose} aria-label="Close">
            ✕
          </button>
        </div>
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
      </div>
    </div>
  );
}
