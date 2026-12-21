# Skein Remote Wake & Runner Security Guide (`v2.0.0`)

### *Wake idle coding agents across macOS, Windows 11, Windows Server, Linux, and Cloud VPSs — with zero inbound SSH keys on your Hub.*

---

## 1. Why Outbound `skein runner` Beats Inbound SSH

Traditional remote-execution tools push SSH private keys onto a central server and open inbound port `22` on every workstation. That fails behind home NAT/CGNAT routers, leaks blast radius if a cloud hub is ever compromised, and forces awkward firewall holes.

Skein takes an **outbound, zero-trust, local-allowlist** model instead:

```text
  Web UI / Phone / iPad ──▶ Skein Hub (POST /api/v1/projects/:p/wake)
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
1. **Desktop Owner Holds the Policy:** Only the local `~/.skein/runner.toml` file on the workstation decides which project directories and agent binaries may be woken. The remote Hub cannot override this policy or execute arbitrary shell commands.
2. **Zero Shell Interpolation (`argv`-Only Execution):** `skein runner` passes prompts directly as `argv` arguments to allowlisted binaries (`claude`, `codex`, `agy`, `opencode`) — never through a shell interpreter.
3. **Strict Trust Enrollment & 1-Click Revocation:** When Skein Hub runs with `SKEIN_SECURITY_MODE=strict`, runners enroll via `skein enroll`, wait for admin approval in **Settings → Security & Audit**, and can be revoked immediately if a laptop is lost or retired.
4. **Concurrency & Rate Guardrails:** `max_concurrent_wakes` and `wake_timeout_secs` in `runner.toml` prevent runaway wake storms or hung subprocesses.
5. **Fingerprinted Audit Trail:** Every wake dispatch, runner execution, and rejection is logged to `SKEIN_AUDIT` with `device_fp`, `key_fp`, target agent, and prompt SHA-256.

---

## 2. Runner Configuration (`~/.skein/runner.toml`)

Generate a starter configuration inside any repository:

```sh
skein runner init \
  --hub http://<skein-hub-host>:8787 \
  --nats nats://<skein-hub-host>:4222 \
  --project my-app \
  --dir "$PWD"
```

Example hardened `~/.skein/runner.toml`:

```toml
[runner]
name = "Workstation-Primary"
hub_url = "https://skein.example-mesh.internal"
nats_url = "nats://100.64.0.10:4222"   # Private mesh or LAN IP only
max_concurrent_wakes = 2
wake_timeout_secs = 600
allow_gui_notify = true

# Strict local allowlist — any project or agent not listed here is REJECTED!
[runner.projects.my-app]
path = "/Users/alex/projects/my-app"
allowed_agents = ["claude", "gemini", "codex"]
```

> **Windows Path Tip:** Use escaped backslashes or forward slashes in TOML, e.g. `path = "C:\\Users\\alex\\Projects\\my-app"` or `path = "C:/Users/alex/Projects/my-app"`.

---

## 3. Recommended Setup: Auto-Start Outbound `skein runner`

### 3.1 macOS (`LaunchAgent`)

Running as a user `LaunchAgent` (not a root `LaunchDaemon`) keeps access to your user Keychain, agent CLI logins, and macOS desktop notifications for GUI apps.

1. Test once in your terminal:
   ```sh
   skein runner status
   skein runner start
   ```
2. Create `~/Library/LaunchAgents/io.skein.runner.plist`:
   ```xml
   <?xml version="1.0" encoding="UTF-8"?>
   <!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN"
     "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
   <plist version="1.0">
   <dict>
     <key>Label</key>
     <string>io.skein.runner</string>
     <key>ProgramArguments</key>
     <array>
       <string>/usr/local/bin/skein</string>
       <string>runner</string>
       <string>start</string>
     </array>
     <key>RunAtLoad</key>
     <true/>
     <key>KeepAlive</key>
     <true/>
     <key>EnvironmentVariables</key>
     <dict>
       <key>PATH</key>
       <string>/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin</string>
     </dict>
     <key>StandardOutPath</key>
     <string>/tmp/skein-runner.out.log</string>
     <key>StandardErrorPath</key>
     <string>/tmp/skein-runner.err.log</string>
   </dict>
   </plist>
   ```
3. Load and verify:
   ```sh
   launchctl bootstrap gui/$(id -u) ~/Library/LaunchAgents/io.skein.runner.plist
   launchctl list | grep io.skein.runner
   ```
4. Confirm the runner appears **Online** in Skein Web UI under **Settings → Remote Wake & Runners**.

---

### 3.2 Windows 11 & Windows Server (User-Session Scheduled Task)

Run `skein.exe runner start` inside your **interactive user session** (not `NT AUTHORITY\SYSTEM`) so it inherits your coding CLI credentials (`claude`, `codex`, `agy`), your Git credentials, and Windows toast notifications — with **zero inbound Windows Defender Firewall rules**.

1. Place `skein.exe` in a clean user path such as `%USERPROFILE%\.skein\bin\skein.exe` and add it to your user `PATH`.
2. Initialize and test interactively in PowerShell:
   ```powershell
   skein.exe runner init --hub "http://<skein-hub-host>:8787" --nats "nats://<skein-hub-host>:4222" --project my-app --dir "$PWD"
   skein.exe runner start
   ```
3. Register a persistent **Logon Scheduled Task** (works identically on **Windows 11** and **Windows Server 2019/2022/2025**):
   ```powershell
   $ExePath = "$env:USERPROFILE\.skein\bin\skein.exe"
   $Action  = New-ScheduledTaskAction -Execute $ExePath -Argument "runner start"
   $Trigger = New-ScheduledTaskTrigger -AtLogOn -User $env:USERNAME
   $Settings = New-ScheduledTaskSettingsSet `
     -AllowStartIfOnBatteries `
     -DontStopIfGoingOnBatteries `
     -RestartCount 999 `
     -RestartInterval (New-TimeSpan -Minutes 1) `
     -ExecutionTimeLimit (New-TimeSpan -Seconds 0)

   Register-ScheduledTask `
     -TaskName "SkeinRunner" `
     -Action $Action `
     -Trigger $Trigger `
     -Settings $Settings `
     -Description "Skein outbound remote-wake runner (local allowlist, zero inbound ports)"

   Start-ScheduledTask -TaskName "SkeinRunner"
   ```
4. **Windows Server Headless Tip:** If running on a headless Windows Server build host where no desktop session stays logged in, configure the task to run as a dedicated low-privilege local user account (`skein-runner`) with *"Run whether user is logged on or not"*, set `allow_gui_notify = false` in `runner.toml`, and restrict NTFS ACLs so that user can read/write **only** the allowlisted project folders.

---

### 3.3 Linux Desktop & Workstation (`systemd --user`)

1. Create `~/.config/systemd/user/skein-runner.service`:
   ```ini
   [Unit]
   Description=Skein Outbound Remote-Wake Runner
   After=network-online.target
   Wants=network-online.target

   [Service]
   Type=simple
   ExecStart=%h/.local/bin/skein runner start
   Restart=always
   RestartSec=3
   NoNewPrivileges=true
   PrivateTmp=true

   [Install]
   WantedBy=default.target
   ```
2. Enable and keep alive across SSH logouts:
   ```sh
   systemctl --user daemon-reload
   systemctl --user enable --now skein-runner.service
   sudo loginctl enable-linger "$USER"
   systemctl --user status skein-runner.service
   ```

---

## 4. Private Cloud & VPS Networking (Tailscale, NetBird, WireGuard)

> **Golden Rule:** Never expose raw NATS port `4222` or an unauthenticated `open`-mode Hub port `8787` directly to the public internet.

When hosting Skein Hub on a cloud VPS (or Portainer host outside your LAN), connect your Hub and workstations over an encrypted private overlay mesh:

### Option A: Tailscale *(Fastest Zero-Config Mesh)*
1. Install Tailscale on both your Skein Hub VPS and your workstations (macOS, Windows 11/Server, Linux).
2. Bind Skein Hub & NATS to the VPS Tailscale IP (`100.x.y.z`), or keep `SKEIN_SECURITY_MODE=strict` and publish the Web UI via `tailscale serve --bg 8787` (gives automatic HTTPS!).
3. Configure `~/.skein/runner.toml` with the private Tailscale MagicDNS name:
   ```toml
   hub_url  = "https://skein-hub.<your-tailnet>.ts.net"
   nats_url = "nats://skein-hub.<your-tailnet>.ts.net:4222"
   ```
4. Lock down VPS UFW/firewall so ports `8787` and `4222` accept traffic **only** on `tailscale0`.

### Option B: NetBird *(Open-Source, Self-Hostable WireGuard Mesh)*
1. Join your Skein Hub server and desktops to your NetBird network and create a dedicated group (`skein-nodes`).
2. Add a NetBird Access Control Policy permitting `skein-nodes → skein-hub` on TCP `8787` (HTTP/WS/MCP) and TCP `4222` (NATS) only.
3. Point `runner.toml` at the NetBird peer FQDN (`skein-hub.netbird.cloud` or your self-hosted domain) and restrict host firewall rules to interface `wt0`.

### Option C: Raw WireGuard *(Minimalist Self-Managed VPN)*
1. Assign a private RFC 6598 / RFC 1918 tunnel subnet (e.g. `10.77.0.0/24`) with the Hub at `10.77.0.1` and each workstation as a separate peer (`10.77.0.2/32`, `10.77.0.3/32`).
2. Bind Docker Compose ports explicitly to the WireGuard interface IP:
   ```yaml
   ports:
     - "10.77.0.1:8787:8787"
     - "10.77.0.1:4222:4222"
   ```
3. Enable `PersistentKeepalive = 25` on workstation WireGuard peer configs so NAT mappings stay warm for instant wake delivery.

### Option D: HTTPS / Reverse Proxy Only (No Direct NATS Port)
If corporate firewalls block port `4222`, put Skein Hub behind Caddy, Nginx, or Traefik with TLS 1.3 and `SKEIN_SECURITY_MODE=strict`. `skein runner` automatically falls back to authenticated HTTPS/SSE polling when NATS TCP `4222` is unreachable!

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
- [ ] `SKEIN_SECURITY_MODE=strict` enabled on any VPS or shared network Hub, with every runner approved in **Settings → Security & Audit**.
- [ ] NATS (`4222`) is bound exclusively to loopback, LAN, or a private Tailscale/NetBird/WireGuard interface.
- [ ] Periodic audit review in **Settings → Security & Audit** (`wake`, `runner`, `handshake`, `auth` events).
