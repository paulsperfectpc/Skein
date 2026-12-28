import { useEffect, useState } from 'preact/hooks';
import { api } from '../api';
import type { EncryptionStatus, UserSummary } from '../types';
import { formatTimeAgo, saveAsFile } from '../utils';
import { PasswordField, signInError } from './Gate';
import { ConfirmButton, Secret } from './ui';

interface EncryptionPanelProps {
  user?: UserSummary;
  onImportedProject?: (slug: string) => void;
  onNotify: (msg: string, kind?: 'ok' | 'error' | 'info') => void;
}

export function EncryptionPanel({ user, onImportedProject, onNotify }: EncryptionPanelProps) {
  const [status, setStatus] = useState<EncryptionStatus | null>(null);
  const [password, setPassword] = useState('');
  const [recoveryKey, setRecoveryKey] = useState('');
  const [busy, setBusy] = useState(false);

  async function act(run: () => Promise<void>) {
    setBusy(true);
    try {
      await run();
    } catch (err) {
      onNotify(
        err instanceof Error && 'code' in err && err.code === 'ERR:INVALID_CREDENTIALS'
          ? 'Your password is wrong.'
          : signInError(err),
        'error'
      );
    } finally {
      setBusy(false);
    }
  }

  const load = async () => setStatus(await api.getEncryptionStatus());
  useEffect(() => void act(load), []);
  if (!status) return null;

  const parts = [
    { ok: status.sqlcipher_active, name: 'Database', good: 'Chats, tasks, memories, names and accounts', bad: 'Readable on disk. This Hub was built without encryption. Use the official image.' },
    { ok: true, name: 'Shared files', good: 'Every file has its own seal', bad: '' },
    { ok: status.nats_encrypted, name: 'Messages on their way to agents', good: 'Kept encrypted until they are delivered', bad: 'Readable on the disk of your NATS server. Use the NATS part of the current docker-compose.yml.' },
    { ok: status.key_outside_data, name: 'Key', good: 'Kept apart from the data', bad: 'In the same folder as the data, so a copy of that folder can be read. Give the Hub a second volume, set SKEIN_KEY_DIR to it and restart. The key moves there by itself.' },
  ];
  const asksPassword = !!user?.has_password;

  return (
    <>
      <section class="card">
        <h2 class="card-title">Encryption</h2>
        <p class="card-subtitle">
          {parts.every((p) => p.ok)
            ? 'Everything this Hub stores is encrypted. There is nothing to switch on.'
            : 'Encryption is always on, but one part needs you.'}
        </p>
        <ul class="rows">
          {parts.map((p) => (
            <li class="row" key={p.name}>
              <div class="row-main">
                <strong>{p.name}</strong>
                <small>{p.ok ? p.good : p.bad}</small>
              </div>
              <span class={p.ok ? 'quiet' : 'error-text'}>
                {!p.ok ? 'Needs you' : p.name === 'Key' ? 'Separate' : 'Encrypted'}
              </span>
            </li>
          ))}
        </ul>
      </section>

      {status.plaintext_backup_present && (
        <section class="card stack">
          <div>
            <h2 class="card-title">A readable copy is left</h2>
            <p class="card-subtitle">
              An older version of Skein did not encrypt. The update kept that data as it was, in case something went
              wrong. Look around first: if your projects and chats are all here, delete the copy.
            </p>
          </div>
          <div class="row-actions">
            <ConfirmButton
              label="Delete the readable copy"
              ask="This cannot be undone."
              disabled={busy}
              onConfirm={() =>
                void act(async () => {
                  await api.removeReadableCopy();
                  await load();
                  onNotify('Deleted', 'ok');
                })
              }
            />
          </div>
        </section>
      )}

      <section class="card stack">
        <div>
          <h2 class="card-title">Recovery key</h2>
          <p class="card-subtitle">
            If the Hub loses its own key, only this one opens your data. Start the Hub once with{' '}
            <code>SKEIN_RECOVERY_KEY</code> set to it.{' '}
            {status.recovery_key_at
              ? `The current one was made ${formatTimeAgo(status.recovery_key_at)}.`
              : 'You do not have one yet.'}
          </p>
        </div>
        {recoveryKey ? (
          <Secret label="New recovery key" value={recoveryKey}>
            Save it in your password manager now. You see it only once, and the old one no longer works.
          </Secret>
        ) : (
          <form
            class="stack"
            onSubmit={(e) => {
              e.preventDefault();
              void act(async () => {
                setRecoveryKey((await api.newRecoveryKey(password)).recovery_key);
                setPassword('');
                await load();
              });
            }}
          >
            {asksPassword && (
              <PasswordField id="recovery-password" label="Your password" value={password} onInput={setPassword} />
            )}
            <button type="submit" class="btn form-save" disabled={busy || (asksPassword && !password)}>
              Make a new recovery key
            </button>
          </form>
        )}
      </section>

      <section class="card stack">
        <div>
          <h2 class="card-title">Take your data with you</h2>
          <p class="card-subtitle">
            One file with the chats, tasks, plans and memories of all projects. It is <strong>not</strong> encrypted, so
            keep it somewhere safe. You can also import a single-project export file into a new project here or from
            Project Settings.
          </p>
        </div>
        <div class="row-actions">
          <button
            type="button"
            class="btn form-save"
            disabled={busy}
            onClick={() =>
              void act(async () => saveAsFile('skein-export.json', JSON.stringify(await api.exportAll(), null, 2)))
            }
          >
            Download everything
          </button>
          <label class={`btn ${busy ? 'disabled' : ''}`}>
            Import project
            <input
              type="file"
              accept=".json,application/json"
              class="visually-hidden"
              disabled={busy}
              onChange={(e) => {
                const el = e.target as HTMLInputElement;
                const file = el.files?.[0];
                el.value = '';
                if (!file) return;
                void act(async () => {
                  const res = await api.importProject(file);
                  onNotify(`Imported project "${res.project.name}" (${res.project.slug})`, 'ok');
                  onImportedProject?.(res.project.slug);
                });
              }}
            />
          </label>
        </div>
      </section>
    </>
  );
}
