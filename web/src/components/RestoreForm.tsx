import { useEffect, useState } from 'preact/hooks';
import { ApiError, api } from '../api';
import type { BackupContents, UserSummary } from '../types';
import { backupContents, formatBytes } from '../utils';
import { PasswordField, signInError } from './Gate';

/** How often a piece is sent again when the line breaks, with a longer break each time. */
const TRIES = 6;

/** Fills a new Hub from a full backup. Until the end the Hub stays as empty as it is. */
export function RestoreForm({
  recoveryKeyEnd,
  onBack,
  onExpired,
  onDone,
}: {
  recoveryKeyEnd: string;
  onBack: () => void;
  onExpired: () => void;
  onDone: (user: UserSummary) => void;
}) {
  const [file, setFile] = useState<File | null>(null);
  const [password, setPassword] = useState('');
  const [sent, setSent] = useState<number | null>(null);
  const [contents, setContents] = useState<BackupContents | null>(null);
  const [error, setError] = useState('');
  const [done, setDone] = useState<{ user: UserSummary; contents: BackupContents; missing_files: string[] } | null>(null);
  const busy = sent !== null;

  useEffect(() => {
    if (!busy) return;
    const ask = (e: BeforeUnloadEvent) => e.preventDefault();
    window.addEventListener('beforeunload', ask);
    return () => window.removeEventListener('beforeunload', ask);
  }, [busy]);

  async function sendPiece(number: number, part: Blob) {
    for (let tries = 1; ; tries++) {
      try {
        return await api.restorePiece(number, part);
      } catch (err) {
        // An answer with a code is final. Without one the line or a proxy broke, and the piece may come twice.
        if ((err instanceof ApiError && err.code) || tries === TRIES) throw err;
        await new Promise((again) => window.setTimeout(again, 1000 * 2 ** tries));
      }
    }
  }

  async function restore(e: Event) {
    e.preventDefault();
    if (!file) return;
    setError('');
    setContents(null);
    setSent(0);
    try {
      const { piece_bytes } = await api.restoreBegin({ recovery_key_end: recoveryKeyEnd, password });
      for (let at = 0, number = 0; at < file.size; at += piece_bytes, number++) {
        const progress = await sendPiece(number, file.slice(at, at + piece_bytes));
        setContents(progress.contents);
        setSent(Math.min(file.size, at + piece_bytes));
      }
      setDone(await api.restoreFinish());
    } catch (err) {
      if (err instanceof ApiError && err.status === 401) return onExpired();
      setError(signInError(err));
    } finally {
      setSent(null);
    }
  }

  if (done)
    return (
      <form
        class="card"
        onSubmit={(e) => {
          e.preventDefault();
          onDone(done.user);
        }}
      >
        <div>
          <h1 class="card-title" tabIndex={-1} autofocus>
            Everything is here
          </h1>
          <p class="card-subtitle">{backupContents(done.contents)}.</p>
        </div>
        {done.missing_files.length > 0 && (
          <div class="warning-banner">
            These files were already gone on the old one: {done.missing_files.slice(0, 10).join(', ')}
            {done.missing_files.length > 10 && ` and ${done.missing_files.length - 10} more`}
          </div>
        )}
        <p>Everybody signs in with the same name and password as before.</p>
        <div>
          <p>Keys do not move, so please do this again:</p>
          <ul>
            <li>Connect your computers.</li>
            <li>Send new links to guests.</li>
            <li>Enter the secrets for sign-in providers, the AI model and mail, if you used them.</li>
            <li>Check the access rules. They start fresh, because they belong to the old network.</li>
          </ul>
        </div>
        <button type="submit" class="btn btn-primary">
          Open Skein
        </button>
      </form>
    );

  const percent = file && sent !== null ? Math.floor((sent / file.size) * 100) : 0;
  return (
    <form class="card" onSubmit={restore}>
      <div>
        <h1 class="card-title" tabIndex={-1} autofocus>
          Restore from a backup
        </h1>
        <p class="card-subtitle">
          This Skein gets the people, projects, chats, memories, files and settings of the old one. You make the file there,
          in Settings under Backup and keys.
        </p>
      </div>
      <div class="field">
        <label for="backup-file">Backup file</label>
        <input
          id="backup-file"
          class="input"
          type="file"
          accept=".skeinbackup"
          disabled={busy}
          onChange={(e) => setFile((e.target as HTMLInputElement).files?.[0] || null)}
        />
      </div>
      <PasswordField id="backup-password" label="Password of the file" value={password} onInput={setPassword} />
      {busy && file && (
        <div role="status">
          <div class="progress-track">
            <div class="progress-fill" style={{ width: `${percent}%` }} />
          </div>
          <p class="card-subtitle">
            {percent < 100 ? `${formatBytes(sent)} of ${formatBytes(file.size)}. Keep this page open.` : 'Almost done…'}
            {contents && <br />}
            {contents && `${backupContents(contents)}.`}
          </p>
        </div>
      )}
      {error && (
        <div class="warning-banner" role="alert">
          {error} This Skein is still empty.
        </div>
      )}
      <button type="submit" class="btn btn-primary" disabled={busy || !file || !password}>
        {busy ? 'Restoring…' : 'Restore'}
      </button>
      {!busy && (
        <button type="button" class="btn btn-sm btn-ghost" onClick={onBack}>
          Start empty instead
        </button>
      )}
    </form>
  );
}
