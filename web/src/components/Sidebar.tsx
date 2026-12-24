import { useEffect, useRef, useState } from 'preact/hooks';
import type { LiveTransportState } from '../api';
import { allowedViews, guest } from '../guest';
import type { ActiveView, GitOverview, HubInfo, MetricsSnapshot, Project } from '../types';
import { formatTokens } from '../utils';

interface SidebarProps {
  view: ActiveView;
  collapsed: boolean;
  mobileOpen: boolean;
  theme: 'dark' | 'light';
  info: HubInfo | null;
  projects: Project[];
  project: string;
  transport: LiveTransportState;
  metrics: MetricsSnapshot | null;
  git: GitOverview | null;
  proposedSkillCount: number;
  activeTaskCount: number;
  onSelectView: (v: ActiveView) => void;
  onSelectProject: (slug: string) => void;
  onOpenNewProject: () => void;
  onToggleCollapse: () => void;
  onCloseMobile: () => void;
  onToggleTheme: () => void;
}

export function Sidebar({
  view,
  collapsed,
  mobileOpen,
  theme,
  info,
  projects,
  project,
  transport,
  metrics,
  git,
  proposedSkillCount,
  activeTaskCount,
  onSelectView,
  onSelectProject,
  onOpenNewProject,
  onToggleCollapse,
  onCloseMobile,
  onToggleTheme,
}: SidebarProps) {
  const [dropdownOpen, setDropdownOpen] = useState(false);
  const ddRef = useRef<HTMLDivElement>(null);

  useEffect(() => {
    const onDocClick = (e: MouseEvent) => {
      if (ddRef.current && !ddRef.current.contains(e.target as Node)) {
        setDropdownOpen(false);
      }
    };
    document.addEventListener('mousedown', onDocClick);
    return () => document.removeEventListener('mousedown', onDocClick);
  }, []);

  const currentProject = projects.find((p) => p.slug === project);
  const currentLabel = guest()?.project_name || currentProject?.name || project;
  const views = allowedViews();
  const initials = currentLabel.slice(0, 2).toUpperCase();

  const transportDot =
    transport === 'ws' || transport === 'sse'
      ? 'dot-active'
      : transport === 'reconnecting'
      ? 'dot-idle'
      : 'dot-offline';

  const transportLabel =
    transport === 'ws'
      ? 'Live · NATS'
      : transport === 'sse'
      ? 'Live · SSE'
      : transport === 'reconnecting'
      ? 'Syncing…'
      : 'Offline';

  const navItems: Array<{
    id: ActiveView;
    icon: string;
    label: string;
    badge?: string;
    badgeTone?: 'accent' | 'amber' | '';
  }> = [
    { id: 'overview', icon: '✦', label: 'Overview' },
    {
      id: 'workspace',
      icon: '⊞',
      label: 'Workspace',
      badge: activeTaskCount > 0 ? String(activeTaskCount) : undefined,
      badgeTone: 'accent',
    },
    {
      id: 'git',
      icon: '⎇',
      label: 'Repo / Git',
      badge:
        git?.open_prs && git.open_prs.length > 0
          ? `${git.open_prs.length} PR`
          : git?.dirty_summary?.total
          ? `${git.dirty_summary.total}`
          : undefined,
      badgeTone: git?.dirty_summary?.total ? 'amber' : '',
    },
    { id: 'memory', icon: '◈', label: 'Memory' },
    {
      id: 'skills',
      icon: '⚡',
      label: 'Skills',
      badge: proposedSkillCount > 0 ? `${proposedSkillCount} new` : undefined,
      badgeTone: proposedSkillCount > 0 ? 'amber' : '',
    },
    { id: 'plans', icon: '▤', label: 'Plans' },
  ];

  function go(next: ActiveView) {
    onSelectView(next);
    onCloseMobile();
  }

  return (
    <>
      <div
        class={`mobile-backdrop ${mobileOpen ? 'open' : ''}`}
        onClick={onCloseMobile}
      />

      <aside
        class={`sidebar ${collapsed ? 'collapsed' : ''} ${mobileOpen ? 'mobile-open' : ''}`}
        aria-label="Primary Sidebar"
      >
        {/* Brand + Collapse Toggle */}
        <div class="sidebar-top">
          <button
            type="button"
            class="sidebar-brand"
            onClick={() => go(views[0])}
            title="Skein — Interwoven agent context."
          >
            <svg width="26" height="26" viewBox="0 0 32 32" aria-hidden="true" style="flex-shrink:0">
              <defs>
                <linearGradient id="skeinMarkV2" x1="0" y1="0" x2="1" y2="1">
                  <stop offset="0%" stop-color="#38bdf8" />
                  <stop offset="100%" stop-color="#a78bfa" />
                </linearGradient>
              </defs>
              <rect width="32" height="32" rx="8" fill="#0d111a" />
              <path
                d="M7 21c3-8 6-10 9-5s6 3 9-5M7 11c3 8 6 10 9 5s6-3 9 5"
                fill="none"
                stroke="url(#skeinMarkV2)"
                stroke-width="2.6"
                stroke-linecap="round"
              />
            </svg>
            {!collapsed && (
              <span style="overflow:hidden;text-overflow:ellipsis;white-space:nowrap">
                <span class="sidebar-brand-title">Skein</span>
                {info && <span class="sidebar-brand-ver">v{info.version}</span>}
              </span>
            )}
          </button>

          <button
            type="button"
            class="icon-btn"
            onClick={onToggleCollapse}
            title={collapsed ? 'Expand sidebar' : 'Collapse sidebar'}
            aria-label={collapsed ? 'Expand sidebar' : 'Collapse sidebar'}
          >
            {collapsed ? '»' : '«'}
          </button>
        </div>

        {/* Project Dropdown Switcher */}
        <div class="proj-dropdown-wrap" ref={ddRef}>
          <button
            type="button"
            class={`proj-trigger ${collapsed ? 'proj-trigger-collapsed' : ''}`}
            disabled={!!guest()}
            onClick={() => setDropdownOpen((o) => !o)}
            title={`Project: ${currentLabel}`}
            aria-expanded={dropdownOpen}
          >
            {collapsed ? (
              <span>{initials}</span>
            ) : (
              <>
                <span style="overflow:hidden;text-overflow:ellipsis;white-space:nowrap;text-align:left">
                  {currentLabel}
                </span>
                {!guest() && <span style="color:var(--text-dim);font-size:11px">▾</span>}
              </>
            )}
          </button>

          {dropdownOpen && (
            <div class="proj-menu" role="menu">
              <div style="padding:4px 8px;font-size:11px;font-weight:700;color:var(--text-dim);text-transform:uppercase;letter-spacing:0.05em">
                Projects ({projects.length || 1})
              </div>
              {projects.length === 0 && (
                <button
                  type="button"
                  class="proj-menu-item active"
                  onClick={() => setDropdownOpen(false)}
                >
                  <span>{project}</span>
                  <span class="mono" style="font-size:11px">✓</span>
                </button>
              )}
              {projects.map((p) => (
                <button
                  key={p.slug}
                  type="button"
                  class={`proj-menu-item ${p.slug === project ? 'active' : ''}`}
                  onClick={() => {
                    onSelectProject(p.slug);
                    setDropdownOpen(false);
                    onCloseMobile();
                  }}
                >
                  <div style="min-width:0">
                    <div style="overflow:hidden;text-overflow:ellipsis;white-space:nowrap">
                      {p.name}
                    </div>
                    <div class="mono" style="font-size:10.5px;color:var(--text-dim)">
                      {p.slug} · {p.wire_tier}
                    </div>
                  </div>
                  {p.slug === project && <span style="font-size:12px">✓</span>}
                </button>
              ))}
              <div class="proj-menu-sep" />
              <button
                type="button"
                class="proj-menu-item"
                style="color:var(--accent);font-weight:600"
                onClick={() => {
                  setDropdownOpen(false);
                  onOpenNewProject();
                }}
              >
                <span>+ New Project</span>
                <span style="font-size:11px;color:var(--text-dim)">Wizard</span>
              </button>
            </div>
          )}
        </div>

        {/* Clean Single-Column Navigation */}
        <nav class="sidebar-nav" aria-label="Workspace Sections">
          {navItems.filter((item) => views.includes(item.id)).map((item) => (
            <button
              key={item.id}
              type="button"
              class={`nav-item ${view === item.id ? 'active' : ''}`}
              onClick={() => go(item.id)}
              title={collapsed ? item.label : undefined}
            >
              <span class="nav-icon" aria-hidden="true">
                {item.icon}
              </span>
              {!collapsed && <span>{item.label}</span>}
              {!collapsed && item.badge && (
                <span
                  class={`nav-badge ${
                    item.badgeTone === 'accent'
                      ? 'nav-badge-accent'
                      : item.badgeTone === 'amber'
                      ? 'nav-badge-amber'
                      : ''
                  }`}
                >
                  {item.badge}
                </span>
              )}
            </button>
          ))}
        </nav>

        {/* Bottom Dock: Live Status + Settings + Theme */}
        <div class="sidebar-dock">
          <div
            class="status-dock-pill"
            title={`${transportLabel} · Saved ${formatTokens(metrics?.tokens_saved)} tok (${(
              metrics?.saved_pct ?? 0
            ).toFixed(1)}%)`}
          >
            <span style="display:inline-flex;align-items:center;gap:6px">
              <span class={`dot ${transportDot}`} />
              {!collapsed && <span>{transportLabel}</span>}
            </span>
            {!collapsed && (
              <span class="mono" style="color:var(--green);font-weight:700">
                ⚡{formatTokens(metrics?.tokens_saved)}
              </span>
            )}
          </div>

          {!guest() && (<button
            type="button"
            class={`nav-item ${view === 'settings' ? 'active' : ''}`}
            onClick={() => go('settings')}
            title={collapsed ? 'Settings' : undefined}
          >
            <span class="nav-icon" aria-hidden="true">
              ⚙
            </span>
            {!collapsed && <span>Settings</span>}
          </button>)}

          <button
            type="button"
            class="nav-item"
            onClick={onToggleTheme}
            title={theme === 'dark' ? 'Switch to Light mode' : 'Switch to Dark mode'}
          >
            <span class="nav-icon" aria-hidden="true">
              {theme === 'dark' ? '☀' : '☾'}
            </span>
            {!collapsed && <span>{theme === 'dark' ? 'Light Mode' : 'Dark Mode'}</span>}
          </button>
        </div>
      </aside>
    </>
  );
}
