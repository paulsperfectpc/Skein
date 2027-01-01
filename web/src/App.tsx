import { useCallback, useEffect, useMemo, useRef, useState } from 'preact/hooks';
import { ApiError, LiveStreamClient, type LiveTransportState, api } from './api';
import { type Agent, agentName, isMine, mergeSteps, splitMessages, toAgents } from './chat';
import { ActivityLog } from './components/ActivityLog';
import { ConnectAgentModal } from './components/ConnectAgentModal';
import { FilesPage } from './components/FilesPage';
import { GitExplorerPage } from './components/GitExplorerPage';
import { GuestBanner, GuestConnectModal } from './components/GuestRoom';
import { HomePage, type OutgoingMessage } from './components/HomePage';
import { MemoryPage } from './components/MemoryPage';
import { NewProjectWizard } from './components/NewProjectWizard';
import { PlansPage } from './components/PlansPage';
import { ProjectsPage } from './components/ProjectsPage';
import { SettingsPage } from './components/SettingsPage';
import { SharePanel } from './components/SharePanel';
import { Sidebar } from './components/Sidebar';
import { SkillsStudioPage } from './components/SkillsStudioPage';
import { UsagePanel } from './components/UsagePanel';
import { Background } from './components/Weave';
import { Dialog, DialogHeader, Icon } from './components/ui';
import { allowedViews, can, guest, isHost, setMember } from './guest';
import type {
  ActiveView,
  CreateProjectPayload,
  GitOverview,
  GlobalSection,
  HandshakeRecord,
  HubInfo,
  Message,
  MetricsSnapshot,
  OverviewProjectSummary,
  OverviewResponse,
  PlanMeta,
  Project,
  ProjectAgent,
  ProjectSection,
  ProjectSkill,
  ScratchConfig,
  ScratchObject,
  Task,
  TaskStatus,
  Approval,
  LendAnswer,
  LendAsk,
  Lent,
  WakeRequest,
  WorkStep,
  WsEnvelope,
  UserSummary,
} from './types';
import { copyText, displayHandle, fileTooLarge, store, stored } from './utils';

const TABS: Array<{ id: ActiveView; label: string }> = [
  { id: 'home', label: 'Home' },
  { id: 'files', label: 'Files' },
  { id: 'git', label: 'Repo' },
  { id: 'memory', label: 'Memory' },
  { id: 'skills', label: 'Skills' },
  { id: 'plans', label: 'Plans' },
];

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

/** Every message of the sprint. The Hub returns the oldest ones first, 500 at most. */
async function loadMessages(project: string, sprint: string): Promise<Message[]> {
  const all: Message[] = [];
  for (;;) {
    const after = all.length ? Number(all[all.length - 1].id) : 0;
    const { messages = [] } = await api.listMessages(project, sprint, after, 500);
    all.push(...messages);
    if (messages.length < 500) return all;
  }
}

/** The Hub sends people back to /settings/<section>, for example after testing a sign-in. */
const settingsPath = window.location.pathname.match(/^\/settings\/([\w-]+)$/)?.[1] as GlobalSection | undefined;

export function App({ user, onUserChanged }: { user?: UserSummary; onUserChanged?: (user: UserSummary) => void }) {
  const [project, setProject] = useState<string>(
    () => guest()?.project || getInitialParam('project', 'default')
  );
  setMember(user, project);
  const [theme, setTheme] = useState<'dark' | 'light'>(
    () =>
      stored(
        'skein_theme',
        window.matchMedia('(prefers-color-scheme: light)').matches ? 'light' : 'dark'
      ) as 'dark' | 'light'
  );
  const [typedName, setTypedName] = useState(() => stored('skein_name', 'User') || 'User');
  const userName = user?.name || typedName;

  // On a phone the sidebar covers the page, so it starts closed there.
  const isPhone = () => window.matchMedia('(max-width: 900px)').matches;
  const [sidebarOpen, setSidebarOpen] = useState(
    () => !isPhone() && stored('skein_sidebar_collapsed', 'false') !== 'true'
  );

  const [view, setView] = useState<ActiveView>(() => {
    const views = allowedViews();
    const v = settingsPath ? 'global' : getInitialParam('view', views[0]);
    // Links from before v3 say "overview" and "workspace".
    return views.includes(v as ActiveView) ? (v as ActiveView) : views[0];
  });
  const [projectSection, setProjectSection] = useState<ProjectSection>('general');
  const [globalSection, setGlobalSection] = useState<GlobalSection>(settingsPath || 'computers');

  const [info, setInfo] = useState<HubInfo | null>(null);
  const [overview, setOverview] = useState<OverviewResponse | null>(null);

  const [projects, setProjects] = useState<Project[]>([]);
  const [sprint, setSprint] = useState<string>(() =>
    getInitialParam('sprint', guest()?.default_sprint || 's1')
  );

  const [tasks, setTasks] = useState<Task[]>([]);
  const [messages, setMessages] = useState<Message[]>([]);
  const [loaded, setLoaded] = useState(false);
  const [projectAgents, setProjectAgents] = useState<ProjectAgent[]>([]);
  const [skills, setSkills] = useState<ProjectSkill[]>([]);
  const [git, setGit] = useState<GitOverview | null>(null);
  const [handshakes, setHandshakes] = useState<HandshakeRecord[]>([]);
  const [wakes, setWakes] = useState<WakeRequest[]>([]);
  /** Agents that ask whether they may use a tool. */
  const [approvals, setApprovals] = useState<Approval[]>([]);
  /** Other people who want an agent of this person to work. */
  const [lending, setLending] = useState<{ asks: LendAsk[]; lent: Lent[] }>({ asks: [], lent: [] });
  /** Steps of agents at work, by wake. */
  const [work, setWork] = useState<Map<string, WorkStep[]>>(new Map());
  const [metrics, setMetrics] = useState<MetricsSnapshot | null>(null);
  const [plans, setPlans] = useState<PlanMeta[]>([]);
  const [maxFile, setMaxFile] = useState<number>();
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
    name: string;
    loading: boolean;
    content: string;
    image?: string;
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
  }, [theme]);

  useEffect(() => {
    if (!isHost()) return;
    api
      .getEncryptionStatus()
      .then((s) => s.plaintext_backup_present && notify('An older version of Skein left a readable copy of your data. You can delete it in Settings, Backup and keys.'))
      .catch(() => {});
  }, [notify]);

  function toggleTheme() {
    const next = theme === 'dark' ? 'light' : 'dark';
    setTheme(next);
    store('skein_theme', next);
  }

  function showSidebar(open: boolean) {
    setSidebarOpen(open);
    if (!isPhone()) store('skein_sidebar_collapsed', String(!open));
  }

  // Messages must also be visible while a dialog is open, so they go on top of it each time.
  const toastRef = useRef<HTMLDivElement>(null);
  useEffect(() => {
    const el = toastRef.current;
    if (!el?.showPopover) return;
    if (el.matches(':popover-open')) el.hidePopover();
    if (toasts.length) el.showPopover();
  }, [toasts]);

  // Keep view/project/sprint synced in URL for deep linking
  useEffect(() => {
    try {
      const url = new URL(window.location.href);
      if (settingsPath) url.pathname = '/';
      url.searchParams.delete('tested');
      url.searchParams.set('project', project);
      url.searchParams.set('sprint', sprint);
      url.searchParams.set('view', view);
      window.history.replaceState({}, '', url.toString());
    } catch {
      // ignore
    }
  }, [project, sprint, view]);

  const refreshOverview = useCallback(async () => {
    if (!isHost()) return;
    const data = await api.getOverview().catch(() => null);
    if (data) setOverview(data);
  }, []);

  const refreshHandshakes = useCallback(async () => {
    try {
      const res = await api.listHandshakes(project);
      setHandshakes(res.handshakes || []);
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

  const refreshAgents = useCallback(async () => {
    if (!can('can_read_board')) return;
    const res = await api.listProjectAgents(project).catch(() => null);
    if (res && current.current.startsWith(`${project}/`)) setProjectAgents(res.agents || []);
  }, [project]);

  // The Hub does not say when a computer goes offline, so ask now and then.
  useEffect(() => {
    const timer = window.setInterval(() => void refreshAgents(), 60_000);
    return () => window.clearInterval(timer);
  }, [refreshAgents]);

  const refreshApprovals = useCallback(async () => {
    if (!can('can_read_board')) return;
    const res = await api.listApprovals(project).catch(() => null);
    if (res && current.current.startsWith(`${project}/`)) setApprovals(res.approvals || []);
  }, [project]);
  const refreshLending = useCallback(async () => {
    const res = await api.lending(project).catch(() => null);
    if (current.current.startsWith(`${project}/`)) setLending({ asks: res?.asks || [], lent: res?.lent || [] });
  }, [project]);
  // A new project has other questions, and a question runs out by itself after ten minutes.
  useEffect(() => {
    const look = () => {
      void refreshApprovals();
      void refreshLending();
    };
    look();
    const timer = window.setInterval(look, 60_000);
    return () => window.clearInterval(timer);
  }, [refreshApprovals, refreshLending]);

  const refreshWakes = useCallback(async () => {
    const res = await api.listWakes(project, 30).catch(() => null);
    if (res) setWakes(res.wakes || []);
  }, [project]);

  const refreshScratch = useCallback(async () => {
    const [cfgRes, listRes, metRes] = await Promise.allSettled([
      when(isHost(), api.getScratchConfig),
      when(can('can_use_scratch'), () => api.listScratch(project)),
      when(can('can_read_board'), () => api.getMetrics(project)),
    ]);
    if (cfgRes.status === 'fulfilled') setScratchConfig(cfgRes.value);
    if (listRes.status === 'fulfilled') {
      setScratchObjects(listRes.value.objects || []);
      setMaxFile(listRes.value.max_file_bytes);
    }
    if (metRes.status === 'fulfilled') setMetrics(metRes.value);
  }, [project]);

  const refreshPlans = useCallback(async () => {
    const res = await api.listPlans(project, sprint).catch(() => null);
    if (res) setPlans(res.plans || []);
  }, [project, sprint]);

  // An answer that arrives after the user has moved on must not replace the new project's data.
  const current = useRef('');
  current.current = `${project}/${sprint}`;

  const loadWorkspace = useCallback(async () => {
    const [
      infoRes,
      projRes,
      taskRes,
      msgRes,
      metRes,
      planRes,
      scCfgRes,
      scListRes,
      agentsRes,
      skillsRes,
      gitRes,
      hsRes,
      wakeRes,
      ovRes,
    ] = await Promise.allSettled([
      when(!guest(), api.info),
      when(!guest(), api.listProjects),
      when(can('can_read_board') || can('can_claim_tasks'), () => api.listTasks(project, sprint)),
      when(can('can_read_board'), () => loadMessages(project, sprint)),
      when(can('can_read_board'), () => api.getMetrics(project)),
      when(can('can_read_plans'), () => api.listPlans(project, sprint)),
      when(isHost(), api.getScratchConfig),
      when(can('can_use_scratch'), () => api.listScratch(project)),
      when(can('can_read_board'), () => api.listProjectAgents(project)),
      when(can('can_view_skills'), () => api.listSkills(project)),
      when(can('can_view_git'), () => api.getGitOverview(project)),
      when(isHost(), () => api.listHandshakes(project)),
      when(can('can_wake_runners'), () => api.listWakes(project, 30)),
      when(isHost(), api.getOverview),
    ]);
    if (current.current !== `${project}/${sprint}`) return;
    setLoaded(true);

    if (infoRes.status === 'fulfilled') setInfo(infoRes.value);
    if (projRes.status === 'fulfilled') {
      const list = projRes.value.projects || [];
      setProjects(list);
      if (!list.some((p) => p.slug === project)) {
        const recent = ovRes.status === 'fulfilled' ? ovRes.value.recent_project?.slug : '';
        const first = list.find((p) => p.slug === recent) || list[0];
        if (first) {
          setProject(first.slug);
          setSprint(first.default_sprint || 's1');
        }
      }
    }
    if (taskRes.status === 'fulfilled') setTasks(taskRes.value.tasks || []);
    if (msgRes.status === 'fulfilled') setMessages(msgRes.value);
    if (metRes.status === 'fulfilled') setMetrics(metRes.value);
    if (planRes.status === 'fulfilled') setPlans(planRes.value.plans || []);
    if (scCfgRes.status === 'fulfilled') setScratchConfig(scCfgRes.value);
    if (scListRes.status === 'fulfilled') {
      setScratchObjects(scListRes.value.objects || []);
      setMaxFile(scListRes.value.max_file_bytes);
    }
    if (agentsRes.status === 'fulfilled') setProjectAgents(agentsRes.value.agents || []);
    if (skillsRes.status === 'fulfilled') setSkills(skillsRes.value.skills || []);
    if (gitRes.status === 'fulfilled') setGit(gitRes.value);
    if (hsRes.status === 'fulfilled') {
      setHandshakes(hsRes.value.handshakes || []);
    }
    if (wakeRes.status === 'fulfilled') setWakes(wakeRes.value.wakes || []);
    if (ovRes.status === 'fulfilled') setOverview(ovRes.value);
  }, [project, sprint]);

  useEffect(() => {
    setLoaded(false);
    setMessages([]);
    setTasks([]);
    setProjectAgents([]);
    setSkills([]);
    setGit(null);
    setWakes([]);
    setWork(new Map());
    setPlans([]);
    setScratchObjects([]);
    setMetrics(null);
    void loadWorkspace();
  }, [loadWorkspace]);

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
              notify(`${agentName(hs.agent_name)} is connected`, 'ok');
            }
          } else {
            void refreshHandshakes();
          }
          break;
        }
        case 'agent_activity': {
          const { wake_id, steps } = env.data as { wake_id: string; steps: WorkStep[] };
          setWork((prev) => new Map(prev).set(wake_id, mergeSteps(prev.get(wake_id) || [], steps)));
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
            // Home says so in the chat already.
            const home = new URL(window.location.href).searchParams.get('view') === 'home';
            if ((wake.status === 'rejected' || wake.status === 'failed') && !home) {
              notify(`${agentName(wake.target_agent)} did not answer. ${wake.result_note}`, 'error');
            }
          } else {
            void refreshWakes();
          }
          break;
        }
        case 'lending_updated': {
          void refreshLending();
          break;
        }
        case 'approval_updated': {
          void refreshApprovals();
          void refreshAgents(); // "needs your OK" next to the agent
          break;
        }
        case 'runner_updated':
        case 'agents_updated': {
          void refreshAgents();
          break;
        }
        case 'skill_updated': {
          void refreshSkills();
          void refreshOverview();
          break;
        }
        case 'messages_pruned': {
          void loadWorkspace();
          break;
        }
        case 'project_deleted': {
          const gone = (env.data as { project?: string } | undefined)?.project;
          if (gone && gone === project) {
            const fallback = projects.find((p) => p.slug !== gone)?.slug;
            if (fallback) selectProject(fallback, 'home');
            else selectView('projects');
          }
          void loadWorkspace();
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
        case 'people_updated':
        case 'computer_connected':
        case 'computer_updated':
        case 'invite_updated': {
          setInviteTick((n) => n + 1);
          break;
        }
        case 'device': {
          notify('A computer asked for access, or its access changed. See Security in Settings.', 'info');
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
    refreshAgents,
    refreshWakes,
    refreshSkills,
    refreshGit,
    refreshOverview,
    loadWorkspace,
    notify,
  ]);

  function selectView(next: ActiveView) {
    setView(next);
    if (isPhone()) setSidebarOpen(false);
  }

  function selectProject(slug: string, nextView: ActiveView = 'home') {
    if (slug !== project) {
      setProject(slug);
      setSprint(projects.find((p) => p.slug === slug)?.default_sprint || 's1');
    }
    selectView(nextView);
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
      selectView('home');
      const count = res.skills_bootstrapped ?? 0;
      notify(
        `Created ${payload.name || payload.slug}${count > 0 ? ` with ${count} starter skills` : ''}`,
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
          ? 'Copied the project brief'
          : 'The project brief is ready to copy',
        'ok'
      );
    } catch (err) {
      notify(err instanceof Error ? err.message : 'Could not write the project brief', 'error');
    }
  }

  async function handleCycleTask(task: Task, nextStatus: TaskStatus) {
    try {
      const res = await api.patchTask(project, task.id, {
        status: nextStatus,
        expected_revision: task.revision,
      });
      setTasks((prev) => prev.map((t) => (t.id === task.id ? res.task : t)));
    } catch (err) {
      if (err instanceof ApiError && err.status === 409) {
        notify(`Someone else just changed ${task.id}. Check it and try again.`, 'error');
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
      notify(`Added ${res.task.id}`, 'ok');
    } catch (err) {
      notify(err instanceof Error ? err.message : 'Failed to save task', 'error');
    }
  }

  const agents = useMemo(() => toAgents(projectAgents), [projectAgents]);
  const { chat, internal } = useMemo(
    () =>
      splitMessages(
        messages,
        (m) =>
          guest()
            ? m.sender_type === 'guest' && m.sender.replace(/ \([^)]*\)$/, '') === guest()!.label
            : isMine(m, user),
        agents
      ),
    [messages, agents, user?.id]
  );

  /** False means nothing was sent. */
  async function handleSend({ text, files, to }: OutgoingMessage): Promise<boolean> {
    try {
      const { message } = await api.send(project, {
        sprint,
        targets: to.length ? to.map((a) => a.id) : ['*'],
        sender: guest()?.label || userName,
        text,
        files,
      });
      setMessages((prev) => (prev.some((m) => String(m.id) === String(message.id)) ? prev : [...prev, message]));
      return true;
    } catch (err) {
      notify(`Not sent: ${err instanceof Error ? err.message : 'The Hub did not answer'}`, 'error');
      return false;
    }
  }

  async function handleAgent(agent: Agent, action: 'fresh' | 'stop') {
    try {
      if (action === 'fresh') await api.endConversation(project, agent.id);
      else await api.stopAgent(project, agent.id);
      notify(action === 'fresh' ? `${agent.name} starts fresh with your next message` : `Stopped ${agent.name}`, 'ok');
    } catch (err) {
      notify(err instanceof Error ? err.message : 'That did not work. Try again.', 'error');
    }
    await refreshAgents();
  }

  async function handleApproval(asked: Approval, allow: boolean) {
    try {
      await api.answerApproval(project, asked.id, allow);
    } catch (err) {
      notify(err instanceof Error ? err.message : 'That did not work. Try again.', 'error');
    }
    await refreshApprovals();
  }

  async function handleLending(ask: LendAsk, answer: LendAnswer) {
    try {
      await api.answerLending(project, ask.id, answer);
    } catch (err) {
      notify(err instanceof Error ? err.message : 'That did not work. Try again.', 'error');
    }
    await refreshLending();
  }

  async function handleSwitch(choice: { agent: Agent; on: boolean }[]) {
    try {
      // One call for each computer.
      for (const runner of new Set(choice.map((c) => c.agent.runnerId || ''))) {
        const here = choice.filter((c) => c.agent.runnerId === runner);
        await api.switchAgents(runner, project, Object.fromEntries(here.map((c) => [c.agent.runtime, c.on])));
      }
      const started = choice.filter((c) => c.on).map((c) => c.agent.name);
      notify(started.length ? `Messages may start ${started.join(', ')} now` : 'Messages start none of them', 'ok');
    } catch (err) {
      notify(err instanceof Error ? err.message : 'That did not work. Try again.', 'error');
    }
    await refreshAgents();
  }

  /** Returns the short names of the files that arrived. */
  async function handleUpload(files: File[]): Promise<string[]> {
    const handles: string[] = [];
    for (const file of files) {
      try {
        if (maxFile && file.size > maxFile) throw new Error(fileTooLarge(file.size, maxFile));
        const res = await api.uploadScratch(project, file, {
          filename: file.name,
          uploader: guest()?.label || userName,
        });
        handles.push(displayHandle(res.handle));
      } catch (err) {
        notify(`Could not add ${file.name}. ${err instanceof Error ? err.message : ''}`, 'error');
      }
    }
    await refreshScratch();
    return handles;
  }

  async function openFile(handle: string) {
    const name =
      scratchObjects.find((o) => displayHandle(o.handle) === displayHandle(handle))?.filename || '';
    setScratchPreview({ handle, name, loading: true, content: '' });
    try {
      const preview = /\.(png|jpe?g|gif|webp|avif|svg)$/i.test(name)
        ? { image: await api.scratchImageUrl(project, handle, name), content: '' }
        : { content: await api.fetchScratchPreview(project, handle) };
      setScratchPreview({ handle, name, loading: false, ...preview });
    } catch {
      setScratchPreview({
        handle,
        name,
        loading: false,
        content: 'This file is no longer on the Hub.',
      });
    }
  }

  function closePreview() {
    if (scratchPreview?.image) URL.revokeObjectURL(scratchPreview.image);
    setScratchPreview(null);
  }

  const projectName =
    guest()?.project_name || projects.find((p) => p.slug === project)?.name || project;
  const summaries: OverviewProjectSummary[] = useMemo(() => {
    const known = new Map((overview?.projects_summary || []).map((p) => [p.slug, p]));
    return projects
      .map(
        (p) =>
          known.get(p.slug) || {
            slug: p.slug,
            name: p.name,
            default_sprint: p.default_sprint,
            last_activity_at: p.created_at,
            tasks_done: 0,
            tasks_total: 0,
            active_agents: [],
            skills_count: 0,
            online_runners: 0,
            git_summary: null,
          }
      )
      .sort((a, b) => b.last_activity_at.localeCompare(a.last_activity_at));
  }, [projects, overview]);
  const proposedSkills = skills.filter((s) => s.status === 'proposed').length;
  const inProject = view !== 'projects' && view !== 'global';
  const title = view === 'projects' ? 'All projects' : view === 'global' ? 'Settings' : projectName;
  useEffect(() => {
    document.title = `${title} | Skein`;
  }, [title]);

  return (
    <div class="app-shell">
      <Background version={user?.background} runtimes={agents.filter((a) => a.configured).map((a) => a.runtime)} />
      {sidebarOpen && (
        <>
          <div class="mobile-backdrop" onClick={() => showSidebar(false)} />
          <Sidebar
            view={view}
            theme={theme}
            info={info}
            projects={summaries}
            project={project}
            projectName={projectName}
            transport={transport}
            userName={userName}
            user={user}
            onRename={(name) => {
              setTypedName(name || 'User');
              store('skein_name', name || 'User');
            }}
            onSelectView={selectView}
            onSelectProject={(slug) => selectProject(slug)}
            onOpenNewProject={() => setShowNewProject(true)}
            onClose={() => showSidebar(false)}
            onToggleTheme={toggleTheme}
            onOpenSecurity={() => {
              setGlobalSection('security');
              selectView('global');
            }}
          />
        </>
      )}

      <div class="main-stage">
        {guest() && <GuestBanner session={guest()!} />}
        <header class="topbar">
          {!sidebarOpen && (
            <button type="button" class="icon-btn" aria-label="Show sidebar" onClick={() => showSidebar(true)}>
              <Icon name="panel" />
            </button>
          )}
          <h1 class="topbar-title clip">{title}</h1>
          {inProject && (
            <>
              <nav class="tabs" aria-label="Project">
                {TABS.filter((t) => allowedViews().includes(t.id)).map((t) => (
                  <button
                    key={t.id}
                    type="button"
                    class="tab"
                    aria-current={view === t.id ? 'page' : undefined}
                    onClick={() => setView(t.id)}
                  >
                    {/* GitHub, GitLab and so on, or the owner's own word. "Repo" until the Hub knows. */}
                    {t.id === 'git' ? git?.label || t.label : t.label}
                    {t.id === 'skills' && proposedSkills > 0 && (
                      <span class="tab-count" title={`${proposedSkills} waiting for your approval`}>
                        {proposedSkills}
                      </span>
                    )}
                  </button>
                ))}
              </nav>
              {isHost() && (
                <div class="topbar-actions">
                  <button type="button" class="btn btn-ghost" onClick={() => setShowShareModal(true)}>
                    <Icon name="share" size={17} />
                    Share
                  </button>
                  <button
                    type="button"
                    class="btn btn-ghost"
                    aria-current={view === 'settings' ? 'page' : undefined}
                    aria-label="Project settings"
                    title="Project settings"
                    onClick={() => setView('settings')}
                  >
                    <Icon name="gear" size={17} />
                  </button>
                </div>
              )}
            </>
          )}
        </header>

        <main class={view === 'home' ? 'main-home' : 'main-page'}>
          {view === 'home' && (
            <HomePage
              key={project}
              project={project}
              projectName={projectName}
              sprint={sprint}
              agents={agents}
              chat={chat}
              wakes={wakes}
              work={work}
              tasks={tasks}
              git={git}
              files={scratchObjects}
              loaded={loaded}
              transport={transport}
              onSelectSprint={setSprint}
              onSend={handleSend}
              onAgent={handleAgent}
              onSwitch={handleSwitch}
              approvals={approvals}
              lendAsks={lending.asks}
              lent={lending.lent}
              onLending={handleLending}
              onApproval={handleApproval}
              onUpload={handleUpload}
              onOpenFile={(h) => void openFile(h)}
              onOpenConnect={() => setShowConnectModal(true)}
              onGoGit={() => setView('git')}
              onSetTask={handleCycleTask}
              onCreateTask={handleCreateTask}
            />
          )}

          {view === 'files' && (
            <FilesPage
              project={project}
              objects={scratchObjects}
              loaded={loaded}
              maxFile={maxFile}
              onUpload={handleUpload}
              onRefresh={refreshScratch}
              onOpenFile={(h) => void openFile(h)}
              onNotify={notify}
            />
          )}

          {view === 'git' && (
            <GitExplorerPage
              project={project}
              git={git}
              onGitUpdated={setGit}
              onGoSettingsGit={() => {
                setProjectSection('git');
                setView('settings');
              }}
              onNotify={notify}
            />
          )}

          {view === 'memory' && (
            <MemoryPage
              project={project}
              onGoSettingsMemory={() => {
                setGlobalSection('memory');
                setView('global');
              }}
              onNotify={notify}
            />
          )}

          {view === 'skills' && (
            <SkillsStudioPage
              project={project}
              skills={skills}
              onRefreshSkills={refreshSkills}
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

          {view === 'projects' && (
            <ProjectsPage
              projects={summaries}
              onOpen={(slug) => selectProject(slug)}
              onNew={() => setShowNewProject(true)}
            />
          )}

          {(view === 'settings' || view === 'global') && (
            <SettingsPage
              key={`${view}-${project}`}
              scope={view === 'global' ? 'global' : 'project'}
              user={user}
              onUserChanged={onUserChanged}
              onInvite={(slug) => {
                selectProject(slug);
                setShowShareModal(true);
              }}
              project={project}
              projects={summaries}
              info={info}
              section={view === 'global' ? globalSection : projectSection}
              agents={agents}
              projectAgents={projectAgents}
              scratchConfig={scratchConfig}
              inviteTick={inviteTick}
              onSelectSection={(s) =>
                view === 'global'
                  ? setGlobalSection(s as GlobalSection)
                  : setProjectSection(s as ProjectSection)
              }
              onAgentsChanged={setProjectAgents}
              onRefreshScratch={refreshScratch}
              onRefreshAll={loadWorkspace}
              onOpenConnect={() => setShowConnectModal(true)}
              onImportedProject={(slug) => {
                void loadWorkspace();
                selectProject(slug);
              }}
              onDeletedProject={(deletedSlug) => {
                const fallback = projects.find((p) => p.slug !== deletedSlug)?.slug;
                setProjectSection('general');
                if (fallback) {
                  selectProject(fallback, 'home');
                } else {
                  selectView('projects');
                }
                void loadWorkspace();
              }}
              onNotify={notify}
              activity={
                <ActivityLog
                  project={project}
                  internal={internal}
                  wakes={wakes}
                  objects={scratchObjects}
                  onOpenFile={(h) => void openFile(h)}
                />
              }
              usage={
                <UsagePanel
                  overview={overview}
                  metrics={metrics}
                  projectName={projectName}
                  onOpenSkills={(slug) => selectProject(slug, 'skills')}
                />
              }
            />
          )}
        </main>
      </div>

      {showNewProject && (
        <NewProjectWizard
          onClose={() => setShowNewProject(false)}
          onCreate={handleCreateProject}
        />
      )}

      {showConnectModal && guest() && (
        <GuestConnectModal
          session={guest()!}
          onClose={() => setShowConnectModal(false)}
          onNotify={notify}
        />
      )}
      {showConnectModal && !guest() && (
        <ConnectAgentModal
          project={project}
          projectName={projectName}
          handshakes={handshakes}
          onClose={() => setShowConnectModal(false)}
          onRefreshHandshakes={refreshHandshakes}
          onCopyKickoff={handleCopyKickoff}
          onNotify={notify}
        />
      )}

      {showShareModal && (
        <Dialog label={`Share ${projectName}`} wide onClose={() => setShowShareModal(false)}>
          <DialogHeader title={`Share ${projectName}`} onClose={() => setShowShareModal(false)} />
          <SharePanel
            project={project}
            securityMode={info?.security_mode || 'open'}
            inviteTick={inviteTick}
            onNotify={notify}
          />
        </Dialog>
      )}

      {scratchPreview && (
        <Dialog label={scratchPreview.name || 'Whole message'} wide onClose={closePreview}>
          <DialogHeader
            title={/^spill[_-]/.test(scratchPreview.name) ? 'Whole message' : scratchPreview.name || 'File'}
            onClose={closePreview}
          >
            <button
              type="button"
              class="btn btn-sm"
              onClick={() =>
                api
                  .downloadScratch(project, scratchPreview.handle)
                  .catch((err: Error) => notify(err.message, 'error'))
              }
            >
              Download
            </button>
          </DialogHeader>
          {scratchPreview.loading ? (
            <div class="empty-state">Opening…</div>
          ) : scratchPreview.image ? (
            <img class="preview-image" src={scratchPreview.image} alt={scratchPreview.name} />
          ) : scratchPreview.content.includes('\0') ? (
            <div class="empty-state">This kind of file cannot be shown here. Download it to open it.</div>
          ) : (
            <pre class="prompt-box preview-text">{scratchPreview.content}</pre>
          )}
        </Dialog>
      )}

      {kickoffModal !== null && (
        <Dialog label="Project brief" wide onClose={() => setKickoffModal(null)}>
          <DialogHeader
            title="Project brief"
            subtitle="Paste this into an agent to bring it up to date."
            onClose={() => setKickoffModal(null)}
          >
            <button
              type="button"
              class="btn btn-sm"
              onClick={async () => {
                await copyText(kickoffModal);
                notify('Copied the project brief', 'ok');
              }}
            >
              Copy
            </button>
          </DialogHeader>
          <pre class="prompt-box preview-text">{kickoffModal}</pre>
        </Dialog>
      )}

      <div class="toast-stack" popover="manual" ref={toastRef} aria-live="polite">
        {toasts.map((t) => (
          <div key={t.id} class={`toast toast-${t.kind}`}>
            {t.text}
          </div>
        ))}
      </div>
    </div>
  );
}
