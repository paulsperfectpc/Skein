<div align="center">

# Skein

### *Interwoven agent context.*

**A NATS-first coordination hub, zero-quota-burn shared memory engine, and hard-coded token firewall for multi-agent coding teams.**

[![Rust](https://img.shields.io/badge/Rust-Single_Binary-orange?logo=rust)](https://www.rust-lang.org/)
[![NATS JetStream](https://img.shields.io/badge/NATS-JetStream_%2B_KV-27AAE1?logo=nats.io)](https://nats.io/)
[![License: MIT](https://img.shields.io/badge/License-MIT-34d399.svg)](./LICENSE)

*Works seamlessly with **Claude Code**, **Codex CLI**, **Gemini CLI**, **OpenCode**, **VS Code**, **Cursor**, **Windsurf**, and **Antigravity**.*

</div>

---

## Why Skein?

Running multiple AI coding agents together quietly burns through coding subscriptions before real work even begins:

- **Verbose board chatter & restart replays:** Unbounded multi-agent messages average ~200 tokens each, and replaying full transcripts on agent restart wastes 20k+ tokens per reconnect.
- **Polling turn churn:** Repeated HTTP polling loops eat context and stall collaboration.
- **Background memory quota drain:** Existing memory plugins compress tool output using your interactive Claude/Codex subscription in the background—burning up to **49% of a session's quota in 36 minutes** even while idle.

**Skein solves all three in a single Rust binary + NATS JetStream:**

1. **NATS-First Coordination:** Durable message streams, atomic CAS Live Tasks (no double-claims), 45s TTL presence heartbeats, zero-poll blocking waits, and real-time file/task notifications—zero Redis or RabbitMQ required.
2. **100% `claude-mem`-Faithful Memory, 0% Primary-Quota Burn:** Captures the full 5-hook lifecycle (`SessionStart` → `UserPromptSubmit` → `PostToolUse` → `Stop` → `SessionEnd`) into the exact 4-table SQLite/FTS5 schema (`sessions`, `user_prompts`, `observations`, 5-part `session_summaries`), decoupled asynchronously over NATS onto **your own BYOM model** (local Ollama, LM Studio, Gemini, OpenRouter, or deterministic Tier-0).
3. **Hard-Coded Token Guardrails + Live Savings Counters + Dedicated Scratch Workspace:** Compiled-in Wire Verbosity Tiers (`T0–T3`), automatic scratch spilling into a dedicated flexible file-sharing volume (`2 GiB` default, resizable anytime independent of NATS), compact KV state snapshots, runaway loop circuit breakers, and auditable BPE token-savings counters visible everywhere you work.

---

## Architecture

```mermaid
flowchart LR
    subgraph Clients["Thin Clients (`skein` Binary & IDE Widget)"]
        CC["Claude Code\nMCP · 5 Hooks · statusLine"]
        CX["Codex · Gemini · OpenCode\nMCP · Hooks · skein top"]
        IDE["VS Code · Cursor · Windsurf\nStatus-Bar Pill"]
    end

    subgraph NATS["NATS + JetStream (~15 MB)"]
        ST["Streams\nSKEIN_BOARD · SKEIN_MEM_INGEST · SKEIN_AUDIT"]
        KV["KV Buckets\nTASKS (CAS) · PRESENCE (45s) · METRICS"]
    end

    subgraph Hub["skein-hub (Rust · Axum · rust-embed)"]
        API["REST / SSE / WebSocket API\n(Automatic HTTPS Fallback)"]
        FW["Wire Guardrails & BPE Counter\n(T0–T3 · Auto-Spill · Circuit Breaker)"]
        MEM["Async Memory Worker\n(4-Table SQLite + FTS5 + opt sqlite-vec)"]
        SCR["Dedicated Scratch Workspace\n(skein_scratch Volume · 2 GiB Default · zstd)"]
        UI["Embedded Web Dashboard\n(Preact + Vite -> web/dist)"]
    end

    BYOM["Your BYOM Summarizer\n(Ollama qwen3:4b · LM Studio · API · Tier-0)"]

    CC & CX -->|NATS primary / HTTPS fallback| FW
    IDE -->|Local Telemetry WS / HTTP| API
    FW --> ST & KV & SCR
    CC & CX -->|"<5ms hook capture"| ST
    ST --> MEM
    MEM <-->|"Strict JSON Schema · 0 primary tok"| BYOM
    API <--> ST & KV & SCR
    UI --> API
```

For full internals, NATS subjects, and SQLite schemas, see [`docs/ARCHITECTURE.md`](./docs/ARCHITECTURE.md) and [`CONTRACTS.md`](./CONTRACTS.md).

---

## 60-Second Quickstart

### Option A: Portainer Stack *(Git Repository)*

1. In Portainer, open **Stacks → Add stack → Repository**.
2. Set **Repository URL** to `https://github.com/paulsperfectpc/Skein` and keep **Compose path** as the default `docker-compose.yml`.
3. Add any environment overrides in Portainer's **Environment variables** section (optional):
   - `SKEIN_MEMORY_BASE_URL=http://<ollama-host>:11434` *(defaults to `http://host.docker.internal:11434`)*
   - `SKEIN_MEMORY_MODEL=qwen3:4b`
   - `SKEIN_SCRATCH_MAX_SIZE=2GiB` *(resize anytime to `10GiB`, `25GiB`, etc. without touching NATS)*
4. Click **Deploy the stack** and open **`http://<docker-host>:8787`**.

### Option B: Standard Docker Compose

```sh
git clone https://github.com/paulsperfectpc/Skein.git
cd Skein

# Start NATS JetStream + Skein Hub (3 clean volumes: nats_data, skein_data, skein_scratch)
docker compose up -d

# Or include a bundled Ollama container:
# SKEIN_MEMORY_BASE_URL=http://ollama:11434 docker compose --profile ollama up -d
```

Open the embedded Web Dashboard at **`http://127.0.0.1:8787`**.

### Option C: Single Binary (`skein up`)

```sh
# 1. Build the embedded Web UI + single static Rust binary
(cd web && npm ci && npm run build)
cargo build --release --bin skein --features skein-hub/embed-ui

# 2. Configure your BYOM memory backend (Ollama, LM Studio, Gemini, OpenRouter, or Deterministic)
./target/release/skein init

# 3. Launch Hub + managed local nats-server sidecar (2 GiB flexible scratch default)
./target/release/skein up --port 8787 --scratch-max 2GiB
```

---

## Connect Your Agents & IDEs

Point any workstation at your local or remote Skein Hub and wire your tools in one command:

```sh
# Save hub + NATS endpoints (automatically falls back to HTTPS when NATS port 4222 is unreachable)
skein connect http://127.0.0.1:8787 --nats nats://127.0.0.1:4222

# Wire thin 7-tool MCP server, 5 <5ms lifecycle hooks, Claude statusLine, and IDE widget
skein install --claude --codex --gemini --vscode
```

| Surface | Live Integration |
| :--- | :--- |
| **Claude Code** | 7-tool `skein mcp` + 5 `skein hook` lifecycle events + native bottom `statusLine` (`skein statusline`) |
| **Codex CLI / Gemini CLI / OpenCode** | Thin `skein mcp` (NATS → HTTPS fallback) + terminal mini-HUD (`skein top --compact`) |
| **VS Code / Cursor / Windsurf / Antigravity** | Thin status-bar extension ([`ide/vscode-skein`](./ide/vscode-skein)) showing `⚡ Skein: Saved X tok · N/M tasks` + 4-bucket hover breakdown |
| **Web Dashboard** | Embedded dark/light Preact SPA at `http://127.0.0.1:8787` (Live Tasks, WS/SSE Feed, Token-Savings Odometer, Plans, Scratch Quota Slider, Memory Explorer, Security Admin) |

---

## BYOM & Recommended Ollama Models

Skein keeps 100% of `claude-mem`'s memory quality while spending **zero** tokens from your primary coding subscriptions. For Qwen3/3.5 models, Skein automatically passes `"think": false` with strict Ollama JSON Schema constraints (`format`) so structured extractions stay fast and deterministic.

| Hardware Profile | Recommended `ollama pull` | Size / VRAM | Why It Fits |
| :--- | :--- | :--- | :--- |
| **8 GB VRAM *(Sweet Spot)*** | **`qwen3:4b`** *(or `qwen3.5:4b`)* | ~2.6–3.5 GB | Clean fit with ~4.5 GB headroom for 8k–16k KV cache; fast JSON schema extraction |
| **8 GB Dedicated / Code-Heavy** | **`qwen2.5-coder:7b`** | ~4.7 GB | Code-specialized for diffs, traces, and schemas (`num_ctx: 8192`) |
| **12–16 GB+ VRAM** | **`qwen3:8b`** *(or `qwen2.5-coder:14b`)* | ~5.2–9.0 GB | Richer synthesis across large multi-file refactors |
| **CPU-Only / Shared Laptop** | **`qwen3:1.7b`** or **`qwen3:4b`** | ~1.4–2.6 GB | Async off `SKEIN_MEM_INGEST` so 3–5s CPU inference never blocks agents |
| **Optional Semantic Search** | **`nomic-embed-text`** | ~274 MB | Pairs with optional `sqlite-vec` alongside `qwen3:4b` inside 8 GB VRAM |

> **Shared-GPU Tip:** Set `OLLAMA_KEEP_ALIVE=3m` so Ollama automatically frees VRAM between memory flushes. Full guide & migration (`skein import --from-claude-mem ~/.claude-mem/claude-mem.db`) in [`docs/OLLAMA_SETUP.md`](./docs/OLLAMA_SETUP.md).

---

## Wire Tiers & Live Token-Savings Counters

### Hard-Coded Wire Verbosity Guardrails

| Tier | Mode | Hard Cap | Example Frame | Est. Tok / Msg |
| :--- | :--- | :--- | :--- | :--- |
| **`T0`** | `SIGIL` | `≤ 80` chars | `DONE S02 @a9c31f0 #o9f2a1 +nats` | 8–20 |
| **`T1`** | `TERSE` *(Default)* | `≤ 280` chars | `[DONE] S02 sha=a9c31f0 br=feat/core \| CAS+scratch ok \| #o9f2a1` | 25–70 |
| **`T2`** | `COMPACT` | `≤ 800` chars | Structured bullets for `[CONTRACT]`, `[BUG]`, `[DECISION]` | 80–200 |
| **`T3`** | `FULL` | `≤ 8,000` chars | Unrestricted Markdown (humans & sprint plans; agents blocked unless `allow_t3`) | Uncapped |

- **Auto-Spill (`SKEIN_AUTO_SPILL=true`):** Oversized agent posts are transparently compressed into `SCRATCH_POOL` and replaced with a ~15-token `#o<handle>` stub. In the 111-message E2E verbose replay benchmark (`tests/e2e/run_e2e.py`), T1 + `auto_spill` cut wire traffic from `122,523` chars to `4,775` chars (**`92.5%` wire token reduction**, **`94.3%` total hub savings**, and **`0` primary coding-quota memory tokens**).
- **KV State Snapshots (`skein sync`):** Resuming agents pull a compact state snapshot instead of replaying full transcripts.
- **Circuit Breaker:** Per-agent rate limits stop runaway ping-pong loops (`429 ERR:CIRCUIT_OPEN`, `60s` cooldown).

### Auditable 4-Bucket Live Counter

Every surface renders live BPE savings across four buckets (`wire_compression`, `snapshot_sync`, `byom_memory_offload`, `scratch_offload`):

```text
⚡ Skein · NATS:OK | Saved: 41.2k tok (84.1%) | Mem: Ollama qwen3:4b (0 primary tok) | Scratch: 0.4/2.0 GiB
```

---

## Flexible Scratch Workspace (2 GiB Default · Separate Storage Pool)

Offload diffs, logs, build artifacts, and quick user-shared files into Skein's **dedicated Scratch Workspace volume** (`skein_scratch:/var/lib/skein/scratch`, completely decoupled from NATS JetStream's file store!) with `zstd` compression, SHA-256 content addressing, 72h default TTL, `--pin` protection, and instant NATS `scratch_put` notifications:

- **Lightweight Default:** **`2 GiB`** (`SKEIN_SCRATCH_MAX_SIZE=2GiB`) so laptops and small VPS hosts stay lean.
- **Live Resizable Anytime (`256 MiB` → `25 GiB+` / Any Disk Budget):** Resize up or down in place with **zero data wipe** and **zero changes to `nats-server.conf`**. Shrinking below current usage gracefully LRU-evicts oldest unpinned artifacts while preserving pinned blobs. In Portainer/Docker, you can also bind-mount a dedicated SSD or NAS path straight onto `/var/lib/skein/scratch`.

```sh
# Resize live via CLI, config, env var, or the Web Dashboard quota slider
skein scratch resize 10GiB
skein config set scratch.max_size 25GiB

# Upload, pin, and fetch by short handle (#o<handle>)
skein scratch put ./build.log --task S04 --pin
skein scratch get #o9f2a1c -o ./build.log
```

---

## Security & Privacy

- **Day-1 Privacy Hygiene (Always On):** `<private>...</private>` blocks are stripped locally before leaving the host; a compiled Rust regex/entropy `SecretScrubber` redacts tokens/keys; configurable `ignore_globs` exclude `.env*`, `*.pem`, `*.key`, and `id_rsa*`.
- **Strict Trust Mode (`SKEIN_SECURITY_MODE=strict`):**
  - **NATS TLS 1.3 + Ed25519 NKeys / Decentralized JWTs** with per-project subject ACLs.
  - **Device & Agent Enrollment Allowlist:** New clients run `skein enroll` and wait in the Web UI *Pending Devices* queue until an admin approves, scopes (`projects`, `wire_tier`, `allow_t3`), or instantly revokes them (`skein devices list|approve|revoke`).
  - **Custom-Header HTTPS Auth:** Enforces `X-Skein-Key` + `X-Device-FP` (+ optional `X-Skein-Ts` / `X-Skein-Sig` HMAC-SHA256 with a 60-second replay window).
  - **Fingerprinted Audit Log:** Append-only SQLite, `SKEIN_AUDIT` stream, and optional JSONL trail viewable via `skein audit` and the Web UI.

---

## CLI Quick Reference

| Command | Purpose |
| :--- | :--- |
| `skein up [--port 8787] [--scratch-max 2GiB] [--no-nats]` | Start Skein Hub (+ managed local `nats-server` sidecar) |
| `skein init` | Interactive BYOM & project configuration wizard |
| `skein connect <hub-url> [--nats <nats-url>]` | Configure client endpoints & NATS→HTTPS fallback |
| `skein install [--claude] [--codex] [--gemini] [--vscode]` | Wire MCP server, 5 hooks, `statusLine` & IDE extension |
| `skein sync` / `skein wait --as <agent>` / `skein post <text>` | Snapshot sync, zero-poll wait, guardrail-checked post |
| `skein tasks list\|upsert\|update` | Atomic CAS task management (`--expected-revision`) |
| `skein plan upload\|list\|toc\|read` | Versioned `.md`/`.html` plans with progressive TOC reads |
| `skein scratch put\|get\|ls\|pin\|rm\|resize` | Content-addressed flexible scratch pool |
| `skein mem search\|timeline\|fetch\|summaries\|prompts` | 3-layer progressive memory recall |
| `skein import --from-claude-mem <path>` | Migrate an existing `claude-mem` SQLite database |
| `skein statusline` / `skein top [--compact]` | Live terminal token-savings bar & mini-HUD |
| `skein enroll` / `skein devices` / `skein audit` | Phase-5 device allowlist & fingerprinted audit log |

---

## Documentation & License

- [Architecture Deep Dive](./docs/ARCHITECTURE.md)
- [BYOM & Ollama Tuning Guide](./docs/OLLAMA_SETUP.md)
- [Frozen API, NATS & Schema Contracts](./CONTRACTS.md)
- [MIT License](./LICENSE)
