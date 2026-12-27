import type { ComponentChildren } from 'preact';
import { useEffect, useState } from 'preact/hooks';
import { ApiError, api, getStoredAuth, setStoredAuth } from '../api';

/** Asks for a key when the Hub refuses this browser, instead of showing an empty app. */
export function KeyGate({ children }: { children: ComponentChildren }) {
  const [locked, setLocked] = useState(false);
  const [key, setKey] = useState('');
  const [error, setError] = useState('');
  const [busy, setBusy] = useState(false);

  useEffect(() => {
    const lock = () => setLocked(true);
    window.addEventListener('skein-key-needed', lock);
    return () => window.removeEventListener('skein-key-needed', lock);
  }, []);

  if (!locked) return <>{children}</>;

  async function open(e: Event) {
    e.preventDefault();
    const before = getStoredAuth();
    setBusy(true);
    setStoredAuth(key.trim(), before.deviceFp);
    try {
      await api.listProjects();
      window.location.reload();
    } catch (err) {
      setStoredAuth(before.apiKey, before.deviceFp);
      setError(
        err instanceof ApiError && err.status < 500
          ? 'The Hub does not accept this key. Copy it again, without spaces or line breaks.'
          : 'The Hub does not answer. Check that it is running, then try again.'
      );
      setBusy(false);
    }
  }

  return (
    <main class="guest-gate">
      <form class="card" onSubmit={open}>
        <div>
          <h1 class="card-title">This Hub needs a key</h1>
          <p class="card-subtitle">
            On the computer that runs the Hub, open the file <code>admin.key</code> in the Hub's data folder
            and paste its content here. This browser remembers it.
          </p>
        </div>
        <div class="field">
          <label for="hub-key">Key</label>
          <input
            id="hub-key"
            class="input mono"
            type="password"
            autocomplete="off"
            autofocus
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
          {busy ? 'Checking…' : 'Open Skein'}
        </button>
      </form>
    </main>
  );
}
