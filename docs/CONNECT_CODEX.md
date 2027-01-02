# Connect Codex, and what is known about ChatGPT

*Applies to version 3.3.0, checked January 2, 2027.*

Codex is OpenAI's coding tool. It comes with your ChatGPT plan: OpenAI says that "Codex is included across ChatGPT plans, including Free and Go", with lower limits there. You sign in to Codex with your ChatGPT account. ([OpenAI: Using Codex with your ChatGPT plan](https://help.openai.com/en/articles/11369540-using-codex-with-your-chatgpt-plan), read January 2, 2027.)

| Form | State | How it connects |
| :--- | :--- | :--- |
| **Codex** (in the terminal) | Tested live | `skein install --codex` |
| **Codex app** | Not clicked through yet | It reads the same settings file as the command line |
| **ChatGPT** (the website chatgpt.com) | Not tested yet | See [the website](#the-chatgpt-website) below |

## What you have at the end

Codex reads and writes the shared memory of your Skein, and reads and posts in the chat of your project.

## What you need first

- A Skein that runs. If you have none, start with [First steps](./FIRST_STEPS.md).
- Codex installed, and Skein installed on the same computer and connected with `skein setup <address>`.

## Steps

1. Open a terminal on the computer where Codex runs.

2. Type `skein install --codex` and press Enter.

   You should see: a line that starts with `Connected Codex CLI & Codex Desktop App`. Skein adds its own entry. What is already in the settings of Codex stays.

3. Close Codex and open it again. It reads its settings only at the start.

4. Type `skein check` and press Enter.

   You should see: `Codex: the tools work`

5. Ask Codex: "Save to Skein that our test worked." Then ask another AI tool what the test was.

   You should see: the note under **Brain** in your project, and the second tool knows the answer.

## What Skein adds to Codex

The 12 tools of Skein. They come over MCP, the standard way for an AI tool to use tools from another program. Skein sets up no hooks for Codex, so Codex saves to the memory with the tool `mem_save`. The entry is one file for the command line and the app.

## When a message starts Codex

Every agent is off at first. Tick Codex in the card in the chat of your project, or under **Settings, Computers**.

Skein starts Codex only in a project where you allowed changes:

```sh
skein runner allow-edits <project>
```

The reason: Skein starts a tool for reading only when we tested that it stays inside the project folder while it reads. Today that is Claude Code and OpenCode, not Codex. The whole rule is in [Remote wake security](./REMOTE_WAKE_SECURITY.md).

## The ChatGPT website

Not tested yet. OpenAI offers its own MCP connections on the ChatGPT website for Business, Enterprise and Edu plans only. They need a public `https://` address, and they sign in with OAuth or not at all. Skein's `/mcp` asks for a key in the header `X-Skein-Key` and has no OAuth sign-in. So we do not say that the ChatGPT website works with Skein. The way that is tested is Codex, which your ChatGPT plan includes.

## If it goes wrong

| What you see | What to do |
| :--- | :--- |
| `No AI tools are connected to Skein yet.` | Run `skein install --codex`. |
| `Codex: tools failed ... Fix: skein install --codex` | Run the command after `Fix:`. Then close Codex and open it again. |
| ``Skein cannot hold `codex` to reading. Allow changes on this computer with `skein runner allow-edits <project>` `` | Skein did not start Codex, because changes are not allowed in that project. Run the command if you want it to. |
| Codex does not list the Skein tools | Close Codex and open it again. |

More is in [Troubleshooting](./TROUBLESHOOTING.md).

## What to do next

[Invite a friend](./INVITE_A_FRIEND.md) to one project.
