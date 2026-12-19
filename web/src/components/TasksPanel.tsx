import { useMemo, useState } from 'preact/hooks';
import type { PresenceEntry, Task, TaskStatus } from '../types';
import { displayHandle, formatTimeAgo, nextTaskStatus } from '../utils';

interface TasksPanelProps {
  sprint: string;
  tasks: Task[];
  presence: PresenceEntry[];
  onCycleStatus: (task: Task, nextStatus: TaskStatus) => Promise<void>;
  onCreateTask: (payload: {
    id: string;
    title: string;
    owner: string;
    branch: string;
    note: string;
  }) => Promise<void>;
  onOpenScratch: (handle: string) => void;
  compact?: boolean;
}

export function TasksPanel({
  sprint,
  tasks,
  presence,
  onCycleStatus,
  onCreateTask,
  onOpenScratch,
  compact = false,
}: TasksPanelProps) {
  const [ownerFilter, setOwnerFilter] = useState<string>('all');
  const [statusFilter, setStatusFilter] = useState<string>('all');
  const [showAdd, setShowAdd] = useState(false);
  const [busyId, setBusyId] = useState<string | null>(null);

  const [newId, setNewId] = useState('');
  const [newTitle, setNewTitle] = useState('');
  const [newOwner, setNewOwner] = useState('');
  const [newBranch, setNewBranch] = useState('');
  const [newNote, setNewNote] = useState('');

  const presenceMap = useMemo(() => {
    const map = new Map<string, PresenceEntry>();
    for (const p of presence) {
      map.set(p.agent_id, p);
    }
    return map;
  }, [presence]);

  const owners = useMemo(() => {
    const set = new Set<string>();
    for (const t of tasks) if (t.owner) set.add(t.owner);
    for (const p of presence) if (p.agent_id) set.add(p.agent_id);
    return Array.from(set).sort();
  }, [tasks, presence]);

  const sortedTasks = useMemo(() => {
    return [...tasks]
      .filter((t) => (ownerFilter === 'all' ? true : t.owner === ownerFilter))
      .filter((t) => (statusFilter === 'all' ? true : t.status === statusFilter))
      .sort((a, b) => (a.sort_order - b.sort_order) || a.id.localeCompare(b.id));
  }, [tasks, ownerFilter, statusFilter]);

  const doneCount = tasks.filter((t) => t.status === 'done').length;
  const pct = tasks.length > 0 ? Math.round((doneCount / tasks.length) * 100) : 0;

  async function handleCycle(task: Task) {
    setBusyId(task.id);
    try {
      await onCycleStatus(task, nextTaskStatus(task.status));
    } finally {
      setBusyId(null);
    }
  }

  async function handleAdd(e: Event) {
    e.preventDefault();
    if (!newId.trim() || !newTitle.trim()) return;
    await onCreateTask({
      id: newId.trim(),
      title: newTitle.trim(),
      owner: newOwner.trim() || 'Unassigned',
      branch: newBranch.trim(),
      note: newNote.trim(),
    });
    setNewId('');
    setNewTitle('');
    setNewOwner('');
    setNewBranch('');
    setNewNote('');
    setShowAdd(false);
  }

  return (
    <section class="card">
      <div class="card-header">
        <div>
          <h2 class="card-title">
            Live Tasks
            <span class="badge badge-green">
              {doneCount}/{tasks.length} ({pct}%)
            </span>
            <span class="badge">sprint:{sprint}</span>
          </h2>
          <p class="card-subtitle">
            Atomic NATS KV CAS claims — click any status pill to cycle safely.
          </p>
        </div>
        <button class="btn btn-sm" type="button" onClick={() => setShowAdd(!showAdd)}>
          {showAdd ? 'Close' : '+ Task'}
        </button>
      </div>

      {/* Sprint Progress Bar */}
      <div style="margin-bottom: 12px">
        <div class="progress-track">
          <div class="progress-fill" style={{ width: `${pct}%` }} />
        </div>
      </div>

      {/* Agent Filter Pills with Live Presence Dots */}
      <div class="pill-row">
        <button
          type="button"
          class={`filter-pill ${ownerFilter === 'all' ? 'active' : ''}`}
          onClick={() => setOwnerFilter('all')}
        >
          All Agents ({tasks.length})
        </button>
        {owners.map((agent) => {
          const p = presenceMap.get(agent);
          const st = p?.status || 'offline';
          const count = tasks.filter((t) => t.owner === agent).length;
          return (
            <button
              key={agent}
              type="button"
              class={`filter-pill ${ownerFilter === agent ? 'active' : ''}`}
              onClick={() => setOwnerFilter(agent)}
              title={
                p
                  ? `${agent} · ${st}${p.current_task ? ` · ${p.current_task}` : ''}${
                      p.model ? ` · ${p.model}` : ''
                    }`
                  : `${agent} · offline`
              }
            >
              <span class={`dot dot-${st}`} />
              {agent}
              <span class="mono" style="opacity:0.75">
                {count}
              </span>
            </button>
          );
        })}
      </div>

      {!compact && (
        <div class="pill-row">
          {(['all', 'pending', 'in_progress', 'done', 'blocked'] as const).map((st) => (
            <button
              key={st}
              type="button"
              class={`filter-pill ${statusFilter === st ? 'active' : ''}`}
              onClick={() => setStatusFilter(st)}
            >
              {st}
            </button>
          ))}
        </div>
      )}

      {showAdd && (
        <form
          onSubmit={handleAdd}
          style="margin-bottom:14px;padding:12px;border-radius:8px;background:var(--bg-subtle);border:1px solid var(--border)"
        >
          <div class="form-grid">
            <div class="field">
              <label>Task ID</label>
              <input
                class="input mono"
                required
                placeholder="T01"
                value={newId}
                onInput={(e) => setNewId((e.target as HTMLInputElement).value)}
              />
            </div>
            <div class="field">
              <label>Owner</label>
              <input
                class="input"
                placeholder="Neon-Core"
                value={newOwner}
                onInput={(e) => setNewOwner((e.target as HTMLInputElement).value)}
              />
            </div>
            <div class="field">
              <label>Branch</label>
              <input
                class="input mono"
                placeholder="feat/my-change"
                value={newBranch}
                onInput={(e) => setNewBranch((e.target as HTMLInputElement).value)}
              />
            </div>
          </div>
          <div class="field" style="margin-top:8px">
            <label>Title</label>
            <input
              class="input"
              required
              placeholder="Implement atomic KV claim handler"
              value={newTitle}
              onInput={(e) => setNewTitle((e.target as HTMLInputElement).value)}
            />
          </div>
          <div class="field" style="margin-top:8px">
            <label>Note</label>
            <input
              class="input"
              placeholder="Optional acceptance criteria or handoff note"
              value={newNote}
              onInput={(e) => setNewNote((e.target as HTMLInputElement).value)}
            />
          </div>
          <div style="display:flex;justify-content:flex-end;gap:8px;margin-top:10px">
            <button class="btn btn-sm" type="button" onClick={() => setShowAdd(false)}>
              Cancel
            </button>
            <button class="btn btn-sm btn-primary" type="submit">
              Save Task
            </button>
          </div>
        </form>
      )}

      {sortedTasks.length === 0 ? (
        <div class="empty-state">No tasks match the current filter.</div>
      ) : (
        <div class="task-list">
          {sortedTasks.map((task) => {
            const p = presenceMap.get(task.owner);
            const dotClass = p ? `dot-${p.status}` : 'dot-offline';
            return (
              <div class="task-row" key={task.id}>
                <button
                  type="button"
                  class={`status-btn st-${task.status}`}
                  disabled={busyId === task.id}
                  onClick={() => handleCycle(task)}
                  title={`CAS rev=${task.revision} — click to advance to ${nextTaskStatus(
                    task.status
                  )}`}
                >
                  {busyId === task.id ? '…' : task.status}
                </button>

                <div style="min-width:0">
                  <div style="display:flex;align-items:center;gap:7px;flex-wrap:wrap">
                    <span class="mono" style="font-weight:700;color:var(--accent)">
                      {task.id}
                    </span>
                    <span style="font-weight:600">{task.title}</span>
                  </div>

                  {task.note && (
                    <div style="font-size:12.5px;color:var(--text-muted);margin-top:3px">
                      {task.note}
                    </div>
                  )}

                  <div class="task-meta">
                    <span style="display:inline-flex;align-items:center;gap:5px">
                      <span class={`dot ${dotClass}`} />
                      {task.owner || 'Unassigned'}
                    </span>
                    {task.branch && <span class="badge">⎇ {task.branch}</span>}
                    {task.sha && <span class="badge badge-accent">@{task.sha.slice(0, 7)}</span>}
                    {task.depends_on?.length > 0 && (
                      <span class="badge">deps: {task.depends_on.join(', ')}</span>
                    )}
                    {task.scratch_refs?.map((ref) => (
                      <button
                        key={ref}
                        type="button"
                        class="scratch-chip"
                        onClick={() => onOpenScratch(ref)}
                        title="Preview or download scratch attachment"
                      >
                        📎 {displayHandle(ref)}
                      </button>
                    ))}
                  </div>
                </div>

                <div style="text-align:right;font-size:11px;color:var(--text-dim);white-space:nowrap">
                  <div class="mono">rev {task.revision}</div>
                  <div>{formatTimeAgo(task.updated_at)}</div>
                </div>
              </div>
            );
          })}
        </div>
      )}
    </section>
  );
}
