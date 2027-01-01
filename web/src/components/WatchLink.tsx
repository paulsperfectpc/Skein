import { useEffect, useState } from 'preact/hooks';
import { api } from '../api';
import type { ViewerLink } from '../types';
import { copyText, delayText } from '../utils';
import { ConfirmButton } from './ui';

const DELAYS = [0, 15, 45, 120, 300];

/** The switch for the link that viewers of a stream open. */
export function WatchLink({
  project,
  onNotify,
}: {
  project: string;
  onNotify: (msg: string, kind?: 'ok' | 'error' | 'info') => void;
}) {
  const [link, setLink] = useState<ViewerLink | null>(null);
  const [url, setUrl] = useState('');
  const [busy, setBusy] = useState(false);
  const fail = (err: unknown) => onNotify(err instanceof Error ? err.message : 'Something went wrong', 'error');

  useEffect(() => {
    setLink(null);
    setUrl('');
    api.getViewer(project).then(setLink, fail);
  }, [project]);

  async function save(change: Parameters<typeof api.setViewer>[1], done = '') {
    setBusy(true);
    try {
      const saved = await api.setViewer(project, change);
      setLink(saved);
      if (saved.watch_url) setUrl(saved.watch_url);
      if (done) onNotify(done, 'ok');
    } catch (err) {
      fail(err);
    } finally {
      setBusy(false);
    }
  }

  if (!link) return null;
  const since = new Date(link.started_at);

  return (
    <section class="card" style="display:flex;flex-direction:column;gap:14px">
      <div>
        <h2 class="card-title">Let viewers watch</h2>
        <p class="card-subtitle">
          One link for everybody who watches your stream. They read the chat and see which agents are working. They
          cannot write anything, and they never see memory.
        </p>
      </div>

      {link.enabled ? (
        <p role="status">
          <strong>The link is on.</strong> Viewers see what was written since{' '}
          {since.toLocaleString([], { weekday: 'long', hour: 'numeric', minute: '2-digit' })}.
        </p>
      ) : (
        <div class="warning-banner">
          Viewers will see everything written in this project's chat after you turn it on, by you, your friends and your
          agents, with your names here. So tell the others first. Home folders, email and IP addresses and known kinds of keys are taken out,
          but no filter catches everything.
        </div>
      )}

      {link.enabled && url && (
        <div>
          <p class="card-subtitle">Copy it now. It is not stored, so it cannot be shown again.</p>
          <pre class="prompt-box">{url}</pre>
          {!url.startsWith('https:') && (
            <div class="warning-banner" style="margin-top:10px">
              This link only works inside your own network. For a stream, your Skein needs an https address first:{' '}
              <a href="/settings/access">Access from outside</a>.
            </div>
          )}
          <button
            type="button"
            class="btn btn-primary"
            style="margin-top:10px"
            onClick={async () => {
              const ok = await copyText(url);
              onNotify(ok ? 'Copied the link' : 'Copying is blocked here. Select the text instead.', ok ? 'ok' : 'info');
            }}
          >
            Copy link
          </button>
        </div>
      )}
      {!url && link.token_prefix && (
        <p class="card-subtitle">
          {link.enabled ? 'The link you copied before is the one that works.' : 'The link from last time will work again.'}{' '}
          If you lost it, make a new one.
        </p>
      )}

      <div class="field">
        <label for="watch-delay">Viewers see messages after</label>
        <select
          id="watch-delay"
          class="select"
          style="max-width:260px"
          disabled={busy}
          value={String(link.delay_secs)}
          onChange={(e) => void save({ delay_secs: Number((e.target as HTMLSelectElement).value) })}
        >
          {[...new Set([...DELAYS, link.delay_secs])]
            .sort((a, b) => a - b)
            .map((s) => (
              <option key={s} value={String(s)}>
                {s ? delayText(s) : 'No delay'}
              </option>
            ))}
        </select>
        <small class="quiet">Time for you to hide something before anybody has read it.</small>
      </div>
      <fieldset class="scope-grid">
        <legend>They also see</legend>
        <label>
          <input
            type="checkbox"
            disabled={busy}
            checked={link.show_work}
            onChange={(e) => void save({ show_work: (e.target as HTMLInputElement).checked })}
          />
          What agents read, change and run
        </label>
        <label>
          <input
            type="checkbox"
            disabled={busy}
            checked={link.show_files}
            onChange={(e) => void save({ show_files: (e.target as HTMLInputElement).checked })}
          />
          Names of shared files
        </label>
      </fieldset>
      <small class="quiet">
        A tick also shows what happened since you turned the link on. Press "Hide everything so far" first if they should not see that.
      </small>

      <div class="pill-row">
        {link.enabled ? (
          <>
            <button
              type="button"
              class="btn btn-primary"
              disabled={busy}
              onClick={() => void save({ start_over: true }, 'Viewers no longer see anything from before now')}
            >
              Hide everything so far
            </button>
            <button type="button" class="btn" disabled={busy} onClick={() => void save({ enabled: false })}>
              Turn off
            </button>
          </>
        ) : (
          <button type="button" class="btn btn-primary" disabled={busy} onClick={() => void save({ enabled: true })}>
            Turn on
          </button>
        )}
        {link.token_prefix && (
          <ConfirmButton
            label="Make a new link"
            ask="The old one stops working."
            disabled={busy}
            onConfirm={() => void save({ enabled: true, rotate_token: true })}
          />
        )}
      </div>
    </section>
  );
}
