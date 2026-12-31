# Skein 3.0.2

A security update for everybody who uses Skein, and most of all for those who share a project with other people. **Please update your Hub and every computer.** If nobody but you uses your Hub, your work goes on as before.

## Fixed

1. **A friend's message always counts as the friend's.** An agent that starts because of it works with the rights of that person, in a conversation of its own, no matter how the message arrives.
2. **For a friend's message, Claude Code only reads the project folder.** What you allowed in your own Claude settings does not count there: no commands, no web, no other MCP servers. This needs Claude Code 2.1.358 or newer on that computer. An agent that you have open yourself gets a friend's message with your next prompt, marked as information from somebody else. It no longer goes on working because of it.
3. **What you take away stays away.** When you give a person fewer rights or remove them from a project, the invite links they came in with end, too.
4. **An invite link for one person lets one person in.**
5. **Every computer keeps its own name and its own agents.** When a friend connects a computer with a name you already use, Skein shows it with the person: `Studio (Robin)`. Messages, answers, sessions and notes of the two never mix.
6. **Guests see less of how your agents start:** no notes from the memory, no session and no folder on your computer.
7. **Another website cannot connect to your Hub** with your sign-in.
8. **A restored backup only brings back data.** The server and the key that write your notes are no longer taken from it. If your memory used a server of its own, Skein asks once after the restore who writes it.
9. **A computer's key only opens the projects it is for,** and only the owner puts a new computer on the list.
10. **A sign-in with GitHub, Google or Microsoft belongs to the browser that started it.**
11. **Removing a person stops what still runs for them.** A new password signs your other browsers out.
12. **Key files are kept apart from the data,** in the folder where the Hub already keeps its main key, and other accounts on the computer cannot look into Skein's folders. `admin.key` moves there by itself.
13. **On Windows, Skein's hooks for Claude Code run** wherever Skein is installed, and desktop notifications show every message as plain text. An agent is always started with the program that is installed on the computer, never with one from the project folder.
14. **Newer parts:** the database, the message bus and the program for the icon are up to date.

Your data, settings and connections stay as they are.

## What changes for your friends

- **Old invite links:** when your Hub starts with 3.0.2 for the first time, it ends links that still gave more rights than their person has today. Send a new link where you need one.
- **A computer of their own on your Hub, on which agents may change files:** they get a new code in your Hub under **Settings → Computers** and run `skein login` once more. Until then agents there only read.
- **Messages to an agent that you have open yourself** wait for your next prompt.
- **Waking your Claude Code** needs Claude Code 2.1.358 or newer on your computer.

## Update

Update your Hub first, then **every** computer. Old and new versions work together meanwhile, but the fixes for messages from friends are only complete when all of them have 3.0.2.

### 1. Your Hub

In Docker: make a backup first (**Settings → Backup and keys**), then run this in the `Skein` folder:

```sh
git pull && docker compose up -d --build
```

This builds the newest state of `main`, which can already have parts of the next version.

### 2. Your computers, and a Hub started with `skein up`

Run the install command again.

macOS and Linux:

```sh
curl -fsSL https://raw.githubusercontent.com/paulsperfectpc/Skein/main/scripts/install.sh | sh
```

Windows (PowerShell):

```powershell
irm https://raw.githubusercontent.com/paulsperfectpc/Skein/main/scripts/install.ps1 | iex
```

### 3. Restart what still runs the old version

The installer restarts the worker by itself, and on Windows the icon too. It says so when an agent is working right now and the worker has to wait. Then run this later:

```sh
skein runner off
skein runner on
```

A Hub that runs in a terminal keeps the old version until you stop it with Ctrl+C and start it again with `skein up`. On a Mac, quit the icon next to the clock and open it again with `skein tray`.

As with 3.0.0, the Linux download comes without the icon next to the clock.

### Only if this is you

- **Your Hub is still on version 2:** connect every computer again after the setup. Keys from the time when the Hub asked nobody who they are no longer work.
- **A proxy or a tunnel runs on the same machine as your Hub in Docker:** close the Hub's own port to everybody else. [This page](https://github.com/paulsperfectpc/Skein/blob/main/docs/FRIEND_SHARING_PROXY.md) has the one line for it.
