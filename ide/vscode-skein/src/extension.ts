import * as http from 'http';
import * as https from 'https';
import * as vscode from 'vscode';

interface MetricsBuckets {
  wire_compression: number;
  snapshot_sync: number;
  byom_memory_offload: number;
  scratch_offload: number;
}

interface MetricsSnapshot {
  connected: boolean;
  transport: string;
  project: string;
  tokens_actual: number;
  tokens_baseline: number;
  tokens_saved: number;
  saved_pct: number;
  estimated_usd_saved: number;
  buckets: MetricsBuckets;
  polls_avoided: number;
  byom_provider: string;
  byom_model: string;
  primary_quota_mem_tokens: number;
  scratch_used_bytes: number;
  scratch_max_bytes: number;
  tasks_done: number;
  tasks_total: number;
}

function fmtTok(n: number): string {
  if (n >= 1_000_000) return `${(n / 1_000_000).toFixed(2)}M`;
  if (n >= 10_000) return `${(n / 1_000).toFixed(1)}k`;
  if (n >= 1_000) return `${(n / 1_000).toFixed(2)}k`;
  return String(Math.round(n));
}

function fmtBytes(b: number): string {
  const gib = 1024 ** 3;
  const mib = 1024 ** 2;
  if (b >= gib) return `${(b / gib).toFixed(2)} GiB`;
  if (b >= mib) return `${(b / mib).toFixed(1)} MiB`;
  return `${Math.max(0, Math.round(b / 1024))} KiB`;
}

function getConfig() {
  const cfg = vscode.workspace.getConfiguration('skein');
  const hubUrl = (cfg.get<string>('hubUrl') || 'http://127.0.0.1:8787').replace(/\/+$/, '');
  const telemetryUrl = (cfg.get<string>('telemetryUrl') || hubUrl).replace(/\/+$/, '');
  const project = (cfg.get<string>('project') || '').trim();
  const apiKey = (cfg.get<string>('apiKey') || '').trim();
  const deviceFp = (cfg.get<string>('deviceFp') || '').trim();
  return { hubUrl, telemetryUrl, project, apiKey, deviceFp };
}

function fetchMetrics(url: string, headers: Record<string, string>): Promise<MetricsSnapshot> {
  return new Promise((resolve, reject) => {
    const client = url.startsWith('https:') ? https : http;
    const req = client.get(url, { headers, timeout: 4000 }, (res) => {
      if ((res.statusCode || 500) >= 400) {
        res.resume();
        reject(new Error(`HTTP ${res.statusCode}`));
        return;
      }
      let body = '';
      res.setEncoding('utf8');
      res.on('data', (chunk) => (body += chunk));
      res.on('end', () => {
        try {
          resolve(JSON.parse(body) as MetricsSnapshot);
        } catch (err) {
          reject(err);
        }
      });
    });
    req.on('error', reject);
    req.on('timeout', () => {
      req.destroy(new Error('timeout'));
    });
  });
}

function renderStatus(item: vscode.StatusBarItem, m: MetricsSnapshot | null, hubUrl: string): void {
  if (!m) {
    item.text = '⚡ Skein: offline';
    item.tooltip = new vscode.MarkdownString(
      `**Skein Hub unreachable** (\`${hubUrl}\`)\n\nStart with \`skein up\` or click to open dashboard.`
    );
    return;
  }

  const tasks = m.tasks_total > 0 ? ` · ${m.tasks_done}/${m.tasks_total} tasks` : '';
  item.text = `⚡ Skein: Saved ${fmtTok(m.tokens_saved)} tok${tasks}`;

  const b = m.buckets || {
    wire_compression: 0,
    snapshot_sync: 0,
    byom_memory_offload: 0,
    scratch_offload: 0,
  };
  const md = new vscode.MarkdownString(undefined, true);
  md.isTrusted = false;
  md.appendMarkdown(`### ⚡ Skein — Interwoven Agent Context\n\n`);
  md.appendMarkdown(
    `**Saved:** \`${fmtTok(m.tokens_saved)} tok\` (**${m.saved_pct.toFixed(1)}%** · ~$${m.estimated_usd_saved.toFixed(2)}) · Transport: \`${m.transport || 'nats'}\`\n\n`
  );
  md.appendMarkdown(`| Savings Bucket | Tokens Saved |\n| :--- | ---: |\n`);
  md.appendMarkdown(`| Wire Compression (T0–T3) | \`${fmtTok(b.wire_compression)}\` |\n`);
  md.appendMarkdown(`| KV Snapshot vs. Replay | \`${fmtTok(b.snapshot_sync)}\` |\n`);
  md.appendMarkdown(`| BYOM Memory Offload | \`${fmtTok(b.byom_memory_offload)}\` |\n`);
  md.appendMarkdown(`| Scratch Pool Offload | \`${fmtTok(b.scratch_offload)}\` |\n\n`);
  md.appendMarkdown(
    `**Memory:** \`${m.byom_provider}/${m.byom_model}\` (**${m.primary_quota_mem_tokens} primary quota tok**)  \n`
  );
  md.appendMarkdown(
    `**Scratch Pool:** \`${fmtBytes(m.scratch_used_bytes)} / ${fmtBytes(m.scratch_max_bytes)}\` · **Polls avoided:** \`${m.polls_avoided}\`  \n`
  );
  md.appendMarkdown(`\n*Click to open Skein Web Dashboard (${hubUrl})*`);
  item.tooltip = md;
}

export function activate(context: vscode.ExtensionContext): void {
  const item = vscode.window.createStatusBarItem(vscode.StatusBarAlignment.Right, 100);
  item.command = 'skein.openDashboard';
  item.text = '⚡ Skein: connecting…';
  item.show();

  let ws: WebSocket | null = null;
  let timer: NodeJS.Timeout | null = null;
  let disposed = false;

  const refresh = async () => {
    const { hubUrl, telemetryUrl, project, apiKey, deviceFp } = getConfig();
    const path = project ? `/api/v1/projects/${encodeURIComponent(project)}/metrics` : '/api/v1/metrics';
    const headers: Record<string, string> = {};
    if (apiKey) headers['X-Skein-Key'] = apiKey;
    if (deviceFp) headers['X-Device-FP'] = deviceFp;
    try {
      const snap = await fetchMetrics(`${telemetryUrl}${path}`, headers);
      renderStatus(item, snap, hubUrl);
    } catch {
      renderStatus(item, null, hubUrl);
    }
  };

  const connectWs = () => {
    if (disposed || typeof WebSocket === 'undefined') return;
    const { hubUrl, telemetryUrl, project, apiKey, deviceFp } = getConfig();
    const wsUrl = `${telemetryUrl.replace(/^http/, 'ws')}/ws${
      project ? `?project=${encodeURIComponent(project)}` : ''
    }`;
    try {
      ws?.close();
      // WebSocket has no headers, so the Hub reads the key from a subprotocol (hex, to be a valid token).
      const parts = [apiKey, deviceFp].filter(Boolean).map((v) => Buffer.from(v).toString('hex'));
      ws = new WebSocket(wsUrl, apiKey ? ['skein', `skein-auth.${parts.join('.')}`] : []);
      ws.onmessage = (evt) => {
        try {
          const env = JSON.parse(String(evt.data)) as { type?: string; data?: MetricsSnapshot };
          if (env.type === 'metrics' && env.data) renderStatus(item, env.data, hubUrl);
          else if (env.type === 'task' || env.type === 'message') void refresh();
        } catch {
          // ignore non-JSON keepalive
        }
      };
      ws.onclose = () => {
        if (!disposed) setTimeout(connectWs, 5000);
      };
      ws.onerror = () => ws?.close();
    } catch {
      // HTTP fallback timer handles updates when WS is unavailable
    }
  };

  const openCmd = vscode.commands.registerCommand('skein.openDashboard', () => {
    const { hubUrl, project } = getConfig();
    const target = project ? `${hubUrl}/?project=${encodeURIComponent(project)}` : hubUrl;
    void vscode.env.openExternal(vscode.Uri.parse(target));
  });

  const refreshCmd = vscode.commands.registerCommand('skein.refreshMetrics', () => void refresh());
  const cfgWatcher = vscode.workspace.onDidChangeConfiguration((e) => {
    if (e.affectsConfiguration('skein')) {
      void refresh();
      connectWs();
    }
  });

  void refresh();
  connectWs();
  timer = setInterval(() => void refresh(), 15_000);

  context.subscriptions.push(item, openCmd, refreshCmd, cfgWatcher, {
    dispose: () => {
      disposed = true;
      if (timer) clearInterval(timer);
      ws?.close();
    },
  });
}

export function deactivate(): void {
  // Resources cleaned up via context.subscriptions
}
