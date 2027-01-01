import { useEffect, useState } from 'preact/hooks';
import { api } from '../api';
import { expiresIn } from '../guest';
import type { Invite, OverviewProjectSummary, Person } from '../types';
import { formatTimeAgo } from '../utils';
import { signInError } from './Gate';
import { ScopeFields, usualScopes } from './SharePanel';
import { EmailSettings } from './EmailSettings';
import { ConfirmButton } from './ui';

interface PeoplePanelProps {
  projects: OverviewProjectSummary[];
  project: string;
  /** Changes whenever the Hub reports a change of people or invites. */
  tick: number;
  onInvite: (project: string) => void;
  onNotify: (msg: string, kind?: 'ok' | 'error' | 'info') => void;
}

/** Everyone who can get into this Hub, and what they may do in each project. */
export function PeoplePanel({ projects, project, tick, onInvite, onNotify }: PeoplePanelProps) {
  const [people, setPeople] = useState<Person[] | null>(null);
  const [invites, setInvites] = useState<Invite[]>([]);
  const [editing, setEditing] = useState<Person | null>(null);
  const [target, setTarget] = useState(project);
  const [busy, setBusy] = useState(false);

  const fail = (err: unknown) => onNotify(signInError(err), 'error');
  const load = () =>
    api.listPeople().then((r) => {
      setPeople(r.people);
      setInvites(r.invites.filter((i) => i.status === 'active'));
    }, fail);
  useEffect(() => void load(), [tick]);

  async function act(run: () => Promise<void>) {
    setBusy(true);
    try {
      await run();
      await load();
    } catch (err) {
      fail(err);
    } finally {
      setBusy(false);
    }
  }

  const others = editing ? projects.filter((x) => !editing.projects.some((y) => y.slug === x.slug)) : [];
  const nameOf = (slug: string) => projects.find((p) => p.slug === slug)?.name || slug;
  const describe = (p: Person) =>
    [
      p.role === 'owner'
        ? 'Owns this Skein'
        : p.role === 'backup'
          ? 'For emergencies, with the backup password'
          : p.projects.map((x) => nameOf(x.slug)).join(', ') || 'No project',
      p.last_seen_at ? `last seen ${formatTimeAgo(p.last_seen_at)}` : 'not signed in yet',
    ].join(', ');

  return (
    <>
      <section class="card">
        <div class="card-header">
          <div>
            <h2 class="card-title">People</h2>
            <p class="card-subtitle">You invite people to one project at a time. They see nothing else.</p>
          </div>
          <div class="pill-row">
            <select
              class="select"
              style="max-width:190px"
              aria-label="Project to invite someone to"
              value={target}
              onChange={(e) => setTarget((e.target as HTMLSelectElement).value)}
            >
              {projects.map((p) => (
                <option key={p.slug} value={p.slug}>
                  {p.name}
                </option>
              ))}
            </select>
            <button type="button" class="btn btn-primary" onClick={() => onInvite(target)}>
              Invite
            </button>
          </div>
        </div>
        <ul class="rows">
          {people?.map((p) => (
            <li key={p.id}>
              <div class="row">
                <div class="row-main">
                  <span>{p.name}</span>
                  <small>{describe(p)}</small>
                </div>
                {p.role === 'member' && (
                  <div class="row-actions">
                    {editing?.id !== p.id && (
                      <button type="button" class="btn btn-sm" onClick={() => setEditing(p)}>
                        Change
                      </button>
                    )}
                    <ConfirmButton
                      label="Remove"
                      ask={`${p.name} is signed out at once. Their invite link and computers stop working, too. Any other open invite links you shared still let people in until you withdraw them.`}
                      disabled={busy}
                      onConfirm={() => void act(() => api.removePerson(p.id))}
                    />
                  </div>
                )}
              </div>
              {editing?.id === p.id && (
                <div class="stack inset">
                  {editing.projects.map((x) => (
                    <ScopeFields
                      key={x.slug}
                      legend={`In ${nameOf(x.slug)}, ${p.name} can`}
                      scopes={x.scopes}
                      onChange={(scopes) =>
                        setEditing({
                          ...editing,
                          projects: editing.projects.map((y) => (y.slug === x.slug ? { ...y, scopes } : y)),
                        })
                      }
                      onRemove={() =>
                        setEditing({ ...editing, projects: editing.projects.filter((y) => y.slug !== x.slug) })
                      }
                    />
                  ))}
                  {!editing.projects.length && <p class="quiet">{p.name} will not see any project.</p>}
                  {others.length > 0 && (
                    <select
                      class="select"
                      style="max-width:260px"
                      aria-label={`Another project for ${p.name}`}
                      value=""
                      onChange={(e) => {
                        const slug = (e.target as HTMLSelectElement).value;
                        if (slug) setEditing({ ...editing, projects: [...editing.projects, { slug, scopes: usualScopes() }] });
                      }}
                    >
                      <option value="">Add another project…</option>
                      {others.map((x) => (
                        <option key={x.slug} value={x.slug}>
                          {x.name}
                        </option>
                      ))}
                    </select>
                  )}
                  <div class="pill-row form-end">
                    <button type="button" class="btn" onClick={() => setEditing(null)}>
                      Cancel
                    </button>
                    <button
                      type="button"
                      class="btn btn-primary"
                      disabled={busy}
                      onClick={() =>
                        void act(async () => {
                          await api.updatePerson(p.id, editing.projects);
                          setEditing(null);
                          onNotify('Saved', 'ok');
                        })
                      }
                    >
                      Save
                    </button>
                  </div>
                </div>
              )}
            </li>
          ))}
        </ul>
      </section>

      {invites.length > 0 && (
        <section class="card">
          <h2 class="card-title">Open invites</h2>
          <ul class="rows">
            {invites.map((i) => (
              <li key={i.id} class="row">
                <div class="row-main">
                  <span>{i.label}</span>
                  <small>
                    {nameOf(i.project)}, {expiresIn(i.expires_at)}
                  </small>
                </div>
                <div class="row-actions">
                  <ConfirmButton
                    label="Withdraw"
                    ask="The link stops working."
                    disabled={busy}
                    onConfirm={() => void act(async () => void (await api.revokeInvite(i.project, i.id)))}
                  />
                </div>
              </li>
            ))}
          </ul>
        </section>
      )}
      <EmailSettings onNotify={onNotify} />
    </>
  );
}
