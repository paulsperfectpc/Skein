import { useEffect, useMemo, useState } from 'preact/hooks';
import { api, getStoredAuth, setStoredAuth } from '../api';
import type { AuditEvent, DeviceRecord, WireTier } from '../types';
import { copyText, formatBytes, formatTimeAgo } from '../utils';

interface SecurityPanelProps {
  project: string;
  securityMode: string;
  onNotify: (msg: string, kind?: 'ok' | 'error' | 'info') => void;
}

interface ApprovalScope {
  projects: string;
  wire_tier: WireTier;
  allow_t3: boolean;
}

export function SecurityPanel({ project, securityMode, onNotify }: SecurityPanelProps) {
  const [devices, setDevices] = useState<DeviceRecord[]>([]);
  const [auditEvents, setAuditEvents] = useState<AuditEvent[]>([]);
  const [loading, setLoading] = useState(false);
  const [auditScopeAll, setAuditScopeAll] = useState(true);
  const [auditFilter, setAuditFilter] = useState('');

  // Per-device pending approval scope
  const [scopes, setScopes] = useState<Record<string, ApprovalScope>>({});
  const [issuedCreds, setIssuedCreds] = useState<{
    deviceName: string;
    apiKey: string;
    natsJwt: string;
  } | null>(null);

  // Admin auth headers for Strict Trust Mode
  const initialAuth = getStoredAuth();
  const [apiKeyInput, setApiKeyInput] = useState(initialAuth.apiKey);
  const [deviceFpInput, setDeviceFpInput] = useState(initialAuth.deviceFp);

  async function refresh() {
    setLoading(true);
    const [devRes, audRes] = await Promise.allSettled([
      api.listDevices(),
      api.listAudit(auditScopeAll ? '' : project, 150),
    ]);
    if (devRes.status === 'fulfilled') {
      setDevices(devRes.value.devices || []);
    }
    if (audRes.status === 'fulfilled') {
      setAuditEvents(audRes.value.events || []);
    }
    setLoading(false);
  }

  useEffect(() => {
    void refresh();
  }, [project, auditScopeAll]);

  const pendingDevices = useMemo(
    () => devices.filter((d) => d.status === 'pending'),
    [devices]
  );

  const filteredAudit = useMemo(() => {
    const q = auditFilter.trim().toLowerCase();
    if (!q) return auditEvents;
    return auditEvents.filter((ev) =>
      [
        ev.action,
        ev.agent_name,
        ev.agent_runtime,
        ev.device_fp,
        ev.key_fp,
        ev.source_ip,
        ev.project,
        ev.transport,
        ev.payload_sha256,
      ]
        .filter(Boolean)
        .some((v) => String(v).toLowerCase().includes(q))
    );
  }, [auditEvents, auditFilter]);

  function getScope(id: string): ApprovalScope {
    return (
      scopes[id] || {
        projects: '*',
        wire_tier: 'T1',
        allow_t3: false,
      }
    );
  }

  function updateScope(id: string, patch: Partial<ApprovalScope>) {
    setScopes((prev) => ({
      ...prev,
      [id]: { ...getScope(id), ...patch },
    }));
  }

  async function handleApprove(dev: DeviceRecord) {
    const scope = getScope(dev.id);
    const projects = scope.projects
      .split(',')
      .map((s) => s.trim())
      .filter(Boolean);
    try {
      const res = await api.approveDevice(dev.id, {
        projects: projects.length > 0 ? projects : ['*'],
        wire_tier: scope.wire_tier,
        allow_t3: scope.allow_t3,
      });
      setIssuedCreds({
        deviceName: dev.device_name,
        apiKey: res.api_key,
        natsJwt: res.nats_jwt,
      });
      onNotify(`Approved device "${dev.device_name}"`, 'ok');
      await refresh();
    } catch (err) {
      onNotify(err instanceof Error ? err.message : 'Approve failed', 'error');
    }
  }

  async function handleRevoke(dev: DeviceRecord) {
    try {
      await api.revokeDevice(dev.id);
      onNotify(`Revoked device "${dev.device_name}"`, 'ok');
      await refresh();
    } catch (err) {
      onNotify(err instanceof Error ? err.message : 'Revoke failed', 'error');
    }
  }

  function saveAuthHeaders(e: Event) {
    e.preventDefault();
    setStoredAuth(apiKeyInput.trim(), deviceFpInput.trim());
    onNotify('Updated X-Skein-Key / X-Device-FP headers for dashboard requests', 'ok');
    void refresh();
  }

  return (
    <div style="display:flex;flex-direction:column;gap:16px">
      {/* Posture & Admin Header Credentials */}
      <section class="card">
        <div class="card-header">
          <div>
            <h2 class="card-title">
              Security, Device Allowlist &amp; Fingerprinted Audit
              <span
                class={`badge ${securityMode === 'strict' ? 'badge-green' : 'badge-amber'}`}
              >
                mode: {securityMode || 'open'}
              </span>
              {pendingDevices.length > 0 && (
                <span class="badge badge-rose">{pendingDevices.length} pending approval</span>
              )}
            </h2>
            <p class="card-subtitle">
              Phase-5 Trust &amp; Access Controls: Ed25519 NKeys/JWTs, device enrollment allowlist,
              `X-Skein-Key` + `X-Device-FP` HTTPS enforcement, and append-only fingerprinted audit
              logging.
            </p>
          </div>
          <button class="btn btn-sm" type="button" onClick={() => void refresh()} disabled={loading}>
            {loading ? 'Refreshing…' : '↻ Refresh'}
          </button>
        </div>

        <form onSubmit={saveAuthHeaders} class="form-grid" style="align-items:end">
          <div class="field">
            <label>Dashboard `X-Skein-Key` (for Strict Trust Mode)</label>
            <input
              class="input mono"
              type="password"
              placeholder="skn_..."
              value={apiKeyInput}
              onInput={(e) => setApiKeyInput((e.target as HTMLInputElement).value)}
            />
          </div>
          <div class="field">
            <label>Dashboard `X-Device-FP` (SHA-256 device fingerprint)</label>
            <input
              class="input mono"
              placeholder="64-char hex fingerprint"
              value={deviceFpInput}
              onInput={(e) => setDeviceFpInput((e.target as HTMLInputElement).value)}
            />
          </div>
          <div style="display:flex;gap:8px">
            <button class="btn btn-primary" type="submit">
              Save Auth Headers
            </button>
            <button
              class="btn"
              type="button"
              onClick={() => {
                setApiKeyInput('');
                setDeviceFpInput('');
                setStoredAuth('', '');
                onNotify('Cleared stored dashboard auth headers', 'info');
              }}
            >
              Clear
            </button>
          </div>
        </form>
      </section>

      {/* One-Time Issued Credentials Modal/Banner */}
      {issuedCreds && (
        <section class="card" style="border-color:var(--green)">
          <div class="card-header">
            <h3 class="card-title" style="color:var(--green)">
              ✓ Issued Credentials for {issuedCreds.deviceName}
            </h3>
            <button class="btn btn-sm" type="button" onClick={() => setIssuedCreds(null)}>
              Dismiss
            </button>
          </div>
          <div style="display:flex;flex-direction:column;gap:8px;font-size:12.5px">
            <div style="display:flex;align-items:center;gap:8px;flex-wrap:wrap">
              <strong>API Key (`X-Skein-Key`):</strong>
              <code class="mono">{issuedCreds.apiKey}</code>
              <button
                class="btn btn-sm"
                type="button"
                onClick={async () => {
                  await copyText(issuedCreds.apiKey);
                  onNotify('Copied API key', 'ok');
                }}
              >
                Copy Key
              </button>
            </div>
            {issuedCreds.natsJwt && (
              <div style="display:flex;align-items:center;gap:8px;flex-wrap:wrap">
                <strong>NATS JWT:</strong>
                <code class="mono" style="word-break:break-all">
                  {issuedCreds.natsJwt.slice(0, 64)}…
                </code>
                <button
                  class="btn btn-sm"
                  type="button"
                  onClick={async () => {
                    await copyText(issuedCreds.natsJwt);
                    onNotify('Copied NATS JWT', 'ok');
                  }}
                >
                  Copy JWT
                </button>
              </div>
            )}
          </div>
        </section>
      )}

      {/* Pending Devices Approval Queue */}
      <section class="card">
        <div class="card-header">
          <div>
            <h3 class="card-title">
              Pending Devices ({pendingDevices.length})
            </h3>
            <p class="card-subtitle">
              Workstations requesting access via `skein enroll` wait here until approved with project
              &amp; wire-tier scope or revoked.
            </p>
          </div>
        </div>

        {pendingDevices.length === 0 ? (
          <div class="empty-state">No pending device enrollment requests.</div>
        ) : (
          <div class="task-list">
            {pendingDevices.map((dev) => {
              const sc = getScope(dev.id);
              return (
                <div class="msg-item" key={dev.id}>
                  <div class="msg-head">
                    <div style="display:flex;align-items:center;gap:8px;flex-wrap:wrap">
                      <span style="font-weight:700">{dev.device_name}</span>
                      <span class="badge">{dev.agent_runtime}</span>
                      <span class="badge badge-amber">pending</span>
                    </div>
                    <span class="mono" style="font-size:11px;color:var(--text-dim)">
                      fp:{dev.device_fp.slice(0, 16)}… · {formatTimeAgo(dev.created_at)}
                    </span>
                  </div>

                  {dev.public_nkey && (
                    <div class="mono" style="font-size:11px;color:var(--text-muted);margin-bottom:8px">
                      NKey: {dev.public_nkey}
                    </div>
                  )}

                  <div class="composer-row" style="justify-content:space-between">
                    <div class="composer-row">
                      <input
                        class="input mono"
                        style="width:160px"
                        placeholder="Projects (* or a,b)"
                        value={sc.projects}
                        onInput={(e) =>
                          updateScope(dev.id, { projects: (e.target as HTMLInputElement).value })
                        }
                      />
                      <select
                        class="select"
                        value={sc.wire_tier}
                        onChange={(e) =>
                          updateScope(dev.id, {
                            wire_tier: (e.target as HTMLSelectElement).value as WireTier,
                          })
                        }
                      >
                        <option value="T0">T0 SIGIL</option>
                        <option value="T1">T1 TERSE</option>
                        <option value="T2">T2 COMPACT</option>
                        <option value="T3">T3 FULL</option>
                      </select>
                      <label style="display:inline-flex;align-items:center;gap:5px;font-size:12px">
                        <input
                          type="checkbox"
                          checked={sc.allow_t3}
                          onChange={(e) =>
                            updateScope(dev.id, {
                              allow_t3: (e.target as HTMLInputElement).checked,
                            })
                          }
                        />
                        allow_t3
                      </label>
                    </div>

                    <div style="display:flex;gap:6px">
                      <button
                        class="btn btn-sm btn-primary"
                        type="button"
                        onClick={() => void handleApprove(dev)}
                      >
                        Approve &amp; Issue Key
                      </button>
                      <button
                        class="btn btn-sm btn-danger"
                        type="button"
                        onClick={() => void handleRevoke(dev)}
                      >
                        Deny / Revoke
                      </button>
                    </div>
                  </div>
                </div>
              );
            })}
          </div>
        )}
      </section>

      {/* All Devices Table */}
      <section class="card">
        <div class="card-header">
          <h3 class="card-title">Enrolled &amp; Revoked Devices ({devices.length})</h3>
        </div>
        {devices.length === 0 ? (
          <div class="empty-state">No devices enrolled yet.</div>
        ) : (
          <div class="table-wrap">
            <table class="data-table">
              <thead>
                <tr>
                  <th>Device</th>
                  <th>Status</th>
                  <th>Fingerprint (`X-Device-FP`)</th>
                  <th>Scope</th>
                  <th>Tier</th>
                  <th>Actions</th>
                </tr>
              </thead>
              <tbody>
                {devices.map((d) => (
                  <tr key={d.id}>
                    <td>
                      <div style="font-weight:700">{d.device_name}</div>
                      <div class="mono" style="font-size:11px;color:var(--text-muted)">
                        {d.agent_runtime}
                      </div>
                    </td>
                    <td>
                      <span
                        class={`badge ${
                          d.status === 'approved'
                            ? 'badge-green'
                            : d.status === 'revoked'
                            ? 'badge-rose'
                            : 'badge-amber'
                        }`}
                      >
                        {d.status}
                      </span>
                    </td>
                    <td class="mono" style="font-size:11.5px">
                      {d.device_fp.slice(0, 18)}…
                    </td>
                    <td class="mono" style="font-size:12px">
                      {(d.projects || ['*']).join(', ')}
                    </td>
                    <td>
                      <span class="badge">{d.wire_tier || 'T1'}</span>
                      {d.allow_t3 && <span class="badge badge-amber"> T3</span>}
                    </td>
                    <td>
                      <div style="display:flex;gap:5px">
                        {d.status !== 'approved' && (
                          <button
                            class="btn btn-sm btn-primary"
                            type="button"
                            onClick={() => void handleApprove(d)}
                          >
                            Approve
                          </button>
                        )}
                        {d.status !== 'revoked' && (
                          <button
                            class="btn btn-sm btn-danger"
                            type="button"
                            onClick={() => void handleRevoke(d)}
                          >
                            Revoke
                          </button>
                        )}
                      </div>
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        )}
      </section>

      {/* Fingerprinted Audit Log */}
      <section class="card">
        <div class="card-header">
          <div>
            <h3 class="card-title">Fingerprinted Audit Log ({filteredAudit.length})</h3>
            <p class="card-subtitle">
              Append-only trail of auth, device enrollment, guardrail trips, task claims, scratch,
              and memory actions.
            </p>
          </div>
          <div style="display:flex;gap:8px;align-items:center;flex-wrap:wrap">
            <input
              class="input"
              style="width:200px"
              placeholder="Filter action, agent, fp, IP…"
              value={auditFilter}
              onInput={(e) => setAuditFilter((e.target as HTMLInputElement).value)}
            />
            <button
              class={`btn btn-sm ${auditScopeAll ? 'btn-primary' : ''}`}
              type="button"
              onClick={() => setAuditScopeAll(!auditScopeAll)}
            >
              {auditScopeAll ? 'Scope: All Projects' : `Scope: ${project}`}
            </button>
          </div>
        </div>

        {filteredAudit.length === 0 ? (
          <div class="empty-state">No audit events recorded yet.</div>
        ) : (
          <div class="table-wrap">
            <table class="data-table">
              <thead>
                <tr>
                  <th>UTC Timestamp</th>
                  <th>Action</th>
                  <th>Agent / Runtime</th>
                  <th>Device / Key FP</th>
                  <th>Transport / IP</th>
                  <th>Project</th>
                  <th>Payload / Tokens</th>
                </tr>
              </thead>
              <tbody>
                {filteredAudit.map((ev, idx) => (
                  <tr key={String(ev.id ?? idx)}>
                    <td class="mono" style="font-size:11.5px;white-space:nowrap">
                      {ev.timestamp_utc}
                    </td>
                    <td>
                      <span
                        class={`badge ${
                          ev.action.includes('deny') ||
                          ev.action.includes('revoke') ||
                          ev.action.includes('reject') ||
                          ev.action.includes('circuit')
                            ? 'badge-rose'
                            : 'badge-accent'
                        }`}
                      >
                        {ev.action}
                      </span>
                    </td>
                    <td>
                      <div style="font-weight:600">{ev.agent_name || ev.user_id || '—'}</div>
                      {ev.agent_runtime && (
                        <div class="mono" style="font-size:11px;color:var(--text-dim)">
                          {ev.agent_runtime}
                        </div>
                      )}
                    </td>
                    <td class="mono" style="font-size:11px">
                      {ev.device_fp ? <div>dev:{ev.device_fp.slice(0, 12)}</div> : null}
                      {ev.key_fp ? <div>key:{ev.key_fp.slice(0, 12)}</div> : null}
                      {!ev.device_fp && !ev.key_fp ? '—' : null}
                    </td>
                    <td class="mono" style="font-size:11.5px">
                      <div>{ev.transport || 'http'}</div>
                      <div style="color:var(--text-dim)">{ev.source_ip || '—'}</div>
                    </td>
                    <td class="mono" style="font-size:12px">
                      {ev.project || '*'}
                    </td>
                    <td class="mono" style="font-size:11px">
                      {ev.payload_sha256 ? <div>sha:{ev.payload_sha256.slice(0, 10)}</div> : null}
                      <div>
                        {typeof ev.bytes === 'number' ? formatBytes(ev.bytes) : '0 B'}
                        {typeof ev.tokens === 'number' ? ` · ${ev.tokens}t` : ''}
                      </div>
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        )}
      </section>
    </div>
  );
}
