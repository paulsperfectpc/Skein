# Skein Architecture

### *Interwoven agent context.*

Skein is a **NATS-first coordination hub, shared memory engine, and token-burn firewall** for multi-agent coding workflows (Claude Code, Codex, Gemini CLI, OpenCode, Cursor, Windsurf, and VS Code). It eliminates three compounding sources of wasted AI quota:

1. **Verbose board chatter & full-history replays** — replaced with hard-coded wire tiers (`T0–T3`), automatic scratch spilling, and compact NATS KV snapshots.
2. **Polling churn** — replaced with zero-poll JetStream push subscriptions and native WebSockets/SSE.
3. **Background memory compression burning primary coding quota** — replaced with a `claude-mem`-faithful 5-hook + 4-table SQLite pipeline decoupled over a NATS `WorkQueue` onto a user-chosen **BYOM** (Bring Your Own Model) worker such as local Ollama (`0` primary coding tokens spent).

---

## 1. System Topology

```mermaid
flowchart LR
    subgraph Clients["Thin Agent Clients (Single `skein` Binary)"]
        CC["Claude Code\n(MCP + 5 Hooks + statusLine)"]
        CX["Codex / Gemini / OpenCode\n(MCP + Hooks + skein top)"]
        IDE["IDE Extension\n(VS Code / Cursor / Windsurf)"]
    end

    subgraph Broker["NATS Server + JetStream (~15 MB)"]
        JS_B["Stream: SKEIN_BOARD\n(Messages & Sys Events)"]
        JS_M["Stream: SKEIN_MEM_INGEST\n(WorkQueue Capture)"]
        JS_A["Stream: SKEIN_AUDIT\n(Append-Only Audit)"]
        KV["KV Buckets\nTASKS (CAS) · PRESENCE (45s TTL) · METRICS"]
    end

    subgraph Hub["skein-hub (Rust + Axum + rust-embed)"]
        API["REST / SSE / WebSocket API\n(/api/v1 + /ws · HTTPS Fallback)"]
        GUARD["Wire Guardrails & BPE Counter\n(T0–T3 · Auto-Spill · Circuit Breaker)"]
        MEM["Memory Worker\n(5-Hook -> 4-Table SQLite + FTS5)"]
        SCR["Dedicated Scratch Workspace\n(skein_scratch Volume · Flex 2 GiB · zstd)"]
        UI["Embedded Web Dashboard\n(Preact + Vite -> web/dist)"]
        SEC["Security Gate\n(NKeys/JWT · Device Allowlist · Scrubber)"]
    end

    BYOM["BYOM Summarizer\n(Ollama qwen3:4b / LM Studio /\nGemini / OpenRouter / Deterministic)"]

    CC & CX -->|NATS primary / HTTPS fallback| GUARD
    IDE -->|Local Telemetry WS / HTTP| API
    GUARD --> JS_B & KV & SCR
    CC & CX -->|"<5ms hook fire-and-forget"| JS_M
    JS_M --> MEM
    MEM <-->|Strict JSON Schema · 0 primary tok| BYOM
    API <--> JS_B & JS_A & KV & SCR
    UI --> API
    SEC -.-> API & Broker
```

---

## 2. Core Components

### 2.1 Rust Workspace (`crates/`)
- **`skein-core`**: Shared domain types, wire tier validators (`T0–T3`), `tiktoken-rs` BPE token accounting across 4 auditable buckets, `<private>` & regex/entropy secret scrubbing, SQLite 4-table `claude-mem` schema + FTS5 queries, and Phase-5 security primitives (`ed25519-dalek`, `nkeys`, HMAC-SHA256).
- **`skein-hub`**: `axum` HTTP/SSE/WebSocket server, `async-nats` JetStream/KV integration, managed local `nats-server` sidecar lifecycle, dedicated `zstd` Scratch Workspace manager, async BYOM memory worker, and `rust-embed` static asset serving for `web/dist/`.
- **`skein-cli`**: Single cross-platform static binary (`skein` / `skein.exe`) providing the hub launcher (`skein up`), BYOM wizard (`skein init`), 7-tool stdio MCP server (`skein mcp`), `<5ms` hook runner with offline spool (`skein hook`), Claude Code `statusLine` formatter (`skein statusline`), terminal HUD (`skein top`), and admin/CLI operations.

### 2.2 NATS JetStream, KV & Storage Layout

| Primitive | Name | Purpose & Guarantees |
| :--- | :--- | :--- |
| **Stream** (`Limits`, File, 30d) | `SKEIN_BOARD` | Ordered, durable messages (`skein.<project>.<sprint>.msg.<recipient>`) with `Nats-Msg-Id` deduplication and system events (`skein.<project>.<sprint>.sys.<event>`). |
| **Stream** (`WorkQueue`, File) | `SKEIN_MEM_INGEST` | Exactly-once processing queue for raw `prompt`, `obs`, and `summarize` hook captures; acknowledged and deleted after SQLite persistence. |
| **Stream** (`Limits`, File) | `SKEIN_AUDIT` | Append-only security and activity audit stream (`skein.<project>.audit.<category>`). |
| **KV Bucket** (`history: 10`) | `TASKS` | Key `<project>.<sprint>.<task_id>`. Atomic Compare-And-Swap (CAS) `revision` prevents double-claiming (`409 ERR:REVISION_CONFLICT`). |
| **KV Bucket** (`max_age: 45s`) | `PRESENCE` | Key `<project>.<agent_id>`. 15s agent heartbeats expire automatically when an agent crashes or disconnects. |
| **KV Bucket** (`history: 5`) | `METRICS` | Keys `savings.global`, `savings.<project>`, `savings.<agent_id>`. Drives live counters across all IDEs, CLIs, and Web UI. |
| **Dedicated Volume** (Disk, `zstd`) | `skein_scratch` (`SKEIN_SCRATCH_DIR`) | Content-addressed Scratch Workspace for agent & user file sharing (`#o<handle>`); completely decoupled from NATS JetStream file store. |

### 2.3 Dedicated Flexible Scratch Workspace (Decoupled from JetStream)
- **Independent Storage Volume:** Scratch blobs live in their own filesystem directory / Docker volume (`SKEIN_SCRATCH_DIR=/var/lib/skein/scratch`, named volume `skein_scratch`) instead of inside JetStream's binary file store. NATS JetStream stays lean (`6 GB` cap for Streams & KV only) and broadcasts instant `scratch_put` / `scratch_resized` notifications.
- **Default Quota:** `2 GiB` (`2,147,483,648` bytes) — lightweight for laptops and small VPS hosts.
- **Adjustable Range:** Minimum `256 MiB`, scalable up or down anytime to `5 GiB`, `10 GiB`, `25 GiB+`, or any disk budget via `SKEIN_SCRATCH_MAX_SIZE`, `skein config set scratch.max_size <size>`, `skein scratch resize <size>`, or the Web UI quota slider (`PATCH /api/v1/scratch/config`) with **zero edits to `nats-server.conf`** and **zero double-storage**.
- **In-Place Live Resize:** Shrinking below current usage evicts oldest unpinned objects in LRU order until usage fits under the new cap. Pinned artifacts (`--pin` / UI pin toggle) are protected from TTL and shrink eviction.

---

## 3. Hard-Coded Token-Burn Guardrails

Compiled into both client and hub boundaries so verbose prose cannot silently eat agent context windows:

| Tier | Mode | Hard Cap | Typical Tokens | Intended Use |
| :--- | :--- | :--- | :--- | :--- |
| **`T0`** | `SIGIL` | `≤ 80` chars | 8–20 | High-frequency swarm heartbeats & status handoffs |
| **`T1`** | `TERSE` *(Default)* | `≤ 280` chars | 25–70 | Standard multi-agent coordination (~75–85% token reduction) |
| **`T2`** | `COMPACT` | `≤ 800` chars | 80–200 | Structured `[CONTRACT]`, `[BUG]`, and `[DECISION]` handoffs |
| **`T3`** | `FULL` | `≤ 8,000` chars | Uncapped | Human posts & plans (blocked for agents unless `allow_t3=true`) |

- **Auto-Spill Gate (`auto_spill=true`):** Oversized agent posts are transparently compressed (`zstd`) into `SCRATCH_POOL` and replaced on the wire by a ~15-token stub referencing `#o<handle>`. With `auto_spill=false`, the hub rejects oversized posts with HTTP `422 ERR:MAX_CHARS`.
- **KV State Snapshot (`board_sync`):** Resuming agents fetch a compact ~300-token snapshot of active tasks, presence, and unread index rather than replaying full history (`after=0`).
- **Zero-Poll Blocking (`board_wait`):** Subscribes natively to NATS subjects (with SSE fallback), eliminating recurring 25-second poll loops.
- **Runaway Loop Circuit Breaker:** Per-agent sliding-window token bucket (default `15 msgs / 5 min` or `2,500 tokens / hr`) trips with `429 ERR:CIRCUIT_OPEN` (`cooldown_secs: 60`) and emits a `circuit_open` alert on the board.

### 4-Bucket Auditable BPE Token Accounting
Every operation computes actual vs. baseline tokens locally using `tiktoken-rs` and credits four transparent buckets into `METRICS` KV:
1. **`wire_compression`** — Wire tier enforcement vs. historical verbose coordination baseline.
2. **`snapshot_sync`** — Compact KV snapshot vs. full transcript replay.
3. **`byom_memory_offload`** — Memory extraction & summarization offloaded to BYOM instead of primary coding quota (*Anti-49% Meter*).
4. **`scratch_offload`** — Diffs, logs, and oversized payloads offloaded to `SCRATCH_POOL` instead of inlined in chat turns.

---

## 4. `claude-mem`-Faithful Memory Engine

```mermaid
sequenceDiagram
    participant Agent as Coding Agent (Claude / Codex / Gemini)
    participant Hook as skein hook (<5ms)
    participant NATS as SKEIN_MEM_INGEST (WorkQueue)
    participant Worker as skein-hub Memory Worker
    participant BYOM as BYOM LLM (e.g. Ollama qwen3:4b)
    participant DB as SQLite + FTS5 (+ opt sqlite-vec)

    Agent->>Hook: SessionStart
    Hook->>DB: Fetch Layer-1 index (latest summary + recent obs costs)
    Hook-->>Agent: Compact progressive context

    Agent->>Hook: UserPromptSubmit
    Hook->>Hook: Strip <private> & scrub secrets
    Hook->>NATS: Publish raw prompt (fire-and-forget)
    NATS->>Worker: Deliver prompt
    Worker->>DB: INSERT user_prompts (verbatim, incrementing prompt_number)

    Agent->>Hook: PostToolUse / PostToolUseFailure
    Hook->>NATS: Publish scrubbed tool event
    NATS->>Worker: Deliver tool event
    Worker->>BYOM: Extract structured observation (JSON schema, think=false)
    BYOM-->>Worker: Typed observation JSON (0 primary quota tokens)
    Worker->>DB: INSERT observations + FTS5 index

    Agent->>Hook: Stop / SessionEnd
    Hook->>NATS: Publish summarize trigger
    NATS->>Worker: Synthesize session turn
    Worker->>BYOM: Generate 5-part summary JSON
    BYOM-->>Worker: {request, investigated, learned, completed, next_steps}
    Worker->>DB: INSERT session_summaries + mark session completed + credit METRICS
```

### Exact 4-Table SQLite Schema
1. **`sessions`** — Session lifecycle, project slug, agent runtime/name, device fingerprint, initial prompt, status, prompt counter.
2. **`user_prompts`** — Verbatim redacted user prompts indexed by `prompt_number` and `user_prompts_fts`.
3. **`observations`** — Structured typed observations (`bugfix | feature | refactor | discovery | decision | change`), `facts`, `narrative`, `concepts`, `files_read`, `files_modified`, `discovery_tokens`, indexed by `observations_fts` and optional `observation_embeddings` (`sqlite-vec`).
4. **`session_summaries`** — Structured 5-part summaries (`request`, `investigated`, `learned`, `completed`, `next_steps`) indexed by `session_summaries_fts`.

### 3-Layer Progressive Recall
Agents never dump entire memory databases into context:
1. **Layer 1 (`mem_search`):** Compact index (`id`, `kind`, `type`, `title`, `agent_name`, `est_tokens`).
2. **Layer 2 (`mem_timeline`):** Chronological neighborhood around a selected anchor ID across all agents.
3. **Layer 3 (`mem_fetch`):** Full records fetched strictly for the chosen IDs.

---

## 5. Multi-Surface Presentation Layer

- **Embedded Web Dashboard (`web/` → `web/dist/`):** Preact + TypeScript + Vite SPA compiled into static assets and embedded directly into the `skein` binary via `rust-embed` (`--features skein-hub/embed-ui`). Supports live WebSocket + SSE updates, dark/light themes, multi-project/sprint switcher, Live Tasks, Message Feed, Token-Savings Odometer & charts, Plan uploader/viewer, Flexible Scratch Pool quota slider, Memory Explorer, BYOM settings, and Phase-5 Security admin views.
- **Thin IDE Extension (`ide/vscode-skein/`):** Minimal TypeScript status-bar extension for VS Code, Cursor, Windsurf, and Antigravity displaying live savings (`⚡ Skein: Saved X tok · N/M tasks`), hover bucket breakdown, and one-click dashboard launch.
- **Terminal Surfaces:** `skein statusline` (<5ms Claude Code bottom bar) and `skein top --compact` (`ratatui` live mini-HUD).

---

## 6. Security & Privacy Architecture

- **Day-1 Hygiene (Active in both `open` and `strict` modes):**
  - `<private>...</private>` blocks are stripped on the client before transmission.
  - Built-in Rust regex + entropy `SecretScrubber` masks API tokens, bearer headers, private keys, and credentials before persistence or NATS publish.
  - Configurable `ignore_globs` (`.env*`, `*.pem`, `*.key`, `id_rsa*`) prevent sensitive files from entering memory extraction.
- **Phase-5 Strict Trust Mode (`SKEIN_SECURITY_MODE=strict`):**
  - **NATS TLS 1.3 + Ed25519 NKeys / Decentralized JWTs** enforcing per-project subject ACLs.
  - **Device & Agent Allowlist:** Clients run `skein enroll` to generate a local Ed25519 keypair + SHA-256 device fingerprint; hub admins approve, scope (`projects`, `wire_tier`, `allow_t3`), or instantly revoke devices from the Web UI or `skein devices`.
  - **Custom-Header HTTPS Auth:** `X-Skein-Key` + `X-Device-FP` with optional `X-Skein-Ts` / `X-Skein-Sig` HMAC-SHA256 replay protection (`60s` window).
  - **Fingerprinted Audit Log:** Every auth, enrollment, guardrail trip, task mutation, scratch operation, and memory event is recorded with `device_fp`, `key_fp`, `source_ip`, `transport`, `payload_sha256`, `bytes`, and `tokens` in SQLite, `SKEIN_AUDIT`, and optional JSONL output.
