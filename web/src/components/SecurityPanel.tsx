import { useEffect, useMemo, useState } from 'preact/hooks';
import { api, getStoredAuth, setStoredAuth } from '../api';
import type { AuditEvent, DeviceRecord, WireTier } from '../types';
import { copyText, formatBytes, formatTimeAgo } from '../utils';
import { ConfirmButton } from './ui';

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
      onNotify(`${dev.device_name} may connect now`, 'ok');
      await refresh();
    } catch (err) {
      onNotify(err instanceof Error ? err.message : 'Could not approve it', 'error');
    }
  }

  async function handleRevoke(dev: DeviceRecord) {
    try {
      await api.revokeDevice(dev.id);
      onNotify(`${dev.device_name} can no longer connect`, 'ok');
      await refresh();
    } catch (err) {
      onNotify(err instanceof Error ? err.message : 'Could not remove it', 'error');
    }
  }

  function saveAuthHeaders(e: Event) {
    e.preventDefault();
    setStoredAuth(apiKeyInput.trim(), deviceFpInput.trim());
    onNotify('Saved the key for this browser', 'ok');
    void refresh();
  }

  return (
    <div style="display:flex;flex-direction:column;gap:16px">
      {/* Posture & Admin Header Credentials */}
      <section class="card">
        <div class="card-header">
          <div>
            <h2 class="card-title">Who can use this Skein</h2>
            <p class="card-subtitle">
              {securityMode === 'strict' ? (
                'Every computer and browser needs a key.'
              ) : (
                <>
                  Anyone on your network can use this Skein without a key. Start it with <code>--strict</code> to
                  ask for one.
                </>
              )}
            </p>
          </div>
          <button class="btn btn-sm" type="button" onClick={() => void refresh()} disabled={loading}>
            {loading ? 'Refreshing…' : 'Refresh'}
          </button>
        </div>

        <form onSubmit={saveAuthHeaders} class="form-grid" style="align-items:end">
          <div class="field">
            <label>Key for this browser</label>
            <input
              class="input mono"
              type="password"
              placeholder="skn_..."
              value={apiKeyInput}
              onInput={(e) => setApiKeyInput((e.target as HTMLInputElement).value)}
            />
          </div>
          <div class="field">
            <label>Fingerprint of this device</label>
            <input
              class="input mono"
              placeholder="64 characters"
              value={deviceFpInput}
              onInput={(e) => setDeviceFpInput((e.target as HTMLInputElement).value)}
            />
          </div>
          <div style="display:flex;gap:8px">
            <button class="btn btn-primary" type="submit">
              Save
            </button>
            <button
              class="btn"
              type="button"
              onClick={() => {
                setApiKeyInput('');
                setDeviceFpInput('');
                setStoredAuth('', '');
                onNotify('Removed the key from this browser', 'info');
              }}
            >
              Remove
            </button>
          </div>
        </form>
      </section>

      {/* One-Time Issued Credentials Modal/Banner */}
      {issuedCreds && (
        <section class="card">
          <div class="card-header">
            <h3 class="card-title">
              Key for {issuedCreds.deviceName}. Copy it now, it is shown once.
            </h3>
            <button class="btn btn-sm" type="button" onClick={() => setIssuedCreds(null)}>
              Done
            </button>
          </div>
          <div style="display:flex;flex-direction:column;gap:8px;font-size:12.5px">
            <div style="display:flex;align-items:center;gap:8px;flex-wrap:wrap">
              <strong>Key</strong>
              <code class="mono">{issuedCreds.apiKey}</code>
              <button
                class="btn btn-sm"
                type="button"
                onClick={async () => {
                  await copyText(issuedCreds.apiKey);
                  onNotify('Copied the key', 'ok');
                }}
              >
                Copy
              </button>
            </div>
            {issuedCreds.natsJwt && (
              <div style="display:flex;align-items:center;gap:8px;flex-wrap:wrap">
                <strong>Token for NATS</strong>
                <code class="mono" style="word-break:break-all">
                  {issuedCreds.natsJwt.slice(0, 64)}…
                </code>
                <button
                  class="btn btn-sm"
                  type="button"
                  onClick={async () => {
                    await copyText(issuedCreds.natsJwt);
                    onNotify('Copied the token', 'ok');
                  }}
                >
                  Copy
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
            <h3 class="card-title">Computers asking for access</h3>
            <p class="card-subtitle">
              A computer appears here after <code>skein enroll</code>. Agents you connect from a project need no
              approval.
            </p>
          </div>
        </div>

        {pendingDevices.length === 0 ? (
          <div class="empty-state">Nobody is asking.</div>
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

                    </div>
                    <span class="mono" style="font-size:11px;color:var(--text-dim)">
                      {dev.device_fp.slice(0, 16)}, {formatTimeAgo(dev.created_at)}
                    </span>
                  </div>

                  {dev.public_nkey && (
                    <div class="mono" style="font-size:11px;color:var(--text-muted);margin-bottom:8px">
                      {dev.public_nkey}
                    </div>
                  )}

                  <div class="composer-row" style="justify-content:space-between">
                    <div class="composer-row">
                      <input
                        class="input mono"
                        style="width:160px"
                        aria-label="Projects, separated by commas. A star means all."
                        placeholder="Projects, * for all"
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
                        <option value="T0">80 characters</option>
                        <option value="T1">280 characters</option>
                        <option value="T2">800 characters</option>
                        <option value="T3">8,000 characters</option>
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
                        Allow long messages
                      </label>
                    </div>

                    <div style="display:flex;gap:6px">
                      <button
                        class="btn btn-sm btn-primary"
                        type="button"
                        onClick={() => void handleApprove(dev)}
                      >
                        Approve
                      </button>
                      <button
                        class="btn btn-sm btn-danger"
                        type="button"
                        onClick={() => void handleRevoke(dev)}
                      >
                        Refuse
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
          <h3 class="card-title">Computers and agents</h3>
        </div>
        {devices.length === 0 ? (
          <div class="empty-state">Nobody has a key yet.</div>
        ) : (
          <div class="table-wrap">
            <table class="data-table">
              <thead>
                <tr>
                  <th>Name</th>
                  <th>Status</th>
                  <th>Fingerprint</th>
                  <th>Projects</th>
                  <th>Longest message</th>
                  <th><span class="visually-hidden">Actions</span></th>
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
                      {d.allow_t3 ? 'Long' : { T0: '80', T1: '280', T2: '800', T3: '8,000' }[d.wire_tier || 'T1']}
                    </td>
                    <td>
                      <div style="display:flex;gap:5px">
                        {d.status !== 'approved' && !d.device_fp.startsWith('agent:') && (
                          <button
                            class="btn btn-sm btn-primary"
                            type="button"
                            onClick={() => void handleApprove(d)}
                          >
                            Approve
                          </button>
                        )}
                        {d.status !== 'revoked' && (
                          <ConfirmButton
                            label="Remove access"
                            ask="It then needs a new key."
                            onConfirm={() => void handleRevoke(d)}
                          />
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
            <h3 class="card-title">Audit log</h3>
            <p class="card-subtitle">
              Sign-ins, approvals, refusals and changes. Entries cannot be edited.
            </p>
          </div>
          <div style="display:flex;gap:8px;align-items:center;flex-wrap:wrap">
            <input
              class="input"
              style="width:200px"
              aria-label="Search the audit log"
              placeholder="Search"
              value={auditFilter}
              onInput={(e) => setAuditFilter((e.target as HTMLInputElement).value)}
            />
            <button
              class="btn btn-sm"
              type="button"
              onClick={() => setAuditScopeAll(!auditScopeAll)}
            >
              {auditScopeAll ? 'Show only this project' : 'Show all projects'}
            </button>
          </div>
        </div>

        {filteredAudit.length === 0 ? (
          <div class="empty-state">Nothing recorded yet.</div>
        ) : (
          <div class="table-wrap">
            <table class="data-table">
              <thead>
                <tr>
                  <th>Time (UTC)</th>
                  <th>Action</th>
                  <th>Who</th>
                  <th>Computer and key</th>
                  <th>From</th>
                  <th>Project</th>
                  <th>Size</th>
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
                            : ''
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
                      {ev.device_fp ? <div>{ev.device_fp.slice(0, 12)}</div> : null}
                      {ev.key_fp ? <div>{ev.key_fp.slice(0, 12)}</div> : null}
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
                      {ev.payload_sha256 ? <div>{ev.payload_sha256.slice(0, 10)}</div> : null}
                      <div>
                        {typeof ev.bytes === 'number' ? formatBytes(ev.bytes) : '0 B'}
                        {typeof ev.tokens === 'number' ? `, ${ev.tokens} tokens` : ''}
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
