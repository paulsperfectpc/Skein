import { useEffect, useState } from 'preact/hooks';
import { ApiError, api } from '../api';
import { expiresIn } from '../guest';
import type { CreatedInvite, Invite, InviteScopes, WireTier } from '../types';
import { copyText, formatTimeAgo } from '../utils';
import { ConfirmButton } from './ui';
import { WatchLink } from './WatchLink';

interface SharePanelProps {
  project: string;
  securityMode: string;
  /** Changes whenever the Hub reports a new, used or revoked invite. */
  inviteTick: number;
  onNotify: (msg: string, kind?: 'ok' | 'error' | 'info') => void;
}

const SCOPES: Array<{ id: keyof InviteScopes; label: string; on: boolean }> = [
  { id: 'can_read_board', label: 'Read messages', on: true },
  { id: 'can_post_board', label: 'Post messages', on: true },
  { id: 'can_claim_tasks', label: 'Add and update tasks', on: true },
  { id: 'can_use_scratch', label: 'Share files', on: true },
  { id: 'can_view_skills', label: 'View and suggest skills', on: true },
  { id: 'can_view_git', label: 'View repo status', on: true },
  { id: 'can_read_plans', label: 'Read plans', on: true },
  { id: 'can_read_memory', label: 'Read memory (your past prompts and sessions)', on: false },
  { id: 'can_wake_runners', label: 'Start AI agents on your computers', on: false },
];

/** What a guest may do when nobody has chosen. */
export const usualScopes = () => Object.fromEntries(SCOPES.map((s) => [s.id, s.on])) as unknown as InviteScopes;

const EXPIRY = [
  { label: '1 hour', secs: 3600 },
  { label: '24 hours', secs: 86400 },
  { label: '7 days', secs: 604800 },
  { label: '30 days', secs: 2592000 },
  { label: 'Never', secs: 0 },
];

/** What somebody may do in one project. */
export function ScopeFields({
  legend,
  scopes,
  onChange,
  onRemove,
}: {
  legend: string;
  scopes: InviteScopes;
  onChange: (scopes: InviteScopes) => void;
  onRemove?: () => void;
}) {
  return (
    <>
      <fieldset class="scope-grid">
        <legend>{legend}</legend>
        {SCOPES.map((s) => (
          <label key={s.id}>
            <input
              type="checkbox"
              checked={scopes[s.id]}
              onChange={(e) => onChange({ ...scopes, [s.id]: (e.target as HTMLInputElement).checked })}
            />
            {s.label}
          </label>
        ))}
      </fieldset>
      {scopes.can_wake_runners && (
        <div class="warning-banner" role="alert">
          <strong>They will be able to run AI agents on your computers.</strong> The agents work with your logins and
          can read the folders allowed for this project, but never change files for a guest.
        </div>
      )}
      {onRemove && (
        <button type="button" class="btn btn-sm" style="align-self:flex-start" onClick={onRemove}>
          Remove from this project
        </button>
      )}
    </>
  );
}

export function SharePanel({ project, securityMode, inviteTick, onNotify }: SharePanelProps) {
  const [label, setLabel] = useState('');
  /** Null while this Hub cannot send email. */
  const [email, setEmail] = useState<string | null>(null);
  const [needsHttps, setNeedsHttps] = useState(false);
  const [expiry, setExpiry] = useState(86400);
  const [maxUses, setMaxUses] = useState(1);
  const [tier, setTier] = useState<WireTier>('T1');
  const [scopes, setScopes] = useState(usualScopes);
  const [created, setCreated] = useState<CreatedInvite | null>(null);
  const [invites, setInvites] = useState<Invite[]>([]);
  const [busy, setBusy] = useState(false);

  const fail = (err: unknown) =>
    onNotify(err instanceof Error ? err.message : 'Something went wrong', 'error');

  useEffect(() => {
    api.listInvites(project).then((r) => setInvites(r.invites), fail);
  }, [project, inviteTick]);

  useEffect(() => setCreated(null), [project]);
  useEffect(() => void api.getEmail().then((c) => c.enabled && setEmail(''), fail), []);

  async function act(run: () => Promise<void>) {
    setBusy(true);
    try {
      await run();
    } catch (err) {
      fail(err);
    } finally {
      setBusy(false);
    }
  }

  const create = (e: Event) => {
    e.preventDefault();
    void act(async () => {
      setNeedsHttps(false);
      const made = await api
        .createInvite(project, {
          label: label.trim(),
          expires_in_secs: expiry,
          max_uses: maxUses,
          wire_tier: tier,
          scopes,
          email: email?.trim() || undefined,
        })
        .catch((err) => {
          if (err instanceof ApiError && err.code === 'ERR:HTTPS_REQUIRED') return setNeedsHttps(true);
          throw err;
        });
      if (!made) return;
      setCreated(made);
      if (email) setEmail('');
      setInvites((prev) => [made.invite, ...prev.filter((i) => i.id !== made.invite.id)]);
      setLabel('');
    });
  };

  const kick = (inv: Invite) =>
    act(async () => {
      const { invite } = await api.revokeInvite(project, inv.id);
      setInvites((prev) => prev.map((i) => (i.id === invite.id ? invite : i)));
      if (created?.invite.id === inv.id) setCreated(null);
      onNotify(`${inv.label} no longer has access`, 'ok');
    });

  async function copy(text: string, what: string) {
    const ok = await copyText(text);
    onNotify(ok ? `Copied ${what}` : 'Copying is blocked here. Select the text instead.', ok ? 'ok' : 'info');
  }

  return (
    <div style="display:flex;flex-direction:column;gap:16px">
      {securityMode === 'open' && (
        <div class="warning-banner">
          <strong>Your Skein is in open mode.</strong> Guest keys limit a friend who uses them, but
          anyone who can reach this address without a key has full access. Before you share it
          outside your own network, start Skein Server with <code class="mono">--strict</code> or follow{' '}
          <code class="mono">docs/FRIEND_SHARING_PROXY.md</code>.
        </div>
      )}

      <form class="card" onSubmit={create} style="display:flex;flex-direction:column;gap:14px">
        <div>
          <h2 class="card-title">Invite someone</h2>
          <p class="card-subtitle">
            They get a link that opens only this project, with the permissions you choose.
          </p>
        </div>
        <div class="form-grid">
          <div class="field">
            <label for="share-label">Name</label>
            <input
              id="share-label"
              class="input"
              required
              maxLength={64}
              placeholder="Alex"
              value={label}
              onInput={(e) => setLabel((e.target as HTMLInputElement).value)}
            />
          </div>
          <div class="field">
            <label for="share-expiry">The link stops working after</label>
            <select
              id="share-expiry"
              class="select"
              value={String(expiry)}
              onChange={(e) => setExpiry(Number((e.target as HTMLSelectElement).value))}
            >
              {EXPIRY.map((x) => (
                <option key={x.secs} value={String(x.secs)}>
                  {x.label}
                </option>
              ))}
            </select>
          </div>
          <div class="field">
            <label for="share-uses">How often it can be used (0 means no limit)</label>
            <input
              id="share-uses"
              class="input mono"
              type="number"
              min="0"
              value={maxUses}
              onInput={(e) => setMaxUses(Math.max(0, Number((e.target as HTMLInputElement).value) || 0))}
            />
            <small class="quiet">
              Counts people who join; whoever has the link can use it as a key until it ends or you press Remove access.
            </small>
          </div>
          <div class="field">
            <label for="share-tier">Longest message</label>
            <select
              id="share-tier"
              class="select"
              value={tier}
              onChange={(e) => setTier((e.target as HTMLSelectElement).value as WireTier)}
            >
              <option value="T0">80 characters</option>
              <option value="T1">280 characters</option>
              <option value="T2">800 characters</option>
            </select>
          </div>
          {email !== null && (
            <div class="field">
              <label for="share-email">Email address, to send them the link (optional)</label>
              <input
                id="share-email"
                class="input"
                type="email"
                value={email}
                onInput={(e) => setEmail((e.target as HTMLInputElement).value)}
              />
            </div>
          )}
        </div>
        <ScopeFields legend="They can" scopes={scopes} onChange={setScopes} />
        {needsHttps && (
          <div class="warning-banner" role="alert">
            Friends can only join over HTTPS, and your Skein has no such address yet. Set it up under{' '}
            <a href="/settings/access">Access from outside</a>, then create the link.
          </div>
        )}
        <button type="submit" class="btn btn-primary" disabled={busy} style="align-self:flex-start">
          Create link
        </button>
      </form>

      {created && (
        <section class="card" aria-live="polite">
          <h2 class="card-title">The link for {created.invite.label} is ready</h2>
          <p class="card-subtitle">Copy it now. It is not stored, so it cannot be shown again.</p>
          <pre class="prompt-box">{created.join_url}</pre>
          {created.email_sent && <p class="card-subtitle">It is also on its way by email.</p>}
          {created.email_error && (
            <div class="warning-banner" style="margin:10px 0" role="alert">
              The email was not sent, so give them the link yourself. {created.email_error}
            </div>
          )}
          <div class="pill-row" style="margin-top:10px">
            <button type="button" class="btn btn-primary" onClick={() => void copy(created.join_url, 'the link')}>
              Copy link
            </button>
            <button
              type="button"
              class="btn"
              onClick={() => void copy(created.friend_prompt, 'the prompt')}
            >
              Copy a prompt for their agent
            </button>
          </div>
        </section>
      )}

      <section class="card">
        <h2 class="card-title">
          People with a link
        </h2>
        {invites.length === 0 && <div class="empty-state">Nobody has been invited yet.</div>}
        {invites.map((inv) => (
          <div class="card-subtle invite-row" key={inv.id}>
            <div>
              <strong>{inv.label}</strong>{' '}
              {inv.status !== 'active' && <span class="badge">{inv.status}</span>}{' '}
              {inv.scopes.can_wake_runners && <span class="badge badge-amber">can start agents</span>}
              <div class="card-subtitle">
                {[
                  inv.last_used_at ? `Last seen ${formatTimeAgo(inv.last_used_at)}` : 'Not used yet',
                  `used ${inv.use_count}${inv.max_uses > 0 ? ` of ${inv.max_uses}` : ''} times`,
                  expiresIn(inv.expires_at),
                  `starts with ${inv.token_prefix}`,
                ].join(', ')}
              </div>
            </div>
            {inv.status === 'active' && (
              <div class="row-actions">
                <ConfirmButton
                  label="Remove access"
                  ask="Their link stops working."
                  disabled={busy}
                  onConfirm={() => void kick(inv)}
                />
              </div>
            )}
          </div>
        ))}
      </section>

      <WatchLink project={project} onNotify={onNotify} />
    </div>
  );
}
