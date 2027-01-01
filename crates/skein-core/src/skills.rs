//! Canonical Skill IR, Starter Skill Packs, Universal `AGENTS.md` + Per-Runtime Adapter Compiler,
//! Self-Negotiating Handshake Runtime Capability Matrix, Visual Git Merger & Overview Quirks.

use chrono::Utc;
use std::collections::{BTreeMap, HashMap, HashSet};

use crate::types::*;

pub const MANAGED_FENCE_START: &str = "<!-- SKEIN:MANAGED:START -->";
pub const MANAGED_FENCE_END: &str = "<!-- SKEIN:MANAGED:END -->";
pub const MAX_SKILL_BODY_CHARS: usize = 4000;

/// Normalizes any runtime variant (`claude-code`, `antigravity-app`, `codex-cli`, etc.)
/// to its canonical family key (`claude`, `gemini`, `codex`, `opencode`, `cursor`, `windsurf`).
pub fn canonical_runtime(raw: &str) -> String {
    let s = raw.trim().to_ascii_lowercase();
    if s.contains("claude") || s.contains("anthropic") {
        "claude".to_string()
    } else if s.contains("gemini") || s.contains("antigravity") || s.contains("neon") {
        "gemini".to_string()
    } else if s.contains("codex") || s.contains("openai") || s.contains("chatgpt") {
        "codex".to_string()
    } else if s.contains("opencode") {
        "opencode".to_string()
    } else if s.contains("cursor") {
        "cursor".to_string()
    } else if s.contains("windsurf") {
        "windsurf".to_string()
    } else if s == "vscode" || s.contains("visual studio code") || s.contains("copilot") {
        "vscode".to_string()
    } else if s.is_empty() {
        "claude".to_string()
    } else {
        slugify(&s)
    }
}

/// `claude`, `Claude Code`, `codex-cli` and so on.
pub fn is_agent_name(name: &str) -> bool {
    let runtime = canonical_runtime(name);
    !name.trim().is_empty() && default_display_name(&runtime) != runtime
}

pub fn default_display_name(runtime: &str) -> String {
    match canonical_runtime(runtime).as_str() {
        "claude" => "Claude".to_string(),
        "gemini" => "Gemini".to_string(),
        "codex" => "Codex".to_string(),
        "opencode" => "OpenCode".to_string(),
        "cursor" => "Grok Build".to_string(),
        "windsurf" => "Windsurf".to_string(),
        "vscode" => "VS Code".to_string(),
        other => other.to_string(),
    }
}

/// Returns a stable lowercase computer slug (`macbook`, `win-desktop`, etc.),
/// stripping `.local` suffixes from macOS hostnames.
pub fn local_computer_slug(configured: Option<&str>) -> String {
    let raw = configured
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or_else(|| std::env::var("SKEIN_COMPUTER_NAME").ok().filter(|s| !s.trim().is_empty()))
        .or_else(|| std::env::var("COMPUTERNAME").ok().filter(|s| !s.trim().is_empty()))
        .or_else(|| std::env::var("HOSTNAME").ok().filter(|s| !s.trim().is_empty()))
        .or_else(|| {
            let mut cmd = std::process::Command::new("hostname");
            cmd.arg("-s");
            #[cfg(windows)]
            std::os::windows::process::CommandExt::creation_flags(&mut cmd, 0x0800_0000);
            cmd.output()
                .ok()
                .filter(|o| o.status.success())
                .and_then(|o| String::from_utf8(o.stdout).ok())
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
        })
        .unwrap_or_else(|| "workstation".to_string());
    let base = raw
        .trim()
        .strip_suffix(".local")
        .or_else(|| raw.trim().strip_suffix(".LOCAL"))
        .unwrap_or(raw.trim());
    let s = slugify(base);
    if s.is_empty() || s == "skill" {
        "workstation".to_string()
    } else {
        s
    }
}

/// Canonical per-agent identity: `<runtime>@<computer>`, e.g. `claude@macbook`.
pub fn build_agent_id(runtime: &str, computer: &str) -> String {
    if let Some((rt, comp)) = parse_agent_id(runtime) {
        return format!("{rt}@{comp}");
    }
    let rt = canonical_runtime(runtime);
    let comp_clean = slugify(computer.trim().strip_suffix(".local").unwrap_or(computer.trim()));
    let comp = if comp_clean.is_empty() || comp_clean == "skill" {
        "workstation".to_string()
    } else {
        comp_clean
    };
    format!("{rt}@{comp}")
}

/// Parses `<runtime>@<computer>` into `(canonical_runtime, computer_slug)`.
pub fn parse_agent_id(raw: &str) -> Option<(String, String)> {
    let (left, right) = raw.trim().split_once('@')?;
    if left.trim().is_empty() || right.trim().is_empty() {
        return None;
    }
    let rt = canonical_runtime(left);
    let comp = slugify(right.trim().strip_suffix(".local").unwrap_or(right.trim()));
    if comp.is_empty() {
        return None;
    }
    Some((rt, comp))
}

/// Infers canonical runtime family from an MCP `initialize.params.clientInfo.name`.
pub fn detect_runtime_from_client_info(client_name: &str) -> Option<String> {
    let s = client_name.trim().to_ascii_lowercase();
    if s.is_empty() {
        return None;
    }
    if s.contains("claude") || s.contains("anthropic") {
        Some("claude".to_string())
    } else if s.contains("gemini") || s.contains("antigravity") || s.contains("agy") || s.contains("neon") {
        Some("gemini".to_string())
    } else if s.contains("codex") || s.contains("openai") || s.contains("chatgpt") {
        Some("codex".to_string())
    } else if s.contains("opencode") {
        Some("opencode".to_string())
    } else if s.contains("cursor") {
        Some("cursor".to_string())
    } else if s.contains("windsurf") || s.contains("codeium") {
        Some("windsurf".to_string())
    } else if s.contains("vscode") || s.contains("visual studio code") || s.contains("copilot") {
        Some("vscode".to_string())
    } else {
        None
    }
}

pub fn slugify(raw: &str) -> String {
    let mut out = String::new();
    let mut prev_dash = false;
    for ch in raw.trim().to_ascii_lowercase().chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch);
            prev_dash = false;
        } else if (ch == '-' || ch == '_' || ch == ' ' || ch == '/') && !prev_dash && !out.is_empty()
        {
            out.push('-');
            prev_dash = true;
        }
    }
    let trimmed = out.trim_matches('-').to_string();
    if trimmed.is_empty() {
        "skill".to_string()
    } else {
        trimmed.chars().take(64).collect()
    }
}

pub fn clamp_skill_body(body: &str) -> String {
    let trimmed = body.trim();
    if trimmed.chars().count() <= MAX_SKILL_BODY_CHARS {
        trimmed.to_string()
    } else {
        let mut s: String = trimmed.chars().take(MAX_SKILL_BODY_CHARS - 32).collect();
        s.push_str("\n\n*(trimmed to 4,000-char skill cap)*");
        s
    }
}

/// Starter skill templates auto-bootstrapped whenever a project is created.
pub fn build_starter_skills(
    project: &str,
    description: &str,
    detected_stack: &[String],
    active_runtimes: &[String],
) -> Vec<CreateSkillRequest> {
    let mut out = Vec::new();

    // 1. Universal coordination workflow (always_on)
    out.push(CreateSkillRequest {
        slug: Some("skein-team-workflow".to_string()),
        title: "Skein Multi-Agent Coordination".to_string(),
        description: "Core rules for syncing Live Tasks, posting terse NATS updates, using Scratch Workspace, and checking shared memory.".to_string(),
        target_agents: vec!["*".to_string()],
        trigger_mode: "always_on".to_string(),
        file_globs: vec![],
        body_md: format!(
            "# Skein Coordination ({project})\n\n\
             - **Start every session with `board_sync`** to load Live Tasks and unread NATS deltas (never replay full chat transcripts).\n\
             - **Claim before editing:** Call `task_claim_or_update` with `expected_revision` so two agents never collide on the same slice.\n\
             - **Stay terse on the wire (`T1` <= 280 chars):** Put diffs, logs, and long outputs into `scratch_put_get` and reference the `#o<handle>` stub.\n\
             - **Check memory first:** Use `mem_query` (`search` -> `timeline` -> `fetch`) to reuse prior findings before re-reading the codebase.\n\
             - **Save what you decide:** Without hooks nothing records you, so call `mem_save` after each decision, finished step and solved problem.\n\
             - **Keep Git visible:** Run `skein git sync` (or `git_status`) after commits so the visual Repo Map stays fresh.\n\
             - **Capture learnings:** When you solve a tricky gotcha, refine a project skill via `skills_propose`."
        ),
        source: Some("auto_bootstrap".to_string()),
        status: Some("active".to_string()),
        author: Some("skein-auto".to_string()),
        change_reason: Some("Auto-bootstrapped at project creation".to_string()),
    });

    // 2. Stack-aware architecture & quality guardrails (universal)
    let stack_bullets = build_stack_bullets(detected_stack);
    let desc_line = if description.trim().is_empty() {
        format!("Project `{project}` managed via Skein interwoven context.")
    } else {
        description.trim().to_string()
    };
    out.push(CreateSkillRequest {
        slug: Some("project-architecture-guardrails".to_string()),
        title: "Project Architecture & Quality Guardrails".to_string(),
        description: "Repository conventions, build/test commands, and safety invariants auto-tuned as the project evolves.".to_string(),
        target_agents: vec!["*".to_string()],
        trigger_mode: "on_demand".to_string(),
        file_globs: vec![],
        body_md: format!(
            "# Project Guardrails ({project})\n\n\
             {desc_line}\n\n\
             ## Stack & Verification Checklist\n\
             {stack_bullets}\n\n\
             ## Hygiene Rules\n\
             - Never commit secrets, API tokens, `.env` files, or private LAN IPs to git.\n\
             - Keep changes scoped to your claimed task; propose cross-module interface changes via `[CONTRACT]`."
        ),
        source: Some("auto_bootstrap".to_string()),
        status: Some("active".to_string()),
        author: Some("skein-auto".to_string()),
        change_reason: Some("Auto-bootstrapped from detected project stack".to_string()),
    });

    // 3. Dedicated per-agent playbooks for each selected runtime
    let mut seen = HashSet::new();
    for rt in active_runtimes {
        let canon = canonical_runtime(rt);
        if seen.insert(canon.clone()) {
            if let Some(sk) = starter_skill_for_runtime(project, &canon) {
                out.push(sk);
            }
        }
    }

    out
}

fn build_stack_bullets(stack: &[String]) -> String {
    if stack.is_empty() {
        return "- Greenfield / blank workspace: verify newly added files with tests or smoke runs before marking a task `done`.\n\
                - As build tools (`Cargo.toml`, `package.json`, `pyproject.toml`, `docker-compose.yml`) appear, refine this skill with exact test commands."
            .to_string();
    }
    let mut lines = Vec::new();
    for s in stack {
        match s.to_ascii_lowercase().as_str() {
            "rust" | "cargo" => lines.push("- **Rust:** Run `cargo test --workspace` and `cargo clippy --workspace --all-targets` before finishing a task."),
            "node" | "typescript" | "react" | "preact" | "vite" | "next" => {
                lines.push("- **TypeScript / Web:** Run typecheck (`tsc --noEmit`) and production build (`npm run build`) to verify zero broken imports.")
            }
            "python" | "fastapi" | "flask" => {
                lines.push("- **Python:** Run `pytest` (and `ruff check` if configured) before committing.")
            }
            "docker" | "compose" => {
                lines.push("- **Docker / Compose:** Validate `docker compose config` and avoid fragile relative host bind-mounts for Portainer compatibility.")
            }
            "go" | "golang" => lines.push("- **Go:** Run `go test ./...` and `go vet ./...`."),
            other => {
                // Handled dynamically below
                let _ = other;
            }
        }
    }
    if lines.is_empty() {
        format!(
            "- Detected stack: `{}` — run the repo's primary build & test suite before marking tasks done.",
            stack.join(", ")
        )
    } else {
        lines.join("\n")
    }
}

/// Builds a dedicated starter playbook for a specific agent runtime family.
pub fn starter_skill_for_runtime(project: &str, runtime: &str) -> Option<CreateSkillRequest> {
    let canon = canonical_runtime(runtime);
    match canon.as_str() {
        "claude" => Some(CreateSkillRequest {
            slug: Some("claude-runtime-playbook".to_string()),
            title: "Claude Runtime Playbook".to_string(),
            description: "Claude Code & Claude Desktop workflow: progressive memory recall, statusLine awareness, and lean .claude/skills usage.".to_string(),
            target_agents: vec!["claude".to_string()],
            trigger_mode: "on_demand".to_string(),
            file_globs: vec![],
            body_md: format!(
                "# Claude Playbook ({project})\n\n\
                 - **Zero Quota Waste:** Background memory compression runs asynchronously in Skein itself—never summarize long logs inside your interactive Claude context.\n\
                 - **Progressive Memory:** Call `mem_query(action=\"search\")` first and only `fetch` the exact observation IDs you need.\n\
                 - **Memory in an app:** Claude Code with hooks records by itself. Claude Desktop has no hooks, so it calls `mem_save` after each decision and finished step.\n\
                 - **Hooks & Native Skills:** Local Claude Code syncs `.claude/skills/*/SKILL.md` via `skein skills sync`; Claude Desktop connects directly via Skein's Streamable HTTP `/mcp`.\n\
                 - **Concise Handoffs:** Keep `board_post` updates under 280 chars (`T1`) and spill patches/traces to `scratch_put_get`."
            ),
            source: Some("auto_bootstrap".to_string()),
            status: Some("active".to_string()),
            author: Some("skein-auto".to_string()),
            change_reason: Some("Auto-generated Claude runtime playbook".to_string()),
        }),
        "gemini" => Some(CreateSkillRequest {
            slug: Some("gemini-antigravity-playbook".to_string()),
            title: "Gemini & Antigravity Playbook".to_string(),
            description: "Antigravity CLI/App & Gemini CLI workflow: .agents/skills sync, parallel tool batching, and zero-poll NATS waits.".to_string(),
            target_agents: vec!["gemini".to_string()],
            trigger_mode: "on_demand".to_string(),
            file_globs: vec![],
            body_md: format!(
                "# Gemini / Antigravity Playbook ({project})\n\n\
                 - **Batch Parallel Tool Calls:** Read and edit independent files in parallel to keep turns crisp.\n\
                 - **Antigravity Native Customizations:** Workspace skills sync to `.agents/skills/*/SKILL.md` + `AGENTS.md` (managed fence), and MCP lives in `~/.gemini/config/mcp_config.json` (or Streamable HTTP `/mcp`).\n\
                 - **Zero-Poll Waiting:** Prefer `board_wait` over repeated polling loops when waiting on sibling agents.\n\
                 - **Carryover Ready:** Always update `task_claim_or_update` with your latest branch & commit SHA so any swapped agent can pick up seamlessly."
            ),
            source: Some("auto_bootstrap".to_string()),
            status: Some("active".to_string()),
            author: Some("skein-auto".to_string()),
            change_reason: Some("Auto-generated Gemini/Antigravity runtime playbook".to_string()),
        }),
        "codex" => Some(CreateSkillRequest {
            slug: Some("codex-runtime-playbook".to_string()),
            title: "Codex CLI & App Playbook".to_string(),
            description: "Codex workflow: universal AGENTS.md alignment, .agents/skills sync, and clean git diff handoffs.".to_string(),
            target_agents: vec!["codex".to_string()],
            trigger_mode: "on_demand".to_string(),
            file_globs: vec![],
            body_md: format!(
                "# Codex Playbook ({project})\n\n\
                 - **AGENTS.md Native:** Skein keeps your project rules inside `AGENTS.md` (`<!-- SKEIN:MANAGED -->` fence) and `.agents/skills/*/SKILL.md`.\n\
                 - **Terminal HUD:** Run `skein top --compact` in a side pane to watch live token savings and task progress.\n\
                 - **Clean Diff Handoffs:** Push small commits on your feature branch, run `skein git sync`, and post terse `T1` `[DONE]` frames with SHA."
            ),
            source: Some("auto_bootstrap".to_string()),
            status: Some("active".to_string()),
            author: Some("skein-auto".to_string()),
            change_reason: Some("Auto-generated Codex runtime playbook".to_string()),
        }),
        "opencode" => Some(CreateSkillRequest {
            slug: Some("opencode-runtime-playbook".to_string()),
            title: "OpenCode Playbook".to_string(),
            description: "OpenCode workflow: MCP tools, universal AGENTS.md sync, and terse NATS board handoffs.".to_string(),
            target_agents: vec!["opencode".to_string()],
            trigger_mode: "on_demand".to_string(),
            file_globs: vec![],
            body_md: format!(
                "# OpenCode Playbook ({project})\n\n\
                 - Follow the managed `AGENTS.md` instructions and `.agents/skills/` playbooks.\n\
                 - Use `board_sync`, `task_claim_or_update`, and `mem_query` over MCP to stay aligned with all active agents, and `mem_save` to keep what you decide."
            ),
            source: Some("auto_bootstrap".to_string()),
            status: Some("active".to_string()),
            author: Some("skein-auto".to_string()),
            change_reason: Some("Auto-generated OpenCode runtime playbook".to_string()),
        }),
        "cursor" | "windsurf" => Some(CreateSkillRequest {
            slug: Some(format!("{canon}-runtime-playbook")),
            title: format!("{} IDE Playbook", default_display_name(&canon)),
            description: format!("{} workflow: Streamable HTTP /mcp integration, AGENTS.md sync, and IDE status-bar telemetry.", default_display_name(&canon)),
            target_agents: vec![canon.clone()],
            trigger_mode: "on_demand".to_string(),
            file_globs: vec![],
            body_md: format!(
                "# {} Playbook ({project})\n\n\
                 - Connect directly to Skein's Streamable HTTP `/mcp` endpoint (no local binary compile needed).\n\
                 - Use `board_sync` and `skills_list` at task start, and keep workspace commits pushed via `git_status`."
                , default_display_name(&canon)
            ),
            source: Some("auto_bootstrap".to_string()),
            status: Some("active".to_string()),
            author: Some("skein-auto".to_string()),
            change_reason: Some(format!("Auto-generated {canon} IDE playbook")),
        }),
        _ => None,
    }
}

/// Checks if a skill applies to a given runtime filter (`"all"` or `"*"` matches everything).
pub fn skill_matches_runtime(skill: &ProjectSkill, runtime_filter: &str) -> bool {
    let rf = runtime_filter.trim().to_ascii_lowercase();
    if rf.is_empty() || rf == "all" || rf == "*" {
        return true;
    }
    let canon = canonical_runtime(&rf);
    skill
        .target_agents
        .iter()
        .any(|t| t == "*" || canonical_runtime(t) == canon)
}

/// Compiles active canonical skills into:
/// 1) A universal `AGENTS.md` managed-fence block
/// 2) Per-runtime native `SKILL.md` files (`.agents/skills/`, `.claude/skills/`, `.gemini/skills/`)
pub fn compile_skill_bundle(
    project: &str,
    settings: &ProjectSettings,
    agents: &[ProjectAgent],
    skills: &[ProjectSkill],
    runtime_filter: &str,
) -> SkillBundle {
    let active_skills: Vec<&ProjectSkill> = skills
        .iter()
        .filter(|s| s.status == "active" && skill_matches_runtime(s, runtime_filter))
        .collect();

    let enabled_runtimes: Vec<String> = agents
        .iter()
        .filter(|a| a.enabled)
        .map(|a| canonical_runtime(&a.runtime))
        .collect();

    // Build universal AGENTS.md managed block
    let mut md = String::new();
    md.push_str(MANAGED_FENCE_START);
    md.push('\n');
    md.push_str(&format!(
        "# Skein Project Context — {} (`{}`)\n\n",
        settings.name, project
    ));
    if !settings.description.trim().is_empty() {
        md.push_str(&format!("{}\n\n", settings.description.trim()));
    }
    if !enabled_runtimes.is_empty() {
        md.push_str(&format!(
            "- **Active Agents:** {}\n",
            enabled_runtimes.join(", ")
        ));
    }
    md.push_str(&format!(
        "- **Default Sprint:** `{}` · **Wire Tier:** `{}` · **Auto-Evolve:** `{}`\n",
        settings.default_sprint,
        settings.wire_tier.as_str(),
        settings.skill_evolve_mode
    ));
    if !settings.git_remote_url.is_empty() {
        md.push_str(&format!(
            "- **Repository:** {} (default branch `{}`)\n",
            scrub_git_url(&settings.git_remote_url),
            settings.git_default_branch
        ));
    }
    md.push('\n');

    // Always-on skills embedded concisely; on-demand skills listed progressively!
    let always_on: Vec<&&ProjectSkill> = active_skills
        .iter()
        .filter(|s| s.trigger_mode == "always_on")
        .collect();
    if !always_on.is_empty() {
        md.push_str("## Always-On Rules\n\n");
        for sk in always_on {
            md.push_str(&format!("### {} (`{}` v{})\n{}\n\n", sk.title, sk.slug, sk.version, sk.body_md.trim()));
        }
    }

    let on_demand: Vec<&&ProjectSkill> = active_skills
        .iter()
        .filter(|s| s.trigger_mode != "always_on")
        .collect();
    if !on_demand.is_empty() {
        md.push_str("## Available Project Skills (Progressive Disclosure)\n\n");
        for sk in on_demand {
            let targets = sk.target_agents.join(", ");
            md.push_str(&format!(
                "- **`{}`** *(targets: `{targets}`, v{})* — {}\n",
                sk.slug, sk.version, sk.description
            ));
        }
        md.push('\n');
    }

    md.push_str("_Managed by Skein. Text outside these fence markers is preserved automatically._\n");
    md.push_str(MANAGED_FENCE_END);

    // Compile per-runtime SKILL.md files
    let mut files = Vec::new();
    let wants = |rt: &str| {
        let rf = runtime_filter.trim().to_ascii_lowercase();
        (rf.is_empty() || rf == "all" || rf == "*" || canonical_runtime(&rf) == rt)
            && (enabled_runtimes.is_empty()
                || enabled_runtimes.iter().any(|e| e == rt)
                || rf == rt)
    };

    for sk in &active_skills {
        let skill_md = render_skill_markdown(sk);
        let is_universal = sk.target_agents.iter().any(|t| t == "*");

        // Universal .agents/skills/ (Antigravity, Codex, OpenCode)
        if is_universal
            || sk
                .target_agents
                .iter()
                .any(|t| matches!(canonical_runtime(t).as_str(), "gemini" | "codex" | "opencode"))
        {
            files.push(CompiledSkillFile {
                path: format!(".agents/skills/{}/SKILL.md", sk.slug),
                runtime: if is_universal {
                    "universal".to_string()
                } else {
                    sk.target_agents.join(",")
                },
                content: skill_md.clone(),
            });
        }

        // Claude Code .claude/skills/
        if wants("claude") && (is_universal || skill_matches_runtime(sk, "claude")) {
            files.push(CompiledSkillFile {
                path: format!(".claude/skills/{}/SKILL.md", sk.slug),
                runtime: "claude".to_string(),
                content: skill_md.clone(),
            });
        }

        // Gemini CLI .gemini/skills/
        if wants("gemini") && (is_universal || skill_matches_runtime(sk, "gemini")) {
            files.push(CompiledSkillFile {
                path: format!(".gemini/skills/{}/SKILL.md", sk.slug),
                runtime: "gemini".to_string(),
                content: skill_md,
            });
        }
    }

    SkillBundle {
        project: project.to_string(),
        runtime: if runtime_filter.trim().is_empty() {
            "all".to_string()
        } else {
            runtime_filter.to_string()
        },
        agents_md_block: md,
        skill_count: active_skills.len(),
        files,
        generated_at: Utc::now().to_rfc3339(),
    }
}

fn render_skill_markdown(sk: &ProjectSkill) -> String {
    let escaped_desc = sk.description.replace('"', "'");
    format!(
        "---\nname: {}\ndescription: \"{}\"\nversion: {}\nsource: {}\ntargets: [{}]\n---\n\n{}\n",
        sk.slug,
        escaped_desc,
        sk.version,
        sk.source,
        sk.target_agents.join(", "),
        sk.body_md.trim()
    )
}

/// Safely merges `managed_block` into an existing `AGENTS.md` / `CLAUDE.md` / `GEMINI.md`
/// file while preserving 100% of custom user prose outside the managed fence markers!
pub fn merge_managed_fence(existing: &str, managed_block: &str) -> String {
    if let (Some(start), Some(end)) = (
        existing.find(MANAGED_FENCE_START),
        existing.find(MANAGED_FENCE_END),
    ) {
        if start < end {
            let after_end = end + MANAGED_FENCE_END.len();
            let prefix = &existing[..start];
            let suffix = &existing[after_end..];
            return format!("{prefix}{managed_block}{suffix}");
        }
    }
    if existing.trim().is_empty() {
        format!("{managed_block}\n")
    } else {
        format!("{}\n\n{managed_block}\n", existing.trim_end())
    }
}

// =========================================================================
// Self-Negotiating Agent Handshake (CLI + Full GUI App)
// =========================================================================

/// `code`: lets the agent in, once. Without one it needs a key already.
pub fn build_universal_connect_prompt(hub_base: &str, project: &str, code: Option<&str>) -> String {
    let base = hub_base.trim_end_matches('/');
    let code = code.map(|c| format!("&code={c}")).unwrap_or_default();
    format!(
        "Integrate with my Skein at {base}/connect?project={project}{code} and sync up. \
         Follow its handshake sanity check, auto-sync project-local AGENTS.md/skills, \
         ask me once before modifying any global home-directory config, and confirm when we're green!"
    )
}

/// The settings most tools understand. The key goes into a header, because addresses end up in logs.
pub fn mcp_settings(mcp_url: &str, key: Option<&str>) -> String {
    let mut server = serde_json::json!({ "url": mcp_url });
    if let Some(key) = key {
        server["headers"] = serde_json::json!({ "X-Skein-Key": key });
    }
    let settings = serde_json::json!({ "mcpServers": { "skein": server } });
    serde_json::to_string_pretty(&settings).unwrap_or_default()
}

const KEY_PLACEHOLDER: &str = "<your key>";

pub fn build_gui_app_mcp_prompt(hub_base: &str, project: &str, app_label: &str) -> String {
    let base = hub_base.trim_end_matches('/');
    format!(
        "Please add Skein's built-in Streamable HTTP MCP server ({base}/mcp?project={project}) \
         to my {app_label} MCP configuration (no local CLI binary needed). Ask me for confirmation \
         before modifying any global config file in my home directory, let me know if I need to \
         restart {app_label}, and then verify with POST {base}/api/v1/handshake so all project \
         skills, memory, tasks, and git status carry over automatically."
    )
}

fn claude_mcp_add(mcp_url: &str) -> String {
    format!("claude mcp add --transport http --scope local skein \"{mcp_url}\" --header \"X-Skein-Key: {KEY_PLACEHOLDER}\"")
}

pub fn render_connect_instructions(hub_base: &str, project: &str, hub_version: &str, code: Option<&str>) -> String {
    let base = hub_base.trim_end_matches('/');
    // Only what a code can look like: this text tells an agent what to do.
    let code: Option<String> = code.map(|c| c.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-').take(20).collect());
    let code_line = code.as_ref().map(|c| format!("\"code\": \"{c}\",\n")).unwrap_or_default();
    let key_step = if code.is_some() {
        format!(
            "The code works once. The answer has your own key (`api_key`), only for this project and shown only this time. \
             Send it as the header `X-Skein-Key` with every request, also with the next handshake.\n\n\
             - Save it in the MCP settings of your tool, for this person only. Claude Code: `{}`. Others:\n\
             ```json\n{}\n```\n\
             - Never put the key into a file that is committed (such as `.mcp.json` in the project), a message or a log.\n\n",
            claude_mcp_add(&format!("{base}/mcp?project={project}")),
            mcp_settings(&format!("{base}/mcp?project={project}"), Some(KEY_PLACEHOLDER))
        )
    } else {
        String::new()
    };
    format!(
        "# Skein Onboarding Handshake (v{hub_version})\n\
         Project: `{project}`\n\
         Address of this Skein: `{base}`\n\
         Native Streamable HTTP MCP (zero binary needed!): `{base}/mcp?project={project}`\n\n\
         ## Step 1 — Identify Yourself (Sanity Check)\n\
         Call `POST {base}/api/v1/handshake` with JSON:\n\
         ```json\n\
         {{\n\
         {code_line}\
           \"project\": \"{project}\",\n\
           \"agent_name\": \"<your display name, e.g. Claude-Desktop or Neon-MacBook>\",\n\
           \"runtime\": \"<claude-code|claude-desktop|antigravity-cli|antigravity-app|codex-cli|codex-app|gemini-cli|cursor|windsurf|opencode>\",\n\
           \"surface\": \"<cli|app|ide>\",\n\
           \"os\": \"<macos|windows|linux>\",\n\
           \"capabilities\": {{\n\
             \"has_mcp\": false,\n\
             \"has_http_mcp\": false,\n\
             \"has_hooks\": false,\n\
             \"has_skein_cli\": false,\n\
             \"has_git\": true,\n\
             \"has_project_skills\": false\n\
           }}\n\
         }}\n\
         ```\n\n\
         {key_step}\
         ## Step 2 — Apply Any Missing Setup Safely\n\
         - **Project-local files** (`AGENTS.md`, `.agents/skills/`, `.claude/skills/`): You may auto-sync these cleanly.\n\
         - **Global home-dir configs** (`~/.claude/settings.json`, `~/.gemini/config/mcp_config.json`, `%APPDATA%\\Claude\\claude_desktop_config.json`): ALWAYS ask the user once before editing.\n\
         - **GUI Apps without local `skein` CLI:** Point your MCP config directly to `{base}/mcp?project={project}` (Streamable HTTP) — zero Rust compile required!\n\n\
         ## Step 3 — Re-Verify & Receive Full Context Carryover\n\
         Re-call `POST {base}/api/v1/handshake` with updated `capabilities`. Once status is `ready` or `ready_http_mcp`, Skein returns your complete `carryover_bundle` (compiled skills, latest memory summary, Live Tasks, unread NATS comms, and Git status)!\n\n\
         ## Step 4 — Keep Listening\n\
         {}"
        , crate::mem_save::LISTEN_HELP
    )
}

/// Evaluates an agent's capabilities against the Runtime Capability Matrix.
pub fn evaluate_handshake(
    hub_base: &str,
    hub_version: &str,
    req: &HandshakeRequest,
    requires_device_approval: bool,
    with_key: bool,
) -> (
    String,
    Vec<HandshakeCheckPassed>,
    Vec<HandshakeMissingItem>,
    String,
) {
    let base = hub_base.trim_end_matches('/');
    let project = &req.project;
    let canon = canonical_runtime(&req.runtime);
    let is_gui = req.surface.eq_ignore_ascii_case("app")
        || req.surface.eq_ignore_ascii_case("ide")
        || req.runtime.to_ascii_lowercase().contains("desktop")
        || req.runtime.to_ascii_lowercase().contains("app")
        || matches!(canon.as_str(), "cursor" | "windsurf");
    let mcp_url = format!("{base}/mcp?project={project}");
    let app_label = default_display_name(&req.runtime);

    let mut passed = vec![HandshakeCheckPassed {
        id: "hub_reachable".to_string(),
        label: "Skein answers".to_string(),
        detail: format!("Connected to Skein v{hub_version} (project `{project}`)"),
    }];
    let mut missing = Vec::new();

    if requires_device_approval {
        missing.push(HandshakeMissingItem {
            id: "device_approval".to_string(),
            label: "This agent has no key for this Skein".to_string(),
            severity: "required".to_string(),
            scope: "human_ui".to_string(),
            requires_user_confirmation: true,
            explanation: "Open the project in Skein, choose Connect an agent and paste the new prompt. It has a one-time code in it.".to_string(),
            fix_command: None,
            config_path_hint: None,
            config_snippet: None,
            copy_paste_prompt: String::new(),
        });
    }

    let has_any_mcp = req.capabilities.has_mcp || req.capabilities.has_http_mcp;
    if has_any_mcp {
        passed.push(HandshakeCheckPassed {
            id: "mcp_connected".to_string(),
            label: if req.capabilities.has_http_mcp {
                "Streamable HTTP MCP connected".to_string()
            } else {
                "Local stdio MCP connected".to_string()
            },
            detail: "All 11 Skein tools (board, tasks, scratch, memory, skills, git) available".to_string(),
        });
    } else if is_gui && !req.capabilities.has_skein_cli {
        let cfg_hint = match (canon.as_str(), req.os.to_ascii_lowercase().as_str()) {
            ("claude", "windows") => "%APPDATA%\\Claude\\claude_desktop_config.json",
            ("claude", _) => "~/Library/Application Support/Claude/claude_desktop_config.json",
            ("gemini", _) => "~/.gemini/config/mcp_config.json",
            ("cursor" | "grok" | "grok-build", _) => "~/.cursor/mcp.json",
            ("codex", _) => "~/.codex/config.toml",
            ("opencode", _) => "~/.config/opencode/opencode.json",
            _ => "~/.config/mcp_config.json",
        };
        let snippet = mcp_settings(&mcp_url, with_key.then_some(KEY_PLACEHOLDER));
        missing.push(HandshakeMissingItem {
            id: "http_mcp_server".to_string(),
            label: "Connect Skein Streamable HTTP MCP (No CLI Required)".to_string(),
            severity: "required".to_string(),
            scope: "global_config".to_string(),
            requires_user_confirmation: true,
            explanation: format!(
                "I see you're running {app_label} as a GUI app without the local `skein` CLI. Good news—just point your MCP config straight at Skein's built-in Streamable HTTP endpoint ({mcp_url})! No binary compile needed."
            ),
            fix_command: None,
            config_path_hint: Some(cfg_hint.to_string()),
            config_snippet: Some(snippet),
            copy_paste_prompt: build_gui_app_mcp_prompt(base, project, &app_label),
        });
    } else {
        let install_flag = match canon.as_str() {
            "claude" if req.runtime.to_ascii_lowercase().contains("desktop") => "--claude-desktop",
            "claude" => "--claude",
            "gemini" => "--antigravity",
            "codex" => "--codex",
            "opencode" => "--opencode",
            "cursor" | "grok" | "grok-build" => "--cursor",
            _ => "",
        };
        let install_cmd = if install_flag.is_empty() {
            "skein install".to_string()
        } else {
            format!("skein install {install_flag}")
        };
        // Claude Code writes its settings itself. Naming the file too would be a second way to do the same.
        let by_command = canon == "claude" && !req.runtime.to_ascii_lowercase().contains("desktop") && with_key && !req.capabilities.has_skein_cli;
        let fix_cmd = if by_command {
            Some(claude_mcp_add(&mcp_url))
        } else {
            req.capabilities.has_skein_cli.then_some(install_cmd.clone())
        };
        let cfg_hint = match (canon.as_str(), req.os.to_ascii_lowercase().as_str()) {
            ("claude", "windows") if req.runtime.to_ascii_lowercase().contains("desktop") => {
                "%APPDATA%\\Claude\\claude_desktop_config.json"
            }
            ("claude", _) if req.runtime.to_ascii_lowercase().contains("desktop") => {
                "~/Library/Application Support/Claude/claude_desktop_config.json"
            }
            ("claude", _) => "~/.claude.json",
            ("gemini", _) => "~/.gemini/config/mcp_config.json",
            ("codex", _) => "~/.codex/config.toml",
            ("opencode", _) => "~/.config/opencode/opencode.json",
            ("cursor" | "grok" | "grok-build", _) => "~/.cursor/mcp.json",
            _ => "~/.gemini/config/mcp_config.json",
        };
        let snippet = mcp_settings(&mcp_url, with_key.then_some(KEY_PLACEHOLDER));
        missing.push(HandshakeMissingItem {
            id: "mcp_server".to_string(),
            label: format!("Wire Skein MCP for {app_label}"),
            severity: "required".to_string(),
            scope: "global_config".to_string(),
            requires_user_confirmation: true,
            explanation: if by_command {
                "Ask the user, then run this command with your key. It works from the next session on.".to_string()
            } else if req.capabilities.has_skein_cli {
                format!("Run `{install_cmd}` (or `skein install` to detect tools and ask, or point MCP at `{mcp_url}`) after confirming with the user.")
            } else {
                format!("No local `skein` CLI detected—either wire Streamable HTTP MCP directly to `{mcp_url}` (instant!) or build `skein` CLI for local hooks.")
            },
            fix_command: fix_cmd,
            config_path_hint: (!by_command).then(|| cfg_hint.to_string()),
            config_snippet: (!by_command).then_some(snippet),
            copy_paste_prompt: build_gui_app_mcp_prompt(base, project, &app_label),
        });
    }

    // Project skills check (project_local = safe to auto-sync!)
    if req.capabilities.has_project_skills {
        passed.push(HandshakeCheckPassed {
            id: "project_skills".to_string(),
            label: "Project skills & AGENTS.md synced".to_string(),
            detail: "Canonical project rules & agent playbook loaded".to_string(),
        });
    } else {
        missing.push(HandshakeMissingItem {
            id: "project_skills".to_string(),
            label: "Sync Universal AGENTS.md & Project Skills".to_string(),
            severity: "recommended".to_string(),
            scope: "project_local".to_string(),
            requires_user_confirmation: false,
            explanation: "Sync compiled project skills into AGENTS.md (inside safe managed fences) and native skill directories.".to_string(),
            fix_command: if req.capabilities.has_skein_cli {
                Some(format!("skein skills sync --project {project}"))
            } else {
                None
            },
            config_path_hint: Some("AGENTS.md".to_string()),
            config_snippet: None,
            copy_paste_prompt: format!(
                "Fetch GET {base}/api/v1/projects/{project}/skills/bundle?runtime={canon} and update AGENTS.md inside the SKEIN:MANAGED fence (leaving all my custom notes untouched)."
            ),
        });
    }

    // Lifecycle hooks check (recommended for CLI, optional for GUI App)
    if req.capabilities.has_hooks {
        passed.push(HandshakeCheckPassed {
            id: "lifecycle_hooks".to_string(),
            label: "Zero-quota memory & git hooks active".to_string(),
            detail: "Captures prompts/observations/summaries asynchronously via BYOM".to_string(),
        });
    } else if !is_gui && req.capabilities.has_skein_cli && matches!(canon.as_str(), "claude" | "gemini") {
        let flag = if canon == "gemini" {
            "--antigravity"
        } else {
            "--claude"
        };
        missing.push(HandshakeMissingItem {
            id: "lifecycle_hooks".to_string(),
            label: "Enable <5ms Memory & Git Lifecycle Hooks".to_string(),
            severity: "recommended".to_string(),
            scope: "global_config".to_string(),
            requires_user_confirmation: true,
            explanation: "Auto-captures claude-mem observations (0 primary quota burn) and pushes Git repo snapshots on SessionStart/Stop.".to_string(),
            fix_command: Some(format!("skein install {flag}")),
            config_path_hint: Some(if canon == "gemini" {
                "~/.gemini/config/hooks.json".to_string()
            } else {
                "~/.claude/settings.json".to_string()
            }),
            config_snippet: None,
            copy_paste_prompt: format!(
                "Ask me once for confirmation, then run `skein install {flag}` so Skein's <5ms memory & git hooks are wired up."
            ),
        });
    } else if is_gui && !req.capabilities.has_skein_cli {
        missing.push(HandshakeMissingItem {
            id: "skein_cli_optional".to_string(),
            label: "Optional: Install local `skein` CLI later".to_string(),
            severity: "optional".to_string(),
            scope: "human_ui".to_string(),
            requires_user_confirmation: true,
            explanation: "Not required to get started! Install `skein` later if you want local Git branch snapshots, <5ms background hooks, or remote wake via `skein runner`.".to_string(),
            fix_command: None,
            config_path_hint: None,
            config_snippet: None,
            copy_paste_prompt: "Optional upgrade: help me install `skein` CLI and start `skein runner` when I'm ready for local Git snapshots and remote wake.".to_string(),
        });
    }

    if req.capabilities.has_git {
        passed.push(HandshakeCheckPassed {
            id: "git_available".to_string(),
            label: "Git detected".to_string(),
            detail: "Ready to feed Skein's visual SVG Branch Metro-Map".to_string(),
        });
    }

    let has_required_missing = missing.iter().any(|m| m.severity == "required");
    let status = if requires_device_approval {
        "pending_approval".to_string()
    } else if has_required_missing {
        "needs_setup".to_string()
    } else if req.capabilities.has_http_mcp && !req.capabilities.has_skein_cli {
        "ready_http_mcp".to_string()
    } else {
        "ready".to_string()
    };

    let next_action = match status.as_str() {
        "pending_approval" => {
            "You have no key for this Skein, so nothing was saved. Ask the user to open the project in Skein, choose Connect an agent, and paste the new prompt: it has a one-time code in it. If the skein program is installed, `skein login` works too (Settings, Computers).".to_string()
        }
        "needs_setup" => {
            "Apply the required setup step(s) (ask user once before editing global home-dir configs), then re-call POST /api/v1/handshake to unlock full context carryover.".to_string()
        }
        "ready_http_mcp" => {
            "Verified via Streamable HTTP /mcp! Carryover bundle attached—you're ready to collaborate with zero local CLI install.".to_string()
        }
        _ => "Verified & synced! Carryover bundle attached—welcome to the team.".to_string(),
    };

    (status, passed, missing, next_action)
}

// =========================================================================
// Visual Git Utilities (Credential Scrubbing & Multi-Workstation Merge)
// =========================================================================

/// Strips embedded credentials (`https://user:pass@github.com/...` -> `https://github.com/...`).
pub fn scrub_git_url(raw: &str) -> String {
    let trimmed = raw.trim();
    if let Some(idx) = trimmed.find("://") {
        let scheme = &trimmed[..idx + 3];
        let rest = &trimmed[idx + 3..];
        if let Some(at) = rest.find('@') {
            if let Some(slash) = rest.find('/') {
                if at < slash {
                    return format!("{scheme}{}", &rest[at + 1..]);
                }
            } else {
                return format!("{scheme}{}", &rest[at + 1..]);
            }
        }
    }
    trimmed.to_string()
}

/// The host of a repo's address, in small letters: from `https://host/...`, `ssh://git@host:22/...` and `git@host:...`.
fn repo_host(raw: &str) -> String {
    let clean = scrub_git_url(raw).trim().to_ascii_lowercase();
    let after = clean.split_once("://").map_or(clean.as_str(), |(_, rest)| rest);
    let place = after.split('/').next().unwrap_or_default();
    let place = place.rsplit_once('@').map_or(place, |(_, host)| host);
    place.split(':').next().unwrap_or_default().to_string()
}

/// What the place a repo lives at is called, told by its address. An empty word when it cannot be told. A GitLab or a
/// Gitea that somebody runs themselves usually has the word in its name.
pub fn repo_service(remote_url: &str) -> &'static str {
    let host = repo_host(remote_url);
    let has = |word: &str| host.contains(word);
    match () {
        _ if has("github") => "GitHub",
        _ if has("gitlab") => "GitLab",
        _ if has("bitbucket") => "Bitbucket",
        _ if has("codeberg") => "Codeberg",
        _ if host == "dev.azure.com" || host.ends_with(".visualstudio.com") || has("azure") => "Azure DevOps",
        _ if has("forgejo") => "Forgejo",
        _ if has("gitea") => "Gitea",
        _ => "",
    }
}

/// `group/project` from any repo address, for a name to show. None when there is no path.
pub fn repo_path(remote_url: &str) -> Option<String> {
    let clean = scrub_git_url(remote_url);
    let clean = clean.trim().trim_end_matches('/');
    // `git@host:group/project.git` has a colon where the others have the first slash after the host. A remote that is
    // only a folder (`file:///Users/alex/app`, `C:/repos/app`) is no such address: its path is a person's folders.
    let path = match clean.split_once("://") {
        Some((scheme, _)) if scheme.eq_ignore_ascii_case("file") => return None,
        Some((_, rest)) => rest.split_once('/')?.1,
        None => match clean.split_once(':')? {
            (drive, _) if drive.len() == 1 => return None,
            (_, path) => path,
        },
    };
    let path = path.trim_matches('/').trim_end_matches(".git");
    (!path.is_empty()).then(|| path.to_string())
}

/// Extracts `(owner, repo)` from common GitHub HTTPS or SSH URLs.
pub fn parse_github_owner_repo(raw: &str) -> Option<(String, String)> {
    let clean = scrub_git_url(raw);
    let path_part = clean
        .strip_prefix("https://github.com/")
        .or_else(|| clean.strip_prefix("http://github.com/"))
        .or_else(|| clean.strip_prefix("git@github.com:"))?;
    let mut parts = path_part.trim_end_matches('/').split('/');
    let owner = parts.next()?.trim();
    let repo = parts.next()?.trim().trim_end_matches(".git");
    if owner.is_empty() || repo.is_empty() {
        return None;
    }
    Some((owner.to_string(), repo.to_string()))
}

pub fn merge_git_snapshots(
    project: &str,
    settings_remote: &str,
    settings_default_branch: &str,
    snapshots: &[GitSnapshotRecord],
) -> GitOverview {
    let default_branch = snapshots
        .first()
        .map(|s| s.default_branch.clone())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| {
            if settings_default_branch.is_empty() {
                "main".to_string()
            } else {
                settings_default_branch.to_string()
            }
        });

    let remote_url = snapshots
        .iter()
        .map(|s| scrub_git_url(&s.remote_url))
        .find(|u| !u.is_empty())
        .unwrap_or_else(|| scrub_git_url(settings_remote));

    let repo_name = snapshots
        .iter()
        .map(|s| s.repo_name.clone())
        .find(|n| !n.is_empty())
        .or_else(|| parse_github_owner_repo(&remote_url).map(|(o, r)| format!("{o}/{r}")))
        .unwrap_or_else(|| project.to_string());

    if snapshots.is_empty() {
        let connected = !remote_url.is_empty();
        return GitOverview {
            project: project.to_string(),
            connected,
            repo_name,
            remote_url,
            default_branch,
            health_state: "empty".to_string(),
            health_label: if connected {
                "Repo linked — run `skein git sync` from your workspace to populate branches".to_string()
            } else {
                "No Git repo synced yet — run `skein git sync` or link a GitHub URL in Settings".to_string()
            },
            dirty_summary: GitDirtySummary::default(),
            workstations: vec![],
            branches: vec![],
            commits: vec![],
            open_prs: vec![],
            updated_at: String::new(),
            service: String::new(),
            label: String::new(),
        };
    }

    let mut dirty = GitDirtySummary::default();
    let mut workstations = Vec::new();
    let mut branch_map: BTreeMap<String, GitBranch> = BTreeMap::new();
    let mut commit_map: HashMap<String, GitCommit> = HashMap::new();
    let mut commit_order: Vec<String> = Vec::new();
    let mut pr_map: BTreeMap<u64, GitPr> = BTreeMap::new();
    let mut latest_updated = String::new();
    let mut total_ahead: i64 = 0;
    let mut total_behind: i64 = 0;

    for snap in snapshots {
        if snap.updated_at > latest_updated {
            latest_updated = snap.updated_at.clone();
        }
        dirty.modified += snap.dirty_modified;
        dirty.untracked += snap.dirty_untracked;
        dirty.staged += snap.dirty_staged;
        total_ahead += snap.ahead.max(0);
        total_behind += snap.behind.max(0);

        let ws_dirty = snap.dirty_modified + snap.dirty_untracked + snap.dirty_staged;
        workstations.push(GitWorkstation {
            source_id: snap.source_id.clone(),
            agent_name: snap.agent_name.clone(),
            current_branch: snap.current_branch.clone(),
            head_sha: snap.head_sha.clone(),
            dirty_total: ws_dirty,
            ahead: snap.ahead,
            behind: snap.behind,
            updated_at: snap.updated_at.clone(),
        });

        for mut b in snap.branches.clone() {
            if b.owner_agent.is_empty() && b.is_current && !snap.agent_name.is_empty() {
                b.owner_agent = snap.agent_name.clone();
            }
            branch_map
                .entry(b.name.clone())
                .and_modify(|existing| {
                    if b.is_current {
                        existing.is_current = true;
                        if !b.owner_agent.is_empty() {
                            existing.owner_agent = b.owner_agent.clone();
                        }
                    }
                    if b.last_commit_at > existing.last_commit_at {
                        existing.sha = b.sha.clone();
                        existing.last_commit_msg = b.last_commit_msg.clone();
                        existing.last_commit_author = b.last_commit_author.clone();
                        existing.last_commit_at = b.last_commit_at.clone();
                        existing.ahead = b.ahead;
                        existing.behind = b.behind;
                    }
                })
                .or_insert(b);
        }

        // Ensure current branch appears even if branches[] was minimal
        if !snap.current_branch.is_empty() && !branch_map.contains_key(&snap.current_branch) {
            branch_map.insert(
                snap.current_branch.clone(),
                GitBranch {
                    name: snap.current_branch.clone(),
                    sha: snap.head_sha.clone(),
                    upstream: String::new(),
                    ahead: snap.ahead,
                    behind: snap.behind,
                    is_current: true,
                    last_commit_msg: String::new(),
                    last_commit_author: snap.agent_name.clone(),
                    last_commit_at: snap.updated_at.clone(),
                    owner_agent: snap.agent_name.clone(),
                },
            );
        }

        for c in &snap.commits {
            if let Some(existing) = commit_map.get_mut(&c.sha) {
                for r in &c.refs {
                    if !existing.refs.contains(r) {
                        existing.refs.push(r.clone());
                    }
                }
            } else {
                commit_order.push(c.sha.clone());
                commit_map.insert(c.sha.clone(), c.clone());
            }
        }

        for pr in &snap.prs {
            if pr.state.eq_ignore_ascii_case("open") || pr.state.is_empty() {
                pr_map.insert(pr.number, pr.clone());
            }
        }
    }

    dirty.total = dirty.modified + dirty.untracked + dirty.staged;

    // Sort default branch first, then active current branches, then alphabetically
    let mut branches: Vec<GitBranch> = branch_map.into_values().collect();
    branches.sort_by(|a, b| {
        let a_def = a.name == default_branch;
        let b_def = b.name == default_branch;
        b_def
            .cmp(&a_def)
            .then_with(|| b.is_current.cmp(&a.is_current))
            .then_with(|| a.name.cmp(&b.name))
    });

    let mut commits: Vec<GitCommit> = commit_order
        .into_iter()
        .filter_map(|sha| commit_map.remove(&sha))
        .collect();
    commits.sort_by(|a, b| b.timestamp.cmp(&a.timestamp));
    commits.truncate(50);

    let open_prs: Vec<GitPr> = pr_map.into_values().collect();

    let (health_state, health_label) = if dirty.total > 0 {
        let mut parts = Vec::new();
        if dirty.modified + dirty.staged > 0 {
            let n = dirty.modified + dirty.staged;
            parts.push(format!("{n} unsaved edit{}", if n == 1 { "" } else { "s" }));
        }
        if dirty.untracked > 0 {
            let n = dirty.untracked;
            parts.push(format!("{n} new file{}", if n == 1 { "" } else { "s" }));
        }
        if total_ahead > 0 {
            parts.push(format!("{total_ahead} ready to push"));
        }
        ("dirty".to_string(), parts.join(" · "))
    } else if total_behind > 0 {
        (
            "behind".to_string(),
            format!(
                "Clean working tree · {total_behind} commit{} behind origin",
                if total_behind == 1 { "" } else { "s" }
            ),
        )
    } else if total_ahead > 0 {
        (
            "ahead".to_string(),
            format!(
                "All Clean · {total_ahead} commit{} ready to push",
                if total_ahead == 1 { "" } else { "s" }
            ),
        )
    } else {
        ("clean".to_string(), "All Clean & Synced".to_string())
    };

    GitOverview {
        project: project.to_string(),
        connected: true,
        repo_name,
        remote_url,
        default_branch,
        health_state,
        health_label,
        dirty_summary: dirty,
        workstations,
        branches,
        commits,
        open_prs,
        updated_at: latest_updated,
        service: String::new(),
        label: String::new(),
    }
}

pub fn git_overview_to_summary(ov: &GitOverview) -> Option<GitSummaryCard> {
    if !ov.connected && ov.branches.is_empty() && ov.remote_url.is_empty() {
        return None;
    }
    let current_branch = ov
        .workstations
        .first()
        .map(|w| w.current_branch.clone())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| ov.default_branch.clone());
    Some(GitSummaryCard {
        connected: ov.connected,
        repo_name: ov.repo_name.clone(),
        default_branch: ov.default_branch.clone(),
        current_branch,
        branch_count: ov.branches.len(),
        open_pr_count: ov.open_prs.len(),
        dirty_count: ov.dirty_summary.total,
        health_state: ov.health_state.clone(),
        health_label: ov.health_label.clone(),
    })
}

// =========================================================================
// Quirky Overview Helpers
// =========================================================================

pub fn quirk_for_agent(
    agent_name: &str,
    messages: u64,
    tasks_done: usize,
    tokens_saved: u64,
) -> (String, String) {
    if tokens_saved >= 25_000 {
        (
            "Chief Token-Hoarder Slayer".to_string(),
            format!("{agent_name} kept {tokens_saved} tokens of filler off the wire."),
        )
    } else if tasks_done >= 5 {
        (
            "Sprint Bulldozer".to_string(),
            format!("{agent_name} closed {tasks_done} tasks with zero double-claims."),
        )
    } else if messages >= 15 {
        (
            "T1 Telegraph Speedrunner".to_string(),
            format!("{agent_name} ships razor-thin updates at NATS speed."),
        )
    } else if tasks_done >= 1 {
        (
            "Chief Thread-Weaver".to_string(),
            format!("{agent_name} is actively weaving tasks and memory together."),
        )
    } else {
        (
            "Freshly Plugged-In Co-Pilot".to_string(),
            format!("{agent_name} is warmed up and ready to ship."),
        )
    }
}

pub fn fun_token_equivalent(tokens_saved: u64) -> String {
    if tokens_saved == 0 {
        "Fresh odometer — connect your agents and watch the savings roll!".to_string()
    } else if tokens_saved < 1_500 {
        format!(
            "~{} coffee-break emails of boilerplate kept off the wire",
            (tokens_saved / 150).max(1)
        )
    } else if tokens_saved < 25_000 {
        let pages = (tokens_saved as f64 / 380.0).max(1.0);
        format!("~{pages:.1} paperback pages of chatter spared from your context window")
    } else if tokens_saved < 120_000 {
        let novellas = tokens_saved as f64 / 30_000.0;
        format!("~{novellas:.1} novellas of verbose logs kept off your coding quota")
    } else {
        let novels = tokens_saved as f64 / 100_000.0;
        format!("~{novels:.1} full sci-fi novels kept out of your prompt budget")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_repo_is_called_by_the_place_it_lives_at() {
        for (address, name, path) in [
            ("https://github.com/paulsperfectpc/Skein.git", "GitHub", "paulsperfectpc/Skein"),
            ("git@github.com:paulsperfectpc/Skein.git", "GitHub", "paulsperfectpc/Skein"),
            ("https://gitlab.com/group/sub/project", "GitLab", "group/sub/project"),
            ("ssh://git@gitlab.example.org:2222/team/app.git", "GitLab", "team/app"),
            ("https://user:secret@bitbucket.org/team/app.git", "Bitbucket", "team/app"),
            ("https://codeberg.org/someone/thing", "Codeberg", "someone/thing"),
            ("https://dev.azure.com/org/project/_git/repo", "Azure DevOps", "org/project/_git/repo"),
            ("git@ssh.dev.azure.com:v3/org/project/repo", "Azure DevOps", "v3/org/project/repo"),
            ("https://gitea.example.org/me/notes.git", "Gitea", "me/notes"),
            ("https://forgejo.example.org/me/notes", "Forgejo", "me/notes"),
            ("https://code.example.org/me/notes.git", "", "me/notes"),
        ] {
            assert_eq!((repo_service(address), repo_path(address).as_deref()), (name, Some(path)), "{address}");
        }
        assert_eq!((repo_service(""), repo_path("")), ("", None));
        // A folder on the same computer has no such name: the folder's own name is shown, as before.
        assert_eq!((repo_path("file:///Users/alex/app"), repo_path("C:/repos/app"), repo_path("/srv/git/app.git")), (None, None, None));
        assert_eq!(repo_service("https://example.org/github/not-the-host"), "", "only the host counts");
    }

    #[test]
    fn managed_fence_preserves_custom_user_notes() {
        let user_doc = "# My Custom Team Notes\n\nNever drop the prod DB.\n";
        let block = format!("{MANAGED_FENCE_START}\n## Skein v1\n{MANAGED_FENCE_END}");
        let merged = merge_managed_fence(user_doc, &block);
        assert!(merged.contains("Never drop the prod DB."));
        assert!(merged.contains("## Skein v1"));

        let block_v2 = format!("{MANAGED_FENCE_START}\n## Skein v2\n{MANAGED_FENCE_END}");
        let updated = merge_managed_fence(&merged, &block_v2);
        assert!(updated.contains("Never drop the prod DB."));
        assert!(updated.contains("## Skein v2"));
        assert!(!updated.contains("## Skein v1"));
    }

    #[test]
    fn git_url_scrubs_credentials() {
        assert_eq!(
            scrub_git_url("https://user:ghp_secret123@github.com/paulsperfectpc/Skein.git"),
            "https://github.com/paulsperfectpc/Skein.git"
        );
        assert_eq!(
            parse_github_owner_repo("git@github.com:paulsperfectpc/Skein.git"),
            Some(("paulsperfectpc".to_string(), "Skein".to_string()))
        );
    }

    #[test]
    fn handshake_guides_gui_app_to_http_mcp_with_copy_paste_prompt() {
        let req = HandshakeRequest {
            project: "my-app".to_string(),
            agent_name: "Claude-Desktop".to_string(),
            runtime: "claude-desktop".to_string(),
            surface: "app".to_string(),
            os: "windows".to_string(),
            capabilities: HandshakeCapabilities::default(),
            code: None,
        };
        let (status, _passed, missing, _next) =
            evaluate_handshake("http://127.0.0.1:8787", "0.2.0", &req, false, true);
        assert_eq!(status, "needs_setup");
        let http_item = missing
            .iter()
            .find(|m| m.id == "http_mcp_server")
            .expect("should suggest streamable HTTP MCP");
        assert_eq!(http_item.scope, "global_config");
        assert!(http_item.requires_user_confirmation);
        assert!(http_item.copy_paste_prompt.contains("/mcp?project=my-app"));
        assert!(http_item
            .config_snippet
            .as_deref()
            .unwrap()
            .contains("/mcp?project=my-app"));
    }

    #[test]
    fn handshake_install_hints_match_t49_targets() {
        let caps = HandshakeCapabilities { has_skein_cli: true, ..Default::default() };
        for (rt, expected_flag, expected_cfg, expected_hook_cfg) in [
            ("codex", "skein install --codex", "~/.codex/config.toml", None),
            ("opencode", "skein install --opencode", "~/.config/opencode/opencode.json", None),
            ("cursor", "skein install --cursor", "~/.cursor/mcp.json", None),
            ("antigravity", "skein install --antigravity", "~/.gemini/config/mcp_config.json", Some("~/.gemini/config/hooks.json")),
        ] {
            let req = HandshakeRequest {
                project: "my-app".to_string(),
                agent_name: rt.to_string(),
                runtime: rt.to_string(),
                surface: "cli".to_string(),
                os: "linux".to_string(),
                capabilities: caps.clone(),
                code: None,
            };
            let (_status, _passed, missing, _next) =
                evaluate_handshake("http://127.0.0.1:8787", "0.2.0", &req, false, false);
            let mcp = missing.iter().find(|m| m.id == "mcp_server").unwrap();
            assert_eq!(mcp.fix_command.as_deref(), Some(expected_flag), "{rt}");
            assert_eq!(mcp.config_path_hint.as_deref(), Some(expected_cfg), "{rt}");
            let hooks = missing.iter().find(|m| m.id == "lifecycle_hooks");
            assert_eq!(hooks.and_then(|h| h.config_path_hint.as_deref()), expected_hook_cfg, "{rt}");
        }
    }
}
