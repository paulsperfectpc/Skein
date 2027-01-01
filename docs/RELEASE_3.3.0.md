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
