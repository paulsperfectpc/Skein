# Skein 3.0.2

A security update for everybody who shares a project with other people. **Please update your Hub and every computer.** If nobody but you uses your Hub, nothing changes for you.

## Fixed

1. **A friend's message always counts as the friend's.** An agent that starts because of it works with the rights of that person, in a conversation of its own, on every way a message can take.
2. **For a friend's message, Claude Code only reads the project folder.** What you allowed for yourself in your own Claude settings no longer counts there: no commands, no web, no MCP servers. This needs Claude Code 2.1.358 or newer on that computer.
3. **What you take away stays away.** When you give a person fewer rights or remove them from a project, the invite links they came in with end, too.
4. **An invite link for one person lets one person in.**
5. **Every computer keeps its own name and its own agents.** When a friend connects a computer with a name you already use, Skein shows it with the person: `Studio (Robin)`. Messages, answers, sessions and notes of the two never mix.
6. **Guests see less of how your agents start:** no notes from the memory, no session and no folder on your computer.
7. **Another website cannot use your sign-in** to listen to your computers.
8. **A restored backup only brings back data.** It no longer decides which key of the new computer is used or where notes are sent. If your memory used a server of its own, Skein asks once after the restore who writes it.

Your data, settings and connections stay as they are. When your Hub starts with 3.0.2 for the first time, it ends old invite links that still gave more rights than their person has today. Send a new link where you need one.

## Update

Update your Hub first, then the computers. Old and new versions work together meanwhile.

**Is your computer connected to a Hub of somebody else, and may agents change files there?** Then get a new code in that Hub under **Settings → Computers** and run `skein login` once more. Until then agents there only read.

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

As with 3.0.0, the Linux download comes without the icon next to the clock.
