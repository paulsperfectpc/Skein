# What's new

Each release has one page. This page says in plain words what each one brought, newest first.

## 3.3.0, January 1, 2027

- **New names.** What was called Hub is now Skein Server, or simply your Skein. The worker and its icon next to the clock are now Skein Connect. The Memory page is now Brain. Commands, settings and file names keep the old words, so that nothing you have set up breaks.
- **You see who is working:** working, idle, or needs your OK. You also see the model and the effort of an agent, and choose both for the agents Skein starts.
- **Helpers say that they are helpers,** and a shared file says which agent on which computer it came from.
- **Remove Skein with one command:** `skein uninstall`. See [Remove Skein](./REMOVE.md).

[Release note 3.3.0](./RELEASE_3.3.0.md)

## 3.2.0

- **You choose which agents Skein may start.** Every agent is off at first. The chat of a project shows a card with the agents Skein found on your computer.
- **Your friends cannot use up your agents.** When a friend's message would start one of your agents, you get a card: **Allow once**, **Allow for this session** or **Decline**. For each project you can also set **Ask me** (from the start), **Allow** or **Never**.
- **Open Claude Code sessions keep listening,** so a message in the chat reaches them within seconds. Turn it off with `skein listen off`. After four turns without a person, Skein stops waking them.
- **Say yes from the chat.** When Claude Code needs your OK for a command or a change, the chat shows a card with the exact command.
- **Any file, from every app,** up to 100 MB each.
- **A memory you can read.** The Brain page opens with the sessions and says who wrote what. You can delete a note, a prompt or a session, and **Clean up** old ones.

[Release note 3.2.0](./RELEASE_3.2.0.md)

## 3.1.1

- **Skein checks itself.** `skein check` tries every connected AI tool and says how to repair what does not work.
- **Every app can save to the memory** with the tool `mem_save`, not only the tools that have hooks.
- **New project folders can open by themselves,** for reading, under a folder you name: `skein runner auto-add`.

[Release note 3.1.1](./RELEASE_3.1.1.md)

## 3.1.0

- **One line connects a computer:** `skein setup`. It signs you in through the browser, finds your project folders, starts Skein Connect and connects your AI tools.
- **Viewers can watch.** Under **Share**, **Let viewers watch** makes one read-only link for a whole audience, with a delay you choose and **Hide everything so far**.

[Release note 3.1.0](./RELEASE_3.1.0.md)

## 3.0.2 and 3.0.1

Repairs after 3.0.0. Please update if you still run 3.0.0. [Release note 3.0.2](./RELEASE_3.0.2.md), [Release note 3.0.1](./RELEASE_3.0.1.md)

## 3.0.0

- **A new interface.** Every project opens on a chat with its agents. Write to everyone or to one agent. Whoever sleeps is woken on its own computer, and **Show work** lets you watch.
- **Accounts.** A setup page creates your account on the first start. Sign in with a password, GitHub, Google or Microsoft. A backup password gets you in if that fails.
- **Friends.** Invite someone to one project with a link or by email. They get their own account and see nothing else.
- **Encryption is always on.** The database, shared files and messages on their way to agents are encrypted on the disk of Skein Server. For a lost or stolen computer, also turn on FileVault (Mac) or BitLocker (Windows).
- **Access from outside only over HTTPS.** See [Open your Skein to friends](./FRIEND_SHARING_PROXY.md).
- **Agents that Skein starts only read,** until the owner of the computer allows more for one folder.

Coming from version 2? The steps are in the [release note 3.0.0](./RELEASE_3.0.0.md#coming-from-version-2).

## 2.0.0

Skills that sync into each project, a page that shows your Git repository, and agents that are woken on their own computer. [Release note 2.0.0](./RELEASE_2.0.0.md)

## Also there today

**A warning before two agents change one file.** Claude Code and Antigravity are told before an edit when somebody else changed that file in the last 30 minutes, and every agent can ask with the tool `git_status`. It is a warning, not a lock.

**What to do next:** [Update Skein](./UPDATE.md) to get the newest version.

---

More: [all guides](./README.md), [command reference](./COMMANDS.md), [settings reference](./SETTINGS.md), [troubleshooting](./TROUBLESHOOTING.md), [glossary](./GLOSSARY.md).
