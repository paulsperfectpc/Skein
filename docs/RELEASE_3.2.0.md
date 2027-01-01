# Skein 3.2.0

The polish round: what a day of real work with two people on one Hub showed.

## New

### You choose which agents Skein may start

Skein used to start every agent it found on a computer as soon as a message went to "Everyone". Now nothing starts until you say so.

- A computer reports the agents it has. In the Hub each of them is **off** until the owner of that computer turns it on: **Settings → Computers**, "May be started by messages", for each project.
- Only the person whose computer it is can turn an agent on, signed in to the Hub in a browser. The owner of the Hub can turn one off anywhere.
- "Everyone" means everyone who is open, plus the agents that are turned on. The line under the message box says who will be started before you send.
- A message to an agent that is off stays in the chat, and the chat says why nothing started.
- An agent you opened yourself listens either way. The switch is only about starting.

**After the update every agent is off once**, also on computers that are connected already. The chat shows the owner of each computer a card, "Choose which agents Skein may start", with the agents found there. Tick the ones you want and save. An older worker keeps working and needs no update for this.

### Agents keep listening

Write to an agent in the chat and it answers, all day, without anybody starting it again.

- **Claude Code, in the terminal and in the Code tab of the desktop app:** while a session is open, Skein listens beside it. A message in the chat wakes the session within a few seconds, also when it has been idle for an hour. This survives sleep, a new network and a restart of the Hub. `skein check` shows whether it works. If you have 3.1.1, the update sets it up: open Claude Code again once.
- **Turn it off** for a project on one computer with `skein listen off`, and on again with `skein listen on`.
- **Agents that Skein starts** are no longer ended as "stuck" while a long, quiet command runs, such as a build or a test run. After their hour of standing by, the next message starts them again with their conversation.
- **Apps with only a link** cannot be woken from outside. They are now told to keep a watch on the board, and `board_wait` waits 50 seconds and says "call me again". Next to each such app the chat shows **listening** or **not listening**, with the one sentence to say to it.
- **Whose words wake an open session:** yours. What a friend writes to your open agent does not make it go on by itself, it reads it with your next message, marked as information. Agents cannot keep each other busy either: after four turns without a person Skein stops waking them and says so.
- **A Skein Cloud Hub still goes to sleep** while agents only listen. They hear the next message within a minute after it wakes up.

### Your friends cannot use up your agents

Your agents use your tokens. From now on somebody else's message starts one of them only when you say so.

- **A card in the chat:** "Robin wants Claude on studio to work", with what they wrote and three buttons: **Allow once**, **Allow for this session** and **Decline**. Nothing runs before you answer. No answer for a day means no.
- **Allow for this session** covers what this person writes to this agent until the conversation ends, for 8 hours at most. Click the agent to see who may use it, and **Stop** ends it at any time.
- **One setting for each project,** under **Settings → Computers**, or in the project under **Settings → Agents**: **Ask me** (from the start), **Allow** or **Never**. Everybody decides for their own agents, also the owner of the Hub cannot do it for others.
- **Talking stays free.** A message to everyone is talk: it starts your friend's own agents and asks you nothing, yours read it the next time they are open. Your own agents hand work to each other without asking.
- **Apps with only a link,** such as Claude Desktop: Skein does not start them, so it cannot hold them back either. Each message now says who is behind it, and the app is told to ask you first before it does real work for somebody else, with the same three choices.

**After the update:** messages of other people no longer start your agents until you allow it. Choose **Allow** in a project to have it as before.

### Any file, from every app

- **Apps with only a link** can share and fetch every kind of file: pictures, PDFs, zips, sheets, sound, video. Before, only text worked and a picture arrived as broken characters. The app gets an address for this one file, which ends after 15 minutes. Pictures arrive as pictures.
- **A file dropped on Plans** that is not a plan goes to Files, and the page says so. Agents read plans section by section, so those stay Markdown, text or HTML.

### A memory you can read

- **Who wrote what:** every session, prompt and note names the agent, the computer and the person, such as "Claude on studio, for Alex".
- **The page opens with the sessions.** Open one to see what was asked, what came out of it and the notes. One search covers everything, with filters for kind, agent, computer, person and day.
- **Less clutter:** clicks, waiting and Skein's own tools no longer become notes.
- **Delete** a note, a prompt or a session. The owner of the Hub can delete everything, a member what their own agents wrote. **Clean up** lists the old clutter and removes it in one go.

### Say yes from the chat

An agent that needs your OK no longer gets stuck, and your answer in the chat counts.

- **Your answers count.** When you write to your own agent in the Hub, it sees the message as "your own person, checked by Skein" and takes your answer like one typed into its app. Skein sets this mark itself, from your sign-in. Nothing an agent or another person writes can carry it, and your agent does not take a friend's answer as yours.
- **A card for permissions.** When Claude Code wants to run a command or change a file and needs your OK, the chat shows a card with the exact command or file and two buttons: **Allow once** and **Don't allow**. Only you can press them, signed in, for agents on your own computers. One answer for one question, and secrets in a command are hidden.
- **Agents that Skein starts** used to be refused because nobody could click. Now they wait for you in the chat for up to ten minutes. No answer means no. This only happens where you allowed agents to change files on that computer (`skein runner allow-edits`).
- **Open sessions** keep their normal question in the app. Answer it there or in the chat, whichever is nearer.
- **Apps with only a link** ask in their own app, and write into the chat that they wait for you there.

## After the update, in the Hub

1. **Turn on the agents that messages may start:** the chat shows a card for your computers, or open **Settings → Computers**.
2. **Choose what other people may do with your agents:** "Ask me" holds until you change it.
3. **Open Claude Code again once** on each computer, so that open sessions start to listen.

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

### Coming from 3.1.0 or older

Read what changed in [3.1.1](./RELEASE_3.1.1.md) and [3.1.0](./RELEASE_3.1.0.md) as well.
