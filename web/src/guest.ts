import type { ActiveView, GuestSession, InviteScopes, UserSummary } from './types';

const STORAGE = 'skein_invite';

/** The guest room lives under /join, so a host tab in the same browser is never affected by it. */
export const isGuestPage = /^\/join(\/|$)/.test(window.location.pathname);

let current: GuestSession | null = null;

/** The joined invite, or null for the host. Set once, before the app is shown. */
export const guest = () => current;
export const setGuest = (session: GuestSession | null) => {
  current = session;
};

/** Somebody who was invited and has an account. What they may do depends on the open project. */
let member: { scopes?: InviteScopes } | null = null;
export const setMember = (user: UserSummary | undefined, project: string) => {
  member = user?.role === 'member' ? { scopes: user.projects?.find((p) => p.slug === project)?.scopes } : null;
};

/** The owner of the Hub, or anyone on a Hub without accounts. */
export const isHost = () => !current && !member;

/** The Hub enforces scopes; this only decides what is worth showing. */
export const can = (scope: keyof InviteScopes) => {
  const scopes = current ? current.scopes : member?.scopes;
  return isHost() || !!scopes?.[scope];
};

/** Views the current user may open. For the host that is all of them. Members find their account under "global". */
export function allowedViews(): ActiveView[] {
  const views: Array<[ActiveView, boolean]> = [
    ['home', true],
    ['files', can('can_use_scratch')],
    ['git', can('can_view_git')],
    ['memory', can('can_read_memory')],
    ['skills', can('can_view_skills')],
    ['plans', can('can_read_plans')],
    ['settings', isHost()],
    ['projects', !guest()],
    ['global', !guest()],
  ];
  return views.filter(([, ok]) => ok).map(([view]) => view);
}

export function getInvite(): string {
  try {
    return localStorage.getItem(STORAGE) || '';
  } catch {
    return '';
  }
}

export function setInvite(token: string): void {
  try {
    if (token) localStorage.setItem(STORAGE, token);
    else localStorage.removeItem(STORAGE);
  } catch {
    // Ignore storage quota errors
  }
}

/** Accepts a bare key, or a whole link that contains one. */
export const findInvite = (text: string) => text.match(/skn_inv_[\w-]+/)?.[0] || '';

export function expiresIn(iso?: string | null): string {
  if (!iso) return 'no expiry';
  const mins = Math.round((Date.parse(iso) - Date.now()) / 60000);
  if (mins <= 0) return 'expired';
  if (mins < 60) return `expires in ${mins}m`;
  if (mins < 48 * 60) return `expires in ${Math.round(mins / 60)}h`;
  return `expires in ${Math.round(mins / 1440)}d`;
}
