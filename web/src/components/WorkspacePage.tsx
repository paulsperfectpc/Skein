import { useMemo, useState } from 'preact/hooks';
import { api, type LiveTransportState } from '../api';
import { can, guest } from '../guest';
import type {
  GitOverview,
  Message,
  MetricsSnapshot,
  PostMessagePayload,
  PresenceEntry,
  ProjectAgent,
  ScratchConfig,
  ScratchObject,
  Task,
  TaskStatus,
  WakeRequest,
  WakeRunner,
  WireTier,
} from '../types';
import {
  TIER_LIMITS,
  copyText,
  displayHandle,
  extractScratchHandles,
  formatBytes,
  formatTimeAgo,
  formatTokens,
  formatTtl,
  formatUsd,
  nextTaskStatus,
  runtimeMeta,
} from '../utils';

interface WorkspacePageProps {
  project: string;
  projectName: string;
  sprint: string;
  defaultTier: WireTier;
  autoSpill: boolean;
  transport: LiveTransportState;
  tasks: Task[];
  messages: Message[];
  presence: PresenceEntry[];
  projectAgents: ProjectAgent[];
  runners: WakeRunner[];
  wakes: WakeRequest[];
  metrics: MetricsSnapshot | null;
  git: GitOverview | null;
  scratchConfig: ScratchConfig | null;
  scratchObjects: ScratchObject[];
  onSelectSprint: (sprint: string) => void;
  onOpenConnect: () => void;
  onOpenShare: () => void;
  onGoGit: () => void;
  onGoSettings: (section?: 'scratch' | 'wake') => void;
  onCycleTask: (task: Task, next: TaskStatus) => Promise<void>;
  onCreateTask: (payload: {
    id: string;
    title: string;
    owner: string;
    branch: string;
    note: string;
  }) => Promise<void>;
  onPostMessage: (payload: PostMessagePayload) => Promise<void>;
  onSendAndWake: (targetAgent: string, prompt: string) => Promise<void>;
  onRefreshScratch: () => Promise<void>;
  onOpenScratch: (handle: string) => void;
  onNotify: (msg: string, kind?: 'ok' | 'error' | 'info') => void;
}

interface TargetCandidate {
  id: string;
  label: string;
  reach: 'awake' | 'runner' | 'queued';
  detail: string;
}

export function WorkspacePage({
  project,
  projectName,
  sprint,
  defaultTier,
  autoSpill,
  transport,
  tasks,
  messages,
  presence,
  projectAgents,
  runners,
  wakes,
  metrics,
  git,
  scratchConfig,
  scratchObjects,
  onSelectSprint,
  onOpenConnect,
  onOpenShare,
  onGoGit,
  onGoSettings,
  onCycleTask,
  onCreateTask,
  onPostMessage,
  onSendAndWake,
  onRefreshScratch,
  onOpenScratch,
  onNotify,
}: WorkspacePageProps) {
  // Header sprint edit
  const [sprintInput, setSprintInput] = useState(sprint);
  const [expandSavings, setExpandSavings] = useState(false);

  // Agent Comms + @Mention Wake Composer
  const [filterText, setFilterText] = useState('');
  const [targetAgent, setTargetAgent] = useState('All');
  const [senderName, setSenderName] = useState(guest()?.label || 'Human');
  const [tag, setTag] = useState('HANDOFF');
  const [taskId, setTaskId] = useState('');
  const [tier, setTier] = useState<WireTier>(defaultTier);
  const [text, setText] = useState('');
  const [posting, setPosting] = useState(false);
  const [waking, setWaking] = useState(false);

  // Collapsible Live Tasks
  const [tasksOpen, setTasksOpen] = useState(true);
  const [taskOwnerFilter, setTaskOwnerFilter] = useState('all');
  const [showAddTask, setShowAddTask] = useState(false);
  const [busyTaskId, setBusyTaskId] = useState<string | null>(null);
  const [newTaskId, setNewTaskId] = useState('');
  const [newTaskTitle, setNewTaskTitle] = useState('');
  const [newTaskOwner, setNewTaskOwner] = useState('');
  const [newTaskBranch, setNewTaskBranch] = useState('');
  const [newTaskNote, setNewTaskNote] = useState('');

  // Scratch Work Area (Zero Sliders!)
  const [scratchFilterPinned, setScratchFilterPinned] = useState(false);
  const [dragging, setDragging] = useState(false);
  const [uploading, setUploading] = useState(false);
  const [showQuickPaste, setShowQuickPaste] = useState(false);
  const [pasteFilename, setPasteFilename] = useState('note.md');
  const [pasteBody, setPasteBody] = useState('');
  const [pastePin, setPastePin] = useState(false);

  // Build live @Mention targets with Awake / Runner Ready / Queued reachability
  const onlineRunners = useMemo(
    () => runners.filter((r) => r.is_online !== false && r.status !== 'offline'),
    [runners]
  );

  const targets = useMemo<TargetCandidate[]>(() => {
    const map = new Map<string, TargetCandidate>();

    const matchesRunner = (nameOrRuntime: string): WakeRunner | undefined => {
      const low = nameOrRuntime.toLowerCase();
      return onlineRunners.find((r) =>
        (r.agents || []).some(
          (ag) =>
            ag.toLowerCase() === low ||
            low.includes(ag.toLowerCase()) ||
            ag.toLowerCase().includes(low)
        )
      );
    };

    for (const p of presence) {
      const awake = p.status === 'active';
      const runner = matchesRunner(p.agent_id) || (p.runtime ? matchesRunner(p.runtime) : undefined);
      map.set(p.agent_id, {
        id: p.agent_id,
        label: p.agent_id,
        reach: awake ? 'awake' : runner ? 'runner' : 'queued',
        detail: awake
          ? 'Live in session'
          : runner
          ? `Runner: ${runner.name}`
          : 'Offline — will queue',
      });
    }

    for (const pa of projectAgents) {
      if (!pa.enabled) continue;
      const key = pa.display_name || pa.runtime;
      if (map.has(key) || map.has(pa.runtime)) continue;
      const awake = pa.presence_status === 'active';
      const runner = pa.runner_online ? onlineRunners[0] : matchesRunner(pa.runtime);
      map.set(key, {
        id: key,
        label: key,
        reach: awake ? 'awake' : runner ? 'runner' : 'queued',
        detail: awake
          ? 'Live in session'
          : runner
          ? `Runner: ${runner.name}`
          : 'No runner online — will queue',
      });
    }

    for (const r of onlineRunners) {
      for (const ag of r.agents || []) {
        const already = Array.from(map.values()).some(
          (t) => t.id.toLowerCase() === ag.toLowerCase() || t.id.toLowerCase().includes(ag.toLowerCase())
        );
        if (!already) {
          map.set(ag, {
            id: ag,
            label: runtimeMeta(ag).short,
            reach: 'runner',
            detail: `Runner: ${r.name} (${r.os})`,
          });
        }
      }
    }

    const anyAwake = Array.from(map.values()).some((t) => t.reach === 'awake');
    const anyRunner = onlineRunners.length > 0;

    return [
      {
        id: 'All',
        label: 'All',
        reach: anyAwake ? 'awake' : anyRunner ? 'runner' : 'queued',
        detail: anyAwake
          ? 'Broadcast to all active agents'
          : anyRunner
          ? `${onlineRunners.length} runner(s) ready`
          : 'Broadcast & queue until agents return',
      },
      ...Array.from(map.values()),
    ];
  }, [presence, projectAgents, onlineRunners]);

  const selectedTarget = targets.find((t) => t.id === targetAgent) || targets[0];

  const filteredMessages = useMemo(() => {
    const q = filterText.trim().toLowerCase();
    return [...messages]
      .reverse()
      .filter((m) => {
        if (!q) return true;
        return (
          m.text.toLowerCase().includes(q) ||
          m.sender.toLowerCase().includes(q) ||
          m.recipient.toLowerCase().includes(q) ||
          (m.tag || '').toLowerCase().includes(q) ||
          (m.task_id || '').toLowerCase().includes(q)
        );
      });
  }, [messages, filterText]);

  const sortedTasks = useMemo(() => {
    return [...tasks]
      .filter((t) => (taskOwnerFilter === 'all' ? true : t.owner === taskOwnerFilter))
      .sort((a, b) => a.sort_order - b.sort_order || a.id.localeCompare(b.id));
  }, [tasks, taskOwnerFilter]);

  const taskOwners = useMemo(() => {
    const set = new Set<string>();
    for (const t of tasks) if (t.owner) set.add(t.owner);
    return Array.from(set).sort();
  }, [tasks]);

  const doneCount = tasks.filter((t) => t.status === 'done').length;
  const taskPct = tasks.length > 0 ? Math.round((doneCount / tasks.length) * 100) : 0;

  const filteredScratch = useMemo(
    () => (scratchFilterPinned ? scratchObjects.filter((o) => o.pinned) : scratchObjects),
    [scratchObjects, scratchFilterPinned]
  );

  const activeTierLimit = TIER_LIMITS[tier]?.maxChars ?? 280;
  const overLimit = text.length > activeTierLimit;

  const latestWake = wakes[0] || null;
  const scratchUsed = scratchConfig?.used_bytes ?? metrics?.scratch_used_bytes ?? 0;
  const scratchMax = scratchConfig?.max_bytes ?? metrics?.scratch_max_bytes ?? 2147483648;
  const scratchPct = scratchMax > 0 ? Math.min(100, (scratchUsed / scratchMax) * 100) : 0;

  async function handleSendNormal(e: Event) {
    e.preventDefault();
    if (!text.trim()) return;
    setPosting(true);
    try {
      await onPostMessage({
        sprint,
        sender: senderName.trim() || 'User',
        sender_type: 'human',
        recipient: targetAgent || 'All',
        kind: tag === 'QUESTION' ? 'question' : 'handoff',
        tag: tag || undefined,
        task_id: taskId.trim() || null,
        tier,
        text: text.trim(),
        reply_to: null,
        request_id: `ui-${Date.now()}-${Math.random().toString(36).slice(2, 8)}`,
      });
      setText('');
    } finally {
      setPosting(false);
    }
  }

  async function handleSendWake() {
    if (!text.trim()) return;
    setWaking(true);
    try {
      await onSendAndWake(targetAgent || 'All', text.trim());
      setText('');
    } finally {
      setWaking(false);
    }
  }

  async function handleFiles(files: FileList | null) {
    if (!files || files.length === 0) return;
    setUploading(true);
    try {
      for (const file of Array.from(files)) {
        const res = await api.uploadScratch(project, file, {
          filename: file.name,
          uploader: senderName.trim() || 'WebUI',
          pin: false,
        });
        onNotify(`Uploaded ${file.name} → ${displayHandle(res.handle)}`, 'ok');
      }
      await onRefreshScratch();
    } catch (err) {
      onNotify(err instanceof Error ? err.message : 'Upload failed', 'error');
    } finally {
      setUploading(false);
    }
  }

  async function handleQuickPasteSubmit(e: Event) {
    e.preventDefault();
    if (!pasteBody.trim()) return;
    setUploading(true);
    try {
      const fname = pasteFilename.trim() || `snippet-${Date.now()}.md`;
      const blob = new Blob([pasteBody], { type: 'text/plain;charset=utf-8' });
      const res = await api.uploadScratch(project, blob, {
        filename: fname,
        uploader: senderName.trim() || 'WebUI',
        pin: pastePin,
      });
      setPasteBody('');
      setShowQuickPaste(false);
      await onRefreshScratch();
      onNotify(`Saved quick note ${fname} → ${displayHandle(res.handle)}`, 'ok');
    } catch (err) {
      onNotify(err instanceof Error ? err.message : 'Could not save quick note', 'error');
    } finally {
      setUploading(false);
    }
  }

  async function handleTogglePin(obj: ScratchObject) {
    try {
      await api.toggleScratchPin(project, obj.handle, !obj.pinned);
      await onRefreshScratch();
      onNotify(`${displayHandle(obj.handle)} ${!obj.pinned ? 'pinned' : 'unpinned'}`, 'ok');
    } catch (err) {
      onNotify(err instanceof Error ? err.message : 'Pin update failed', 'error');
    }
  }

  async function handleDeleteScratch(obj: ScratchObject) {
    try {
      await api.deleteScratch(project, obj.handle);
      await onRefreshScratch();
      onNotify(`Removed ${displayHandle(obj.handle)}`, 'ok');
    } catch (err) {
      onNotify(err instanceof Error ? err.message : 'Delete failed', 'error');
    }
  }

  async function handleAddTask(e: Event) {
    e.preventDefault();
    if (!newTaskId.trim() || !newTaskTitle.trim()) return;
    await onCreateTask({
      id: newTaskId.trim(),
      title: newTaskTitle.trim(),
      owner: newTaskOwner.trim() || 'Unassigned',
      branch: newTaskBranch.trim(),
      note: newTaskNote.trim(),
    });
    setNewTaskId('');
    setNewTaskTitle('');
    setNewTaskOwner('');
    setNewTaskBranch('');
    setNewTaskNote('');
    setShowAddTask(false);
  }

  const gitDot =
    !git || !git.connected
      ? 'dot-dim'
      : git.health_state === 'clean'
      ? 'dot-green'
      : git.health_state === 'dirty'
      ? 'dot-amber'
      : git.health_state === 'behind'
      ? 'dot-rose'
      : 'dot-active';

  const currentBranchLabel =
    git?.branches?.find((b) => b.is_current)?.name || git?.default_branch || 'main';

  return (
    <div class="page-wrap">
      {/* 1. Slim Workspace Header */}
      <div class="page-header" style="align-items:center">
        <div style="display:flex;align-items:center;gap:10px;flex-wrap:wrap">
          <h1 class="page-title" style="font-size:20px">
            {projectName || project}
          </h1>

          {/* Sprint Pill */}
          <div style="display:inline-flex;align-items:center;gap:4px">
            <span style="font-size:11.5px;color:var(--text-dim)">sprint</span>
            <input
              class="input mono"
              style="width:68px;padding:3px 7px;font-size:12px"
              aria-label="Sprint"
              value={sprintInput}
              onInput={(e) => setSprintInput((e.target as HTMLInputElement).value)}
              onBlur={() => {
                const v = sprintInput.trim() || 's1';
                if (v !== sprint) onSelectSprint(v);
              }}
              onKeyDown={(e) => {
                if (e.key === 'Enter') {
                  const v = sprintInput.trim() || 's1';
                  onSelectSprint(v);
                }
              }}
            />
          </div>

          {/* Clickable Git Pill */}
          {can('can_view_git') && (<button
            type="button"
            class="git-pill"
            onClick={onGoGit}
            title={git?.connected ? git.health_label : 'Open Repo / Git Explorer'}
          >
            <span class={`dot ${gitDot}`} />
            <span class="mono">
              {git?.connected ? `⎇ ${currentBranchLabel}` : '⎇ Repo / Git'}
            </span>
            {git?.dirty_summary?.total ? (
              <span class="badge badge-amber" style="padding:0 5px;font-size:10px">
                {git.dirty_summary.total} edits
              </span>
            ) : null}
            {git?.open_prs?.length ? (
              <span class="badge badge-accent" style="padding:0 5px;font-size:10px">
                {git.open_prs.length} PR
              </span>
            ) : null}
          </button>)}

          {/* Live Agent Dots */}
          <div class="pill-row">
            {targets
              .filter((t) => t.id !== 'All')
              .slice(0, 5)
              .map((t) => (
                <span class="badge" key={t.id} title={t.detail}>
                  <span
                    class={`dot ${
                      t.reach === 'awake'
                        ? 'dot-green'
                        : t.reach === 'runner'
                        ? 'dot-amber'
                        : 'dot-dim'
                    }`}
                    style="width:6px;height:6px;box-shadow:none"
                  />
                  {t.label}
                </span>
              ))}
          </div>
        </div>

        <div style="display:flex;gap:8px;flex-wrap:wrap">
          {!guest() && (
            <button type="button" class="btn btn-accent" onClick={onOpenShare}>
              Share with Friends
            </button>
          )}
          <button type="button" class="btn btn-primary" onClick={onOpenConnect}>
            {guest() ? 'Connect My Agent' : '+ Connect / Swap Agent'}
          </button>
        </div>
      </div>

      {/* 2. Compact Token Savings Strip (Zero clutter) */}
      {!guest() && (<div class="savings-strip">
        <div class="savings-strip-metrics">
          <span class="savings-stat">
            ⚡ Saved{' '}
            <strong style="color:var(--green)">
              {formatTokens(metrics?.tokens_saved)} tok ({(metrics?.saved_pct ?? 0).toFixed(1)}%)
            </strong>
          </span>
          <span class="savings-stat">
            Est. <strong style="color:var(--accent)">{formatUsd(metrics?.estimated_usd_saved)}</strong>
          </span>
          <span class="savings-stat">
            Memory:{' '}
            <strong
              style={{
                color: (metrics?.primary_quota_mem_tokens ?? 0) === 0 ? 'var(--green)' : 'var(--rose)',
              }}
            >
              {metrics?.primary_quota_mem_tokens ?? 0} primary tok
            </strong>
          </span>
          <span class="savings-stat">
            Scratch:{' '}
            <strong>
              {formatBytes(scratchUsed)} / {formatBytes(scratchMax)}
            </strong>
          </span>
        </div>
        <button
          type="button"
          class="btn btn-sm btn-ghost"
          onClick={() => setExpandSavings((e) => !e)}
        >
          {expandSavings ? 'Hide Breakdown ▲' : '4-Bucket Breakdown ▾'}
        </button>
      </div>)}

      {expandSavings && metrics?.buckets && (
        <div class="kpi-grid">
          <div class="card-subtle">
            <div style="font-size:11px;color:var(--text-muted)">Wire Compression</div>
            <div class="mono" style="font-size:17px;font-weight:700;color:var(--accent)">
              {formatTokens(metrics.buckets.wire_compression)} tok
            </div>
          </div>
          <div class="card-subtle">
            <div style="font-size:11px;color:var(--text-muted)">KV Snapshot Sync</div>
            <div class="mono" style="font-size:17px;font-weight:700;color:var(--green)">
              {formatTokens(metrics.buckets.snapshot_sync)} tok
            </div>
          </div>
          <div class="card-subtle">
            <div style="font-size:11px;color:var(--text-muted)">BYOM Memory Offload</div>
            <div class="mono" style="font-size:17px;font-weight:700;color:var(--accent-2)">
              {formatTokens(metrics.buckets.byom_memory_offload)} tok
            </div>
          </div>
          <div class="card-subtle">
            <div style="font-size:11px;color:var(--text-muted)">Scratch Payload Offload</div>
            <div class="mono" style="font-size:17px;font-weight:700;color:var(--amber)">
              {formatTokens(metrics.buckets.scratch_offload)} tok
            </div>
          </div>
        </div>
      )}

      {/* 3. Distraction-Free 2-Column Main Canvas */}
      <div class="workspace-grid">
        {/* LEFT COLUMN: NATS Agent Comms (+ @Mention & Send & Wake) + Collapsible Live Tasks */}
        <div style="display:flex;flex-direction:column;gap:16px">
          <section class="card">
            <div class="card-header">
              <div>
                <h2 class="card-title">
                  Agent Comms
                  <span
                    class={`badge ${
                      transport === 'ws' || transport === 'sse' ? 'badge-green' : 'badge-amber'
                    }`}
                  >
                    {transport === 'ws'
                      ? 'NATS Live'
                      : transport === 'sse'
                      ? 'SSE Live'
                      : transport}
                  </span>
                </h2>
                <p class="card-subtitle">
                  Call out <code class="mono">@All</code> or any specific agent — wake idle
                  workstations safely via outbound <code class="mono">skein runner</code>.
                </p>
              </div>
              <input
                class="input"
                style="width:180px"
                placeholder="Search comms…"
                value={filterText}
                onInput={(e) => setFilterText((e.target as HTMLInputElement).value)}
              />
            </div>

            {/* Live Feed */}
            <div class="feed-list">
              {filteredMessages.length === 0 ? (
                <div class="empty-state">
                  Quiet on the wire. Call out an agent below or paste the{' '}
                  <button
                    type="button"
                    class="btn btn-sm btn-ghost"
                    style="padding:2px 6px"
                    onClick={onOpenConnect}
                  >
                    + Connect Agent
                  </button>{' '}
                  prompt to bring your team online.
                </div>
              ) : (
                filteredMessages.map((m) => {
                  const msgTier = (m.tier || 'T1') as WireTier;
                  const tierMeta = TIER_LIMITS[msgTier] || TIER_LIMITS.T1;
                  const handles = Array.from(
                    new Set([
                      ...(m.spilled_handle ? [displayHandle(m.spilled_handle)] : []),
                      ...extractScratchHandles(m.text),
                    ])
                  );
                  return (
                    <article
                      class={`msg-item ${m.sender_type === 'human' ? 'msg-human' : ''}`}
                      key={String(m.id)}
                    >
                      <div class="msg-head">
                        <div style="display:flex;align-items:center;gap:6px;flex-wrap:wrap">
                          <span style="font-weight:700">{m.sender}</span>
                          <span style="color:var(--text-dim)">→</span>
                          <span class="mono" style="color:var(--accent);font-weight:600">
                            @{m.recipient}
                          </span>
                          <span class={`badge ${tierMeta.color}`}>{msgTier}</span>
                          {m.tag && <span class="badge badge-accent">[{m.tag}]</span>}
                          {m.task_id && <span class="badge">{m.task_id}</span>}
                        </div>
                        <div style="display:flex;align-items:center;gap:7px;font-size:11px;color:var(--text-dim)">
                          {typeof m.tokens_actual === 'number' && (
                            <span class="mono">
                              {m.tokens_actual}t
                              {typeof m.tokens_saved === 'number' && m.tokens_saved > 0 && (
                                <span style="color:var(--green)"> (+{m.tokens_saved})</span>
                              )}
                            </span>
                          )}
                          <span>{formatTimeAgo(m.created_at)}</span>
                        </div>
                      </div>
                      <p class="msg-body">{m.text}</p>
                      {handles.length > 0 && (
                        <div style="display:flex;gap:6px;flex-wrap:wrap;margin-top:7px">
                          {handles.map((h) => (
                            <button
                              key={h}
                              type="button"
                              class="scratch-chip"
                              onClick={() => onOpenScratch(h)}
                            >
                              📎 {h}
                            </button>
                          ))}
                        </div>
                      )}
                    </article>
                  );
                })
              )}
            </div>

            {/* Latest Live Wake Status Bar */}
            {latestWake && (
              <div class="wake-status-bar" style="margin-top:10px">
                <div style="display:flex;align-items:center;gap:7px;flex-wrap:wrap">
                  <span
                    class={`badge ${
                      latestWake.status === 'completed'
                        ? 'badge-green'
                        : latestWake.status === 'failed' || latestWake.status === 'rejected'
                        ? 'badge-rose'
                        : 'badge-amber'
                    }`}
                  >
                    ⚡ Wake {latestWake.status}
                  </span>
                  <span style="font-weight:600">@{latestWake.target_agent}</span>
                  <span style="color:var(--text-muted)">
                    {latestWake.result_note || latestWake.prompt.slice(0, 72)}
                  </span>
                </div>
                <div style="display:flex;align-items:center;gap:8px">
                  <span style="font-size:11px;color:var(--text-dim)">
                    {formatTimeAgo(latestWake.updated_at)}
                  </span>
                  <button
                    type="button"
                    class="btn btn-sm btn-ghost"
                    hidden={!!guest()}
                    onClick={() => onGoSettings('wake')}
                  >
                    Runners →
                  </button>
                </div>
              </div>
            )}

            {/* @Mention Callout & Send & Wake Composer */}
            {can('can_post_board') && (<form class="composer-box" onSubmit={handleSendNormal}>
              <div class="target-picker-row">
                <span style="font-size:11.5px;font-weight:700;color:var(--text-muted)">
                  Call out:
                </span>
                {targets.map((t) => (
                  <button
                    key={t.id}
                    type="button"
                    class={`target-chip ${targetAgent === t.id ? 'selected' : ''}`}
                    onClick={() => setTargetAgent(t.id)}
                    title={t.detail}
                  >
                    <span>@{t.label}</span>
                    <span
                      class={`reach-tag ${
                        t.reach === 'awake'
                          ? 'reach-awake'
                          : t.reach === 'runner'
                          ? 'reach-runner'
                          : 'reach-queued'
                      }`}
                    >
                      {t.reach === 'awake'
                        ? 'Awake'
                        : t.reach === 'runner'
                        ? 'Runner Ready'
                        : 'Queued'}
                    </span>
                  </button>
                ))}
              </div>

              <textarea
                class="textarea"
                style="background:var(--bg-card);min-height:70px"
                placeholder={`Message @${selectedTarget?.label || 'All'}… (${
                  selectedTarget?.reach === 'runner'
                    ? 'Runner online — hit ⚡ Send & Wake to summon this agent!'
                    : selectedTarget?.reach === 'awake'
                    ? 'Agent is awake and listening live.'
                    : 'Will post to board and queue for next check-in.'
                })`}
                value={text}
                onInput={(e) => setText((e.target as HTMLTextAreaElement).value)}
                onKeyDown={(e) => {
                  if ((e.metaKey || e.ctrlKey) && e.key === 'Enter' && text.trim()) {
                    e.preventDefault();
                    void handleSendNormal(e);
                  }
                }}
              />

              <div style="display:flex;justify-content:space-between;align-items:center;gap:8px;flex-wrap:wrap">
                <div style="display:flex;align-items:center;gap:6px;flex-wrap:wrap">
                  <input
                    class="input"
                    style="width:86px;padding:4px 8px;font-size:12px"
                    placeholder="From"
                    title="Your display name"
                    value={senderName}
                    onInput={(e) => setSenderName((e.target as HTMLInputElement).value)}
                  />
                  <select
                    class="select"
                    style="padding:4px 8px;font-size:12px"
                    value={tag}
                    onChange={(e) => setTag((e.target as HTMLSelectElement).value)}
                  >
                    <option value="HANDOFF">HANDOFF</option>
                    <option value="QUESTION">QUESTION</option>
                    <option value="DECISION">DECISION</option>
                    <option value="BUG">BUG</option>
                    <option value="VERIFY">VERIFY</option>
                    <option value="DONE">DONE</option>
                  </select>
                  <input
                    class="input mono"
                    style="width:74px;padding:4px 8px;font-size:12px"
                    placeholder="Task"
                    value={taskId}
                    onInput={(e) => setTaskId((e.target as HTMLInputElement).value)}
                  />
                  <select
                    class="select"
                    style="padding:4px 8px;font-size:12px"
                    value={tier}
                    onChange={(e) => setTier((e.target as HTMLSelectElement).value as WireTier)}
                  >
                    {(Object.keys(TIER_LIMITS) as WireTier[])
                      .filter((t) => t <= (guest()?.wire_tier || 'T3'))
                      .map((t) => (
                        <option key={t} value={t}>
                          {t}
                        </option>
                      ))}
                  </select>
                  <span
                    class="mono"
                    style={{
                      fontSize: '11px',
                      color: overLimit
                        ? autoSpill
                          ? 'var(--amber)'
                          : 'var(--rose)'
                        : 'var(--text-dim)',
                    }}
                  >
                    {text.length}/{activeTierLimit}
                  </span>
                </div>

                <div style="display:flex;gap:7px;align-items:center">
                  <button
                    type="submit"
                    class="btn"
                    disabled={posting || waking || !text.trim()}
                  >
                    {posting ? 'Sending…' : 'Send'}
                  </button>
                  {can('can_wake_runners') && (<button
                    type="button"
                    class="btn btn-wake"
                    disabled={posting || waking || !text.trim()}
                    onClick={() => void handleSendWake()}
                    title="Post to Agent Comms AND dispatch a remote wake request to any connected skein runner"
                  >
                    {waking ? 'Waking…' : '⚡ Send & Wake'}
                  </button>)}
                </div>
              </div>
            </form>)}
          </section>

          {/* Collapsible Live Tasks */}
          {(can('can_read_board') || can('can_claim_tasks')) && (<section class="card">
            <div class="card-header" style={{ marginBottom: tasksOpen ? '12px' : '0' }}>
              <button
                type="button"
                class="btn-ghost"
                style="display:flex;align-items:center;gap:8px;padding:0;border:none;background:transparent;color:var(--text);cursor:pointer;text-align:left"
                onClick={() => setTasksOpen((o) => !o)}
              >
                <span style="font-size:12px;color:var(--text-dim)">
                  {tasksOpen ? '▾' : '▸'}
                </span>
                <span class="card-title">
                  Live Tasks
                  <span class="badge badge-green">
                    {doneCount}/{tasks.length} ({taskPct}%)
                  </span>
                </span>
              </button>

              <div style="display:flex;gap:6px;align-items:center">
                <button
                  type="button"
                  class="btn btn-sm"
                  hidden={!can('can_claim_tasks')}
                  onClick={() => {
                    setTasksOpen(true);
                    setShowAddTask((s) => !s);
                  }}
                >
                  {showAddTask ? 'Close' : '+ Task'}
                </button>
              </div>
            </div>

            {tasksOpen && (
              <>
                <div class="progress-track" style="margin-bottom:10px">
                  <div class="progress-fill" style={{ width: `${taskPct}%` }} />
                </div>

                {taskOwners.length > 0 && (
                  <div class="pill-row" style="margin-bottom:10px">
                    <button
                      type="button"
                      class={`filter-pill ${taskOwnerFilter === 'all' ? 'active' : ''}`}
                      onClick={() => setTaskOwnerFilter('all')}
                    >
                      All ({tasks.length})
                    </button>
                    {taskOwners.map((owner) => (
                      <button
                        key={owner}
                        type="button"
                        class={`filter-pill ${taskOwnerFilter === owner ? 'active' : ''}`}
                        onClick={() => setTaskOwnerFilter(owner)}
                      >
                        {owner}
                      </button>
                    ))}
                  </div>
                )}

                {showAddTask && (
                  <form onSubmit={handleAddTask} class="card-subtle" style="margin-bottom:10px">
                    <div class="form-grid">
                      <div class="field">
                        <label>Task ID</label>
                        <input
                          class="input mono"
                          required
                          placeholder="T01"
                          value={newTaskId}
                          onInput={(e) => setNewTaskId((e.target as HTMLInputElement).value)}
                        />
                      </div>
                      <div class="field">
                        <label>Owner</label>
                        <input
                          class="input"
                          placeholder="Claude"
                          value={newTaskOwner}
                          onInput={(e) => setNewTaskOwner((e.target as HTMLInputElement).value)}
                        />
                      </div>
                      <div class="field">
                        <label>Branch</label>
                        <input
                          class="input mono"
                          placeholder="feat/xyz"
                          value={newTaskBranch}
                          onInput={(e) => setNewTaskBranch((e.target as HTMLInputElement).value)}
                        />
                      </div>
                    </div>
                    <div class="field" style="margin-top:8px">
                      <label>Title</label>
                      <input
                        class="input"
                        required
                        placeholder="Describe task deliverable"
                        value={newTaskTitle}
                        onInput={(e) => setNewTaskTitle((e.target as HTMLInputElement).value)}
                      />
                    </div>
                    <div class="field" style="margin-top:8px">
                      <label>Note</label>
                      <input
                        class="input"
                        placeholder="Optional context or acceptance criteria"
                        value={newTaskNote}
                        onInput={(e) => setNewTaskNote((e.target as HTMLInputElement).value)}
                      />
                    </div>
                    <div style="display:flex;justify-content:flex-end;gap:6px;margin-top:10px">
                      <button
                        type="button"
                        class="btn btn-sm"
                        onClick={() => setShowAddTask(false)}
                      >
                        Cancel
                      </button>
                      <button type="submit" class="btn btn-sm btn-primary">
                        Save Task
                      </button>
                    </div>
                  </form>
                )}

                {sortedTasks.length === 0 ? (
                  <div class="empty-state" style="padding:16px">
                    No tasks in sprint <code class="mono">{sprint}</code> yet.
                  </div>
                ) : (
                  <div class="task-list">
                    {sortedTasks.map((task) => (
                      <div class="task-row" key={task.id}>
                        <button
                          type="button"
                          class={`status-btn st-${task.status}`}
                          disabled={busyTaskId === task.id || !can('can_claim_tasks')}
                          onClick={async () => {
                            setBusyTaskId(task.id);
                            try {
                              await onCycleTask(task, nextTaskStatus(task.status));
                            } finally {
                              setBusyTaskId(null);
                            }
                          }}
                          title={`CAS rev=${task.revision} — click to advance`}
                        >
                          {busyTaskId === task.id ? '…' : task.status}
                        </button>

                        <div style="min-width:0">
                          <div style="display:flex;align-items:center;gap:6px;flex-wrap:wrap">
                            <span class="mono" style="font-weight:700;color:var(--accent)">
                              {task.id}
                            </span>
                            <span style="font-weight:600">{task.title}</span>
                          </div>
                          {task.note && (
                            <div style="font-size:12px;color:var(--text-muted);margin-top:2px">
                              {task.note}
                            </div>
                          )}
                          <div class="task-meta">
                            <span>{task.owner || 'Unassigned'}</span>
                            {task.branch && <span class="badge">⎇ {task.branch}</span>}
                            {task.sha && (
                              <span class="badge badge-accent">@{task.sha.slice(0, 7)}</span>
                            )}
                            {task.scratch_refs?.map((ref) => (
                              <button
                                key={ref}
                                type="button"
                                class="scratch-chip"
                                onClick={() => onOpenScratch(ref)}
                              >
                                📎 {displayHandle(ref)}
                              </button>
                            ))}
                          </div>
                        </div>

                        <div style="text-align:right;font-size:11px;color:var(--text-dim)">
                          <div class="mono">rev {task.revision}</div>
                          <div>{formatTimeAgo(task.updated_at)}</div>
                        </div>
                      </div>
                    ))}
                  </div>
                )}
              </>
            )}
          </section>)}
        </div>

        {/* RIGHT COLUMN: Clean Scratch Work Area (ZERO Config Sliders!) */}
        {can('can_use_scratch') && (<section class="card" style="display:flex;flex-direction:column;gap:12px">
          <div class="card-header" style="margin-bottom:0">
            <div>
              <h2 class="card-title">
                Scratch Work Area
                <span class="badge">{scratchObjects.length}</span>
              </h2>
              <p class="card-subtitle">
                Drop logs, diffs, screenshots, or quick notes to share via short{' '}
                <code class="mono">#o&lt;handle&gt;</code> links.
              </p>
            </div>
            <button
              type="button"
              class="btn btn-sm"
              onClick={() => setShowQuickPaste((s) => !s)}
            >
              {showQuickPaste ? 'Hide Note' : '+ Quick Note'}
            </button>
          </div>

          {/* Compact Read-Only Capacity Indicator (links to Settings for slider) */}
          <div hidden={!!guest()}>
            <div style="display:flex;justify-content:space-between;align-items:center;font-size:11.5px;margin-bottom:4px;color:var(--text-muted)">
              <span class="mono">
                {formatBytes(scratchUsed)} / {formatBytes(scratchMax)}
              </span>
              <button
                type="button"
                class="btn btn-sm btn-ghost"
                style="padding:1px 6px;font-size:11px"
                onClick={() => onGoSettings('scratch')}
              >
                Resize in Settings →
              </button>
            </div>
            <div class="progress-track">
              <div
                class={`progress-fill ${scratchPct > 85 ? 'warn' : ''}`}
                style={{ width: `${scratchPct}%` }}
              />
            </div>
          </div>

          {/* Drag-and-Drop Zone */}
          <div
            class={`dropzone ${dragging ? 'dragging' : ''}`}
            onDragOver={(e) => {
              e.preventDefault();
              setDragging(true);
            }}
            onDragLeave={() => setDragging(false)}
            onDrop={(e) => {
              e.preventDefault();
              setDragging(false);
              void handleFiles(e.dataTransfer?.files || null);
            }}
            onClick={() => document.getElementById('ws-scratch-input')?.click()}
          >
            <input
              id="ws-scratch-input"
              type="file"
              multiple
              style="display:none"
              onChange={(e) => {
                void handleFiles((e.target as HTMLInputElement).files);
                (e.target as HTMLInputElement).value = '';
              }}
            />
            <div style="font-weight:650;font-size:13px">
              {uploading ? 'Uploading & compressing…' : 'Drop files here or click to browse'}
            </div>
            <div style="font-size:11.5px;color:var(--text-muted)">
              zstd compressed · 15-token handle for agents
            </div>
          </div>

          {/* Quick-Paste Note Creator */}
          {showQuickPaste && (
            <form
              onSubmit={handleQuickPasteSubmit}
              class="card-subtle"
              style="display:flex;flex-direction:column;gap:8px"
            >
              <div style="display:flex;gap:8px;align-items:center">
                <input
                  class="input mono"
                  style="flex:1;font-size:12px"
                  placeholder="snippet.md"
                  value={pasteFilename}
                  onInput={(e) => setPasteFilename((e.target as HTMLInputElement).value)}
                />
                {!guest() && (<label style="display:inline-flex;align-items:center;gap:4px;font-size:12px;cursor:pointer">
                  <input
                    type="checkbox"
                    checked={pastePin}
                    onChange={(e) => setPastePin((e.target as HTMLInputElement).checked)}
                  />
                  Pin
                </label>)}
              </div>
              <textarea
                class="textarea mono"
                style="min-height:90px;font-size:12px"
                placeholder="Paste stack trace, diff, JSON payload, or shared note…"
                value={pasteBody}
                onInput={(e) => setPasteBody((e.target as HTMLTextAreaElement).value)}
              />
              <div style="display:flex;justify-content:flex-end;gap:6px">
                <button
                  type="button"
                  class="btn btn-sm"
                  onClick={() => setShowQuickPaste(false)}
                >
                  Cancel
                </button>
                <button
                  type="submit"
                  class="btn btn-sm btn-primary"
                  disabled={uploading || !pasteBody.trim()}
                >
                  Save to Scratch
                </button>
              </div>
            </form>
          )}

          {/* Filter Pills */}
          <div class="pill-row">
            <button
              type="button"
              class={`filter-pill ${!scratchFilterPinned ? 'active' : ''}`}
              onClick={() => setScratchFilterPinned(false)}
            >
              All ({scratchObjects.length})
            </button>
            <button
              type="button"
              class={`filter-pill ${scratchFilterPinned ? 'active' : ''}`}
              onClick={() => setScratchFilterPinned(true)}
            >
              📌 Pinned ({scratchObjects.filter((o) => o.pinned).length})
            </button>
          </div>

          {/* Artifacts List */}
          {filteredScratch.length === 0 ? (
            <div class="empty-state" style="padding:18px 8px">
              {scratchFilterPinned
                ? 'No pinned scratch files yet.'
                : 'Scratch Work Area is clean.'}
            </div>
          ) : (
            <div style="display:flex;flex-direction:column;gap:8px;max-height:460px;overflow-y:auto">
              {filteredScratch.map((obj) => (
                <div class="card-subtle" key={obj.handle} style="display:flex;flex-direction:column;gap:6px">
                  <div style="display:flex;align-items:center;justify-content:space-between;gap:6px">
                    <button
                      type="button"
                      class="scratch-chip"
                      onClick={async () => {
                        const h = displayHandle(obj.handle);
                        await copyText(h);
                        onNotify(`Copied ${h}`, 'ok');
                      }}
                      title="Copy short handle"
                    >
                      {displayHandle(obj.handle)}
                    </button>
                    <span class="mono" style="font-size:11px;color:var(--text-dim)">
                      {formatBytes(obj.raw_bytes ?? obj.size_bytes)} ·{' '}
                      {obj.pinned ? '📌 Pinned' : formatTtl(obj.ttl_secs)}
                    </span>
                  </div>

                  <div style="font-weight:600;font-size:13px;overflow:hidden;text-overflow:ellipsis;white-space:nowrap">
                    {obj.filename}
                  </div>

                  <div style="display:flex;align-items:center;justify-content:space-between;gap:6px;flex-wrap:wrap">
                    <span style="font-size:11px;color:var(--text-dim)">
                      {obj.uploader || 'agent'} · {formatTimeAgo(obj.created_at)}
                    </span>
                    <div style="display:flex;gap:4px">
                      <button
                        type="button"
                        class="btn btn-sm"
                        onClick={() => onOpenScratch(obj.handle)}
                      >
                        Preview
                      </button>
                      <button
                        type="button"
                        class="btn btn-sm"
                        hidden={!!guest()}
                        onClick={() => void handleTogglePin(obj)}
                      >
                        {obj.pinned ? 'Unpin' : 'Pin'}
                      </button>
                      <button
                        type="button"
                        class="btn btn-sm btn-danger"
                        hidden={!!guest()}
                        onClick={() => void handleDeleteScratch(obj)}
                      >
                        ✕
                      </button>
                    </div>
                  </div>
                </div>
              ))}
            </div>
          )}
        </section>)}
      </div>
    </div>
  );
}
