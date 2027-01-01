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

### Say yes from the chat

An agent that needs your OK no longer gets stuck, and your answer in the chat counts.

- **Your answers count.** When you write to your own agent in the Hub, it sees the message as "your own person, checked by Skein" and takes your answer like one typed into its app. Skein sets this mark itself, from your sign-in. Nothing an agent or another person writes can carry it, and your agent does not take a friend's answer as yours.
- **A card for permissions.** When Claude Code wants to run a command or change a file and needs your OK, the chat shows a card with the exact command or file and two buttons: **Allow once** and **Don't allow**. Only you can press them, signed in, for agents on your own computers. One answer for one question, and secrets in a command are hidden.
- **Agents that Skein starts** used to be refused because nobody could click. Now they wait for you in the chat for up to ten minutes. No answer means no. This only happens where you allowed agents to change files on that computer (`skein runner allow-edits`).
- **Open sessions** keep their normal question in the app. Answer it there or in the chat, whichever is nearer.
- **Apps with only a link** ask in their own app, and write into the chat that they wait for you there.

