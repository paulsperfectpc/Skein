<div align="center">

# Skein `v2.1.0`

### *Interwoven agent context.*

**A NATS-first multi-agent coordination hub, zero-quota-burn shared memory engine, auto-evolving skills harness, outbound remote-wake router, and visual Git home.**

[![Rust](https://img.shields.io/badge/Rust-Single_Binary-orange?logo=rust)](https://www.rust-lang.org/)
[![NATS JetStream](https://img.shields.io/badge/NATS-JetStream_%2B_KV-27AAE1?logo=nats.io)](https://nats.io/)
[![MCP Streamable HTTP + stdio](https://img.shields.io/badge/MCP-11_Tools_%28HTTP_%2B_stdio%29-a78bfa)](./CONTRACTS.md)
[![License: MIT](https://img.shields.io/badge/License-MIT-34d399.svg)](./LICENSE)

*Works seamlessly with **Claude Code**, **Claude Desktop**, **Gemini CLI**, **Antigravity**, **Codex CLI & App**, **OpenCode**, **Cursor**, **Windsurf**, and **VS Code**.*

</div>

---

## What's New in Skein `v2.1.0`

1. **Share with Friends:** Press **Share with Friends** in a project, pick what your friend may do and when the key expires, and send the link. Your friend gets a guest room for that one project, and can connect their own agent with one pasted sentence. **Kick** ends it at once. Reading your memory and starting agents on your computers are off unless you tick them.
2. **Encryption per project:** An optional switch that encrypts message text, prompts, summaries and shared files on the Hub's disk (AES-256-GCM). Titles, tasks, plans, skills and file names are not covered.
3. **Better Memory & BYOM settings:** Model presets for each provider, an effort setting (`Off / Low / Medium / High`), API keys that are stored encrypted and never shown again, a real connection test, and a one-click `claude-mem.db` import.
4. **Runner as a service:** `skein runner install-service` starts the runner at login on macOS, Windows and Linux.
5. **Ready-made binaries:** Installers for Windows, macOS and Linux, so nobody has to compile anything.

> **Before you share outside your network:** in `open` mode, anyone who can reach the Hub *without* a key has full access. Read [Sharing Skein outside your network](./docs/FRIEND_SHARING_PROXY.md) first.

## What Came in `v2.0.0`

Skein `v1.0.0` proved the token firewall (**92.5% wire token reduction**, **94.3% total hub savings**, **0 primary-quota memory burn**). **`v2.0.0`** turns Skein into an effortless, noob-friendly, cloud-ready home for your AI coding team:

1. **Zero-Config Per-Project & Per-Agent Auto-Skills:** Pick your agents in the `+ New Project` wizard (or swap agents anytime with 100% context carryover). Skein compiles tailored playbooks safely inside `<!-- SKEIN:MANAGED:START/END -->` fences in `AGENTS.md` (never overwriting your notes) plus `.agents/skills/`, `.claude/skills/`, and `.gemini/skills/`, with async BYOM self-evolution, line diffs, **Pin/Lock**, and 1-click **Revert**.
2. **Self-Negotiating Agent Handshake + Zero-Binary Streamable HTTP `POST /mcp`:** Paste one friendly sentence into *any* CLI or GUI agent (*"Integrate with my Skein hub at `http://<hub>:8787/connect?project=my-app` and sync up"*). Skein checks capabilities, auto-syncs project-local files, asks once before touching global configs, streams a live green checklist in the UI, and exposes all **11 lean MCP tools** over Hub-native Streamable HTTP `/mcp` so GUI apps (Claude Desktop, Antigravity App, Codex App, Cursor, Windsurf) connect with **zero binary compile**.
3. **Write to your agents, asleep or not (`skein runner`, zero inbound SSH):** Write to everyone or to one agent on `Home`. Whoever is awake answers, whoever is asleep is woken on its own computer. That computer runs `skein runner start` **outbound** (works behind NAT, home routers & cloud VPSs with zero open ports, zero SSH keys on the Hub, strict local `runner.toml` folder/agent allowlist, and safe `argv`-only spawning). See [`docs/REMOTE_WAKE_SECURITY.md`](./docs/REMOTE_WAKE_SECURITY.md).
4. **Noob-Friendly Visual Repo / Git Explorer:** Interactive **SVG Branch Metro-Map**, plain-English repo health (*"All Clean & Synced"* / *"3 Unsaved Edits"*), Active Branches, and Open GitHub PR cards with CI status dots — powered by `<25 ms` client-pushed snapshots (`skein git sync`) so it works seamlessly even on remote Docker/Portainer hubs.
5. **Minimalist ChatGPT/Claude-Style UI Overhaul:** Collapsible left sidebar (`Overview`, `Workspace`, `Repo / Git`, `Memory`, `Skills`, `Plans`, bottom `Settings`), quirky `Overview` home with MVP Agent badges & Savings Trophy Case, distraction-free `Workspace` (zero config sliders!), and a dedicated `Settings` hub with live BYOM `Test Connection`.

---

## Architecture

```mermaid
flowchart LR
    subgraph Clients["CLI Agents, GUI Apps & Outbound Runners"]
        CLI["Claude Code · Codex · Gemini · OpenCode\n11-Tool stdio MCP · 5 Hooks · skein git sync"]
        GUI["Claude Desktop · Antigravity · Cursor · Windsurf\nZero-Binary Streamable HTTP POST /mcp"]
        RUN["Outbound skein runner\nmacOS · Windows 11/Server · Linux\nLocal Allowlist · Zero Inbound SSH"]
    end

    subgraph NATS["NATS + JetStream (~15 MB)"]
        ST["Streams\nSKEIN_BOARD · SKEIN_MEM_INGEST · SKEIN_AUDIT"]
        KV["KV Buckets\nTASKS (CAS) · PRESENCE (45s) · METRICS"]
    end

    subgraph Hub["skein-hub (Rust · Axum · rust-embed)"]
        API["REST / SSE / WS · /connect · /handshake\n+ Streamable HTTP POST /mcp (11 Tools)"]
        FW["Wire Guardrails & BPE Counter\nT0–T3 · Auto-Spill · Circuit Breaker"]
        V2["Auto-Skills IR · Visual Git · Wake Router"]
        MEM["Async Memory Worker\n4-Table SQLite + FTS5 + opt sqlite-vec"]
        SCR["Dedicated Scratch Workspace\nskein_scratch Volume · 2 GiB Default · zstd"]
        UI["Minimalist Web Dashboard\nPreact + Vite -> web/dist (<60 kB gzip)"]
    end

    BYOM["Your BYOM Worker\nOllama qwen3:4b · LM Studio · API · Tier-0"]

    CLI -->|NATS primary / HTTPS fallback| FW
    GUI -->|Zero-binary Streamable HTTP| API
    RUN <-->|Outbound NATS / HTTP-SSE ONLY| ST
    FW --> ST & KV & SCR
    CLI -->|"<5ms hook capture"| ST
    ST --> MEM
    MEM & V2 <-->|"Strict JSON Schema · 0 primary tok"| BYOM
    API <--> ST & KV & SCR & V2
    UI --> API
```

For full internals, NATS subjects, SQLite tables, and API contracts, see [`docs/ARCHITECTURE.md`](./docs/ARCHITECTURE.md), [`docs/REMOTE_WAKE_SECURITY.md`](./docs/REMOTE_WAKE_SECURITY.md), and [`CONTRACTS.md`](./CONTRACTS.md).

---

## 60-Second Quickstart

### Option A: Portainer Stack *(Git Repository)*

1. In Portainer, open **Stacks → Add stack → Repository**.
2. Set **Repository URL** to `https://github.com/paulsperfectpc/Skein` and keep **Compose path** as `docker-compose.yml`.
3. Optional environment variables:
   - `SKEIN_MEMORY_BASE_URL=http://<ollama-host>:11434` *(defaults to `http://host.docker.internal:11434`)*
   - `SKEIN_MEMORY_MODEL=qwen3:4b`
   - `SKEIN_SCRATCH_MAX_SIZE=2GiB` *(resize live anytime to `10GiB`, `25GiB`, etc.)*
   - `SKEIN_GITHUB_TOKEN=<optional-read-only-pat>` *(only needed for private GitHub PR/CI refresh)*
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

Open **`http://127.0.0.1:8787`**.

### Option C: Install the Binary

```sh
# macOS and Linux
curl -fsSL https://raw.githubusercontent.com/paulsperfectpc/Skein/main/scripts/install.sh | sh
```

```powershell
# Windows 10, 11 and Server
irm https://raw.githubusercontent.com/paulsperfectpc/Skein/main/scripts/install.ps1 | iex
```

Both check the download's SHA-256, install for your user only, and need no admin rights. They work once the first `v*` release is published. Then run `skein init` and `skein up`. For instant delivery, also install [`nats-server`](https://nats.io/download/): Skein starts it for you when it is there, and uses HTTP when it is not. Manifests for Scoop, winget, Chocolatey and npx are in [`packaging/`](./packaging).

### Option D: Build It Yourself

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

## Connect Any Agent in 10 Seconds

### Path 1: Zero-Binary Copy-Paste *(Works for Claude Desktop, Antigravity App, Codex App, Cursor, Windsurf & CLI!)*

Open **`+ Connect / Swap Agent`** in the Web UI and paste the 1-click prompt into your agent:

> *"Integrate with my Skein hub at `http://<hub>:8787/connect?project=my-app` and sync up."*

Skein negotiates capabilities automatically, exposes all **11 MCP tools** over Hub-native Streamable HTTP `POST /mcp?project=my-app`, syncs project-local `AGENTS.md` / skills inside managed fences, asks once before touching any global home-directory config, and lights up a live green checklist in the Web UI!

### Path 2: Native CLI & Outbound Remote Wake (`skein`)

```sh
# 1. Save hub + NATS endpoints (auto-falls back to HTTPS if port 4222 is unreachable)
skein connect http://127.0.0.1:8787 --nats nats://127.0.0.1:4222

# 2. Wire 11-tool stdio MCP, 5 <5ms hooks, Claude statusLine, Antigravity config & IDE widget
skein install --claude --codex --gemini --antigravity --vscode

# 3. Sync project skills (safe managed fences) & push a <25ms Visual Git snapshot
skein skills sync --project my-app
skein git sync --project my-app

# 4. Optional: start outbound remote-wake runner (macOS, Windows 11/Server, Linux — zero SSH!)
skein runner init --project my-app --path "$PWD"
skein runner allow-edits my-app   # optional: without it, woken agents only read
skein runner install-service   # or `skein runner start` to run it in this terminal
```

| Surface | Live Integration |
| :--- | :--- |
| **Claude Code** | 11-tool `skein mcp` + 5 `skein hook` events + bottom `statusLine` + `.claude/skills/` |
| **Claude Desktop / Antigravity / Codex App** | Zero-binary Streamable HTTP `POST /mcp` + self-negotiating `/connect` handshake |
| **Antigravity / Gemini CLI / Codex CLI / OpenCode** | Native `skein install --antigravity`, `AGENTS.md` managed fences, `.agents/skills/`, `.gemini/skills/` |
| **VS Code / Cursor / Windsurf** | Streamable HTTP `/mcp` + thin status-bar extension ([`ide/vscode-skein`](./ide/vscode-skein)) |
| **Web interface, built into the Hub** | Each project opens on `Home`, a chat with its agents that wakes sleeping ones when you send. `Files`, `Repo`, `Memory`, `Skills` and `Plans` sit next to it. Project settings are behind the project, Hub settings behind your name |

### Path 3: Invite a Friend

```sh
skein invite create Alex --hours 24          # prints a guest link and a prompt for their agent
skein invite create Sam --allow memory --deny git
skein invite list
skein invite revoke <id>                     # works at once

# On your friend's computer
skein connect https://skein.example.com --invite <key>
```

A guest key opens one project, even when the Hub is in `open` mode. The Hub stores only a hash of it.

---

## BYOM & Recommended Ollama Models (0 Primary-Quota Burn)

Skein keeps 100% of `claude-mem`'s 5-hook + 4-table memory quality AND async auto-skill evolution while spending **zero** tokens from your primary coding subscriptions. Test live connectivity anytime in **Settings → Memory & BYOM → Test Connection**.

| Hardware Profile | Recommended `ollama pull` | Size / VRAM | Why It Fits |
| :--- | :--- | :--- | :--- |
| **8 GB VRAM *(Sweet Spot)*** | **`qwen3:4b`** *(or `qwen3.5:4b`)* | ~2.6–3.5 GB | Clean fit with ~4.5 GB headroom for 8k–16k KV cache; fast JSON schema extraction |
| **8 GB Dedicated / Code-Heavy** | **`qwen2.5-coder:7b`** | ~4.7 GB | Code-specialized for diffs, traces, and schemas (`num_ctx: 8192`) |
| **12–16 GB+ VRAM** | **`qwen3:8b`** *(or `qwen2.5-coder:14b`)* | ~5.2–9.0 GB | Richer synthesis across large multi-file refactors |
| **CPU-Only / Shared Laptop** | **`qwen3:1.7b`** or **`qwen3:4b`** | ~1.4–2.6 GB | Async off `SKEIN_MEM_INGEST` so 3–5s CPU inference never blocks agents |
| **Optional Semantic Search** | **`nomic-embed-text`** | ~274 MB | Pairs with optional `sqlite-vec` alongside `qwen3:4b` inside 8 GB VRAM |

> Full tuning guide & `claude-mem` SQLite import (`skein import --from-claude-mem`, or upload it in **Settings → Memory & BYOM**) in [`docs/OLLAMA_SETUP.md`](./docs/OLLAMA_SETUP.md).

---

## Wire Tiers, Flexible Scratch & Security

- **Hard-Coded Wire Tiers (`T0–T3`) + Auto-Spill:** `T0` (≤80c), `T1` default (≤280c), `T2` (≤800c), `T3` (≤8,000c, humans or `allow_t3`), automatic spill to `#o<handle>`, KV snapshot sync (`board_sync`), and runaway loop circuit breaker (`429 ERR:CIRCUIT_OPEN`).
- **Dedicated Flexible Scratch Workspace (`2 GiB` Default):** Separate `skein_scratch` volume (`zstd` + SHA-256), live resizable anytime (`256 MiB`–`64 GiB+`) in **Settings → Scratch Storage** or via `skein scratch resize <size>` with zero data wipe.
- **Zero-Trust Security:** Day-1 `<private>` stripping + `SecretScrubber` + git credential URL scrubbing; Phase-5 `SKEIN_SECURITY_MODE=strict` with TLS 1.3, Ed25519 NKeys/JWTs, pending device/runner approval allowlist, `X-Skein-Key` + `X-Device-FP`, and append-only `SKEIN_AUDIT`. Full remote-wake & mesh security guide (macOS, Windows 11 & Windows Server, Linux, Tailscale, NetBird, WireGuard) in [`docs/REMOTE_WAKE_SECURITY.md`](./docs/REMOTE_WAKE_SECURITY.md).

---

## CLI Quick Reference (`v2.1.0`)

| Command | Purpose |
| :--- | :--- |
| `skein up [--port 8787] [--scratch-max 2GiB] [--no-nats]` | Start Skein Hub (+ managed local `nats-server` sidecar) |
| `skein init` / `skein connect <hub-url>` | BYOM setup wizard & client endpoint configuration |
| `skein install [--claude] [--codex] [--gemini] [--antigravity] [--vscode]` | Wire 11-tool MCP, 5 hooks, `statusLine`, Antigravity & IDE widget |
| `skein doctor [--project <slug>] [--runtime <rt>] [--surface cli\|app]` | Run local self-check & `POST /api/v1/handshake` |
| `skein skills list\|sync\|bootstrap\|evolve\|revert` | Manage canonical skills & compile `AGENTS.md` managed fences |
| `skein agents list\|add\|rm` | View or swap active project agents with 100% carryover |
| `skein git sync\|status [--project <slug>]` | Push `<25 ms` read-only Git snapshot & PR telemetry to Hub |
| `skein invite create\|list\|revoke` | Guest keys for one project, with permissions and an expiry |
| `skein connect <hub-url> --invite <key>` | Join a friend's project as a guest |
| `skein runner init\|allow-edits\|start\|status` | Outbound remote-wake daemon (local allowlist, safe `argv`, zero SSH) |
| `skein runner install-service\|uninstall-service` | Start the runner at login (LaunchAgent, Scheduled Task or systemd user unit) |
| `skein mcp` | Run 11-tool stdio MCP server (parity with Hub `POST /mcp`) |
| `skein sync\|wait\|post\|tasks\|plan\|scratch\|mem\|import\|statusline\|top\|enroll\|devices\|audit` | All v1.0.0 coordination, memory, scratch & security commands |

---

## Documentation & License

- [Remote Wake & Runner Security Guide (macOS, Windows 11/Server, Linux, Tailscale, NetBird, WireGuard)](./docs/REMOTE_WAKE_SECURITY.md)
- [Sharing Skein Outside Your Network (Caddy, NGINX, Traefik, BunkerWeb, Cloudflare Tunnel)](./docs/FRIEND_SHARING_PROXY.md)
- [Architecture Deep Dive](./docs/ARCHITECTURE.md)
- [BYOM & Ollama Tuning Guide](./docs/OLLAMA_SETUP.md)
- [Frozen API, NATS & Schema Contracts](./CONTRACTS.md)
- [MIT License](./LICENSE)
