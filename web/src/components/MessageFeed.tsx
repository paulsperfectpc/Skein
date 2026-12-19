import { useMemo, useState } from 'preact/hooks';
import type { LiveTransportState } from '../api';
import type { Message, PostMessagePayload, WireTier } from '../types';
import {
  TIER_LIMITS,
  displayHandle,
  extractScratchHandles,
  formatTimeAgo,
} from '../utils';

interface MessageFeedProps {
  sprint: string;
  defaultTier: WireTier;
  autoSpill: boolean;
  transport: LiveTransportState;
  messages: Message[];
  onPostMessage: (payload: PostMessagePayload) => Promise<void>;
  onOpenScratch: (handle: string) => void;
}

export function MessageFeed({
  sprint,
  defaultTier,
  autoSpill,
  transport,
  messages,
  onPostMessage,
  onOpenScratch,
}: MessageFeedProps) {
  const [filterText, setFilterText] = useState('');
  const [tierFilter, setTierFilter] = useState<string>('all');

  const [sender, setSender] = useState('Human');
  const [senderType, setSenderType] = useState<'human' | 'agent'>('human');
  const [recipient, setRecipient] = useState('All');
  const [tag, setTag] = useState('HANDOFF');
  const [taskId, setTaskId] = useState('');
  const [tier, setTier] = useState<WireTier>(defaultTier);
  const [text, setText] = useState('');
  const [posting, setPosting] = useState(false);

  const filtered = useMemo(() => {
    const q = filterText.trim().toLowerCase();
    return [...messages]
      .reverse()
      .filter((m) => (tierFilter === 'all' ? true : (m.tier || 'T1') === tierFilter))
      .filter((m) => {
        if (!q) return true;
        return (
          m.text.toLowerCase().includes(q) ||
          m.sender.toLowerCase().includes(q) ||
          m.recipient.toLowerCase().includes(q) ||
          (m.tag || '').toLowerCase().includes(q) ||
          (m.task_id || '').toLowerCase().includes(q)
        );
      });
  }, [messages, filterText, tierFilter]);

  const activeTierLimit = TIER_LIMITS[tier]?.maxChars ?? 280;
  const overLimit = text.length > activeTierLimit;

  async function handleSubmit(e: Event) {
    e.preventDefault();
    if (!text.trim()) return;
    setPosting(true);
    try {
      await onPostMessage({
        sprint,
        sender: sender.trim() || 'Human',
        sender_type: senderType,
        recipient: recipient.trim() || 'All',
        kind: tag === 'QUESTION' ? 'question' : 'handoff',
        tag: tag || undefined,
        task_id: taskId.trim() || null,
        tier,
        text: text.trim(),
        reply_to: null,
        request_id: `ui-${Date.now()}-${Math.random().toString(36).slice(2, 8)}`,
      });
      setText('');
    } finally {
      setPosting(false);
    }
  }

  return (
    <section class="card">
      <div class="card-header">
        <div>
          <h2 class="card-title">
            Live Message Feed
            <span class={`badge ${transport === 'ws' || transport === 'sse' ? 'badge-green' : 'badge-amber'}`}>
              {transport === 'ws'
                ? 'NATS WebSocket'
                : transport === 'sse'
                ? 'SSE Stream'
                : transport}
            </span>
          </h2>
          <p class="card-subtitle">
            Wire-tier guarded events · Auto-spill {autoSpill ? 'ON' : 'OFF'} · Zero-poll push
          </p>
        </div>

        <div style="display:flex;gap:6px;align-items:center;flex-wrap:wrap">
          <input
            class="input"
            style="width: 170px"
            placeholder="Filter feed…"
            value={filterText}
            onInput={(e) => setFilterText((e.target as HTMLInputElement).value)}
          />
          <select
            class="select"
            value={tierFilter}
            onChange={(e) => setTierFilter((e.target as HTMLSelectElement).value)}
          >
            <option value="all">All Tiers</option>
            <option value="T0">T0 SIGIL</option>
            <option value="T1">T1 TERSE</option>
            <option value="T2">T2 COMPACT</option>
            <option value="T3">T3 FULL</option>
          </select>
        </div>
      </div>

      <div class="feed-list">
        {filtered.length === 0 ? (
          <div class="empty-state">No messages yet in this sprint.</div>
        ) : (
          filtered.map((m) => {
            const msgTier = (m.tier || 'T1') as WireTier;
            const tierMeta = TIER_LIMITS[msgTier] || TIER_LIMITS.T1;
            const handles = Array.from(
              new Set([
                ...(m.spilled_handle ? [displayHandle(m.spilled_handle)] : []),
                ...extractScratchHandles(m.text),
              ])
            );
            return (
              <article class="msg-item" key={String(m.id)}>
                <div class="msg-head">
                  <div style="display:flex;align-items:center;gap:6px;flex-wrap:wrap">
                    <span style="font-weight:700">{m.sender}</span>
                    <span style="color:var(--text-dim)">→</span>
                    <span class="mono" style="color:var(--text-muted)">
                      {m.recipient}
                    </span>
                    <span class={`badge ${tierMeta.color}`}>
                      {msgTier} {tierMeta.name}
                    </span>
                    {m.tag && <span class="badge badge-accent">[{m.tag}]</span>}
                    {m.task_id && <span class="badge">{m.task_id}</span>}
                  </div>
                  <div style="display:flex;align-items:center;gap:7px;font-size:11px;color:var(--text-dim)">
                    {typeof m.tokens_actual === 'number' && (
                      <span class="mono" title="Actual wire tokens vs baseline saved">
                        {m.tokens_actual}t
                        {typeof m.tokens_saved === 'number' && m.tokens_saved > 0 ? (
                          <span style="color:var(--green)"> (+{m.tokens_saved} saved)</span>
                        ) : null}
                      </span>
                    )}
                    <span>{formatTimeAgo(m.created_at)}</span>
                  </div>
                </div>

                <p class="msg-body">{m.text}</p>

                {handles.length > 0 && (
                  <div style="display:flex;gap:6px;flex-wrap:wrap;margin-top:7px">
                    {handles.map((h) => (
                      <button
                        key={h}
                        type="button"
                        class="scratch-chip"
                        onClick={() => onOpenScratch(h)}
                      >
                        📎 {h}
                      </button>
                    ))}
                  </div>
                )}
              </article>
            );
          })
        )}
      </div>

      {/* Guardrail-Aware Message Composer */}
      <form class="composer" onSubmit={handleSubmit}>
        <div class="composer-row">
          <input
            class="input"
            style="width:120px"
            placeholder="Sender"
            value={sender}
            onInput={(e) => setSender((e.target as HTMLInputElement).value)}
          />
          <select
            class="select"
            value={senderType}
            onChange={(e) =>
              setSenderType((e.target as HTMLSelectElement).value as 'human' | 'agent')
            }
          >
            <option value="human">human</option>
            <option value="agent">agent</option>
          </select>
          <input
            class="input"
            style="width:110px"
            placeholder="To (All)"
            value={recipient}
            onInput={(e) => setRecipient((e.target as HTMLInputElement).value)}
          />
          <select
            class="select"
            value={tag}
            onChange={(e) => setTag((e.target as HTMLSelectElement).value)}
          >
            <option value="HANDOFF">HANDOFF</option>
            <option value="DONE">DONE</option>
            <option value="CLAIM">CLAIM</option>
            <option value="CONTRACT">CONTRACT</option>
            <option value="BUG">BUG</option>
            <option value="VERIFY">VERIFY</option>
            <option value="DECISION">DECISION</option>
          </select>
          <input
            class="input mono"
            style="width:82px"
            placeholder="Task ID"
            value={taskId}
            onInput={(e) => setTaskId((e.target as HTMLInputElement).value)}
          />
          <select
            class="select"
            value={tier}
            onChange={(e) => setTier((e.target as HTMLSelectElement).value as WireTier)}
          >
            <option value="T0">T0 (80c)</option>
            <option value="T1">T1 (280c)</option>
            <option value="T2">T2 (800c)</option>
            <option value="T3">T3 (8000c)</option>
          </select>
        </div>

        <textarea
          class="textarea"
          placeholder={`Post to ${recipient || 'All'} (${tier} max ${activeTierLimit} chars${
            autoSpill ? '; longer agent posts auto-spill to Scratch Pool' : ''
          })…`}
          value={text}
          onInput={(e) => setText((e.target as HTMLTextAreaElement).value)}
        />

        <div style="display:flex;justify-content:space-between;align-items:center;gap:8px;flex-wrap:wrap">
          <span
            class="mono"
            style={{
              fontSize: '11.5px',
              color: overLimit ? (autoSpill ? 'var(--amber)' : 'var(--rose)') : 'var(--text-dim)',
            }}
          >
            {text.length} / {activeTierLimit} chars
            {overLimit &&
              (autoSpill
                ? ' · will auto-spill to SCRATCH_POOL'
                : ' · exceeds tier cap (422 ERR:MAX_CHARS)')}
          </span>
          <button class="btn btn-primary" type="submit" disabled={posting || !text.trim()}>
            {posting ? 'Sending…' : 'Send Message'}
          </button>
        </div>
      </form>
    </section>
  );
}
