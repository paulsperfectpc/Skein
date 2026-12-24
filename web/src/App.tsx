import { useCallback, useEffect, useRef, useState } from 'preact/hooks';
import { ApiError, LiveStreamClient, type LiveTransportState, api } from './api';
import { ConnectAgentModal } from './components/ConnectAgentModal';
import { GitExplorerPage } from './components/GitExplorerPage';
import { GuestBanner, GuestConnectModal } from './components/GuestRoom';
import { MemoryPage } from './components/MemoryPage';
import { NewProjectWizard } from './components/NewProjectWizard';
import { OverviewPage } from './components/OverviewPage';
import { PlansPage } from './components/PlansPage';
import { SettingsPage } from './components/SettingsPage';
import { SharePanel } from './components/SharePanel';
import { Sidebar } from './components/Sidebar';
import { SkillsStudioPage } from './components/SkillsStudioPage';
import { WorkspacePage } from './components/WorkspacePage';
import { allowedViews, can, guest } from './guest';
import type {
  ActiveView,
  CreateProjectPayload,
  GitOverview,
  HandshakeRecord,
  HubInfo,
  Message,
  MetricsSnapshot,
  OverviewResponse,
  PlanMeta,
  PostMessagePayload,
  PresenceEntry,
  Project,
  ProjectAgent,
  ProjectHandshakesResponse,
  ProjectSkill,
  ScratchConfig,
  ScratchObject,
  SettingsSection,
  Task,
  TaskStatus,
  WakeRequest,
  WakeRunner,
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

/** Skips requests the Hub would refuse anyway, which would fill the host's audit log. */
const when = <T,>(ok: boolean, request: () => Promise<T>): Promise<T> =>
  ok ? request() : Promise.reject(new Error('not available to this guest'));

export function App() {
  const [theme, setTheme] = useState<'dark' | 'light'>(() => {
    try {
      return (localStorage.getItem('skein_theme') as 'dark' | 'light') || 'dark';
    } catch {
      return 'dark';
    }
  });

  const [sidebarCollapsed, setSidebarCollapsed] = useState<boolean>(() => {
    try {
      return localStorage.getItem('skein_sidebar_collapsed') === 'true';
    } catch {
      return false;
    }
  });
  const [mobileMenuOpen, setMobileMenuOpen] = useState(false);

  const [view, setView] = useState<ActiveView>(() => {
    const views = allowedViews();
    const v = getInitialParam('view', views[0]) as ActiveView;
    return views.includes(v) ? v : views[0];
  });
  const [settingsSection, setSettingsSection] = useState<SettingsSection>('general');

  const [info, setInfo] = useState<HubInfo | null>(null);
  const [overview, setOverview] = useState<OverviewResponse | null>(null);
  const [overviewLoading, setOverviewLoading] = useState(false);

  const [projects, setProjects] = useState<Project[]>([]);
  const [project, setProject] = useState<string>(
    () => guest()?.project || getInitialParam('project', 'default')
  );
  const [sprint, setSprint] = useState<string>(() =>
    getInitialParam('sprint', guest()?.default_sprint || 's1')
  );

  const [tasks, setTasks] = useState<Task[]>([]);
  const [messages, setMessages] = useState<Message[]>([]);
  const [presence, setPresence] = useState<PresenceEntry[]>([]);
  const [projectAgents, setProjectAgents] = useState<ProjectAgent[]>([]);
  const [skills, setSkills] = useState<ProjectSkill[]>([]);
  const [git, setGit] = useState<GitOverview | null>(null);
  const [handshakes, setHandshakes] = useState<HandshakeRecord[]>([]);
  const [handshakeMeta, setHandshakeMeta] = useState<Omit<
    ProjectHandshakesResponse,
    'handshakes'
  > | null>(null);
  const [runners, setRunners] = useState<WakeRunner[]>([]);
  const [wakes, setWakes] = useState<WakeRequest[]>([]);
  const [metrics, setMetrics] = useState<MetricsSnapshot | null>(null);
  const [plans, setPlans] = useState<PlanMeta[]>([]);
  const [scratchConfig, setScratchConfig] = useState<ScratchConfig | null>(null);
  const [scratchObjects, setScratchObjects] = useState<ScratchObject[]>([]);
  const [transport, setTransport] = useState<LiveTransportState>('reconnecting');

  // Modals & Toasts
  const [showNewProject, setShowNewProject] = useState(false);
  const [showConnectModal, setShowConnectModal] = useState(false);
  const [showShareModal, setShowShareModal] = useState(false);
  const [inviteTick, setInviteTick] = useState(0);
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

  useEffect(() => {
    try {
      localStorage.setItem('skein_sidebar_collapsed', String(sidebarCollapsed));
    } catch {
      // ignore
    }
  }, [sidebarCollapsed]);

  // Keep view/project/sprint synced in URL for deep linking
  useEffect(() => {
    try {
      const url = new URL(window.location.href);
      url.searchParams.set('project', project);
      url.searchParams.set('sprint', sprint);
      url.searchParams.set('view', view);
      window.history.replaceState({}, '', url.toString());
    } catch {
      // ignore
    }
  }, [project, sprint, view]);

  const refreshOverview = useCallback(async () => {
    if (guest()) return;
    setOverviewLoading(true);
    try {
      const data = await api.getOverview();
      setOverview(data);
    } catch {
      // keep existing overview when backend v2 endpoint is warming up
    } finally {
      setOverviewLoading(false);
    }
  }, []);

  const refreshHandshakes = useCallback(async () => {
    try {
      const res = await api.listHandshakes(project);
      setHandshakes(res.handshakes || []);
      setHandshakeMeta({
        mcp_http_url: res.mcp_http_url,
        connect_url: res.connect_url,
        universal_prompt: res.universal_prompt,
        gui_app_prompt: res.gui_app_prompt,
      });
    } catch {
      // ignore on v1 fallback
    }
  }, [project]);

  const refreshSkills = useCallback(async () => {
    const res = await api.listSkills(project).catch(() => null);
    if (res) setSkills(res.skills || []);
  }, [project]);

  const refreshGit = useCallback(async () => {
    const res = await api.getGitOverview(project).catch(() => null);
    if (res) setGit(res);
  }, [project]);

  const refreshRunnersAndWakes = useCallback(async () => {
    const [rRes, wRes] = await Promise.allSettled([
      api.listRunners(project),
      api.listWakes(project, 30),
    ]);
    if (rRes.status === 'fulfilled') setRunners(rRes.value.runners || []);
    if (wRes.status === 'fulfilled') setWakes(wRes.value.wakes || []);
  }, [project]);

  const refreshScratch = useCallback(async () => {
    const [cfgRes, listRes, metRes] = await Promise.allSettled([
      when(!guest(), api.getScratchConfig),
      when(can('can_use_scratch'), () => api.listScratch(project)),
      when(can('can_read_board'), () => api.getMetrics(project)),
    ]);
    if (cfgRes.status === 'fulfilled') setScratchConfig(cfgRes.value);
    if (listRes.status === 'fulfilled') setScratchObjects(listRes.value.objects || []);
    if (metRes.status === 'fulfilled') setMetrics(metRes.value);
  }, [project]);

  const refreshPlans = useCallback(async () => {
    const res = await api.listPlans(project, sprint).catch(() => null);
    if (res) setPlans(res.plans || []);
  }, [project, sprint]);

  const loadWorkspace = useCallback(async () => {
    const [
      infoRes,
      projRes,
      taskRes,
      msgRes,
      presRes,
      metRes,
      planRes,
      scCfgRes,
      scListRes,
      agentsRes,
      skillsRes,
      gitRes,
      hsRes,
      runRes,
      wakeRes,
      ovRes,
    ] = await Promise.allSettled([
      when(!guest(), api.info),
      when(!guest(), api.listProjects),
      when(can('can_read_board') || can('can_claim_tasks'), () => api.listTasks(project, sprint)),
      when(can('can_read_board'), () => api.listMessages(project, sprint, 0, 150)),
      when(can('can_read_board'), () => api.listPresence(project)),
      when(can('can_read_board'), () => api.getMetrics(project)),
      when(can('can_read_plans'), () => api.listPlans(project, sprint)),
      when(!guest(), api.getScratchConfig),
      when(can('can_use_scratch'), () => api.listScratch(project)),
      when(can('can_read_board'), () => api.listProjectAgents(project)),
      when(can('can_view_skills'), () => api.listSkills(project)),
      when(can('can_view_git'), () => api.getGitOverview(project)),
      when(!guest(), () => api.listHandshakes(project)),
      when(can('can_wake_runners'), () => api.listRunners(project)),
      when(can('can_wake_runners'), () => api.listWakes(project, 30)),
      when(!guest(), api.getOverview),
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
    if (agentsRes.status === 'fulfilled') setProjectAgents(agentsRes.value.agents || []);
    if (skillsRes.status === 'fulfilled') setSkills(skillsRes.value.skills || []);
    if (gitRes.status === 'fulfilled') setGit(gitRes.value);
    if (hsRes.status === 'fulfilled') {
      setHandshakes(hsRes.value.handshakes || []);
      setHandshakeMeta({
        mcp_http_url: hsRes.value.mcp_http_url,
        connect_url: hsRes.value.connect_url,
        universal_prompt: hsRes.value.universal_prompt,
        gui_app_prompt: hsRes.value.gui_app_prompt,
      });
    }
    if (runRes.status === 'fulfilled') setRunners(runRes.value.runners || []);
    if (wakeRes.status === 'fulfilled') setWakes(wakeRes.value.wakes || []);
    if (ovRes.status === 'fulfilled') setOverview(ovRes.value);
  }, [project, sprint]);

  useEffect(() => {
    void loadWorkspace();
  }, [loadWorkspace]);

  // Real-time WebSocket -> SSE fallback subscription (all 14 v1 + v2 event types!)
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
        case 'handshake_updated': {
          const hs = env.data as HandshakeRecord;
          if (hs && hs.id) {
            setHandshakes((prev) => {
              const idx = prev.findIndex((x) => x.id === hs.id);
              if (idx === -1) return [hs, ...prev];
              const copy = [...prev];
              copy[idx] = hs;
              return copy;
            });
            if (hs.status === 'ready' || hs.status === 'ready_http_mcp') {
              notify(`✓ ${hs.agent_name} completed Skein handshake (${hs.status})`, 'ok');
            }
          } else {
            void refreshHandshakes();
          }
          break;
        }
        case 'wake_updated': {
          const wake = env.data as WakeRequest;
          if (wake && wake.id) {
            setWakes((prev) => {
              const idx = prev.findIndex((x) => x.id === wake.id);
              if (idx === -1) return [wake, ...prev];
              const copy = [...prev];
              copy[idx] = wake;
              return copy;
            });
            if (wake.status === 'running') {
              notify(`⚡ ${wake.target_agent} is now running`, 'info');
            } else if (wake.status === 'completed') {
              notify(`✓ ${wake.target_agent} wake completed`, 'ok');
            } else if (wake.status === 'rejected' || wake.status === 'failed') {
              notify(
                `Wake ${wake.status} for ${wake.target_agent}: ${wake.result_note || 'see Runners'}`,
                'error'
              );
            }
          } else {
            void refreshRunnersAndWakes();
          }
          break;
        }
        case 'runner_updated': {
          void refreshRunnersAndWakes();
          break;
        }
        case 'skill_updated': {
          void refreshSkills();
          void refreshOverview();
          break;
        }
        case 'agents_updated': {
          api
            .listProjectAgents(project)
            .then((r) => setProjectAgents(r.agents || []))
            .catch(() => {});
          break;
        }
        case 'git_updated': {
          void refreshGit();
          void refreshOverview();
          break;
        }
        case 'settings_updated': {
          void loadWorkspace();
          break;
        }
        case 'invite_updated': {
          setInviteTick((n) => n + 1);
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
  }, [
    project,
    sprint,
    refreshScratch,
    refreshHandshakes,
    refreshRunnersAndWakes,
    refreshSkills,
    refreshGit,
    refreshOverview,
    loadWorkspace,
    notify,
  ]);

  function selectProject(slug: string, nextView?: ActiveView) {
    setProject(slug);
    const found = projects.find((p) => p.slug === slug);
    if (found?.default_sprint) setSprint(found.default_sprint);
    if (nextView) setView(nextView);
  }

  async function handleCreateProject(
    payload: CreateProjectPayload,
    openConnectAfter: boolean
  ) {
    try {
      const res = await api.createProject(payload);
      const list = await api.listProjects();
      setProjects(list.projects || []);
      setProject(payload.slug);
      setSprint(payload.default_sprint || 's1');
      setView('workspace');
      const count = res.skills_bootstrapped ?? 0;
      notify(
        count > 0
          ? `Created "${payload.name || payload.slug}" & bootstrapped ${count} starter skills`
          : `Created project "${payload.slug}"`,
        'ok'
      );
      if (openConnectAfter) setShowConnectModal(true);
    } catch (err) {
      notify(err instanceof Error ? err.message : 'Could not create project', 'error');
      throw err;
    }
  }

  async function handleCopyKickoff() {
    try {
      const brief = await api.getKickoff(project, sprint);
      const copied = await copyText(brief);
      setKickoffModal(brief);
      notify(
        copied
          ? `Copied dynamic Kickoff Brief (${project}/${sprint})`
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
        notify(`CAS conflict on ${task.id} — reloading latest state`, 'error');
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
          `Auto-spilled oversized body to ${displayHandle(res.spilled_handle)} (+${
            res.tokens_saved ?? 0
          } tok saved)`,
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

  async function handleSendAndWake(targetAgent: string, prompt: string) {
    try {
      const res = await api.dispatchWake(project, {
        sprint,
        target_agent: targetAgent,
        requested_by: guest()?.label || 'User',
        prompt,
        post_to_board: true,
      });
      if (res.wake) {
        setWakes((prev) => [res.wake, ...prev.filter((w) => w.id !== res.wake.id)]);
      }
      if (res.message) {
        setMessages((prev) =>
          prev.some((m) => String(m.id) === String(res.message!.id))
            ? prev
            : [...prev, res.message!]
        );
      }
      notify(
        res.runner_matched
          ? `⚡ Waking @${targetAgent} via connected skein runner (${res.wake.id})`
          : `Queued wake for @${targetAgent} (no online runner yet — posted to board)`,
        res.runner_matched ? 'ok' : 'info'
      );
    } catch (err) {
      notify(err instanceof Error ? err.message : 'Wake dispatch failed', 'error');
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

  const currentProjectObj = projects.find((p) => p.slug === project);
  const currentProjectName = guest()?.project_name || currentProjectObj?.name || project;
  const defaultTier = guest()?.wire_tier || info?.wire_tier || 'T1';
  const proposedSkillCount = skills.filter((s) => s.status === 'proposed').length;
  const activeTaskCount = tasks.filter((t) => t.status !== 'done').length;

  return (
    <div class="app-shell">
      <Sidebar
        view={view}
        collapsed={sidebarCollapsed}
        mobileOpen={mobileMenuOpen}
        theme={theme}
        info={info}
        projects={projects}
        project={project}
        transport={transport}
        metrics={metrics}
        git={git}
        proposedSkillCount={proposedSkillCount}
        activeTaskCount={activeTaskCount}
        onSelectView={setView}
        onSelectProject={(slug) => selectProject(slug)}
        onOpenNewProject={() => setShowNewProject(true)}
        onToggleCollapse={() => setSidebarCollapsed((c) => !c)}
        onCloseMobile={() => setMobileMenuOpen(false)}
        onToggleTheme={() => setTheme((t) => (t === 'dark' ? 'light' : 'dark'))}
      />

      <div class="main-stage">
        {guest() && <GuestBanner session={guest()!} />}
        {/* Mobile Top Header */}
        <header class="mobile-topbar">
          <button
            type="button"
            class="icon-btn"
            onClick={() => setMobileMenuOpen(true)}
            aria-label="Open navigation menu"
          >
            ☰
          </button>
          <span style="font-weight:700;font-size:15px">
            Skein · <span style="color:var(--accent)">{currentProjectName}</span>
          </span>
          <button
            type="button"
            class="btn btn-sm btn-primary"
            onClick={() => setShowConnectModal(true)}
          >
            + Agent
          </button>
        </header>

        <main>
          {view === 'overview' && (
            <OverviewPage
              overview={overview}
              projects={projects}
              currentProject={project}
              metrics={metrics}
              loading={overviewLoading}
              onRefresh={() => void refreshOverview()}
              onOpenProject={(slug, nextView = 'workspace') => selectProject(slug, nextView)}
              onOpenNewProject={() => setShowNewProject(true)}
              onOpenConnect={() => setShowConnectModal(true)}
            />
          )}

          {view === 'workspace' && (
            <WorkspacePage
              project={project}
              projectName={currentProjectName}
              sprint={sprint}
              defaultTier={defaultTier}
              autoSpill={info?.auto_spill ?? true}
              transport={transport}
              tasks={tasks}
              messages={messages}
              presence={presence}
              projectAgents={projectAgents}
              runners={runners}
              wakes={wakes}
              metrics={metrics}
              git={git}
              scratchConfig={scratchConfig}
              scratchObjects={scratchObjects}
              onSelectSprint={setSprint}
              onOpenConnect={() => setShowConnectModal(true)}
              onOpenShare={() => setShowShareModal(true)}
              onGoGit={() => setView('git')}
              onGoSettings={(sec = 'scratch') => {
                setSettingsSection(sec);
                setView('settings');
              }}
              onCycleTask={handleCycleTask}
              onCreateTask={handleCreateTask}
              onPostMessage={handlePostMessage}
              onSendAndWake={handleSendAndWake}
              onRefreshScratch={refreshScratch}
              onOpenScratch={(h) => void openScratchPreview(h)}
              onNotify={notify}
            />
          )}

          {view === 'git' && (
            <GitExplorerPage
              project={project}
              git={git}
              onGitUpdated={setGit}
              onGoSettingsGit={() => {
                setSettingsSection('git');
                setView('settings');
              }}
              onNotify={notify}
            />
          )}

          {view === 'memory' && (
            <MemoryPage
              project={project}
              info={info}
              onGoSettingsMemory={() => {
                setSettingsSection('memory');
                setView('settings');
              }}
              onNotify={notify}
            />
          )}

          {view === 'skills' && (
            <SkillsStudioPage
              project={project}
              projectAgents={projectAgents}
              skills={skills}
              onRefreshSkills={refreshSkills}
              onOpenConnect={() => setShowConnectModal(true)}
              onNotify={notify}
            />
          )}

          {view === 'plans' && (
            <PlansPage
              project={project}
              sprint={sprint}
              plans={plans}
              onUploaded={refreshPlans}
              onNotify={notify}
            />
          )}

          {view === 'settings' && (
            <SettingsPage
              project={project}
              info={info}
              section={settingsSection}
              projectAgents={projectAgents}
              runners={runners}
              wakes={wakes}
              scratchConfig={scratchConfig}
              inviteTick={inviteTick}
              onSelectSection={setSettingsSection}
              onAgentsChanged={setProjectAgents}
              onRefreshScratch={refreshScratch}
              onRefreshRunnersAndWakes={refreshRunnersAndWakes}
              onRefreshAll={loadWorkspace}
              onOpenConnect={() => setShowConnectModal(true)}
              onNotify={notify}
            />
          )}
        </main>
      </div>

      {/* + New Project Wizard Modal */}
      {showNewProject && (
        <NewProjectWizard
          onClose={() => setShowNewProject(false)}
          onCreate={handleCreateProject}
        />
      )}

      {/* + Connect / Swap Agent Modal (Universal Prompt + GUI App /mcp + Live Checklist) */}
      {showConnectModal && guest() && (
        <GuestConnectModal
          session={guest()!}
          onClose={() => setShowConnectModal(false)}
          onNotify={notify}
        />
      )}
      {showShareModal && (
        <div class="modal-backdrop" onClick={() => setShowShareModal(false)}>
          <div
            class="modal"
            role="dialog"
            aria-label="Share with Friends"
            style="max-width:820px"
            onClick={(e) => e.stopPropagation()}
          >
            <div style="display:flex;justify-content:flex-end">
              <button
                type="button"
                class="icon-btn"
                aria-label="Close"
                onClick={() => setShowShareModal(false)}
              >
                ✕
              </button>
            </div>
            <SharePanel
              project={project}
              securityMode={info?.security_mode || 'open'}
              inviteTick={inviteTick}
              onNotify={notify}
            />
          </div>
        </div>
      )}
      {showConnectModal && !guest() && (
        <ConnectAgentModal
          project={project}
          sprint={sprint}
          projectAgents={projectAgents}
          handshakes={handshakes}
          handshakeMeta={handshakeMeta}
          defaultTier={info?.wire_tier || 'T1'}
          onClose={() => setShowConnectModal(false)}
          onRefreshHandshakes={refreshHandshakes}
          onAgentsChanged={setProjectAgents}
          onCopyKickoff={handleCopyKickoff}
          onNotify={notify}
        />
      )}

      {/* Scratch Artifact Preview Modal */}
      {scratchPreview && (
        <div class="modal-backdrop" onClick={() => setScratchPreview(null)}>
          <div class="modal" onClick={(e) => e.stopPropagation()}>
            <div class="card-header">
              <h3 class="card-title mono">Scratch Artifact {displayHandle(scratchPreview.handle)}</h3>
              <div style="display:flex;gap:6px">
                <button
                  type="button"
                  class="btn btn-sm btn-primary"
                  onClick={() =>
                    api
                      .downloadScratch(project, scratchPreview.handle)
                      .catch((err: Error) => notify(err.message, 'error'))
                  }
                >
                  Download Raw
                </button>
                <button
                  type="button"
                  class="icon-btn"
                  onClick={() => setScratchPreview(null)}
                >
                  ✕
                </button>
              </div>
            </div>
            {scratchPreview.loading ? (
              <div class="empty-state">Fetching artifact from Scratch Workspace…</div>
            ) : (
              <pre class="prompt-box" style="max-height:60vh">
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
                  type="button"
                  class="btn btn-sm btn-primary"
                  onClick={async () => {
                    await copyText(kickoffModal);
                    notify('Copied Kickoff Brief', 'ok');
                  }}
                >
                  Copy Again
                </button>
                <button type="button" class="icon-btn" onClick={() => setKickoffModal(null)}>
                  ✕
                </button>
              </div>
            </div>
            <pre class="prompt-box" style="max-height:60vh">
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
