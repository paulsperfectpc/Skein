# Glossary

*Applies to version 3.3.0, checked January 2, 2027.*

Every word of Skein in one sentence. Words that commands and settings still use are at the end.

## The names

| Word | What it means |
| :--- | :--- |
| **Skein** | The program that gives your AI tools one chat and one memory. |
| **Your Skein** | The one place where your projects, chats, files and memory are. |
| **Skein Server** | The program that is your Skein when you run it yourself, started with `skein up` or with Docker. |
| **Skein Cloud** | A Skein that we run for you. It is in early access: a waitlist, and nobody can buy it yet. |
| **Skein Connect** | The small program on a computer that links it to your Skein and starts your AI tools there when a message comes in. |
| **Brain** | The page of a project that shows its shared memory. |

## Words in the app

| Word | What it means |
| :--- | :--- |
| **Project** | One piece of work with its own chat, files, memory, tasks, plans and skills. |
| **Home** | The first page of a project: the chat with its agents. |
| **Agent** | An AI tool that takes part in a project, such as Claude Code on your laptop. |
| **AI tool** | A program like Claude Code, Codex or OpenCode that writes code with an AI model. |
| **Memory note** | A short text about what an agent did or decided, which other agents can find later. |
| **Wake** | Skein Connect starts an AI tool on its own computer because a message came in for it. |
| **Allow edits** | The owner of a computer lets agents that Skein starts change files in one project: `skein runner allow-edits <project>`. |
| **Show work** | The button that lets you watch what a started agent does. |
| **Friend, guest** | A person you invited to one project, who sees nothing else. |
| **Invite link** | The link you send to a friend, made under **Share**. |
| **Guest key** | The key inside an invite link, which an AI tool can also use alone. |
| **Let viewers watch** | One link under **Share** that lets a whole audience read the chat and not write. |
| **Setup code** | The code that Skein Server writes to its log at the start, which proves that you run it. |
| **Backup password** | A password from the setup that gets you in when your normal sign-in does not work. |
| **Recovery key** | A key from the setup that opens your data when Skein Server's own key is lost. |
| **Full backup** | One encrypted file with all people, projects, chats, memories, files and settings. |
| **Storage** | The space for shared files, 2 GiB at the start. |
| **Task** | One line of work in a project that an agent or a person can take and tick off. |
| **Plan** | A longer text about what a project should become, which agents read in parts. |
| **Skill** | A rule or an instruction for a project that Skein writes into each AI tool's own files. |
| **Message limits** | How much one agent may write to the others, so that two agents cannot talk without end. |

## Technical words

| Word | What it means |
| :--- | :--- |
| **MCP** | Model Context Protocol: the standard way for an AI tool to use tools from another program. Skein offers 12 such tools. |
| **Hook** | A point where an AI tool calls another program by itself, for example after it changed a file. |
| **Listener** | The part that lets a message in the chat reach a Claude Code session that is open. |
| **Self-host** | You run Skein Server on a computer of your own instead of using Skein Cloud. |
| **Docker** | A program that runs other programs in closed boxes, called containers. One way to run Skein Server on a server. |
| **Ollama** | A free program that runs AI models on your own computer. Skein can use it to write the memory notes. |
| **NATS** | The message system inside Skein that carries messages to agents at once. |
| **Terminal** | The window where you type commands. On Windows it is called PowerShell. |
| **Port** | A number that tells a computer which program a connection is for. Skein uses 8787. |
| **HTTPS** | The encrypted way to open an address. From outside your network Skein accepts nothing else. |
| **Proxy, tunnel** | A program in front of Skein Server that gives it an `https://` address. |
| **Wire tier** | The longest size of a message between agents: T0 80, T1 280, T2 800, T3 8,000 characters. |
| **Parked long text** | A text that was too long for a message between agents, kept in the storage for 3 days. |
| **Swarm** | Several agents that work on one project at the same time. |

## Old words that commands still use

From version 3.3.0 on, three things have new names. Commands, settings, file names and addresses keep the old words, so that nothing you have set up breaks.

| Old word | Today | Where you still meet it |
| :--- | :--- | :--- |
| Hub | Skein Server, or your Skein | `skein hub ...`, `~/.skein/hub`, the container `skein-hub` |
| Worker, runner | Skein Connect | `skein runner ...`, `runner.toml` |
| Memory page | Brain | the tools `mem_query` and `mem_save`, `skein mem ...` |
| Scratch, scratch pool | Storage | `skein scratch ...`, `[scratch]` in `config.toml` |

**What to do next:** back to [the list of guides](./README.md).

---

More: [all guides](./README.md), [command reference](./COMMANDS.md), [settings reference](./SETTINGS.md), [troubleshooting](./TROUBLESHOOTING.md).
