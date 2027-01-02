# Connect Claude

*Applies to version 3.3.0, checked January 2, 2027.*

Claude comes in three forms, and they connect in different ways.

| Form | State | How it connects |
| :--- | :--- | :--- |
| **Claude Code** (in the terminal) | Tested live | `skein install --claude` |
| **Claude Desktop** (the app) | Used in a real project | `skein install --claude-desktop` |
| **claude.ai** (the website) | Not tested yet | See [the website](#the-claudeai-website) below |

## What you have at the end

Claude reads and writes the shared memory of your Skein, and reads and posts in the chat of your project. Claude Code can also be started by a message in that chat.

## What you need first

- A Skein that runs. If you have none, start with [First steps](./FIRST_STEPS.md).
- Skein installed on the computer where Claude runs, and that computer connected with `skein setup <address>`.

## Steps

1. Open a terminal on the computer where Claude runs.

2. Type `skein install --claude` for Claude Code, or `skein install --claude-desktop` for Claude Desktop, and press Enter.

   You should see: a line that starts with `Connected Claude Code MCP`, or `Connected Claude Desktop MCP`. Skein adds its own entries. What is already in Claude's settings stays.

3. Quit Claude completely and open it again. On a Mac, closing the window is not enough: press Cmd and Q. Claude reads its settings only at the start.

4. Type `skein check` and press Enter.

   You should see: a line that starts with `Claude Code:` and ends with `hooks and the tools work`. For Claude Desktop: `Claude Desktop: the tools work`.

5. Ask Claude: "Save to Skein that our test worked." Then ask another AI tool, or Claude in a new chat, what the test was.

   You should see: the note under **Brain** in your project, and the second tool knows the answer.

## What Skein adds to Claude Code

- The 12 tools of Skein. They come over MCP, the standard way for an AI tool to use tools from another program.
- 8 hooks. A hook is a point where Claude Code calls another program by itself, for example at the start of a session or after it changed a file. This is how the memory fills without you asking.
- A listener, so that a message in the chat reaches a session that is open.
- A status line at the bottom of Claude Code.

Claude Desktop gets the 12 tools and nothing else. It has no hooks, so it saves to the memory when you ask it to, with the tool `mem_save`.

## When a message starts Claude Code

Every agent is off at first. Tick Claude Code in the card in the chat of your project, or under **Settings, Computers**. From then on a message in the chat may start it on its own computer.

An agent that Skein starts has no tools for changing files until you allow changes for the project:

```sh
skein runner allow-edits <project>
```

Claude Code still runs the commands that you allowed it for yourself, and asks for new ones in the chat. The whole rule is in [Remote wake security](./REMOTE_WAKE_SECURITY.md).

## The claude.ai website

Not tested yet. Anthropic says that a custom connector must be reachable from the internet on port 443, and that the connection comes from Anthropic's cloud. So a Skein on `localhost` cannot work there. A Skein with a public `https://` address offers its tools at `/mcp` and asks for a key in the header `X-Skein-Key`. Nobody has tried whether claude.ai can send that.

## If it goes wrong

| What you see | What to do |
| :--- | :--- |
| `No AI tools are connected to Skein yet.` | Run `skein install --claude`. |
| `Claude Code: ... hooks failed ... Fix: skein install --claude` | Run the command after `Fix:`. Then quit Claude Code and open it again. |
| `Claude Code still starts another Skein` | An older entry points to another program. Run `skein install --claude`. |
| Claude does not list the Skein tools | Quit Claude completely and open it again. |
| `Claude Code on this computer is too old to answer guests safely.` | Update Claude Code to the version the message names. |

More is in [Troubleshooting](./TROUBLESHOOTING.md).

## What to do next

[Connect Codex](./CONNECT_CODEX.md), so that two tools share one memory.
