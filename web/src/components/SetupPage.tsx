import { useEffect, useState } from 'preact/hooks';
import { ApiError, api } from '../api';
import type { SetupSecrets, UserSummary } from '../types';
import { keyEnd, saveAsFile, tidyCode } from '../utils';
import { GatePage, PasswordField, signInError } from './Gate';
import { RestoreForm } from './RestoreForm';
import { Secret } from './ui';

/** Set while this tab may go on without the code. The keys themselves are never stored. */
const CLAIMED = 'skein_setup_claimed';

/** First start of a Hub: prove it is yours, save the two ways back in, make your account. */
export function SetupPage({ onDone, onTaken }: { onDone: (user: UserSummary) => void; onTaken: () => void }) {
  const [step, setStep] = useState<1 | 2 | 3>(1);
  const [code, setCode] = useState('');
  const [keys, setKeys] = useState<SetupSecrets | null>(null);
  const [replaced, setReplaced] = useState(false);
  const [restoring, setRestoring] = useState(false);
  const [end, setEnd] = useState('');
  const [name, setName] = useState('');
  const [password, setPassword] = useState('');
  const [error, setError] = useState('');
  const [busy, setBusy] = useState(false);

  async function run(work: () => Promise<void>) {
    setBusy(true);
    setError('');
    try {
      await work();
    } catch (err) {
      const reason = err instanceof ApiError ? err.code : '';
      if (reason === 'ERR:ALREADY_SET_UP') return onTaken();
      if (step === 3 && reason === 'ERR:RECOVERY_KEY_MISMATCH') {
        // Another tab made new keys in the meantime.
        await loadKeys();
        setReplaced(true);
      } else if (step > 1 && err instanceof ApiError && err.status === 401) {
        sessionStorage.removeItem(CLAIMED);
        setStep(1);
        setError('This took longer than 15 minutes, so Skein asks for the code again.');
      } else setError(signInError(err));
    } finally {
      setBusy(false);
    }
  }

  async function loadKeys() {
    setKeys(await api.setupSecrets());
    setEnd('');
    setStep(2);
  }

  useEffect(() => {
    if (!sessionStorage.getItem(CLAIMED)) return;
    loadKeys().then(
      () => setReplaced(true),
      () => sessionStorage.removeItem(CLAIMED)
    );
  }, []);

  function submit(e: Event) {
    e.preventDefault();
    if (step === 1) {
      void run(async () => {
        await api.setupClaim(tidyCode(code));
        sessionStorage.setItem(CLAIMED, '1');
        await loadKeys();
      });
    } else if (step === 2) {
      const right = keyEnd(end) === keyEnd(keys!.recovery_key);
      setError(right ? '' : 'These are not the last 6 letters and digits of the recovery key above. Hyphens do not count.');
      if (right) setStep(3);
    } else {
      void run(async () => {
        const { user } = await api.setupFinish({ recovery_key_end: keyEnd(end), name: name.trim(), password });
        sessionStorage.removeItem(CLAIMED);
        onDone(user);
      });
    }
  }

  function saveFile() {
    const text = `Skein ${window.location.origin}\n\nBackup password: ${keys!.backup_password}\nRecovery key: ${keys!.recovery_key}\n`;
    saveAsFile('skein-recovery.txt', text);
  }

  const ready = step === 1 ? code.trim() : step === 2 ? end.trim() : name.trim() && password.length >= 12;

  const expired = () => {
    sessionStorage.removeItem(CLAIMED);
    setRestoring(false);
    setStep(1);
    setError('The setup has expired, so Skein asks for the code again.');
  };

  if (restoring)
    return (
      <GatePage part="restore">
        <RestoreForm
          recoveryKeyEnd={keyEnd(end)}
          onBack={() => setRestoring(false)}
          onExpired={expired}
          onDone={(user) => {
            sessionStorage.removeItem(CLAIMED);
            onDone(user);
          }}
        />
      </GatePage>
    );

  return (
    <GatePage part={step}>
      <form class="card" onSubmit={submit}>
        <p class="card-subtitle">Step {step} of 5</p>
        {step === 1 && (
          <>
            <div>
              <h1 class="card-title">Set up your Skein</h1>
              <p class="card-subtitle">
                Skein wrote a setup code to its log when it started. Only someone who runs Skein Server can read it.
              </p>
            </div>
            <div class="field">
              <label for="setup-code">Setup code</label>
              <input
                id="setup-code"
                class="input mono setup-code"
                autocomplete="off"
                autocapitalize="characters"
                spellcheck={false}
                autofocus
                value={code}
                onInput={(e) => setCode((e.target as HTMLInputElement).value)}
              />
            </div>
            <dl class="where">
              <dt>Portainer</dt>
              <dd>Containers, skein-hub, Logs</dd>
              <dt>Docker</dt>
              <dd>
                <code>docker logs skein-hub</code>
              </dd>
              <dt>Without Docker</dt>
              <dd>The window where you started Skein</dd>
            </dl>
          </>
        )}
        {step === 2 && keys && (
          <>
            <div>
              <h1 class="card-title" tabIndex={-1} autofocus>
                Save these two now
              </h1>
              <p class="card-subtitle">
                You see them only once. Your password manager is a good place, the computer that runs Skein Server is not.
              </p>
            </div>
            {replaced && (
              <div class="warning-banner" role="status">
                These are new. If you saved a backup password and recovery key before, throw those away.
              </div>
            )}
            <Secret label="Backup password" value={keys.backup_password}>
              Gets you in when your normal sign-in does not work. Only from the network of Skein Server.
            </Secret>
            <Secret label="Recovery key" value={keys.recovery_key}>
              Unlocks your data when Skein Server's own key is lost. Without it, nobody can.
            </Secret>
            <button type="button" class="btn" onClick={saveFile}>
              Save both as a file
            </button>
            <div class="field">
              <label for="key-end">To check, type the last 6 letters and digits of the recovery key you saved</label>
              <input
                id="key-end"
                class="input mono setup-code"
                autocomplete="off"
                autocapitalize="characters"
                spellcheck={false}
                value={end}
                onInput={(e) => setEnd((e.target as HTMLInputElement).value)}
              />
            </div>
          </>
        )}
        {step === 3 && (
          <>
            <div>
              <h1 class="card-title">Create your account</h1>
              <p class="card-subtitle">It owns this Skein. You can invite others afterwards.</p>
            </div>
            <div class="field">
              <label for="owner-name">Name</label>
              <input
                id="owner-name"
                class="input"
                autocomplete="username"
                maxLength={40}
                autofocus
                value={name}
                onInput={(e) => setName((e.target as HTMLInputElement).value)}
              />
            </div>
            <PasswordField id="owner-password" label="Password" value={password} onInput={setPassword} fresh />
          </>
        )}
        {error && (
          <div class="warning-banner" role="alert">
            {error}
          </div>
        )}
        <button type="submit" class="btn btn-primary" disabled={busy || !ready}>
          {busy ? 'One moment…' : step === 3 ? 'Create account' : 'Continue'}
        </button>
        {step === 3 && (
          <>
            <button type="button" class="btn" disabled={busy} onClick={() => setRestoring(true)}>
              Restore from a backup instead
            </button>
            <button type="button" class="btn btn-sm btn-ghost" onClick={() => setStep(2)}>
              Back to the two keys
            </button>
          </>
        )}
      </form>
    </GatePage>
  );
}
