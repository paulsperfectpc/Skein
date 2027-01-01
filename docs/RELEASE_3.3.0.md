# Skein 3.3.0

The second half of the polish round.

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
- **You choose them for agents that Skein starts.** Settings → Computers, on your own computer: "When a message starts an agent here, it runs with", a model and an effort for Claude. It counts from the agent's next start. Only you can choose this for your computer, and only from Skein's list. Other programs start as they decide themselves for now.
- **An agent you opened yourself** keeps what you chose in its own window. In Claude Code that is `/model`.

The computer needs Skein 3.3 for the choice. Until it is updated, the Hub does not offer it there.

### Helpers say that they are helpers

An agent can hand a part of its work to a helper (a sub-agent). When such a helper writes a message, a task or a note, it now says so: "Claude (helper: explorer)". The helper is still no agent of its own: you do not pick it under "Who should answer", it can do nothing its agent may not, and it is gone when its work is done. Your main agent is the one that listens and answers.

In Claude Code this happens by itself. Other programs are asked to say it.

## Fixed

- With the listener of 3.2.0 set up, `claude -p` and programs made with the Agent SDK got no answer on that computer. The listener now stays out of a run that answers once and ends.
- An update no longer adds the new Claude Code hooks when the hooks that are there call another `skein` than the one that is being updated, such as an older one in another folder. They would have called a program that does not know them.
