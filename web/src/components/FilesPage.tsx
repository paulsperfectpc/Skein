import { useState } from 'preact/hooks';
import { api } from '../api';
import { agentName } from '../chat';
import { isHost } from '../guest';
import type { ScratchObject } from '../types';
import { copyText, displayHandle, fileLimit, formatBytes, formatTimeAgo } from '../utils';
import { ConfirmButton, Dialog, DialogHeader, Icon } from './ui';

export function FilesPage({
  project,
  objects,
  loaded,
  maxFile,
  onUpload,
  onRefresh,
  onOpenFile,
  onNotify,
}: {
  project: string;
  objects: ScratchObject[];
  loaded: boolean;
  maxFile?: number;
  onUpload: (files: File[]) => Promise<string[]>;
  onRefresh: () => Promise<void>;
  onOpenFile: (handle: string) => void;
  onNotify: (msg: string, kind?: 'ok' | 'error' | 'info') => void;
}) {
  const [dragging, setDragging] = useState(false);
  const [busy, setBusy] = useState(false);
  const [note, setNote] = useState(false);
  const files = objects
    .filter((o) => o.kind !== 'overflow')
    .sort((a, b) => b.created_at.localeCompare(a.created_at));

  async function add(list?: FileList | File[] | null) {
    const picked = Array.from(list || []);
    if (!picked.length) return;
    setBusy(true);
    await onUpload(picked);
    setBusy(false);
  }

  async function act(run: () => Promise<unknown>, done: string) {
    setBusy(true);
    try {
      await run();
      await onRefresh();
      onNotify(done, 'ok');
    } catch (err) {
      onNotify(err instanceof Error ? err.message : 'That did not work. Try again.', 'error');
    } finally {
      setBusy(false);
    }
  }

  return (
    <div
      class={`page-wrap files ${dragging ? 'dragging' : ''}`}
      onDragOver={(e) => {
        e.preventDefault();
        setDragging(true);
      }}
      onDragLeave={(e) => {
        if (!e.currentTarget.contains(e.relatedTarget as Node)) setDragging(false);
      }}
      onDrop={(e) => {
        e.preventDefault();
        setDragging(false);
        void add(e.dataTransfer?.files);
      }}
    >
      <div class="page-header">
        <p class="page-subtitle">
          Files that you and the agents share in this project.
          {maxFile ? ` One file can have up to ${fileLimit(maxFile)}.` : ''}
        </p>
        <div class="pill-row">
          <button type="button" class="btn" onClick={() => setNote(true)}>
            New note
          </button>
          <label class={`btn btn-primary ${busy ? 'disabled' : ''}`}>
            {busy ? 'Working…' : 'Add files'}
            <input
              type="file"
              multiple
              class="visually-hidden"
              disabled={busy}
              onChange={(e) => {
                const el = e.target as HTMLInputElement;
                void add(el.files).then(() => (el.value = ''));
              }}
            />
          </label>
        </div>
      </div>

      {loaded && files.length === 0 && (
        <div class="empty-state">
          <h2>No files yet</h2>
          <p>Drop files anywhere on this page, or attach them to a message.</p>
        </div>
      )}

      <ul class="rows">
        {files.map((o) => (
          <li key={o.handle} class="row">
            <Icon name="file" />
            <div class="row-main">
              <button type="button" class="link" onClick={() => onOpenFile(o.handle)}>
                {o.filename}
              </button>
              <small>
                {formatBytes(o.raw_bytes ?? o.size_bytes)}, added by{' '}
                {/^(webui|user|human)$/i.test(o.uploader || '') ? 'you' : agentName(o.uploader?.replace(/^local$/, '') || 'an agent')}{' '}
                {formatTimeAgo(o.created_at)}
              </small>
            </div>
            <div class="row-actions">
                <button
                  type="button"
                  class="btn btn-sm btn-ghost"
                  title="Copies the short name agents use to open this file"
                  onClick={async () => {
                    const ok = await copyText(displayHandle(o.handle));
                    onNotify(ok ? `Copied ${displayHandle(o.handle)}` : displayHandle(o.handle), 'ok');
                  }}
                >
                  Copy reference
                </button>
                {isHost() && (
                  <ConfirmButton
                    label="Delete"
                    ask="Delete for good?"
                    disabled={busy}
                    onConfirm={() => void act(() => api.deleteScratch(project, o.handle), `Deleted ${o.filename}`)}
                  />
                )}
            </div>
          </li>
        ))}
      </ul>

      {note && (
        <Dialog label="New note" onClose={() => setNote(false)}>
          <DialogHeader title="New note" onClose={() => setNote(false)} />
          <form
            class="stack"
            onSubmit={(e) => {
              e.preventDefault();
              const data = new FormData(e.currentTarget);
              const name = String(data.get('name')).trim() || 'note.md';
              setNote(false);
              void add([new File([String(data.get('body'))], name, { type: 'text/plain' })]);
            }}
          >
            <div class="field">
              <label for="note-name">File name</label>
              <input id="note-name" name="name" class="input" defaultValue="note.md" />
            </div>
            <div class="field">
              <label for="note-body">Text</label>
              <textarea id="note-body" name="body" class="textarea" rows={10} required autofocus />
            </div>
            <button type="submit" class="btn btn-primary" style="align-self:flex-end">
              Save note
            </button>
          </form>
        </Dialog>
      )}
    </div>
  );
}
