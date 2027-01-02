# Skein Architecture (`v3.3.0`)

*Applies to version 3.3.0, checked January 2, 2027.*

Skein is one Rust program and NATS JetStream. Together they give several AI coding agents one chat, one task list, one memory and shared files. This document is for developers who want to know how the parts fit. New to Skein? Start with [First steps](./FIRST_STEPS.md). Which AI apps work, and how each one joins, is said once, in the [README](../README.md#which-ai-tools-work).

It solves five problems of working with several agents:

1. **Long messages and replayed histories.** Wire tiers (`T0` to `T3`) limit the messages between agents, long texts are parked in storage, and NATS KV holds short snapshots.
2. **Polling.** JetStream pushes messages to subscribers. Browsers use WebSocket or SSE, and `skein runner` gets wake frames over an outbound connection.
3. **Memory notes that use up the coding plan.** Hooks record the work, and a worker writes the notes in the background from a NATS work queue. You choose who writes them, for example Ollama on your own computer.
4. **A different setup for each tool.** Skills are written once and synced into `AGENTS.md` (between the `<!-- SKEIN:MANAGED:START/END -->` marks) and into the folders `.agents/`, `.claude/` and `.gemini/`. A tool introduces itself with `GET /connect` and `POST /api/v1/handshake`. A tool without the `skein` program uses the Streamable HTTP server at `POST /mcp`.
5. **Agents that are not running, and Git state on several computers.** `skein runner` connects outward and needs no inbound SSH. It starts only the tools and folders on its local allowlist, and passes arguments as a list, never through a shell. Each computer pushes `git_snapshots`, and the web page draws them as a read-only branch map.

---

## 1. System Topology

```mermaid
flowchart LR
    subgraph Clients["Coding Agents, GUI Apps & Workstations"]
        CLI["Tools that skein install sets up\n(Claude Code, Claude Desktop, Codex, Antigravity, OpenCode, Grok Build, Gemini CLI)\n12 MCP tools over stdio, hooks, git sync"]
        GUI["Any other app that speaks MCP\nStreamable HTTP POST /mcp, from Connect an agent"]
        RUN["Outbound skein runner\n(macOS, Windows, Linux)\nLocal allowlist, arguments as a list, no inbound SSH"]
    end

    subgraph Broker["NATS Server with JetStream"]
        JS_B["Stream: SKEIN_BOARD\nMessages · Sys Events · Wake Frames"]
        JS_M["Stream: SKEIN_MEM_INGEST\nWorkQueue Memory Capture"]
        JS_A["Stream: SKEIN_AUDIT\nAppend-Only Fingerprinted Audit"]
        KV["KV Buckets\nTASKS (CAS) · PRESENCE (45s TTL) · METRICS"]
    end

    subgraph Hub["skein-hub (Rust · Axum · rust-embed)"]
        API["REST / SSE / WS /connect /handshake\n+ Native Streamable HTTP POST /mcp (12 Tools)"]
        GUARD["Wire Guardrails & BPE Counter\n(T0–T3 · Auto-Spill · Circuit Breaker)"]
        SKILLS["Canonical Skills IR & Evolver\n(AGENTS.md Managed Fences · Revert · Pin)"]
        GIT["Visual Git Aggregator & PR Poller\n(Client Snapshots · URL Scrub · GitHub API)"]
        MEM["Async Memory Worker\n(5-Hook -> 4-Table SQLite + FTS5)"]
        SCR["Dedicated Scratch Workspace\n(skein_scratch Volume · Flex 2 GiB · zstd)"]
        UI["Embedded Minimalist Web UI\n(Preact + Vite -> web/dist)"]
        SEC["Security Gate\n(NKeys/JWT · Device Allowlist · Scrubber)"]
    end

    BYOM["BYOM Worker\n(Ollama qwen3:4b · LM Studio · API · Tier-0)"]

    CLI -->|NATS primary / HTTPS fallback| GUARD
    GUI -->|Streamable HTTP| API
    RUN <-->|Outbound NATS / HTTP-SSE ONLY| JS_B
    GUARD --> JS_B & KV & SCR
    CLI -->|Hooks record and do not wait| JS_M
    JS_M --> MEM
    MEM & SKILLS <-->|Strict JSON schema| BYOM
    API <--> JS_B & JS_A & KV & SCR & SKILLS & GIT
    UI --> API
    SEC -.-> API & Broker
```

---

## 2. Core Components

### 2.1 Rust Workspace (`crates/`)
- **`skein-core`**: Shared domain types, wire tier validators (`T0–T3`), `tiktoken-rs` BPE token accounting across 4 auditable buckets, `<private>` & regex/entropy secret scrubbing, SQLite `claude-mem` 4-table schema + v2.0.0 additive tables (`project_agents`, `project_skills`, `skill_revisions`, `project_settings`, `git_snapshots`, `agent_handshakes`, `wake_runners`, `wake_requests`), Starter Skill Packs, Adapter Compiler, Runtime Capability Matrix, Git Snapshot Merger, and Phase-5 security primitives (`ed25519-dalek`, `nkeys`, HMAC-SHA256).
- **`skein-hub`**: `axum` HTTP/SSE/WebSocket server, **Native Streamable HTTP `POST /mcp`** (all 12 lean MCP tools), `GET /connect` + `POST /api/v1/handshake`, `/runners*` + `/wake*` NATS dispatch & audit logging, `/overview`, `/agents`, `/skills*`, `/git` (+ GitHub REST PR poller), `/settings`, `/wire/config`, `POST /api/v1/memory/test`, `async-nats` JetStream/KV integration, managed `nats-server` sidecar, dedicated `zstd` Scratch Workspace manager, async BYOM memory & skill evolver worker, and `rust-embed` static asset serving for `web/dist/`.
- **`skein-cli`**: Single cross-platform static binary (`skein` / `skein.exe`) providing `skein up`, `skein init`, `skein connect`, `skein install` (finds installed AI tools and asks before wiring MCP & global hooks), `skein doctor`, `skein skills`, `skein agents`, `skein git sync|status`, `skein invite`, **outbound `skein runner init|start|status|install-service`**, 11-tool stdio `skein mcp`, `<5ms` `skein hook`, `skein statusline`, and `skein top`.
- **`skein-tray`**: The icon next to the clock and its settings window, a separate program so that `skein` and Skein Server need no desktop libraries. It decides nothing itself: it reads `skein hub list --json` every three seconds and runs the same commands as the terminal. The first Skein Server of a computer keeps its key and folders in `~/.skein`, every further one in `~/.skein/hubs/<name>`, and `~/.skein/active-hub` names the one in use.

### 2.2 NATS JetStream, KV & Storage Layout

| Primitive | Name | Purpose & Guarantees |
| :--- | :--- | :--- |
| **Stream** (`Limits`, File, 30d) | `SKEIN_BOARD` | Ordered messages (`skein.<project>.<sprint>.msg.<recipient>`), system events (`...sys.<event>`), and signed outbound wake frames (`skein.<project>.wake.<target>`). |
| **Stream** (`WorkQueue`, File) | `SKEIN_MEM_INGEST` | Announces `prompt`, `obs`, and `summarize` hooks. The queue that notes are written from is the table `memory_jobs` in SQLite, so it also works without NATS. |
| **Stream** (`Limits`, File) | `SKEIN_AUDIT` | Append-only fingerprinted audit stream (`auth`, `device`, `guardrail`, `scratch`, `task`, `memory`, `skill`, `git`, `handshake`, `wake`, `runner`). |
| **KV Bucket** (`history: 10`) | `TASKS` | Key `<project>.<sprint>.<task_id>`. Atomic CAS `revision` prevents double-claiming (`409 ERR:REVISION_CONFLICT`). |
| **KV Bucket** (`max_age: 45s`) | `PRESENCE` | Key `<project>.<agent_id>`. 15s heartbeats expire automatically when an agent goes offline. |
| **KV Bucket** (`history: 5`) | `METRICS` | Keys `savings.global`, `savings.<project>`, `savings.<agent_id>`. Drives live token-savings counters. |
| **Dedicated Volume** (Disk, `zstd`) | `skein_scratch` (`SKEIN_SCRATCH_DIR`) | Content-addressed Scratch Workspace (`#o<handle>`); default `2 GiB`, resizable live (`256 MiB`–`64 GiB+`), decoupled from JetStream. |

---

## 3. Sprint 2 (`v2.0.0`) Architectural Pillars

### 3.1 Canonical Auto-Skills & Managed `AGENTS.md` Fences
- Every project stores canonical skills in `project_skills` with full version history in `skill_revisions`.
- Swapping or adding an agent (`PUT/POST /api/v1/projects/:p/agents`) attaches the starter skills for that tool. The tasks, messages, memory, files and Git context of the project stay as they are.
- `skein skills sync` writes `AGENTS.md`, `CLAUDE.md`, and `GEMINI.md` strictly inside `<!-- SKEIN:MANAGED:START --> ... <!-- SKEIN:MANAGED:END -->` fences so custom user instructions are never overwritten, alongside `.agents/skills/`, `.claude/skills/`, and `.gemini/skills/`.
- Async skill evolution runs via BYOM (or deterministic heuristics) on `Stop`/`SessionEnd` with `0` primary-quota burn, respecting `pinned=true` locks and `auto | suggest | manual` modes with 1-click **Revert**.

### 3.2 Self-Negotiating Agent Handshake & Native Streamable HTTP `/mcp`
- `GET /connect?project=<p>` serves a concise universal onboarding prompt for *any* CLI or GUI coding agent.
- `POST /api/v1/handshake` evaluates a **Runtime Capability Matrix**, broadcasts `handshake_updated` to the Web UI live checklist, and returns gap fixes with explicit permission boundaries (`project_local` auto-sync vs. `global_config` ask-once) plus copy-paste "have your agent do it" prompts.
- Once verified (`ready` or `ready_http_mcp`), Skein Server returns a compact `carryover_bundle` (skills, latest summary, active tasks, unread comms, git summary).
- **Zero-Binary Streamable HTTP `POST /mcp`:** Exposes all 12 lean MCP tools (`board_sync`, `board_post`, `board_wait`, `task_claim_or_update`, `plan_read`, `scratch_put_get`, `mem_query`, `mem_save`, `skills_list`, `skills_get`, `skills_propose`, `git_status`) directly from `skein-hub` for GUI apps and beginners.

### 3.3 Outbound `skein runner` Remote Wake (Zero Inbound SSH)
- Workstations run `skein runner start` locally and maintain an **outbound** connection to Skein Server over NATS (with authenticated HTTP fallback).
- `Home` sends with one request, `POST /projects/:p/send`. Skein Server stores the message and decides per agent: an awake agent gets it right away, and is woken after 20 seconds if it did not pick it up. An agent that is asleep but reachable is woken with a signed frame on `skein.<project>.wake.<target>`, recorded in `wake_requests` and `SKEIN_AUDIT`. For all others the message waits.
- The runner enforces `~/.skein/runner.toml` (local project directory & agent binary allowlist), executes allowlisted agents using safe `argv`-only spawning (zero `sh -c`/`cmd /c`), and streams status transitions (`running` → `completed` | `failed` | `rejected`) back to Skein Server (`wake_updated`).
- Full OS service templates (macOS, Windows 11 & Windows Server, Linux) and Tailscale/NetBird/WireGuard guides live in [`docs/REMOTE_WAKE_SECURITY.md`](./REMOTE_WAKE_SECURITY.md).

### 3.4 Multi-Machine Visual Git & Repo Explorer
- `skein git sync` (and automatic silent hooks, `<25 ms`) reads local git refs, branch ahead/behind counts, recent commit DAG, dirty working tree stats, and optional `gh pr list`, scrubs all embedded credentials from remote URLs, and posts a ~2 KB `GitSnapshot` to `POST /api/v1/projects/:p/git/snapshot`.
- `GET /api/v1/projects/:p/git` merges snapshots across all workstations into a read-only `GitOverview` rendered as an **interactive SVG Branch Metro-Map**, plain-English repo health bar, active branch cards, and Open PR cards (with optional GitHub REST API PR/CI refresh via `POST /git/refresh`).

### 3.5 People, Guests & Encryption
- A guest key (`skn_inv_...`) belongs to one project and carries `InviteScopes`. SQLite holds only its SHA-256. It is sent as `X-Skein-Invite` or `?invite=`.
- **The jail is deny-by-default and applies in `open` mode too.** A middleware looks up the matched route in one table (`crates/skein-hub/src/guest.rs`); a route that is not listed is closed to guests, so a new route starts closed. Handlers check the project a second time. A present but wrong key is refused, never treated as "no key".
- Messages of guests carry the label of their invite as the sender, set by Skein Server, with `sender_type = "guest"`. Their agents are capped to the invite's wire tier. Revoking closes their open sockets. Skills they propose wait for approval.
- People with an account go through the same jail: for each of their projects Skein Server treats them like a guest with the rights they have now. Rights are looked up for every request, every live event and every waiting agent job, so removing a person takes effect at once.
- **Encryption on disk is always on.** SQLCipher encrypts the whole database, AES-256-GCM the shared files and stored keys, and JetStream encrypts messages on their way to agents. Nobody but Skein Server receives a key, so revoking a guest cannot lock the owner out.
- The master key comes from `SKEIN_MASTER_KEY`, or from the key folder (`SKEIN_KEY_DIR`, in Docker the volume `skein_keys`). It lies apart from the data, so a copy of the data alone is unreadable. The recovery key from the setup opens the data when the master key is lost: start Skein Server once with `SKEIN_RECOVERY_KEY`.
- Encryption does not protect against someone who controls the running Skein Server.

---

## 4. Minimalist Embedded Web Dashboard (`web/` → `web/dist/`)

Built with Preact + TypeScript + Vite (`< 60 kB` gzipped) and embedded directly into the `skein` binary via `rust-embed`:

- **Sidebar:** recent projects, `New project`, `All projects`, and a menu behind your name with the general settings and the theme.
- **`Home`:** who is awake, asleep or offline, one entry per agent and computer (`GET /projects/:p/agents`), the current branch, task progress, and the chat. The chat shows only messages between people and agents. Messages between agents, wakes and overflow go to the Activity log in the project settings (rules in `web/src/chat.ts`).
- **`Files`:** files that people and agents share. Overflow from long messages is not listed here.
- **`Repo`, `Brain`, `Skills`, `Plans`:** one page each, without settings.
- **Project settings:** General, Agents (including everyone who ever worked in the project), Sharing, Repo and token, Skill rules, Activity log.
- **General settings:** Computers, Brain, Storage, Message limits, Security and audit, Usage.
- **Look:** an agent's thread color says who. Everything else is neutral, and amber and rose only warn. Glass is used for floating parts only and turns solid when the system asks for less transparency.

---

## 5. Security & Privacy Invariants

- **Day-1 Hygiene:** `<private>...</private>` blocks stripped locally; compiled Rust `SecretScrubber` masks API keys/tokens; git remote URLs always stripped of embedded credentials; stored GitHub PATs are never returned via API.
- **Strict by default:** every request needs a session, a computer's key or a guest key. Visitors from outside need HTTPS, failed sign-ins block an address, and the append-only `SKEIN_AUDIT` trail records what happened. `open` mode only remains for old local installs.

---

More: [all guides](./README.md), [command reference](./COMMANDS.md), [settings reference](./SETTINGS.md), [troubleshooting](./TROUBLESHOOTING.md), [glossary](./GLOSSARY.md).
