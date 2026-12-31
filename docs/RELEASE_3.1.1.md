# Skein 3.1.1

The first hour with Skein is smoother now: fewer steps, nothing downloaded for nothing, and a check at the end that everything works.

## New

### Setup checks itself

`skein setup` ends with a check of every AI tool it connected. It runs the hooks the way the tool runs them and makes one real call. You see one line for each tool, and the command that repairs it when something is wrong. `skein check` does the same at any time and leaves nothing behind on your Hub.

### New project folders open by themselves

Setup asks once whether new project folders under your projects folder should be opened from now on. If you say yes, a new folder is on your Hub about a minute later. Agents can read it, and you allow changes for each project as before. Folders that were there and that you left out stay closed.

- The switch is also in the icon's **Add projects** window, and as `skein runner auto-add <folder>`.
- This works on a Hub of your own. On a friend's Hub you open every folder yourself.
- `skein runner init` in a folder is enough for a new project: it creates the project on your Hub, too.
- The worker notices new folders without a restart.

### Ollama on your server, set up for you

- In the setup and in **Settings → Memory**, Skein checks the server first: its memory, processor and graphics card. You see what it found and which model fits before you download anything. If the server is too small, it says so at once.
- **Ollama** has two choices now. **This server** finds Ollama or shows the one step that starts it, downloads the model and fills in the rest. **Another address** is for an Ollama anywhere else.

### Agents you wake can use Skein right away

When you wake Claude Code, it can use the project's chat, tasks, plan and memory without waiting for an "allow" that nobody can click. Suggesting a change to the skills still needs your yes. For guests nothing changes.

### Every app can save to the memory

An app that is connected only with a link, such as Claude's desktop app, could read the memory but not write to it. Now it saves decisions, results and open points by itself while you work, and the next agent on any computer starts with them.

- You can also say "save what we decided" or "save the chat so far to memory". That works for older messages too.
- The new tool is called `mem_save`. Reconnect the app once so that it sees the tool.
- It needs no memory model and counts against nothing.
- Agents connected with `skein setup` record by themselves as before.
- An invited person's app saves only when their invite allows the memory.
- An app can now read the whole chat of a project, from the first message.

## Fixed

1. On Windows, the worker runs without a window. Updating changes that by itself.
2. An agent that also calls over HTTP is in the list of agents once, not twice.
3. A woken agent reads the summary of the last session once, not twice.
4. `skein runner init` in your home folder says what to do instead of opening everything.
5. A woken agent shares and saves files only inside its project folder.
6. When the Hub does not answer, an agent sees why, and not only the address.

Your data, settings and connections stay as they are.

## Update

Update your Hub first, then every computer.

### 1. Your Hub

In Docker: make a backup first (**Settings → Backup and keys**), then run this in the `Skein` folder:

```sh
git pull && docker compose up -d --build
```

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

The installer restarts the worker by itself, and on Windows the icon too. It says so when an agent is working right now and the worker has to wait. Then run `skein runner restart` later. After that, `skein check` shows whether every AI tool reaches this version.

A Hub that runs in a terminal keeps the old version until you stop it with Ctrl+C and start it again with `skein up`. On a Mac, quit the icon next to the clock and open it again with `skein tray`.

The Linux download still comes without the icon next to the clock.

### Coming from 3.0.2 or older

Read [what changed in 3.1.0](./RELEASE_3.1.0.md) as well.
