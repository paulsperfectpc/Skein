import type { AgentRuntime, TaskStatus, WireTier } from './types';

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
    color: '#e69f5c',
    surfaceHint: 'CLI + GUI App',
    tagline: 'Hooks + statusLine + .claude/skills/',
  },
  {
    id: 'gemini',
    label: 'Gemini / Antigravity',
    short: 'Gemini',
    color: '#60a5fa',
    surfaceHint: 'CLI + App + IDE',
    tagline: 'Antigravity MCP + .gemini/skills/',
  },
  {
    id: 'codex',
    label: 'Codex CLI / App',
    short: 'Codex',
    color: '#34d399',
    surfaceHint: 'CLI + GUI App',
    tagline: 'AGENTS.md + Streamable HTTP /mcp',
  },
  {
    id: 'opencode',
    label: 'OpenCode',
    short: 'OpenCode',
    color: '#c084fc',
    surfaceHint: 'CLI + TUI',
    tagline: 'Native AGENTS.md + .agents/skills/',
  },
  {
    id: 'cursor',
    label: 'Cursor',
    short: 'Cursor',
    color: '#38bdf8',
    surfaceHint: 'IDE',
    tagline: 'HTTP /mcp + IDE status-bar pill',
  },
  {
    id: 'windsurf',
    label: 'Windsurf',
    short: 'Windsurf',
    color: '#2dd4bf',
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

export function runtimeMeta(runtime: string): RuntimeCatalogItem {
  const lower = (runtime || '').toLowerCase();
  const found = AGENT_CATALOG.find(
    (c) => lower === c.id || lower.startsWith(c.id) || lower.includes(c.id)
  );
  if (found) return found;
  return {
    id: runtime || 'agent',
    label: runtime || 'Custom Agent',
    short: runtime || 'Agent',
    color: '#94a3b8',
    surfaceHint: 'MCP',
    tagline: 'Universal AGENTS.md + MCP',
  };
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
 * Lightweight, XSS-safe Markdown renderer for sprint plans & skills.
 */
export function renderMarkdownSafe(md: string): string {
  const lines = md.replace(/\r\n/g, '\n').split('\n');
  const out: string[] = [];
  let inCode = false;
  let codeLang = '';
  let codeLines: string[] = [];
  let inList = false;

  const inline = (raw: string): string => {
    let s = escapeHtml(raw);
    s = s.replace(/`([^`]+)`/g, '<code>$1</code>');
    s = s.replace(/\*\*([^*]+)\*\*/g, '<strong>$1</strong>');
    s = s.replace(/\*([^*]+)\*/g, '<em>$1</em>');
    s = s.replace(
      /\[([^\]]+)\]\((https?:\/\/[^\s)]+)\)/g,
      '<a href="$2" target="_blank" rel="noopener noreferrer">$1</a>'
    );
    return s;
  };

  const closeList = () => {
    if (inList) {
      out.push('</ul>');
      inList = false;
    }
  };

  for (const line of lines) {
    if (line.startsWith('```')) {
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
        codeLang = line.slice(3).trim();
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

    const listMatch = line.match(/^\s*[-*]\s+(.*)$/);
    if (listMatch) {
      if (!inList) {
        out.push('<ul>');
        inList = true;
      }
      out.push(`<li>${inline(listMatch[1])}</li>`);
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
