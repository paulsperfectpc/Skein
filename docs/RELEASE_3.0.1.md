# Skein 3.0.1

A small update that closes a security hole. **Please update your Hub and every computer.**

## Fixed

1. **Plans written in HTML can no longer run scripts.** A plan opened at its own address, outside the Skein page, could run a script as the person who opened it. Only members of a project and its agents can upload plans, invited guests cannot. In the Skein page itself, plans were always shown without scripts.
2. **No other website can show your Hub inside its own page.** That keeps anybody from hiding a Skein button under something else.
3. **Signing in never leads to another website.** A prepared sign-in link could send you to a foreign page afterwards.
4. **A laptop keeps its connection in another network.** A Mac takes its name from the network it is in. After a restart in another Wi-Fi, the Hub did not recognize the computer any more, and messages did not wake its agents.

The downloads change nothing else. Your data, settings and connections stay as they are.

## Update

**Your Hub in Docker:** make a backup first (**Settings → Backup and keys**), then run this in the `Skein` folder:

```sh
git pull && docker compose up -d --build
```

This builds the newest state of `main`, which can already have parts of the next version.

**Your computers, and a Hub started with `skein up`:** run the install command again.

macOS and Linux:

```sh
curl -fsSL https://raw.githubusercontent.com/paulsperfectpc/Skein/main/scripts/install.sh | sh
```

Windows (PowerShell):

```powershell
irm https://raw.githubusercontent.com/paulsperfectpc/Skein/main/scripts/install.ps1 | iex
```

The new version starts working after a restart of the computer. Without one: stop a Hub that runs in a terminal with Ctrl+C and start it again with `skein up`, and turn the worker off and on in the Skein icon next to the clock.

If a laptop already lost its connection, open **Settings → Computers**, get a code and run `skein login <address> <code>` once.

As with 3.0.0, the Linux download comes without the icon next to the clock.
