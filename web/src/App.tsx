import { useCallback, useEffect, useRef, useState } from 'preact/hooks';
import { ApiError, LiveStreamClient, type LiveTransportState, api } from './api';
import { HeaderBar } from './components/HeaderBar';
import { MemoryPanel } from './components/MemoryPanel';
import { MessageFeed } from './components/MessageFeed';
import { MetricsPanel } from './components/MetricsPanel';
import { PlansPanel } from './components/PlansPanel';
import { ScratchPanel } from './components/ScratchPanel';
import { SecurityPanel } from './components/SecurityPanel';
import { TasksPanel } from './components/TasksPanel';
import type {
  ActiveTab,
  HubInfo,
  Message,
  MetricsSnapshot,
  PlanMeta,
  PostMessagePayload,
  PresenceEntry,
  Project,
  ScratchConfig,
  ScratchObject,
  Task,
  TaskStatus,
  WireTier,
  WsEnvelope,
} from './types';
import { copyText, displayHandle } from './utils';

interface Toast {
  id: number;
  text: string;
  kind: 'ok' | 'error' | 'info';
}

function getInitialParam(key: string, fallback: string): string {
  try {
    return new URLSearchParams(window.location.search).get(key) || fallback;
  } catch {
    return fallback;
  }
}

export function App() {
  const [theme, setTheme] = useState<'dark' | 'light'>(() => {
    try {
      return (localStorage.getItem('skein_theme') as 'dark' | 'light') || 'dark';
    } catch {
      return 'dark';
    }
  });

  const [tab, setTab] = useState<ActiveTab>('overview');
  const [info, setInfo] = useState<HubInfo | null>(null);
  const [projects, setProjects] = useState<Project[]>([]);
  const [project, setProject] = useState<string>(() => getInitialParam('project', 'default'));
  const [sprint, setSprint] = useState<string>(() => getInitialParam('sprint', 's1'));

  const [tasks, setTasks] = useState<Task[]>([]);
  const [messages, setMessages] = useState<Message[]>([]);
  const [presence, setPresence] = useState<PresenceEntry[]>([]);
  const [metrics, setMetrics] = useState<MetricsSnapshot | null>(null);
  const [plans, setPlans] = useState<PlanMeta[]>([]);
  const [scratchConfig, setScratchConfig] = useState<ScratchConfig | null>(null);
  const [scratchObjects, setScratchObjects] = useState<ScratchObject[]>([]);
  const [transport, setTransport] = useState<LiveTransportState>('reconnecting');

  // Modals & Toasts
  const [scratchPreview, setScratchPreview] = useState<{
    handle: string;
    loading: boolean;
    content: string;
  } | null>(null);
  const [kickoffModal, setKickoffModal] = useState<string | null>(null);
  const [toasts, setToasts] = useState<Toast[]>([]);
  const toastSeq = useRef(1);

  const notify = useCallback((text: string, kind: 'ok' | 'error' | 'info' = 'info') => {
    const id = toastSeq.current++;
    setToasts((prev) => [...prev.slice(-3), { id, text, kind }]);
    window.setTimeout(() => {
      setToasts((prev) => prev.filter((t) => t.id !== id));
    }, 4500);
  }, []);

  useEffect(() => {
    document.documentElement.setAttribute('data-theme', theme);
    try {
      localStorage.setItem('skein_theme', theme);
    } catch {
      // ignore
    }
  }, [theme]);

  // Keep project/sprint in URL for deep linking
  useEffect(() => {
    try {
      const url = new URL(window.location.href);
      url.searchParams.set('project', project);
      url.searchParams.set('sprint', sprint);
      window.history.replaceState({}, '', url.toString());
    } catch {
      // ignore
    }
  }, [project, sprint]);

  const loadWorkspace = useCallback(async () => {
    const [infoRes, projRes, taskRes, msgRes, presRes, metRes, planRes, scCfgRes, scListRes] =
      await Promise.allSettled([
        api.info(),
        api.listProjects(),
        api.listTasks(project, sprint),
        api.listMessages(project, sprint, 0, 150),
        api.listPresence(project),
        api.getMetrics(project),
        api.listPlans(project, sprint),
        api.getScratchConfig(),
        api.listScratch(project),
      ]);

    if (infoRes.status === 'fulfilled') setInfo(infoRes.value);
    if (projRes.status === 'fulfilled') {
      const list = projRes.value.projects || [];
      setProjects(list);
      if (list.length > 0 && !list.some((p) => p.slug === project) && project === 'default') {
        setProject(list[0].slug);
        if (list[0].default_sprint) setSprint(list[0].default_sprint);
      }
    }
    if (taskRes.status === 'fulfilled') setTasks(taskRes.value.tasks || []);
    if (msgRes.status === 'fulfilled') setMessages(msgRes.value.messages || []);
    if (presRes.status === 'fulfilled') setPresence(presRes.value.agents || []);
    if (metRes.status === 'fulfilled') setMetrics(metRes.value);
    if (planRes.status === 'fulfilled') setPlans(planRes.value.plans || []);
    if (scCfgRes.status === 'fulfilled') setScratchConfig(scCfgRes.value);
    if (scListRes.status === 'fulfilled') setScratchObjects(scListRes.value.objects || []);
  }, [project, sprint]);

  const refreshScratch = useCallback(async () => {
    const [cfgRes, listRes, metRes] = await Promise.allSettled([
      api.getScratchConfig(),
      api.listScratch(project),
      api.getMetrics(project),
    ]);
    if (cfgRes.status === 'fulfilled') setScratchConfig(cfgRes.value);
    if (listRes.status === 'fulfilled') setScratchObjects(listRes.value.objects || []);
    if (metRes.status === 'fulfilled') setMetrics(metRes.value);
  }, [project]);

  const refreshPlans = useCallback(async () => {
    const res = await api.listPlans(project, sprint).catch(() => null);
    if (res) setPlans(res.plans || []);
  }, [project, sprint]);

  useEffect(() => {
    void loadWorkspace();
  }, [loadWorkspace]);

  // Real-time WebSocket -> SSE fallback subscription
  useEffect(() => {
    const handleEvent = (env: WsEnvelope) => {
      switch (env.type) {
        case 'message': {
          const msg = env.data as Message;
          if (!msg || msg.id === undefined) return;
          setMessages((prev) => {
            if (prev.some((m) => String(m.id) === String(msg.id))) return prev;
            return [...prev, msg];
          });
          break;
        }
        case 'task': {
          const task = env.data as Task;
          if (!task || !task.id) return;
          setTasks((prev) => {
            const idx = prev.findIndex((t) => t.id === task.id);
            if (idx === -1) return [...prev, task];
            const copy = [...prev];
            copy[idx] = task;
            return copy;
          });
          break;
        }
        case 'presence': {
          const entry = env.data as PresenceEntry;
          if (!entry || !entry.agent_id) return;
          setPresence((prev) => {
            const idx = prev.findIndex((p) => p.agent_id === entry.agent_id);
            if (idx === -1) return [...prev, entry];
            const copy = [...prev];
            copy[idx] = entry;
            return copy;
          });
          break;
        }
        case 'metrics': {
          const snap = env.data as MetricsSnapshot;
          if (snap && typeof snap.tokens_saved === 'number') setMetrics(snap);
          break;
        }
        case 'scratch': {
          void refreshScratch();
          break;
        }
        case 'device': {
          notify('Device enrollment or security status updated', 'info');
          break;
        }
        default:
          break;
      }
    };

    const stream = new LiveStreamClient(project, sprint, handleEvent, setTransport);
    stream.start();
    return () => stream.stop();
  }, [project, sprint, refreshScratch]);

  async function handleCreateProject(slug: string, name: string, wire_tier: WireTier) {
    try {
      await api.createProject({ slug, name, wire_tier });
      const list = await api.listProjects();
      setProjects(list.projects || []);
      setProject(slug);
      setSprint('s1');
      notify(`Created project "${slug}"`, 'ok');
    } catch (err) {
      notify(err instanceof Error ? err.message : 'Could not create project', 'error');
    }
  }

  async function handleCopyKickoff() {
    try {
      const brief = await api.getKickoff(project, sprint);
      const copied = await copyText(brief);
      setKickoffModal(brief);
      notify(
        copied
          ? `Copied dynamic Kickoff Brief (${project}/${sprint}) to clipboard`
          : `Kickoff Brief ready (${project}/${sprint})`,
        'ok'
      );
    } catch (err) {
      notify(err instanceof Error ? err.message : 'Failed to generate Kickoff Brief', 'error');
    }
  }

  async function handleCycleTask(task: Task, nextStatus: TaskStatus) {
    try {
      const res = await api.patchTask(project, task.id, {
        status: nextStatus,
        expected_revision: task.revision,
      });
      setTasks((prev) => prev.map((t) => (t.id === task.id ? res.task : t)));
      notify(`${task.id} → ${nextStatus} (CAS rev ${res.task.revision})`, 'ok');
    } catch (err) {
      if (err instanceof ApiError && err.status === 409) {
        notify(`CAS conflict on ${task.id} (${err.code || '409'}) — reloading latest state`, 'error');
        const fresh = await api.listTasks(project, sprint).catch(() => null);
        if (fresh) setTasks(fresh.tasks || []);
      } else {
        notify(err instanceof Error ? err.message : 'Task update failed', 'error');
      }
    }
  }

  async function handleCreateTask(payload: {
    id: string;
    title: string;
    owner: string;
    branch: string;
    note: string;
  }) {
    try {
      const res = await api.upsertTask(project, {
        ...payload,
        sprint,
        status: 'pending',
        sha: '',
        depends_on: [],
        scratch_refs: [],
        sort_order: tasks.length + 1,
      });
      setTasks((prev) => {
        const idx = prev.findIndex((t) => t.id === res.task.id);
        if (idx === -1) return [...prev, res.task];
        const copy = [...prev];
        copy[idx] = res.task;
        return copy;
      });
      notify(`Saved task ${res.task.id}`, 'ok');
    } catch (err) {
      notify(err instanceof Error ? err.message : 'Failed to save task', 'error');
    }
  }

  async function handlePostMessage(payload: PostMessagePayload) {
    try {
      const res = await api.postMessage(project, payload);
      if (res.message) {
        setMessages((prev) =>
          prev.some((m) => String(m.id) === String(res.message.id)) ? prev : [...prev, res.message]
        );
      }
      if (res.spilled_handle) {
        notify(
          `Auto-spilled oversized body to ${displayHandle(res.spilled_handle)} (saved ${
            res.tokens_saved ?? 0
          } tok)`,
          'ok'
        );
        void refreshScratch();
      } else {
        notify(
          `Sent (${res.tokens_actual ?? 0} tok${
            res.tokens_saved ? `, +${res.tokens_saved} saved` : ''
          })`,
          'ok'
        );
      }
      api.getMetrics(project).then(setMetrics).catch(() => {});
    } catch (err) {
      if (err instanceof ApiError && err.code) {
        notify(`${err.code}: ${err.message}`, 'error');
      } else {
        notify(err instanceof Error ? err.message : 'Message post failed', 'error');
      }
    }
  }

  async function openScratchPreview(handle: string) {
    setScratchPreview({ handle, loading: true, content: '' });
    try {
      const content = await api.fetchScratchPreview(project, handle);
      setScratchPreview({ handle, loading: false, content });
    } catch (err) {
      setScratchPreview({
        handle,
        loading: false,
        content: err instanceof Error ? err.message : 'Unable to preview artifact.',
      });
    }
  }

  const tabs: Array<{ id: ActiveTab; label: string; count?: number }> = [
    { id: 'overview', label: 'Overview' },
    { id: 'tasks', label: 'Live Tasks', count: tasks.length },
    { id: 'feed', label: 'Message Feed', count: messages.length },
    { id: 'metrics', label: 'Token Savings' },
    { id: 'plans', label: 'Plans', count: plans.length },
    { id: 'scratch', label: 'Scratch Pool', count: scratchObjects.length },
    { id: 'memory', label: 'Memory & BYOM' },
    { id: 'security', label: 'Security & Audit' },
  ];

  return (
    <div class="shell">
      <HeaderBar
        info={info}
        projects={projects}
        project={project}
        sprint={sprint}
        metrics={metrics}
        transport={transport}
        theme={theme}
        onSelectProject={(slug) => {
          setProject(slug);
          const found = projects.find((p) => p.slug === slug);
          if (found?.default_sprint) setSprint(found.default_sprint);
        }}
        onSelectSprint={setSprint}
        onCreateProject={handleCreateProject}
        onCopyKickoff={handleCopyKickoff}
        onToggleTheme={() => setTheme((t) => (t === 'dark' ? 'light' : 'dark'))}
        onRefresh={() => void loadWorkspace()}
      />

      <nav class="nav-tabs" aria-label="Primary Views">
        {tabs.map((t) => (
          <button
            key={t.id}
            type="button"
            class={`nav-tab ${tab === t.id ? 'active' : ''}`}
            onClick={() => setTab(t.id)}
          >
            {t.label}
            {typeof t.count === 'number' && <span class="tab-count">{t.count}</span>}
          </button>
        ))}
      </nav>

      <main class="main-content">
        {tab === 'overview' && (
          <div style="display:flex;flex-direction:column;gap:16px">
            <div class="overview-grid">
              <TasksPanel
                sprint={sprint}
                tasks={tasks}
                presence={presence}
                onCycleStatus={handleCycleTask}
                onCreateTask={handleCreateTask}
                onOpenScratch={(h) => void openScratchPreview(h)}
                compact
              />
              <MessageFeed
                sprint={sprint}
                defaultTier={info?.wire_tier || 'T1'}
                autoSpill={info?.auto_spill ?? true}
                transport={transport}
                messages={messages}
                onPostMessage={handlePostMessage}
                onOpenScratch={(h) => void openScratchPreview(h)}
              />
            </div>
            <MetricsPanel metrics={metrics} />
          </div>
        )}

        {tab === 'tasks' && (
          <TasksPanel
            sprint={sprint}
            tasks={tasks}
            presence={presence}
            onCycleStatus={handleCycleTask}
            onCreateTask={handleCreateTask}
            onOpenScratch={(h) => void openScratchPreview(h)}
          />
        )}

        {tab === 'feed' && (
          <MessageFeed
            sprint={sprint}
            defaultTier={info?.wire_tier || 'T1'}
            autoSpill={info?.auto_spill ?? true}
            transport={transport}
            messages={messages}
            onPostMessage={handlePostMessage}
            onOpenScratch={(h) => void openScratchPreview(h)}
          />
        )}

        {tab === 'metrics' && <MetricsPanel metrics={metrics} />}

        {tab === 'plans' && (
          <PlansPanel
            project={project}
            sprint={sprint}
            plans={plans}
            onUploaded={refreshPlans}
            onNotify={notify}
          />
        )}

        {tab === 'scratch' && (
          <ScratchPanel
            project={project}
            config={scratchConfig}
            objects={scratchObjects}
            onRefresh={refreshScratch}
            onPreview={(h) => void openScratchPreview(h)}
            onNotify={notify}
          />
        )}

        {tab === 'memory' && <MemoryPanel project={project} onNotify={notify} />}

        {tab === 'security' && (
          <SecurityPanel
            project={project}
            securityMode={info?.security_mode || 'open'}
            onNotify={notify}
          />
        )}
      </main>

      {/* Scratch Artifact Preview Modal */}
      {scratchPreview && (
        <div class="modal-backdrop" onClick={() => setScratchPreview(null)}>
          <div class="modal" onClick={(e) => e.stopPropagation()}>
            <div class="card-header">
              <h3 class="card-title mono">Scratch Artifact {displayHandle(scratchPreview.handle)}</h3>
              <div style="display:flex;gap:6px">
                <a
                  class="btn btn-sm btn-primary"
                  href={api.scratchDownloadUrl(project, scratchPreview.handle)}
                  download
                >
                  Download Raw
                </a>
                <button class="btn btn-sm" onClick={() => setScratchPreview(null)}>
                  ✕
                </button>
              </div>
            </div>
            {scratchPreview.loading ? (
              <div class="empty-state">Fetching artifact from SCRATCH_POOL…</div>
            ) : (
              <pre
                class="mono"
                style="background:var(--bg);border:1px solid var(--border);border-radius:8px;padding:12px;overflow:auto;max-height:58vh;font-size:12px;margin:0;white-space:pre-wrap"
              >
                {scratchPreview.content}
              </pre>
            )}
          </div>
        </div>
      )}

      {/* Dynamic Kickoff Brief Modal */}
      {kickoffModal !== null && (
        <div class="modal-backdrop" onClick={() => setKickoffModal(null)}>
          <div class="modal" onClick={(e) => e.stopPropagation()}>
            <div class="card-header">
              <h3 class="card-title">
                Dynamic Kickoff Brief ({project} / {sprint})
              </h3>
              <div style="display:flex;gap:6px">
                <button
                  class="btn btn-sm btn-primary"
                  onClick={async () => {
                    await copyText(kickoffModal);
                    notify('Copied Kickoff Brief to clipboard', 'ok');
                  }}
                >
                  Copy Again
                </button>
                <button class="btn btn-sm" onClick={() => setKickoffModal(null)}>
                  ✕
                </button>
              </div>
            </div>
            <pre
              class="mono"
              style="background:var(--bg);border:1px solid var(--border);border-radius:8px;padding:12px;overflow:auto;max-height:60vh;font-size:12px;margin:0;white-space:pre-wrap"
            >
              {kickoffModal}
            </pre>
          </div>
        </div>
      )}

      {/* Toast Stack */}
      <div class="toast-stack" aria-live="polite">
        {toasts.map((t) => (
          <div key={t.id} class={`toast toast-${t.kind}`}>
            {t.text}
          </div>
        ))}
      </div>
    </div>
  );
}
