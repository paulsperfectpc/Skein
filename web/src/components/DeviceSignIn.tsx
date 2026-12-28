import { useEffect, useState } from 'preact/hooks';
import { api } from '../api';
import type { DeviceSignIn as Flow, UserSummary } from '../types';
import { copyText } from '../utils';
import { signInError } from './Gate';

/** Signing in at GitHub by typing a code there. Works without a public address. */
export function DeviceSignIn({ onDone, onCancel }: { onDone: (user: UserSummary) => void; onCancel: () => void }) {
  const [flow, setFlow] = useState<Flow | null>(null);
  const [error, setError] = useState('');
  const [copied, setCopied] = useState(false);
  const [attempt, setAttempt] = useState(0);

  useEffect(() => {
    let timer = 0;
    let gone = false;
    setFlow(null);
    setError('');
    setCopied(false);
    (async () => {
      const started = await api.startDeviceSignIn();
      const end = Date.now() + started.expires_in * 1000;
      if (gone) return;
      setFlow(started);
      const ask = async () => {
        const answer = await api.pollDeviceSignIn(started.flow_id);
        if (gone) return;
        if (answer.user) return onDone(answer.user);
        if (Date.now() > end) return setError('The code has expired.');
        timer = window.setTimeout(() => ask().catch(fail), started.interval * 1000);
      };
      timer = window.setTimeout(() => ask().catch(fail), started.interval * 1000);
    })().catch(fail);
    function fail(err: unknown) {
      if (!gone) setError(signInError(err));
    }
    return () => {
      gone = true;
      window.clearTimeout(timer);
    };
  }, [attempt]);

  return (
    <div class="stack" aria-live="polite">
      {flow && !error && (
        <>
          <p>Open GitHub, type this code there and allow Skein. This page goes on by itself.</p>
          <div class="secret">
            <div class="secret-head">
              <strong class="mono device-code">{flow.user_code}</strong>
              <button type="button" class="btn btn-sm" onClick={async () => setCopied(await copyText(flow.user_code))}>
                {copied ? 'Copied' : 'Copy'}
              </button>
            </div>
            <small class="quiet">Never type a code there that somebody sent you.</small>
          </div>
          <a class="btn btn-primary" href={flow.verification_uri} target="_blank" rel="noreferrer">
            Open GitHub
          </a>
        </>
      )}
      {error && (
        <>
          <div class="warning-banner" role="alert">
            {error}
          </div>
          <button type="button" class="btn btn-primary" onClick={() => setAttempt(attempt + 1)}>
            Get a new code
          </button>
        </>
      )}
      <button type="button" class="btn btn-sm btn-ghost" onClick={onCancel}>
        Cancel
      </button>
    </div>
  );
}
