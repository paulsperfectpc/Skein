import type { ComponentChildren } from 'preact';
import { useEffect, useRef, useState } from 'preact/hooks';
import { ApiError, api, forgetKey, getStoredAuth, setStoredAuth } from '../api';
import type { AuthInfo, UserSummary } from '../types';
import { type ConnectRequest, connectRequest, keepConnectRequest, waitText } from '../utils';
import { ApproveComputer, ComputerStep } from './ConnectComputer';
import { DeviceSignIn } from './DeviceSignIn';
import { MemorySetup } from './MemorySetup';
import { SetupPage } from './SetupPage';
import { Weave } from './Weave';

type Showing =
  | { app: true; user?: UserSummary }
  | { auth: AuthInfo }
  | { connect: ConnectRequest; user?: UserSummary }
  | 'key'
  | 'only-admins'
  | 'choose-memory'
  | 'choose-computer'
  | null;

const onlyAdmins = (err: unknown) => err instanceof ApiError && err.code === 'ERR:HUB_PAUSED';

/** Decides what this browser sees: setup on a new Hub, sign-in, or the app. */
export function Gate({
  children,
}: {
  children: (user: UserSummary | undefined, setUser: (user: UserSummary) => void) => ComponentChildren;
}) {
  const [showing, setShowing] = useState<Showing>(null);

  async function look(refused: boolean) {
    let auth: AuthInfo | undefined;
    try {
      auth = (await api.info()).auth;
    } catch (err) {
      // No answer at all is not a refusal. The app itself shows that the Hub is gone.
      if (refused && !(err instanceof ApiError)) return;
    }
    if (auth && auth.state !== 'signed_in') return setShowing({ auth });
    if (refused) {
      if (!auth) setShowing('key');
      return;
    }
    const me = auth && (await api.me().catch((err) => err));
    if (onlyAdmins(me)) return setShowing('only-admins');
    const connect = connectRequest();
    if (connect) return setShowing({ connect, user: me?.user });
    if (me?.choose_memory) return setShowing('choose-memory');
    setShowing(me?.choose_computer ? 'choose-computer' : { app: true, user: me?.user });
  }

  useEffect(() => {
    keepConnectRequest();
    void look(false);
    const onRefused = () => void look(true);
    // Anything between here and the Hub can answer 503, so ask the Hub itself whether this person is out.
    const onOnlyAdmins = () => void api.me().catch((err) => onlyAdmins(err) && setShowing('only-admins'));
    window.addEventListener('skein-signed-out', onRefused);
    window.addEventListener('skein-only-admins', onOnlyAdmins);
    return () => {
      window.removeEventListener('skein-signed-out', onRefused);
      window.removeEventListener('skein-only-admins', onOnlyAdmins);
    };
  }, []);

  function enter() {
    forgetKey();
    void look(false);
  }

  if (!showing) return null;
  if (showing === 'key') return <KeyPage />;
  if (showing === 'choose-memory') return <MemorySetup onDone={() => void look(false)} />;
  if (showing === 'choose-computer') return <ComputerStep onDone={() => void look(false)} />;
  if (showing === 'only-admins') {
    return (
      <GatePage>
        <section class="card stack">
          <h1 class="card-title">Only admins can use this Skein right now</h1>
          <p class="card-subtitle">
            Its owner closed it for everyone else. Your account and your projects are still there, so try again later.
          </p>
          <button type="button" class="btn btn-primary" onClick={() => window.location.reload()}>
            Try again
          </button>
          <button
            type="button"
            class="btn btn-sm btn-ghost"
            onClick={() => void api.signOut().finally(() => look(false))}
          >
            Sign in as an admin
          </button>
        </section>
      </GatePage>
    );
  }
  if ('connect' in showing) return <ApproveComputer request={showing.connect} user={showing.user} />;
  if ('app' in showing) return <>{children(showing.user, (user) => setShowing({ app: true, user }))}</>;
  return showing.auth.state === 'setup' ? (
    <SetupPage onDone={enter} onTaken={() => look(false)} />
  ) : (
    <SignInPage auth={showing.auth} onDone={enter} />
  );
}

/** `part` names what is shown. Browsers honor autofocus only once per page, so a new part sets the focus itself. */
export function GatePage({ part, children }: { part?: string | number; children: ComponentChildren }) {
  const page = useRef<HTMLElement>(null);
  useEffect(() => page.current?.querySelector<HTMLElement>('[autofocus]')?.focus(), [part]);
  return (
    <main class="guest-gate" ref={page}>
      <Weave runtimes={[]} />
      {children}
    </main>
  );
}

const SIGN_IN_ERRORS: Record<string, string> = {
  'ERR:LOCKOUT_GUARD': 'Not saved. Read the warning below the rules.',
  'ERR:INVALID_CREDENTIALS': 'Name or password is wrong.',
  'ERR:BACKUP_LOCAL_ONLY': 'The backup password only works from the network of Skein Server, or over Tailscale.',
  'ERR:HUB_PAUSED': 'Only admins can use this Skein right now. Try again later, or ask its owner.',
  'ERR:NOT_INVITED': 'This account has no access to this Skein. Ask its owner for an invite.',
  'ERR:CODE_INVALID': 'This code is not right. Copy the newest one from the log.',
  'ERR:CODE_EXPIRED': 'This is no longer valid. Ask for a new one.',
  'ERR:ORIGIN_MISMATCH':
    'Skein expects a different address than the one in your browser. Its owner enters the address you open under Settings, Access from outside (or sets SKEIN_PUBLIC_URL), then this works.',
};

export function signInError(err: unknown): string {
  if (!(err instanceof ApiError)) return 'Skein does not answer. Check that it is running, then try again.';
  if (err.status === 429) return `Too many tries. Wait ${waitText(Number(err.details?.retry_after) || 0)}, then try again.`;
  return SIGN_IN_ERRORS[err.code || ''] || err.message;
}

export function PasswordField({
  id,
  label,
  value,
  onInput,
  fresh,
  focus,
}: {
  id: string;
  label: string;
  value: string;
  onInput: (value: string) => void;
  /** A new password, so password managers offer to make one. */
  fresh?: boolean;
  focus?: boolean;
}) {
  const [shown, setShown] = useState(false);
  return (
    <div class="field">
      <label for={id}>{label}</label>
      <div class="input-with-btn">
        <input
          id={id}
          class="input"
          type={shown ? 'text' : 'password'}
          autocomplete={fresh ? 'new-password' : 'current-password'}
          autofocus={focus}
          aria-describedby={fresh ? `${id}-hint` : undefined}
          value={value}
          onInput={(e) => onInput((e.target as HTMLInputElement).value)}
        />
        <button type="button" class="btn btn-sm btn-ghost" aria-pressed={shown} onClick={() => setShown(!shown)}>
          Show
        </button>
      </div>
      {fresh && (
        <small id={`${id}-hint`} class="quiet">
          At least 12 characters. A few random words work well.
        </small>
      )}
    </div>
  );
}

/** The error the Hub put in the address after signing in elsewhere. Read once, then gone from the address. */
function errorFromAddress(): string {
  const url = new URL(window.location.href);
  const code = url.searchParams.get('sign_in_error');
  if (!code) return '';
  url.searchParams.delete('sign_in_error');
  window.history.replaceState({}, '', url);
  return SIGN_IN_ERRORS[code] || 'Signing in did not work. Try again.';
}

export function SignInPage({ auth, onDone }: { auth: AuthInfo; onDone: (user: UserSummary) => void }) {
  const [backup, setBackup] = useState(false);
  const [withCode, setWithCode] = useState(false);
  const [name, setName] = useState('');
  const [password, setPassword] = useState('');
  const [error, setError] = useState(errorFromAddress);
  const [busy, setBusy] = useState(false);

  async function submit(e: Event) {
    e.preventDefault();
    setBusy(true);
    setError('');
    try {
      onDone((await (backup ? api.signInBackup(password) : api.signIn(name.trim(), password))).user);
    } catch (err) {
      const wrongBackup = backup && err instanceof ApiError && err.code === 'ERR:INVALID_CREDENTIALS';
      setError(wrongBackup ? 'This is not the backup password of this Skein.' : signInError(err));
      setBusy(false);
    }
  }

  const returnTo = encodeURIComponent(window.location.pathname + window.location.search);
  const form = backup || auth.password;

  if (withCode) {
    return (
      <GatePage part="code">
        <section class="card stack">
          <h1 class="card-title" tabIndex={-1} autofocus>
            Sign in with GitHub
          </h1>
          <DeviceSignIn onDone={onDone} onCancel={() => setWithCode(false)} />
        </section>
      </GatePage>
    );
  }

  return (
    <GatePage part={backup ? 'backup' : 'own'}>
      <form class="card" onSubmit={submit}>
        <div>
          <h1 class="card-title">{backup ? 'Use the backup password' : 'Sign in to Skein'}</h1>
          {backup && (
            <p class="card-subtitle">
              You saved it when this Skein was set up. It works only from the network of Skein Server, or over Tailscale.
            </p>
          )}
        </div>
        {!backup &&
          auth.providers.map((p) =>
            p.mode === 'device' ? (
              <button key={p.id} type="button" class="btn" onClick={() => setWithCode(true)}>
                Continue with {p.name}
              </button>
            ) : (
              <a key={p.id} class="btn" href={`/api/v1/auth/${p.id}/start?return_to=${returnTo}`}>
                Continue with {p.name}
              </a>
            )
          )}
        {!backup && auth.password && (
          <div class="field">
            <label for="sign-in-name">Name</label>
            <input
              id="sign-in-name"
              class="input"
              autocomplete="username"
              autocapitalize="none"
              autofocus
              value={name}
              onInput={(e) => setName((e.target as HTMLInputElement).value)}
            />
          </div>
        )}
        {form && (
          <PasswordField
            key={backup ? 'backup' : 'own'}
            id="sign-in-password"
            label={backup ? 'Backup password' : 'Password'}
            value={password}
            onInput={setPassword}
            focus={backup}
          />
        )}
        {error && (
          <div class="warning-banner" role="alert">
            {error}
          </div>
        )}
        {form && (
          <button type="submit" class="btn btn-primary" disabled={busy || !password || (!backup && !name.trim())}>
            {busy ? 'Signing in…' : 'Sign in'}
          </button>
        )}
        <button
          type="button"
          class="btn btn-sm btn-ghost"
          onClick={() => {
            setBackup(!backup);
            setPassword('');
            setError('');
          }}
        >
          {backup ? 'Back to normal sign-in' : 'Use the backup password'}
        </button>
      </form>
    </GatePage>
  );
}

/** shortcut: only for a Hub without accounts, remove it once every supported Hub has them. */
function KeyPage() {
  const [key, setKey] = useState('');
  const [error, setError] = useState('');
  const [busy, setBusy] = useState(false);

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
          ? 'Skein does not accept this key. Copy it again, without spaces or line breaks.'
          : 'Skein does not answer. Check that it is running, then try again.'
      );
      setBusy(false);
    }
  }

  return (
    <GatePage>
      <form class="card" onSubmit={open}>
        <div>
          <h1 class="card-title">This Skein needs a key</h1>
          <p class="card-subtitle">
            On the computer that runs Skein Server, open the file <code>admin.key</code> in its key folder and
            paste its content here. It prints the place when it starts. This browser remembers the key.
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
    </GatePage>
  );
}
