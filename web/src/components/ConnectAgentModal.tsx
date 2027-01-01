import { useEffect, useState } from 'preact/hooks';
import { api } from '../api';
import { agentName } from '../chat';
import type { HandshakeRecord } from '../types';
import { copyText, formatTimeAgo } from '../utils';
import { Dialog, DialogHeader, Strand } from './ui';

interface ConnectAgentModalProps {
  project: string;
  projectName: string;
  handshakes: HandshakeRecord[];
  onClose: () => void;
  onRefreshHandshakes: () => Promise<void>;
  onCopyKickoff: () => Promise<void>;
  onNotify: (msg: string, kind?: 'ok' | 'error' | 'info') => void;
}

const STATUS: Record<string, string> = {
  ready: 'Connected',
  ready_http_mcp: 'Connected',
  pending_approval: 'Has no key',
  needs_setup: 'Not finished',
};

export function ConnectAgentModal({
  project,
  projectName,
  handshakes,
  onClose,
  onRefreshHandshakes,
  onCopyKickoff,
  onNotify,
}: ConnectAgentModalProps) {
  const [kind, setKind] = useState<'terminal' | 'app'>('terminal');
  const [prompt, setPrompt] = useState('');
  const [problem, setProblem] = useState('');
  const [settings, setSettings] = useState('');

  useEffect(() => {
    void onRefreshHandshakes();
  }, [project]);

  // The code in the prompt works once, so the next agent gets a new one.
  const newest = handshakes.reduce((last, hs) => (hs.updated_at > last ? hs.updated_at : last), '');
  useEffect(() => {
    let open = true;
    setProblem('');
    api.createAgentPrompt(project).then(
      (made) => open && setPrompt(made.prompt),
      (e) => open && setProblem(e.message)
    );
    return () => {
      open = false;
    };
  }, [project, newest]);

  async function makeSettings() {
    try {
      setSettings((await api.createAgentSettings(project)).mcp_settings);
    } catch (e) {
      onNotify((e as Error).message, 'error');
    }
  }

  async function copyAndToast(text: string, label: string) {
    const ok = await copyText(text);
    onNotify(ok ? `Copied ${label}` : 'Copying is blocked here. Select the text instead.', ok ? 'ok' : 'info');
  }

  return (
    <Dialog label="Connect an agent" onClose={onClose}>
      <DialogHeader
        title="Connect an agent"
        subtitle={`The agent sets itself up for ${projectName} and asks before it changes anything outside the project.`}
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
        {kind === 'terminal' && (
          <>
            {problem ? <p role="alert">{problem}</p> : <pre class="prompt-box">{prompt || 'One moment'}</pre>}
            <p class="card-subtitle">
              Works once, for one agent, within 30 minutes. The agent gets its own key, only for this project. For
              the next agent, copy the prompt again.
            </p>
            <div class="pill-row">
              <button
                type="button"
                class="btn btn-primary"
                disabled={!prompt || !!problem}
                onClick={() => void copyAndToast(prompt, 'the prompt')}
              >
                Copy prompt
              </button>
              <button type="button" class="btn" onClick={() => void onCopyKickoff()}>
                Copy project brief
              </button>
            </div>
          </>
        )}
        {kind === 'app' && !settings && (
          <>
            <p>
              Skein makes a few lines of settings for the app, with a key only for this project. Paste them where the app
              keeps its connections to other tools, then restart it. Most apps call that place "MCP servers": MCP is the
              way AI apps talk to tools like Skein.
            </p>
            <button type="button" class="btn btn-primary" style="align-self:flex-start" onClick={() => void makeSettings()}>
              Make the settings
            </button>
          </>
        )}
        {kind === 'app' && settings && (
          <>
            <pre class="prompt-box">{settings}</pre>
            <p class="card-subtitle">
              Shown only now. Treat it like a password: whoever has it can read and write in {projectName}.
            </p>
            <button
              type="button"
              class="btn btn-primary"
              style="align-self:flex-start"
              onClick={() => void copyAndToast(settings, 'the settings')}
            >
              Copy the settings
            </button>
          </>
        )}
        {kind === 'app' && (
          <p class="card-subtitle">
            The app saves decisions and results to the project's memory by itself. You can also tell it: "Save the
            chat so far to memory."
          </p>
        )}
        <p class="card-subtitle">You can remove an agent's key under Settings, Computers.</p>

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
