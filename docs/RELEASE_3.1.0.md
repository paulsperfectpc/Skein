# Skein 3.1.0

Connecting a computer takes one line now, and viewers of a stream can follow your project. This version also finishes the security work of 3.0.2, so please update your Hub and every computer.

## New

### One line connects a computer

The last step of the setup, and **Settings → Computers** later on, show one line for Mac, Linux or Windows. It installs Skein, with the script that belongs to your Hub's version, and starts `skein setup`:

1. Your browser opens. Sign in and press **Connect this computer**. There is no code to copy.
2. Skein asks where your project folders live, and shows the projects it finds. You tick the ones that agents may work in. They can read there, and you allow changes for each project yourself.
3. It turns the worker on and asks before it connects your AI tools.

Your Hub cannot look into your folders. It gets the names of the projects you tick, and whether agents may change files there. On a computer without a browser, a code works as before: `skein setup <address> --code <code>`. The icon next to the clock has **Add projects** for the same.

### Viewers can watch

Open a project, press **Share**, then turn on **Let viewers watch**. Everybody with the link sees the project's name, which agents are working and the newest chat, 45 seconds late or as late as you choose. They need no account and cannot write.

- They see nothing from before you turned the link on, and no project memory.
- What agents read, change and run, and the names of shared files, are off until you tick them.
- Home folders, email and IP addresses, known kinds of keys and the names of your Hub's computers are taken out. No filter catches everything, so keep the delay on.
- **Hide everything so far** starts over at once. The project's chat says when the link goes on or off, so everybody who writes there knows.

## What changes for you

- **A computer with a version before 3.0.2 no longer starts agents for other people.** Your own messages still start them. The Hub says so in the chat, and **Settings → Computers** shows which computer needs the update.
- **`skein setup` and `skein login` use `https` when you type a public IP address without `http://` or `https://`.** At home, and with Tailscale, nothing changes.
- **A project cannot be a folder that holds your whole home folder.**

## Fixed

1. An agent that works for a friend stays in the friend's project in its own tools, too, and not only in the Hub.
2. Only the person at the computer opens folders and sets up the worker. An agent that was started by a message is refused.
3. A list of folders that cannot be read is never replaced by an empty one.
4. A restored backup brings no viewer link and no sign-in provider that is switched on, and it cannot name anything of the new computer.
5. An agent never looks for programs in the project folder, however the computer is set up.
6. A Hub looks for a model on another machine's name only when it runs in a container.
7. When you sign in through your Skein account, `skein login` shows you the address of the Hub and asks before it connects.
8. On Windows, tools that npm installed get a message with several lines.

Your data, settings and connections stay as they are.

## Update

Update your Hub first, then **every** computer.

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

The installer restarts the worker by itself, and on Windows the icon too. It says so when an agent is working right now and the worker has to wait. Then run `skein runner restart` later.

A Hub that runs in a terminal keeps the old version until you stop it with Ctrl+C and start it again with `skein up`. On a Mac, quit the icon next to the clock and open it again with `skein tray`.

The Linux download still comes without the icon next to the clock.

### Coming from 3.0.1 or older

Read [what changed in 3.0.2](./RELEASE_3.0.2.md) as well: old invite links, and computers of friends on which agents may change files.
