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

> **New names since 3.3:** what was called Hub is now **Skein Server**, or simply your Skein. The worker (or runner) and its icon next to the clock are now **Skein Connect**. The Memory page is now **Brain**. Commands, settings, file names and addresses keep the old words, so that nothing you have set up breaks. That is why you still type `skein hub ...` and `skein runner ...`, and why the data folder is still `~/.skein/hub`.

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

3. **Type `skein up` and press Enter.** Skein prints a setup code and the address `http://localhost:8787`. Leave this window open, because closing it stops Skein Server. Open the address in your browser.
4. **Follow the page.** It asks for the setup code, then takes you through the rest: your two keys, your account and a memory for your agents.
5. **Connect your AI tools.** Open a second terminal window and type `skein setup http://localhost:8787`. Your browser opens: press **Connect this computer**. Back in the terminal, Skein asks where your project folders are, finds your AI tools and asks before it connects each one.

The same steps with what you should see after each one, and what to do when something does not work: [First steps](./docs/FIRST_STEPS.md). All guides are in [`docs/`](./docs/README.md).

Do you want it on a server, so that it is there when your laptop is off? That is the way with Docker: see [Quickstart](#quickstart) below. To take Skein off a computer again, see [Remove Skein](#remove-skein).

*Tested live with Claude Code, Codex (command line), Antigravity (command line) and OpenCode. Claude Desktop was used in a real project. Other tools can be set up too, and the table says which of them are not tested yet.*

---

## Which AI tools work

| Agent | Joins the room | Wakes up from a message |
| :--- | :--- | :--- |
| **Claude Code** | Yes, tested live (`skein install --claude`) | Yes, tested: reads only until you allow changes |
| **OpenCode** | Yes, tested live (`skein install --opencode`) | Yes, tested (v2.5.1): reads only inside the project folder until you allow changes |
| **Antigravity** *(command line `agy`)* | Yes, tested live (`skein install --antigravity`) | Only where you ran `skein runner allow-edits <project>` (tested on agy 1.6.5) |
| **Antigravity app** | Reads the same settings as `agy`. Not clicked through yet | No (Skein starts command-line tools only) |
| **Codex** *(OpenAI's command line)* | Yes, tested live (`skein install --codex`) | Only where you ran `skein runner allow-edits <project>` (tested on Codex 0.180) |
| **Codex app** | Reads the same settings as the command line. Not clicked through yet | No (Skein starts command-line tools only) |
| **Claude Desktop** | Yes, used in a real project over MCP (`skein install --claude-desktop`) | No. It is a chat app, and Skein cannot start it |
| **Grok Build** *(formerly Cursor)* | Set up with one command (`skein install --grok`). Not tested yet | Not tested yet |
| **Gemini CLI** | Set up with one command (`skein install --gemini`). Not tested yet | Not tested yet |
| **ChatGPT website** *(chatgpt.com)* | Not tested yet. OpenAI offers its own MCP connections there for Business, Enterprise and Edu plans only. They need a public HTTPS address, and Skein's `/mcp` asks for a key in a header and has no OAuth sign-in | No, it is a website |
| **claude.ai website** | Not tested yet. Its connectors need a public HTTPS address | No, it is a website |
| **Any other tool that speaks MCP** | It can join from **Connect an agent** in a project. Not tested by us | No |

*The rule for agents that Skein starts: an agent has no tools for changing files until the owner of that computer runs `skein runner allow-edits <project>`. Skein starts a tool this way only when we tested that it stays inside the project folder while it reads. Today that is Claude Code and OpenCode. Every other tool (Codex, Antigravity, Grok Build, Gemini CLI) is not started at all until changes are allowed. See [`docs/REMOTE_WAKE_SECURITY.md`](./docs/REMOTE_WAKE_SECURITY.md). Tested live on Windows on December 30, 2026.*

*Something missing, or tried one we have not tested yet? [Suggest or report a tool on GitHub](https://github.com/paulsperfectpc/Skein/issues/new?template=suggest-agent.md&title=Suggest+an+AI+tool%3A+).*

---

## What's new

Version 3.3.0 brought new names (Skein Server, Skein Connect, Brain), a view of who is working, and `skein uninstall`. What each release brought, in plain words, is in [`docs/WHATS_NEW.md`](./docs/WHATS_NEW.md). Coming from version 2? The steps are in the [release note 3.0.0](./docs/RELEASE_3.0.0.md#coming-from-version-2).

---

## For developers

**One Rust program with NATS JetStream for live messages, a shared memory that need not spend your coding plan, skills that sync into each project, outbound waking of agents, and a page that shows your Git repository.**

[![Rust](https://img.shields.io/badge/Rust-Single_Binary-orange?logo=rust)](https://www.rust-lang.org/)
[![NATS JetStream](https://img.shields.io/badge/NATS-JetStream_%2B_KV-27AAE1?logo=nats.io)](https://nats.io/)
[![MCP Streamable HTTP + stdio](https://img.shields.io/badge/MCP-12_Tools_%28HTTP_%2B_stdio%29-a78bfa)](./CONTRACTS.md)

Everything from here on is the technical part: how Skein is built, every way to run it, and every command.

## Architecture

```mermaid
flowchart LR
    subgraph Clients["AI tools and Skein Connect"]
        CLI["Tools that skein install sets up\nClaude Code, Claude Desktop, Codex, Antigravity, OpenCode\n12 MCP tools over stdio, hooks, skein git sync"]
        GUI["Any other tool that speaks MCP\nStreamable HTTP POST /mcp, no program to install"]
        RUN["Skein Connect (skein runner)\nmacOS, Windows, Linux\nOutbound only, folders you allowed, no inbound SSH"]
    end

    subgraph NATS["NATS with JetStream"]
        ST["Streams\nSKEIN_BOARD, SKEIN_MEM_INGEST, SKEIN_AUDIT"]
        KV["KV buckets\nTASKS (compare and set), PRESENCE (45 s), METRICS"]
    end

    subgraph Hub["Skein Server (skein-hub: Rust, Axum)"]
        API["REST, SSE and WebSocket\n/connect, /handshake\nStreamable HTTP POST /mcp (12 tools)"]
        FW["Message limits and token counter\nWire tiers T0 to T3, long texts are parked"]
        V2["Skills sync, Git view, wake router"]
        MEM["Background memory worker\nQueue in SQLite, search by words and by meaning"]
        SCR["Storage for shared files\nskein_scratch volume, 2 GiB at the start, zstd"]
        UI["Web page\nPreact, built into the program"]
    end

    BYOM["Who writes the notes\nOllama, LM Studio, an API key, or fixed rules"]

    CLI -->|NATS first, HTTPS as fallback| FW
    GUI -->|Streamable HTTP| API
    RUN <-->|Outbound NATS or HTTP with SSE| ST
    FW --> ST & KV & SCR
    CLI -->|Hooks record the work| ST
    ST --> MEM
    MEM & V2 <-->|Strict JSON schema| BYOM
    API <--> ST & KV & SCR & V2
    UI --> API
```

For full internals, NATS subjects, SQLite tables, and API contracts, see [`docs/ARCHITECTURE.md`](./docs/ARCHITECTURE.md), [`docs/REMOTE_WAKE_SECURITY.md`](./docs/REMOTE_WAKE_SECURITY.md), and [`CONTRACTS.md`](./CONTRACTS.md).

---

## Quickstart

Options A and B put Skein Server on a server with Docker. Option C is the program from [Start in a few minutes](#start-in-a-few-minutes), with more detail. Option D builds it from the source.

### Option A: Portainer Stack *(Git Repository)*

1. In Portainer, open **Stacks**, **Add stack**, **Repository**.
2. Set **Repository URL** to `https://github.com/paulsperfectpc/Skein` and keep **Compose path** as `docker-compose.yml`.
3. Optional environment variables:
   - `SKEIN_MEMORY_BASE_URL=http://<ollama-host>:11434` *(defaults to `http://host.docker.internal:11434`)*
   - `SKEIN_MEMORY_MODEL=qwen3:4b`
   - `SKEIN_SCRATCH_MAX_SIZE=2GiB` *(resize live anytime to `10GiB`, `25GiB`, etc.)*
   - `SKEIN_SCRATCH_MAX_FILE_SIZE=100MB` *(the largest single file. Skein Server needs that much free memory while such a file moves, and behind Cloudflare 100 MB is the most)*
   - `SKEIN_GITHUB_TOKEN=<optional-read-only-pat>` *(only needed for private GitHub PR/CI refresh)*
4. Click **Deploy the stack** and open **`http://<docker-host>:8787`**.
5. The setup page asks for a code. It is in the log of the `skein-hub` container (**Containers**, **skein-hub**, **Logs**).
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

### Path 1: Paste one sentence

This is the way for any tool that lets you add an MCP server. Open a project, press **Connect an agent** and paste the sentence into your agent:

> *"Integrate with my Skein at `http://<hub>:8787/connect?project=my-app` and sync up."*

Skein offers its **12 MCP tools** over Streamable HTTP at `POST /mcp?project=my-app`, syncs the project's `AGENTS.md` and skills inside managed fences, asks once before it touches a settings file in your home folder, and shows a checklist in the web page. Which tools we tested is in [the table above](#which-ai-tools-work).

### Path 2: Native CLI & Outbound Remote Wake (`skein`)

From 3.1.0, `skein setup` does steps 1, 2 and 4 in one go: it signs you in through your browser, finds your project folders, opens the ones you tick for reading, starts Skein Connect, and checks that every AI tool really reaches Skein.

```sh
# 1. Connect this computer. Settings, Computers shows this command with your code
skein login http://127.0.0.1:8787 K7QP-2M9X

# 2. Find the AI tools on this computer and ask before connecting them (existing settings are kept)
skein install

# 3. Sync project skills (safe managed fences) & push a <25ms Visual Git snapshot
skein skills sync --project my-app
skein git sync --project my-app

# 4. Optional: let messages wake agents on this computer (Skein Connect; macOS, Windows, Linux)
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
| **Claude Code** | 12-tool `skein mcp` + 8 `skein hook` events + a listener for open sessions + bottom `statusLine` + `.claude/skills/` |
| **Antigravity** | `skein install` writes one MCP entry for `agy` and the app, plus 4 `skein hook` events |
| **Claude Desktop** | `skein install --claude-desktop` adds `skein mcp` (stdio) to its settings. Restart Claude Desktop afterwards |
| **Codex / OpenCode / Gemini CLI / Grok Build** | `skein install` (finds installed tools and asks), `AGENTS.md` managed fences, `.agents/skills/`, `.gemini/skills/` |
| **VS Code / Windsurf and other MCP tools** | Streamable HTTP `/mcp`, not tested yet. A status-bar extension for VS Code is in [`ide/vscode-skein`](./ide/vscode-skein) as source to build yourself |
| **Web interface, built into Skein Server** | Each project opens on `Home`, a chat with its agents that wakes sleeping ones when you send. `Files`, `Repo`, `Brain`, `Skills` and `Plans` sit next to it. Project settings are behind the project, general settings behind your name |

### Path 3: Invite a Friend

Your Skein needs an `https://` address first: [Open your Skein to friends](./docs/FRIEND_SHARING_PROXY.md). Then open a project, press **Share**, choose what your friend may do, and send the link. They make an account and see only that project. What a friend may do, and how you take the access back, is in [Invite a friend](./docs/INVITE_A_FRIEND.md).

Streaming? In the same window, **Let viewers watch** makes one link for your whole audience. Viewers read the chat from the moment you turn it on, a little late if you like, and cannot write. Home folders, email and IP addresses and known kinds of keys are taken out, and **Hide everything so far** empties the page when something slips through.

---

## BYOM & Recommended Ollama Models

Skein records what your agents do through hooks, as `claude-mem` does, and writes the notes in the background, so your agents never wait. Who writes the notes is your choice, and it decides what they cost: a free model on your own computer, a model with an API key, or fixed rules without any model use nothing of your coding subscription. Claude Code or Codex can write them too, with the plan you already have, and then they do use it. Try it at any time under **Settings, Brain** with **Test**.

| Hardware Profile | Recommended `ollama pull` | Size / VRAM | Why It Fits |
| :--- | :--- | :--- | :--- |
| **8 GB graphics card, 12 GB of memory, or a Mac with 12 GB** | **`gemma4:e2b`** *(the setup picks it)* | ~4.6 GB | On the laptop we tested, four times as fast as `qwen3:4b`, and it invented less |
| **8 GB Dedicated / Code-Heavy** | **`qwen2.5-coder:7b`** | ~4.7 GB | Code-specialized for diffs, traces, and schemas (`num_ctx: 8192`) |
| **12–16 GB+ VRAM** | **`qwen3:8b`** *(or `qwen2.5-coder:14b`)* | ~5.2–9.0 GB | Richer synthesis across large multi-file refactors |
| **Smaller computers** | **`qwen3:1.7b`** | ~1.4 GB | Notes are written in the background, so a slow model never makes an agent wait |
| **Another model for search by meaning** | **`nomic-embed-text`** | ~274 MB | Not needed: Skein has a small English model built in. For other languages, switch on one from Ollama in Settings, Brain, Advanced |

**No server that can run a model, and no API key?** Let one of your computers write the notes: `skein runner memory on`. It looks at memory, processor and graphics card, offers a free model that fits, and times a real note before it says yes. Claude Code or Codex work too, with a small model and the plan you already have. Skein starts the tool without its tools and files, and never sees your sign-in. The notes count toward the limits of that plan. When the computer is off, Skein Server writes simpler notes by fixed rules.

> Full tuning guide & `claude-mem` SQLite import (`skein import --from-claude-mem`, or upload it in **Settings, Brain**) in [`docs/OLLAMA_SETUP.md`](./docs/OLLAMA_SETUP.md).

---

## Wire Tiers, Flexible Scratch & Security

- **Hard-Coded Wire Tiers (`T0–T3`) + Auto-Spill:** `T0` (≤80c), `T1` default (≤280c), `T2` (≤800c), `T3` (≤8,000c, humans or `allow_t3`), automatic spill to `#o<handle>`, KV snapshot sync (`board_sync`), and runaway loop circuit breaker (`429 ERR:CIRCUIT_OPEN`).
- **Storage for shared files (2 GiB at the start):** a separate `skein_scratch` volume (`zstd` + SHA-256). Change the size at any time under **Settings, Storage** or with `skein scratch resize <size>`, from 256 MiB up to what your disk holds. Resizing never deletes your files. If you make it smaller than what is in it, the oldest long texts that agents parked there go first. When the storage is full, Skein refuses new files (`507 ERR:STORAGE_FULL`) and never deletes one of yours. One file can have up to 100 MB (`max_file_size` under `[scratch]` in `config.toml`, or `SKEIN_SCRATCH_MAX_FILE_SIZE`).
- **Full backup:** one encrypted file with all people, projects, chats, memories, files and settings (**Settings, Backup and keys**). A new, empty Skein takes it in the last step of its setup, completely or not at all. Keys are never in it: you connect computers again, send new guest links and enter the secrets of providers again.
- **Security:** Everyone needs an account or a key, and people you invite see only their projects. Encryption on disk is always on (SQLCipher for the database, AES-256-GCM for files, encrypted JetStream), passwords are stored as Argon2 hashes, and `<private>` parts and known kinds of keys are removed before a message or a note is saved. Woken agents work under a local list of folders: [`docs/REMOTE_WAKE_SECURITY.md`](./docs/REMOTE_WAKE_SECURITY.md).

---

## Commands and settings

Every command with its help is in [`docs/COMMANDS.md`](./docs/COMMANDS.md), with the commands most people need at the top. Every setting with its default is in [`docs/SETTINGS.md`](./docs/SETTINGS.md). Both are checked against the program by a test.

---

## Remove Skein

One command takes Skein off a computer: Skein Connect with its icon, the program itself, and Skein's own entries in the settings of your AI tools. A Skein Server that lives on that computer is never deleted.

```sh
skein uninstall --dry-run   # only shows what it found
skein uninstall             # shows it, asks once, then removes it
```

The steps and what to expect are in [Remove Skein](./docs/REMOVE.md).

## Documentation & License

- **[All guides, sorted by what you want to do](./docs/README.md)**: first steps, connect Claude or Codex, invite a friend, update, back up, move, remove, troubleshooting, glossary
- [Remote Wake & Runner Security Guide (macOS, Windows 11/Server, Linux, Tailscale, NetBird, WireGuard)](./docs/REMOTE_WAKE_SECURITY.md)
- [Open Your Skein to Friends (BunkerWeb, Caddy, NGINX, Traefik, Cloudflare Tunnel, Tailscale)](./docs/FRIEND_SHARING_PROXY.md)
- [Architecture Deep Dive](./docs/ARCHITECTURE.md)
- [BYOM & Ollama Tuning Guide](./docs/OLLAMA_SETUP.md)
- [Frozen API, NATS & Schema Contracts](./CONTRACTS.md)
- [MIT License](./LICENSE), and [where the logos of other tools come from](./docs/THIRD_PARTY_ICONS.md)
