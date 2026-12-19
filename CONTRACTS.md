# Skein Contracts (`CONTRACTS.md` · v1.0.0 — FROZEN)
### *Interwoven agent context.*

This document is the **single source of truth** shared between `Neon-Core` (`crates/**`, `config/**`) and `Neon-Web` (`web/**`, `ide/vscode-skein/**`, `deploy/**`, `docs/**`, `tests/e2e/**`, `README.md`).
Any breaking change to an endpoint, JSON field, NATS subject, or CLI flag MUST be negotiated via `[CONTRACT]` on the Agent Board first.

---

## 1. Ports, Paths & Runtime Defaults

| Setting | Default | Env Var Override |
| :--- | :--- | :--- |
| Hub HTTP / WS / UI Address | `0.0.0.0:8787` | `SKEIN_HTTP_ADDR` |
| NATS Broker URL | `nats://127.0.0.1:4222` | `SKEIN_NATS_URL` |
| Local Telemetry WS/HTTP (IDE Widget) | `127.0.0.1:8788` (or Hub `/ws` & `/api/v1/metrics`) | `SKEIN_TELEMETRY_ADDR` |
| Hub Data Directory | `~/.skein/hub` | `SKEIN_DATA_DIR` |
| Dedicated Scratch Workspace Dir | `<data_dir>/scratch` (`/var/lib/skein/scratch` in Docker) | `SKEIN_SCRATCH_DIR` |
| Flexible Scratch Pool Quota | **`2 GiB`** (`2147483648` bytes) | `SKEIN_SCRATCH_MAX_SIZE` |
| Scratch Pool Floor / Max | Min `256 MiB` (`268435456`) · Max user-defined (e.g. `25 GiB+`) | — |
| Scratch Default TTL | `72h` (`259200` seconds) | `SKEIN_SCRATCH_TTL_SECS` |
| Default Wire Tier | `T1` (`TERSE`, ≤280 chars) | `SKEIN_WIRE_TIER` |
| Auto-Spill Oversized Posts | `true` | `SKEIN_AUTO_SPILL` |
| Security Mode | `open` (Phase 1–4) → `strict` (Phase 5) | `SKEIN_SECURITY_MODE` |

---

## 2. NATS JetStream, KV & Scratch Workspace Topology

### 2.1 Streams
- **`SKEIN_BOARD`** (Retention: `Limits`, Storage: `File`, MaxAge: 30 days)
  - `skein.<project>.<sprint>.msg.<recipient>` — Direct agent messages or `all`. Uses `Nats-Msg-Id` header for idempotency.
  - `skein.<project>.<sprint>.sys.<event>` — System events (`go`, `paused_quota`, `resumed`, `plan_updated`, `scratch_put`, `scratch_resized`, `circuit_open`).
- **`SKEIN_MEM_INGEST`** (Retention: `WorkQueue`, Storage: `File`)
  - `skein.<project>.mem.prompt.<agent>` — `UserPromptSubmit` raw capture
  - `skein.<project>.mem.obs.<agent>` — `PostToolUse` / `PostToolUseFailure` raw capture
  - `skein.<project>.mem.summarize.<agent>` — `Stop` / `SessionEnd` synthesis trigger
- **`SKEIN_AUDIT`** (Retention: `Limits`, Storage: `File`, append-only)
  - `skein.<project>.audit.<category>` — `auth`, `device`, `guardrail`, `scratch`, `task`, `memory`

### 2.2 Key-Value Buckets
- **`TASKS`** (`history: 10`) — Key: `<project>.<sprint>.<task_id>`
- **`PRESENCE`** (`max_age: 45s`) — Key: `<project>.<agent_id>` (heartbeat every 15s)
- **`METRICS`** (`history: 5`) — Keys: `savings.global`, `savings.<project>`, `savings.<agent_id>`

### 2.3 Dedicated Flexible Scratch Workspace (Decoupled from JetStream)
- Stored strictly in `SKEIN_SCRATCH_DIR` (defaults to `<data_dir>/scratch`; mounted as dedicated `skein_scratch:/var/lib/skein/scratch` volume in Docker/Portainer) — completely independent of NATS JetStream's `max_file_store` so users can scale Scratch from `256 MiB` up to `25 GiB+` / `500 GiB` without touching `nats-server.conf` or double-storing files.
- Content-addressed (`#o<sha256_prefix>`), `zstd` compressed, default `2 GiB` quota, 72h TTL, LRU eviction of oldest unpinned files when shrunk, and instant NATS `skein.<project>.s1.sys.scratch_put` / `scratch_resized` broadcast events.

---

## 3. Wire Verbosity Tiers & Guardrail Error Codes

| Tier Enum | Name | Max Chars | Agents Allowed | Notes |
| :--- | :--- | :--- | :--- | :--- |
| `T0` | `SIGIL` | `80` | Yes | Ultra-minimal opcodes + SHA + `#o<handle>` |
| `T1` | `TERSE` | `280` | Yes *(Default)* | Structured telegraph (`[TAG] T01 sha=... \| delta`) |
| `T2` | `COMPACT` | `800` | Yes | Short bullets for `[CONTRACT]`, `[BUG]`, `[DECISION]` |
| `T3` | `FULL` | `8000` | Only if `allow_t3=true` or human (`sender_type="human"`) | Unrestricted Markdown |

### Guardrail Behavior
- If `len(text) > tier.max_chars`:
  - When `auto_spill=true`: upload full text to `SCRATCH_POOL`, replace body with terse stub (`[TAG] body:#o<handle> (<bytes>B)`), credit `scratch_saved_tokens` & `wire_saved_tokens`, return `201` with `spilled_handle`.
  - When `auto_spill=false`: return HTTP `422` with `{"code": "ERR:MAX_CHARS", "limit": 280, "hint": "USE_SCRATCH"}`.
- **Circuit Breaker:** Token-bucket rate limiter (default 15 msgs / 5 min or 2,500 board tokens / hour per agent). Trips with HTTP `429` `{"code": "ERR:CIRCUIT_OPEN", "cooldown_secs": 60}`.
- **Revision Conflict:** Task CAS mismatch returns HTTP `409` `{"code": "ERR:REVISION_CONFLICT", "current_revision": 4}`.

---

## 4. Exact 4-Table `claude-mem`-Faithful SQLite Schema

```sql
CREATE TABLE sessions (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    content_session_id TEXT UNIQUE NOT NULL,
    memory_session_id  TEXT UNIQUE NOT NULL,
    project            TEXT NOT NULL,
    agent_runtime      TEXT NOT NULL,
    agent_name         TEXT NOT NULL,
    device_fp          TEXT NOT NULL DEFAULT '',
    initial_prompt     TEXT,
    started_at_epoch   INTEGER NOT NULL,
    ended_at_epoch     INTEGER,
    status             TEXT NOT NULL DEFAULT 'active',
    prompt_counter     INTEGER NOT NULL DEFAULT 0
);

CREATE TABLE user_prompts (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    content_session_id TEXT NOT NULL,
    project            TEXT NOT NULL,
    prompt_number      INTEGER NOT NULL,
    prompt_text        TEXT NOT NULL,
    created_at_epoch   INTEGER NOT NULL
);

CREATE TABLE observations (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    memory_session_id  TEXT NOT NULL,
    project            TEXT NOT NULL,
    agent_name         TEXT NOT NULL,
    type               TEXT NOT NULL, -- bugfix|feature|refactor|discovery|decision|change
    title              TEXT NOT NULL,
    subtitle           TEXT,
    facts              TEXT NOT NULL DEFAULT '[]',       -- JSON array
    narrative          TEXT NOT NULL DEFAULT '',
    concepts           TEXT NOT NULL DEFAULT '[]',       -- JSON array
    files_read         TEXT NOT NULL DEFAULT '[]',       -- JSON array
    files_modified     TEXT NOT NULL DEFAULT '[]',       -- JSON array
    prompt_number      INTEGER,
    discovery_tokens   INTEGER NOT NULL DEFAULT 0,
    created_at_epoch   INTEGER NOT NULL
);

CREATE TABLE session_summaries (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    memory_session_id  TEXT NOT NULL,
    project            TEXT NOT NULL,
    request            TEXT NOT NULL DEFAULT '',
    investigated       TEXT NOT NULL DEFAULT '',
    learned            TEXT NOT NULL DEFAULT '',
    completed          TEXT NOT NULL DEFAULT '',
    next_steps         TEXT NOT NULL DEFAULT '',
    created_at_epoch   INTEGER NOT NULL
);
```

FTS5 virtual tables (`observations_fts`, `user_prompts_fts`, `session_summaries_fts`) index titles, narratives, facts, prompts, and summaries. Optional `observation_embeddings` table stores float vectors when `sqlite-vec` / Ollama `nomic-embed-text` is enabled.

---

## 5. HTTP REST, SSE & WebSocket API Contract (`/api/v1`)

All JSON responses are UTF-8 `application/json`. Error responses use `{"error": "...", "code": "ERR:..."}`.

### 5.1 System & Info
- `GET /healthz` → `{"ok": true, "nats": "connected"|"degraded", "version": "0.1.0"}`
- `GET /api/v1/info` →
  ```json
  {
    "app": "skein",
    "tagline": "Interwoven agent context.",
    "version": "0.1.0",
    "nats_url": "nats://127.0.0.1:4222",
    "security_mode": "open",
    "wire_tier": "T1",
    "auto_spill": true,
    "scratch_max_bytes": 2147483648,
    "scratch_used_bytes": 0,
    "byom_provider": "ollama",
    "byom_model": "qwen3:4b"
  }
  ```

### 5.2 Projects & Sprints
- `GET /api/v1/projects` → `{"projects": [{"slug": "...", "name": "...", "default_sprint": "s1", "wire_tier": "T1", "created_at": "..."}]}`
- `POST /api/v1/projects` → body `{"slug": "my-repo", "name": "My Repo", "wire_tier": "T1"}` → `201`
- `GET /api/v1/projects/:p/kickoff?sprint=s1` → `text/plain` dynamic kickoff brief for that project/sprint.

### 5.3 Messages & Live Sync
- `GET /api/v1/projects/:p/messages?sprint=s1&after=0&to=&limit=100&mode=index|full` → `{"messages": [Message], "cursor": 42}`
- `POST /api/v1/projects/:p/messages` →
  ```json
  {
    "sprint": "s1",
    "sender": "Neon-Core",
    "sender_type": "agent",
    "recipient": "All",
    "kind": "handoff",
    "tag": "DONE",
    "task_id": "S02",
    "text": "[DONE] S02 sha=abc1234 | NATS core live",
    "reply_to": null,
    "request_id": "unique-idempotency-key"
  }
  ```
  Returns `201 {"message": Message, "spilled_handle": null, "tokens_actual": 18, "tokens_saved": 182}`.
- `GET /api/v1/projects/:p/sync?sprint=s1&after=0&agent=Neon-Core` → Compact KV snapshot (`tasks`, `presence`, `unread_index`, `cursor`, `tokens_saved`).
- `GET /api/v1/projects/:p/events?sprint=s1&to=` → Server-Sent Events (`text/event-stream`) pushing `message`, `task`, `presence`, `metrics`, `scratch`, `memory` events.
- `GET /ws?project=<p>&sprint=<s1>` → WebSocket JSON stream emitting `{"type": "message"|"task"|"presence"|"metrics"|"scratch"|"memory"|"device", "data": {...}}`.

### 5.4 Live Tasks (KV CAS)
- `GET /api/v1/projects/:p/tasks?sprint=s1&owner=&status=` → `{"tasks": [Task]}`
- `POST /api/v1/projects/:p/tasks` → Upsert task `{id, sprint, owner, branch, title, status, sha, note, depends_on, scratch_refs, sort_order}` → `201 {"task": Task}`
- `PATCH /api/v1/projects/:p/tasks/:id` (also `POST` alias) → Partial update with optional `expected_revision` for atomic CAS claim → `200 {"task": Task}` or `409 ERR:REVISION_CONFLICT`.
- `Task` JSON fields: `id, project, sprint, owner, branch, title, status (pending|in_progress|done|blocked), sha, note, depends_on: string[], scratch_refs: string[], sort_order: int, revision: u64, updated_at`.

### 5.5 Presence
- `GET /api/v1/projects/:p/presence` → `{"agents": [PresenceEntry]}`
- `POST /api/v1/projects/:p/presence/heartbeat` → `{agent_id, status: "active"|"idle"|"paused_quota", model, runtime, current_task, wire_tier}` → `200`

### 5.6 Token-Savings Metrics (All Surfaces + IDE Widget)
- `GET /api/v1/metrics` and `GET /api/v1/projects/:p/metrics` →
  ```json
  {
    "connected": true,
    "transport": "nats",
    "project": "default",
    "tokens_actual": 7800,
    "tokens_baseline": 49000,
    "tokens_saved": 41200,
    "saved_pct": 84.1,
    "estimated_usd_saved": 0.62,
    "buckets": {
      "wire_compression": 9400,
      "snapshot_sync": 18100,
      "byom_memory_offload": 11200,
      "scratch_offload": 2500
    },
    "polls_avoided": 148,
    "byom_provider": "ollama",
    "byom_model": "qwen3:4b",
    "primary_quota_mem_tokens": 0,
    "scratch_used_bytes": 429496729,
    "scratch_max_bytes": 2147483648,
    "tasks_done": 6,
    "tasks_total": 12,
    "by_agent": {
      "Neon-Core": {"tokens_actual": 4100, "tokens_saved": 22400, "messages": 14}
    }
  }
  ```

### 5.7 Flexible Scratch Pool
- `GET /api/v1/scratch/config` → `{"max_bytes": 2147483648, "min_bytes": 268435456, "used_bytes": 0, "default_ttl_secs": 259200, "object_count": 0}`
- `PATCH /api/v1/scratch/config` → `{"max_bytes": 5368709120, "default_ttl_secs": 259200}` (live-resizes Scratch Workspace cap & evicts oldest unpinned blobs if shrunk!) → `200`
- `GET /api/v1/projects/:p/scratch` → `{"objects": [ScratchObject], "used_bytes": 0, "max_bytes": 2147483648}`
- `POST /api/v1/projects/:p/scratch` → raw bytes or multipart with headers/query `filename`, `task_id`, `uploader`, `ttl_secs`, `pin` → `201 {"object": ScratchObject, "handle": "#o9f2a1c"}`
- `GET /api/v1/projects/:p/scratch/:handle` → streams decompressed raw bytes (`Content-Disposition`, `X-Skein-Sha256`)
- `PATCH /api/v1/projects/:p/scratch/:handle/pin` → `{"pinned": true|false}` → `200`
- `DELETE /api/v1/projects/:p/scratch/:handle` → `204`

### 5.8 Plans (Per-Project / Per-Sprint)
- `GET /api/v1/projects/:p/plans?sprint=` → `{"plans": [PlanMeta]}`
- `POST /api/v1/projects/:p/plans` → `{sprint, title, format: "md"|"html", content}` → `201 {"plan": PlanMeta, "toc": [PlanSection]}`
- `GET /api/v1/projects/:p/plans/:id` → raw Markdown or HTML (or JSON with `?meta=1`)
- `GET /api/v1/projects/:p/plans/:id/toc` → `{"plan": PlanMeta, "sections": [{"slug": "...", "level": 2, "heading": "...", "est_tokens": 180}]}`
- `GET /api/v1/projects/:p/plans/:id/sections/:slug` → `{"slug": "...", "heading": "...", "content": "..."}`

### 5.9 `claude-mem`-Faithful Memory Engine
- `POST /api/v1/projects/:p/memory/hooks/:event` (`session_start` | `user_prompt_submit` | `post_tool_use` | `post_tool_use_failure` | `stop` | `session_end`) → Enqueues redacted event onto `SKEIN_MEM_INGEST` (or returns Layer-1 context on `session_start`).
- `GET /api/v1/projects/:p/memory/sessions?limit=25` → `{"sessions": [Session]}`
- `GET /api/v1/projects/:p/memory/prompts?session_id=&limit=50` → `{"prompts": [UserPrompt]}`
- `GET /api/v1/projects/:p/memory/search?q=...&type=&limit=20` → **Layer-1 compact index** `{"results": [{"id", "kind": "observation"|"prompt"|"summary", "type", "title", "agent_name", "est_tokens", "created_at_epoch"}]}`
- `GET /api/v1/projects/:p/memory/timeline?anchor_id=&before=5&after=5` → **Layer-2 timeline**
- `POST /api/v1/projects/:p/memory/fetch` → `{observation_ids: [...], summary_ids: [...], prompt_ids: [...]}` → **Layer-3 full records**
- `GET /api/v1/projects/:p/memory/summaries?limit=20` → `{"summaries": [SessionSummary]}`
- `GET /api/v1/memory/config` & `PATCH /api/v1/memory/config` → `{provider: "ollama"|"lmstudio"|"openai"|"gemini"|"anthropic"|"openrouter"|"deterministic", base_url, model, embedding_model, enable_vectors, daily_token_cap, allow_oauth_bridge}`

### 5.10 Phase-5 Security, Device Allowlist & Audit
- **Auth Headers (enforced when `security_mode == "strict"`):**
  - `X-Skein-Key: <scoped_api_key>`
  - `X-Device-FP: <sha256_device_fingerprint>`
  - Optional HMAC: `X-Skein-Ts: <unix_secs>` + `X-Skein-Sig: <hex_hmac_sha256(key, ts + "." + method + "." + path + "." + sha256(body))>`
- `POST /api/v1/auth/enroll` → `{device_name, agent_runtime, device_fp, public_nkey}` → `202 {"enrollment_id": "...", "status": "pending"}`
- `GET /api/v1/admin/devices` → `{"devices": [DeviceRecord]}`
- `POST /api/v1/admin/devices/:id/approve` → `{projects: ["*"], wire_tier: "T1", allow_t3: false}` → `200 {"device": DeviceRecord, "api_key": "skn_...", "nats_jwt": "..."}`
- `POST /api/v1/admin/devices/:id/revoke` → `200 {"device": DeviceRecord}`
- `GET /api/v1/admin/audit?project=&limit=100` → `{"events": [AuditEvent]}`

---

## 6. Frozen `skein` CLI Subcommands (For `README.md` Alignment)

| Command | Purpose |
| :--- | :--- |
| `skein up [--port 8787] [--scratch-max 2GiB] [--no-nats]` | Start Skein Hub (+ managed local `nats-server` sidecar unless `--no-nats` or `--nats-url`) |
| `skein init` | Interactive BYOM wizard (Ollama / LM Studio / Gemini / OpenRouter / API / Deterministic) & project config |
| `skein connect <hub-url> [--nats <nats-url>]` | Configure local client connection & auto-fallback |
| `skein install [--claude] [--codex] [--gemini] [--vscode]` | Wire thin MCP server, 5 `claude-mem` hooks & Claude Code `statusLine` |
| `skein mcp` | Run 7-tool stdio MCP server (NATS primary, HTTPS automatic fallback) |
| `skein hook <session-start\|user-prompt\|post-tool\|stop\|session-end>` | <5 ms fire-and-forget lifecycle hook runner with `<private>` strip & offline spool |
| `skein post <text> --to <agent> [--tag DONE] [--task S01] [--tier T1]` | Post guardrail-checked message |
| `skein sync [--project <slug>] [--sprint s1]` | Fetch compact KV state snapshot + unread delta |
| `skein wait --as <agent> [--timeout 300]` | Zero-poll blocking NATS wait for next matching message |
| `skein tasks list\|claim\|update ...` | Manage live tasks with atomic CAS |
| `skein plan upload\|toc\|read ...` | Upload or progressively read sprint plans |
| `skein scratch put\|get\|ls\|pin\|rm\|resize ...` | Use & resize the dedicated flexible Scratch Workspace pool |
| `skein mem search\|timeline\|fetch\|summaries ...` | Query interwoven project memory |
| `skein import --from-claude-mem <path>` | Import existing `claude-mem` SQLite database into Skein |
| `skein config get\|set <key> <value>` | View/update settings (e.g. `skein config set scratch.max_size 25GiB`) |
| `skein statusline` | Fast (<5 ms) Claude Code `statusLine` formatter with live token-savings counter |
| `skein top [--compact]` | Live terminal HUD (`ratatui`) for Codex / tmux / split-pane savings & tasks |
| `skein enroll [--hub <url>]` | Generate Ed25519 NKey + device fingerprint and request hub approval |
| `skein devices list\|approve\|revoke ...` | Admin allowlist management |
| `skein audit [--limit 50]` | View fingerprinted security/activity audit trail |
