import { useMemo, useState } from 'preact/hooks';
import { api } from '../api';
import { isHost } from '../guest';
import type { ProjectSkill, SkillBundle, SkillRevision } from '../types';
import {
  AGENT_CATALOG,
  computeLineDiff,
  copyText,
  formatTimeAgo,
  renderMarkdownSafe,
  runtimeMeta,
} from '../utils';
import { ConfirmButton, Dialog, DialogHeader } from './ui';

interface SkillsStudioPageProps {
  project: string;
  skills: ProjectSkill[];
  onRefreshSkills: () => Promise<void>;
  onNotify: (msg: string, kind?: 'ok' | 'error' | 'info') => void;
}

export function SkillsStudioPage({
  project,
  skills,
  onRefreshSkills,
  onNotify,
}: SkillsStudioPageProps) {
  const [statusFilter, setStatusFilter] = useState<'all' | 'active' | 'proposed' | 'pinned'>('all');
  const [agentFilter, setAgentFilter] = useState<string>('all');
  const [busyAction, setBusyAction] = useState(false);

  // AGENTS.md Compiled Preview Modal
  const [bundlePreview, setBundlePreview] = useState<SkillBundle | null>(null);
  const [bundleFileTab, setBundleFileTab] = useState<string>('AGENTS.md');

  // Revision History & Diff Modal
  const [historySkill, setHistorySkill] = useState<ProjectSkill | null>(null);
  const [revisions, setRevisions] = useState<SkillRevision[]>([]);
  const [selectedRev, setSelectedRev] = useState<SkillRevision | null>(null);
  const [loadingRev, setLoadingRev] = useState(false);

  // Create / Edit Skill Modal
  const [editingSkill, setEditingSkill] = useState<ProjectSkill | 'new' | null>(null);
  const [formTitle, setFormTitle] = useState('');
  const [formSlug, setFormSlug] = useState('');
  const [formDesc, setFormDesc] = useState('');
  const [formTrigger, setFormTrigger] = useState('on_demand');
  const [formTargets, setFormTargets] = useState<string[]>(['*']);
  const [formGlobs, setFormGlobs] = useState('');
  const [formBody, setFormBody] = useState('');
  const [formReason, setFormReason] = useState('');
  const [savingSkill, setSavingSkill] = useState(false);

  const filteredSkills = useMemo(() => {
    return skills.filter((sk) => {
      if (statusFilter === 'active' && sk.status !== 'active') return false;
      if (statusFilter === 'proposed' && sk.status !== 'proposed') return false;
      if (statusFilter === 'pinned' && !sk.pinned) return false;
      if (agentFilter !== 'all') {
        const targets = sk.target_agents || ['*'];
        if (!targets.includes('*') && !targets.includes(agentFilter)) return false;
      }
      return true;
    });
  }, [skills, statusFilter, agentFilter]);

  const proposedCount = skills.filter((s) => s.status === 'proposed').length;

  function openNewSkill() {
    setEditingSkill('new');
    setFormTitle('');
    setFormSlug('');
    setFormDesc('');
    setFormTrigger('on_demand');
    setFormTargets(['*']);
    setFormGlobs('');
    setFormBody('# Skill Instructions\n\n- ');
    setFormReason('Created from Skills Studio');
  }

  function openEditSkill(sk: ProjectSkill) {
    setEditingSkill(sk);
    setFormTitle(sk.title);
    setFormSlug(sk.slug);
    setFormDesc(sk.description);
    setFormTrigger(sk.trigger_mode || 'on_demand');
    setFormTargets(sk.target_agents?.length ? sk.target_agents : ['*']);
    setFormGlobs((sk.file_globs || []).join(', '));
    setFormBody(sk.body_md);
    setFormReason('');
  }

  async function saveSkillForm(e: Event) {
    e.preventDefault();
    if (!formTitle.trim() || !formBody.trim()) return;
    setSavingSkill(true);
    try {
      const globs = formGlobs
        .split(',')
        .map((s) => s.trim())
        .filter(Boolean);
      const targets = formTargets.length > 0 ? formTargets : ['*'];

      if (editingSkill === 'new') {
        await api.createSkill(project, {
          slug: formSlug.trim() || undefined,
          title: formTitle.trim(),
          description: formDesc.trim() || formTitle.trim(),
          target_agents: targets,
          trigger_mode: formTrigger,
          file_globs: globs,
          body_md: formBody,
          source: 'user_edited',
          author: 'user',
          change_reason: formReason.trim() || 'Created in Skills Studio',
        });
        onNotify(`Added ${formTitle.trim()}`, 'ok');
      } else if (editingSkill) {
        await api.patchSkill(project, editingSkill.id, {
          title: formTitle.trim(),
          description: formDesc.trim(),
          target_agents: targets,
          trigger_mode: formTrigger,
          file_globs: globs,
          body_md: formBody,
          change_reason: formReason.trim() || 'Edited in Skills Studio',
          author: 'user',
        });
        onNotify(`Saved ${formTitle.trim()}`, 'ok');
      }
      setEditingSkill(null);
      await onRefreshSkills();
    } catch (err) {
      onNotify(err instanceof Error ? err.message : 'Could not save the skill', 'error');
    } finally {
      setSavingSkill(false);
    }
  }

  async function handleBootstrap() {
    setBusyAction(true);
    try {
      const res = await api.bootstrapSkills(project, { force: false });
      await onRefreshSkills();
      onNotify(res.created_count ? `Added ${res.created_count} starter skills` : 'You already have all starter skills', 'ok');
    } catch (err) {
      onNotify(err instanceof Error ? err.message : 'Could not add the starter skills', 'error');
    } finally {
      setBusyAction(false);
    }
  }

  async function handleEvolve() {
    setBusyAction(true);
    try {
      const res = await api.evolveSkills(project, 'Manual evolve from Skills Studio');
      await onRefreshSkills();
      onNotify(
        res.note || `Skill evolution complete (${res.evolved?.length ?? 0} updated, mode=${res.mode})`,
        'ok'
      );
    } catch (err) {
      onNotify(err instanceof Error ? err.message : 'Could not update the skills', 'error');
    } finally {
      setBusyAction(false);
    }
  }

  async function handlePreviewBundle() {
    setBusyAction(true);
    try {
      const bundle = await api.getSkillBundle(project, 'all');
      setBundlePreview(bundle);
      setBundleFileTab('AGENTS.md');
    } catch (err) {
      onNotify(err instanceof Error ? err.message : 'Could not show what agents get', 'error');
    } finally {
      setBusyAction(false);
    }
  }

  async function handleTogglePin(sk: ProjectSkill) {
    try {
      await api.patchSkill(project, sk.id, {
        pinned: !sk.pinned,
        change_reason: !sk.pinned ? 'Pinned against auto-evolution' : 'Unpinned',
        author: 'user',
      });
      await onRefreshSkills();
      onNotify(
        `"${sk.title}" ${!sk.pinned ? 'pinned (locked against auto-edits)' : 'unpinned'}`,
        'ok'
      );
    } catch (err) {
      onNotify(err instanceof Error ? err.message : 'Could not change the pin', 'error');
    }
  }

  async function handleApproveProposed(sk: ProjectSkill) {
    try {
      await api.patchSkill(project, sk.id, {
        status: 'active',
        change_reason: 'Approved from Skills Studio',
        author: 'user',
      });
      await onRefreshSkills();
      onNotify(`Approved ${sk.title}`, 'ok');
    } catch (err) {
      onNotify(err instanceof Error ? err.message : 'Could not approve it', 'error');
    }
  }

  async function handleDeleteSkill(sk: ProjectSkill) {
    try {
      await api.deleteSkill(project, sk.id);
      await onRefreshSkills();
      onNotify(`Deleted ${sk.title}`, 'ok');
    } catch (err) {
      onNotify(err instanceof Error ? err.message : 'Could not delete it', 'error');
    }
  }

  async function openHistory(sk: ProjectSkill) {
    setHistorySkill(sk);
    setLoadingRev(true);
    try {
      const res = await api.listSkillRevisions(project, sk.id);
      const list = res.revisions || [];
      setRevisions(list);
      setSelectedRev(list[0] || null);
    } catch (err) {
      onNotify(err instanceof Error ? err.message : 'Could not load the versions', 'error');
      setRevisions([]);
      setSelectedRev(null);
    } finally {
      setLoadingRev(false);
    }
  }

  async function handleRevert(sk: ProjectSkill, version: number) {
    try {
      await api.revertSkill(project, sk.id, version, 'user');
      await onRefreshSkills();
      setHistorySkill(null);
      onNotify(`Brought back version ${version} of ${sk.title}`, 'ok');
    } catch (err) {
      onNotify(err instanceof Error ? err.message : 'Could not bring it back', 'error');
    }
  }

  function toggleFormTarget(rt: string) {
    if (rt === '*') {
      setFormTargets(['*']);
      return;
    }
    setFormTargets((prev) => {
      const withoutStar = prev.filter((x) => x !== '*');
      const next = withoutStar.includes(rt)
        ? withoutStar.filter((x) => x !== rt)
        : [...withoutStar, rt];
      return next.length === 0 ? ['*'] : next;
    });
  }

  const diffLines = useMemo(() => {
    if (!historySkill || !selectedRev) return [];
    return computeLineDiff(selectedRev.body_md || '', historySkill.body_md || '');
  }, [historySkill, selectedRev]);

  return (
    <div class="page-wrap">
      <div class="page-header">
        <p class="page-subtitle">Instructions the agents here follow.</p>
        <div class="pill-row">
          <button type="button" class="btn btn-ghost" onClick={() => void handlePreviewBundle()} disabled={busyAction}>
            See what agents get
          </button>
          {isHost() && (
            <>
              <button type="button" class="btn btn-ghost" onClick={() => void handleBootstrap()} disabled={busyAction}>
                Add starter skills
              </button>
              <button type="button" class="btn btn-ghost" onClick={() => void handleEvolve()} disabled={busyAction}>
                Learn from recent work
              </button>
              <button type="button" class="btn btn-primary" onClick={openNewSkill}>
                New skill
              </button>
            </>
          )}
        </div>
      </div>

      {/* Filter Bar */}
      <div style="display:flex;justify-content:space-between;align-items:center;gap:10px;flex-wrap:wrap">
        <div class="pill-row">
          {(
            [
              ['all', `All (${skills.length})`],
              ['active', `Active (${skills.filter((s) => s.status === 'active').length})`],
              ['proposed', `Waiting for approval (${proposedCount})`],
              ['pinned', `Pinned (${skills.filter((s) => s.pinned).length})`],
            ] as const
          ).map(([id, label]) => (
            <button
              key={id}
              type="button"
              class={`filter-pill ${statusFilter === id ? 'active' : ''}`}
              onClick={() => setStatusFilter(id)}
            >
              {label}
            </button>
          ))}
        </div>

        <select
          class="select"
          aria-label="Show skills for"
          value={agentFilter}
          onChange={(e) => setAgentFilter((e.target as HTMLSelectElement).value)}
        >
          <option value="all">For any agent</option>
          {AGENT_CATALOG.map((a) => (
            <option key={a.id} value={a.id}>
              For {a.short}
            </option>
          ))}
        </select>
      </div>

      {/* Skills Grid */}
      {filteredSkills.length === 0 ? (
        <div class="empty-state">No skills here. Add the starter skills, or write your own.</div>
      ) : (
        <ul class="rows">
          {filteredSkills.map((sk) => (
            <li class="row skill" key={sk.id}>
              <div class="row-main">
                <span>
                  <strong>{sk.title}</strong> {sk.pinned && <span class="badge">Pinned</span>}{' '}
                  {sk.status === 'proposed' && <span class="badge badge-amber">Waiting for approval</span>}
                </span>
                <p class="card-subtitle">{sk.description}</p>
                <small>
                  {{
                    always_on: 'Always on',
                    on_demand: 'Used when relevant',
                    file_glob: `Used for ${(sk.file_globs || []).join(', ') || 'some files'}`,
                  }[sk.trigger_mode as 'always_on'] || sk.trigger_mode}
                  , for{' '}
                  {(sk.target_agents || ['*'])
                    .map((t) => (t === '*' ? 'every agent' : runtimeMeta(t).short))
                    .join(', ')}
                  . Version {sk.version}, {formatTimeAgo(sk.updated_at)}
                </small>
                <details>
                  <summary>Read it</summary>
                  <div class="card-subtle md-view" dangerouslySetInnerHTML={{ __html: renderMarkdownSafe(sk.body_md) }} />
                </details>
              </div>
              <div class="row-actions">
                {sk.status === 'proposed' && isHost() && (
                  <button type="button" class="btn btn-sm btn-primary" onClick={() => void handleApproveProposed(sk)}>
                    Approve
                  </button>
                )}
                <button type="button" class="btn btn-sm btn-ghost" onClick={() => void openHistory(sk)}>
                  Versions
                </button>
                {isHost() && (
                  <>
                    <button type="button" class="btn btn-sm btn-ghost" onClick={() => void handleTogglePin(sk)}>
                      {sk.pinned ? 'Unpin' : 'Pin'}
                    </button>
                    <button type="button" class="btn btn-sm btn-ghost" onClick={() => openEditSkill(sk)}>
                      Edit
                    </button>
                    <ConfirmButton label="Delete" ask="Delete for good?" onConfirm={() => void handleDeleteSkill(sk)} />
                  </>
                )}
              </div>
            </li>
          ))}
        </ul>
      )}

      {/* Compiled AGENTS.md & Native Files Preview Modal */}
      {bundlePreview && (
        <Dialog label="What agents get" wide onClose={() => setBundlePreview(null)}>
            <DialogHeader
              title="What agents get"
              subtitle={`${bundlePreview.skill_count} skills, written into the files each tool reads. Skein only changes its own section and never your text.`}
              onClose={() => setBundlePreview(null)}
            />

            <div class="pill-row" style="margin-bottom:12px">
              <button
                type="button"
                class={`filter-pill ${bundleFileTab === 'AGENTS.md' ? 'active' : ''}`}
                onClick={() => setBundleFileTab('AGENTS.md')}
              >
                AGENTS.md
              </button>
              {(bundlePreview.files || []).map((f) => (
                <button
                  key={f.path}
                  type="button"
                  class={`filter-pill ${bundleFileTab === f.path ? 'active' : ''}`}
                  onClick={() => setBundleFileTab(f.path)}
                >
                  {f.path}
                </button>
              ))}
            </div>

            {(() => {
              const content =
                bundleFileTab === 'AGENTS.md'
                  ? bundlePreview.agents_md_block
                  : bundlePreview.files?.find((f) => f.path === bundleFileTab)?.content || '';
              return (
                <>
                  <pre class="prompt-box" style="max-height:56vh">
                    {content}
                  </pre>
                  <div style="display:flex;justify-content:space-between;align-items:center;margin-top:12px">
                    <span class="mono" style="font-size:11.5px;color:var(--text-dim)">
                      skein skills sync --project {project}
                    </span>
                    <button
                      type="button"
                      class="btn btn-sm btn-primary"
                      onClick={async () => {
                        await copyText(content);
                        onNotify(`Copied ${bundleFileTab}`, 'ok');
                      }}
                    >
                      Copy
                    </button>
                  </div>
                </>
              );
            })()}
        </Dialog>
      )}

      {/* Version History, Diff & 1-Click Revert Modal */}
      {historySkill && (
        <Dialog label={`Versions of ${historySkill.title}`} wide onClose={() => setHistorySkill(null)}>
            <DialogHeader
              title={historySkill.title}
              subtitle={`Compare an older version with the current one, version ${historySkill.version}.`}
              onClose={() => setHistorySkill(null)}
            />

            {loadingRev ? (
              <div class="empty-state">Loading…</div>
            ) : revisions.length === 0 ? (
              <div class="empty-state">There are no older versions.</div>
            ) : (
              <div style="display:flex;flex-direction:column;gap:12px">
                <div class="pill-row">
                  {revisions.map((r) => (
                    <button
                      key={r.id}
                      type="button"
                      class={`filter-pill ${selectedRev?.id === r.id ? 'active' : ''}`}
                      onClick={() => setSelectedRev(r)}
                    >
                      Version {r.version}, {formatTimeAgo(r.created_at)}
                    </button>
                  ))}
                </div>

                {selectedRev && (
                  <>
                    <div class="card-subtle" style="display:flex;justify-content:space-between;align-items:center;gap:8px;flex-wrap:wrap">
                      <div style="font-size:12.5px">
                        <strong>What changed since version {selectedRev.version}</strong>
                        {selectedRev.change_reason && (
                          <div style="color:var(--text-muted);font-size:12px">
                            {selectedRev.change_reason}
                          </div>
                        )}
                      </div>
                      <button
                        type="button"
                        class="btn btn-sm btn-primary"
                        hidden={!isHost()}
                        disabled={selectedRev.version === historySkill.version}
                        onClick={() => void handleRevert(historySkill, selectedRev.version)}
                      >
                        Bring back version {selectedRev.version}
                      </button>
                    </div>

                    <div class="diff-box">
                      {diffLines.map((line, i) => (
                        <div key={i} class={`diff-line diff-${line.kind}`}>
                          {line.kind === 'add' ? '+ ' : line.kind === 'del' ? '- ' : '  '}
                          {line.text}
                        </div>
                      ))}
                    </div>
                  </>
                )}
              </div>
            )}
        </Dialog>
      )}

      {/* Create / Edit Skill Modal */}
      {editingSkill && (
        <Dialog label="Skill" onClose={() => setEditingSkill(null)}>
            <DialogHeader
              title={editingSkill === 'new' ? 'New skill' : editingSkill.title}
              onClose={() => setEditingSkill(null)}
            />

            <form onSubmit={saveSkillForm} style="display:flex;flex-direction:column;gap:12px">
              <div class="form-grid">
                <div class="field">
                  <label>Title</label>
                  <input
                    class="input"
                    required
                    placeholder="Database changes"
                    value={formTitle}
                    onInput={(e) => setFormTitle((e.target as HTMLInputElement).value)}
                  />
                </div>
                <div class="field">
                  <label>Short name (optional)</label>
                  <input
                    class="input mono"
                    placeholder="database-changes"
                    disabled={editingSkill !== 'new'}
                    value={formSlug}
                    onInput={(e) => setFormSlug((e.target as HTMLInputElement).value)}
                  />
                </div>
              </div>

              <div class="field">
                <label>When should agents use it?</label>
                <input
                  class="input"
                  required
                  placeholder="Before changing a table"
                  value={formDesc}
                  onInput={(e) => setFormDesc((e.target as HTMLInputElement).value)}
                />
              </div>

              <div class="form-grid">
                <div class="field">
                  <label>Use it</label>
                  <select
                    class="select"
                    value={formTrigger}
                    onChange={(e) => setFormTrigger((e.target as HTMLSelectElement).value)}
                  >
                    <option value="always_on">Always</option>
                    <option value="on_demand">When it is relevant</option>
                    <option value="file_glob">For certain files</option>
                  </select>
                </div>
                <div class="field">
                  <label>Files, separated by commas</label>
                  <input
                    class="input mono"
                    placeholder="crates/**/*.rs, web/src/**/*.tsx"
                    value={formGlobs}
                    onInput={(e) => setFormGlobs((e.target as HTMLInputElement).value)}
                  />
                </div>
              </div>

              <div class="field">
                <label>For</label>
                <div class="pill-row">
                  <button
                    type="button"
                    class={`filter-pill ${formTargets.includes('*') ? 'active' : ''}`}
                    onClick={() => toggleFormTarget('*')}
                  >
                    Every agent
                  </button>
                  {AGENT_CATALOG.map((a) => (
                    <button
                      key={a.id}
                      type="button"
                      class={`filter-pill ${formTargets.includes(a.id) ? 'active' : ''}`}
                      onClick={() => toggleFormTarget(a.id)}
                    >
                      {a.short}
                    </button>
                  ))}
                </div>
              </div>

              <div class="field">
                <label>Instructions (Markdown, best under 4,000 characters)</label>
                <textarea
                  class="textarea mono"
                  style="min-height:170px;font-size:12.5px"
                  required
                  value={formBody}
                  onInput={(e) => setFormBody((e.target as HTMLTextAreaElement).value)}
                />
              </div>

              <div class="field">
                <label>Why this change? (optional)</label>
                <input
                  class="input"
                  placeholder="Shown in the list of versions"
                  value={formReason}
                  onInput={(e) => setFormReason((e.target as HTMLInputElement).value)}
                />
              </div>

              <div style="display:flex;justify-content:flex-end;gap:8px">
                <button type="button" class="btn" onClick={() => setEditingSkill(null)}>
                  Cancel
                </button>
                <button type="submit" class="btn btn-primary" disabled={savingSkill}>
                  {savingSkill ? 'Saving…' : 'Save skill'}
                </button>
              </div>
            </form>
        </Dialog>
      )}
    </div>
  );
}
