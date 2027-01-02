# Skein Remote Wake & Runner Security Guide (`v3.3.0`)

*Applies to version 3.3.0, checked January 2, 2027.*

To wake an agent means: Skein starts a coding agent that is not running, on the computer of its owner. This guide says how that works on macOS, Windows, Linux and cloud servers without inbound SSH keys on your Skein, and what protects the computer.

---

## 1. Why `skein runner` connects outward instead of taking inbound SSH

Tools that run commands on other computers usually keep SSH private keys on a central server and open inbound port `22` on every workstation. That does not work behind a home router, it makes every workstation depend on the safety of that one server, and it needs firewall rules.

Skein works the other way: the computer connects **outward**, and a **local allowlist** on that computer decides what may start:

```text
  Web UI / Phone / iPad ──▶ Skein Server (POST /api/v1/projects/:p/send)
                                │  • Persists wake_requests + posts to SKEIN_BOARD
                                │  • Logs fingerprinted SKEIN_AUDIT event
                                │  • Publishes signed wake frame (NATS / HTTP-SSE)
                                │
             Outbound connection ONLY (no inbound ports, no SSH keys on Hub!)
                                │
                                ▼
             Desktop / Laptop (`skein runner start`)
               1. Checks LOCAL ~/.skein/runner.toml allowlist:
                  • Project slug & local folder MUST be explicitly allowlisted
                  • Target agent binary MUST be explicitly allowlisted
                  • Unknown paths/agents are immediately rejected (status="rejected")
               2. Safe non-shell spawn (`Command::new(bin).args(...)`):
                  • ZERO `sh -c`, `bash -c`, `cmd /c`, or PowerShell string eval
                  • Eliminates shell command injection from user prompts
               3. Reports live status (`running` → `completed` | `failed`) back to Hub
```

### Built-In Security Invariants
1. **Desktop Owner Holds the Policy:** Only the local `~/.skein/runner.toml` file on the workstation decides which project directories and agent binaries may be woken. The remote Skein Server cannot override this policy or execute arbitrary shell commands.
   Woken agents may **only read** until you allow changes for a project, see [below](#let-agents-change-files).
2. **Zero Shell Interpolation (`argv`-Only Execution):** `skein runner` starts allowlisted binaries (`claude`, `codex`, `agy`, `opencode`) with a list of arguments and hands the prompt over on standard input or as one argument, never through a shell interpreter.
3. **A computer belongs to a person:** `skein login <hub> <code>` connects it with a code from **Settings → Computers** that works once, for ten minutes. Without a code, `skein login <hub>` opens your Skein in the browser. You sign in and press **Connect this computer**, and the page hands the same kind of code to the program, only to `127.0.0.1` on that computer. **Remove** there ends it at once, and removing a person removes their computers.
4. **Concurrency & Rate Guardrails:** `max_concurrent_wakes` and `wake_timeout_secs` in `runner.toml` prevent runaway wake storms or hung subprocesses.
5. **Fingerprinted Audit Trail:** Every message that wakes agents, every start that is asked for directly and what Skein Connect reports back is logged to `SKEIN_AUDIT` with `device_fp`, `key_fp` and a SHA-256 of the request.

---

## 2. Runner Configuration (`~/.skein/runner.toml`)

`skein setup` writes this file. It signs you in, asks where your project folders live and opens the ones you tick for reading:

```sh
skein setup https://<your-hub>
```

To open one more folder later, run this inside it. If your Skein does not have the project yet, it is created there:

```sh
skein runner init
```

`skein setup` also asks whether new project folders under your projects folder should be opened by themselves. They start
with reading, and only a Skein Server of your own gets them. What was there and stayed closed is left alone:

```sh
skein runner auto-add ~/Projects         # on. Without a folder it shows what is set
skein runner auto-add ~/Projects --off   # what is open stays open
```

The file then looks like this. It also holds the keys of this computer, so do not share it:

```toml
[runner]
name = "Workstation-Primary"
hub_url = "https://skein.example-mesh.internal"
nats_url = ""                      # filled in by Skein Server, empty when it keeps NATS to itself
max_concurrent_wakes = 2
inactivity_timeout_secs = 900      # an agent that says nothing for this long is stopped
allow_gui_notify = true

# Strict local allowlist — any project or agent not listed here is REJECTED!
[runner.projects.my-app]
path = "/Users/alex/projects/my-app"
allowed_agents = ["claude", "codex", "opencode"]
can_edit = false   # woken agents may read here, not change files
```

> **Windows Path Tip:** Use escaped backslashes or forward slashes in TOML, e.g. `path = "C:\\Users\\alex\\Projects\\my-app"` or `path = "C:/Users/alex/Projects/my-app"`.

### Let agents change files

A woken agent works while nobody is there to click "allow". So it can only read, until you decide otherwise **on the computer that has the files**:

```sh
skein runner allow-edits my-app         # agents you wake in my-app can change its files
skein runner allow-edits my-app --off   # back to reading
```

This counts from the next message, without a restart. Skein Server shows no switch for it on purpose: whoever gets into your Skein should not get into your files.

| | Off (default) | On |
| :--- | :--- | :--- |
| Claude Code | No tools for changing files; project `.claude/settings.json` hooks and `.mcp.json` servers are skipped (`--setting-sources user`, while `CLAUDE.md` still loads via `--add-dir`). Commands only if they read, or if you allowed them in Claude Code before | Changes files in the project folder. Other commands as you allowed them in Claude Code |
| Antigravity `agy` | Not started: `agy` has no CLI permission rule to turn off web search (`search_web`), still reads temp and Antigravity config folders outside the project, and runs project `.agents/hooks.json` | As you set it up in `agy` |
| OpenCode | Reads only inside the project folder (`plan` mode, deny-by-default permissions, `external_directory` denied, no web tools, project config & `.opencode/plugin/` disabled) | Changes files in `build` mode (without `--auto`). Other commands follow your OpenCode permissions |
| Codex | Not started: Codex's read-only sandbox can still read files outside the project folder and call configured MCP servers outside the sandbox | Writes only inside the project folder (`--sandbox workspace-write`). **Note:** Codex can still read other readable files on this computer and call MCP servers from `~/.codex/config.toml` |
| Grok Build (`grok` / `cursor-agent`), Gemini CLI | Not started: Skein is not sure that they stay inside the project folder while they only read | Starts with your tool's normal settings (no `--force`) |

- **Skein's own tools** (the project's chat, tasks, plan, memory and skills) need no "allow" when you wake Claude Code
  yourself. Two are left out: suggesting a change to the skills always needs your yes, and sharing or saving files works
  only where the agent may change files, and only inside the project folder.
- **Guests** can never make an agent change files on your computer, also when this is on. For their messages Claude Code
  starts in its restricted mode, whatever you allow in your own Claude settings: it reads files in the project folder and
  has no commands, no web and no MCP servers. `CLAUDE.md` is a file like any other there: it does not load by itself.
  That needs Claude Code 2.1.358 or newer.
- **Your computer on somebody else's Skein Server** belongs to you: there, only your own messages can change files. If you connected
  it before 3.0.2, run `skein login` once more with a new code.
- An agent cannot turn it on for itself.
- **Updating from an older version:** `agy`, Codex and OpenCode could change files before. Turn it on for the projects where you want that.

---

## 3. Recommended Setup: Start the Runner at Login

One command on every system. It checks your allowlist, writes the service file and starts the runner:

```sh
skein runner install-service             # add --dry-run to only print the service file
skein runner off                         # nobody can wake agents here, also after the next login
skein runner on
skein runner uninstall-service           # stop it and remove the service file
```

Nothing runs hidden: on a computer with a screen, `install-service` also shows the icon of Skein Connect next to the
clock. It says whether Skein Connect runs and which Skein Server it uses, and turns it off with one click. You can also
end Skein Connect like any other program. It then stays away until the next login or until you turn it on.
Only when it crashes does the system start it again.

The service runs as you, in your own session, because that is where your agent CLIs are signed in and
where desktop notifications appear. It needs no admin rights and no inbound firewall rule. After you
move or update the `skein` binary to another folder, or install an agent CLI in a new folder, run
`install-service` again: the service remembers your `PATH` from that moment.

| System | What it creates | Look at it |
| :--- | :--- | :--- |
| macOS | `~/Library/LaunchAgents/dev.skein.runner.plist` (LaunchAgent) | `launchctl print gui/$(id -u)/dev.skein.runner`, log in `~/.skein/runner.log` |
| Windows 11 & Server | Scheduled Task `Skein Runner`, at logon, interactive, hidden window | `schtasks /Query /TN "Skein Runner" /V /FO LIST` |
| Linux | `~/.config/systemd/user/skein-runner.service` | `journalctl --user -u skein-runner -f` |

Confirm that the computer shows as **Connected** in **Settings → Computers**.

- **Linux, logged out:** user services stop when you log out. `loginctl enable-linger` keeps them.
- **Windows Server without a logged-in user:** a logon task does not run there. Use a dedicated
  low-privilege account (`skein-runner`) with *"Run whether user is logged on or not"*, set
  `allow_gui_notify = false`, and limit that account to the allowlisted folders.
- **Older setups:** if you followed an earlier version of this guide, remove `io.skein.runner`
  (macOS) or the `SkeinRunner` task (Windows) first, or two runners will compete.

### Guests and remote wake

A guest key can only wake your runners if you ticked **Start AI agents on your computers** for it.
That permission is off by default. With it on, the guest's words become instructions for an agent that
runs with your files and logins, inside the folders in your allowlist. The runner's allowlist still
applies, but it limits *where* an agent runs, not *what* it is told to do.

An agent that works for a guest gets no more from Skein Server than the guest: no memory without the right to read it, none of
your messages, never your own session, and it starts no other agents. On a guest's computer an agent
gets what both of them may see: whoever asked, and the person the computer belongs to.

It can read every file in the project folder, also a `.env` with passwords. Keep such files outside folders you open to
guests.

Your own agents start each other with your rights. So an agent that read something harmful, on a website for example, can
hand it to a second one that may change files. Allow changes only in projects where you would accept that.

---

## 4. Private Cloud & VPS Networking (Tailscale, NetBird, WireGuard)

> **Golden Rule:** Never expose the NATS port `4222` or Skein Server port `8787` directly to the public internet. To let friends in, see [Open your Skein to friends](./FRIEND_SHARING_PROXY.md).
>
> All your own computers use one key for NATS, and it stays the same when you remove a computer. If you opened `4222` in your network, set a new `SKEIN_NATS_TOKEN` after you removed a computer that you no longer trust, and restart NATS and Skein Server.

When hosting Skein Server on a cloud VPS (or Portainer host outside your LAN), connect it and your workstations over an encrypted private overlay mesh.

Port `4222` is optional. Without it, Skein Connect keeps a WebSocket open to Skein Server's own address, and messages wake your agents just the same.

### Option A: Tailscale *(Fastest Zero-Config Mesh)*
1. Install Tailscale on both your Skein Server VPS and your workstations (macOS, Windows 11/Server, Linux).
2. Bind Skein Server & NATS to the VPS Tailscale IP (`100.x.y.z`), or keep `SKEIN_SECURITY_MODE=strict` and publish the Web UI via `tailscale serve --bg 8787` (gives automatic HTTPS!).
3. Connect each workstation with the private Tailscale MagicDNS name:
   ```sh
   skein setup https://skein-hub.<your-tailnet>.ts.net
   ```
4. Lock down VPS UFW/firewall so ports `8787` and `4222` accept traffic **only** on `tailscale0`.

### Option B: NetBird *(Open-Source, Self-Hostable WireGuard Mesh)*
1. Join the machine with Skein Server and your desktops to your NetBird network and create a dedicated group (`skein-nodes`).
2. Add a NetBird Access Control Policy permitting `skein-nodes → skein-hub` on TCP `8787` (HTTP/WS/MCP) and TCP `4222` (NATS) only.
3. Run `skein setup` with the NetBird peer FQDN (`skein-hub.netbird.cloud` or your self-hosted domain) and restrict host firewall rules to interface `wt0`.

### Option C: Raw WireGuard *(Minimalist Self-Managed VPN)*
1. Assign a private RFC 6598 / RFC 1918 tunnel subnet (e.g. `10.77.0.0/24`) with Skein Server at `10.77.0.1` and each workstation as a separate peer (`10.77.0.2/32`, `10.77.0.3/32`).
2. Bind Docker Compose ports explicitly to the WireGuard interface IP:
   ```yaml
   ports:
     - "10.77.0.1:8787:8787"
     - "10.77.0.1:4222:4222"
   ```
3. Enable `PersistentKeepalive = 25` on workstation WireGuard peer configs so NAT mappings stay warm for instant wake delivery.

### Option D: HTTPS / Reverse Proxy Only (No Direct NATS Port)
If corporate firewalls block port `4222`, put Skein Server behind Caddy, Nginx, or Traefik with TLS 1.3 and `SKEIN_SECURITY_MODE=strict`. `skein runner` then uses an authenticated WebSocket to Skein Server, and plain HTTPS requests when that is not possible either.

---

## 5. Optional Advanced / Homelab Reference: Hardened Inbound SSH

> ⚠️ **SECURITY WARNING — Read Before Using Inbound SSH:**
> Skein **does not require** inbound SSH and **strongly recommends** the outbound `skein runner` daemon above. Enabling inbound SSH widens your workstation attack surface and should **never** be exposed to the public internet (mesh/LAN only!), **never** use password authentication, and **never** use an administrator account.

If you manage a homelab server or air-gapped build node where you explicitly want SSH-based maintenance alongside Skein, harden it with a dedicated low-privilege `skein-runner` user and OpenSSH `ForceCommand`:

### 5.1 Dedicated Low-Privilege Account & `ForceCommand` Lock
In `sshd_config` (Linux `/etc/ssh/sshd_config`, macOS `/etc/ssh/sshd_config`, Windows `C:\ProgramData\ssh\sshd_config`):

```sshconfig
Match User skein-runner
    PasswordAuthentication no
    PubkeyAuthentication yes
    PermitTTY no
    AllowTcpForwarding no
    X11Forwarding no
    AllowAgentForwarding no
    ForceCommand /usr/local/bin/skein runner status
```

Restrict `authorized_keys` further with key options (`restrict,command="..."`) and firewall TCP `22` strictly to your Tailscale / NetBird / WireGuard interface (`tailscale0`, `wt0`, `wg0`).

### 5.2 Enabling OpenSSH Server by OS (Only If Explicitly Needed)

- **macOS:**
  - *System Settings → General → Sharing → Remote Login* (restrict **"Allow access for"** strictly to *"Only these users"* and add your dedicated low-privilege user only).
  - Edit `/etc/ssh/sshd_config.d/99-skein-hardening.conf` with `PasswordAuthentication no` and the `Match User` block above.

- **Windows 11:**
  - Open **Settings → System → Optional features → View features**, search for **OpenSSH Server**, and install it.
  - Run in an elevated PowerShell:
    ```powershell
    Start-Service sshd
    Set-Service -Name sshd -StartupType Automatic
    # Restrict Windows Firewall rule to private/mesh subnets ONLY!
    Set-NetFirewallRule -Name "OpenSSH-Server-In-TCP" -RemoteAddress "100.64.0.0/10","10.0.0.0/8"
    ```
  - Harden `C:\ProgramData\ssh\sshd_config` (`PasswordAuthentication no`, `PubkeyAuthentication yes`, `Match User skein-runner` with `ForceCommand`). Remember: for non-admin accounts, authorized keys live in `C:\Users\<user>\.ssh\authorized_keys`; for Administrators (discouraged), Windows reads `C:\ProgramData\ssh\administrators_authorized_keys`.

- **Windows Server (2019 / 2022 / 2025):**
  - Open **Server Manager → Manage → Add Roles and Features** (or **Local Server** / PowerShell `Add-WindowsCapability -Online -Name OpenSSH.Server~~~~0.0.1.0`), install **OpenSSH Server**, and start the `sshd` service.
  - Lock down inbound TCP `22` via **Windows Defender Firewall with Advanced Security** strictly to your management VLAN or WireGuard/Tailscale/NetBird subnet, disable password auth, and isolate the service user's NTFS permissions to project directories only.

- **Linux (Ubuntu / Debian / Fedora / Arch):**
  - Install `openssh-server`, place hardening rules in `/etc/ssh/sshd_config.d/99-skein.conf`, test with `sudo sshd -t`, reload `sshd`, and restrict UFW/nftables port `22` strictly to your private mesh interface.

---

## 6. Security Verification Checklist

- [ ] `skein runner` connects **outbound** — zero open inbound ports on workstations.
- [ ] `~/.skein/runner.toml` allowlists only the exact project paths and agent binaries you trust.
- [ ] `SKEIN_SECURITY_MODE=strict` enabled wherever Skein Server runs on a VPS or a shared network, with every computer approved in **Settings → Security and audit**.
- [ ] NATS (`4222`) is bound exclusively to loopback, LAN, or a private Tailscale/NetBird/WireGuard interface.
- [ ] Periodic audit review in **Settings → Security and audit** (`wake`, `runner`, `handshake`, `auth` events).

---

More: [all guides](./README.md), [command reference](./COMMANDS.md), [settings reference](./SETTINGS.md), [troubleshooting](./TROUBLESHOOTING.md), [glossary](./GLOSSARY.md).
