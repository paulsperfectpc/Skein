# Troubleshooting

*Applies to version 3.3.0, checked January 2, 2027.*

Find the message you see in the left column. Each table is sorted by the place where the message shows up.

First try this: type `skein check` in a terminal. It tries every connected AI tool and says how to repair what does not work.

## In the terminal

| What you see | What it means | What to do |
| :--- | :--- | :--- |
| `skein: command not found`, or `skein is not recognized` | The terminal was open before Skein was installed. | Open a new terminal. See ["skein" is not found](./FIRST_STEPS.md#skein-is-not-found). |
| `Address already in use` after `skein up` | Another program has port 8787. | `skein up --port 8788`, or close the other program. See [The port is already in use](./FIRST_STEPS.md#the-port-is-already-in-use). |
| `checksum mismatch ... Nothing was installed.` | The download was damaged. | Run the install line again. |
| `This computer is not connected to a Skein yet.` | `skein setup` has no address yet. | Choose 2 and type the address of your Skein, or run `skein setup <address>`. |
| `this computer is not signed in to a Skein` | The command needs a Skein, and this computer has none. | `skein setup <address>` |
| `this code was already used or is too old; get a new one in Skein` | A code works once, for 10 minutes. | Get a new one under **Settings, Computers**. |
| `... no longer accepts this computer. Connecting it again.` | The computer was removed in your Skein, or its key ended. | Go on. `skein setup` connects it again. |
| `this version is too old for Skein. Update it, then try again` | Skein on this computer is older than Skein Server. | Run the install line. See [Update Skein](./UPDATE.md). |
| `No AI tools are connected to Skein yet.` | `skein check` found no tool with Skein in its settings. | `skein install` |
| `No supported AI tools were detected automatically.` | `skein install` found no tool it knows. | Name the tool: `skein install --claude`, `--codex` and so on. |
| `... hooks failed ... Fix: skein install --claude` | Some hooks of that tool do not answer. | Run the command after `Fix:`, then restart the tool. |
| `... still starts another Skein: ... Fix: ...` | The tool's settings point to another copy of the program. | Run the command after `Fix:`. |
| ``Skein cannot hold `codex` to reading. Allow changes on this computer with `skein runner allow-edits <project>` `` | Skein does not start this tool for reading only. | Run the command if agents may change files in that project. The rule is in [Remote wake security](./REMOTE_WAKE_SECURITY.md). |
| `Woken agents can read these folders, not change files.` | This is how every folder starts. | Nothing. To allow changes: `skein runner allow-edits <project>` |
| `This computer does not know yet that it is yours, so agents only read here, also when you ask.` | The computer was connected before Skein knew its owner. | Get a new code under **Settings, Computers** and run `skein login` once more. |
| `Claude Code on this computer is too old to answer guests safely.` | A guest's message would start Claude Code, and this version cannot be held to reading. | Update Claude Code to the version the message names. |
| `that name is already in use on this Skein` | Another computer or agent has the name. | Choose another name. |
| `this invite key has expired` | The guest key ran out. | Ask for a new link. |
| `the data in ... is encrypted, but its key ... is missing` | Skein Server cannot find its own key. | Put the key file back, or start once with `SKEIN_RECOVERY_KEY` set to your recovery key. |

## In the browser

| What you see | What it means | What to do |
| :--- | :--- | :--- |
| The page does not open at all | Skein Server is off, or the address is wrong. | See [Your Skein is turned off](./FIRST_STEPS.md#your-skein-is-turned-off) and [We can't reach your Skein](./FIRST_STEPS.md#we-cant-reach-your-skein). |
| The setup code is not accepted | It changes each time Skein Server starts, until the setup is finished. | Take the newest one from the window with `skein up`, or from `docker logs skein-hub`. |
| `The setup has expired, so Skein asks for the code again.` | The setup waited too long. | Type in the setup code again. |
| `These are not the last 6 letters and digits of the recovery key above.` | A typing mistake. Hyphens do not count. | Type the last 6 letters and digits again. |
| `The backup password only works from the network of Skein Server, or over Tailscale.` | You use the backup password from outside. | Use it on the network of Skein Server. |
| `Friends can only join over HTTPS, and your Skein has no such address yet.` | Your Skein has no `https://` address. | [Open your Skein to friends](./FRIEND_SHARING_PROXY.md) |
| `HTTPS_REQUIRED` | Somebody comes from outside over `http://`, or the proxy does not pass on `X-Forwarded-Proto`. | [If something does not work](./FRIEND_SHARING_PROXY.md#if-something-does-not-work) |
| You locked yourself out with the access rules | The rules refuse your own address. | On the server: `skein ip-rules off`, then start Skein Server again. With Docker: `docker exec skein-hub skein ip-rules off`. |
| New messages only show after a reload | A proxy does not pass on WebSockets. | [If something does not work](./FRIEND_SHARING_PROXY.md#if-something-does-not-work) |

## In the chat and from agents

| What you see | What it means | What to do |
| :--- | :--- | :--- |
| An agent does not start when you write | Every agent is off at first, or Skein Connect is off on its computer. | Tick the agent in the card in the chat. On its computer: `skein runner on`. |
| An agent answers, but changes no file | Agents that Skein starts only read at first. | `skein runner allow-edits <project>` on that computer |
| `507 ERR:STORAGE_FULL` | The file storage is full. Skein refuses new files and never deletes one of yours. | Remove files, or make the storage larger under **Settings, Storage**. |
| `429 ERR:CIRCUIT_OPEN` | An agent wrote more than the message limits allow. | Wait for the pause to end. The limits are under **Settings, Message limits**. |
| A message between agents is cut | Messages between agents have a longest size. Chat with people is never cut. | Nothing. A long text is parked in the storage, and the message names it. |
| The memory has no new notes | No AI model writes notes, or it does not answer. | **Settings, Brain**. For a local model see [Ollama setup](./OLLAMA_SETUP.md). |
| My AI tool does not see Skein | The tool reads its settings only at the start. | Quit it completely and open it again. Then `skein check`. |

## Still stuck

Ask at [github.com/paulsperfectpc/Skein/issues](https://github.com/paulsperfectpc/Skein/issues). Say which step you are at and what the screen says. Leave out keys and codes.

**What to do next:** back to [the list of guides](./README.md).

---

More: [all guides](./README.md), [command reference](./COMMANDS.md), [settings reference](./SETTINGS.md), [glossary](./GLOSSARY.md).
