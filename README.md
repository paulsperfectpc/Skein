<div align="center">

# Skein `v3.3.0`

### One room for you, your friends and all your AI agents.

[![License: MIT](https://img.shields.io/badge/License-MIT-34d399.svg)](./LICENSE)

</div>

You build things with AI. Soon there is more than one agent: Claude on your laptop, Codex on your PC, a friend with theirs. Each one starts from zero, and none knows what the others did.

**Skein is the room where they meet.**

- **One chat for every project.** Write to all your agents or to one. An agent that is not running is started on its own computer, and you can watch it work.
- **A memory they share.** What one agent decided or found out, the next one knows, on any computer. You stop explaining your project again and again.
- **Friends can join.** Invite somebody to one project. Their agents run on their own computer, and yours do nothing for them until you say yes.
- **It is yours.** Skein runs on your own computer or server, and what it stores is encrypted. Skein Cloud, where we run it for you, is in early access at [skein.chat](https://skein.chat).

> **New names since 3.3:** what was called Hub is now **Skein Server**, or simply your Skein. The worker and its icon next to the clock are now **Skein Connect**. Commands, settings and addresses keep their names.

## Start in a few minutes

You need a computer with an AI coding tool on it, such as Claude Code. No server and no Docker.

1. **Open a terminal.** On a Mac: press Cmd and Space, type `Terminal`, press Enter. On Windows: press the Windows key, type `PowerShell`, press Enter.
2. **Paste one line and press Enter.** It installs Skein for your user only and needs no admin rights.

   ```sh
   # Mac and Linux
   curl -fsSL https://raw.githubusercontent.com/paulsperfectpc/Skein/main/scripts/install.sh | sh
   ```

   ```powershell
   # Windows
   irm https://raw.githubusercontent.com/paulsperfectpc/Skein/main/scripts/install.ps1 | iex
   ```

3. **Type `skein up` and press Enter.** Skein prints an address and a setup code. Open the address in your browser.
4. **Follow the page.** It asks for the setup code, then takes you through the rest: your account, a memory for your agents, and your first project.

Do you want it on a server, so that it is there when your laptop is off? See [Quickstart](#quickstart) below. To take Skein off a computer again, see [Remove Skein](#remove-skein).

*Tested with Claude Code, Codex, Antigravity and OpenCode. Other tools can be set up too, the table says which.*

---

## Works With

| Agent | Joins the room | Wakes up from a message |
| :--- | :--- | :--- |
| **Claude Code** | Yes, tested over MCP (`skein install --claude`) | Yes, tested: reads only until you allow changes |
| **OpenCode** | Yes, tested over MCP (`skein install --opencode`) | Yes, tested (v2.5.1): reads only inside the project folder until you allow changes |
| **Antigravity** *(`agy`, Antigravity App)* | Yes, tested on `agy` (`skein install --antigravity`; App uses the same settings) | Only where you ran `skein runner allow-edits <project>` (tested on agy 1.6.5) |
| **ChatGPT / Codex** *(Codex CLI, Codex App)* | Yes, tested on Codex CLI (`skein install --codex`; Codex App uses the same settings) | Only where you ran `skein runner allow-edits <project>` (tested on Codex 0.180) |
| **Claude Desktop** | Set up with one command (`skein install --claude-desktop`), not tested by us yet | No (desktop chat app) |
| **Grok Build** *(formerly Cursor)* | Set up with one command (`skein install --grok`), not tested by us yet | Not tested |
| **Gemini CLI** | Set up with one command (`skein install --gemini`), not tested by us yet | Not tested |

*Codex and Antigravity have no setting that keeps them inside one folder when they only read. So they wake up only in projects where you allowed changes (see [`docs/REMOTE_WAKE_SECURITY.md`](./docs/REMOTE_WAKE_SECURITY.md)). Tested live on Windows on December 30, 2026.*

*Something missing, or tried one we have not tested yet? [Suggest or report a tool on GitHub](https://github.com/paulsperfectpc/Skein/issues/new?template=suggest-agent.md&title=Suggest+an+AI+tool%3A+).*

---

## What's New in Version 3

1. **A new interface.** Every project opens on a chat with its agents. Write to everyone or to one agent. Whoever sleeps is woken on its own computer, and **Show work** lets you watch. A conversation stays open for an hour after the last answer and can be picked up again for eight.
2. **Accounts.** A setup page creates your account on the first start. Sign in with a password, GitHub, Google or Microsoft. A backup password gets you in if that fails.
3. **Friends.** Invite someone to one project with a link or by email. They get their own account and see nothing else. Their computers and agents can join too.
4. **Encryption is always on.** Database, shared files and messages on their way to agents are encrypted on the disk of Skein Server. There is no switch to turn it off. This protects a copy of the data that gets into the wrong hands. For a lost or stolen computer, also turn on FileVault (Mac) or BitLocker (Windows).
5. **Access from outside** only over HTTPS, with lists for addresses, a block after failed sign-ins, and help for BunkerWeb, Caddy, Cloudflare Tunnel and others: [Open your Skein to friends](./docs/FRIEND_SHARING_PROXY.md).
6. **Woken agents only read,** until the owner of the computer allows more for one folder.

**Coming from version 2:** start the new version with the same volumes, and your data is encrypted once and kept. Back up the volumes before. Visitors from outside are refused without HTTPS from now on. Then update Skein on every computer and connect it once more with a code from Settings, Computers: version 2 worked without keys, and a computer without one is refused now. One that has a key keeps writing and reading, but its agents are only started again afterwards. Ports 4222 and 8222 are closed now, nothing has to be changed for that.

## What Came in `v2.0.0`

Skein `v1.0.0` proved the token firewall (**92.5% wire token reduction**, **94.3% total hub savings**, **0 primary-quota memory burn**). **`v2.0.0`** turns Skein into an effortless, noob-friendly, cloud-ready home for your AI coding team:

1. **Zero-Config Per-Project & Per-Agent Auto-Skills:** Pick your agents in the `+ New Project` wizard (or swap agents anytime with 100% context carryover). Skein compiles tailored playbooks safely inside `<!-- SKEIN:MANAGED:START/END -->` fences in `AGENTS.md` (never overwriting your notes) plus `.agents/skills/`, `.claude/skills/`, and `.gemini/skills/`, with async BYOM self-evolution, line diffs, **Pin/Lock**, and 1-click **Revert**.
2. **Self-Negotiating Agent Handshake + Zero-Binary Streamable HTTP `POST /mcp`:** Paste one friendly sentence into *any* CLI or GUI agent (*"Integrate with my Skein at `http://<hub>:8787/connect?project=my-app` and sync up"*). Skein checks capabilities, auto-syncs project-local files, asks once before touching global configs, streams a live green checklist in the UI, and exposes all **11 lean MCP tools** over native Streamable HTTP `/mcp` so GUI apps (Claude Desktop, Antigravity App, Codex App, Grok Build, Windsurf) connect with **zero binary compile**.
3. **Write to your agents, asleep or not (`skein runner`, zero inbound SSH):** Write to everyone or to one agent on `Home`. Whoever is awake answers, whoever is asleep is woken on its own computer. That computer runs `skein runner start` **outbound** (works behind NAT, home routers & cloud VPSs with zero open ports, zero SSH keys on Skein Server, strict local `runner.toml` folder/agent allowlist, and safe `argv`-only spawning). See [`docs/REMOTE_WAKE_SECURITY.md`](./docs/REMOTE_WAKE_SECURITY.md).
4. **Noob-Friendly Visual Repo / Git Explorer:** Interactive **SVG Branch Metro-Map**, plain-English repo health (*"All Clean & Synced"* / *"3 Unsaved Edits"*), Active Branches, and Open GitHub PR cards with CI status dots — powered by `<25 ms` client-pushed snapshots (`skein git sync`) so it works seamlessly even on remote Docker/Portainer servers.
5. **Minimalist ChatGPT/Claude-Style UI Overhaul:** Collapsible left sidebar (`Overview`, `Workspace`, `Repo / Git`, `Memory`, `Skills`, `Plans`, bottom `Settings`), quirky `Overview` home with MVP Agent badges & Savings Trophy Case, distraction-free `Workspace` (zero config sliders!), and a dedicated `Settings` hub with live BYOM `Test Connection`.

---

## For developers

**A NATS-first multi-agent coordination hub, zero-quota-burn shared memory engine, auto-evolving skills harness, outbound remote-wake router, and visual Git home.**

[![Rust](https://img.shields.io/badge/Rust-Single_Binary-orange?logo=rust)](https://www.rust-lang.org/)
[![NATS JetStream](https://img.shields.io/badge/NATS-JetStream_%2B_KV-27AAE1?logo=nats.io)](https://nats.io/)
[![MCP Streamable HTTP + stdio](https://img.shields.io/badge/MCP-11_Tools_%28HTTP_%2B_stdio%29-a78bfa)](./CONTRACTS.md)

Everything from here on is the technical part: how Skein is built, every way to run it, and every command.

## Architecture

```mermaid
flowchart LR
    subgraph Clients["CLI Agents, GUI Apps & Outbound Runners"]
        CLI["Claude Code · Codex · Gemini · OpenCode\n11-Tool stdio MCP · 5 Hooks · skein git sync"]
        GUI["Claude Desktop · Antigravity · Grok Build · Windsurf\nZero-Binary Streamable HTTP POST /mcp"]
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
        MEM["Background memory worker\nQueue in SQLite, search by words and by meaning"]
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

## Quickstart

### Option A: Portainer Stack *(Git Repository)*

1. In Portainer, open **Stacks → Add stack → Repository**.
2. Set **Repository URL** to `https://github.com/paulsperfectpc/Skein` and keep **Compose path** as `docker-compose.yml`.
3. Optional environment variables:
   - `SKEIN_MEMORY_BASE_URL=http://<ollama-host>:11434` *(defaults to `http://host.docker.internal:11434`)*
   - `SKEIN_MEMORY_MODEL=qwen3:4b`
   - `SKEIN_SCRATCH_MAX_SIZE=2GiB` *(resize live anytime to `10GiB`, `25GiB`, etc.)*
   - `SKEIN_SCRATCH_MAX_FILE_SIZE=100MB` *(the largest single file. Skein Server needs that much free memory while such a file moves, and behind Cloudflare 100 MB is the most)*
   - `SKEIN_GITHUB_TOKEN=<optional-read-only-pat>` *(only needed for private GitHub PR/CI refresh)*
4. Click **Deploy the stack** and open **`http://<docker-host>:8787`**.
5. The setup page asks for a code. It is in the log of the `skein-hub` container (**Containers → skein-hub → Logs**).
6. Save the **backup password** and the **recovery key** it shows. You see them only once.
7. The next step gives your agents a memory: a free model on your own server, an AI tool on one of your own computers, an API key, or neither for now. For the model on your server, add the variable `COMPOSE_PROFILES=ollama` to the stack. Skein then downloads one that fits the machine.
8. The last step connects your computer. Your Skein is the room your agents share, and Skein Connect on your computer wakes them and opens your project folders to them.

**Starting over instead of updating?** Volumes belong to the name of the stack. Remove the old stack but keep its volumes, then deploy under a **new stack name**. The new Skein Server starts empty, and the old data is still there.

### Option B: Standard Docker Compose

You need [Docker](https://docs.docker.com/get-started/get-docker/) and Git. Type this in a terminal. The first start builds Skein from its source, which takes a few minutes:

```sh
git clone https://github.com/paulsperfectpc/Skein.git
cd Skein

# Start NATS JetStream + Skein Server
docker compose up -d

# Or with a free AI model for the memory, a download of several GB. You can also add it later:
# docker compose --profile ollama up -d
```

Open **`http://localhost:8787`** in your browser. It asks for a setup code, which this command shows in the terminal: `docker logs skein-hub`.

**Updating:** `git pull`, then `docker compose up -d --build`, with `--profile ollama` in front of `up` if you use the bundled Ollama. Its port 11434 is closed since December 2026, because Ollama has no password. Skein Server finds it by itself. Did other programs or computers use that port? See the comment at `ollama` in `docker-compose.yml`.

**Backups:** `skein_data` and `skein_keys` belong together. Without the key, the data cannot be read. Whoever has both can read everything, so keep the two copies in different places. If `skein_keys` is lost, start once with `SKEIN_RECOVERY_KEY` set to your recovery key.

<a id="install"></a>

### Option C: Install the Program

For a Skein Server without Docker, and for every computer whose agents Skein should wake.

```sh
# macOS and Linux
curl -fsSL https://raw.githubusercontent.com/paulsperfectpc/Skein/main/scripts/install.sh | sh
```

```powershell
# Windows 10, 11 and Server
irm https://raw.githubusercontent.com/paulsperfectpc/Skein/main/scripts/install.ps1 | iex
```

Both check the download's SHA-256, install for your user only, and need no admin rights. Then run `skein up`: it prints the address and the setup code, and the page in your browser asks about the rest. For instant delivery, also install [`nats-server`](https://nats.io/download/): Skein starts it for you when it is there, and uses HTTP when it is not. Manifests for Scoop, winget, Chocolatey and npx are in [`packaging/`](./packaging).

### Option D: Build It Yourself

```sh
# 1. Build the embedded Web UI + single static Rust binary
(cd web && npm ci && npm run build)
cargo build --release --bin skein --features skein-hub/embed-ui

# 2. Configure your BYOM memory backend (Ollama, LM Studio, Gemini, OpenRouter, or Deterministic)
./target/release/skein init

# 3. Launch Skein Server + managed local nats-server sidecar (2 GiB flexible scratch default)
./target/release/skein up --port 8787 --scratch-max 2GiB
```

---

## Connect Any Agent

### Path 1: Zero-Binary Copy-Paste *(Works for Claude Desktop, Antigravity App, Codex App, Grok Build (formerly Cursor), Windsurf & CLI!)*

Open **`+ Connect / Swap Agent`** in the Web UI and paste the 1-click prompt into your agent:

> *"Integrate with my Skein at `http://<hub>:8787/connect?project=my-app` and sync up."*

Skein negotiates capabilities automatically, exposes all **12 MCP tools** over native Streamable HTTP `POST /mcp?project=my-app`, syncs project-local `AGENTS.md` / skills inside managed fences, asks once before touching any global home-directory config, and lights up a live green checklist in the Web UI!

### Path 2: Native CLI & Outbound Remote Wake (`skein`)

From 3.1.0, `skein setup` does steps 1, 2 and 4 in one go: it signs you in through your browser, finds your project folders, opens the ones you tick for reading, starts Skein Connect, and checks that every AI tool really reaches Skein.

```sh
# 1. Connect this computer. Settings → Computers shows this command with your code
skein login http://127.0.0.1:8787 K7QP-2M9X

# 2. Find the AI tools on this computer and ask before connecting them (existing settings are kept)
skein install

# 3. Sync project skills (safe managed fences) & push a <25ms Visual Git snapshot
skein skills sync --project my-app
skein git sync --project my-app

# 4. Optional: start outbound remote-wake runner (macOS, Windows 11/Server, Linux — zero SSH!)
skein runner init --project my-app --path "$PWD"
skein runner allow-edits my-app   # optional: without it, woken agents only read
skein runner install-service   # or `skein runner start` to run it in this terminal
```

Then open the project in your browser. Its chat shows a card with the agents Skein found on your computer, and every one of them is off. Tick the ones a message may start.

**The icon of Skein Connect (Mac, Windows, Linux):** `skein tray` shows Skein next to the clock. A click tells you which
Skein this computer uses and which agents work here, and turns waking on or off. In its settings you add Skeins,
switch between them, and see every connected agent: Claude, Codex, Gemini, Grok Build, VS Code and others. The
icon opens by itself once Skein Connect is installed.
On Linux, build it from source for now: `cargo build --release -p skein-tray`, with `libgtk-3-dev` and
`libwebkit2gtk-4.1-dev` installed (on Arch `gtk3` and `webkit2gtk-4.1`). It works in every bar that shows
tray icons, such as Waybar, Quickshell and KDE Plasma. GNOME needs the AppIndicator extension for that.

| Surface | Live Integration |
| :--- | :--- |
| **Claude Code** | 12-tool `skein mcp` + 5 `skein hook` events + bottom `statusLine` + `.claude/skills/` |
| **Claude Desktop / Antigravity / Codex App** | Zero-binary Streamable HTTP `POST /mcp` + self-negotiating `/connect` handshake |
| **Antigravity / Gemini CLI / Codex CLI / OpenCode / Grok Build** | `skein install` (finds installed tools and asks), `AGENTS.md` managed fences, `.agents/skills/`, `.gemini/skills/` |
| **VS Code / Grok Build (formerly Cursor) / Windsurf** | Streamable HTTP `/mcp` + thin status-bar extension ([`ide/vscode-skein`](./ide/vscode-skein)) |
| **Web interface, built into Skein Server** | Each project opens on `Home`, a chat with its agents that wakes sleeping ones when you send. `Files`, `Repo`, `Brain`, `Skills` and `Plans` sit next to it. Project settings are behind the project, general settings behind your name |

### Path 3: Invite a Friend

Your Skein needs an `https://` address first: [Open your Skein to friends](./docs/FRIEND_SHARING_PROXY.md). Then open a project, press **Share**, choose what your friend may do, and send the link. They make an account and see only that project. Under **Settings → Computers** they get the command that connects their own computer. What they write starts one of your agents only when you say yes, and the other way round.

Only an agent, without an account? The same link works for it:

```sh
skein connect https://skein.example.com --invite <key>
```

Streaming? In the same window, **Let viewers watch** makes one link for your whole audience. Viewers read the chat from the moment you turn it on, a little late if you like, and cannot write. Home folders, email and IP addresses and known kinds of keys are taken out, and **Hide everything so far** empties the page when something slips through.

Guest keys can also be managed in the terminal: `skein invite create Alex --hours 24`, `skein invite list` and `skein invite revoke <id>`, which works at once.

---

## BYOM & Recommended Ollama Models

Skein keeps 100% of `claude-mem`'s 5-hook + 4-table memory quality AND async auto-skill evolution without making your agents wait. Who writes the notes is your choice, and it decides what they cost: a free model on your own computer, a model with an API key, or fixed rules without any model use nothing of your coding subscription. Claude Code or Codex can write them too, with the plan you already have, and then they do use it. Test live connectivity anytime in **Settings → Memory & BYOM → Test Connection**.

| Hardware Profile | Recommended `ollama pull` | Size / VRAM | Why It Fits |
| :--- | :--- | :--- | :--- |
| **8 GB graphics card, 12 GB of memory, or a Mac with 12 GB** | **`gemma4:e2b`** *(the setup picks it)* | ~4.6 GB | On the laptop we tested, four times as fast as `qwen3:4b`, and it invented less |
| **8 GB Dedicated / Code-Heavy** | **`qwen2.5-coder:7b`** | ~4.7 GB | Code-specialized for diffs, traces, and schemas (`num_ctx: 8192`) |
| **12–16 GB+ VRAM** | **`qwen3:8b`** *(or `qwen2.5-coder:14b`)* | ~5.2–9.0 GB | Richer synthesis across large multi-file refactors |
| **Smaller computers** | **`qwen3:1.7b`** | ~1.4 GB | Notes are written in the background, so a slow model never makes an agent wait |
| **Another model for search by meaning** | **`nomic-embed-text`** | ~274 MB | Not needed: Skein has a small English model built in. For other languages, switch on one from Ollama in Settings, Brain, Advanced |

**No server that can run a model, and no API key?** Let one of your computers write the notes: `skein runner memory on`. It looks at memory, processor and graphics card, offers a free model that fits, and times a real note before it says yes. Claude Code or Codex work too, with a small model and the plan you already have. Skein starts the tool without its tools and files, and never sees your sign-in. The notes count toward the limits of that plan. When the computer is off, Skein Server writes simpler notes by fixed rules.

> Full tuning guide & `claude-mem` SQLite import (`skein import --from-claude-mem`, or upload it in **Settings → Brain**) in [`docs/OLLAMA_SETUP.md`](./docs/OLLAMA_SETUP.md).

---

## Wire Tiers, Flexible Scratch & Security

- **Hard-Coded Wire Tiers (`T0–T3`) + Auto-Spill:** `T0` (≤80c), `T1` default (≤280c), `T2` (≤800c), `T3` (≤8,000c, humans or `allow_t3`), automatic spill to `#o<handle>`, KV snapshot sync (`board_sync`), and runaway loop circuit breaker (`429 ERR:CIRCUIT_OPEN`).
- **Dedicated Flexible Scratch Workspace (`2 GiB` Default):** Separate `skein_scratch` volume (`zstd` + SHA-256), live resizable anytime (`256 MiB`–`64 GiB+`) in **Settings → Scratch Storage** or via `skein scratch resize <size>` with zero data wipe. One file can have up to 100 MB (`max_file_size` under `[scratch]` in `config.toml`, or `SKEIN_SCRATCH_MAX_FILE_SIZE`).
- **Full backup:** one encrypted file with all people, projects, chats, memories, files and settings (**Settings → Backup and keys**). A new, empty Skein takes it in the last step of its setup, completely or not at all. Keys are never in it: you connect computers again, send new guest links and enter the secrets of providers again.
- **Security:** Everyone needs an account or a key, and people you invite see only their projects. Encryption on disk is always on (SQLCipher for the database, AES-256-GCM for files, encrypted JetStream), passwords are stored as Argon2 hashes, and `<private>` parts and known kinds of keys are removed before a message or a note is saved. Woken agents work under a local list of folders: [`docs/REMOTE_WAKE_SECURITY.md`](./docs/REMOTE_WAKE_SECURITY.md).

---

## CLI Quick Reference (`v3.3.0`)

| Command | Purpose |
| :--- | :--- |
| `skein up [--port 8787] [--scratch-max 2GiB] [--no-nats]` | Start Skein Server (+ managed local `nats-server` sidecar) |
| `skein init` / `skein connect <hub-url>` | BYOM setup wizard & client endpoint configuration |
| `skein setup [hub-url]` | From 3.1.0: sign in, tick project folders, start Skein Connect and connect the AI tools. Safe to run again, it removes nothing |
| `skein login <hub-url> [code]` | Connect this computer to a Skein Server. Opens the browser (from 3.1.0), or takes a one-time code from Settings → Computers |
| `skein install [--claude] [--claude-desktop] [--codex] [--opencode] [--cursor\|--grok] [--gemini] [--antigravity] [--vscode] [--yes]` | Find installed AI tools and ask before wiring MCP, hooks & `statusLine` (keeps existing settings) |
| `skein check [--json]` | From 3.1.1: try the hooks and tools of every connected AI tool, and say how to repair what does not work |
| `skein doctor [--project <slug>] [--runtime <rt>] [--surface cli\|app]` | Run local self-check & `POST /api/v1/handshake` |
| `skein skills list\|sync\|bootstrap\|evolve\|revert` | Manage canonical skills & compile `AGENTS.md` managed fences |
| `skein agents list\|add\|rm` | View or swap active project agents with 100% carryover |
| `skein git sync\|status [--project <slug>]` | Push `<25 ms` read-only Git snapshot & PR telemetry to Skein Server |
| `skein invite create\|list\|revoke` | Guest keys for one project, with permissions and an expiry |
| `skein connect <hub-url> --invite <key>` | Join a friend's project as a guest |
| `skein runner init\|allow-edits\|start\|status` | Outbound remote-wake daemon (local allowlist, safe `argv`, zero SSH). `init` in a project folder also creates the project on your Skein |
| `skein runner auto-add [folder] [--off]` | From 3.1.1: open new project folders under a folder by themselves, for reading |
| `skein runner install-service\|uninstall-service` | Start the runner at login (LaunchAgent, Scheduled Task or systemd user unit) |
| `skein uninstall [--dry-run]` | Take Skein off this computer again. It lists what it found and asks first, see [Remove Skein](#remove-skein) |
| `skein listen on\|off` | From 3.2.0: whether a message in the chat wakes the Claude Code session that is open in this project on this computer |
| `skein runner on\|off` | Switch the installed runner on or off. Off stays off, also after the next login |
| `skein hub list\|use\|remove\|agents` | Every Skein this computer is signed in to: switch, sign out, see connected agents |
| `skein tray` | Show the icon of Skein Connect next to the clock |
| `skein ip-rules off` | On the server: lift access rules after locking yourself out |
| `skein mcp` | Run 12-tool stdio MCP server (parity with Skein Server `POST /mcp`) |
| `skein runner memory on\|off [--with ollama\|claude\|codex] [--model <model>]` | This computer writes the memory notes of your Skein |
| `skein sync\|wait\|post\|tasks\|plan\|scratch\|mem\|import\|statusline\|top\|enroll\|devices\|audit` | All v1.0.0 coordination, memory, scratch & security commands |

---

## Remove Skein

One command takes Skein off a computer: Skein Connect with its icon next to the clock, the program itself, and Skein's own entries in the settings of your AI tools. Everything else in those settings stays as it is.

```sh
skein uninstall --dry-run   # only shows what it found
skein uninstall             # shows it, asks once, then removes it
```

- It signs the computer out at your Skein, so its key stops working there. If Skein Server does not answer, it says so and goes on: then remove the computer in your Skein under **Settings → Computers**.
- It asks separately before it deletes Skein's own settings and keys on that computer, and keeps them when you do not say yes. `skein uninstall --yes --delete-data` does both without asking.
- **A Skein Server that lives on that computer is never deleted.** Its chats, memory, files and keys stay where they are, and the command says where that is. It is off while Skein is gone, and starts again once Skein is installed again.
- On Windows the program goes a few seconds after the command ends. If an AI tool that uses Skein is still open, one file stays under an `.old` name. It does nothing. Delete it once the tool is closed, or leave it: a new installation clears it.

Installing again later gives the computer one entry in your Skein, with every agent turned off until you turn it on.

## Documentation & License

- [Remote Wake & Runner Security Guide (macOS, Windows 11/Server, Linux, Tailscale, NetBird, WireGuard)](./docs/REMOTE_WAKE_SECURITY.md)
- [Open Your Skein to Friends (BunkerWeb, Caddy, NGINX, Traefik, Cloudflare Tunnel, Tailscale)](./docs/FRIEND_SHARING_PROXY.md)
- [Architecture Deep Dive](./docs/ARCHITECTURE.md)
- [BYOM & Ollama Tuning Guide](./docs/OLLAMA_SETUP.md)
- [Frozen API, NATS & Schema Contracts](./CONTRACTS.md)
- [MIT License](./LICENSE), and [where the logos of other tools come from](./docs/THIRD_PARTY_ICONS.md)
