import { useMemo, useState } from 'preact/hooks';
import { api } from '../api';
import { guest } from '../guest';
import type { ProjectAgent, ProjectSkill, SkillBundle, SkillRevision } from '../types';
import {
  AGENT_CATALOG,
  computeLineDiff,
  copyText,
  formatTimeAgo,
  renderMarkdownSafe,
  runtimeMeta,
} from '../utils';

interface SkillsStudioPageProps {
  project: string;
  projectAgents: ProjectAgent[];
  skills: ProjectSkill[];
  onRefreshSkills: () => Promise<void>;
  onOpenConnect: () => void;
  onNotify: (msg: string, kind?: 'ok' | 'error' | 'info') => void;
}

export function SkillsStudioPage({
  project,
  projectAgents,
  skills,
  onRefreshSkills,
  onOpenConnect,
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
        onNotify(`Created skill "${formTitle.trim()}"`, 'ok');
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
        onNotify(`Saved skill "${formTitle.trim()}"`, 'ok');
      }
      setEditingSkill(null);
      await onRefreshSkills();
    } catch (err) {
      onNotify(err instanceof Error ? err.message : 'Could not save skill', 'error');
    } finally {
      setSavingSkill(false);
    }
  }

  async function handleBootstrap() {
    setBusyAction(true);
    try {
      const res = await api.bootstrapSkills(project, { force: false });
      await onRefreshSkills();
      onNotify(`Bootstrapped ${res.created_count} starter skill(s) for active agents`, 'ok');
    } catch (err) {
      onNotify(err instanceof Error ? err.message : 'Bootstrap failed', 'error');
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
      onNotify(err instanceof Error ? err.message : 'Evolution failed', 'error');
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
      onNotify(err instanceof Error ? err.message : 'Failed to compile AGENTS.md preview', 'error');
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
      onNotify(err instanceof Error ? err.message : 'Pin toggle failed', 'error');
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
      onNotify(`Approved "${sk.title}" → active`, 'ok');
    } catch (err) {
      onNotify(err instanceof Error ? err.message : 'Approve failed', 'error');
    }
  }

  async function handleDeleteSkill(sk: ProjectSkill) {
    try {
      await api.deleteSkill(project, sk.id);
      await onRefreshSkills();
      onNotify(`Deleted skill "${sk.title}"`, 'ok');
    } catch (err) {
      onNotify(err instanceof Error ? err.message : 'Delete failed', 'error');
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
      onNotify(err instanceof Error ? err.message : 'Could not load revisions', 'error');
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
      onNotify(`Reverted "${sk.title}" back to v${version}`, 'ok');
    } catch (err) {
      onNotify(err instanceof Error ? err.message : 'Revert failed', 'error');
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
      {/* Header */}
      <div class="page-header">
        <div>
          <h1 class="page-title">
            ⚡ Skills &amp; Agents Studio
            <span class="badge">{skills.length} skills</span>
            {proposedCount > 0 && (
              <span class="badge badge-amber">{proposedCount} awaiting approval</span>
            )}
          </h1>
          <p class="page-subtitle">
            Canonical skills compiled safely into <code class="mono">AGENTS.md</code> managed fences
            + native <code class="mono">.agents/</code>, <code class="mono">.claude/</code> &amp;{' '}
            <code class="mono">.gemini/</code> playbooks.
          </p>
        </div>

        <div style="display:flex;gap:8px;flex-wrap:wrap">
          <button
            type="button"
            class="btn"
            onClick={() => void handlePreviewBundle()}
            disabled={busyAction}
          >
            👁 Preview AGENTS.md
          </button>
          <button
            type="button"
            class="btn"
            hidden={!!guest()}
            onClick={() => void handleBootstrap()}
            disabled={busyAction}
          >
            Bootstrap Starter Pack
          </button>
          <button
            type="button"
            class="btn"
            hidden={!!guest()}
            onClick={() => void handleEvolve()}
            disabled={busyAction}
          >
            ✦ Evolve Now
          </button>
          <button type="button" class="btn btn-primary" hidden={!!guest()} onClick={openNewSkill}>
            + New Skill
          </button>
        </div>
      </div>

      {/* Active Project Agents Roster Bar */}
      <section class="card">
        <div class="card-header" style="margin-bottom:8px">
          <div>
            <h2 class="card-title">Active Project Agents ({projectAgents.filter((a) => a.enabled).length})</h2>
            <p class="card-subtitle">
              Swap or add agents anytime — every skill, task, memory &amp; git snapshot carries over
              100%.
            </p>
          </div>
          <button type="button" class="btn btn-sm btn-accent" hidden={!!guest()} onClick={onOpenConnect}>
            + Connect / Swap Agent
          </button>
        </div>

        <div class="pill-row">
          {projectAgents.length === 0 ? (
            <span style="font-size:12.5px;color:var(--text-muted)">
              No specific agents registered yet — click <strong>+ Connect / Swap Agent</strong> to
              pick your team.
            </span>
          ) : (
            projectAgents.map((ag) => {
              const meta = runtimeMeta(ag.runtime);
              return (
                <span class="badge" key={ag.runtime} style="padding:4px 10px;font-size:12px">
                  <span
                    class="dot"
                    style={{
                      background:
                        ag.presence_status === 'active'
                          ? 'var(--green)'
                          : ag.runner_online
                          ? 'var(--amber)'
                          : meta.color,
                      boxShadow: 'none',
                    }}
                  />
                  <strong>{ag.display_name || meta.label}</strong>
                  <span style="color:var(--text-dim)">{ag.preferred_tier}</span>
                </span>
              );
            })
          )}
        </div>
      </section>

      {/* Filter Bar */}
      <div style="display:flex;justify-content:space-between;align-items:center;gap:10px;flex-wrap:wrap">
        <div class="pill-row">
          {(
            [
              ['all', `All (${skills.length})`],
              ['active', `Active (${skills.filter((s) => s.status === 'active').length})`],
              ['proposed', `Proposed (${proposedCount})`],
              ['pinned', `📌 Pinned (${skills.filter((s) => s.pinned).length})`],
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
          value={agentFilter}
          onChange={(e) => setAgentFilter((e.target as HTMLSelectElement).value)}
        >
          <option value="all">Target: All Agents</option>
          {AGENT_CATALOG.map((a) => (
            <option key={a.id} value={a.id}>
              Target: {a.short}
            </option>
          ))}
        </select>
      </div>

      {/* Skills Grid */}
      {filteredSkills.length === 0 ? (
        <section class="card empty-state">
          No skills match this filter. Click <strong>Bootstrap Starter Pack</strong> or{' '}
          <strong>+ New Skill</strong> to get started.
        </section>
      ) : (
        <div class="grid-2">
          {filteredSkills.map((sk) => (
            <article class="card" key={sk.id} style="display:flex;flex-direction:column;gap:10px">
              <div class="card-header" style="margin-bottom:0">
                <div style="min-width:0">
                  <div style="display:flex;align-items:center;gap:6px;flex-wrap:wrap">
                    <h3 class="card-title">{sk.title}</h3>
                    <span class="badge badge-accent">v{sk.version}</span>
                    {sk.pinned && <span class="badge badge-amber">📌 Pinned</span>}
                    {sk.status === 'proposed' && (
                      <span class="badge badge-amber">Proposed</span>
                    )}
                  </div>
                  <div class="mono" style="font-size:11px;color:var(--text-dim);margin-top:2px">
                    {sk.slug} · {sk.trigger_mode} · {sk.source} · {formatTimeAgo(sk.updated_at)}
                  </div>
                </div>
              </div>

              <p style="margin:0;font-size:13px;color:var(--text-muted)">{sk.description}</p>

              <div class="pill-row">
                {(sk.target_agents || ['*']).map((t) => (
                  <span class="badge" key={t}>
                    {t === '*' ? 'Universal (*)' : runtimeMeta(t).short}
                  </span>
                ))}
                {(sk.file_globs || []).map((g) => (
                  <span class="badge badge-accent" key={g}>
                    {g}
                  </span>
                ))}
              </div>

              <div
                class="card-subtle md-view"
                style="max-height:170px;overflow-y:auto;font-size:12.5px"
                dangerouslySetInnerHTML={{ __html: renderMarkdownSafe(sk.body_md) }}
              />

              <div style="display:flex;justify-content:space-between;align-items:center;gap:6px;flex-wrap:wrap;margin-top:auto">
                <div style="display:flex;gap:6px;flex-wrap:wrap">
                  {sk.status === 'proposed' && !guest() && (
                    <button
                      type="button"
                      class="btn btn-sm btn-accent"
                      onClick={() => void handleApproveProposed(sk)}
                    >
                      ✓ Approve
                    </button>
                  )}
                  <button
                    type="button"
                    class="btn btn-sm"
                    hidden={!!guest()}
                    onClick={() => openEditSkill(sk)}
                  >
                    Edit
                  </button>
                  <button
                    type="button"
                    class="btn btn-sm"
                    onClick={() => void openHistory(sk)}
                  >
                    Diff / Revert
                  </button>
                  <button
                    type="button"
                    class="btn btn-sm"
                    hidden={!!guest()}
                    onClick={() => void handleTogglePin(sk)}
                  >
                    {sk.pinned ? 'Unpin' : '📌 Pin'}
                  </button>
                </div>

                <button
                  type="button"
                  class="btn btn-sm btn-danger"
                  hidden={!!guest()}
                  onClick={() => void handleDeleteSkill(sk)}
                >
                  Delete
                </button>
              </div>
            </article>
          ))}
        </div>
      )}

      {/* Compiled AGENTS.md & Native Files Preview Modal */}
      {bundlePreview && (
        <div class="modal-backdrop" onClick={() => setBundlePreview(null)}>
          <div class="modal" style="max-width:820px" onClick={(e) => e.stopPropagation()}>
            <div class="card-header">
              <div>
                <h3 class="card-title">
                  Compiled Universal Harness Preview
                  <span class="badge badge-green">{bundlePreview.skill_count} skills</span>
                </h3>
                <p class="card-subtitle">
                  Only content inside <code class="mono">&lt;!-- SKEIN:MANAGED:START/END --&gt;</code>{' '}
                  is synced — your custom notes are never overwritten.
                </p>
              </div>
              <button
                type="button"
                class="icon-btn"
                onClick={() => setBundlePreview(null)}
              >
                ✕
              </button>
            </div>

            <div class="pill-row" style="margin-bottom:12px">
              <button
                type="button"
                class={`filter-pill ${bundleFileTab === 'AGENTS.md' ? 'active' : ''}`}
                onClick={() => setBundleFileTab('AGENTS.md')}
              >
                AGENTS.md (Managed Fence)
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
                      Run locally: skein skills sync --project {project}
                    </span>
                    <button
                      type="button"
                      class="btn btn-sm btn-primary"
                      onClick={async () => {
                        await copyText(content);
                        onNotify(`Copied ${bundleFileTab}`, 'ok');
                      }}
                    >
                      Copy Content
                    </button>
                  </div>
                </>
              );
            })()}
          </div>
        </div>
      )}

      {/* Version History, Diff & 1-Click Revert Modal */}
      {historySkill && (
        <div class="modal-backdrop" onClick={() => setHistorySkill(null)}>
          <div class="modal" style="max-width:820px" onClick={(e) => e.stopPropagation()}>
            <div class="card-header">
              <div>
                <h3 class="card-title">
                  History &amp; Diff — {historySkill.title}
                  <span class="badge badge-accent">current v{historySkill.version}</span>
                </h3>
                <p class="card-subtitle">
                  Compare any past revision against the current version and revert in 1 click.
                </p>
              </div>
              <button type="button" class="icon-btn" onClick={() => setHistorySkill(null)}>
                ✕
              </button>
            </div>

            {loadingRev ? (
              <div class="empty-state">Loading skill revision history…</div>
            ) : revisions.length === 0 ? (
              <div class="empty-state">No previous revisions stored yet.</div>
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
                      v{r.version} · {r.author} · {formatTimeAgo(r.created_at)}
                    </button>
                  ))}
                </div>

                {selectedRev && (
                  <>
                    <div class="card-subtle" style="display:flex;justify-content:space-between;align-items:center;gap:8px;flex-wrap:wrap">
                      <div style="font-size:12.5px">
                        <strong>Comparing v{selectedRev.version} → current v{historySkill.version}</strong>
                        {selectedRev.change_reason && (
                          <div style="color:var(--text-muted);font-size:12px">
                            Reason: {selectedRev.change_reason}
                          </div>
                        )}
                      </div>
                      <button
                        type="button"
                        class="btn btn-sm btn-primary"
                        hidden={!!guest()}
                        disabled={selectedRev.version === historySkill.version}
                        onClick={() => void handleRevert(historySkill, selectedRev.version)}
                      >
                        ↺ Revert to v{selectedRev.version}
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
          </div>
        </div>
      )}

      {/* Create / Edit Skill Modal */}
      {editingSkill && (
        <div class="modal-backdrop" onClick={() => setEditingSkill(null)}>
          <div class="modal" style="max-width:680px" onClick={(e) => e.stopPropagation()}>
            <div class="card-header">
              <h3 class="card-title">
                {editingSkill === 'new' ? '+ Create Project Skill' : `Edit Skill: ${editingSkill.title}`}
              </h3>
              <button type="button" class="icon-btn" onClick={() => setEditingSkill(null)}>
                ✕
              </button>
            </div>

            <form onSubmit={saveSkillForm} style="display:flex;flex-direction:column;gap:12px">
              <div class="form-grid">
                <div class="field">
                  <label>Title</label>
                  <input
                    class="input"
                    required
                    placeholder="Rust Workspace Guardrails"
                    value={formTitle}
                    onInput={(e) => setFormTitle((e.target as HTMLInputElement).value)}
                  />
                </div>
                <div class="field">
                  <label>Slug (optional)</label>
                  <input
                    class="input mono"
                    placeholder="rust-workspace-guardrails"
                    disabled={editingSkill !== 'new'}
                    value={formSlug}
                    onInput={(e) => setFormSlug((e.target as HTMLInputElement).value)}
                  />
                </div>
              </div>

              <div class="field">
                <label>Description</label>
                <input
                  class="input"
                  required
                  placeholder="When and why agents should apply this skill"
                  value={formDesc}
                  onInput={(e) => setFormDesc((e.target as HTMLInputElement).value)}
                />
              </div>

              <div class="form-grid">
                <div class="field">
                  <label>Trigger Mode</label>
                  <select
                    class="select"
                    value={formTrigger}
                    onChange={(e) => setFormTrigger((e.target as HTMLSelectElement).value)}
                  >
                    <option value="always_on">always_on (compiled into AGENTS.md)</option>
                    <option value="on_demand">on_demand (loaded when relevant)</option>
                    <option value="file_glob">file_glob (matched by file patterns)</option>
                  </select>
                </div>
                <div class="field">
                  <label>File Globs (comma-separated, optional)</label>
                  <input
                    class="input mono"
                    placeholder="crates/**/*.rs, web/src/**/*.tsx"
                    value={formGlobs}
                    onInput={(e) => setFormGlobs((e.target as HTMLInputElement).value)}
                  />
                </div>
              </div>

              <div class="field">
                <label>Target Agents</label>
                <div class="pill-row">
                  <button
                    type="button"
                    class={`filter-pill ${formTargets.includes('*') ? 'active' : ''}`}
                    onClick={() => toggleFormTarget('*')}
                  >
                    Universal (*)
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
                <label>Skill Markdown Body (≤ 4,000 chars recommended)</label>
                <textarea
                  class="textarea mono"
                  style="min-height:170px;font-size:12.5px"
                  required
                  value={formBody}
                  onInput={(e) => setFormBody((e.target as HTMLTextAreaElement).value)}
                />
              </div>

              <div class="field">
                <label>Change Reason (logged in revision history)</label>
                <input
                  class="input"
                  placeholder="e.g. Added strict API contract check"
                  value={formReason}
                  onInput={(e) => setFormReason((e.target as HTMLInputElement).value)}
                />
              </div>

              <div style="display:flex;justify-content:flex-end;gap:8px">
                <button type="button" class="btn" onClick={() => setEditingSkill(null)}>
                  Cancel
                </button>
                <button type="submit" class="btn btn-primary" disabled={savingSkill}>
                  {savingSkill ? 'Saving…' : 'Save Skill'}
                </button>
              </div>
            </form>
          </div>
        </div>
      )}
    </div>
  );
}
