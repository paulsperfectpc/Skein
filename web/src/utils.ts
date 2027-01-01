import type { AgentRuntime, BackupContents, TaskStatus, WireTier } from './types';

export const TIER_LIMITS: Record<WireTier, { name: string; maxChars: number; color: string }> = {
  T0: { name: 'SIGIL', maxChars: 80, color: 'tier-t0' },
  T1: { name: 'TERSE', maxChars: 280, color: 'tier-t1' },
  T2: { name: 'COMPACT', maxChars: 800, color: 'tier-t2' },
  T3: { name: 'FULL', maxChars: 8000, color: 'tier-t3' },
};

export interface RuntimeCatalogItem {
  id: AgentRuntime;
  label: string;
  short: string;
  color: string;
  surfaceHint: string;
  tagline: string;
}

export const AGENT_CATALOG: RuntimeCatalogItem[] = [
  {
    id: 'claude',
    label: 'Claude Code / Desktop',
    short: 'Claude',
    color: '#e08a6b',
    surfaceHint: 'CLI + GUI App',
    tagline: 'Hooks + statusLine + .claude/skills/',
  },
  {
    id: 'gemini',
    label: 'Gemini / Antigravity',
    short: 'Gemini',
    color: '#5b8def',
    surfaceHint: 'CLI + App + IDE',
    tagline: 'Antigravity MCP + .gemini/skills/',
  },
  {
    id: 'codex',
    label: 'Codex CLI / App',
    short: 'Codex',
    color: '#3fb58f',
    surfaceHint: 'CLI + GUI App',
    tagline: 'AGENTS.md + Streamable HTTP /mcp',
  },
  {
    id: 'opencode',
    label: 'OpenCode',
    short: 'OpenCode',
    color: '#b48cf2',
    surfaceHint: 'CLI + TUI',
    tagline: 'Native AGENTS.md + .agents/skills/',
  },
  {
    id: 'cursor',
    label: 'Grok Build',
    short: 'Grok Build',
    color: '#d6a84b',
    surfaceHint: 'IDE',
    tagline: 'Formerly Cursor. HTTP /mcp + IDE status-bar pill',
  },
  {
    id: 'windsurf',
    label: 'Windsurf',
    short: 'Windsurf',
    color: '#d77fb4',
    surfaceHint: 'IDE',
    tagline: 'HTTP /mcp + IDE status-bar pill',
  },
  {
    id: 'vscode',
    label: 'VS Code',
    short: 'VS Code',
    color: '#4aa8d8',
    surfaceHint: 'IDE',
    tagline: 'HTTP /mcp + IDE status-bar pill',
  },
];

export const STACK_PRESETS = [
  'Rust',
  'TypeScript',
  'Python',
  'Go',
  'React / Preact',
  'Docker',
  'SQLite',
  'PostgreSQL',
  'NATS',
];

export type AgentIconId = 'claude' | 'antigravity' | 'codex' | 'opencode' | 'grok' | 'windsurf' | 'vscode' | 'mcp';

export function runtimeMeta(runtime: string): RuntimeCatalogItem {
  const lower = (runtime || '').toLowerCase();
  // Same aliases as canonical_runtime in the Hub.
  const alias = /anthropic/.test(lower)
    ? 'claude'
    : /antigravity|neon|\bagy\b/.test(lower)
    ? 'gemini'
    : /openai|chatgpt/.test(lower)
    ? 'codex'
    : /grok/.test(lower)
    ? 'cursor'
    : lower;
  const found = AGENT_CATALOG.find((c) => alias.includes(c.id));
  if (found) return found;
  return {
    id: runtime || 'agent',
    label: runtime || 'Custom Agent',
    short: runtime || 'Agent',
    color: '#8f98a8',
    surfaceHint: 'MCP',
    tagline: 'Universal AGENTS.md + MCP',
  };
}

/** Which icon to show for a runtime (never decided by an agent's display name). */
export function agentIconId(runtime: string): AgentIconId {
  switch (runtimeMeta(runtime).id) {
    case 'claude':
      return 'claude';
    case 'gemini':
      return 'antigravity';
    case 'codex':
      return 'codex';
    case 'opencode':
      return 'opencode';
    case 'cursor':
      return 'grok';
    case 'windsurf':
      return 'windsurf';
    case 'vscode':
      return 'vscode';
    default:
      return 'mcp';
  }
}

export function slugify(raw: string): string {
  return raw
    .trim()
    .toLowerCase()
    .replace(/[^a-z0-9-_]+/g, '-')
    .replace(/^-+|-+$/g, '');
}

export const TASK_CYCLE: TaskStatus[] = ['pending', 'in_progress', 'done', 'blocked'];

export function nextTaskStatus(current: TaskStatus): TaskStatus {
  const idx = TASK_CYCLE.indexOf(current);
  return TASK_CYCLE[(idx + 1) % TASK_CYCLE.length];
}

export function formatTokens(n: number | undefined | null): string {
  const v = Number(n ?? 0);
  if (!Number.isFinite(v)) return '0';
  if (Math.abs(v) >= 1_000_000) return `${(v / 1_000_000).toFixed(2)}M`;
  if (Math.abs(v) >= 10_000) return `${(v / 1_000).toFixed(1)}k`;
  if (Math.abs(v) >= 1_000) return `${(v / 1_000).toFixed(2)}k`;
  return String(Math.round(v));
}

export function formatBytes(bytes: number | undefined | null): string {
  const v = Math.max(0, Number(bytes ?? 0));
  if (!Number.isFinite(v)) return '0 B';
  const units = ['B', 'KiB', 'MiB', 'GiB', 'TiB'];
  let idx = 0;
  let num = v;
  while (num >= 1024 && idx < units.length - 1) {
    num /= 1024;
    idx += 1;
  }
  const decimals = idx === 0 ? 0 : num >= 100 ? 0 : num >= 10 ? 1 : 2;
  return `${num.toFixed(decimals)} ${units[idx]}`;
}

/** One decimal at most. Limits for files are in MB, as hosts and Cloudflare count them. */
const megabytes = (tenths: number) => `${tenths / 10} MB`;
export const fileLimit = (limit: number) => megabytes(Math.floor(limit / 1e5));
/** The same sentence the Hub and the command line use. */
export const fileTooLarge = (bytes: number, limit: number) =>
  `This file is ${megabytes(Math.ceil(bytes / 1e5))}. Your Skein takes files up to ${fileLimit(limit)}.`;

export function formatUsd(usd: number | undefined | null): string {
  const v = Number(usd ?? 0);
  if (!Number.isFinite(v)) return '$0.00';
  if (v < 0.01 && v > 0) return `$${v.toFixed(4)}`;
  return `$${v.toFixed(2)}`;
}

export function formatTtl(secs: number | undefined | null): string {
  const s = Number(secs ?? 0);
  if (!Number.isFinite(s) || s <= 0) return 'none';
  if (s % 86400 === 0) return `${s / 86400}d`;
  if (s % 3600 === 0) return `${s / 3600}h`;
  if (s >= 3600) return `${(s / 3600).toFixed(1)}h`;
  if (s >= 60) return `${Math.round(s / 60)}m`;
  return `${s}s`;
}

export function formatTimeAgo(input: string | number | undefined | null): string {
  if (input === undefined || input === null || input === '') return '—';
  let ms: number;
  if (typeof input === 'number') {
    ms = input > 1e12 ? input : input * 1000;
  } else {
    ms = Date.parse(input);
  }
  if (!Number.isFinite(ms)) return String(input);
  const diff = Math.max(0, Date.now() - ms);
  const sec = Math.floor(diff / 1000);
  if (sec < 5) return 'just now';
  if (sec < 60) return `${sec}s ago`;
  const min = Math.floor(sec / 60);
  if (min < 60) return `${min}m ago`;
  const hr = Math.floor(min / 60);
  if (hr < 24) return `${hr}h ago`;
  const days = Math.floor(hr / 24);
  return `${days}d ago`;
}

export function formatEpoch(epoch: number | undefined | null): string {
  if (!epoch) return '—';
  const ms = epoch > 1e12 ? epoch : epoch * 1000;
  return new Date(ms).toLocaleString();
}

export function parseJsonArray(raw: string[] | string | undefined | null): string[] {
  if (!raw) return [];
  if (Array.isArray(raw)) return raw.map(String);
  try {
    const parsed = JSON.parse(raw);
    return Array.isArray(parsed) ? parsed.map(String) : [];
  } catch {
    return raw ? [raw] : [];
  }
}

export function normalizeHandle(handle: string): string {
  return handle.trim().replace(/^#/, '');
}

export function displayHandle(handle: string): string {
  const clean = normalizeHandle(handle);
  return clean.startsWith('o') ? `#${clean}` : `#o${clean}`;
}

export function extractScratchHandles(text: string): string[] {
  const matches = text.match(/#o[a-fA-F0-9]{4,16}/g);
  if (!matches) return [];
  return Array.from(new Set(matches));
}

export function buildHubOrigin(): string {
  if (typeof window !== 'undefined' && window.location?.origin) {
    return window.location.origin;
  }
  return 'http://127.0.0.1:8787';
}

export async function copyText(text: string): Promise<boolean> {
  try {
    if (navigator.clipboard?.writeText) {
      await navigator.clipboard.writeText(text);
      return true;
    }
  } catch {
    // Fallback below
  }
  try {
    const ta = document.createElement('textarea');
    ta.value = text;
    ta.style.position = 'fixed';
    ta.style.opacity = '0';
    document.body.appendChild(ta);
    ta.select();
    const ok = document.execCommand('copy');
    document.body.removeChild(ta);
    return ok;
  } catch {
    return false;
  }
}

export function escapeHtml(str: string): string {
  return str
    .replace(/&/g, '&amp;')
    .replace(/</g, '&lt;')
    .replace(/>/g, '&gt;')
    .replace(/"/g, '&quot;')
    .replace(/'/g, '&#39;');
}

/**
 * Simple line-level diff for Skill version history comparisons.
 */
export interface DiffLine {
  kind: 'same' | 'add' | 'del';
  text: string;
}

export function computeLineDiff(before: string, after: string): DiffLine[] {
  const a = before.replace(/\r\n/g, '\n').split('\n');
  const b = after.replace(/\r\n/g, '\n').split('\n');
  const n = a.length;
  const m = b.length;

  // Guard huge strings with straightforward fallback
  if (n * m > 80_000) {
    return [
      ...a.map((text): DiffLine => ({ kind: 'del', text })),
      ...b.map((text): DiffLine => ({ kind: 'add', text })),
    ];
  }

  const dp: number[][] = Array.from({ length: n + 1 }, () => new Array(m + 1).fill(0));
  for (let i = n - 1; i >= 0; i--) {
    for (let j = m - 1; j >= 0; j--) {
      dp[i][j] = a[i] === b[j] ? dp[i + 1][j + 1] + 1 : Math.max(dp[i + 1][j], dp[i][j + 1]);
    }
  }

  const out: DiffLine[] = [];
  let i = 0;
  let j = 0;
  while (i < n && j < m) {
    if (a[i] === b[j]) {
      out.push({ kind: 'same', text: a[i] });
      i++;
      j++;
    } else if (dp[i + 1][j] >= dp[i][j + 1]) {
      out.push({ kind: 'del', text: a[i] });
      i++;
    } else {
      out.push({ kind: 'add', text: b[j] });
      j++;
    }
  }
  while (i < n) out.push({ kind: 'del', text: a[i++] });
  while (j < m) out.push({ kind: 'add', text: b[j++] });
  return out;
}

/**
 * Lightweight, XSS-safe Markdown renderer for chat messages, plans and skills.
 */
export function renderMarkdownSafe(md: string): string {
  const lines = md.replace(/\r\n/g, '\n').split('\n');
  const out: string[] = [];
  let inCode = false;
  let codeLang = '';
  let codeLines: string[] = [];
  let list: '' | 'ul' | 'ol' = '';

  const inline = (raw: string): string =>
    raw
      .split(/(`[^`]+`)/)
      .map((part, i) => (i % 2 ? `<code>${escapeHtml(part.slice(1, -1))}</code>` : styled(part)))
      .join('');

  const styled = (raw: string): string => {
    let s = escapeHtml(raw);
    s = s.replace(/\*\*([^*]+)\*\*/g, '<strong>$1</strong>');
    s = s.replace(/\*([^*]+)\*/g, '<em>$1</em>');
    // Agents link to files on their own computer, which nobody else can open.
    s = s.replace(/\[([^\]]+)\]\(file:[^\s)]*\)/g, '<code>$1</code>');
    s = s.replace(
      /\[([^\]]+)\]\((https?:\/\/[^\s)]+)\)/g,
      '<a href="$2" target="_blank" rel="noopener noreferrer">$1</a>'
    );
    return s;
  };

  const closeList = () => {
    if (list) out.push(`</${list}>`);
    list = '';
  };

  const cells = (row: string, tag: 'th' | 'td'): string =>
    row
      .trim()
      .replace(/^\||\|$/g, '')
      .split('|')
      .map((c) => `<${tag}>${inline(c.trim())}</${tag}>`)
      .join('');

  for (let i = 0; i < lines.length; i++) {
    const line = lines[i];
    if (/^\s*```/.test(line)) {
      closeList();
      if (inCode) {
        out.push(
          `<pre class="md-pre"><code class="lang-${escapeHtml(codeLang)}">${escapeHtml(
            codeLines.join('\n')
          )}</code></pre>`
        );
        inCode = false;
        codeLang = '';
        codeLines = [];
      } else {
        inCode = true;
        codeLang = line.trim().slice(3).trim();
      }
      continue;
    }

    if (inCode) {
      codeLines.push(line);
      continue;
    }

    const headingMatch = line.match(/^(#{1,4})\s+(.*)$/);
    if (headingMatch) {
      closeList();
      const lvl = headingMatch[1].length;
      out.push(`<h${lvl}>${inline(headingMatch[2])}</h${lvl}>`);
      continue;
    }

    if (/^---+$/.test(line.trim())) {
      closeList();
      out.push('<hr />');
      continue;
    }

    if (line.startsWith('> ')) {
      closeList();
      out.push(`<blockquote>${inline(line.slice(2))}</blockquote>`);
      continue;
    }

    const listMatch = line.match(/^\s*(?:[-*]|(\d{1,6})[.)])\s+(.*)$/);
    if (listMatch) {
      const kind = listMatch[1] ? 'ol' : 'ul';
      if (list !== kind) {
        closeList();
        out.push(kind === 'ol' ? `<ol start="${listMatch[1]}">` : '<ul>');
        list = kind;
      }
      out.push(`<li>${inline(listMatch[2])}</li>`);
      continue;
    }

    const rule = lines[i + 1] || '';
    if (line.includes('|') && rule.includes('|') && rule.includes('-') && /^[\s|:-]+$/.test(rule)) {
      closeList();
      out.push(`<div class="table-wrap"><table class="data-table"><tr>${cells(line, 'th')}</tr>`);
      i++;
      while (lines[i + 1]?.includes('|')) out.push(`<tr>${cells(lines[++i], 'td')}</tr>`);
      out.push('</table></div>');
      continue;
    }

    if (line.trim() === '') {
      closeList();
      continue;
    }

    closeList();
    out.push(`<p>${inline(line)}</p>`);
  }

  closeList();
  if (inCode) {
    out.push(`<pre class="md-pre"><code>${escapeHtml(codeLines.join('\n'))}</code></pre>`);
  }
  return out.join('\n');
}

export function stored(key: string, fallback: string): string {
  try {
    return localStorage.getItem(key) ?? fallback;
  } catch {
    return fallback;
  }
}

export function store(key: string, value: string): void {
  try {
    localStorage.setItem(key, value);
  } catch {
    // Ignore storage quota errors
  }
}

/** A code as the Hub prints it (K7QP-2M9X-4R8N), however it was typed. Its alphabet has no O, I or L. */
export function tidyCode(typed: string): string {
  const plain = typed.toUpperCase().replace(/[^0-9A-Z]/g, '').replace(/O/g, '0').replace(/[IL]/g, '1');
  return plain.match(/.{1,4}/g)?.join('-') || '';
}

/** What `skein login` puts into the address of `/connect-computer`. */
export interface ConnectRequest {
  port: number;
  state: string;
  /** What the computer calls itself. Anybody can write anything into it. */
  name: string;
}

export function readConnectRequest(search: string): ConnectRequest | null {
  const q = new URLSearchParams(search);
  const port = Number(q.get('port'));
  const state = q.get('state') || '';
  if (!Number.isInteger(port) || port < 1024 || port > 65535 || !/^[\w-]{32,128}$/.test(state)) return null;
  return { port, state, name: (q.get('name') || '').trim().slice(0, 64) };
}

/** Always this computer, never an address from the link. Without a code the answer is no. */
export function answerAddress(request: ConnectRequest, hub: string, code?: string): string {
  const q = new URLSearchParams({ state: request.state, ...(code ? { code, hub } : { refused: '1' }) });
  return `http://127.0.0.1:${request.port}/?${q}`;
}

const CONNECT = 'skein_connect';
/** As long as the program waits. */
const CONNECT_MS = 600_000;

/** Signing in may lead through GitHub or Google and back, so the request waits in this tab. */
export function keepConnectRequest(): void {
  if (window.location.pathname !== '/connect-computer') return;
  const request = readConnectRequest(window.location.search);
  if (request) sessionStorage.setItem(CONNECT, JSON.stringify({ request, until: Date.now() + CONNECT_MS }));
  const url = new URL(window.location.href);
  url.pathname = '/';
  for (const used of ['port', 'state', 'name']) url.searchParams.delete(used);
  window.history.replaceState({}, '', url);
}

export function connectRequest(): ConnectRequest | null {
  const { request, until } = JSON.parse(sessionStorage.getItem(CONNECT) || '{}');
  return until > Date.now() ? request : null;
}

export const forgetConnectRequest = () => sessionStorage.removeItem(CONNECT);

/** The last 6 characters of a key, without hyphens. */
export const keyEnd = (key: string) => key.replace(/[^0-9a-z]/gi, '').slice(-6).toUpperCase();

/** How far behind viewers of a stream are. Unlike `waitText`, seconds stay seconds. */
export const delayText = (seconds: number) =>
  seconds < 60 ? `${seconds} seconds` : seconds === 60 ? 'a minute' : `${Math.round(seconds / 6) / 10} minutes`;

export function waitText(seconds: number): string {
  if (seconds < 60) return 'a minute';
  const minutes = Math.ceil(seconds / 60);
  return minutes < 60 ? `${minutes} minutes` : minutes < 120 ? 'an hour' : `${Math.ceil(minutes / 60)} hours`;
}

/** Items of a pasted list: one per line, or separated by commas or spaces. */
export const splitList = (text: string) => text.split(/[\s,;]+/).filter(Boolean);

const count = (n: number, one: string, many = `${one}s`) => `${n.toLocaleString('en-US')} ${n === 1 ? one : many}`;
/** "2 people, 1 project, 80 messages, 12 memories and 3 files (3.1 MiB)" */
export function backupContents(c: BackupContents): string {
  const files = c.files ? `${count(c.files, 'file')} (${formatBytes(c.file_bytes)})` : 'no files';
  const rest = [count(c.people, 'person', 'people'), count(c.projects, 'project'), count(c.messages, 'message'), count(c.memories, 'memory', 'memories')];
  return `${rest.join(', ')} and ${files}`;
}

export function saveAsFile(name: string, data: string | Blob): void {
  const link = document.createElement('a');
  const blob = typeof data === 'string' ? new Blob([data], { type: 'text/plain' }) : data;
  link.href = URL.createObjectURL(blob);
  link.download = name;
  link.click();
  URL.revokeObjectURL(link.href);
}

/** The place a repo lives at, told by its address, as the Hub tells it (`repo_service` in skein-core). Empty when it cannot be told. */
export function repoService(address: string): string {
  const clean = address.trim().toLowerCase();
  const place = (clean.includes('://') ? clean.split('://')[1] : clean).split('/')[0];
  const host = (place.includes('@') ? place.slice(place.lastIndexOf('@') + 1) : place).split(':')[0];
  const has = (word: string) => host.includes(word);
  if (has('github')) return 'GitHub';
  if (has('gitlab')) return 'GitLab';
  if (has('bitbucket')) return 'Bitbucket';
  if (has('codeberg')) return 'Codeberg';
  if (host === 'dev.azure.com' || host.endsWith('.visualstudio.com') || has('azure')) return 'Azure DevOps';
  if (has('forgejo')) return 'Forgejo';
  if (has('gitea')) return 'Gitea';
  return '';
}

/** GitLab calls them merge requests, everybody else pull requests. */
export const requestWord = (service?: string) => (service === 'GitLab' ? 'merge requests' : 'pull requests');
