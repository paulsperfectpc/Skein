import { useState } from 'preact/hooks';
import type { AgentRuntime, CreateProjectPayload, WireTier } from '../types';
import { AGENT_CATALOG, STACK_PRESETS, slugify } from '../utils';

interface NewProjectWizardProps {
  onClose: () => void;
  onCreate: (payload: CreateProjectPayload, openConnectAfter: boolean) => Promise<void>;
}

export function NewProjectWizard({ onClose, onCreate }: NewProjectWizardProps) {
  const [name, setName] = useState('');
  const [slug, setSlug] = useState('');
  const [slugTouched, setSlugTouched] = useState(false);
  const [description, setDescription] = useState('');
  const [selectedAgents, setSelectedAgents] = useState<AgentRuntime[]>(['claude', 'gemini']);
  const [selectedStack, setSelectedStack] = useState<string[]>([]);
  const [gitRemoteUrl, setGitRemoteUrl] = useState('');
  const [gitDefaultBranch, setGitDefaultBranch] = useState('main');
  const [wireTier, setWireTier] = useState<WireTier>('T1');
  const [autoBootstrap, setAutoBootstrap] = useState(true);
  const [openConnectAfter, setOpenConnectAfter] = useState(true);
  const [creating, setCreating] = useState(false);

  function handleNameChange(val: string) {
    setName(val);
    if (!slugTouched) {
      setSlug(slugify(val));
    }
  }

  function toggleAgent(rt: AgentRuntime) {
    setSelectedAgents((prev) =>
      prev.includes(rt) ? prev.filter((a) => a !== rt) : [...prev, rt]
    );
  }

  function toggleStack(item: string) {
    setSelectedStack((prev) =>
      prev.includes(item) ? prev.filter((s) => s !== item) : [...prev, item]
    );
  }

  async function handleSubmit(e: Event) {
    e.preventDefault();
    const cleanSlug = slugify(slug || name);
    if (!cleanSlug) return;

    setCreating(true);
    try {
      const agents = selectedAgents.map((rt) => {
        const meta = AGENT_CATALOG.find((c) => c.id === rt);
        return {
          runtime: rt,
          display_name: meta?.label || rt,
          role_hint: '',
          enabled: true,
          preferred_tier: wireTier,
        };
      });

      await onCreate(
        {
          slug: cleanSlug,
          name: name.trim() || cleanSlug,
          default_sprint: 's1',
          wire_tier: wireTier,
          description: description.trim(),
          agents,
          git_remote_url: gitRemoteUrl.trim(),
          git_default_branch: gitDefaultBranch.trim() || 'main',
          detected_stack: selectedStack,
          auto_bootstrap_skills: autoBootstrap,
        },
        openConnectAfter
      );
      onClose();
    } finally {
      setCreating(false);
    }
  }

  return (
    <div class="modal-backdrop" onClick={onClose}>
      <div class="modal" style="max-width:640px" onClick={(e) => e.stopPropagation()}>
        <div class="card-header" style="margin-bottom:16px">
          <div>
            <h2 class="card-title" style="font-size:18px">
              + New Project
            </h2>
            <p class="card-subtitle">
              Pick the agents you work with — Skein auto-creates tailored skills, shared memory, and
              a clean workspace. You can swap agents anytime with 100% carryover.
            </p>
          </div>
          <button type="button" class="icon-btn" onClick={onClose} aria-label="Close">
            ✕
          </button>
        </div>

        <form onSubmit={handleSubmit} style="display:flex;flex-direction:column;gap:16px">
          {/* 1. Basics */}
          <div class="form-grid">
            <div class="field">
              <label>Project Name</label>
              <input
                class="input"
                required
                placeholder="My Awesome App"
                value={name}
                onInput={(e) => handleNameChange((e.target as HTMLInputElement).value)}
              />
            </div>
            <div class="field">
              <label>Slug (URL &amp; NATS namespace)</label>
              <input
                class="input mono"
                required
                placeholder="my-awesome-app"
                value={slug}
                onInput={(e) => {
                  setSlugTouched(true);
                  setSlug((e.target as HTMLInputElement).value);
                }}
              />
            </div>
          </div>

          <div class="field">
            <label>Short Description (helps auto-generated project skills)</label>
            <input
              class="input"
              placeholder="What are you building? e.g. FastAPI + Preact dashboard for home automation"
              value={description}
              onInput={(e) => setDescription((e.target as HTMLInputElement).value)}
            />
          </div>

          {/* 2. Agent Team Picker */}
          <div class="field">
            <label>Which AI agents will work on this project?</label>
            <div class="agent-pick-grid">
              {AGENT_CATALOG.map((agent) => {
                const picked = selectedAgents.includes(agent.id);
                return (
                  <button
                    key={agent.id}
                    type="button"
                    class={`agent-pick-card ${picked ? 'selected' : ''}`}
                    onClick={() => toggleAgent(agent.id)}
                  >
                    <div style="display:flex;align-items:center;justify-content:space-between;gap:6px">
                      <span style="display:inline-flex;align-items:center;gap:6px;font-weight:650;font-size:13px">
                        <span
                          class="dot"
                          style={{ background: agent.color, boxShadow: 'none' }}
                        />
                        {agent.short}
                      </span>
                      <span class="mono" style="font-size:11px;color:var(--accent)">
                        {picked ? '✓' : '+'}
                      </span>
                    </div>
                    <span style="font-size:11px;color:var(--text-muted)">{agent.surfaceHint}</span>
                    <span style="font-size:11px;color:var(--text-dim)">{agent.tagline}</span>
                  </button>
                );
              })}
            </div>
          </div>

          {/* 3. Optional Stack & Git Repo */}
          <div class="field">
            <label>Tech Stack (optional — tailors architecture guardrails)</label>
            <div class="pill-row">
              {STACK_PRESETS.map((s) => (
                <button
                  key={s}
                  type="button"
                  class={`filter-pill ${selectedStack.includes(s) ? 'active' : ''}`}
                  onClick={() => toggleStack(s)}
                >
                  {s}
                </button>
              ))}
            </div>
          </div>

          <div class="form-grid">
            <div class="field">
              <label>Git Repo URL (optional — powers Visual Repo Map)</label>
              <input
                class="input mono"
                placeholder="https://github.com/owner/repo"
                value={gitRemoteUrl}
                onInput={(e) => setGitRemoteUrl((e.target as HTMLInputElement).value)}
              />
            </div>
            <div class="field">
              <label>Default Branch &amp; Wire Tier</label>
              <div style="display:flex;gap:8px">
                <input
                  class="input mono"
                  style="width:110px"
                  value={gitDefaultBranch}
                  onInput={(e) => setGitDefaultBranch((e.target as HTMLInputElement).value)}
                />
                <select
                  class="select"
                  style="flex:1"
                  value={wireTier}
                  onChange={(e) => setWireTier((e.target as HTMLSelectElement).value as WireTier)}
                >
                  <option value="T0">T0 SIGIL (80c)</option>
                  <option value="T1">T1 TERSE (280c · Default)</option>
                  <option value="T2">T2 COMPACT (800c)</option>
                  <option value="T3">T3 FULL (8000c)</option>
                </select>
              </div>
            </div>
          </div>

          {/* Toggles */}
          <div class="card-subtle" style="display:flex;flex-direction:column;gap:8px;font-size:12.5px">
            <label style="display:flex;align-items:center;gap:8px;cursor:pointer">
              <input
                type="checkbox"
                checked={autoBootstrap}
                onChange={(e) => setAutoBootstrap((e.target as HTMLInputElement).checked)}
              />
              <span>
                <strong>Auto-bootstrap Starter Skills</strong> (team workflow + per-agent playbooks
                with safe managed fences)
              </span>
            </label>
            <label style="display:flex;align-items:center;gap:8px;cursor:pointer">
              <input
                type="checkbox"
                checked={openConnectAfter}
                onChange={(e) => setOpenConnectAfter((e.target as HTMLInputElement).checked)}
              />
              <span>
                Open <strong>+ Connect Agent</strong> prompt right after creating
              </span>
            </label>
          </div>

          <div style="display:flex;justify-content:flex-end;gap:8px">
            <button type="button" class="btn" onClick={onClose}>
              Cancel
            </button>
            <button
              type="submit"
              class="btn btn-primary"
              disabled={creating || !slugify(slug || name)}
            >
              {creating ? 'Creating Project…' : 'Create Project'}
            </button>
          </div>
        </form>
      </div>
    </div>
  );
}
