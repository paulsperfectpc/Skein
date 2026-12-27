import { useEffect, useState } from 'preact/hooks';
import { agentName } from '../chat';
import type { HandshakeRecord, ProjectHandshakesResponse } from '../types';
import { buildHubOrigin, copyText, formatTimeAgo } from '../utils';
import { Dialog, DialogHeader, Strand } from './ui';

interface ConnectAgentModalProps {
  project: string;
  projectName: string;
  handshakes: HandshakeRecord[];
  handshakeMeta: Omit<ProjectHandshakesResponse, 'handshakes'> | null;
  onClose: () => void;
  onRefreshHandshakes: () => Promise<void>;
  onCopyKickoff: () => Promise<void>;
  onNotify: (msg: string, kind?: 'ok' | 'error' | 'info') => void;
}

const STATUS: Record<string, string> = {
  ready: 'Connected',
  ready_http_mcp: 'Connected',
  pending_approval: 'Waiting for your approval in Settings, Security',
  needs_setup: 'Not finished',
};

export function ConnectAgentModal({
  project,
  projectName,
  handshakes,
  handshakeMeta,
  onClose,
  onRefreshHandshakes,
  onCopyKickoff,
  onNotify,
}: ConnectAgentModalProps) {
  const [kind, setKind] = useState<'terminal' | 'app'>('terminal');

  useEffect(() => {
    void onRefreshHandshakes();
  }, [project]);

  const origin = buildHubOrigin();
  const connectUrl = handshakeMeta?.connect_url || `${origin}/connect?project=${encodeURIComponent(project)}`;
  const mcpHttpUrl = handshakeMeta?.mcp_http_url || `${origin}/mcp?project=${encodeURIComponent(project)}`;

  const universalPrompt =
    handshakeMeta?.universal_prompt ||
    `Integrate with my Skein hub at ${connectUrl} and sync up. Run the handshake check, auto-sync project-local AGENTS.md/skills safely inside SKEIN:MANAGED fences, ask me once before editing any global home-directory config files, and carry over all project tasks, memory, and git context.`;

  const guiAppPrompt =
    handshakeMeta?.gui_app_prompt ||
    `Please connect to my Skein hub's built-in Streamable HTTP MCP server at ${mcpHttpUrl} (no local binary install needed!). Ask me once before updating my global app MCP config file, let me know if I need to restart the app, then run POST ${origin}/api/v1/handshake for project "${project}" so all project skills, memory, tasks & git status carry over automatically.`;

  const mcpSnippet = JSON.stringify(
    {
      mcpServers: {
        skein: {
          url: mcpHttpUrl,
        },
      },
    },
    null,
    2
  );

  async function copyAndToast(text: string, label: string) {
    const ok = await copyText(text);
    onNotify(ok ? `Copied ${label}` : 'Copying is blocked here. Select the text instead.', ok ? 'ok' : 'info');
  }

  const prompt = kind === 'terminal' ? universalPrompt : guiAppPrompt;
  return (
    <Dialog label="Connect an agent" onClose={onClose}>
      <DialogHeader
        title="Connect an agent"
        subtitle={`Paste this into the agent. It sets itself up for ${projectName} and asks before it changes anything outside the project.`}
        onClose={onClose}
      />
      <div class="stack">
        <div class="pill-row">
          <button
            type="button"
            class={`filter-pill ${kind === 'terminal' ? 'active' : ''}`}
            aria-pressed={kind === 'terminal'}
            onClick={() => setKind('terminal')}
          >
            In a terminal or editor
          </button>
          <button
            type="button"
            class={`filter-pill ${kind === 'app' ? 'active' : ''}`}
            aria-pressed={kind === 'app'}
            onClick={() => setKind('app')}
          >
            In a desktop app
          </button>
        </div>
        <pre class="prompt-box">{prompt}</pre>
        <button
          type="button"
          class="btn btn-primary"
          style="align-self:flex-start"
          onClick={() => void copyAndToast(prompt, 'the prompt')}
        >
          Copy prompt
        </button>

        <details>
          <summary>Other ways</summary>
          <div class="stack" style="margin-top:12px">
            <div class="pill-row">
              <button type="button" class="btn btn-sm" onClick={() => void copyAndToast(connectUrl, 'the link')}>
                Copy setup link
              </button>
              <button type="button" class="btn btn-sm" onClick={() => void copyAndToast(mcpHttpUrl, 'the MCP address')}>
                Copy MCP address
              </button>
              <button type="button" class="btn btn-sm" onClick={() => void copyAndToast(mcpSnippet, 'the MCP settings')}>
                Copy MCP settings
              </button>
              <button type="button" class="btn btn-sm" onClick={() => void onCopyKickoff()}>
                Copy project brief
              </button>
            </div>
            <pre class="prompt-box">{mcpSnippet}</pre>
          </div>
        </details>

        <section>
          <h3 class="card-title">Connected so far</h3>
          {handshakes.length === 0 && (
            <p class="card-subtitle">Nobody yet. An agent appears here as soon as it has read the prompt.</p>
          )}
          <ul class="rows" aria-live="polite">
            {handshakes.map((hs) => (
              <li key={hs.id} class="row">
                <Strand
                  runtime={hs.runtime || hs.agent_name}
                  reach={/^ready/.test(hs.status) ? 'awake' : 'waits'}
                />
                <div class="row-main">
                  <span>{agentName(hs.agent_name)}</span>
                  <small>
                    {STATUS[hs.status] || hs.status}, {formatTimeAgo(hs.updated_at)}
                  </small>
                  {hs.passed?.length > 0 && (
                    <details>
                      <summary>{hs.passed.length} checks passed</summary>
                      <ul class="plain-list">
                        {hs.passed.map((p) => (
                          <li key={p.id}>
                            {p.label}
                            {p.detail && <small>{p.detail}</small>}
                          </li>
                        ))}
                      </ul>
                    </details>
                  )}
                  {(hs.missing || []).map((m) => (
                    <div key={m.id} class="card-subtle stack" style="margin-top:8px">
                      <div>
                        <strong>{m.label}</strong>{' '}
                        {m.severity !== 'required' && <span class="quiet">({m.severity})</span>}
                        <p class="card-subtitle">
                          {m.explanation}
                          {m.config_path_hint && ` File: ${m.config_path_hint}`}
                        </p>
                      </div>
                      <div class="pill-row">
                        {m.copy_paste_prompt && (
                          <button
                            type="button"
                            class="btn btn-sm"
                            onClick={() => void copyAndToast(m.copy_paste_prompt, 'the prompt')}
                          >
                            Copy prompt for the agent
                          </button>
                        )}
                        {m.fix_command && (
                          <button
                            type="button"
                            class="btn btn-sm btn-ghost"
                            onClick={() => void copyAndToast(m.fix_command!, 'the command')}
                          >
                            Copy command
                          </button>
                        )}
                        {m.config_snippet && (
                          <button
                            type="button"
                            class="btn btn-sm btn-ghost"
                            onClick={() => void copyAndToast(m.config_snippet!, 'the settings')}
                          >
                            Copy settings
                          </button>
                        )}
                      </div>
                    </div>
                  ))}
                </div>
              </li>
            ))}
          </ul>
        </section>
      </div>
    </Dialog>
  );
}
