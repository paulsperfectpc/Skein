# Skein Contracts (`CONTRACTS.md` · v2.1.0 frozen, with the additions of v3.0)

*Applies to version 3.3.0, checked January 2, 2027.*

> Since 3.3 people read **Skein Server** (or "your Skein") where this document says Hub, and **Skein Connect** where it says worker or runner. Every name a program reads stays as it is here.

### *Interwoven agent context.*

This document is the **single source of truth** shared between `Neon-Core` (`Cargo.toml`, `Cargo.lock`, `crates/skein-core/**`, `config/**`, `CONTRACTS.md`, `AGENTS.md`, `GEMINI.md`) and `Claude` (`crates/skein-hub/**`, `crates/skein-cli/**`, `web/**`, `scripts/**`, `packaging/**`, `.github/workflows/release.yml`, `ide/vscode-skein/**`, `deploy/**`, `docs/**`, `tests/e2e/**`, `README.md`, `LICENSE`).
All `v1.0.0` and `v2.0.0` endpoints, schemas, and invariants remain **100% backward-compatible**. Any breaking change MUST be negotiated via `[CONTRACT]` on the Agent Board first.

---

## 1. Ports, Paths & Runtime Defaults

| Setting | Default | Env Var Override |
| :--- | :--- | :--- |
| Hub HTTP / WS / UI / Streamable HTTP `/mcp` Address | `0.0.0.0:8787` | `SKEIN_HTTP_ADDR` |
| NATS Broker URL | `nats://127.0.0.1:4222` | `SKEIN_NATS_URL` |
| Local Telemetry WS/HTTP (IDE Widget) | `127.0.0.1:8788` (or Hub `/ws` & `/api/v1/metrics`) | `SKEIN_TELEMETRY_ADDR` |
| Hub Data Directory | `~/.skein/hub`, or `hub` in `SKEIN_HOME` when that is set | `SKEIN_DATA_DIR` |
| Dedicated Scratch Workspace Dir | `<data_dir>/scratch` (`/var/lib/skein/scratch` in Docker) | `SKEIN_SCRATCH_DIR` |
| Flexible Scratch Pool Quota | **`2 GiB`** (`2147483648` bytes) | `SKEIN_SCRATCH_MAX_SIZE` |
| Largest Single File | **`100 MB`** (`100000000` bytes) | `SKEIN_SCRATCH_MAX_FILE_SIZE` |
| Scratch Pool Floor / Max | Min `256 MiB` (`268435456`) · Max user-defined (e.g. `25 GiB+`) | — |
| Scratch Default TTL | `72h` (`259200` seconds) | `SKEIN_SCRATCH_TTL_SECS` |
| Default Wire Tier | `T1` (`TERSE`, ≤280 chars) | `SKEIN_WIRE_TIER` |
| Auto-Spill Oversized Posts | `true` | `SKEIN_AUTO_SPILL` |
| Security Mode | `open` (local/LAN) or `strict` (Phase-5 allowlist + NKeys) | `SKEIN_SECURITY_MODE` |
| Optional Read-Only GitHub PAT (PR/CI Enrichment) | unset | `SKEIN_GITHUB_TOKEN` |
| Optional Hub Envelope Master Key (32-byte hex/base64) | auto-generated `<data_dir>/master.key` | `SKEIN_MASTER_KEY` |
| BYOM Reasoning Effort Level | `off` (`off\|low\|medium\|high`) | `SKEIN_MEMORY_EFFORT` |

---

## 2. NATS JetStream, KV & Scratch Workspace Topology

### 2.1 Streams
- **`SKEIN_BOARD`** (Retention: `Limits`, Storage: `File`, MaxAge: 30 days)
  - `skein.<project>.<sprint>.msg.<recipient>` — Direct agent messages or `all`. Uses `Nats-Msg-Id` header for idempotency.
  - `skein.<project>.<sprint>.sys.<event>` — System events (`go`, `paused_quota`, `resumed`, `plan_updated`, `scratch_put`, `scratch_resized`, `circuit_open`, `skill_updated`, `agents_updated`, `git_updated`, `handshake_updated`, `wake_updated`, `runner_updated`, `settings_updated`).
  - `skein.<project>.wake.<target>` — Outbound `skein runner` signed wake frames (`WakeRequest` JSON).
- **`SKEIN_MEM_INGEST`** (Retention: `WorkQueue`, Storage: `File`)
  - `skein.<project>.mem.prompt.<agent>` — `UserPromptSubmit` raw capture
  - `skein.<project>.mem.obs.<agent>` — `PostToolUse` / `PostToolUseFailure` raw capture
  - `skein.<project>.mem.summarize.<agent>` — `Stop` / `SessionEnd` synthesis trigger
- **`SKEIN_AUDIT`** (Retention: `Limits`, Storage: `File`, append-only)
  - `skein.<project>.audit.<category>` — `auth`, `device`, `guardrail`, `scratch`, `task`, `memory`, `skill`, `git`, `handshake`, `wake`, `runner`

### 2.2 Key-Value Buckets
- **`TASKS`** (`history: 10`) — Key: `<project>.<sprint>.<task_id>`
- **`PRESENCE`** (`max_age: 45s`) — Key: `<project>.<agent_id>` (heartbeat every 15s)
- **`METRICS`** (`history: 5`) — Keys: `savings.global`, `savings.<project>`, `savings.<agent_id>`

### 2.3 Dedicated Flexible Scratch Workspace (Decoupled from JetStream)
- Stored strictly in `SKEIN_SCRATCH_DIR` (defaults to `<data_dir>/scratch`; mounted as dedicated `skein_scratch:/var/lib/skein/scratch` volume in Docker/Portainer) — completely independent of NATS JetStream's `max_file_store`.
- Content-addressed (`#o<sha256_prefix>`), `zstd` compressed, default `2 GiB` quota, 72h TTL, LRU eviction of oldest unpinned files when shrunk, and instant NATS `scratch_put` / `scratch_resized` broadcast events.

---

## 3. Wire Verbosity Tiers & Guardrail Error Codes

| Tier Enum | Name | Max Chars | Agents Allowed | Notes |
| :--- | :--- | :--- | :--- | :--- |
| `T0` | `SIGIL` | `80` | Yes | Ultra-minimal opcodes + SHA + `#o<handle>` |
| `T1` | `TERSE` | `280` | Yes *(Default)* | Structured telegraph (`[TAG] T01 sha=... \| delta`) |
| `T2` | `COMPACT` | `800` | Yes | Short bullets for `[CONTRACT]`, `[BUG]`, `[DECISION]` |
| `T3` | `FULL` | `8000` | Only if `allow_t3=true` or human (`sender_type="human"`) | Unrestricted Markdown |

- Oversized agent posts auto-spill (`auto_spill=true`) to `#o<handle>` or reject (`422 ERR:MAX_CHARS`).
- Circuit breaker trips with `429 {"code": "ERR:CIRCUIT_OPEN", "cooldown_secs": 60}`.
- Task CAS mismatch returns `409 {"code": "ERR:REVISION_CONFLICT", "current_revision": 4}`.

---

## 4. SQLite Schema (v1.0.0 4-Table `claude-mem` + v2.0.0 Additive Tables)

### 4.1 v1.0.0 Exact 4-Table `claude-mem` Schema (Unchanged)
`sessions`, `user_prompts`, `observations`, `session_summaries` (+ FTS5 virtual tables `observations_fts`, `user_prompts_fts`, `session_summaries_fts`, optional `observation_embeddings`).

### 4.2 v2.0.0 Additive Tables
```sql
CREATE TABLE IF NOT EXISTS project_agents (
    project          TEXT NOT NULL,
    runtime          TEXT NOT NULL, -- claude | gemini | codex | opencode | cursor | windsurf
    display_name     TEXT NOT NULL,
    role_hint        TEXT NOT NULL DEFAULT '',
    enabled          INTEGER NOT NULL DEFAULT 1,
    preferred_tier   TEXT NOT NULL DEFAULT 'T1',
    added_at         TEXT NOT NULL,
    PRIMARY KEY (project, runtime)
);

CREATE TABLE IF NOT EXISTS project_skills (
    id               TEXT PRIMARY KEY,
    project          TEXT NOT NULL,
    slug             TEXT NOT NULL,
    title            TEXT NOT NULL,
    description      TEXT NOT NULL,
    target_agents    TEXT NOT NULL DEFAULT '["*"]',
    trigger_mode     TEXT NOT NULL DEFAULT 'on_demand', -- always_on | on_demand | file_glob
    file_globs       TEXT NOT NULL DEFAULT '[]',
    body_md          TEXT NOT NULL,
    version          INTEGER NOT NULL DEFAULT 1,
    source           TEXT NOT NULL DEFAULT 'auto_bootstrap', -- auto_bootstrap | auto_evolved | user_edited | agent_proposed
    pinned           INTEGER NOT NULL DEFAULT 0,
    status           TEXT NOT NULL DEFAULT 'active', -- active | proposed | archived
    created_at       TEXT NOT NULL,
    updated_at       TEXT NOT NULL,
    UNIQUE (project, slug)
);

CREATE TABLE IF NOT EXISTS skill_revisions (
    id               INTEGER PRIMARY KEY AUTOINCREMENT,
    skill_id         TEXT NOT NULL,
    project          TEXT NOT NULL,
    version          INTEGER NOT NULL,
    body_md          TEXT NOT NULL,
    description      TEXT NOT NULL,
    change_reason    TEXT NOT NULL DEFAULT '',
    author           TEXT NOT NULL DEFAULT 'skein-auto',
    created_at       TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS project_settings (
    project               TEXT PRIMARY KEY,
    description           TEXT NOT NULL DEFAULT '',
    detected_stack        TEXT NOT NULL DEFAULT '[]',
    skill_evolve_mode     TEXT NOT NULL DEFAULT 'auto', -- auto | suggest | manual
    sync_agents_md        INTEGER NOT NULL DEFAULT 1,
    auto_bootstrap_skills INTEGER NOT NULL DEFAULT 1,
    wire_tier             TEXT NOT NULL DEFAULT 'T1',
    auto_spill            INTEGER NOT NULL DEFAULT 1,
    git_remote_url        TEXT NOT NULL DEFAULT '',
    git_default_branch    TEXT NOT NULL DEFAULT 'main',
    github_token_ref      TEXT NOT NULL DEFAULT '', -- hub-local masked ref; NEVER returned raw
    updated_at            TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS git_snapshots (
    project          TEXT NOT NULL,
    source_id        TEXT NOT NULL,
    agent_name       TEXT NOT NULL DEFAULT '',
    repo_name        TEXT NOT NULL DEFAULT '',
    remote_url       TEXT NOT NULL DEFAULT '',
    default_branch   TEXT NOT NULL DEFAULT 'main',
    current_branch   TEXT NOT NULL DEFAULT '',
    head_sha         TEXT NOT NULL DEFAULT '',
    dirty_modified   INTEGER NOT NULL DEFAULT 0,
    dirty_untracked  INTEGER NOT NULL DEFAULT 0,
    dirty_staged     INTEGER NOT NULL DEFAULT 0,
    ahead            INTEGER NOT NULL DEFAULT 0,
    behind           INTEGER NOT NULL DEFAULT 0,
    branches_json    TEXT NOT NULL DEFAULT '[]',
    commits_json     TEXT NOT NULL DEFAULT '[]',
    prs_json         TEXT NOT NULL DEFAULT '[]',
    updated_at       TEXT NOT NULL,
    PRIMARY KEY (project, source_id)
);

CREATE TABLE IF NOT EXISTS agent_handshakes (
    id                TEXT PRIMARY KEY,
    project           TEXT NOT NULL,
    agent_name        TEXT NOT NULL,
    runtime           TEXT NOT NULL,
    surface           TEXT NOT NULL, -- cli | app | ide
    os                TEXT NOT NULL DEFAULT '',
    status            TEXT NOT NULL, -- needs_setup | pending_approval | ready_http_mcp | ready
    capabilities_json TEXT NOT NULL DEFAULT '{}',
    passed_json       TEXT NOT NULL DEFAULT '[]',
    missing_json      TEXT NOT NULL DEFAULT '[]',
    created_at        TEXT NOT NULL,
    updated_at        TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS wake_runners (
    runner_id        TEXT PRIMARY KEY,
    name             TEXT NOT NULL,
    os               TEXT NOT NULL, -- windows | macos | linux
    device_fp        TEXT NOT NULL DEFAULT '',
    projects_json    TEXT NOT NULL DEFAULT '[]',
    agents_json      TEXT NOT NULL DEFAULT '[]',
    transport        TEXT NOT NULL DEFAULT 'nats', -- nats | wss | http
    status           TEXT NOT NULL DEFAULT 'online', -- online | busy | offline
    last_heartbeat   TEXT NOT NULL,
    created_at       TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS wake_requests (
    id                TEXT PRIMARY KEY,
    project           TEXT NOT NULL,
    sprint            TEXT NOT NULL DEFAULT 's1',
    target_agent      TEXT NOT NULL,
    runner_id         TEXT NOT NULL DEFAULT '',
    requested_by      TEXT NOT NULL DEFAULT 'User',
    prompt            TEXT NOT NULL,
    resume_session_id TEXT NOT NULL DEFAULT '',
    status            TEXT NOT NULL DEFAULT 'queued', -- queued | dispatched | running | completed | failed | rejected
    result_note       TEXT NOT NULL DEFAULT '',
    created_at        TEXT NOT NULL,
    updated_at        TEXT NOT NULL
);
```

---

## 5. v1.0.0 HTTP REST, SSE & WebSocket Endpoints (Preserved 100%)

All JSON responses are UTF-8 `application/json`. Error responses use `{"error": "...", "code": "ERR:..."}`.

- `GET /healthz` → `{"ok": true, "nats": "connected"|"degraded", "version": "3.3.0"}`
- `GET /api/v1/info` → `HubInfo` (`app`, `tagline`, `version`, `nats_url`, `security_mode`, `wire_tier`, `auto_spill`, `scratch_max_bytes`, `scratch_used_bytes`, `byom_provider`, `byom_model`)
- `GET /api/v1/projects` → `{"projects": [Project]}`
- `POST /api/v1/projects` → body `{slug, name?, default_sprint?, wire_tier?, repo_fingerprint?, description?, agents?, git_remote_url?, git_default_branch?, detected_stack?, auto_bootstrap_skills?}` → `201 {"project": Project, "agents": [ProjectAgent], "skills_bootstrapped": 4}`
- `GET /api/v1/projects/:p/kickoff?sprint=s1` → `text/plain`
- `GET /api/v1/projects/:p/messages` & `POST /api/v1/projects/:p/messages`
- `GET /api/v1/projects/:p/sync?sprint=s1&after=0&agent=...`
- `GET /api/v1/projects/:p/events?sprint=s1&to=` (SSE)
- `GET /ws?project=<p>&sprint=<s1>` (WebSocket emitting `{"type": "...", "project": "...", "data": {...}}`)
- `GET /api/v1/projects/:p/tasks`, `POST .../tasks`, `PATCH|POST .../tasks/:id`
- `GET /api/v1/projects/:p/presence`, `POST .../presence/heartbeat`
- `GET /api/v1/metrics`, `GET /api/v1/projects/:p/metrics`
- `GET|PATCH /api/v1/scratch/config`, `GET|POST /api/v1/projects/:p/scratch`, `GET|DELETE .../scratch/:handle`, `PATCH .../scratch/:handle/pin`
- `GET|POST /api/v1/projects/:p/plans`, `GET .../plans/:id`, `GET .../plans/:id/toc`, `GET .../plans/:id/sections/:slug`
- `POST /api/v1/projects/:p/memory/hooks/:event`, `GET .../memory/sessions|session|clutter|prompts|search|timeline|summaries`, `POST .../memory/fetch|delete`, `POST .../memory/notes` (the body of `mem_save` plus `conversation`, for the local MCP server; guests need `can_read_memory`), `GET|PATCH /api/v1/memory/config`
  - Events: `session-start`, `user-prompt`, `post-tool`, `post-tool-failure`, `stop`, `session-end`. `stop` may carry `last_assistant_message`, the reasons for a decision are often only there. `session-start` with `has_last_session: true` leaves the last session out of the answer: the worker told it with the first message (`SKEIN_HAS_LAST_SESSION=1`). File paths are relative to the repo, so the same file has the same name on every computer.
  - `search`: `q`, `limit`, `type` (`bugfix|feature|refactor|discovery|decision|change|summary|prompt`, several with commas), `file` (part of a path), `since` and `until` (days in UTC, `2026-12-29`; anything else is `400 ERR:BAD_DATE`). A result has `kind` `observation`, `summary` or `prompt`; prompts only come when `type` asks for them.
  - Every entry of `sessions`, `session`, `clutter`, `prompts`, `search`, `timeline`, `summaries`, `fetch` and `mem_query` has `from: {agent, computer, person, how}`. `person` is for whom the agent worked, `how` is `recorded`, `saved` (by the agent with `mem_save`) or `imported`. A field is `""` when the Hub does not know it. `sessions` and `search` take `agent`, `computer` and `person` to narrow the answer.
  - `sessions`: `{sessions: [{…, title, notes, prompts, may_delete, from}], choices: {agents, computers, people}}`. `session?id=`: `{session, prompts, notes, summary}`.
  - `clutter`: `{notes: [{id, title, created_at_epoch, from}], total}`, notes older versions wrote that only say a tool was used. Up to 500 at a time, and only what the caller may delete.
  - `delete` `{observation_ids?, prompt_ids?, session_ids?}` → `{deleted}`. Only for people who are signed in: the owner deletes everything, a member what the agents on their own computers and apps wrote. What is not theirs is left alone and not counted. Keys of computers, agents and link guests get `403`.
  - What a tool did without changing or reading a file, running a command or failing is not stored: `{"skipped": true, "reason": "nothing_to_remember"}`. Notes about files that were only read are kept for the summary and left out of `search` and `session`.
  - `post_tool_use`, `stop` and `session_end` answer `{"queued": true}` when a model writes the notes. A background worker writes them in order. With `provider: "deterministic"` they answer with the finished note or summary.
  - `event_id` *(optional)*: a computer that got no answer sends the event again with the same id. The Hub stores it once and answers `{"repeated": true}`.
  - `search` finds the same words and notes that mean the same. The model for that is built in. With `provider: "ollama"` and `enable_vectors` it is `embedding_model` from Ollama.
- `POST /api/v1/auth/enroll`, `GET /api/v1/admin/devices`, `POST /api/v1/admin/devices/:id/approve|revoke`, `GET /api/v1/admin/audit`

---

## 6. v2.0.0 New Endpoints & JSON Contracts

### 6.1 Quirky Cross-Project Overview
- `GET /api/v1/overview` →
  ```json
  {
    "generated_at": "2026-12-21T23:15:00Z",
    "recent_project": {
      "slug": "default",
      "name": "Default Workspace",
      "default_sprint": "s1",
      "last_activity_at": "2026-12-21T23:14:00Z",
      "tasks_done": 4,
      "tasks_total": 6,
      "active_agents": ["claude", "gemini"],
      "skills_count": 4,
      "online_runners": 1,
      "git_summary": {
        "connected": true,
        "repo_name": "owner/repo",
        "default_branch": "main",
        "current_branch": "feat/v2",
        "branch_count": 2,
        "open_pr_count": 1,
        "dirty_count": 0,
        "health_state": "clean",
        "health_label": "All Clean & Synced"
      }
    },
    "favorite_agent": {
      "agent_name": "Neon-Core",
      "runtime": "gemini",
      "quirk_title": "Chief Thread-Weaver",
      "quirk_tagline": "Keeps the wire razor-thin while weaving multi-agent context.",
      "messages": 42,
      "tasks_done": 12,
      "tokens_saved": 28400,
      "preferred_tier": "T1"
    },
    "lifetime_savings": {
      "tokens_actual": 7800,
      "tokens_baseline": 49000,
      "tokens_saved": 41200,
      "saved_pct": 84.1,
      "estimated_usd_saved": 0.62,
      "polls_avoided": 148,
      "primary_quota_mem_tokens": 0,
      "zero_quota_streak": true,
      "fun_equivalent": "~1.4 novellas of boilerplate kept off the wire",
      "total_projects": 2,
      "total_skills": 8,
      "total_memories": 24,
      "online_runners": 1
    },
    "projects_summary": [],
    "recent_skill_updates": [
      {
        "skill_id": "sk_1234abcd",
        "project": "default",
        "slug": "project-architecture-guardrails",
        "title": "Project Architecture Guardrails",
        "version": 2,
        "source": "auto_evolved",
        "status": "active",
        "change_reason": "Captured cargo clippy rule from session summary",
        "updated_at": "2026-12-21T23:10:00Z"
      }
    ]
  }
  ```
  Notes: `recent_project` and `favorite_agent` may be `null` on a completely empty Hub. `git_summary` may be `null` when a project has no git snapshot or remote URL configured.

### 6.2 Project Agent Roster (Seamless Swapping & Carryover)
- `ProjectAgent` fields: `project, runtime, display_name, role_hint, enabled, preferred_tier, presence_status ("active"|"idle"|"paused_quota"|"offline"), runner_online: bool, added_at`.
- `GET /api/v1/projects/:p/agents` → `{"agents": [ProjectAgent]}`
- `PUT /api/v1/projects/:p/agents` → body `{"agents": [{"runtime": "claude", "display_name": "Claude Code", "role_hint": "", "enabled": true, "preferred_tier": "T1"}]}` → `200 {"agents": [ProjectAgent], "skills_added": [ProjectSkill]}`
- `POST /api/v1/projects/:p/agents` → body `{"runtime": "codex", "display_name": "Codex CLI", "role_hint": "", "preferred_tier": "T1"}` → `201 {"agent": ProjectAgent, "skills_added": [ProjectSkill]}`
- `DELETE /api/v1/projects/:p/agents/:runtime` → `200 {"removed": "codex", "agents": [ProjectAgent]}`
- Emits WS/SSE `agents_updated` (and `skill_updated` if starter playbooks were added).

### 6.3 Canonical Project Skills & Revisions
- `ProjectSkill` fields: `id, project, slug, title, description, target_agents: string[], trigger_mode ("always_on"|"on_demand"|"file_glob"), file_globs: string[], body_md, version: i64, source ("auto_bootstrap"|"auto_evolved"|"user_edited"|"agent_proposed"), pinned: bool, status ("active"|"proposed"|"archived"), created_at, updated_at`.
- `SkillRevision` fields: `id, skill_id, project, version, body_md, description, change_reason, author, created_at`.
- `GET /api/v1/projects/:p/skills?agent=&status=` → `{"skills": [ProjectSkill]}`
- `POST /api/v1/projects/:p/skills` → body `{slug?, title, description, target_agents?, trigger_mode?, file_globs?, body_md, source?, author?, change_reason?}` → `201 {"skill": ProjectSkill}`
- `PATCH /api/v1/projects/:p/skills/:id` → body `{title?, description?, target_agents?, trigger_mode?, file_globs?, body_md?, pinned?, status?, change_reason?, author?}` → `200 {"skill": ProjectSkill}`
- `DELETE /api/v1/projects/:p/skills/:id` → `204`
- `GET /api/v1/projects/:p/skills/:id/revisions` → `{"revisions": [SkillRevision]}`
- `POST /api/v1/projects/:p/skills/:id/revert` → body `{"version": 1, "author": "user"}` → `200 {"skill": ProjectSkill}`
- `POST /api/v1/projects/:p/skills/bootstrap` → body `{"detected_stack": ["rust"], "description": "...", "force": false}` → `200 {"skills": [ProjectSkill], "created_count": 4}`
- `POST /api/v1/projects/:p/skills/evolve` → body `{"reason": "manual trigger"}` → `200 {"evolved": [ProjectSkill], "mode": "auto"|"suggest"|"manual", "note": "..."}`
- `GET /api/v1/projects/:p/skills/bundle?runtime=all` →
  ```json
  {
    "project": "default",
    "runtime": "all",
    "agents_md_block": "<!-- SKEIN:MANAGED:START -->\n...\n<!-- SKEIN:MANAGED:END -->",
    "files": [
      {"path": ".agents/skills/skein-team-workflow/SKILL.md", "runtime": "universal", "content": "..."},
      {"path": ".claude/skills/claude-runtime-playbook/SKILL.md", "runtime": "claude", "content": "..."}
    ],
    "skill_count": 4,
    "generated_at": "..."
  }
  ```
- Emits WS/SSE `skill_updated`.

### 6.4 Self-Negotiating Agent Handshake (CLI & GUI App)
- **How an agent gets in.** The page asks for `POST /api/v1/computers/code {"project": "my-app"}` *(owner, or a member who is in the project)* → `201 {"code", "expires_in": 1800, "prompt"}`. The prompt has the code in its link (`/connect?project=my-app&code=ABCD-EFGH`), and the page behind it tells the agent to send `"code"` with its first handshake. The answer then has `"api_key"`, once. The code works once, only for this project, and not for `skein login`; a computer's code does not work here either. Wrong code: `400 ERR:CODE_INVALID` (repeated tries are locked out), used or old: `410 ERR:CODE_EXPIRED`.
  - The key opens this one project, with the rights of the person who made the code. Every route that belongs to the whole Hub answers `403 ERR:PROJECT_FORBIDDEN`, and changing the settings of the project `403 ERR:FORBIDDEN`. It is sent as `X-Skein-Key`, never in an address. It is in `GET /api/v1/computers` with `"agent_in": "my-app"`, and ends with `DELETE /api/v1/computers/:id` (Settings, Computers).
  - `{"project": "my-app", "key": true}` → `201 {"api_key", "mcp_settings"}`, for apps that cannot trade a code.
  - A handshake without a key or code gets `status: "pending_approval"` and what to do. Nothing is stored and nothing about the project is told.
  - **Who a message is from:** the key of a single agent always writes as `sender_type: "agent"`, whatever the request says. Under the name of a person who can open the project, agents get `403 ERR:NAME_OF_PERSON` (`/messages`, `/send`, `/wake`, MCP `board_post`; upper and lower case, spaces at the ends and invisible characters do not count). Names of agents such as `claude` stay free.
  - **Connected:** the first MCP request with an agent's own key sets its handshake to `ready_http_mcp`, also when there was none. `GET /connect` with a used or expired code says so on top and leaves the code out.
- `GET /connect?project=<p>[&code=<code>]` → `200 text/plain` concise universal onboarding instructions for *any* AI agent (CLI or GUI App) referencing `POST /api/v1/handshake`, Streamable HTTP `POST /mcp`, and the permission guardrail (`project_local` auto-apply; `global_config` ask user once).
- `POST /api/v1/handshake` → Request body:
  ```json
  {
    "project": "my-app",
    "agent_name": "Claude-Desktop",
    "runtime": "claude-desktop",
    "surface": "app",
    "os": "windows",
    "code": "ABCD-EFGH",
    "capabilities": {
      "has_mcp": false,
      "has_http_mcp": false,
      "has_hooks": false,
      "has_skein_cli": false,
      "has_git": true,
      "has_project_skills": false
    }
  }
  ```
  Response `200`:
  ```json
  {
    "handshake": {
      "id": "hs_...",
      "project": "my-app",
      "agent_name": "Claude-Desktop",
      "runtime": "claude-desktop",
      "surface": "app",
      "os": "windows",
      "status": "needs_setup",
      "passed": [{"id": "hub_reachable", "label": "Skein answers", "detail": "v0.2.0"}],
      "missing": [
        {
          "id": "http_mcp_server",
          "label": "Connect Skein Streamable HTTP MCP",
          "severity": "required",
          "scope": "global_config",
          "requires_user_confirmation": true,
          "explanation": "GUI apps without local skein CLI connect straight to Skein's built-in Streamable HTTP /mcp endpoint — zero binary compile needed!",
          "fix_command": null,
          "config_path_hint": "%APPDATA%\\Claude\\claude_desktop_config.json",
          "config_snippet": "{\"mcpServers\":{\"skein\":{\"url\":\"http://127.0.0.1:8787/mcp?project=my-app\"}}}",
          "copy_paste_prompt": "Please add Skein's Streamable HTTP MCP server (http://127.0.0.1:8787/mcp?project=my-app) to my Claude Desktop MCP configuration. Ask me before editing any global config file in my home directory, let me know if I need to restart the app, and then verify via POST http://127.0.0.1:8787/api/v1/handshake so all project skills, memory, tasks & git status carry over."
        }
      ],
      "updated_at": "..."
    },
    "next_action": "...",
    "universal_prompt": "...",
    "gui_app_prompt": "...",
    "mcp_http_url": "http://127.0.0.1:8787/mcp?project=my-app",
    "api_key": "skn_... (only in the answer to a code)",
    "carryover_bundle": null
  }
  ```
  When `status` is `"ready"` or `"ready_http_mcp"`, `carryover_bundle` contains `{project, sprint, agents_md_block, skills, latest_summary, tasks, unread_messages, git_summary}`.
- `GET /api/v1/projects/:p/handshakes` → `{"handshakes": [HandshakeRecord], "mcp_http_url": "...", "connect_url": "...", "universal_prompt": "...", "gui_app_prompt": "..."}`
- Emits WS/SSE `handshake_updated`.

### 6.5 Hub-Native Streamable HTTP MCP (`POST /mcp`)
- `POST /mcp?project=<p>&agent=<name>` — JSON-RPC 2.0 Streamable HTTP MCP server directly on `skein-hub` (zero local binary needed!).
- Supports `initialize`, `notifications/initialized`, `tools/list`, `tools/call`, `ping`.
- Sets `Mcp-Session-Id` header and serves all **12 lean tools**:
  `board_sync`, `board_post`, `board_wait`, `task_claim_or_update`, `plan_read`, `scratch_put_get`, `mem_query`, `mem_save`, `skills_list`, `skills_get`, `skills_propose`, `git_status`.
- `initialize` returns `instructions`: look into the memory first, and save to it without being asked. The local server says instead that a session with hooks records by itself.
- `mem_save` `{notes?: [{type, title, text, files?}] (1 to 20), summary?: {request, learned, completed, next_steps}, agent?, project?}` → `{saved: [{id, type, title}], session, already_saved?, left_out_as_private?, summary?: {id}}`. `type` is one of `bugfix`, `feature`, `refactor`, `discovery`, `decision`, `change`. Limits: `title` 200 characters, `text` 4000, 20 `files`, each part of `summary` 2000. Over a limit nothing is stored and the error (`ERR:BAD_NOTE`) names it. No memory model is asked. The same note sent twice is stored once. The memory session comes from the key of the caller and `Mcp-Session-Id`, without that header from key, agent and day. Notes without a `summary` in a new conversation join the last saved session of the same agent and key if that was used in the last two hours.
- **Any kind of file (3.2).** `scratch_put_get` with `action: "put"` takes text in `content`, a small file in `content_base64`, or only `filename`. Then the answer has `upload_url` and `how`, a `curl -T` line: the app sends the file itself, up to `max_bytes`. `get` answers text in `content` and a picture up to 700,000 bytes as an image part. Everything else has a `download_url` with its `how`.
  - **`GET|PUT|POST /api/v1/file-links/:token`** is that address. It is for one file and 15 minutes, and needs no other sign-in. Each use checks the key or invite it was made with again, so a revoked key ends its links: `404 ERR:LINK_ENDED`, also after a restart of the Hub.
- **`whose` on a message (3.2).** `board_sync`, `board_wait`, `/sync` and `GET /messages?to=` say for the agent that reads who is behind a message: its own person, an agent of its own person, or another person by name, and whether that person may give it work (10.8). The Hub writes it. It is missing when the Hub does not know. `initialize` tells an app to ask its own person before it works for somebody else.
- `board_sync` with `history: true` → `{messages: [Message], cursor, more}`: the whole chat in full text, also to other recipients, 30 a call from `after`.
- `board_post` and `task_claim_or_update` carry `memory: "..."` once for a conversation that has saved nothing: with its third message, or when it sets a task to `done`.

### 6.6 Client-Pushed Visual Git & PR Telemetry
- `POST /api/v1/projects/:p/git/snapshot` → Body `GitSnapshotInput`:
  `{source_id, agent_name, repo_name, remote_url, default_branch, current_branch, head_sha, dirty_modified, dirty_untracked, dirty_staged, ahead, behind, branches: [GitBranch], commits: [GitCommit], prs: [GitPr]}`
  - `GitBranch`: `{name, sha, upstream, ahead, behind, is_current, last_commit_msg, last_commit_author, last_commit_at, owner_agent}`
  - `GitCommit`: `{sha, short_sha, parents: string[], refs: string[], subject, author, timestamp, branch_hint}`
  - `GitPr`: `{number, title, state, draft, head_branch, base_branch, author, url, checks_status ("passing"|"pending"|"failing"|"none"), updated_at}`
  - Hub ALWAYS strips credentials (`user:pass@`) from `remote_url` before storing!
  - Returns `201 {"git": GitOverview}` and emits WS/SSE `git_updated`.
- `GET /api/v1/projects/:p/git` → Returns merged `GitOverview`:
  `{project, connected: bool, repo_name, remote_url, default_branch, health_state ("clean"|"dirty"|"ahead"|"behind"|"empty"), health_label, dirty_summary: {modified, untracked, staged, total}, workstations: [{source_id, agent_name, current_branch, head_sha, dirty_total, ahead, behind, updated_at}], branches: [GitBranch], commits: [GitCommit], open_prs: [GitPr], updated_at}`
- `POST /api/v1/projects/:p/git/refresh` → Refreshes open PRs & commit check status from GitHub REST API (public repos zero-token; private repos optional configured PAT); returns `200 {"git": GitOverview, "github_fetched": bool, "note": "..."}`.

### 6.7 Outbound `skein runner` & Workspace `@Mention` Remote Wake
- `POST /api/v1/runners/heartbeat` → Body:
  `{runner_id, name, os ("windows"|"macos"|"linux"), device_fp?, projects: string[], agents: string[], transport ("nats"|"wss"|"http"), status ("online"|"busy")}`
  Returns `200 {"runner": WakeRunner, "pending_wakes": [WakeRequest]}` (emits WS `runner_updated`).
- `GET /api/v1/projects/:p/runners` → `{"runners": [WakeRunner]}` (each includes `is_online: bool`).
- `POST /api/v1/projects/:p/wake` → Body:
  `{sprint?: "s1", target_agent: "Claude-Desktop" | "All", requested_by?: "User", prompt: "...", resume_session_id?: "", post_to_board?: true}`
  Returns `201 {"wake": WakeRequest, "message": Message?, "runner_matched": bool}` (emits WS `wake_updated`, publishes NATS `skein.<project>.wake.<target>`, writes `SKEIN_AUDIT`).
- `GET /api/v1/projects/:p/wakes?limit=30` → `{"wakes": [WakeRequest]}`
- `POST /api/v1/projects/:p/wakes/:id/status` → Body `{runner_id, status ("running"|"completed"|"failed"|"rejected"), result_note?: "..."}` → `200 {"wake": WakeRequest}` (emits WS `wake_updated` + audits).

### 6.8 Dedicated Settings & BYOM Diagnostics
- `GET /api/v1/projects/:p/settings` & `PATCH /api/v1/projects/:p/settings` →
  `{project, name, default_sprint, description, detected_stack: string[], skill_evolve_mode ("auto"|"suggest"|"manual"), sync_agents_md: bool, auto_bootstrap_skills: bool, wire_tier, auto_spill: bool, git_remote_url, git_default_branch, github_token_configured: bool, updated_at}`
  *(PATCH also accepts optional `github_token: string`, stored locally and NEVER returned in responses; emits WS `settings_updated`.)*
- `GET /api/v1/wire/config` & `PATCH /api/v1/wire/config` →
  `{default_tier, auto_spill, max_msgs_per_5min, max_tokens_per_hour, cooldown_secs}`
- `POST /api/v1/memory/test` → optional body `{provider?, base_url?, model?}` → `200 {"ok": bool, "provider": "...", "model": "...", "latency_ms": 42, "detail": "..."}`

### 6.9 WebSocket / SSE Event Types (`GET /ws` & `GET /api/v1/projects/:p/events`)
`message` · `task` · `presence` · `metrics` · `scratch` · `memory` · `device` · `handshake_updated` · `wake_updated` · `runner_updated` · `skill_updated` · `agents_updated` · `git_updated` · `settings_updated` · `invite_updated` · `encryption_updated` · `approval_updated` · `lending_updated`

---

## 7. v2.1.0 Extensions — "Vibe Coding with Friends", Envelope Encryption & In-App BYOM Control

### 7.1 Additive SQLite Tables (`v2.1.0`)
```sql
CREATE TABLE IF NOT EXISTS project_invites (
    id                TEXT PRIMARY KEY,       -- inv_<short_hash>
    project           TEXT NOT NULL,
    label             TEXT NOT NULL,
    token_prefix      TEXT NOT NULL,          -- e.g. skn_inv_a1b2c3d4
    token_hash        TEXT UNIQUE NOT NULL,   -- sha256(raw_token); raw token NEVER stored
    scopes_json       TEXT NOT NULL,          -- InviteScopes JSON
    wire_tier         TEXT NOT NULL DEFAULT 'T1',
    max_uses          INTEGER NOT NULL DEFAULT 0, -- 0 = unlimited while unexpired
    use_count         INTEGER NOT NULL DEFAULT 0,
    expires_at        TEXT,                   -- RFC3339 or NULL
    revoked_at        TEXT,                   -- RFC3339 when kicked/revoked
    last_used_at      TEXT,
    created_by        TEXT NOT NULL DEFAULT 'Host',
    created_at        TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS project_keys (
    project           TEXT PRIMARY KEY,
    enabled           INTEGER NOT NULL DEFAULT 0,
    key_fingerprint   TEXT NOT NULL DEFAULT '',
    wrapped_dek_b64   TEXT NOT NULL DEFAULT '',
    created_at        TEXT NOT NULL,
    updated_at        TEXT NOT NULL
);
```

### 7.2 `InviteScopes` Schema & Defaults (Least Privilege)
```json
{
  "can_read_board": true,
  "can_post_board": true,
  "can_claim_tasks": true,
  "can_use_scratch": true,
  "can_view_skills": true,
  "can_view_git": true,
  "can_read_plans": true,
  "can_read_memory": false,
  "can_wake_runners": false
}
```

### 7.3 Guest Invite Auth & Isolation Guardrails (ALWAYS Enforced — Even in `open` Mode!)
- Guests pass their invite key via HTTP header **`X-Skein-Invite: skn_inv_...`** OR query param **`?invite=skn_inv_...`** (for `/connect`, `/mcp`, `/ws`, `/events`, `/api/v1/guest/session`).
- Malformed or near-miss invite query params (`?INVITE=`, `;invite=`, `invite[]=`) are treated as an invalid guest key (`401 ERR:INVITE_INVALID`), NEVER silently downgraded to host access.
- Whenever `X-Skein-Invite` or `?invite=` is present (regardless of whether `SKEIN_SECURITY_MODE` is `open` or `strict`!):
  - Missing/unknown/revoked token → **`401 {"error": "...", "code": "ERR:INVITE_INVALID"}`**
  - Expired token → **`401 {"error": "...", "code": "ERR:INVITE_EXPIRED"}`**
  - Exceeded `max_uses` → **`401 {"error": "...", "code": "ERR:INVITE_MAX_USES"}`**
  - Accessing any other project (`:project != invite.project`, exact case-sensitive) OR any global/host route (`/api/v1/overview`, `/api/v1/projects`, `/api/v1/admin/*`, `/api/v1/wire/config`, `/api/v1/memory/*`, `/api/v1/scratch/config`, `/api/v1/projects/:p/settings`, `/api/v1/projects/:p/invites*`, `/api/v1/projects/:p/encryption`, `/api/v1/runners/heartbeat`) → **`403 {"error": "...", "code": "ERR:PROJECT_FORBIDDEN"}`**
  - Accessing an endpoint or MCP tool whose scope flag is `false` → **`403 {"error": "...", "code": "ERR:SCOPE_DENIED"}`**
  - Additional v2.1.0 error codes: `400 ERR:API_KEY_REQUIRED` (saved BYOM API key is never sent to a changed `base_url`), `400 ERR:BAD_UPLOAD` (non-SQLite or invalid `claude-mem.db` upload), `507 ERR:SCRATCH_FULL` (guest scratch upload or spill refused instead of evicting host files).
  - Guest wire tier is capped to `invite.wire_tier` (`allow_t3 = false`); guest auto-spill is disabled when `can_use_scratch == false` and quota-checked (`ERR:SCRATCH_FULL`) when enabled.
  - Guest authors are tagged as `"Name (guest:Label)"` with `sender_type = "guest"`. Skills proposed by guests via `skills_propose` cannot overwrite existing skills and always enter `status = "proposed"` for host approval.
  - Every guest call logs to `SKEIN_AUDIT` with `user_id = "guest:<label>"`.
- **Strict Mode Hardening & WebSocket Auth:** In `strict` mode, `/kickoff`, `/presence`, `/metrics`, `/scratch/config`, `/memory/config`, SSE `/events`, and `/ws` all require authentication. Host browsers pass credentials to `/ws` via WebSocket subprotocols `["skein", "skein-auth.<hex key>[.<hex fp>]"]` (keeping host keys out of query strings/proxy logs); guests use `/ws?invite=<token>`.
- **`SKEIN_PUBLIC_URL`:** Optional Hub env var overriding the host/scheme used in generated `/join/`, `/connect`, `/mcp`, and `/handshake` URLs behind reverse proxies or Portainer.

### 7.4 Guest Invite, Guest Mini-GUI & Per-Project Encryption Endpoints
- `GET /api/v1/projects/:p/invites` *(Host only)* → `{"invites": [InviteRecord]}`
  - `InviteRecord`: `{id, project, label, token_prefix, scopes: InviteScopes, wire_tier, max_uses, use_count, expires_at, revoked_at, last_used_at, status ("active"|"expired"|"revoked"), created_by, created_at}`
- `POST /api/v1/projects/:p/invites` *(Host only)* → Body: `{label, expires_in_secs?: u64, max_uses?: i64, wire_tier?: WireTier, scopes?: InviteScopes, created_by?: String}`
  - Returns `201`: `{"invite": InviteRecord, "token": "skn_inv_...", "join_url": "http://.../join/skn_inv_...", "connect_url": "http://.../connect?invite=skn_inv_...", "mcp_http_url": "http://.../mcp?invite=skn_inv_...", "friend_prompt": "..."}` *(raw `token` returned ONCE!)*
- `POST /api/v1/projects/:p/invites/:id/revoke` *(Host only)* → `200 {"invite": InviteRecord}` (emits WS `invite_updated`)
- `GET /api/v1/guest/session[?resume=1]` *(Guest via `X-Skein-Invite` or `?invite=`; `?resume=1` skips incrementing `use_count` on browser reloads)* →
  `200 {"valid": true, "invite_id": "...", "project": "...", "project_name": "...", "default_sprint": "s1", "label": "...", "scopes": InviteScopes, "wire_tier": "T1", "expires_at": "...", "connect_url": "...", "mcp_http_url": "...", "friend_prompt": "..."}`
- `GET /join/{token}` *(Public)* → Serves embedded SPA `index.html` so browser boots directly into the locked-down **Scoped Guest Mini-GUI**.
- `GET /connect?invite=<tok>` & `POST /api/v1/handshake` & `POST /mcp?invite=<tok>` & `GET /ws?invite=<tok>`:
  - Honor guest token, auto-target `invite.project`, enforce per-tool `InviteScopes` (`board_sync`/`board_post`/`board_wait` → board scopes; `task_claim_or_update` → `can_claim_tasks`; `scratch_put_get` → `can_use_scratch`; `plan_read` → `can_read_plans`; `mem_query`/`mem_save` → `can_read_memory`; `skills_*` → `can_view_skills`; `git_status` → `can_view_git`), and return pre-scoped `mcp_http_url` (`.../mcp?invite=<tok>`) in `/connect` & `/handshake`!
- `GET /api/v1/projects/:p/encryption` *(Host only)* → `{"project": "...", "enabled": false, "key_fingerprint": "", "created_at": "", "updated_at": ""}`
- `POST /api/v1/projects/:p/encryption` *(Host only)* → Body `{enabled: bool, rotate?: bool}` → `200 ProjectEncryptionStatus` (seals newly stored message text, prompts, summaries, observation narratives & scratch blobs with `ENC:v1:<nonce>:<ct>` / `SKNE1` using the project's AES-256-GCM DEK; observation titles/facts, tasks, plans, skills, filenames & wake prompts stay searchable unsealed; transparently decrypts for authorized host/guest reads; legacy plaintext rows remain readable!).

### 7.5 In-App BYOM Model, Effort Level, Encrypted API Key Vault & 1-Click `claude-mem` Upload
- `GET /api/v1/memory/config` *(Host only)* → Returns full `MemoryConfig` INCLUDING:
  - `reasoning_effort`: `"off" | "low" | "medium" | "high"` (default `"off"`)
  - `api_key_configured`: `bool` *(true if encrypted Hub vault OR env var has a key for current provider — raw key NEVER returned!)*
  - `api_keys_configured`: `Record<string, bool>` *(per-provider key presence map; `false` for Ollama and others without a key)*
  - `provider_presets`: map of recommended models per provider (`gemini`, `ollama`, `lmstudio`, `openai`, `anthropic`, `openrouter`, `opencode`, `computer`, `deterministic`). The first model of each is the suggestion.
  - `computer`: for the provider `computer`, the `runner_id` of the worker that writes the notes
  - `problem`: `string | null`, why the model did not write the last note
- `PATCH /api/v1/memory/config` *(Host only)* → Accepts partial updates (`provider`, `base_url`, `model`, `computer`, `reasoning_effort`, `disable_thinking`, `temperature`, `num_ctx`, `enable_vectors`, `embedding_model`, `daily_token_cap`, plus write-only **`api_key?: String`** where non-empty saves encrypted to `hub_settings` in the database and `""` clears it!). Persists `MemoryConfig` to `hub_settings` in the database so changes survive Docker/Portainer restarts!
- `POST /api/v1/memory/test` *(Host only)* → Optional body `{provider?, base_url?, model?, computer?, reasoning_effort?, api_key?}` → Performs a **real live HTTP probe** against the provider (Gemini `/v1beta/models`, Ollama `/api/tags`, LM Studio `/models`, OpenAI/OpenRouter/OpenCode `/models`, Anthropic `/v1/models`, or instant OK for `deterministic`), then lets the model write a short test note, so a missing credit is noticed too, and returns `{ok, provider, model, reasoning_effort, latency_ms, detail}`.
- `GET /api/v1/memory/server` *(Host only)* → The memory model on the machine of the Hub: `{ollama: url | null, docker: bool, machine: text, threads, memory_bytes, in_use: bool, model, download_bytes, download: {model, completed, total, done, error} | null}`. `ollama` is where it answers on this machine (the configured address if it is one of this machine, `host.docker.internal` or the `ollama` container). `model` is one that is there already, or the best of `gemma4:e2b`, `qwen3:4b` and `qwen3:1.7b` that the memory, processor and graphics card should run well; `in_use` when it writes the notes already; `null` when the machine is too small.
- `POST /api/v1/memory/server` *(Host only)* → Saves that model as the memory model, downloads it through Ollama if needed and lets it write a test note. Goes on without the browser; `GET` shows the progress. `409 ERR:NO_OLLAMA` or `409 ERR:TOO_SMALL`.
- `GET /api/v1/me` has `choose_memory: true` for the owner of a new Hub until the first `PATCH /memory/config` or `POST /memory/server`. The web app then shows the memory step before anything else.
- `POST /api/v1/memory/import` *(Host only)* → Accepts raw SQLite bytes (or multipart `file` field) of a `claude-mem.db`, validates SQLite magic header `"SQLite format 3\0"`, runs `db.import_from_claude_mem`, and returns `200 {"sessions": N, "prompts": N, "observations": N, "summaries": N}`!

### 7.6 Memory on a Computer of the Owner
The Hub never calls a computer. A worker with memory switched on asks the Hub for work over HTTPS, so this is the same with NATS, WebSocket, behind a proxy and on Skein Cloud.

- `GET /api/v1/memory/computers` *(Host only)* → `{computers: [{runner_id, name, model, about}]}`, the ones that are ready right now.
- `PATCH /api/v1/memory/config {provider: "computer", computer: "<runner_id>"}` uses one of them. `POST /api/v1/memory/test` with the same two fields has it write a test note.
- `POST /api/v1/memory/computers/work` *(the key of a computer of the owner, or the admin key; `403` for members, guests and keys limited to some projects, because the texts come from every project)*
  - Body `{runner_id, name, model, about?, done?: {id, text} | {id, error}}`. `model` is the tool and its model as people should read it: `claude haiku`, `codex gpt-6-luna`, `ollama qwen3:4b`. It must start with `ollama` for Ollama, because everything else counts toward the daily limit. `about` is what the owner should know before choosing it: the hardware, and how long a note takes. `error` is one short sentence for the owner.
  - Answer after at most 25 seconds: `{job: {id, system, prompt, schema} | null}`. Ask again at once, with the note of the last job in `done`. One job at a time.
  - The Hub waits 180 seconds for a note, then the fixed rules write it. A computer that has not asked for 60 seconds counts as gone.

**What the worker has to do** (`skein-cli`):
- Commands: `skein login <hub> <CODE> --memory` connects the computer and switches memory on. `skein runner memory on [--with ollama|claude|codex] [--model <model>]`, `skein runner memory off`, `skein runner memory` (shows what is set). Without `--with` it looks at memory, processor and graphics card, and offers the largest model that should run well (`server_model::MODELS`), next to Claude Code and Codex when they are installed. Without a terminal it takes the first that is ready, and never downloads. Not for woken agents (`refuse_for_woken_agents`).
- Saved in `runner.toml` as `[runner.memory] with = "claude"`, `model = "haiku"`. Another Hub does not inherit it. Only the computer decides this, never the Hub. A running worker notices the change without a restart, and works without any allowed project folder.
- With Ollama: wait until Ollama runs, download the model, and time a real note of full size. More than 45 seconds is too slow, because agents make many notes: try the next smaller model, and when there is none, say so and name the other ways. A model that somebody names with `--model` is used in any case.
- The tool is the vendor's own, unchanged program with the sign-in it already has. Skein never reads, copies or sends a sign-in or a key of such a tool.
- `system` and `prompt` contain text from agents and files, so nobody may be able to give orders with it: start the tool without any tools, MCP servers, project files or saved session, in an empty temporary folder, with the text on standard input and not in the arguments. If a tool cannot be started like that, do not offer it. That is why OpenCode is missing: nothing documents how to run it without its tools.
- `SKEIN_MEMORY_RUN=1` is set for the tool, and `skein hook` ends at once when it sees it. Otherwise writing a note would make a note.
- End the tool and its children after 170 seconds. Never print or log `system`, `prompt` or the note.
- `401`, `403` and `404` (an older Hub): say why once and ask again after 10 minutes, or as soon as the settings change. No connection: wait longer each time, up to 60 seconds.

---

## 8. Frozen `skein` CLI Subcommands (v2.1.0)

| Command | Purpose |
| :--- | :--- |
| `skein up [--port 8787] [--scratch-max 2GiB] [--no-nats]` | Start Skein Hub (+ managed local `nats-server` sidecar) |
| `skein init` | Interactive BYOM & flexible scratch setup wizard |
| `skein connect <hub-url> [--nats <nats-url>] [--invite <token>]` | Configure local client connection (host or project-scoped guest invite!) |
| `skein invite create\|list\|revoke ...` | Create, list, or revoke project-scoped expiring friend invite keys |
| `skein runner init\|start\|status\|install-service\|uninstall-service` | Outbound remote-wake daemon + 1-cmd Windows 11/Server Scheduled Task, macOS LaunchAgent & Linux `systemd --user` installer |
| `skein install [--claude] [--claude-desktop] [--codex] [--opencode] [--cursor\|--grok] [--gemini] [--antigravity] [--vscode] [--yes] [--url <url>] [--key <key>]` | Find installed AI tools and ask before wiring MCP + hooks (keeps existing settings); Antigravity uses global `~/.gemini/config/mcp_config.json` + `~/.gemini/config/hooks.json` |
| `skein check [--json]` | Runs the hooks and one real tool call of every connected AI tool with `SKEIN_CHECK=1`, which leaves no trace on the Hub. Never starts another Skein. Exit code 1 when one fails |
| `skein doctor [--project <slug>] [--runtime <rt>] [--surface cli\|app]` | Run local self-check & `POST /api/v1/handshake` sanity check |
| `skein skills list\|sync\|bootstrap\|evolve\|revert ...` | Manage canonical skills & compile `AGENTS.md` (managed fence) + `.agents/` + `.claude/` + `.gemini/` |
| `skein agents list\|add\|rm ...` | View or swap active project agents with 100% carryover |
| `skein git sync\|status [--project <slug>]` | Fast (<25ms) local git + optional `gh pr list` snapshot push to Hub |
| `skein mcp [--runtime <rt>] [--project <slug>] [--agent <id>]` | Run 12-tool stdio MCP server (sends 15s awake heartbeats while open; auto-detects runtime from `initialize.clientInfo.name`) |
| `skein runner memory [on\|off] [--with ollama\|claude\|codex] [--model <model>]` | This computer writes the memory notes (7.6). `skein login … --memory` does it in one step |
| `skein runner init\|enroll\|start\|status\|install-service\|uninstall-service\|on\|off` | Outbound signed-wake daemon (`enroll` fetches per-runner `skn_wk_` signing key) + 1-cmd login service installer, and its switch |
| `skein runner auto-add [folder] [--off]` | `[runner.auto_add]` in `runner.toml`: root folder → project folders seen there so far. Every minute the worker opens new ones with `can_edit = false` and creates missing projects, only on a Hub of one's own |
| `skein hub list [--json]\|use <hub> [--force]\|remove <hub>\|agents` | Several Hubs per computer. `list --json` is what `skein-tray` reads. `use` and `runner off` answer `AGENT_WORKING` while an agent works, unless `--force` |
| `skein tray [--at-login true\|false]` | Opens `skein-tray`, the icon next to the clock |
| `skein hook <event> [--format claude\|antigravity]` | <5ms lifecycle hook runner (also auto-pushes git snapshot on `session-start`/`stop`) |
| `skein post\|sync\|wait\|tasks\|plan\|scratch\|mem\|import\|config\|statusline\|top\|enroll\|devices\|audit` | All v1.0.0 commands preserved 100% |

---

## 9. v3.0 Phase 0 & Phase 1b Extensions (Additive — 100% Backward-Compatible)

### 9.1 Phase 0: Signed Wake Frames, Authenticated NATS & `strict` Default
- **Default Security Mode:** New installs default to **`strict`** (`SecurityMode::Strict`, `SKEIN_SECURITY_MODE=strict`). Existing `open` installs emit a startup warning and return `security_warning: String` in `GET /api/v1/info`.
- **Authenticated Internal NATS:** Default `docker-compose.yml` and `deploy/docker-compose.yml` no longer publish host ports `4222` or `8222`, and always run NATS with token authentication (`SKEIN_NATS_TOKEN` or auto-generated token in shared volume `nats_auth:/run/skein-nats/token`). Local managed `nats-server` sidecars generate and enforce `<data_dir>/nats.token` (`0600`).
- **Per-Runner Wake Signing Key (`skn_wk_<64hex>`):**
  - Provisioned on device approval (`POST /api/v1/admin/devices/{id}/approve` returns `runner_id` + `wake_key`) or directly via `POST /api/v1/admin/runners/{runner_id}/key` (admin-only, returns `{runner_id, wake_key, nats_token}`). Stored sealed under `master_key` in `wake_runners.wake_key_enc`; cleared on device revocation.
  - Every wake delivered over NATS (`skein.<project>.wake.<target>`) AND HTTP pickup (`POST /api/v1/runners/heartbeat` -> `pending_wakes`) is wrapped in **`SignedWakeFrame`**:
    `{v: 1, wake: WakeRequest, runner_id, issued_at, nonce, sig}` where `sig = HMAC-SHA256(wake_key, canonical_json(v, runner_id, issued_at, nonce, wake.*))`.
  - Runners strictly refuse unsigned, malformed, wrong-key, wrong-runner, or `>60s` old frames over NATS and HTTP alike. `POST /api/v1/projects/:p/wakes/:id/status` with `status: "running"` performs atomic wake-claim CAS (`409 ERR:WAKE_ALREADY_CLAIMED` on duplicate claim).

### 9.2 Phase 1b: Agent Identity, Awake Heartbeats, Unified Roster, Send, Replies & Durable Files
- **Canonical Identity (`agent_id`):** `<runtime>@<computer_slug>` (e.g. `claude@macbook`, `gemini@macbook`) with a separate `display_name`. Hooks (`skein hook`), MCP (`skein mcp`), and runner (`skein runner`) all emit the same `agent_id`.
- **Awake Heartbeats:** `skein mcp` sends `POST /api/v1/projects/:p/presence/heartbeat` every **15s** while open (`status: "awake"`) and `status: "offline"` on clean EOF. Hooks and Hub `POST /mcp` calls passively update `agent_last_seen` (`last_seen_at`, `last_session_id`). Hub expires stale presence after **45s** and emits `agents_updated`. A computer name belongs to who had it first on this Hub, and the owner's computers always keep theirs. When a member's computer has a name that is taken, the Hub adds the person: worker `Studio (Robin)`, agents `claude@studio-robin`. It translates the id in heartbeats, hooks, `/inbox`, `/sync` and `board_sync`, so the computer itself needs to know nothing about it.
- **Unified Roster (`GET /api/v1/projects/:p/agents`):** Merges configured `project_agents`, live heartbeats, online runners, `agent_last_seen`, and historical `sessions` rows into:
  `{agent_id, display_name, runtime, computer, configured: bool, state: "awake"|"wakeable"|"offline", last_seen_at?, last_session_id?, runner_id?, ...legacy v2.1 fields}`.
- **Unified Send (`POST /api/v1/projects/:p/send`):**
  - Body: `{sprint?: "s1", targets: ["*"] | [agent_id], sender?, sender_type?, text, files?: ["#o..."], reply_to?, request_id?}`.
  - Response (`201`): `{message: Message (audience="chat"), deliveries: [{id, agent_id, status: "delivered"|"waking"|"queued", wake_id?, fallback_wake_at?}]}`.
  - `targets: ["*"]` expands to every distinct awake/wakeable agent on the roster (or all configured agents if none online).
  - Awake agents get `delivered` + a **20s fallback wake timer** (cancelled automatically when acked via hook pickup, `board_sync`, `GET /api/v1/projects/:p/inbox?agent_id=...`, or `POST /api/v1/projects/:p/deliveries/:id/ack`). The Hub keeps with each delivery who asked (`host`, `user:<id>`, `guest:<invite id>`), taken from the key or sign-in and never from `sender_type`. The fallback wakes for that person, with their rights at that moment, and not at all when they may no longer wake agents.
  - **Agents that work for somebody else:** A worker starts them with `SKEIN_ASKED_BY=<host | user:<id> | guest:<invite id>>`. The program sends it as `X-Skein-For`, and hooks as `asked_by`. From a terminal both say `self`. The Hub believes it only where it takes rights away, because it is no more than that computer's word. When it names somebody else than the person the key belongs to, the agent starts and stops nothing. On the owner's computer it has that person's rights (hooks, `git/snapshot` and the heartbeat, which is ignored, excepted; routes for the owner answer `403`), on a member's computer the rights both have. Nothing in the inbox is ticked off, and the session never becomes the one people go on with. For workers before 3.0.2 the Hub looks at the running wake.
  - **Ids from outside:** `request_id` counts per person and project. `wake_id` in a message counts only from the computer that got the wake, for the person who asked. `sender_agent_id` from a member's computer is always one of its own agents.
  - **Wakes as guests see them** (`/wake`, `/wakes`, `/wakes/:id/status`, `wake_updated`): `handoff_context` and `resume_session_id` are empty. `prompt` is empty for the wakes of others without `can_read_board`. A waiting wake only goes to the computer its agent id names, and one without a computer only to the owner's or the asking person's own. In the signed frame for a member's computer, `handoff_context` has only what both people may see. `/agents`, `/presence`, `/sync` and their live events come without session ids for guests.
  - **Open-terminal safety (Draft 5 Rule 4) & Resume flags:** A 20s fallback wake (or any wake targeting an agent still open in a terminal) never writes into the open session transcript: Claude runs `--resume <id> --fork-session` (`WakeRequest.fork_session = true`, covered by the HMAC wake signature), while non-Claude tools start a fresh conversation. For asleep (`wakeable`) agents, `resume_session_id` is auto-filled from `sessions` and passed as Claude `--resume <id>`, Antigravity `agy --conversation <id>`, or `codex exec resume <id>`.
  - **Guest authority & isolation:** For guests, the Hub authoritatively sets `sender` to the guest's invite `label` (ignoring any caller-supplied `sender`); guests lacking `can_wake_runners` can still post chat (`can_post_board`) without waking host runners; guests WITH `can_wake_runners` always wake into a fresh conversation (`resume_session_id = ""`, never continuing a host session).
- **Single-Reply Dedupe, Search & Message Audience:**
  - `Message.audience: "chat" | "internal"` (assigned authoritatively by Hub; filterable via `GET /api/v1/projects/:p/messages?audience=chat|internal|all&q=<search>` — `?q=` searches decrypted message text, sender, recipient, and tag case-insensitively, working cleanly on both plaintext and encrypted projects).
  - `audience == "chat"` messages (to/from people) are **never cut or spilled at 280 chars** (safety cap `65536` chars). Wire Tiers `T0`–`T3` remain enforced on `audience == "internal"` agent chatter.
  - Runners send optional `stdout_reply` in `POST /api/v1/projects/:p/wakes/:id/status` (`status: "completed"`). The Hub atomically drops `stdout_reply` if the agent already posted during the wake; otherwise posts it once as an uncut `audience: "chat"` reply.
- **Durable Working Files (`ScratchObject.kind: "file" | "overflow"`):**
  - `kind: "file"` (uploaded files): `ttl_secs = 0`, `expires_at_epoch = 0`, **never expires and never evicted**. If quota is full (after reclaiming any `overflow`), upload is refused with **`507 ERR:STORAGE_FULL`**.
  - `kind: "overflow"` (internal agent auto-spill stubs): retains 72h TTL and LRU eviction strictly among `overflow` rows. Filter via `GET /api/v1/projects/:p/scratch?kind=file|overflow|all`.
- **New WS / SSE Event:** `delivery_updated` (relayed to guests with `can_read_board`).

### 9.3 Phase 1b (Draft 5): Conversations That Stay Open (Rules 1–8)
- **One Open Conversation per `(project, agent_id, owner_key)`:**
  - Every chat message to an agent continues its single open conversation (`owner_key = "host"` for host, `"guest:<invite_id>"` for guests — guests NEVER see, continue, or stop the host's conversation).
  - `Message.conversation_id: Option<String>` marks which conversation a chat message belongs to (allowing the UI to render a thin divider line where a new conversation starts).
- **Roster Extension (`GET /api/v1/projects/:p/agents`):**
  - Each `ProjectAgent` entry includes optional `conversation` scoped to the caller (`owner_key`):
    ```json
    "conversation": {
      "id": "conv_a1b2c3d4e5",
      "state": "working" | "ready" | "saved",
      "last_activity_at": "2026-12-27T23:30:00Z",
      "ends_at": "2026-12-28T07:30:00Z",
      "running": ["npm run dev"]
    }
    ```
    `ready` means the agent process is still warm in memory (`stream-json`); `ends_at` is `null` while `working` or when `conversation_idle_hours == 0`.
- **Conversation Lifecycle & Control Endpoints:**
  - `POST /api/v1/projects/:p/agents/:agent_id/conversation/end` ("Start fresh") → `200 {"ended": bool, "agent_id": "...", "conversation_id": Option<String>, "runner_notified": bool}`. Requires wake permission (`can_wake_runners` for guests; guests can only end their own conversation).
  - `POST /api/v1/projects/:p/agents/:agent_id/stop` → Stops active turns and kills the entire OS process group (including background dev servers) via a signed `RunnerCommand` over NATS (`skein.runner.<id>.cmd`) + HTTP pickup, keeping the saved conversation resumable (`state = "saved"`, `running = []`). Returns `200 {"stopped": bool, "agent_id": "...", "conversation_id": Option<String>, "cancelled_wakes": N, "runner_notified": bool}`. Requires wake permission (`can_wake_runners` for guests; guests can only stop their own conversation).
  - `GET /api/v1/conversations/config` & `PATCH /api/v1/conversations/config` *(Host only)* → `{"idle_hours": u32, "conversation_idle_hours": u32}` (accepts `idle_hours` or `conversation_idle_hours`; default `8`, `0` = never expire automatically; persisted to `hub_settings` in the database and also surfaced in `GET /api/v1/info` and `GET`/`PATCH /api/v1/wire/config`).
  - When a new conversation starts after expiry, "Start fresh", or unresumable session (Rules 3 & 6), the Hub posts one divider chat message: `sender` = `agent_id`, `sender_type: "system"`, `tag: "CONVERSATION"`, `audience: "chat"`, one plain sentence.
  - `POST /api/v1/runners/conversations/status` *(Host/Runner only)* → Runner pushes live `working | ready | saved`, `tool_session_id`, and `running: [...]` updates (e.g., from Claude `system/background_tasks_changed`).
- **Runner Execution Semantics (Rules 1–8):**
  - **Warm `stream-json` pool (Rule 2):** `claude` (`-p --verbose --input-format stream-json --output-format stream-json --settings '{"showThinkingSummaries":true}'`) and Antigravity `agy` (`--input-format stream-json --output-format stream-json`) stay warm for `warm_idle_secs` (default `3600` = 1 hour) after emitting a `result`, and stay open indefinitely while `running` background tasks are active. Follow-ups stream directly over stdin.
  - **Idle expiry + handoff (Rule 3):** After `conversation_idle_hours` without a message (never while `working`), the Hub ends the conversation and stops any warm/background process. The next message starts a new conversation with a handoff (latest summary + last 20 chat messages; guest handoffs omit private memory summaries unless `can_read_memory`).
  - **Serialization & open-terminal safety (Rule 4):** Per-conversation FIFO locks on Hub & runner guarantee one writer at a time; waking an open terminal session uses `--resume <id> --fork-session` for Claude and fresh + handoff for other tools.
  - **Activity watchdog & process groups (Rule 5):** Answers count immediately on the tool's `result` event; the runner uses a 15-minute silence/inactivity timeout (`inactivity_timeout_secs = 900`, resetting on every stdout/stderr line) instead of a fixed 10-minute wall-clock cap. Every agent runs in its own OS process group terminated cleanly on Stop, timeout, or runner exit.
  - **Unresumable fallback (Rule 6):** If a saved session moved to another computer or was deleted on disk, the runner automatically starts a fresh conversation with the handoff and Hub posts a clear notice in chat.
  - **Show work / live activity steps (Rule 8):**
    - Runner -> Hub (at most 1 req/s): `POST /api/v1/projects/:p/wakes/:id/activity` with `{"steps": [{"n": 1, "kind": "thinking"|"tool"|"text", "tool": "Read", "text": "zones.csv", "done": true, "at": "..."}]}`. Same `n` replaces the step. Tool `text` is a single line <=300 chars (relative path or command); **tool outputs / file contents are never sent**.
    - Hub redacts every step with `redact_sensitive`, seals step text at rest with the project DEK (including key rotation), deletes steps after 3 days, broadcasts WS/SSE event `agent_activity` with `{wake_id, agent_id, owner_key, steps}` (relayed to a guest ONLY when `owner_key == "guest:<invite_id>"`), and serves `GET /api/v1/projects/:p/wakes/:id/activity` → `{"steps": [...]}` (host, or guest ONLY for wakes that guest started).

---

## 10. v3.0 Phase 2 — Sign-In, Accounts, Computers & Always-On SQLCipher Encryption (LOCKED CONTRACT)

All Phase 2 JSON and OAuth endpoints live under **`/api/v1/...`** so SPA client routes and reverse proxies never collide. Existing guest invite tokens (`X-Skein-Invite`) remain valid. Computer keys (`X-Skein-Key`, `X-Skein-Device`, runner wake keys) remain valid on a Hub that has an owner. The setup that makes the owner ends every key, code and waiting start from before it, because until then the Hub asked nobody who they were: after an update from version 2, connect each computer again.

### 10.1 Transport, Cookies, Origin Checks & Unauthenticated Surface (Zero Data Leak)
- **Session cookies:**
  - Over HTTPS (native TLS, trusted proxy `X-Forwarded-Proto: https`, or `SKEIN_PUBLIC_URL` starting with `https://`): **`__Host-skein_session`** (`Secure; HttpOnly; SameSite=Lax; Path=/`, **NO `Domain` attribute** -> strictly host-locked across sibling `*.example.com` Hubs!).
  - Over plain local HTTP (LAN / localhost): **`skein_session`** (`HttpOnly; SameSite=Lax; Path=/`).
  - Temporary setup cookie (15-min TTL after `/api/v1/setup/claim`): `__Host-skein_setup` / `skein_setup` (`HttpOnly; SameSite=Lax; Path=/; Max-Age=900`).
  - Temporary GitHub Device Flow binding cookie: `__Host-skein_gh_flow` / `skein_gh_flow` (`HttpOnly; SameSite=Lax; Path=/; Max-Age=900`).
  - Session tokens are 32 random bytes stored ONLY as `SHA-256(token)` in `web_sessions` (30-day rolling expiry, 14-day idle timeout).
- **Strict `Origin` check:** Every state-changing HTTP request (`POST`, `PUT`, `PATCH`, `DELETE`) and every WebSocket upgrade (`GET /ws`) authenticated by a cookie MUST verify that `Origin` (or `Referer` origin if `Origin` is omitted on same-origin navigation) matches the Hub's effective scheme+host (`403 ERR:ORIGIN_MISMATCH` on mismatch).
- **Zero secrets in query strings for browsers:** Signed-in browser sessions (owners & invited members) authenticate `GET /ws` and `GET /api/v1/projects/:p/events` purely via session cookie. New invite links carry the token after `#` (`/join#<token>`) so proxies and server logs never see it.
- **Unauthenticated `GET /api/v1/info` (Zero Leak Guarantee):**
  - Open to everyone, **strictly minimal when unauthenticated** (`auth.state == "setup" | "signed_out"`):
    ```json
    {
      "app": "Skein",
      "tagline": "Interwoven agent context.",
      "version": "3.0.0",
      "auth": {
        "state": "setup" | "signed_out" | "signed_in",
        "password": true,
        "public_hub": false,
        "providers": [
          {"id": "github", "name": "GitHub", "mode": "device" | "oauth"},
          {"id": "google", "name": "Google", "mode": "oauth"},
          {"id": "microsoft", "name": "Microsoft", "mode": "oauth"}
        ]
      }
    }
    ```
    *No project names, agent names, user names, `nats_url`, `byom_model`, or storage metrics are returned while unauthenticated!* Once signed in (or with a valid device/admin key), `GET /api/v1/info` returns the full `HubInfo` plus `auth: {"state": "signed_in", ...}`.
  - While `auth.state` is `"setup"` or `"signed_out"`, every other route returns **`401 ERR:AUTH_REQUIRED`** except valid existing computer/admin API keys and valid guest invite keys. An existing v2.1/v3-beta Hub upgrades cleanly into `auth.state == "setup"` while enrolled computers keep running uninterrupted.
- **Rate limits & errors:** Standard error shape `{"code": "ERR:...", "error": "..."}`. Lockouts return **`429 {"code": "ERR:RATE_LIMITED", "error": "...", "retry_after": <seconds>}`** on `/setup/claim`, `/auth/password`, `/auth/backup`, `/invites/accept*`, and `/computers/connect`.

### 10.2 Phase 2 SQLite Additive Schema
```sql
CREATE TABLE IF NOT EXISTS users (
    id              TEXT PRIMARY KEY,          -- usr_<16hex>
    name            TEXT NOT NULL,
    role            TEXT NOT NULL,             -- owner | member | backup
    password_hash   TEXT NOT NULL DEFAULT '',  -- Argon2id PHC string or empty
    disabled_at     TEXT,
    created_at      TEXT NOT NULL,
    updated_at      TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS identities (
    id              TEXT PRIMARY KEY,
    user_id         TEXT NOT NULL,
    provider        TEXT NOT NULL,             -- github | google | microsoft
    subject         TEXT NOT NULL,             -- github: numeric id; google: sub; microsoft: "<tid>:<oid>" (NEVER email!)
    display_label   TEXT NOT NULL DEFAULT '',  -- optional handle/email for UI display only
    created_at      TEXT NOT NULL,
    UNIQUE (provider, subject)
);

CREATE TABLE IF NOT EXISTS web_sessions (
    id              TEXT PRIMARY KEY,          -- ses_<16hex>
    user_id         TEXT NOT NULL,
    token_hash      TEXT UNIQUE NOT NULL,      -- sha256(raw_cookie_token)
    device          TEXT NOT NULL DEFAULT '',  -- parsed browser/OS label
    address         TEXT NOT NULL DEFAULT '',  -- real caller IP
    created_at      TEXT NOT NULL,
    last_seen_at    TEXT NOT NULL,
    expires_at      TEXT NOT NULL,
    revoked_at      TEXT
);

CREATE TABLE IF NOT EXISTS project_members (
    project         TEXT NOT NULL,
    user_id         TEXT NOT NULL,
    scopes_json     TEXT NOT NULL,             -- reuses InviteScopes JSON
    added_by        TEXT NOT NULL DEFAULT '',
    created_at      TEXT NOT NULL,
    updated_at      TEXT NOT NULL,
    PRIMARY KEY (project, user_id)
);

CREATE TABLE IF NOT EXISTS auth_providers (
    id              TEXT PRIMARY KEY,          -- github | google | microsoft
    enabled         INTEGER NOT NULL DEFAULT 0,
    client_id       TEXT NOT NULL DEFAULT '',
    secret_enc      TEXT NOT NULL DEFAULT '',  -- sealed under master_key; NEVER returned raw
    tenant          TEXT NOT NULL DEFAULT '',  -- Microsoft Entra tenant ("common" or GUID)
    last_test_ok    INTEGER,
    last_test_at    TEXT,
    last_test_msg   TEXT NOT NULL DEFAULT '',
    updated_at      TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS computer_codes (
    id              TEXT PRIMARY KEY,
    code_hash       TEXT UNIQUE NOT NULL,      -- sha256(normalized_code)
    owner_user_id   TEXT NOT NULL,
    expires_at      TEXT NOT NULL,
    used_at         TEXT,
    created_at      TEXT NOT NULL
);
```

### 10.3 Setup Flow (Wave 1)
On first boot with zero `owner` rows, the Hub prints a one-time setup code (e.g. `K7QP-2M9X-4R8N`) to stdout/log.
- **`POST /api/v1/setup/claim`** — body `{code}` → `200 {"ok": true, "expires_in": 900}` + sets setup cookie. 5 wrong attempts triggers lockout (`429 ERR:RATE_LIMITED`). Returns `409 ERR:ALREADY_SET_UP` once an owner exists.
- **`POST /api/v1/setup/secrets`** *(requires setup cookie)* → `200 {"backup_password": "...", "recovery_key": "SKN-RK-..."}`. Calling again before `/setup/finish` rotates and voids the prior unconsumed pair (handles page reloads).
  - **Envelope Key Wrapping:** `recovery_key` **wraps** the Hub `master_key` (KEK -> DEK pattern) and is NEVER itself the database/file master key, allowing future recovery key rotation without re-encrypting the DB or files!
- **`POST /api/v1/setup/finish`** *(requires setup cookie)* — body `{recovery_key_end, name, password}` → `200 {"user": UserSummary}` + sets session cookie + clears setup cookie.
  - Validates `recovery_key_end` matches the last 6 non-hyphen characters (case-insensitive) of the active recovery key (`400 ERR:RECOVERY_KEY_MISMATCH` otherwise).
  - `password` minimum 12 chars, hashed with Argon2id. Creates both the `owner` user and the `backup` admin user (with `backup_password` hashed via Argon2id). GitHub/Google/Microsoft can be added immediately afterward in Settings.

### 10.4 Sign-In, OAuth & Local-Only GitHub Device Flow (Wave 1 + Wave 2)
- **`UserSummary`:** `{id, name, role: "owner" | "member" | "backup", identities: [{provider, label}], has_password: bool}`.
- **`POST /api/v1/auth/password`** — body `{name, password}` → `200 {"user": UserSummary}` + sets session cookie. Returns identical `401 ERR:INVALID_CREDENTIALS` (constant-time dummy Argon2id check) for unknown name OR wrong password.
- **`POST /api/v1/auth/backup`** — body `{password}` → `200 {"user": UserSummary}` + sets session cookie. By default (`backup_local_only = true`), requests from non-local IPs (anything outside loopback, RFC1918 LAN, or Tailscale `100.64.0.0/10`) are refused with **`403 ERR:BACKUP_LOCAL_ONLY`**.
- **`POST /api/v1/auth/sign-out`** → `204` + revokes current `web_sessions` row + clears session cookie.
- **`GET /api/v1/auth/:provider/start?return_to=/path[&flow=<id>]`** (`provider`: `github | google | microsoft`) → `302` redirect to provider with CSRF `state` + PKCE `S256` (+ OIDC `nonce` for Google/Microsoft). `return_to` MUST be a single-leading-slash relative path on this Hub (rejects `//`, `\`, schemes).
- **`GET /api/v1/auth/:provider/callback`** → Validates `state` & PKCE, exchanges code, verifies immutable subject (`github` numeric id, `google` `sub` with `email_verified=true`, `microsoft` `<tid>:<oid>` — **NEVER email**), and redirects to `return_to` on success or `/?sign_in_error=<CODE>` on failure.
  - **No open signup:** A stranger signing in via OAuth without an existing linked identity or active invite flow is refused (`/?sign_in_error=ERR:NOT_INVITED`).
- **`POST /api/v1/auth/github/device`** → `200 {"flow_id", "user_code", "verification_uri", "expires_in", "interval"}` + sets `skein_gh_flow` binding cookie.
  - **Public-Hub Phishing Guard (LOCKED):** Allowed ONLY when the Hub is private/LAN/Tailscale (`public_hub == false` and local/Tailscale caller). On any public HTTPS Hub, returns **`403 ERR:DEVICE_FLOW_LOCAL_ONLY`**; public Hubs use standard OAuth Authorization Code + PKCE (`/api/v1/auth/github/start`).
- **`POST /api/v1/auth/github/device/:flow_id`** *(must match `skein_gh_flow` cookie)* → `202 {"status": "pending", "interval": 5}` while waiting, then `200 {"user": UserSummary}` + sets session cookie once approved.

### 10.5 My Account (`/api/v1/me`) (Wave 1 + Wave 2)
- `GET /api/v1/me` → `200 {"user": UserSummary}`
- `PATCH /api/v1/me` — body `{name}` → `200 {"user": UserSummary}`
- `POST /api/v1/me/password` — body `{current?: string, new: string}` → `204` (`current` required if `has_password == true`; sets Argon2id hash and revokes other sessions optionally)
- `DELETE /api/v1/me/identities/:provider` → `204` (refuses removing the sole remaining sign-in method with **`409 ERR:LAST_SIGN_IN`**)
- `GET /api/v1/me/sessions` → `200 {"sessions": [{id, current: bool, device, address, created_at, last_seen_at}]}`
- `DELETE /api/v1/me/sessions/:id` → `204`
- `DELETE /api/v1/me/sessions` → `204` (revokes all sessions *except* current)
- `PUT /api/v1/me/background` — body: the bytes of a JPEG, PNG or WebP picture, 3 MB at most → `200 {"user": UserSummary}` with a new `background` version (`413 ERR:TOO_LARGE`, `415 ERR:NOT_A_PICTURE`; the type is read from the bytes, not from the header). Kept in the encrypted database.
- `GET /api/v1/me/background?v=<background>` → the picture, only ever the caller's own. `404` when none is chosen.
- `DELETE /api/v1/me/background` → `200 {"user": UserSummary}` without `background`.

### 10.6 Sign-In Providers Settings (Owner Only, Wave 2)
- `GET /api/v1/settings/sign-in` →
  `200 {"public_url": "...", "backup_local_only": true, "providers": [{id, name, enabled, mode: "oauth"|"device", client_id, tenant, secret_set: bool, return_url, needs_https: bool, last_test: {ok, at, message} | null}]}`
- `PUT /api/v1/settings/sign-in/:id` — body `{enabled, client_id, secret?: string, tenant?: string}` → `200 {"provider": ...}` (omitting `secret` keeps existing sealed secret; `secret` is NEVER returned in responses).
- `POST /api/v1/settings/sign-in/:id/test` → `200 {"url": "/api/v1/auth/:id/start?flow=..."}`. Completing the browser round-trip verifies provider credentials, updates `last_test`, signs **nobody** in, and redirects back to `/settings/sign-in?tested=:id`.

### 10.7 People & Fragment-Based Invites (Owner Only + Invite Accept, Wave 2)
- `GET /api/v1/people` → `200 {"people": [{id, name, role, projects: [{slug, scopes: InviteScopes}], last_seen_at}], "invites": [InviteRecord]}`
- `PATCH /api/v1/people/:id` — body `{projects: [{slug, scopes: InviteScopes}]}` → `200 {"person": ...}` (emits `people_updated`)
- `DELETE /api/v1/people/:id` → `204` (revokes all sessions + removes memberships; cannot delete self/owner; emits `people_updated`)
- Existing `POST /api/v1/projects/:p/invites` updated so `join_url` puts the token after `#` (`https://<hub>/join#<token>`), preventing proxy/referrer leaks.
- **`POST /api/v1/invites/accept`** — body `{token, name, password}` → `201 {"user": UserSummary, "project": "<slug>"}` + sets session cookie + grants `project_members` scopes from the invite.
- **`POST /api/v1/invites/accept/oauth`** — body `{token, provider}` → `200 {"url": "/api/v1/auth/:provider/start?flow=<opaque_flow_id>"}` (keeps the raw invite token strictly in a `POST` body and NEVER in any query string or proxy log!).

### 10.8 Connecting a Computer (`skein login <hub> <CODE>`, Wave 2)
Replaces manual `enroll` + `devices approve` + key copy-paste.
- **In the browser:** `skein login <hub>` without a code listens on `127.0.0.1:<port>` and opens `<hub>/connect-computer?port=<port>&state=<43 characters>&name=<computer>`. After signing in, one press asks `POST /computers/code` and goes to `http://127.0.0.1:<port>/?state=…&code=…&hub=<origin>`, or to `?state=…&refused=1`. The page never sends the code anywhere else, and the program only takes an answer with its own `state`. `auth.connect_page: true` in `GET /api/v1/info` says that a Hub has this page.
- **The last step of the setup:** `GET /api/v1/me` returns `choose_computer: true` for the owner until **`POST /api/v1/setup/computer-done`** *(owner)* → `204`. A restored Hub asks again, because no backup holds the keys of computers.
- **`device_fp`** is computed once, at the sign-in, and then read from `client.toml`. Computed again it can differ, because a Mac takes its name from the network.
- **`POST /api/v1/computers/code`** *(signed in)* → `201 {"code": "K7QP-2M9X", "expires_in": 600, "command": "skein login <hub_url> K7QP-2M9X"}` (single-use, 10-min TTL, Crockford Base32).
- **`POST /api/v1/computers/connect`** *(called by `skein login`, rate-limited)* — body `{code, name, os, public_nkey, device_fp?, agents?: string[], projects?: [{slug, can_edit: bool}]}` → `201 {"computer_id", "runner_id", "api_key", "wake_key", "nats_url?", "nats_token?", "hub_url", "owner_name", "is_member", "owner_key"}`. `is_member`: the Hub belongs to someone else, so the hooks on this computer only report from folders that were opened to it. `owner_key` (`host` or `user:<id>`) is what wakes call the person this computer belongs to; only their wakes may change files on it.
  - `skein login` saves credentials directly into the OS keychain (`0600` fallback on headless Linux) and writes `client.toml` / `runner.toml` without printing secrets to stdout.
  - Hub emits WS/SSE event **`computer_connected`** (`{computer_id, runner_id, name, os, owner}`) so the UI modal advances automatically.
  - When the Hub refuses a runner (401/403), `skein runner` prints the exact reason and remediation command and NEVER prints `"connected"`.
- **`GET /api/v1/computers`** → `200 {"computers": [{id, runner_id, name, os, owner, online: bool, last_seen_at, agents: string[], projects: [{slug, can_edit: bool}]}]}`.
  - **`can_edit` authority:** Always owned locally on the computer in `runner.toml` (asked during `skein login` / `skein runner init`, never modifiable from the Hub); Hub only displays what the computer reported.
- **`DELETE /api/v1/computers/:id`** → `204` (immediately revokes device `api_key` + `wake_key` + emits `computer_updated`).
- **Open agents keep listening (3.2).** `skein hook listen --runtime claude-code` runs beside an open Claude Code session. `skein install` sets it up for `SessionStart` and `Stop` as a background hook that can wake the session (`"asyncRewake": true`, `"timeout": 2000000`), and `skein runner restart`, which the installer runs after an update, adds it where Skein is connected already. It holds one call after the other: **`POST /api/v1/projects/:p/memory/hooks/listen`** with what every hook sends plus `"wait_secs"` (at most 50) → `200 {"listening": true, "pending_messages": [DeliveryRecord]}`, at once when something is there, otherwise when a message arrives or the time is over. The listener ticks each message off (`POST .../deliveries/:id/ack`), writes it to stderr and ends with exit code 2, which wakes the session, also while it is idle. Everything else ends it quietly. A Hub before 3.2 answers without `listening`, and the listener ends.
  - **What wakes an open session:** only what was sent to it by the person or with the key it belongs to (`owner_key`), as for the `stop` hook. What another person wrote never does: it comes with the owner's next prompt as one line, marked as information. A session that Skein started for somebody answers `"listening": false`.
  - **`from_your_person`** on a delivery, and `, your own person, checked by Skein` after the sender: the message was written in the Hub's own page by the account that the agent's computer belongs to, signed in with the session cookie (`message_deliveries.checked_person`, set by the Hub at `POST /send`). Nothing that comes with a key gets it, and the words are taken out of every other name and text. An answer with this mark counts like one typed into the app.
  - **Agents do not wake each other forever:** messages that came with a key wake an open session four times in a row. Then it is told once that Skein stops, and they wait for the next message of a person.
  - One listener for a session (`<hub>/listen/<hash of the session id>`, the newest stays), none inside a helper or an agent that Skein started, and none in a run that answers once and ends (`claude -p`, the Agent SDK: `CLAUDE_CODE_ENTRYPOINT` begins with `sdk`). Claude Code gives such a run no answer while a background hook is still waiting. The apps name themselves `claude-vscode` and `claude-desktop`, and there a waiting hook does no harm. `skein listen off` and `skein listen on` turn it off and on for a project on this computer. While a listener or an app's `board_wait` is waiting, `GET /api/v1/projects/:p/agents` has `"listening": true` for that agent, and a listening session counts as `awake`.
  - **`board_wait`** holds a call for 50 seconds (at most 55), over HTTP and in `skein mcp`. It hears what is for the agent and for everyone, not the agent's own posts, and an answer without messages has `"next"`: call it again. `initialize` tells an app that nothing can wake to open a watch on the board, and the connect prompt has the same as step 4.
  - **A worker no longer ends an agent as stuck while one of its tools runs:** `inactivity_timeout_secs` counts only when no tool is running, and a running tool may be quiet for three hours.
- **Working or idle (3.3).** `GET /api/v1/projects/:p/agents` has `"activity"` for an agent: `"working"`, `"idle"` or `"needs_ok"`. It is left out when the Hub does not know, and the Hub never guesses.
  - An open session says it through its hooks: `user-prompt`, `pre-tool` and `post-tool` mean working, `stop` and `session-start` mean idle, `session-end` forgets it. It only counts while the agent is `awake`, so a session that crashed stops being shown within a minute. Work that no hook confirmed for 30 minutes is not claimed any more.
  - An agent that Skein started: `conversation.state` (`working`, or `ready` as idle), while its worker is there. What its own hooks say goes before `ready`.
  - An app with only a link: `working` for 60 seconds after a call that is not `board_wait`. It is never called idle, `last_seen_at` says when it was heard last.
  - `needs_ok` while a question of that agent is open (`approvals`, status `pending`), before everything else.
  - The event `agents_updated` carries `"activity"` when it changes. The Hub keeps this in memory: after a restart it is empty until the next hook or call.
  - On the computer: `skein hook` writes the same into `<SKEIN_HOME>/doing/<hash of app, project and Hub>` (`{"doing": "working" | "idle" | "needs your OK", "at"}`), and `skein hub list --json` gives it as `here[].state` for an app that is open, where it said `open` before. The tray icon shows it. An older tray shows `open` for a state it does not know.
- **Model and effort (3.3).** What an agent runs with, where its program says so, and what Skein starts it with.
  - **Seen.** Every hook may carry `"model"` and `"effort"` (`skein hook` takes `model`, or `model.id`, and `effort.level` from what Claude Code gives it). `GET /api/v1/projects/:p/agents` then has `"model"` and `"effort"` for that agent, both left out when nobody said them. An app with only a link can name its model itself: `board_sync` and `board_post` take an optional `"model"`, and the instructions ask for it. Names are cut to 60 characters of letters, digits and ` ._:/-`.
  - **With a message.** A message an agent wrote has `"made": {"model", "effort", "helper"}`, each part only when the Hub knew it at that moment (`messages.made_json`). Messages of people have none. A project export does not carry it.
  - **Chosen, for agents that Skein starts.** `PUT /api/v1/runners/:runner_id/agents` also takes `"start_with": {"claude": {"model": "opus", "effort": "high"}}`, beside or instead of `"agents"`. Only the person whose computer it is, signed in to the Hub in a browser (`403 ERR:NOT_YOUR_COMPUTER` otherwise, also for the owner of the Hub and for every key). Only words from the list in `skein_core::models::choices`, which today has Claude alone (models `fable`, `opus`, `sonnet`, `haiku`; efforts `low`, `medium`, `high`, `xhigh`, `max`), and an empty word means "as the program decides": everything else is `400 ERR:BAD_REQUEST`. Stored in `agent_models (runner_id, runtime, model, effort)`, removed with the computer.
  - `GET /api/v1/computers` has `"start_with": [{"agent", "models", "efforts", "model", "effort"}]` for a computer whose worker is 3.3 or newer, and leaves it out otherwise.
  - **The start.** A wake handed to a worker from 3.3 on carries `"model"` and `"effort"`, and then they are part of what is signed (the bytes of before, followed by `["start with", model, effort]`). A wake without them is signed exactly as before 3.3, and an older worker never gets them, so old and new still understand each other. The worker puts only words from its own list in front of the program's options (`--model`, `--effort`): anything else is left out, and the agent starts as the program decides.
  - A session that a person opened cannot be changed from outside. The pages say where to do it (`/model` in Claude Code).
- **Helpers (3.3).** A helper (sub-agent) inside an agent is no agent of its own in Skein: no entry in the list of agents, no rights of its own. What it writes carries its kind as a mark, such as `explorer`.
  - **How the mark gets there.** Inside a helper Claude Code gives every hook `agent_id` and `agent_type`. For a call of `mcp__skein__board_post`, `task_claim_or_update`, `mem_save` or `scratch_put_get`, `skein hook pre-tool` answers with `{"hookSpecificOutput": {"hookEventName": "PreToolUse", "updatedInput": {…the input…, "helper": "<agent_type>"}}}`. It changes the input only and says nothing about the permission. A `helper` the call has already stays. Other programs and apps pass `"helper"` themselves: these tools take it, over HTTP and in `skein mcp`, and the instructions say so.
  - **Messages.** `POST /api/v1/projects/:p/messages` takes `"helper"`. The message then has `"made": {"helper": "explorer"}` beside model and effort.
  - **Tasks.** `POST /api/v1/projects/:p/tasks` and `PATCH .../tasks/:id` take `"helper"`. The task has `"helper"` for the helper that wrote it last, and loses it with the next write without one (`tasks.helper`).
  - **Memory.** Every hook from inside a helper carries `"helper"`, and `mem_save` takes it. The session keeps the kinds that worked in it (`sessions.helpers`, a handful at most, with `, ` between them), and `Origin` has them as `"helper"`: "Claude (helper: explorer) on dt, for Paul".
  - The mark is cut to 60 characters of letters, digits and ` ._:/-`, like a model's name. It is what the program says about itself and decides nothing.
- **Where a file came from (3.3).** `GET /api/v1/projects/:p/scratch` has, for a file an agent sent, `"from": {"agent", "computer", "person", "how", "helper"}` (the same shape as in the memory) and `"model"` when the agent's program said one. The computer and the person are those of the key the upload came with, never what the call says: a call can only name the agent (`uploader`), its id in the list of agents (`agent_id`, to look up the model) and its helper (`helper`), as query parameters of `POST .../scratch` and as `helper` in `scratch_put_get`. An app with only a link has no computer, `"how": "saved"`, and the name of its link as the person. A file a person added in the browser, and every file from before 3.3, has no `from`: the pages show `uploader` as before. Stored in `file_origins (handle, project, from_json, model)`, which a full backup carries. The row goes with the file, wherever that is deleted (a trigger on `scratch_objects`), and when a person adds the same file again in the browser: the page shows who put it there last. The name of a link is read from the agent's name only for a link's own key.
- **The name of the repo (3.3).** `GET /api/v1/projects/:p/git` has `"service"`, the place the repo lives at as its address tells it (`GitHub`, `GitLab`, `Bitbucket`, `Codeberg`, `Azure DevOps`, `Gitea`, `Forgejo`, or empty), and `"label"`, what the pages call it: the owner's own word, or `service`, or `Repo`. Only the host of the address counts, and a host with `gitlab`, `gitea` and so on in its name counts as that. The address in the project's settings goes before the one a computer reported. Project settings have `"repo_label"` (`PATCH .../settings`, one line, 24 characters at most, an empty word takes it away). `skein git sync` names a repo `group/project` for every host, not only GitHub. Skein still reads pull requests and checks only from GitHub: for other places the pages say so, and call them merge requests for GitLab.
- **The address in a prompt or a link (3.3).** Two rules, each in one place (`guest.rs`), and `tests/addresses.rs` runs every place through the cloud, a proxy, the home network, Tailscale and a stranger.
  - **For somebody outside** (`public_base`): the links for a friend (`join_url`, `connect_url`, the MCP address), the prompt a friend's agent fetches, the link for viewers, the command to connect a computer, the e-mail with an invitation. The address in the settings (`public_url`, at first `SKEIN_PUBLIC_URL`), and the address of the call only when none is set. A key for a friend still travels only over HTTPS or Tailscale (`ERR:HTTPS_REQUIRED`).
  - **For the person's own programs** (`own_base`): the prompt their agent fetches (`GET /connect`), the settings for a desktop app, the connect address in the list of agents, one-time links for files. The address of the call when it is a real address of this Hub: a `.local` or a `.ts.net` name, or an IP address or `localhost` when nothing says that a proxy was in between. A proxy shows by one of the headers it adds (`X-Forwarded-For` and the others in `access_shield::FORWARDING_HEADERS`) or by an `Origin` that is the address from the settings. A proxy that calls the Hub by a number and adds nothing, for a program without a browser, cannot be told apart. Otherwise, when the settings have an address: that one. So a proxy that calls the Hub by a name of its own (`hub.internal`, `skein:8787`), or that does not pass on `X-Forwarded-Proto`, no longer ends up in a prompt. Without an address in the settings the Hub can only use what the call says.
  - The address of a call comes from `Host` and `X-Forwarded-Proto`, as before, and is only ever given back to whoever made that call. Nothing that is stored or sent to somebody else is built from it once the settings have an address, and only the owner can make the Hub write a link for others.
  - The pages build what they show from the address in the browser, which is the one the person uses by definition.
- **Remove Skein (3.3).** `skein uninstall [--dry-run] [--yes] [--delete-data] [--force]` takes Skein off a computer. It lists what it found, asks once (`--yes`: does not ask, and without it a call that nobody can answer is refused), and never runs for an agent that Skein started.
  - It removes: the worker's service and its entry at login, the icon's entry at login and its running program, Skein's own entries in the settings of every AI tool `skein install` knows (`mcpServers.skein`, OpenCode's `mcp.servers.skein`, `[mcp_servers.skein]` in Codex and Grok, Antigravity's `skein-memory-and-git`, and in Claude Code's `settings.json` the hooks that end in `--runtime claude-code` and Skein's status line), and the program files next to the running `skein` with what an update left beside them. Everything else in those files and folders stays, and nothing is written into them that was not there (no `"hooks": null`; a group or an event that the person left empty stays as it is). A `skein` that was built from source (`target/debug`, `target/release`) stays where it is.
  - **A second installation** (its own `SKEIN_HOME`, so its worker and icon have names of their own) takes out of the AI tools only the entries, hooks and status line whose command names this very program file. The person's normal Skein keeps all of its own, and so does an entry that names no program (a link to a Hub). The normal installation takes out every Skein entry, as before.
  - **After the sign-out nothing ends the command halfway.** A step that fails (the service, the icon's entry at login, a file that cannot be deleted) is named at the end, everything else is still removed, and the command ends with an error code.
  - **`DELETE /api/v1/computers/me`** *(a computer's own key)* → `204`: the computer signs itself out, its key is revoked at once, and its agents' switches go with it. A key can only do this to itself: `404` for the Hub's own key, a link and a browser session. A Hub before 3.3 has no such route. `skein uninstall` calls it for every Hub the computer is signed in to, waits 10 seconds at most, and goes on when it fails, saying that the computer has to be removed in the Hub.
  - **Data** is asked about separately and kept unless the answer is yes (`--delete-data`). Only Skein's own names in `<SKEIN_HOME>` are ever deleted: `client.toml`, `runner.toml`, `runner.key`, `device.nk`, `metrics_cache.json`, `runner.log`, `worker.json`, `claude-for-others.json` and the folders `spool`, `listen`, `hubs`, `apps`, `doing`, `sessions`. A Hub that lives there (`<SKEIN_HOME>/hub`) and anything else in that folder stay, and the command says where the Hub is. It also says, in the list and in the question, that the Hub stops with the program and starts again once Skein is installed again.
  - **Windows** cannot delete a program that runs. Files that are in use are renamed to `<name>.old.<6 letters>`, and a hidden helper deletes them three seconds later. The folder is deleted only when it is empty then, and it leaves the user's `PATH` only when nothing but Skein's own program files (and `skein-tray.exe.WebView2`, the browser data of the icon's window, which goes too) was in it: a folder that other programs share (`SKEIN_INSTALL_DIR=C:\tools`) stays in the `PATH`, and the list and the last lines say so. No step of the helper can stop the next one. What an open AI tool still holds stays under its `.old` name, and the next installation clears it.
  - After a sign-out, connecting the same computer again gives one entry in the Hub, with every agent off.
- **Approvals from the chat (3.2).** `skein hook permission-request --runtime claude-code` is Claude Code's `PermissionRequest` hook (`"timeout": 660`). It sends the question to the Hub and waits for the answer. In an open session the normal question stays on screen in the app too, and whoever answers first counts (checked with Claude Code 2.1.358); the hook only asks the Hub when the question is still open after eight seconds. An agent that Skein started has no window, so the answer in the chat is the only one, and no answer within ten minutes is a no. It asks only when the person the computer belongs to started it and agents may change files in that project (`allow-edits`): a click never opens more than the owner set on the computer.
  - **`POST /api/v1/projects/:p/approvals`** *(the key of the agent's computer)* — `{session_id, agent_id, agent_name, agent_runtime, computer, tool, detail, started}` → `201 {"id", "expires_at_epoch"}`. `detail` is the exact command or file, never what is written into a file. Secrets are taken out, and it is sealed with the key of the project. The computer is taken from the key. An agent that works for somebody else, or a link, gets `403 ERR:FORBIDDEN`.
  - **`GET /api/v1/projects/:p/approvals`** → `{"approvals": [{id, agent_id, agent_name, computer, tool, detail, status, started, created_at, expires_at_epoch, mine}]}`, only those that still wait. `detail` is empty unless `mine`.
  - **`GET /api/v1/projects/:p/approvals/:id?wait=<=50`** *(only the computer that asked)* → `{"id", "status"}` with `pending`, `allowed`, `denied`, `expired` or `closed`, held until it changes.
  - **`POST /api/v1/projects/:p/approvals/:id`** — `{"allow": true|false}` → `200 {"id", "status"}`. Only the person whose computer the agent runs on, signed in with the session cookie of a browser: never a key, an invite or another member, and the owner of the Hub only for their own computers (`403 ERR:NOT_YOUR_COMPUTER`). The answer belongs to this one question and counts once: a second one, or one after its time, gets `409 ERR:ALREADY_ANSWERED`. There is no "always allow". Both answers go into the activity log (`approval.allow`, `approval.deny`). Emits `approval_updated`.
  - A later hook event of the same session (a tool that ran, the end of the turn, a new prompt) sets what it asked to `closed`: it was answered in the app.
- **Somebody else's messages and a person's agents (3.2).** An agent uses the tokens of the person whose computer it runs on. So a message of another person starts it only with their OK. It counts both ways: the owner of the Hub needs the OK of a member for that member's agents, too. Table `lending (project, person, mode)`, no row means `ask`.
  - **`ask`**: the wake gets the status `asking` and starts nothing until the person answers. Without an answer it ends after 24 hours as `failed`. **`allow`**: it starts. **`never`**: it ends at once as `failed` with a `result_note`. The message stays in the chat either way, and an open session may read it as information.
  - **A message to everyone is talk** (`POST /send` without a target): it starts the agents of whoever wrote it and those that were allowed already, and asks nobody, also when a computer connects later. `POST /wake` to all is a request for work and asks.
  - `GET /api/v1/projects/:p/agents` has `before_start` for each agent: `""` (a message of the caller starts it), `"ask"` or `"never"`.
  - **One place decides,** when a wake is made, when its owner says yes, and again when a worker fetches it: a message, the 20 second fallback, `POST /wake`, another agent, and work that waited for a computer. What a person's own messages and agents start is not asked about.
  - **`GET /api/v1/projects/:p/lending`** → `{"mode": "ask"|"allow"|"never", "asks": [{id, agent_id, agent, person, sender, text, conversation_id, created_at}], "lent": [{agent_id, person}]}`. `lent` is who may give which agent work for the session right now.
  - **`PUT /api/v1/projects/:p/lending`** `{"mode"}` → `{"mode"}`. **`POST /api/v1/projects/:p/lending/:id`** `{"answer": "once"|"session"|"no"}` → `{"messages": n}`. `session` covers what this person writes to this agent until the conversation ends, for eight hours at most, and everything of them that waits already. `POST .../agents/:agent_id/stop` by the person whose agent it is ends it earlier.
  - All three are only for the person themselves, signed in with the session cookie of a browser. A key, a link and everybody else get `403 ERR:NOT_YOUR_AGENT`, a second answer `409 ERR:ALREADY_ANSWERED`. A Hub in `open` mode has no accounts, so there nobody is somebody else. Emits `lending_updated` and `wake_updated`.
  - **Limit:** an app that is connected with only a link is not started by Skein, so nothing can be held back there. It gets `whose` and the instruction to ask.
- **Which agents a message may start (3.2).** A worker reports every agent its computer allows (`agents` in its check-in). On the Hub each of them is **off** until the owner of that computer turns it on, for each project: the table `agent_switches (runner_id, project, runtime, is_on)`, no row means off. A computer that is removed and connected again starts with every agent off. After the update to 3.2 everything is off once.
  - **`PUT /api/v1/runners/:runner_id/agents`** — body `{"project": "my-app", "agents": {"claude": true, "codex": false}}` → `200 {"runner_id", "project", "on": ["claude"]}`. Every agent named counts as decided. **On:** only the person whose computer it is, signed in with the session cookie of a browser. **Off:** also the owner of the Hub. A key of a computer or an agent, an invite and another member get `403 ERR:NOT_YOUR_COMPUTER` (or the `401`/`403` of the route), also for a computer of their own. A Hub in `open` mode has no accounts, so there everybody who reaches it may. An agent the computer does not have: `400 ERR:BAD_REQUEST`. A computer that does not work in the project: `404 ERR:NOT_FOUND`. Emits `agents_updated` and `computer_updated`, and writes `agents.switch` to the activity log.
  - **One place decides.** `GET /api/v1/projects/:p/runners` answers with `agents` (turned on in this project), `found` (everything the computer has), `undecided` (those of `found` nobody decided about) and `mine` (the caller may turn them on). The Hub reads this list for every way to start an agent: a message to Everyone or to one agent, the 20 second fallback, `POST /wake`, another agent, a guest, and work that waited for a computer. A start for an agent that is off ends at once as `failed` with a `result_note` that says so, and the message stays in the chat.
  - `GET /api/v1/projects/:p/agents` adds `turned_off`, `undecided` and `mine` to each agent, and `GET /api/v1/computers` adds `mine` and, for each project, `on: string[]`. A worker older than 3.2 needs no change.

### 10.9 Always-On SQLCipher Encryption, Key Custody, File Permissions & Export (Wave 3)
- **Full-DB Encryption (SQLCipher):** `rusqlite` built with `bundled-sqlcipher-vendored-openssl` (all 5 targets cross-compile verified; Windows links `-lbcrypt`; Docker build image includes `perl`). Encrypts every table, title, task, file name, and FTS5 index at rest while preserving full FTS5 search. Wrong key refuses to start.
- **NATS Storage Encryption:** Managed and Compose `nats-server` enable built-in JetStream file-store encryption (`store_key` derived/loaded outside `<data_dir>`).
- **Files Always Sealed:** Scratch & working files are always sealed with AES-256-GCM; the per-project on/off toggle is retired in favor of always-on encryption.
- **Master Key Outside Data Dir & `0600` Permissions:**
  - `master.key` lives outside `<data_dir>` (`SKEIN_KEY_DIR` or `<data_dir>/../keys/master.key`, mode `0600`).
  - From 3.0.2 on `admin.key`, `nats.token` and `nats-server.conf` lie beside it. The Hub moves them there at its start and deletes the old file only when the new one holds the same key. Where it cannot write, they stay in `<data_dir>`. Hubs that share a `SKEIN_KEY_DIR` share these keys.
  - Hub enforces `0600` permissions on `master.key`, `admin.key`, `skein.sqlite3`, `skein.sqlite3-wal`, `skein.sqlite3-shm` and `nats.token` on Unix.
- **Safe Plaintext -> SQLCipher Migration:** Existing plaintext databases are copied, converted via `sqlcipher_export`, row-count verified across all tables, and atomically swapped. The readable backup (`skein.sqlite3.plaintext.bak`, mode `0600`) is kept until explicitly deleted by the owner.
- **Endpoints:**
  - `GET /api/v1/settings/encryption` *(owner only)* → `200 {"key_outside_data": bool, "sqlcipher_active": bool, "nats_encrypted": bool, "recovery_key_at": "...", "plaintext_backup_present": bool, "move": {"state": "idle"|"running"|"done"|"failed", "done": 0, "total": 0}}`
  - `POST /api/v1/settings/encryption/recovery-key` *(owner only)* — body `{password}` → `200 {"recovery_key": "SKN-RK-..."}` (returned once; re-wraps `master_key` without re-encrypting DB/files!).
  - `POST /api/v1/settings/encryption/remove-plaintext` *(owner only)* — body `{confirm: true}` → `204` (securely removes `skein.sqlite3.plaintext.bak`).
  - `GET /api/v1/export` & `GET /api/v1/projects/:p/export` *(signed in)* → downloads a readable JSON/archive export strictly scoped to projects & scopes the caller may view.

### 10.10 Phase 2 Build Order (For Parallel Frontend/Backend Work)
1. **Wave 1:** `GET /api/v1/info` (minimal unauth + `auth`), `POST /api/v1/setup/{claim,secrets,finish}`, `POST /api/v1/auth/{password,backup,sign-out}`, `GET /api/v1/me`
2. **Wave 2:** `/api/v1/me/*`, `/api/v1/settings/sign-in*` + OAuth `/api/v1/auth/:provider/{start,callback}` + local-only `/api/v1/auth/github/device*`, `/api/v1/people*` + `/api/v1/invites/accept*`, `/api/v1/computers/{code,connect}` + `skein login` + local `can_edit`
3. **Wave 3:** SQLCipher full-DB encryption, NATS storage encryption, `master.key` outside data dir, `0600` perms, plaintext migration + `/api/v1/settings/encryption*`, `/api/v1/export`

### 10.11 New WS / SSE Events & Error Codes (Phase 2)
- **WS/SSE events:** `computer_connected` · `computer_updated` · `people_updated` · `encryption_updated` · `access_updated`
- **Error codes:** `ERR:AUTH_REQUIRED` (401) · `ERR:INVALID_CREDENTIALS` (401) · `ERR:SESSION_EXPIRED` (401) · `ERR:OWNER_REQUIRED` (403) · `ERR:ORIGIN_MISMATCH` (403) · `ERR:BACKUP_LOCAL_ONLY` (403) · `ERR:DEVICE_FLOW_LOCAL_ONLY` (403) · `ERR:NOT_INVITED` (403) · `ERR:IP_BLOCKED` (403) · `ERR:GEO_BLOCKED` (403) · `ERR:WARP_REQUIRED` (403) · `ERR:HUB_PAUSED` (503) · `ERR:LOCKOUT_GUARD` (400) · `ERR:ALREADY_SET_UP` (409) · `ERR:LAST_SIGN_IN` (409) · `ERR:RECOVERY_KEY_MISMATCH` (400) · `ERR:CODE_INVALID` (400) · `ERR:CODE_EXPIRED` (410) · `ERR:RATE_LIMITED` (429, includes `retry_after`)

### 10.12 Core-Unified Access Shield, Cloudflare Security API & 64 GB Storage Summary (Self-Host + Skein Cloud)
Built directly into `skein-hub` so Self-Hosted Hubs (especially behind free **Cloudflare Tunnel + Cloudflare WARP**) and Skein Cloud (`/dashboard`) share one engine with zero rework:
- **Real-Caller IP & Trusted Proxy Middleware:** Extracts caller IP from `CF-Connecting-IP` / `X-Forwarded-For` and country from `CF-IPCountry` ONLY when the TCP peer matches `trusted_proxies`. Enforces `access_mode` (`local_only | external | ip_allowlist | warp_only | paused`), `ip_blocklist` (wins), `ip_allowlist`, `geo_block_countries`, `geo_allow_countries`, automatic IP bans after repeated failed logins, and **Cloudflare Access / WARP JWT verification** (`Cf-Access-Jwt-Assertion` verified via RS256 against `https://<team_domain>/cdn-cgi/access/certs` JWKS + `aud` check). Home loopback is always exempt in `local_only`/`ip_allowlist` unless explicitly paused; `/healthz` remains reachable for container healthchecks. **`paused` means "only admins":** a signed-in `owner` or `backup` browser session keeps full access; members, link guests and every API key (the admin key too, agents carry it) get `503 ERR:HUB_PAUSED`, open `/ws` and `/runners/ws` lines are closed, and `/send` and `/wake` are refused so that no agent starts. Only the page itself, `/api/v1/info` and `/api/v1/auth/*` stay open. Switching it on without an owner session is refused with `ERR:LOCKOUT_GUARD`.
- **`GET /api/v1/settings/access`** *(owner only)* → `{deployment_mode, access_mode, public_url, trusted_proxies, caller_ip, caller_country, ip_allowlist, ip_blocklist, geo_allow_countries, geo_block_countries, auto_ban: {enabled, max_failures, window_secs, ban_secs}, cloudflare: {access_enabled, team_domain, aud, require_warp, tunnel_configured, zone_id, api_token_configured, security_level, min_tls_version, always_use_https, bot_fight_mode, browser_integrity_check, hsts_enabled, waf_rate_limit_enabled, last_sync_at, last_sync_ok, last_sync_message}, recently_blocked: [{ip, country, path, reason, at}]}`.
- **`PATCH /api/v1/settings/access`** *(owner only)* → updates any subset of fields above (write-only `cloudflare.api_token` stored sealed under `master_key`, never returned raw). Refuses changes that would lock out the caller's own current IP (`400 ERR:LOCKOUT_GUARD`) unless `force: true`. Emits `access_updated`.
- **`POST /api/v1/settings/access/unblock`** *(owner only)* — body `{ip, add_to_allowlist?: bool}` → removes IP from blocklist/auto-ban and optionally adds to `ip_allowlist`.
- **`GET /api/v1/settings/access/export`** & **`POST /api/v1/settings/access/import`** *(owner only)* → exports/imports portable JSON security profile (excluding secret tokens) for GUI templates or backup/clone.
- **`POST /api/v1/settings/access/cloudflare/sync`** & **`POST /api/v1/settings/access/cloudflare/import`** *(owner only)* → pushes or imports live Cloudflare Zone security settings (`security_level`, `min_tls_version`, `always_use_https`, `browser_check`, HSTS `security_header`) via the Cloudflare REST API when a scoped CF API token + `zone_id` is configured.
- **`GET /api/v1/storage/summary`** *(owner only)* → `{max_bytes, used_bytes, file_bytes, overflow_bytes, projects: [{slug, file_bytes, overflow_bytes, file_count, overflow_count}]}` (supports `64 GiB+` quotas cleanly across Self-Host disk and Skein Cloud R2).
- **`POST /api/v1/storage/purge-overflow`** *(owner only)* → reclaims all `kind = 'overflow'` cache objects while leaving durable `kind = 'file'` working files 100% untouched.

---

## 11. v3.0 Phase 3 — Remote Runner WebSockets, Proxy Self-Test, SMTP Invites, File-Overlap Warnings & Streamer Viewer Mode (LOCKED CONTRACT)

### 11.1 Outbound Remote Runner WebSocket (`GET /api/v1/runners/ws`)
Replaces 12s HTTP polling for remote/cloud/tunnelled runners (`Cloudflare Tunnel + WARP`, `BunkerWeb`, `Caddy`, `Skein Cloud`) with instant (<50ms) outbound push while keeping NATS 100% internal:
- Authenticated with `X-Skein-Key` + `X-Device-FP` headers (identical to `POST /api/v1/runners/heartbeat`; obeys the exact same member project walls and `runner_id` ownership checks!).
- Client -> Hub JSON frames:
  - `{"type": "hello", "runner_id", "name", "os", "device_fp", "projects", "projects_meta", "agents", "status": "started"|"online"}`
  - `{"type": "heartbeat", "status": "online"|"busy", "projects"?, "projects_meta"?, "agents"?}`. When its projects change, the runner sends a new `hello`.
- Hub -> Client JSON frames:
  - `{"type": "welcome", "runner": WakeRunner}`
  - `{"type": "wake", "frame": SignedWakeFrame}` (instant push on `/send`, `/wake`, or 20s fallback!)
  - `{"type": "command", "frame": SignedRunnerCommand}` (instant push on `Stop` / `Start fresh`!)
- Hub sends WebSocket `Ping` frames every **30 seconds** (stays inside Cloudflare Proxy ~100s idle window); `skein runner start` auto-connects via `wss://` (or `ws://`) with exponential backoff + HTTP heartbeat fallback.

### 11.2 Named Proxy Mode, Proxy & Public URL Self-Tests & `skein ip-rules off`
- `AccessPolicy` adds `proxy_mode: "none" | "cloudflare_tunnel" | "bunkerweb" | "caddy" | "custom"` (surfaced in `GET`/`PATCH /api/v1/settings/access`).
- **`POST /api/v1/settings/access/test-proxy`** *(owner only)* → `{ok, peer_ip, caller_ip, caller_country, via_trusted_proxy, hidden_by_proxy, is_https, ip_rules_safe: bool, warnings: string[], presets: {cloudflare_tunnel, bunkerweb, caddy}}`. Refuses to mark `ip_rules_safe: true` if `hidden_by_proxy` is true (e.g. Docker Desktop NAT or untrusted proxy hiding real caller IPs).
- **`POST /api/v1/settings/access/test-public`** *(owner only)* — body `{public_url?: string}` → live reachability check against `{public_url}/healthz`, returning `{ok, step: "ok"|"invalid_url"|"https_required"|"dns_failed"|"tls_failed"|"unreachable"|"wrong_service", latency_ms, detail, sharing_ready: bool}`.
- **Emergency server CLI:** `skein ip-rules off [--data-dir <dir>]` resets `access_mode = "external"`, clears IP/geo lists and disables WARP-only gate. The rules are in `hub_settings` in the database, so it needs the Hub's main key.

### 11.3 SMTP Email Settings & One-Time Invite Emails
- **`GET /api/v1/settings/email`** *(owner only)* → `{enabled, host, port, security: "starttls"|"tls"|"none", username, password_set: bool, from_address, from_name, last_test: {ok, at, message} | null}`
- **`PUT /api/v1/settings/email`** *(owner only)* — body `{enabled, host, port, security, username, password?: string, from_address, from_name}` (omitting `password` preserves existing sealed secret; `""` clears it; never returned raw).
- **`POST /api/v1/settings/email/test`** *(owner only)* — body `{to: "user@example.com"}` → `{ok, message, last_test}`.
- **`POST /api/v1/projects/:p/invites`** accepts optional `email?: string`; when present and SMTP is enabled, sends a one-time invite email carrying ONLY the `/join#<token>` link (never a password!) and includes `email_sent: bool` and optional `email_error: string` in the `201` response.

### 11.4 Pre-Edit File-Overlap Warning ("Vibe-Coding with Friends")
- **`GET /api/v1/projects/:p/overlaps?files=a.rs,b.rs&since_mins=30&exclude_agent=...`** *(board read scope)* → `{overlaps: [{file, agent_name, agent_id, computer, last_touched_at, mins_ago, branch, unpushed: bool, warning}]}`.
- Surfaced automatically in `skein hook pre-tool` (`PreToolUse` on Write/Edit tools -> non-blocking `additionalContext` warning) and in MCP `git_status` so builders and agents know immediately before editing a file another teammate just modified!

### 11.5 Viewer Link for Streams
- **`GET /api/v1/projects/:p/viewer`** & **`PATCH /api/v1/projects/:p/viewer`** *(owner only)* — body `{enabled?, delay_secs?, show_work?, show_files?, streamer_safe_mode?, rotate_token?, start_over?}` → `{project, enabled, delay_secs, show_work, show_files, streamer_safe_mode, token_prefix, started_at, watch_url?, token?}` (`token` returned once on first enable or `rotate_token: true`; `delay_secs` default `45`, range `0..300`; `show_work` & `show_files` default `false`).
  - `started_at` is set when the link goes from off to on and by `start_over: true`. Viewers never see anything from before it. The link itself stays the same when it is switched off and on; only `rotate_token` makes a new one and ends the old one.
  - Switching it on or off, or `show_work` while it is on, posts a system line in the project's chat, so everybody in the project knows.
  - `streamer_safe_mode` is stored but changes nothing: the filter is always on.
- **`GET /api/v1/watch/snapshot`** with the link's code in the `X-Skein-Watch` header, never in the address (public read-only) → returns `200` with **`Cache-Control: no-store`**, an `ETag`, and `304` without a body when `If-None-Match` names that tag, and `{project_name, delay_secs, generated_at, agents: [{display_name, runtime, working: bool}], messages: [{id, sender, sender_type, text, created_at}], files?: [{filename, raw_bytes, created_at}], activity?: [{wake_id, agent, steps: [{n, kind, tool, text, done, at}]}]}`. `401 ERR:WATCH_INVALID` when the link is off, wrong or replaced.
  - Messages are the newest 100 of the chat between `started_at` and `now - delay_secs`, without system lines and without messages that were moved into a file. Steps and files follow the same two times.
  - Taken out everywhere: known kinds of keys, home folders, email addresses, IP addresses, and the computer behind a name. No filter catches everything. Memory is never in it.
  - With the token in the address the answer is `Cache-Control: public, max-age=3, s-maxage=3`, with the header `X-Skein-Watch` it is `no-store`, because the address says nothing about whose link it is. The Hub makes the answer at most once every 3 seconds per project.
- **`GET /watch#<token>`** *(public)* is the page for viewers. A browser does not send the part after `#`; the page sends it as `X-Skein-Watch`.
