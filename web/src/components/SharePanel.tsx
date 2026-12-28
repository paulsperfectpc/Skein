import { useEffect, useState } from 'preact/hooks';
import { api } from '../api';
import { expiresIn } from '../guest';
import type { CreatedInvite, Invite, InviteScopes, ProjectEncryption, WireTier } from '../types';
import { copyText, formatTimeAgo } from '../utils';
import { ConfirmButton } from './ui';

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

const EXPIRY = [
  { label: '1 hour', secs: 3600 },
  { label: '24 hours', secs: 86400 },
  { label: '7 days', secs: 604800 },
  { label: '30 days', secs: 2592000 },
  { label: 'Never', secs: 0 },
];

const ADDRESS_STORAGE = 'skein_public_url';
const isPrivateHost = (url: string) =>
  /^https?:\/\/(localhost|127\.|\[::1\]|10\.|192\.168\.|172\.(1[6-9]|2\d|3[01])\.)/i.test(url);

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
  const [address, setAddress] = useState(() => {
    try {
      return localStorage.getItem(ADDRESS_STORAGE) || '';
    } catch {
      return '';
    }
  });
  const [label, setLabel] = useState('');
  const [expiry, setExpiry] = useState(86400);
  const [maxUses, setMaxUses] = useState(0);
  const [tier, setTier] = useState<WireTier>('T1');
  const [scopes, setScopes] = useState(
    () => Object.fromEntries(SCOPES.map((s) => [s.id, s.on])) as unknown as InviteScopes
  );
  const [created, setCreated] = useState<CreatedInvite | null>(null);
  const [invites, setInvites] = useState<Invite[]>([]);
  const [encryption, setEncryption] = useState<ProjectEncryption | null>(null);
  const [busy, setBusy] = useState(false);

  const fail = (err: unknown) =>
    onNotify(err instanceof Error ? err.message : 'Something went wrong', 'error');

  useEffect(() => {
    api.listInvites(project).then((r) => setInvites(r.invites), fail);
  }, [project, inviteTick]);

  useEffect(() => {
    setCreated(null);
    api.getEncryption(project).then(setEncryption, fail);
  }, [project]);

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
      const made = await api.createInvite(project, {
        label: label.trim(),
        expires_in_secs: expiry,
        max_uses: maxUses,
        wire_tier: tier,
        scopes,
      });
      setCreated(made);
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

  // The Hub builds links from the address it sees, which a friend may not be able to reach.
  const base = address.trim().replace(/\/+$/, '');
  const publicText = (text: string) =>
    created && base ? text.split(new URL(created.join_url).origin).join(base) : text;
  const link = created ? publicText(created.join_url) : '';

  async function copy(text: string, what: string) {
    const ok = await copyText(text);
    onNotify(ok ? `Copied ${what}` : 'Copying is blocked here. Select the text instead.', ok ? 'ok' : 'info');
  }

  return (
    <div style="display:flex;flex-direction:column;gap:16px">
      {securityMode === 'open' && (
        <div class="warning-banner">
          <strong>Your Hub is in open mode.</strong> Guest keys limit a friend who uses them, but
          anyone who can reach this address without a key has full access. Before you share it
          outside your own network, start the Hub with <code class="mono">--strict</code> or follow{' '}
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
          <div class="field">
            <label for="share-address">Address of this Hub from outside (optional)</label>
            <input
              id="share-address"
              class="input mono"
              type="url"
              pattern="https?://.+"
              placeholder="https://skein.example.com"
              value={address}
              onInput={(e) => {
                const v = (e.target as HTMLInputElement).value;
                setAddress(v);
                try {
                  localStorage.setItem(ADDRESS_STORAGE, v);
                } catch {
                  // Ignore storage quota errors
                }
              }}
            />
          </div>
        </div>
        <ScopeFields legend="They can" scopes={scopes} onChange={setScopes} />
        <button type="submit" class="btn btn-primary" disabled={busy} style="align-self:flex-start">
          Create link
        </button>
      </form>

      {created && (
        <section class="card" aria-live="polite">
          <h2 class="card-title">The link for {created.invite.label} is ready</h2>
          <p class="card-subtitle">Copy it now. It is not stored, so it cannot be shown again.</p>
          <pre class="prompt-box">{link}</pre>
          {isPrivateHost(link) && (
            <div class="warning-banner" style="margin:10px 0">
              This link only works on your own network. Fill in the public address above to share it
              further.
            </div>
          )}
          <div class="pill-row" style="margin-top:10px">
            <button type="button" class="btn btn-primary" onClick={() => void copy(link, 'the link')}>
              Copy link
            </button>
            <button
              type="button"
              class="btn"
              onClick={() => void copy(publicText(created.friend_prompt), 'the prompt')}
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

      <section class="card">
        <h2 class="card-title">Encryption</h2>
        <label class="switch-row">
          <input
            type="checkbox"
            disabled={busy || !encryption}
            checked={encryption?.enabled || false}
            onChange={(e) => {
              const enabled = (e.target as HTMLInputElement).checked;
              void act(async () => {
                setEncryption(await api.setEncryption(project, enabled));
                onNotify(enabled ? 'New data is now encrypted' : 'New data is no longer encrypted', 'ok');
              });
            }}
          />
          Encrypt messages and files on the Hub's disk
        </label>
        <p class="card-subtitle">
          Covers new messages, prompts, session summaries and shared files. Tasks, plans, skills, file
          names and memory titles stay readable on disk so that search keeps working. Removing a guest
          never affects your own access.
          {encryption?.enabled && (
            <>
              {' '}
              Key fingerprint: <span class="mono">{encryption.key_fingerprint}</span>
            </>
          )}
        </p>
      </section>
    </div>
  );
}
