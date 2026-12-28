import { useEffect, useState } from 'preact/hooks';
import { ApiError, api } from '../api';
import { PICTURE_TYPES, shrinkPicture } from '../picture';
import type { AuthInfo, UserSummary, WebSession } from '../types';
import { formatTimeAgo } from '../utils';
import { DeviceSignIn } from './DeviceSignIn';
import { PasswordField, signInError } from './Gate';
import { ConfirmButton } from './ui';

interface AccountPanelProps {
  user: UserSummary;
  auth: AuthInfo;
  onUserChanged: (user: UserSummary) => void;
  onNotify: (msg: string, kind?: 'ok' | 'error' | 'info') => void;
}

export function AccountPanel({ user, auth, onUserChanged, onNotify }: AccountPanelProps) {
  const [name, setName] = useState(user.name);
  const [changing, setChanging] = useState(false);
  const [current, setCurrent] = useState('');
  const [fresh, setFresh] = useState('');
  const [linking, setLinking] = useState(false);
  const [sessions, setSessions] = useState<WebSession[]>([]);
  const [busy, setBusy] = useState(false);

  async function act(run: () => Promise<void>) {
    setBusy(true);
    try {
      await run();
    } catch (err) {
      const code = err instanceof ApiError ? err.code : '';
      onNotify(
        code === 'ERR:LAST_SIGN_IN'
          ? 'This is your only way to sign in. Add another one first.'
          : code === 'ERR:INVALID_CREDENTIALS'
            ? 'Your current password is wrong.'
            : signInError(err),
        'error'
      );
    } finally {
      setBusy(false);
    }
  }

  const reload = async () => onUserChanged((await api.me()).user);
  const loadSessions = async () => setSessions((await api.listMySessions()).sessions);
  useEffect(() => void act(loadSessions), []);

  if (user.role === 'backup') {
    return (
      <section class="card">
        <h2 class="card-title">You are signed in with the backup password</h2>
        <p class="card-subtitle">
          Use it to repair your normal sign-in, under Sign-in and People. Then sign out and use your own account.
        </p>
      </section>
    );
  }

  return (
    <>
      <form
        class="card stack"
        onSubmit={(e) => {
          e.preventDefault();
          void act(async () => {
            onUserChanged((await api.renameMe(name.trim())).user);
            onNotify('Saved', 'ok');
          });
        }}
      >
        <h2 class="card-title">My account</h2>
        <div class="field">
          <label for="account-name">Name. You sign in with it, and others see it in the chat.</label>
          <input
            id="account-name"
            class="input"
            autocomplete="username"
            maxLength={40}
            value={name}
            onInput={(e) => setName((e.target as HTMLInputElement).value)}
          />
        </div>
        <button
          type="submit"
          class="btn btn-primary form-save"
          disabled={busy || !name.trim() || name.trim() === user.name}
        >
          Save
        </button>
      </form>

      <section class="card">
        <h2 class="card-title">Background</h2>
        <p class="card-subtitle">
          Only you see your picture, wherever you are signed in. On a phone it shows in the side menu.
          {window.matchMedia('(prefers-reduced-transparency: reduce)').matches &&
            ' This device asks for less transparency, so it shows no background at all.'}
        </p>
        <div class="background-pick">
          {user.background && <img src={api.backgroundUrl(user.background)} alt="Your picture" />}
          <label class={`btn ${busy ? 'disabled' : ''}`}>
            {user.background ? 'Choose another picture' : 'Choose a picture'}
            <input
              type="file"
              class="visually-hidden"
              accept={PICTURE_TYPES}
              disabled={busy}
              onChange={(e) => {
                const input = e.currentTarget;
                const file = input.files?.[0];
                input.value = '';
                if (!file) return;
                void act(async () => {
                  const picture = await shrinkPicture(file);
                  if (!picture) return onNotify('This file cannot be used. Choose a JPEG, PNG or WebP picture.', 'error');
                  onUserChanged((await api.setBackground(picture)).user);
                });
              }}
            />
          </label>
          {user.background && (
            <button
              type="button"
              class="btn"
              disabled={busy}
              onClick={() => void act(async () => onUserChanged((await api.removeBackground()).user))}
            >
              Use Skein's background
            </button>
          )}
        </div>
      </section>

      <section class="card">
        <h2 class="card-title">Ways to sign in</h2>
        <ul class="rows">
          <li class="row">
            <div class="row-main">
              <span>Password</span>
              <small>{user.has_password ? 'Set' : 'Not set'}</small>
            </div>
            <button type="button" class="btn btn-sm" aria-expanded={changing} onClick={() => setChanging(!changing)}>
              {changing ? 'Cancel' : user.has_password ? 'Change' : 'Set a password'}
            </button>
          </li>
          {changing && (
            <li>
              <form
                class="stack inset"
                onSubmit={(e) => {
                  e.preventDefault();
                  void act(async () => {
                    await api.changePassword({ current: user.has_password ? current : undefined, new: fresh });
                    setChanging(false);
                    setCurrent('');
                    setFresh('');
                    onNotify('Your new password works from now on', 'ok');
                    await Promise.all([reload(), loadSessions()]);
                  });
                }}
              >
                <input type="text" autocomplete="username" value={user.name} readOnly hidden />
                {user.has_password && (
                  <PasswordField id="password-now" label="Current password" value={current} onInput={setCurrent} />
                )}
                <PasswordField id="password-new" label="New password" value={fresh} onInput={setFresh} fresh />
                <button
                  type="submit"
                  class="btn btn-primary form-save"
                  disabled={busy || fresh.length < 12 || (user.has_password && !current)}
                >
                  Save password
                </button>
              </form>
            </li>
          )}
          {auth.providers.map((p) => {
            const linked = user.identities.find((i) => i.provider === p.id);
            return (
              <li key={p.id} class="row">
                <div class="row-main">
                  <span>{p.name}</span>
                  <small>{linked ? linked.label || 'Connected' : 'Not connected'}</small>
                </div>
                {linked ? (
                  <div class="row-actions">
                    <ConfirmButton
                      label="Disconnect"
                      ask={`You can no longer sign in with ${p.name}.`}
                      disabled={busy}
                      onConfirm={() =>
                        void act(async () => {
                          await api.unlinkProvider(p.id);
                          await reload();
                        })
                      }
                    />
                  </div>
                ) : p.mode === 'device' ? (
                  <button type="button" class="btn btn-sm" onClick={() => setLinking(true)}>
                    Connect
                  </button>
                ) : (
                  <a class="btn btn-sm" href={`/api/v1/auth/${p.id}/start?return_to=${encodeURIComponent('/settings/account')}`}>
                    Connect
                  </a>
                )}
              </li>
            );
          })}
        </ul>
        {linking && (
          <DeviceSignIn
            onDone={(changed) => {
              setLinking(false);
              onUserChanged(changed);
              onNotify('GitHub is connected', 'ok');
            }}
            onCancel={() => setLinking(false)}
          />
        )}
      </section>

      <section class="card">
        <div class="card-header">
          <h2 class="card-title">Where you are signed in</h2>
          {sessions.length > 1 && (
            <button
              type="button"
              class="btn btn-sm"
              disabled={busy}
              onClick={() =>
                void act(async () => {
                  await api.endSession();
                  await loadSessions();
                })
              }
            >
              Sign out everywhere else
            </button>
          )}
        </div>
        <ul class="rows">
          {sessions.map((s) => (
            <li key={s.id} class="row">
              <div class="row-main">
                <span>{s.device || 'Unknown browser'}</span>
                <small>
                  {s.address}, {s.current ? 'this browser' : `last used ${formatTimeAgo(s.last_seen_at)}`}
                </small>
              </div>
              {!s.current && (
                <button
                  type="button"
                  class="btn btn-sm btn-ghost"
                  disabled={busy}
                  aria-label={`Sign out ${s.device}`}
                  onClick={() =>
                    void act(async () => {
                      await api.endSession(s.id);
                      await loadSessions();
                    })
                  }
                >
                  Sign out
                </button>
              )}
            </li>
          ))}
        </ul>
      </section>
    </>
  );
}
