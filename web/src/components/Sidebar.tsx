import { useRef, useState } from 'preact/hooks';
import { api, forgetKey, type LiveTransportState } from '../api';
import { guest, isHost } from '../guest';
import type { ActiveView, HubInfo, OverviewProjectSummary, UserSummary } from '../types';
import { Icon, useDismiss } from './ui';

const RECENT = 8;

interface SidebarProps {
  view: ActiveView;
  theme: 'dark' | 'light';
  info: HubInfo | null;
  /** Most recently used first. */
  projects: OverviewProjectSummary[];
  project: string;
  projectName: string;
  transport: LiveTransportState;
  userName: string;
  /** Missing on a Hub without accounts. */
  user?: UserSummary;
  onRename: (name: string) => void;
  onSelectView: (v: ActiveView) => void;
  onSelectProject: (slug: string) => void;
  onOpenNewProject: () => void;
  onClose: () => void;
  onToggleTheme: () => void;
  onOpenSecurity: () => void;
}

export function Sidebar(props: SidebarProps) {
  const { view, info, projects, project, transport, userName, user } = props;
  const [menuOpen, setMenuOpen] = useState(false);
  const menu = useRef<HTMLDivElement>(null);
  useDismiss(menu, menuOpen, () => setMenuOpen(false));

  const [signOutFailed, setSignOutFailed] = useState(false);
  async function signOut() {
    try {
      await api.signOut();
      forgetKey();
      // A fresh page, so nothing of this account stays in memory.
      window.location.assign('/');
    } catch {
      setSignOutFailed(true);
    }
  }

  const recent = projects.slice(0, RECENT);
  const current = projects.find((p) => p.slug === project);
  if (current && !recent.includes(current)) recent.push(current);
  const inProject = view !== 'projects' && view !== 'global';
  const name = guest()?.label || (userName === 'User' ? 'You' : userName);

  return (
    <aside class="sidebar glass" aria-label="Projects">
      <div class="sidebar-top">
        <span class="brand">
          <svg width="24" height="24" viewBox="0 0 32 32" fill="none" stroke-linecap="round" aria-hidden="true">
            <path d="M5 21c4-10 8-10 11-5s7 5 11-5" stroke="currentColor" stroke-width="3.4" />
            <path d="M5 11c4 10 8 10 11 5s7-5 11 5" stroke="currentColor" stroke-width="3.4" opacity=".45" />
          </svg>
          Skein
        </span>
        <button type="button" class="icon-btn" aria-label="Hide sidebar" onClick={props.onClose}>
          <Icon name="panel" />
        </button>
      </div>

      {isHost() && (
        <button type="button" class="nav-item" onClick={props.onOpenNewProject}>
          <Icon name="plus" />
          New project
        </button>
      )}

      <nav class="sidebar-nav" aria-label="Recent projects">
        {guest() ? (
          <button type="button" class="nav-item" aria-current="page" onClick={() => props.onSelectView('home')}>
            <span class="clip">{props.projectName}</span>
          </button>
        ) : (
          <>
            {recent.length > 0 && <span class="nav-label">Recent</span>}
            {recent.map((p) => (
              <button
                key={p.slug}
                type="button"
                class="nav-item"
                aria-current={inProject && p.slug === project ? 'page' : undefined}
                title={p.name}
                onClick={() => props.onSelectProject(p.slug)}
              >
                <span class="clip">{p.name}</span>
              </button>
            ))}
            <button
              type="button"
              class="nav-item quiet"
              aria-current={view === 'projects' ? 'page' : undefined}
              onClick={() => props.onSelectView('projects')}
            >
              All projects
              {projects.length > RECENT && <span class="nav-count">{projects.length}</span>}
            </button>
          </>
        )}
      </nav>

      {info?.security_warning && (
        <button type="button" class="nav-item warn" title={info.security_warning} onClick={props.onOpenSecurity}>
          Anyone on your network can use this Skein
        </button>
      )}

      <div class="menu-wrap" ref={menu}>
        <button type="button" class="nav-item account" aria-expanded={menuOpen} onClick={() => setMenuOpen(!menuOpen)}>
          <span class="avatar" aria-hidden="true">
            {name.slice(0, 1).toUpperCase()}
          </span>
          <span class="menu-label">
            <span class="clip">{name}</span>
            {(transport === 'offline' || transport === 'reconnecting') && (
              <small>{transport === 'offline' ? 'Not connected' : 'Connecting…'}</small>
            )}
          </span>
        </button>
        {menuOpen && (
          <div class="menu menu-up" role="group" aria-label="Account">
            {!guest() && !user && (
              <div class="field menu-field">
                <label for="user-name">Your name in the chat</label>
                <input
                  id="user-name"
                  class="input"
                  value={userName === 'User' ? '' : userName}
                  placeholder="Name"
                  maxLength={40}
                  onChange={(e) => props.onRename((e.target as HTMLInputElement).value.trim())}
                />
              </div>
            )}
            {!guest() && (
              <button
                type="button"
                class="menu-item"
                onClick={() => {
                  setMenuOpen(false);
                  props.onSelectView('global');
                }}
              >
                <Icon name="gear" />
                <span class="menu-label">Settings</span>
              </button>
            )}
            <button type="button" class="menu-item" onClick={props.onToggleTheme}>
              <Icon name={props.theme === 'dark' ? 'sun' : 'moon'} />
              <span class="menu-label">{props.theme === 'dark' ? 'Light mode' : 'Dark mode'}</span>
            </button>
            {user && (
              <button type="button" class="menu-item" onClick={signOut}>
                <Icon name="leave" />
                <span class="menu-label">{signOutFailed ? 'Could not sign out, try again' : 'Sign out'}</span>
              </button>
            )}
            {info && <p class="menu-note">Skein {info.version}</p>}
          </div>
        )}
      </div>
    </aside>
  );
}
