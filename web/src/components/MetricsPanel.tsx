import type { MetricsSnapshot } from '../types';
import { formatBytes, formatTokens, formatUsd } from '../utils';

interface MetricsPanelProps {
  metrics: MetricsSnapshot | null;
}

const BUCKET_META = [
  {
    key: 'wire_compression' as const,
    label: 'Wire Compression (T0–T3 Guardrails)',
    color: '#38bdf8',
  },
  {
    key: 'snapshot_sync' as const,
    label: 'KV Snapshot Sync vs. Full Replay',
    color: '#34d399',
  },
  {
    key: 'byom_memory_offload' as const,
    label: 'BYOM Memory Offload (Anti-49% Meter)',
    color: '#a78bfa',
  },
  {
    key: 'scratch_offload' as const,
    label: 'Scratch Pool Payload Offload',
    color: '#fbbf24',
  },
];

export function MetricsPanel({ metrics }: MetricsPanelProps) {
  const actual = metrics?.tokens_actual ?? 0;
  const baseline = metrics?.tokens_baseline ?? 0;
  const saved = metrics?.tokens_saved ?? 0;
  const savedPct = metrics?.saved_pct ?? 0;
  const usd = metrics?.estimated_usd_saved ?? 0;
  const pollsAvoided = metrics?.polls_avoided ?? 0;
  const primaryMemTok = metrics?.primary_quota_mem_tokens ?? 0;
  const buckets = metrics?.buckets ?? {
    wire_compression: 0,
    snapshot_sync: 0,
    byom_memory_offload: 0,
    scratch_offload: 0,
  };

  const bucketTotal = Math.max(
    1,
    buckets.wire_compression +
      buckets.snapshot_sync +
      buckets.byom_memory_offload +
      buckets.scratch_offload
  );

  const baselineScale = Math.max(1, baseline, actual + saved);
  const actualBarPct = Math.min(100, (actual / baselineScale) * 100);
  const savedBarPct = Math.min(100, (saved / baselineScale) * 100);

  const agents = Object.entries(metrics?.by_agent ?? {}).sort(
    (a, b) => b[1].tokens_saved - a[1].tokens_saved
  );

  return (
    <div style="display:flex;flex-direction:column;gap:16px">
      {/* Top KPI Odometer Strip */}
      <div class="kpi-grid">
        <div class="kpi-card">
          <div class="kpi-label">Total Tokens Saved</div>
          <div class="kpi-value" style="color:var(--green)">
            {formatTokens(saved)}
          </div>
          <div class="kpi-sub">
            {savedPct.toFixed(1)}% cut vs {formatTokens(baseline)} baseline
          </div>
        </div>

        <div class="kpi-card">
          <div class="kpi-label">Estimated API Value Saved</div>
          <div class="kpi-value" style="color:var(--accent)">
            {formatUsd(usd)}
          </div>
          <div class="kpi-sub">Actual wire burn: {formatTokens(actual)} tok</div>
        </div>

        <div class="kpi-card">
          <div class="kpi-label">Primary Quota Memory Burn</div>
          <div
            class="kpi-value"
            style={{ color: primaryMemTok === 0 ? 'var(--green)' : 'var(--rose)' }}
          >
            {formatTokens(primaryMemTok)} tok
          </div>
          <div class="kpi-sub">
            BYOM: {metrics?.byom_provider || 'ollama'} ({metrics?.byom_model || 'qwen3:4b'})
          </div>
        </div>

        <div class="kpi-card">
          <div class="kpi-label">Zero-Poll Cycles Avoided</div>
          <div class="kpi-value">{pollsAvoided.toLocaleString()}</div>
          <div class="kpi-sub">
            Transport: {metrics?.transport || 'nats'} · Scratch:{' '}
            {formatBytes(metrics?.scratch_used_bytes)} / {formatBytes(metrics?.scratch_max_bytes)}
          </div>
        </div>
      </div>

      {/* Primary Quota Burn Avoided Chart */}
      <section class="card">
        <div class="card-header">
          <div>
            <h2 class="card-title">Primary Quota Burn Avoided</h2>
            <p class="card-subtitle">
              Auditable local BPE token accounting comparing baseline agent chatter &amp; stock
              memory burn against Skein actuals.
            </p>
          </div>
          <span class="badge badge-green">
            {primaryMemTok === 0 ? '✓ 0% Primary Quota Burn' : `⚠ ${primaryMemTok} Primary Mem Tok`}
          </span>
        </div>

        {/* SVG Comparative Burn Chart */}
        <svg
          viewBox="0 0 760 156"
          style="width:100%;height:auto;display:block;margin-bottom:14px"
          role="img"
          aria-label="Primary Quota Burn Avoided Chart"
        >
          {/* Baseline Bar */}
          <text x="0" y="20" fill="var(--text-muted)" font-size="12" font-weight="600">
            Baseline (v1 Verbose + Full Replay + Stock Memory)
          </text>
          <text
            x="760"
            y="20"
            text-anchor="end"
            fill="var(--text)"
            font-size="12"
            font-family="var(--font-mono)"
          >
            {formatTokens(baseline)} tok
          </text>
          <rect
            x="0"
            y="28"
            width="760"
            height="22"
            rx="6"
            fill="var(--bg-subtle)"
            stroke="var(--border)"
          />
          <rect x="0" y="28" width="760" height="22" rx="6" fill="rgba(251, 113, 133, 0.35)" />

          {/* Skein Actual + Avoided Split Bar */}
          <text x="0" y="76" fill="var(--text-muted)" font-size="12" font-weight="600">
            Skein Actual vs. Avoided Burn
          </text>
          <text
            x="760"
            y="76"
            text-anchor="end"
            fill="var(--green)"
            font-size="12"
            font-family="var(--font-mono)"
          >
            {formatTokens(actual)} actual · {formatTokens(saved)} avoided ({savedPct.toFixed(1)}%)
          </text>
          <rect
            x="0"
            y="84"
            width="760"
            height="26"
            rx="6"
            fill="var(--bg-subtle)"
            stroke="var(--border)"
          />
          <rect
            x="0"
            y="84"
            width={Math.max(4, (actualBarPct / 100) * 760)}
            height="26"
            rx="6"
            fill="#fb7185"
          />
          <rect
            x={Math.min(756, (actualBarPct / 100) * 760)}
            y="84"
            width={Math.max(0, (savedBarPct / 100) * 760)}
            height="26"
            rx="6"
            fill="#34d399"
          />

          {/* 4-Bucket Stacked Breakdown Bar */}
          <text x="0" y="132" fill="var(--text-muted)" font-size="11.5" font-weight="600">
            4 Auditable Savings Buckets Composition
          </text>
          {(() => {
            let offset = 0;
            return BUCKET_META.map((b) => {
              const val = buckets[b.key] || 0;
              const width = (val / bucketTotal) * 760;
              const x = offset;
              offset += width;
              return (
                <rect
                  key={b.key}
                  x={x}
                  y="140"
                  width={Math.max(0, width)}
                  height="12"
                  rx="3"
                  fill={b.color}
                >
                  <title>
                    {b.label}: {formatTokens(val)} tok
                  </title>
                </rect>
              );
            });
          })()}
        </svg>

        {/* Bucket Breakdown Legend */}
        <div class="kpi-grid" style="margin-bottom:0">
          {BUCKET_META.map((b) => {
            const val = buckets[b.key] || 0;
            const share = saved > 0 ? ((val / bucketTotal) * 100).toFixed(1) : '0.0';
            return (
              <div class="kpi-card" key={b.key}>
                <div style="display:flex;align-items:center;gap:7px">
                  <span
                    style={{
                      width: '10px',
                      height: '10px',
                      borderRadius: '3px',
                      background: b.color,
                      display: 'inline-block',
                    }}
                  />
                  <span class="kpi-label">{b.label}</span>
                </div>
                <div class="kpi-value" style="font-size:19px">
                  {formatTokens(val)}
                </div>
                <div class="kpi-sub">{share}% of saved tokens</div>
              </div>
            );
          })}
        </div>
      </section>

      {/* Per-Agent Efficiency Breakdown */}
      <section class="card">
        <div class="card-header">
          <div>
            <h2 class="card-title">Per-Agent Efficiency Breakdown</h2>
            <p class="card-subtitle">
              Real-time token burn vs. guardrail savings tracked per agent identity.
            </p>
          </div>
          <span class="badge">{agents.length} tracked agents</span>
        </div>

        {agents.length === 0 ? (
          <div class="empty-state">No per-agent metrics recorded yet.</div>
        ) : (
          <div class="table-wrap">
            <table class="data-table">
              <thead>
                <tr>
                  <th>Agent</th>
                  <th>Messages</th>
                  <th>Actual Tokens</th>
                  <th>Tokens Saved</th>
                  <th>Avg Tok / Msg</th>
                  <th style="min-width:170px">Savings Efficiency</th>
                </tr>
              </thead>
              <tbody>
                {agents.map(([agent, stat]) => {
                  const total = stat.tokens_actual + stat.tokens_saved;
                  const eff = total > 0 ? (stat.tokens_saved / total) * 100 : 0;
                  const avg = stat.messages > 0 ? Math.round(stat.tokens_actual / stat.messages) : 0;
                  return (
                    <tr key={agent}>
                      <td style="font-weight:700">{agent}</td>
                      <td class="mono">{stat.messages}</td>
                      <td class="mono">{formatTokens(stat.tokens_actual)}</td>
                      <td class="mono" style="color:var(--green);font-weight:700">
                        {formatTokens(stat.tokens_saved)}
                      </td>
                      <td class="mono">{avg}</td>
                      <td>
                        <div style="display:flex;align-items:center;gap:8px">
                          <div class="progress-track" style="flex:1">
                            <div class="progress-fill" style={{ width: `${eff.toFixed(1)}%` }} />
                          </div>
                          <span class="mono" style="font-size:11.5px;min-width:44px">
                            {eff.toFixed(1)}%
                          </span>
                        </div>
                      </td>
                    </tr>
                  );
                })}
              </tbody>
            </table>
          </div>
        )}
      </section>
    </div>
  );
}
