import { useState } from 'preact/hooks';
import type { AgentRuntime, CreateProjectPayload } from '../types';
import { AGENT_CATALOG, STACK_PRESETS, slugify } from '../utils';
import { Dialog, DialogHeader, Icon, Strand } from './ui';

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
      await onCreate(
        {
          slug: cleanSlug,
          name: name.trim() || cleanSlug,
          default_sprint: 's1',
          description: description.trim(),
          agents: selectedAgents,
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
    <Dialog label="New project" onClose={onClose}>
      <DialogHeader title="New project" onClose={onClose} />
      <form onSubmit={handleSubmit} class="stack">
        <div class="field">
          <label for="np-name">Name</label>
          <input
            id="np-name"
            class="input"
            required
            autofocus
            value={name}
            onInput={(e) => handleNameChange((e.target as HTMLInputElement).value)}
          />
        </div>
        <div class="field">
          <label for="np-about">What are you building? (optional, agents read this)</label>
          <input
            id="np-about"
            class="input"
            value={description}
            onInput={(e) => setDescription((e.target as HTMLInputElement).value)}
          />
        </div>
        <fieldset class="plain">
          <legend>Who works on it?</legend>
          <div class="agent-pick-grid">
            {AGENT_CATALOG.map((agent) => {
              const picked = selectedAgents.includes(agent.id);
              return (
                <button
                  key={agent.id}
                  type="button"
                  class="agent-pick"
                  aria-pressed={picked}
                  onClick={() => toggleAgent(agent.id)}
                >
                  <Strand runtime={agent.id} reach={picked ? 'awake' : 'waits'} />
                  <span class="menu-label">{agent.short}</span>
                  {picked && <Icon name="check" size={16} />}
                </button>
              );
            })}
          </div>
        </fieldset>
        <details>
          <summary>More options</summary>
          <div class="stack" style="margin-top:12px">
            <fieldset class="plain">
              <legend>Built with</legend>
              <div class="pill-row">
                {STACK_PRESETS.map((x) => (
                  <button
                    key={x}
                    type="button"
                    class={`filter-pill ${selectedStack.includes(x) ? 'active' : ''}`}
                    aria-pressed={selectedStack.includes(x)}
                    onClick={() => toggleStack(x)}
                  >
                    {x}
                  </button>
                ))}
              </div>
            </fieldset>
            <div class="form-grid">
              <div class="field">
                <label for="np-repo">Address of the repo</label>
                <input
                  id="np-repo"
                  class="input"
                  placeholder="https://github.com/owner/repo"
                  value={gitRemoteUrl}
                  onInput={(e) => setGitRemoteUrl((e.target as HTMLInputElement).value)}
                />
              </div>
              <div class="field">
                <label for="np-branch">Main branch</label>
                <input
                  id="np-branch"
                  class="input"
                  value={gitDefaultBranch}
                  onInput={(e) => setGitDefaultBranch((e.target as HTMLInputElement).value)}
                />
              </div>
              <div class="field">
                <label for="np-slug">Short name, used in commands</label>
                <input
                  id="np-slug"
                  class="input"
                  value={slug}
                  onInput={(e) => {
                    setSlugTouched(true);
                    setSlug((e.target as HTMLInputElement).value);
                  }}
                />
              </div>
            </div>
            <label class="switch-row">
              <input
                type="checkbox"
                checked={autoBootstrap}
                onChange={(e) => setAutoBootstrap((e.target as HTMLInputElement).checked)}
              />
              <span>Give the agents starter skills</span>
            </label>
          </div>
        </details>
        <label class="switch-row">
          <input
            type="checkbox"
            checked={openConnectAfter}
            onChange={(e) => setOpenConnectAfter((e.target as HTMLInputElement).checked)}
          />
          <span>Show me how to connect the agents next</span>
        </label>
        <div class="form-save pill-row">
          <button type="button" class="btn" onClick={onClose}>
            Cancel
          </button>
          <button type="submit" class="btn btn-primary" disabled={creating || !slugify(slug || name)}>
            {creating ? 'Creating…' : 'Create project'}
          </button>
        </div>
      </form>
    </Dialog>
  );
}
