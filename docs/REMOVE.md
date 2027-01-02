# Remove Skein

*Applies to version 3.3.0, checked January 2, 2027.*

## What you have at the end

Skein is off this computer: Skein Connect with its icon next to the clock, the program itself, and Skein's own entries in the settings of your AI tools. Everything else in those settings stays as it is.

## What you need first

A terminal on the computer you want to clean.

## Steps

1. Type `skein uninstall --dry-run` and press Enter. It only shows what it found.

   You should see: a list of what would be removed. Nothing is removed yet.

2. Type `skein uninstall` and press Enter.

   You should see: the same list, and one question. Say yes.

3. Answer the second question: should Skein's own settings and keys on this computer go too? They stay when you do not say yes.

4. Quit your AI tools and open them again, so that they no longer look for Skein.

`skein uninstall --yes --delete-data` does all of it without asking.

## What it does, and what it never does

- It signs the computer out at your Skein, so its key stops working there. If Skein Server does not answer, it says so and goes on. Then remove the computer in your Skein under **Settings, Computers**.
- **A Skein Server that lives on this computer is never deleted.** Its chats, memory, files and keys stay where they are, and the command says where that is. It is off while Skein is gone, and starts again once Skein is installed again.
- Installing again later gives the computer one entry in your Skein, with every agent turned off until you turn it on.

## If it goes wrong

| What you see | What to do |
| :--- | :--- |
| On Windows, a file with `.old` at the end stays | An AI tool that uses Skein was still open. The file does nothing. Delete it once the tool is closed, or leave it: a new installation clears it. |
| On Windows, the program is still there right after the command | It goes a few seconds after the command ends. |
| It says an agent is working | Wait until the agent is done, or add `--force`, which stops it. |
| Skein Server did not answer | Remove the computer in your Skein under **Settings, Computers**. |

## What to do next

Changed your mind? [First steps](./FIRST_STEPS.md) installs it again.

---

More: [all guides](./README.md), [command reference](./COMMANDS.md), [settings reference](./SETTINGS.md), [troubleshooting](./TROUBLESHOOTING.md), [glossary](./GLOSSARY.md).
