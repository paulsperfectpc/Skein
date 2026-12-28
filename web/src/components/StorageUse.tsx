import { useEffect, useState } from 'preact/hooks';
import { api } from '../api';
import type { StorageSummary } from '../types';
import { formatBytes } from '../utils';
import { ConfirmButton } from './ui';

interface StorageUseProps {
  names: Record<string, string>;
  onChanged: () => Promise<void>;
  onNotify: (msg: string, kind?: 'ok' | 'error' | 'info') => void;
}

const count = (n: number, one: string) => `${n} ${n === 1 ? one : `${one}s`}`;

/** What the space is used for, by project. */
export function StorageUse({ names, onChanged, onNotify }: StorageUseProps) {
  const [use, setUse] = useState<StorageSummary | null>(null);
  const [busy, setBusy] = useState(false);
  const fail = (err: unknown) => onNotify(err instanceof Error ? err.message : 'Could not load this', 'error');
  useEffect(() => void api.getStorage().then(setUse, fail), []);

  async function purge() {
    setBusy(true);
    try {
      const { freed_bytes } = await api.purgeLongMessages();
      setUse(await api.getStorage());
      await onChanged();
      onNotify(`Freed ${formatBytes(freed_bytes)}`, 'ok');
    } catch (err) {
      fail(err);
    } finally {
      setBusy(false);
    }
  }

  const projects = (use?.projects || [])
    .filter((p) => p.file_count + p.overflow_count > 0)
    .sort((a, b) => b.file_bytes + b.overflow_bytes - a.file_bytes - a.overflow_bytes);
  if (!use || !projects.length) return null;

  return (
    <section class="card">
      <h2 class="card-title">What takes up space</h2>
      <ul class="rows">
        {projects.map((p) => (
          <li class="row" key={p.slug}>
            <div class="row-main">
              <strong>{names[p.slug] || p.slug}</strong>
              <small>
                {[
                  p.file_count && count(p.file_count, 'file'),
                  p.overflow_count && count(p.overflow_count, 'long agent message'),
                ]
                  .filter(Boolean)
                  .join(', ')}
              </small>
            </div>
            <small>{formatBytes(p.file_bytes + p.overflow_bytes)}</small>
          </li>
        ))}
      </ul>
      {use.overflow_bytes > 0 && (
        <div class="row-actions">
          <ConfirmButton
            label={`Delete long agent messages (${formatBytes(use.overflow_bytes)})`}
            ask="Their short version stays. Files are not touched."
            disabled={busy}
            onConfirm={() => void purge()}
          />
        </div>
      )}
    </section>
  );
}
