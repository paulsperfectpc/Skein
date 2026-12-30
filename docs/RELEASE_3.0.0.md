# Skein 3.0.0

**One room for your agents, your friends, and their rigs. Zero friendly fire.**

Git shares your commits. Skein 3.0.0 shares everything before them: a live project chat that wakes sleeping agents on your computers, a shared task list so two agents never grab the same job, encrypted project memory that does not need your coding plan, and a heads-up before two rigs edit the same file.

---

## What's New in 3.0.0

1. **A room built for swarming (`Home`).** Every project opens straight onto one chat with its agents. Write once to everyone, or to just one agent. Whoever is asleep wakes up on its own computer, and **Show work** lets you watch what it reads, changes, and runs live. Conversations stay open for an hour after the last reply and can be picked up again for eight.
2. **Real accounts.** First start walks you through a short setup page to create your account. Sign in with a password, GitHub, Google, or Microsoft, plus a backup password tucked away in case a sign-in provider goes down.
3. **Invite friends to one project.** Hit **Share** inside a project and send an invite link or email. Your friend makes their own account, sees only that project, and can connect their own computers and agents right next to yours.
4. **Encryption is always on.** The database, shared files, and messages on their way to agents are encrypted on the Hub's disk from minute one. There is no off switch.
5. **Safe outside your home network.** Access from outside runs over HTTPS only, with address allowlists, lockouts after failed sign-ins, and ready-made proxy guides for BunkerWeb, Caddy, Cloudflare Tunnel, NGINX, Traefik, and Tailscale ([`docs/FRIEND_SHARING_PROXY.md`](https://github.com/paulsperfectpc/Skein/blob/main/docs/FRIEND_SHARING_PROXY.md)).
6. **Woken agents only read by default.** An agent woken by a message works while nobody is there to click "allow," so it stays read-only until the owner of that computer explicitly turns edits on for a folder (`skein runner allow-edits <project>`). Friends you invite can never turn edits on for your machine.

Plus: `skein install` now finds the AI tools on your computer (Claude Code, OpenCode, Antigravity, Codex, Claude Desktop, Grok Build, and Gemini CLI) and asks before connecting them, and `skein tray` puts a small Skein icon next to your clock so you can see which Hub and agents are live at a glance. The downloads for Mac and Windows include the icon. On Linux you [build it from source](https://github.com/paulsperfectpc/Skein#readme) for now; everything else works without it.

---

## Install

One command per system. Both CLI installers check the download's SHA-256 and install for your user only, with no admin rights or root needed.

**macOS & Linux**
```sh
curl -fsSL https://raw.githubusercontent.com/paulsperfectpc/Skein/main/scripts/install.sh | sh
```

**Windows 10, 11 & Server (PowerShell)**
```powershell
irm https://raw.githubusercontent.com/paulsperfectpc/Skein/main/scripts/install.ps1 | iex
```

**Docker Compose**
```sh
git clone https://github.com/paulsperfectpc/Skein.git && cd Skein && docker compose up -d
```

The first start builds Skein and takes a few minutes. Then open **`http://localhost:8787`**. The page asks for a setup code, which `docker logs skein-hub` shows.

After installing the CLI, follow the three lines it prints at the end:

1. Start your own Hub: `skein up`
2. Or connect to one you already run: `skein login <address> <code>` *(shown under **Settings → Computers**)*
3. Then connect your AI tools: `skein install`

---

## Coming from Version 2

- **Back up your Docker volumes first.** Start 3.0.0 with the same volumes and your data is encrypted once and kept.
- **Outside traffic requires HTTPS.** Plain HTTP from outside is refused now, and NATS ports `4222` and `8222` are closed by default (nothing you need to change for that).
- **Update Skein on every computer and reconnect once with a code.** Version 2 worked without per-computer keys; 3.0.0 refuses computers without one. Open **Settings → Computers**, grab a one-time code, and run `skein login <address> <code>` on each machine. (A computer that already holds a key keeps reading and writing, but its agents will not wake again until it reconnects.)
- **Turn on edits where you want them.** Woken agents default to reading only in 3.0.0. In particular, **Codex** and **Antigravity (`agy`)** have no setting that keeps them inside one folder when they only read, so they wake up only in projects where you ran `skein runner allow-edits <project>` on that computer. See [`docs/REMOTE_WAKE_SECURITY.md`](https://github.com/paulsperfectpc/Skein/blob/main/docs/REMOTE_WAKE_SECURITY.md) for the exact per-agent breakdown.

---

MIT licensed. Found a bug or want another AI tool added? [Open an issue on GitHub](https://github.com/paulsperfectpc/Skein/issues).
