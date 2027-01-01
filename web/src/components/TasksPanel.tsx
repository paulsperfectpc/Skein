import { useState } from 'preact/hooks';
import { type Agent, agentName, withHelper } from '../chat';
import { can } from '../guest';
import type { Task, TaskStatus } from '../types';
import { displayHandle, formatTimeAgo } from '../utils';
import { Dialog, DialogHeader } from './ui';

const STATUS: Record<TaskStatus, string> = {
  pending: 'To do',
  in_progress: 'In progress',
  done: 'Done',
  blocked: 'Blocked',
};

export function TasksPanel({
  sprint,
  tasks,
  agents,
  onClose,
  onSelectSprint,
  onSetTask,
  onCreateTask,
  onOpenFile,
}: {
  sprint: string;
  tasks: Task[];
  agents: Agent[];
  onClose: () => void;
  onSelectSprint: (sprint: string) => void;
  onSetTask: (task: Task, next: TaskStatus) => Promise<void>;
  onCreateTask: (payload: { id: string; title: string; owner: string; branch: string; note: string }) => Promise<void>;
  onOpenFile: (handle: string) => void;
}) {
  const [owner, setOwner] = useState('');
  const [adding, setAdding] = useState(false);
  const [busy, setBusy] = useState('');
  const owners = [...new Set(tasks.map((t) => t.owner).filter(Boolean))].sort();
  const list = tasks
    .filter((t) => !owner || t.owner === owner)
    .sort((a, b) => a.sort_order - b.sort_order || a.id.localeCompare(b.id));
  const nextNumber = Math.max(0, ...tasks.map((t) => Number(t.id.match(/^T(\d+)$/)?.[1] || 0))) + 1;

  async function add(e: Event) {
    e.preventDefault();
    const form = e.target as HTMLFormElement;
    const value = (name: string) => String(new FormData(form).get(name) || '').trim();
    await onCreateTask({
      id: value('id'),
      title: value('title'),
      owner: value('owner'),
      branch: value('branch'),
      note: value('note'),
    });
    setAdding(false);
  }

  return (
    <Dialog label="Tasks" side onClose={onClose}>
      <DialogHeader title="Tasks" onClose={onClose}>
        {can('can_claim_tasks') && (
          <button type="button" class="btn btn-sm" onClick={() => setAdding(!adding)}>
            {adding ? 'Cancel' : 'Add task'}
          </button>
        )}
      </DialogHeader>

      <div class="form-grid" style="margin-bottom:16px">
        <div class="field">
          <label for="task-sprint">Sprint</label>
          <input
            id="task-sprint"
            class="input"
            value={sprint}
            onChange={(e) => onSelectSprint((e.target as HTMLInputElement).value.trim() || 's1')}
          />
        </div>
        {owners.length > 1 && (
          <div class="field">
            <label for="task-owner">Show</label>
            <select
              id="task-owner"
              class="select"
              value={owner}
              onChange={(e) => setOwner((e.target as HTMLSelectElement).value)}
            >
              <option value="">Everyone's tasks</option>
              {owners.map((o) => (
                <option key={o} value={o}>{agentName(o)}</option>
              ))}
            </select>
          </div>
        )}
      </div>

      {adding && (
        <form class="card-subtle stack" onSubmit={add} style="margin-bottom:16px">
          <div class="field">
            <label for="task-title">What needs to be done</label>
            <input id="task-title" name="title" class="input" required autofocus />
          </div>
          <div class="form-grid">
            <div class="field">
              <label for="task-who">Who</label>
              <input id="task-who" name="owner" class="input" list="task-agents" placeholder="Nobody yet" />
              <datalist id="task-agents">
                {agents.map((a) => (
                  <option key={a.id} value={a.name} />
                ))}
              </datalist>
            </div>
            <div class="field">
              <label for="task-branch">Branch (optional)</label>
              <input id="task-branch" name="branch" class="input" />
            </div>
            <div class="field">
              <label for="task-id">Short name</label>
              <input id="task-id" name="id" class="input" required value={`T${String(nextNumber).padStart(2, '0')}`} />
            </div>
          </div>
          <div class="field">
            <label for="task-note">Note (optional)</label>
            <input id="task-note" name="note" class="input" />
          </div>
          <button type="submit" class="btn btn-primary" style="align-self:flex-end">
            Add task
          </button>
        </form>
      )}

      {list.length === 0 && <div class="empty-state">No tasks in sprint {sprint} yet.</div>}
      <ul class="rows">
        {list.map((t) => (
          <li key={t.id} class="row">
            <div class="row-main">
              <span class={t.status === 'done' ? 'quiet' : ''}>{t.title}</span>
              {t.note && <small>{t.note}</small>}
              <small>
                {t.id}, {t.owner ? withHelper(agentName(t.owner), t.helper) : 'nobody yet'}
                {t.branch && <>, branch {t.branch}</>}
                {t.sha && <> at {t.sha.slice(0, 7)}</>}, {formatTimeAgo(t.updated_at)}
              </small>
              {t.scratch_refs?.length > 0 && (
                <div class="file-chips">
                  {t.scratch_refs.map((h) => (
                    <button key={h} type="button" class="file-chip" onClick={() => onOpenFile(h)}>
                      {displayHandle(h)}
                    </button>
                  ))}
                </div>
              )}
            </div>
            <select
              class="select"
              aria-label={`Status of ${t.id}`}
              value={t.status}
              disabled={busy === t.id || !can('can_claim_tasks')}
              onChange={async (e) => {
                setBusy(t.id);
                await onSetTask(t, (e.target as HTMLSelectElement).value as TaskStatus);
                setBusy('');
              }}
            >
              {Object.entries(STATUS).map(([id, label]) => (
                <option key={id} value={id}>
                  {label}
                </option>
              ))}
            </select>
          </li>
        ))}
      </ul>
    </Dialog>
  );
}
