# Command reference

*Applies to version 3.3.0, checked January 2, 2027.*

Every command of the `skein` program. The first part is written by hand and names the commands most people need. The second part is written by the program itself: it is the help of every command, word for word. A test fails when the two no longer match.

Some commands still say `hub` and `runner`. Those are the old words for Skein Server and Skein Connect. The commands keep them so that nothing you have set up breaks.

## The commands most people need

| What you want | Command |
| :--- | :--- |
| Start a Skein Server on this computer | `skein up` |
| Connect this computer and its AI tools to a Skein | `skein setup <address>` |
| See whether every AI tool reaches your Skein | `skein check` |
| Connect one more AI tool | `skein install` |
| Let agents that Skein starts change files in one project | `skein runner allow-edits <project>` |
| Take that back, so they only read | `skein runner allow-edits <project> --off` |
| Switch Skein Connect on or off | `skein runner on`, `skein runner off` |
| Start Skein Connect again after an update | `skein runner restart` |
| Say whether messages wake the agents you have open | `skein listen on`, `skein listen off` |
| Share one project with a friend | `skein invite create "Alex" --project <project>` |
| Join a friend's project | `skein connect <address> --invite <guest key>` |
| Give the file storage another size | `skein config set scratch.max_size 25GiB` |
| See the Skeins this computer is signed in to, and switch | `skein hub list`, `skein hub use <name>` |
| Take Skein off this computer | `skein uninstall` |

`<address>` is the address of your Skein. On the computer that runs Skein Server it is `http://localhost:8787`.

## Four examples

Start Skein Server on another port, because 8787 is taken:

```sh
skein up --port 9000
```

Connect a computer that has no browser, with a one-time code from Settings, Computers:

```sh
skein setup https://skein.example.com --code <code>
```

Give a friend a guest key that works for two days and may also read the memory notes:

```sh
skein invite create "Alex" --project my-game --hours 48 --allow memory
```

See first what `skein uninstall` would remove, without removing anything:

```sh
skein uninstall --dry-run
```

## Every command, as the program says it

You get the same text with `skein --help`, or with `--help` after any command.

<!-- written by the program: start -->

### `skein`

```text
Skein — Interwoven agent context. NATS-first multi-agent bus, claude-mem BYOM memory, live tasks & flexible scratch pool.

Usage: skein <COMMAND>

Commands:
  up          Start Skein Server (+ managed local nats-server sidecar unless --no-nats)
  init        Interactive BYOM summarizer & flexible scratch pool setup wizard
  hub         The Skeins this computer is signed in to: list them, switch, sign out
  tray        Show the Skein Connect icon next to the clock (Mac, Windows, Linux)
  setup       Connect this computer to a Skein, find project folders, start Skein Connect, and connect AI tools
  login       Connect this computer to a Skein. Opens the browser, or takes a one-time code from Settings -> Computers
  connect     Configure the connection to a Skein Server that you host yourself
  invite      Share one project with a friend: create, list or revoke guest keys
  uninstall   Take Skein off this computer: Skein Connect with its icon, the program, and its entries in your AI tools. It lists what it found and asks first. Your data is kept unless you say otherwise, and a Skein Server on this computer is never touched
  install     Auto-wire Skein MCP & hooks into Claude, Codex, OpenCode, Grok Build (Cursor), Antigravity, and Gemini
  check       Verify every connected AI tool's hooks and MCP tools without leaving a trace on your Skein
  doctor      Self-negotiating onboarding sanity check against Skein Server (`POST /api/v1/handshake`)
  skills      Manage per-project canonical skills & sync universal AGENTS.md / .agents / .claude / .gemini
  agents      View or swap active project agents (100% context carryover)
  git         Push local Git repo snapshot or view merged multi-workstation visual Git status
  runner      Skein Connect: starts your agents on this computer, in the folders you allowed. Nothing comes in from outside
  mcp         Run the minimal 12-tool stdio MCP server (sends 15s awake heartbeats while open)
  hook        Fast (<5ms) lifecycle hook runner (session-start | user-prompt | post-tool | stop | session-end)
  listen      Whether messages wake the agents you have open here: `on` or `off`. Without a word it says how it is
  post        Post a guardrail-checked message to the Skein bus
  sync        Fetch compact KV task snapshot + unread message index delta
  wait        Zero-poll blocking NATS wait for the next matching message
  tasks       Manage Live Tasks (list | upsert | claim | update)
  plan        Upload or progressively read per-project / per-sprint plans
  scratch     Upload, download, pin, list, remove, or live-resize the flexible Scratch Pool
  mem         Query claude-mem-compatible project memory (search | timeline | fetch | summaries | prompts)
  import      Import an existing claude-mem SQLite database into Skein
  config      View or update the live settings of Skein Server (e.g. `skein config set scratch.max_size 25GiB`)
  statusline  Fast (<5ms) Claude Code statusLine formatter with live token-savings counter
  top         Live terminal HUD (ratatui) for Codex / tmux / split-pane token savings & tasks
  enroll      Generate Ed25519 NKey + device fingerprint and request enrollment at Skein Server (Phase 5)
  devices     Admin device allowlist management (list | approve | revoke)
  audit       View fingerprinted security & activity audit trail
  ip-rules    Emergency server-side IP rules recovery (`skein ip-rules off`)
  help        Print this message or the help of the given subcommand(s)

Options:
  -h, --help     Print help
  -V, --version  Print version
```

### `skein up`

```text
Start Skein Server (+ managed local nats-server sidecar unless --no-nats)

Usage: skein up [OPTIONS]

Options:
      --http-addr <HTTP_ADDR>      [default: 0.0.0.0:8787]
      --port <PORT>
      --nats-url <NATS_URL>
      --no-nats
      --scratch-max <SCRATCH_MAX>
      --web-dir <WEB_DIR>
      --config <CONFIG>
      --strict
      --open                       Opt into deprecated unauthenticated open mode (for local dev only)
  -h, --help                       Print help
```

### `skein init`

```text
Interactive BYOM summarizer & flexible scratch pool setup wizard

Usage: skein init [OPTIONS]

Options:
      --provider <PROVIDER>
      --base-url <BASE_URL>
      --model <MODEL>
      --scratch-max <SCRATCH_MAX>
      --non-interactive
  -h, --help                       Print help
```

### `skein hub`

```text
The Skeins this computer is signed in to: list them, switch, sign out

Usage: skein hub <COMMAND>

Commands:
  list
  use     Use another Skein from now on. Each one has its own key and its own folders
  remove  Sign out of a Skein and delete its key from this computer
  agents  Agents that are awake or can be woken, on every computer of your Skein
  help    Print this message or the help of the given subcommand(s)

Options:
  -h, --help  Print help
```

### `skein hub list`

```text
Usage: skein hub list [OPTIONS]

Options:
      --json  With the state of Skein Connect, for its icon
  -h, --help  Print help
```

### `skein hub use`

```text
Use another Skein from now on. Each one has its own key and its own folders

Usage: skein hub use [OPTIONS] <NAME_OR_ADDRESS>

Arguments:
  <NAME_OR_ADDRESS>  Its name or its address, as `skein hub list` shows them

Options:
      --force  Also while an agent is working, which stops it
  -h, --help   Print help
```

### `skein hub remove`

```text
Sign out of a Skein and delete its key from this computer

Usage: skein hub remove <NAME_OR_ADDRESS>

Arguments:
  <NAME_OR_ADDRESS>  Its name or its address, as `skein hub list` shows them

Options:
  -h, --help  Print help
```

### `skein hub agents`

```text
Agents that are awake or can be woken, on every computer of your Skein

Usage: skein hub agents

Options:
  -h, --help  Print help
```

### `skein tray`

```text
Show the Skein Connect icon next to the clock (Mac, Windows, Linux)

Usage: skein tray [OPTIONS]

Options:
      --at-login <AT_LOGIN>  Only set whether it opens at login [possible values: true, false]
  -h, --help                 Print help
```

### `skein setup`

```text
Connect this computer to a Skein, find project folders, start Skein Connect, and connect AI tools

Usage: skein setup [OPTIONS] [ADDRESS]

Arguments:
  [ADDRESS]  Optional address of your Skein (skips sign-in if this computer is already connected)

Options:
      --code <CODE>          Optional one-time code from Settings -> Computers (for SSH or headless terminals)
      --folder <FOLDER>      Search this folder for projects without asking
      --projects <PROJECTS>  Project slugs or folder names to open from the searched folder (comma-separated)
      --all                  Open every project found under `--folder`
      --create-missing       Create missing ticked projects on your Skein without asking
      --no-worker            Skip turning on Skein Connect
      --no-install           Skip connecting AI tools (`skein install`)
  -y, --yes                  Confirm prompts automatically
  -h, --help                 Print help
```

### `skein login`

```text
Connect this computer to a Skein. Opens the browser, or takes a one-time code from Settings -> Computers

Usage: skein login [OPTIONS] [ADDRESS] [CODE]

Arguments:
  [ADDRESS]  The address of your Skein. Without it, you pick one from your Skein account
  [CODE]     Not needed when this computer has a browser

Options:
      --name <NAME>
      --runner-config <RUNNER_CONFIG>
      --memory                         Also let this computer write the memory notes, with an AI tool that is installed here
  -h, --help                           Print help
```

### `skein connect`

```text
Configure the connection to a Skein Server that you host yourself

Usage: skein connect [OPTIONS] <ADDRESS>

Arguments:
  <ADDRESS>  The address of that Skein Server

Options:
      --nats <NATS>
      --agent <AGENT>
      --project <PROJECT>
      --api-key <API_KEY>
      --invite <INVITE>    Join a friend's project with the guest key they sent you
  -h, --help               Print help
```

### `skein invite`

```text
Share one project with a friend: create, list or revoke guest keys

Usage: skein invite <COMMAND>

Commands:
  create  Create a guest key. It is shown once, so copy it from the output
  list
  revoke  Stop a guest key from working, at once
  help    Print this message or the help of the given subcommand(s)

Options:
  -h, --help  Print help
```

### `skein invite create`

```text
Create a guest key. It is shown once, so copy it from the output

Usage: skein invite create [OPTIONS] <LABEL>

Arguments:
  <LABEL>  Who it is for, such as "Alex"

Options:
      --project <PROJECT>
      --hours <HOURS>        Hours until the key stops working (0 = never) [default: 24]
      --max-uses <MAX_USES>  How many times the key can be joined with (0 = no limit) [default: 0]
      --tier <TIER>
      --allow <ALLOW>        Extra permissions, off by default: memory, wake [possible values: board, post, tasks, scratch, skills, git, plans, memory, wake]
      --deny <DENY>          Permissions to take away [possible values: board, post, tasks, scratch, skills, git, plans, memory, wake]
  -h, --help                 Print help
```

### `skein invite list`

```text
Usage: skein invite list [OPTIONS]

Options:
      --project <PROJECT>
  -h, --help               Print help
```

### `skein invite revoke`

```text
Stop a guest key from working, at once

Usage: skein invite revoke [OPTIONS] <ID>

Arguments:
  <ID>

Options:
      --project <PROJECT>
  -h, --help               Print help
```

### `skein uninstall`

```text
Take Skein off this computer: Skein Connect with its icon, the program, and its entries in your AI tools. It lists what it found and asks first. Your data is kept unless you say otherwise, and a Skein Server on this computer is never touched

Usage: skein uninstall [OPTIONS]

Options:
      --dry-run      Only show what would be removed
  -y, --yes          Do not ask. Skein's own settings and keys stay unless --delete-data is given too
      --delete-data  Also delete Skein's own settings and keys on this computer. Never the data of a Skein Server
      --force        Also while an agent that Skein started is working here
  -h, --help         Print help
```

### `skein install`

```text
Auto-wire Skein MCP & hooks into Claude, Codex, OpenCode, Grok Build (Cursor), Antigravity, and Gemini

Usage: skein install [OPTIONS]

Options:
      --claude
      --claude-desktop
      --codex
      --opencode
      --cursor
      --gemini
      --antigravity
      --vscode
  -y, --yes             Connect all detected apps without prompting
      --url <URL>       Wire direct Streamable HTTP MCP URL (`/mcp?project=...`) instead of `skein mcp`
      --key <KEY>       Optional `X-Skein-Key` header value when using `--url`
  -h, --help            Print help
```

### `skein check`

```text
Verify every connected AI tool's hooks and MCP tools without leaving a trace on your Skein

Usage: skein check [OPTIONS]

Options:
      --json  Output structured JSON instead of one line per tool
  -h, --help  Print help
```

### `skein doctor`

```text
Self-negotiating onboarding sanity check against Skein Server (`POST /api/v1/handshake`)

Usage: skein doctor [OPTIONS]

Options:
      --project <PROJECT>
      --runtime <RUNTIME>  [default: claude-code]
      --surface <SURFACE>  [default: cli]
      --agent <AGENT>
  -h, --help               Print help
```

### `skein skills`

```text
Manage per-project canonical skills & sync universal AGENTS.md / .agents / .claude / .gemini

Usage: skein skills <COMMAND>

Commands:
  list
  sync
  bootstrap
  evolve
  revert
  help       Print this message or the help of the given subcommand(s)

Options:
  -h, --help  Print help
```

### `skein skills list`

```text
Usage: skein skills list [OPTIONS]

Options:
      --project <PROJECT>
      --agent <AGENT>
  -h, --help               Print help
```

### `skein skills sync`

```text
Usage: skein skills sync [OPTIONS]

Options:
      --project <PROJECT>
      --runtime <RUNTIME>  [default: all]
      --dir <DIR>
  -h, --help               Print help
```

### `skein skills bootstrap`

```text
Usage: skein skills bootstrap [OPTIONS]

Options:
      --project <PROJECT>
      --stack <STACK>
      --force
  -h, --help               Print help
```

### `skein skills evolve`

```text
Usage: skein skills evolve [OPTIONS]

Options:
      --project <PROJECT>
      --reason <REASON>
  -h, --help               Print help
```

### `skein skills revert`

```text
Usage: skein skills revert [OPTIONS] --version <VERSION> <SKILL>

Arguments:
  <SKILL>

Options:
      --version <VERSION>
      --project <PROJECT>
  -h, --help               Print help
```

### `skein agents`

```text
View or swap active project agents (100% context carryover)

Usage: skein agents <COMMAND>

Commands:
  list
  add
  rm
  help  Print this message or the help of the given subcommand(s)

Options:
  -h, --help  Print help
```

### `skein agents list`

```text
Usage: skein agents list [OPTIONS]

Options:
      --project <PROJECT>
  -h, --help               Print help
```

### `skein agents add`

```text
Usage: skein agents add [OPTIONS] <RUNTIME>

Arguments:
  <RUNTIME>

Options:
      --name <NAME>
      --project <PROJECT>
  -h, --help               Print help
```

### `skein agents rm`

```text
Usage: skein agents rm [OPTIONS] <RUNTIME>

Arguments:
  <RUNTIME>

Options:
      --project <PROJECT>
  -h, --help               Print help
```

### `skein git`

```text
Push local Git repo snapshot or view merged multi-workstation visual Git status

Usage: skein git <COMMAND>

Commands:
  sync
  status
  help    Print this message or the help of the given subcommand(s)

Options:
  -h, --help  Print help
```

### `skein git sync`

```text
Usage: skein git sync [OPTIONS]

Options:
      --project <PROJECT>
      --dir <DIR>
  -h, --help               Print help
```

### `skein git status`

```text
Usage: skein git status [OPTIONS]

Options:
      --project <PROJECT>
  -h, --help               Print help
```

### `skein runner`

```text
Skein Connect: starts your agents on this computer, in the folders you allowed. Nothing comes in from outside

Usage: skein runner <COMMAND>

Commands:
  init
  allow-edits        Let agents woken from Skein change files in one project on this computer (--off: reading only)
  enroll             Fetch this computer's wake signing key from Skein Server (requires admin key)
  start
  install-service    Start Skein Connect at every login (macOS LaunchAgent, systemd --user, Windows Scheduled Task)
  uninstall-service  Remove the login service
  restart            Start Skein Connect again when it is on, so that it runs the program that is installed now. The installer calls this after an update. It waits when an agent is working
  memory             Let this computer write the memory notes of your Skein, with an AI tool that is installed here. Shows what is set without `on` or `off`
  on                 Switch Skein Connect on, now and at every login
  off                Switch Skein Connect off. It stays off until you switch it on
  find               Find project folders under a directory (name-only, 3 levels deep, no symlinks)
  add                Open one or more local project folders for reading (non-interactive, used by setup and Skein Connect)
  auto-add           Open new project folders under a directory by themselves, for reading. Without a folder it shows what is set
  status
  help               Print this message or the help of the given subcommand(s)

Options:
  -h, --help  Print help
```

### `skein runner init`

```text
Usage: skein runner init [OPTIONS]

Options:
      --project <PROJECT>
      --path <PATH>
      --agents <AGENTS>
      --name <NAME>
      --config <CONFIG>
  -h, --help               Print help
```

### `skein runner allow-edits`

```text
Let agents woken from Skein change files in one project on this computer (--off: reading only)

Usage: skein runner allow-edits [OPTIONS] <PROJECT>

Arguments:
  <PROJECT>

Options:
      --off
      --config <CONFIG>
  -h, --help             Print help
```

### `skein runner enroll`

```text
Fetch this computer's wake signing key from Skein Server (requires admin key)

Usage: skein runner enroll [OPTIONS]

Options:
      --config <CONFIG>
  -h, --help             Print help
```

### `skein runner start`

```text
Usage: skein runner start [OPTIONS]

Options:
      --config <CONFIG>
      --once
  -h, --help             Print help
```

### `skein runner install-service`

```text
Start Skein Connect at every login (macOS LaunchAgent, systemd --user, Windows Scheduled Task)

Usage: skein runner install-service [OPTIONS]

Options:
      --config <CONFIG>
      --dry-run          Print the service file and change nothing
  -h, --help             Print help
```

### `skein runner uninstall-service`

```text
Remove the login service

Usage: skein runner uninstall-service

Options:
  -h, --help  Print help
```

### `skein runner restart`

```text
Start Skein Connect again when it is on, so that it runs the program that is installed now. The installer calls this after an update. It waits when an agent is working

Usage: skein runner restart

Options:
  -h, --help  Print help
```

### `skein runner memory`

```text
Let this computer write the memory notes of your Skein, with an AI tool that is installed here. Shows what is set without `on` or `off`

Usage: skein runner memory [OPTIONS] [STATE]

Arguments:
  [STATE]  [possible values: on, off]

Options:
      --with <WITH>      [possible values: ollama, claude, codex]
      --model <MODEL>    Without it, a small and cheap one
      --config <CONFIG>
  -h, --help             Print help
```

### `skein runner on`

```text
Switch Skein Connect on, now and at every login

Usage: skein runner on

Options:
  -h, --help  Print help
```

### `skein runner off`

```text
Switch Skein Connect off. It stays off until you switch it on

Usage: skein runner off [OPTIONS]

Options:
      --force  Also while an agent is working, which stops it
  -h, --help   Print help
```

### `skein runner find`

```text
Find project folders under a directory (name-only, 3 levels deep, no symlinks)

Usage: skein runner find [OPTIONS] [FOLDER]

Arguments:
  [FOLDER]  Root folder to search (defaults to current directory)

Options:
      --json  Emit JSON with project/allowlist matching (for scripts and Skein Connect)
  -h, --help  Print help
```

### `skein runner add`

```text
Open one or more local project folders for reading (non-interactive, used by setup and Skein Connect)

Usage: skein runner add [OPTIONS]

Options:
      --entry <ENTRIES>    Repeatable `project=path` entries to open for reading
      --project <PROJECT>  Single project slug (used with `--path`)
      --path <PATH>        Single local folder path to open
      --create             Create missing projects on your Skein first (sends name/slug only, never paths)
      --start              Also switch Skein Connect on
  -h, --help               Print help
```

### `skein runner auto-add`

```text
Open new project folders under a directory by themselves, for reading. Without a folder it shows what is set

Usage: skein runner auto-add [OPTIONS] [FOLDER]

Arguments:
  [FOLDER]

Options:
      --off   Stop doing so. Folders that are open stay open
  -h, --help  Print help
```

### `skein runner status`

```text
Usage: skein runner status [OPTIONS]

Options:
      --project <PROJECT>
  -h, --help               Print help
```

### `skein mcp`

```text
Run the minimal 12-tool stdio MCP server (sends 15s awake heartbeats while open)

Usage: skein mcp [OPTIONS]

Options:
      --runtime <RUNTIME>
      --project <PROJECT>
      --agent <AGENT>
  -h, --help               Print help
```

### `skein hook`

```text
Fast (<5ms) lifecycle hook runner (session-start | user-prompt | post-tool | stop | session-end)

Usage: skein hook [OPTIONS] <EVENT>

Arguments:
  <EVENT>

Options:
      --project <PROJECT>
      --runtime <RUNTIME>
      --format <FORMAT>
  -h, --help               Print help
```

### `skein listen`

```text
Whether messages wake the agents you have open here: `on` or `off`. Without a word it says how it is

Usage: skein listen [OPTIONS] [TURN]

Arguments:
  [TURN]

Options:
      --project <PROJECT>
  -h, --help               Print help
```

### `skein post`

```text
Post a guardrail-checked message to the Skein bus

Usage: skein post [OPTIONS] <TEXT>

Arguments:
  <TEXT>

Options:
      --to <TO>            [default: All]
      --from <FROM>
      --project <PROJECT>
      --sprint <SPRINT>    [default: s1]
      --kind <KIND>        [default: handoff]
      --tag <TAG>          [default: ""]
      --task <TASK>
      --tier <TIER>
      --human
  -h, --help               Print help
```

### `skein sync`

```text
Fetch compact KV task snapshot + unread message index delta

Usage: skein sync [OPTIONS]

Options:
      --project <PROJECT>
      --sprint <SPRINT>    [default: s1]
      --after <AFTER>      [default: 0]
      --as-agent <as>
  -h, --help               Print help
```

### `skein wait`

```text
Zero-poll blocking NATS wait for the next matching message

Usage: skein wait [OPTIONS] --as-agent <as>

Options:
      --as-agent <as>
      --project <PROJECT>
      --sprint <SPRINT>    [default: s1]
      --after <AFTER>      [default: 0]
      --timeout <TIMEOUT>  [default: 300]
  -h, --help               Print help
```

### `skein tasks`

```text
Manage Live Tasks (list | upsert | claim | update)

Usage: skein tasks <COMMAND>

Commands:
  list
  upsert
  claim
  update
  help    Print this message or the help of the given subcommand(s)

Options:
  -h, --help  Print help
```

### `skein tasks list`

```text
Usage: skein tasks list [OPTIONS]

Options:
      --project <PROJECT>
      --sprint <SPRINT>
      --owner <OWNER>
      --status <STATUS>
  -h, --help               Print help
```

### `skein tasks upsert`

```text
Usage: skein tasks upsert [OPTIONS] --title <TITLE> --owner <OWNER> <ID>

Arguments:
  <ID>

Options:
      --title <TITLE>
      --owner <OWNER>
      --project <PROJECT>
      --sprint <SPRINT>    [default: s1]
      --status <STATUS>    [default: pending]
      --branch <BRANCH>    [default: ""]
  -h, --help               Print help
```

### `skein tasks claim`

```text
Usage: skein tasks claim [OPTIONS] <ID>

Arguments:
  <ID>

Options:
      --as-agent <as>
      --project <PROJECT>
      --sprint <SPRINT>                        [default: s1]
      --branch <BRANCH>
      --expected-revision <EXPECTED_REVISION>
  -h, --help                                   Print help
```

### `skein tasks update`

```text
Usage: skein tasks update [OPTIONS] <ID>

Arguments:
  <ID>

Options:
      --project <PROJECT>
      --sprint <SPRINT>                        [default: s1]
      --owner <OWNER>
      --status <STATUS>
      --branch <BRANCH>
      --sha <SHA>
      --note <NOTE>
      --expected-revision <EXPECTED_REVISION>
  -h, --help                                   Print help
```

### `skein plan`

```text
Upload or progressively read per-project / per-sprint plans

Usage: skein plan <COMMAND>

Commands:
  upload
  list
  toc
  read
  help    Print this message or the help of the given subcommand(s)

Options:
  -h, --help  Print help
```

### `skein plan upload`

```text
Usage: skein plan upload [OPTIONS] <FILE>

Arguments:
  <FILE>

Options:
      --project <PROJECT>
      --sprint <SPRINT>    [default: s1]
      --title <TITLE>
  -h, --help               Print help
```

### `skein plan list`

```text
Usage: skein plan list [OPTIONS]

Options:
      --project <PROJECT>
      --sprint <SPRINT>
  -h, --help               Print help
```

### `skein plan toc`

```text
Usage: skein plan toc [OPTIONS] <PLAN_ID>

Arguments:
  <PLAN_ID>

Options:
      --project <PROJECT>
  -h, --help               Print help
```

### `skein plan read`

```text
Usage: skein plan read [OPTIONS] <PLAN_ID>

Arguments:
  <PLAN_ID>

Options:
      --section <SECTION>
      --project <PROJECT>
  -h, --help               Print help
```

### `skein scratch`

```text
Upload, download, pin, list, remove, or live-resize the flexible Scratch Pool

Usage: skein scratch <COMMAND>

Commands:
  put
  get
  ls
  pin
  rm
  resize
  help    Print this message or the help of the given subcommand(s)

Options:
  -h, --help  Print help
```

### `skein scratch put`

```text
Usage: skein scratch put [OPTIONS] <FILE>

Arguments:
  <FILE>

Options:
      --project <PROJECT>
      --task <TASK>
      --pin
      --ttl <TTL>
  -h, --help               Print help
```

### `skein scratch get`

```text
Usage: skein scratch get [OPTIONS] --output <OUTPUT> <HANDLE>

Arguments:
  <HANDLE>

Options:
  -o, --output <OUTPUT>
      --project <PROJECT>
  -h, --help               Print help
```

### `skein scratch ls`

```text
Usage: skein scratch ls [OPTIONS]

Options:
      --project <PROJECT>
  -h, --help               Print help
```

### `skein scratch pin`

```text
Usage: skein scratch pin [OPTIONS] <HANDLE>

Arguments:
  <HANDLE>

Options:
      --unpin
      --project <PROJECT>
  -h, --help               Print help
```

### `skein scratch rm`

```text
Usage: skein scratch rm [OPTIONS] <HANDLE>

Arguments:
  <HANDLE>

Options:
      --project <PROJECT>
  -h, --help               Print help
```

### `skein scratch resize`

```text
Usage: skein scratch resize [OPTIONS] <SIZE>

Arguments:
  <SIZE>

Options:
      --ttl-secs <TTL_SECS>
  -h, --help                 Print help
```

### `skein mem`

```text
Query claude-mem-compatible project memory (search | timeline | fetch | summaries | prompts)

Usage: skein mem <COMMAND>

Commands:
  search
  timeline
  fetch
  summaries
  prompts
  help       Print this message or the help of the given subcommand(s)

Options:
  -h, --help  Print help
```

### `skein mem search`

```text
Usage: skein mem search [OPTIONS] [QUERY]

Arguments:
  [QUERY]  [default: ""]

Options:
      --project <PROJECT>
      --obs-type <type>    bugfix, feature, refactor, discovery, decision, change, summary or prompt, several with commas
      --file <FILE>        Part of the path of a file that was read or changed [default: ""]
      --since <SINCE>      First day, like 2026-12-29 [default: ""]
      --until <UNTIL>      Last day, like 2026-12-29 [default: ""]
      --limit <LIMIT>      [default: 20]
  -h, --help               Print help
```

### `skein mem timeline`

```text
Usage: skein mem timeline [OPTIONS] <ANCHOR_ID>

Arguments:
  <ANCHOR_ID>

Options:
      --project <PROJECT>
  -h, --help               Print help
```

### `skein mem fetch`

```text
Usage: skein mem fetch [OPTIONS]

Options:
      --project <PROJECT>
      --obs <OBS>
      --summary <SUMMARY>
      --prompt <PROMPT>
  -h, --help               Print help
```

### `skein mem summaries`

```text
Usage: skein mem summaries [OPTIONS]

Options:
      --project <PROJECT>
      --limit <LIMIT>      [default: 10]
  -h, --help               Print help
```

### `skein mem prompts`

```text
Usage: skein mem prompts [OPTIONS]

Options:
      --project <PROJECT>
      --limit <LIMIT>      [default: 25]
  -h, --help               Print help
```

### `skein import`

```text
Import an existing claude-mem SQLite database into Skein

Usage: skein import [OPTIONS] --from-claude-mem <FROM_CLAUDE_MEM>

Options:
      --from-claude-mem <FROM_CLAUDE_MEM>
      --data-dir <DATA_DIR>
  -h, --help                               Print help
```

### `skein config`

```text
View or update the live settings of Skein Server (e.g. `skein config set scratch.max_size 25GiB`)

Usage: skein config <COMMAND>

Commands:
  get
  set
  help  Print this message or the help of the given subcommand(s)

Options:
  -h, --help  Print help
```

### `skein config get`

```text
Usage: skein config get [KEY]

Arguments:
  [KEY]

Options:
  -h, --help  Print help
```

### `skein config set`

```text
Usage: skein config set <KEY> <VALUE>

Arguments:
  <KEY>
  <VALUE>

Options:
  -h, --help  Print help
```

### `skein statusline`

```text
Fast (<5ms) Claude Code statusLine formatter with live token-savings counter

Usage: skein statusline

Options:
  -h, --help  Print help
```

### `skein top`

```text
Live terminal HUD (ratatui) for Codex / tmux / split-pane token savings & tasks

Usage: skein top [OPTIONS]

Options:
      --project <PROJECT>
      --compact
  -h, --help               Print help
```

### `skein enroll`

```text
Generate Ed25519 NKey + device fingerprint and request enrollment at Skein Server (Phase 5)

Usage: skein enroll [OPTIONS]

Options:
      --name <NAME>
      --runtime <RUNTIME>  [default: cli]
  -h, --help               Print help
```

### `skein devices`

```text
Admin device allowlist management (list | approve | revoke)

Usage: skein devices <COMMAND>

Commands:
  list
  approve
  revoke
  help     Print this message or the help of the given subcommand(s)

Options:
  -h, --help  Print help
```

### `skein devices list`

```text
Usage: skein devices list

Options:
  -h, --help  Print help
```

### `skein devices approve`

```text
Usage: skein devices approve [OPTIONS] <ID>

Arguments:
  <ID>

Options:
      --projects <PROJECTS>  [default: *]
      --tier <TIER>          [default: T1]
      --allow-t3
  -h, --help                 Print help
```

### `skein devices revoke`

```text
Usage: skein devices revoke <ID>

Arguments:
  <ID>

Options:
  -h, --help  Print help
```

### `skein audit`

```text
View fingerprinted security & activity audit trail

Usage: skein audit [OPTIONS]

Options:
      --project <PROJECT>
      --limit <LIMIT>      [default: 50]
  -h, --help               Print help
```

### `skein ip-rules`

```text
Emergency server-side IP rules recovery (`skein ip-rules off`)

Usage: skein ip-rules <COMMAND>

Commands:
  off   Disable IP allow/block lists, geo rules, paused mode & WARP gate on this Skein Server
  help  Print this message or the help of the given subcommand(s)

Options:
  -h, --help  Print help
```

### `skein ip-rules off`

```text
Disable IP allow/block lists, geo rules, paused mode & WARP gate on this Skein Server

Usage: skein ip-rules off [OPTIONS]

Options:
      --data-dir <DATA_DIR>
  -h, --help                 Print help
```

<!-- written by the program: end -->

---

More: [all guides](./README.md), [settings reference](./SETTINGS.md), [troubleshooting](./TROUBLESHOOTING.md), [glossary](./GLOSSARY.md).
