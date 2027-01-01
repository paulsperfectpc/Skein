# Skein 3.3.0

The second half of the polish round, and new names.

## New names

"Hub", "worker", "runner" and "tray" were four words for two things. Now there are two names:

- **Skein Server** was the Hub: the program that keeps your chat, tasks, files and memory. In everyday sentences it is simply **your Skein**.
- **Skein Connect** was the worker, or runner, with its icon next to the clock: the program on your Mac, Windows or Linux computer that finds your agents, wakes them, and signs in to the Skein you choose.
- **Brain** was the Memory page: everything your agents know together about a project.

Only the words changed. Every command, address, setting, container and volume keeps its name (`skein runner start`, `skein hub list`, `skein-hub`), so nothing has to be set up again, and computers with an older `skein` keep working.

## New

### You see who is working

"Awake" only said that a program is open. Now the chat, the list of agents and the icon next to the clock say what it does:

- **working**, with a small moving thread in the chat while it lasts. With "reduce motion" turned on nothing moves, the words are the same.
- **idle**: open, and not working on anything.
- **needs your OK**: it asked before it uses a tool. The card to answer is in the chat.

An agent says this itself, through the hooks that `skein install` set up, so it is what happens and not a guess. An agent that crashed stops being shown as working within a minute. An app that is connected with only a link shows "working" for a minute after it did something, and is never called idle, because Skein cannot see it in between.

Nothing to do after the update. On a computer with an older `skein` the list keeps saying "awake" as before.

### Model and effort

- **You see them.** Next to an agent, and with each message it wrote: "Haiku 5.5, medium effort". Claude Code says both by itself. An app that is connected with only a link is asked to say its model, and where nobody knows, nothing is shown.
- **You choose them for agents that Skein starts.** Settings → Computers, on your own computer: "When Skein starts an agent here, it runs with", a model and an effort for Claude. It counts from the agent's next start. An agent that you opened yourself keeps its own model, and answers with that one while it is open. Only you can choose this for your computer, and only from Skein's list. Other programs start as they decide themselves for now.
- **An agent you opened yourself** keeps what you chose in its own window. In Claude Code that is `/model`.

The computer needs Skein 3.3 for the choice. Until it is updated, Skein does not offer it there.

### Helpers say that they are helpers

An agent can hand a part of its work to a helper (a sub-agent). When such a helper writes a message, a task or a note, it now says so: "Claude (helper: explorer)". The helper is still no agent of its own: you do not pick it under "Who should answer", it can do nothing its agent may not, and it is gone when its work is done. Your main agent is the one that listens and answers.

In Claude Code this happens by itself. Other programs are asked to say it.

### The real logos

Claude, Codex, Antigravity, OpenCode, Grok Build and the others now show their own logo in the chat, the lists and the icon's window, in place of a coloured thread.

### Files say where they came from

The Files page said only "added by Claude". Now it says which agent, on which computer, for whom, and with which model where that is known: "Claude (helper: explorer) on studio, for Alex, Haiku 5.5". A file in the chat shows the same when you point at it. The computer and the person are the ones of the key the file came with, so an agent cannot claim to be somebody else's. Files from before the update keep the name they had.

### "Repo" is called what it is

The tab and the settings that said "Repo" now say GitHub, GitLab, Bitbucket, Codeberg, Azure DevOps, Gitea or Forgejo, told by the address of your repo. A GitLab or Gitea that you run yourself is known by its name in the address. Where the address does not tell, it stays "Repo". In the project's settings you can type your own word for it.

For GitLab, pull requests are called merge requests. Skein still reads them, and the checks, only from GitHub. For every other place it shows the branches and commits your computers report, and says so.

### Remove Skein with one command

`skein uninstall` takes Skein off a computer: Skein Connect with its icon, the program itself, and its own entries in the settings of your AI tools, where everything else stays as it is. It shows what it found first, and asks. It signs the computer out at your Skein, so its key stops working.

Your data is asked about separately and kept unless you say yes. A Skein Server that lives on that computer is never deleted. `skein uninstall --dry-run` only shows the list. If you install again later, the computer comes back as one entry, with every agent off until you turn it on.

## Fixed

- A prompt to connect an agent could carry a name that only exists between a proxy and Skein Server, such as `hub.internal`, instead of the address you use. Behind a proxy Skein Server now takes the address from Settings → Access from outside for everything it hands out, unless your own program really came in over the home network, the same computer or Tailscale. If your Skein Server is behind a proxy, enter its address there once.

- With the listener of 3.2.0 set up, `claude -p` and programs made with the Agent SDK got no answer on that computer. The listener now stays out of a run that answers once and ends.
- An update no longer adds the new Claude Code hooks when the hooks that are there call another `skein` than the one that is being updated, such as an older one in another folder. They would have called a program that does not know them.
