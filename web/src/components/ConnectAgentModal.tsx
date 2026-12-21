import { useEffect, useState } from 'preact/hooks';
import { api } from '../api';
import type {
  AgentRuntime,
  HandshakeRecord,
  ProjectAgent,
  ProjectHandshakesResponse,
  WireTier,
} from '../types';
import { AGENT_CATALOG, buildHubOrigin, copyText, formatTimeAgo, runtimeMeta } from '../utils';

interface ConnectAgentModalProps {
  project: string;
  sprint: string;
  projectAgents: ProjectAgent[];
  handshakes: HandshakeRecord[];
  handshakeMeta: Omit<ProjectHandshakesResponse, 'handshakes'> | null;
  defaultTier: WireTier;
  onClose: () => void;
  onRefreshHandshakes: () => Promise<void>;
  onAgentsChanged: (agents: ProjectAgent[]) => void;
  onCopyKickoff: () => Promise<void>;
  onNotify: (msg: string, kind?: 'ok' | 'error' | 'info') => void;
}

type ModalTab = 'connect' | 'gui_app' | 'swap' | 'checklist';

export function ConnectAgentModal({
  project,
  sprint,
  projectAgents,
  handshakes,
  handshakeMeta,
  defaultTier,
  onClose,
  onRefreshHandshakes,
  onAgentsChanged,
  onCopyKickoff,
  onNotify,
}: ConnectAgentModalProps) {
  const [tab, setTab] = useState<ModalTab>('connect');
  const [savingAgents, setSavingAgents] = useState(false);
  const [showRawJson, setShowRawJson] = useState(false);

  const [selectedRuntimes, setSelectedRuntimes] = useState<AgentRuntime[]>(() =>
    projectAgents.filter((a) => a.enabled).map((a) => a.runtime)
  );

  useEffect(() => {
    setSelectedRuntimes(projectAgents.filter((a) => a.enabled).map((a) => a.runtime));
  }, [projectAgents]);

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

  const readyCount = handshakes.filter(
    (h) => h.status === 'ready' || h.status === 'ready_http_mcp'
  ).length;

  function toggleRuntime(rt: AgentRuntime) {
    setSelectedRuntimes((prev) =>
      prev.includes(rt) ? prev.filter((x) => x !== rt) : [...prev, rt]
    );
  }

  async function saveAgentRoster() {
    setSavingAgents(true);
    try {
      const payload = selectedRuntimes.map((rt) => {
        const existing = projectAgents.find((a) => a.runtime === rt);
        const meta = runtimeMeta(rt);
        return {
          runtime: rt,
          display_name: existing?.display_name || meta.label,
          role_hint: existing?.role_hint || '',
          enabled: true,
          preferred_tier: existing?.preferred_tier || defaultTier,
        };
      });
      const res = await api.replaceProjectAgents(project, payload);
      onAgentsChanged(res.agents || []);
      const addedSkills = res.skills_added?.length ?? 0;
      onNotify(
        addedSkills > 0
          ? `Updated active agents (${res.agents.length}) & added ${addedSkills} tailored skill(s) — 100% context carried over!`
          : `Updated active agents (${res.agents.length}) — 100% context carried over!`,
        'ok'
      );
    } catch (err) {
      onNotify(err instanceof Error ? err.message : 'Failed to update agents', 'error');
    } finally {
      setSavingAgents(false);
    }
  }

  async function copyAndToast(text: string, label: string) {
    const ok = await copyText(text);
    onNotify(ok ? `Copied ${label} to clipboard` : `Ready to copy ${label}`, ok ? 'ok' : 'info');
  }

  function statusBadge(status: string) {
    if (status === 'ready') return <span class="badge badge-green">✓ Ready (Full CLI + MCP)</span>;
    if (status === 'ready_http_mcp')
      return <span class="badge badge-green">✓ Ready (Streamable HTTP /mcp)</span>;
    if (status === 'pending_approval')
      return <span class="badge badge-amber">⏳ Pending Device Approval</span>;
    return <span class="badge badge-amber">⚡ Needs Setup</span>;
  }

  return (
    <div class="modal-backdrop" onClick={onClose}>
      <div class="modal" style="max-width:760px" onClick={(e) => e.stopPropagation()}>
        <div class="card-header" style="margin-bottom:14px">
          <div>
            <h2 class="card-title" style="font-size:18px">
              + Connect / Swap Agent
              <span class="badge badge-accent">{project}</span>
              {readyCount > 0 && (
                <span class="badge badge-green">{readyCount} verified</span>
              )}
            </h2>
            <p class="card-subtitle">
              Paste one sentence into any CLI or GUI coding agent. Skein negotiates setup
              automatically and carries over 100% of tasks, memory, scratch, skills &amp; git state.
            </p>
          </div>
          <button type="button" class="icon-btn" onClick={onClose} aria-label="Close">
            ✕
          </button>
        </div>

        {/* Sub-Tabs */}
        <div class="pill-row" style="margin-bottom:16px">
          <button
            type="button"
            class={`filter-pill ${tab === 'connect' ? 'active' : ''}`}
            onClick={() => setTab('connect')}
          >
            1-Click Universal Prompt
          </button>
          <button
            type="button"
            class={`filter-pill ${tab === 'gui_app' ? 'active' : ''}`}
            onClick={() => setTab('gui_app')}
          >
            GUI App (Zero-Binary /mcp)
          </button>
          <button
            type="button"
            class={`filter-pill ${tab === 'swap' ? 'active' : ''}`}
            onClick={() => setTab('swap')}
          >
            Swap Project Agents ({selectedRuntimes.length})
          </button>
          <button
            type="button"
            class={`filter-pill ${tab === 'checklist' ? 'active' : ''}`}
            onClick={() => setTab('checklist')}
          >
            Live Handshake Checklist ({handshakes.length})
          </button>
        </div>

        {/* Tab 1: 1-Click Universal Prompt */}
        {tab === 'connect' && (
          <div style="display:flex;flex-direction:column;gap:14px">
            <div class="info-banner">
              <strong>Just paste this into Claude, Gemini / Antigravity, Codex, OpenCode, Cursor, or Windsurf:</strong>{' '}
              Your agent reads <code class="mono">/connect</code>, reports its capabilities, auto-syncs
              project-local <code class="mono">AGENTS.md</code> &amp; skills, and asks once before
              touching global home-directory configs.
            </div>

            <pre class="prompt-box">{universalPrompt}</pre>

            <div style="display:flex;justify-content:space-between;align-items:center;gap:8px;flex-wrap:wrap">
              <div style="display:flex;gap:8px;flex-wrap:wrap">
                <button
                  type="button"
                  class="btn btn-accent"
                  onClick={() => void copyAndToast(universalPrompt, '1-click universal prompt')}
                >
                  📋 Copy Universal Prompt
                </button>
                <button
                  type="button"
                  class="btn"
                  onClick={() => void copyAndToast(connectUrl, '/connect URL')}
                >
                  Copy /connect URL
                </button>
                <button
                  type="button"
                  class="btn"
                  onClick={() => void onCopyKickoff()}
                  title={`Copy full sprint kickoff brief (${project}/${sprint})`}
                >
                  Copy Kickoff Brief
                </button>
              </div>
              <button
                type="button"
                class="btn btn-sm"
                onClick={() => setTab('checklist')}
              >
                Watch Live Checklist →
              </button>
            </div>

            {/* Compact Live Status Teaser */}
            {handshakes.length > 0 && (
              <div class="card-subtle">
                <div style="display:flex;justify-content:space-between;align-items:center;margin-bottom:6px">
                  <span style="font-size:12px;font-weight:700">
                    Recent Live Handshakes ({handshakes.length})
                  </span>
                  <button
                    type="button"
                    class="btn btn-sm btn-ghost"
                    onClick={() => setTab('checklist')}
                  >
                    Inspect Details
                  </button>
                </div>
                <div style="display:flex;flex-direction:column;gap:6px">
                  {handshakes.slice(0, 3).map((hs) => (
                    <div
                      key={hs.id}
                      style="display:flex;align-items:center;justify-content:space-between;gap:8px;font-size:12.5px"
                    >
                      <span>
                        <strong>{hs.agent_name}</strong>{' '}
                        <span class="mono" style="color:var(--text-dim);font-size:11px">
                          {hs.runtime} · {hs.surface}
                        </span>
                      </span>
                      {statusBadge(hs.status)}
                    </div>
                  ))}
                </div>
              </div>
            )}
          </div>
        )}

        {/* Tab 2: GUI App Zero-Binary Streamable HTTP /mcp */}
        {tab === 'gui_app' && (
          <div style="display:flex;flex-direction:column;gap:14px">
            <div class="info-banner">
              <strong>Zero local binary or Cargo compile needed!</strong> Skein Hub exposes all{' '}
              <strong>11 lean MCP tools</strong> directly over Streamable HTTP at{' '}
              <code class="mono">{mcpHttpUrl}</code>. Works natively with Claude Desktop,
              Antigravity App, Codex App, Cursor &amp; Windsurf.
            </div>

            <div class="field">
              <label>Copy-Paste "Have Your Agent Do It For Me" Prompt</label>
              <pre class="prompt-box">{guiAppPrompt}</pre>
            </div>

            <div style="display:flex;gap:8px;flex-wrap:wrap;align-items:center">
              <button
                type="button"
                class="btn btn-accent"
                onClick={() => void copyAndToast(guiAppPrompt, 'GUI App Streamable HTTP prompt')}
              >
                📋 Copy GUI App Prompt
              </button>
              <button
                type="button"
                class="btn"
                onClick={() => void copyAndToast(mcpHttpUrl, 'Streamable HTTP /mcp URL')}
              >
                Copy /mcp URL
              </button>
              <button
                type="button"
                class="btn btn-sm btn-ghost"
                onClick={() => setShowRawJson((s) => !s)}
              >
                {showRawJson ? 'Hide Manual JSON Snippet' : 'Show Manual MCP JSON'}
              </button>
            </div>

            {showRawJson && (
              <div class="field">
                <div style="display:flex;justify-content:space-between;align-items:center">
                  <label>Direct Streamable HTTP MCP Config Snippet</label>
                  <button
                    type="button"
                    class="btn btn-sm"
                    onClick={() => void copyAndToast(mcpSnippet, 'MCP JSON snippet')}
                  >
                    Copy JSON
                  </button>
                </div>
                <pre class="prompt-box">{mcpSnippet}</pre>
              </div>
            )}
          </div>
        )}

        {/* Tab 3: Swap / Add Project Agents */}
        {tab === 'swap' && (
          <div style="display:flex;flex-direction:column;gap:14px">
            <div class="info-banner">
              <strong>Zero lock-in &amp; 100% context carryover:</strong> Adding or swapping an
              agent immediately compiles tailored skills for the new runtime while preserving every
              task, message, memory observation, scratch file, and git snapshot.
            </div>

            <div class="agent-pick-grid">
              {AGENT_CATALOG.map((agent) => {
                const active = selectedRuntimes.includes(agent.id);
                return (
                  <button
                    key={agent.id}
                    type="button"
                    class={`agent-pick-card ${active ? 'selected' : ''}`}
                    onClick={() => toggleRuntime(agent.id)}
                  >
                    <div style="display:flex;justify-content:space-between;align-items:center">
                      <span style="display:inline-flex;align-items:center;gap:6px;font-weight:650">
                        <span
                          class="dot"
                          style={{ background: agent.color, boxShadow: 'none' }}
                        />
                        {agent.short}
                      </span>
                      <span class="mono" style="font-size:11px;color:var(--accent)">
                        {active ? 'Active ✓' : 'Add +'}
                      </span>
                    </div>
                    <span style="font-size:11.5px;color:var(--text-muted)">{agent.label}</span>
                    <span style="font-size:11px;color:var(--text-dim)">{agent.tagline}</span>
                  </button>
                );
              })}
            </div>

            <div style="display:flex;justify-content:flex-end;gap:8px">
              <button
                type="button"
                class="btn btn-primary"
                disabled={savingAgents}
                onClick={() => void saveAgentRoster()}
              >
                {savingAgents ? 'Syncing Agent Roster…' : 'Save Active Agents & Sync Skills'}
              </button>
            </div>
          </div>
        )}

        {/* Tab 4: Live Handshake Checklist (streams handshake_updated over WS!) */}
        {tab === 'checklist' && (
          <div style="display:flex;flex-direction:column;gap:12px">
            <div style="display:flex;justify-content:space-between;align-items:center;gap:8px;flex-wrap:wrap">
              <span style="font-size:12.5px;color:var(--text-muted)">
                Updates automatically in real time via <code class="mono">handshake_updated</code>{' '}
                when any agent checks in.
              </span>
              <button
                type="button"
                class="btn btn-sm"
                onClick={() => void onRefreshHandshakes()}
              >
                ↻ Refresh
              </button>
            </div>

            {handshakes.length === 0 ? (
              <div class="card-subtle empty-state">
                <div style="font-weight:650;color:var(--text);margin-bottom:4px">
                  Waiting for your first agent handshake…
                </div>
                <div>
                  Paste the 1-Click Universal Prompt (or GUI App Prompt) into your AI agent and
                  watch its live green checklist appear right here.
                </div>
              </div>
            ) : (
              handshakes.map((hs) => (
                <article key={hs.id} class="card-subtle" style="display:flex;flex-direction:column;gap:10px">
                  <div style="display:flex;align-items:center;justify-content:space-between;gap:8px;flex-wrap:wrap">
                    <div style="display:flex;align-items:center;gap:8px;flex-wrap:wrap">
                      <span style="font-weight:700;font-size:14px">{hs.agent_name}</span>
                      <span class="badge">{hs.runtime}</span>
                      <span class="badge">{hs.surface}</span>
                      {hs.os && <span class="badge">{hs.os}</span>}
                    </div>
                    <div style="display:flex;align-items:center;gap:8px">
                      {statusBadge(hs.status)}
                      <span style="font-size:11px;color:var(--text-dim)">
                        {formatTimeAgo(hs.updated_at)}
                      </span>
                    </div>
                  </div>

                  {/* Passed Checks */}
                  {hs.passed && hs.passed.length > 0 && (
                    <div style="display:flex;flex-direction:column;gap:4px">
                      {hs.passed.map((p) => (
                        <div
                          key={p.id}
                          style="display:flex;align-items:center;gap:7px;font-size:12.5px"
                        >
                          <span style="color:var(--green);font-weight:700">✓</span>
                          <span style="font-weight:600">{p.label}</span>
                          {p.detail && (
                            <span class="mono" style="font-size:11px;color:var(--text-dim)">
                              · {p.detail}
                            </span>
                          )}
                        </div>
                      ))}
                    </div>
                  )}

                  {/* Missing Items w/ Copy-Paste "Do It For Me" Prompts */}
                  {hs.missing && hs.missing.length > 0 && (
                    <div style="display:flex;flex-direction:column;gap:8px;margin-top:4px">
                      {hs.missing.map((m) => (
                        <div
                          key={m.id}
                          style="padding:10px 12px;border-radius:8px;background:var(--bg-card);border:1px solid var(--border);display:flex;flex-direction:column;gap:6px"
                        >
                          <div style="display:flex;align-items:center;justify-content:space-between;gap:8px;flex-wrap:wrap">
                            <span style="font-weight:650;font-size:13px">
                              {m.severity === 'required' ? '⚠' : 'ℹ'} {m.label}
                            </span>
                            <div style="display:flex;gap:5px;flex-wrap:wrap">
                              <span
                                class={`badge ${
                                  m.scope === 'global_config' ? 'badge-amber' : 'badge-green'
                                }`}
                              >
                                {m.scope === 'global_config'
                                  ? 'global · ask once'
                                  : 'project-local · auto'}
                              </span>
                              <span class="badge">{m.severity}</span>
                            </div>
                          </div>

                          <div style="font-size:12px;color:var(--text-muted)">{m.explanation}</div>

                          {m.config_path_hint && (
                            <div class="mono" style="font-size:11px;color:var(--text-dim)">
                              Config: {m.config_path_hint}
                            </div>
                          )}

                          <div style="display:flex;gap:6px;flex-wrap:wrap;margin-top:2px">
                            {m.copy_paste_prompt && (
                              <button
                                type="button"
                                class="btn btn-sm btn-accent"
                                onClick={() =>
                                  void copyAndToast(
                                    m.copy_paste_prompt,
                                    `"${m.label}" agent prompt`
                                  )
                                }
                              >
                                📋 Copy Prompt for Agent
                              </button>
                            )}
                            {m.fix_command && (
                              <button
                                type="button"
                                class="btn btn-sm"
                                onClick={() =>
                                  void copyAndToast(m.fix_command!, 'fix command')
                                }
                              >
                                Copy Command
                              </button>
                            )}
                            {m.config_snippet && (
                              <button
                                type="button"
                                class="btn btn-sm"
                                onClick={() =>
                                  void copyAndToast(m.config_snippet!, 'config snippet')
                                }
                              >
                                Copy Snippet
                              </button>
                            )}
                          </div>
                        </div>
                      ))}
                    </div>
                  )}
                </article>
              ))
            )}
          </div>
        )}
      </div>
    </div>
  );
}
