//! `skein check`: verifies every AI tool connected by `skein install` using the exact command lines
//! stored in that tool's own settings files, without leaving any session, note, or presence trace
//! on the Hub (`SKEIN_CHECK=1`).

use anyhow::{Context, Result};
use futures::future::join_all;
use serde::Serialize;
use serde_json::{json, Value};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;
use tokio::io::AsyncWriteExt;
use tokio::process::Command;

use skein_core::config::{hub_home_dir, skein_home_dir, ClientConfig};
use skein_core::guardrails::redact_sensitive;

use crate::client::SkeinClient;
use crate::install::{claude_desktop_config_path, codex_home_dir, opencode_config_path};
use crate::runner::{load_runner_config, refuse_for_woken_agents};

/// Environment variable that tells `skein hook`, `skein statusline`, and `skein mcp` to run in
/// trace-free check mode (no Hub events, no spool files, no presence heartbeats).
pub const CHECK_ENV: &str = "SKEIN_CHECK";

/// Fixed single-line stdout marker printed by `skein hook` and `skein statusline` under `SKEIN_CHECK=1`.
pub const CHECK_OK_LINE: &str = "skein-check:ok";

const HOOK_TIMEOUT: Duration = Duration::from_secs(5);
const MCP_TIMEOUT: Duration = Duration::from_secs(8);

const CLAUDE_HOOK_EVENTS: &[(&str, &str)] = &[
    ("SessionStart", "session-start"),
    ("UserPromptSubmit", "user-prompt"),
    ("PreToolUse", "pre-tool"),
    ("PostToolUse", "post-tool"),
    ("PostToolUseFailure", "post-tool-failure"),
    ("Stop", "stop"),
    ("SessionEnd", "session-end"),
    ("PermissionRequest", "permission-request"),
    // The listener that wakes an open session when a message arrives. Listed under the event that starts it again.
    ("Stop", "listen"),
];

const ANTIGRAVITY_HOOK_EVENTS: &[(&str, &str)] = &[
    ("SessionStart", "session-start"),
    ("PreToolUse", "pre-tool"),
    ("PostToolUse", "post-tool"),
    ("Stop", "stop"),
];

pub fn is_check_mode() -> bool {
    std::env::var(CHECK_ENV).ok().is_some_and(|v| v == "1")
}

#[derive(Debug, Clone)]
pub struct CheckEnv {
    pub user_home: PathBuf,
    pub appdata: Option<PathBuf>,
    pub codex_home: Option<PathBuf>,
    pub current_exe: PathBuf,
    pub skein_home: PathBuf,
    pub hub_dir: PathBuf,
}

impl CheckEnv {
    pub fn from_system() -> Result<Self> {
        let user_home = dirs::home_dir().context("cannot find your home folder")?;
        let appdata = std::env::var("APPDATA")
            .ok()
            .map(|s| PathBuf::from(s.trim()))
            .filter(|p| !p.as_os_str().is_empty());
        let codex_home = std::env::var("CODEX_HOME")
            .ok()
            .map(|s| PathBuf::from(s.trim()))
            .filter(|p| !p.as_os_str().is_empty());
        let current_exe = std::env::current_exe().context("cannot resolve current skein executable")?;
        let skein_home = skein_home_dir();
        let hub_dir = hub_home_dir();
        Ok(Self {
            user_home,
            appdata,
            codex_home,
            current_exe,
            skein_home,
            hub_dir,
        })
    }

    fn claude_desktop_path(&self) -> PathBuf {
        #[cfg(target_os = "windows")]
        if let Some(ref appdata) = self.appdata {
            return appdata.join("Claude").join("claude_desktop_config.json");
        }
        let _ = &self.appdata;
        claude_desktop_config_path(&self.user_home)
    }

    fn codex_config_path(&self) -> PathBuf {
        self.codex_home
            .clone()
            .unwrap_or_else(|| codex_home_dir(&self.user_home))
            .join("config.toml")
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HookShell {
    /// Claude Code: Git Bash on Windows, `sh -c` on macOS/Linux.
    GitBashOrSh,
    /// Antigravity: `cmd.exe /D /S /C` on Windows, `sh -c` on macOS/Linux.
    NativeShell,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct HookEntry {
    event: String,
    command: String,
    shell: HookShell,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum McpConfig {
    Stdio { command: String, args: Vec<String> },
    Http { url: String, key: Option<String> },
}

#[derive(Debug, Clone)]
struct ConnectedTool {
    id: &'static str,
    name: &'static str,
    fix: &'static str,
    expected_hooks: usize,
    hooks: Vec<HookEntry>,
    missing_hooks: Vec<String>,
    statusline: Option<HookEntry>,
    mcps: Vec<McpConfig>,
    missing_mcp: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct ToolCheck {
    pub tool: String,
    pub name: String,
    pub ok: bool,
    pub summary: String,
    pub hooks_total: usize,
    pub hooks_passed: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub statusline: Option<String>,
    pub mcp_ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub other_skein: Option<String>,
    pub failures: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fix: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct NonGitProject {
    pub project: String,
    pub note: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct CheckReport {
    pub ok: bool,
    pub project: String,
    pub tools: Vec<ToolCheck>,
    pub non_git_projects: Vec<NonGitProject>,
}

/// CLI entrypoint for `skein check [--json]`. Returns `Ok(true)` when all connected tools pass.
pub async fn run_check_cli(json_output: bool) -> Result<bool> {
    let report = run_check_current().await?;
    if json_output {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        print_report(&report);
    }
    Ok(report.ok)
}

/// Runs `skein check` against the current user's settings (used by both `skein check` and `skein setup`).
pub async fn run_check_current() -> Result<CheckReport> {
    refuse_for_woken_agents()?;
    let env = CheckEnv::from_system()?;
    run_check_in(&env).await
}

pub fn print_report(report: &CheckReport) {
    if report.tools.is_empty() {
        println!("No AI tools are connected to Skein yet. Run `skein install` to connect them.");
    } else {
        for tool in &report.tools {
            println!("{}", tool.summary);
        }
    }
    for info in &report.non_git_projects {
        println!("{}", info.note);
    }
}

pub async fn run_check_in(env: &CheckEnv) -> Result<CheckReport> {
    let runner_cfg = load_runner_config(&env.hub_dir.join("runner.toml")).ok();
    let client_cfg = ClientConfig::load_from(&env.hub_dir);
    let client = SkeinClient::from_config(client_cfg);

    let project = runner_cfg
        .as_ref()
        .and_then(|c| c.projects.keys().next().cloned())
        .unwrap_or_else(|| client.resolve_project(None));

    let non_git_projects = runner_cfg
        .as_ref()
        .map(|c| {
            c.projects
                .iter()
                .filter(|(_, p)| !is_in_git_repo(Path::new(&p.path)))
                .map(|(slug, _)| NonGitProject {
                    project: slug.clone(),
                    note: format!("`{slug}` is no Git repo, so the repo map stays empty."),
                })
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();

    let connected = discover_connected_tools(env);
    let checks: Vec<ToolCheck> = join_all(
        connected
            .into_iter()
            .map(|tool| check_single_tool(env, &project, tool)),
    )
    .await;

    let ok = checks.iter().all(|t| t.ok);
    Ok(CheckReport {
        ok,
        project,
        tools: checks,
        non_git_projects,
    })
}

fn is_in_git_repo(path: &Path) -> bool {
    path.ancestors().any(|a| a.join(".git").exists())
}

// =========================================================================
// Settings Readers (exact mirror of `install.rs` config locations & shapes)
// =========================================================================

fn read_json_file(path: &Path) -> Option<Value> {
    let raw = std::fs::read_to_string(path).ok()?;
    let trimmed = raw.trim_start_matches('\u{feff}').trim();
    if trimmed.is_empty() {
        return None;
    }
    serde_json::from_str(trimmed).ok()
}

fn read_toml_file(path: &Path) -> Option<toml::Table> {
    let raw = std::fs::read_to_string(path).ok()?;
    let trimmed = raw.trim_start_matches('\u{feff}').trim();
    if trimmed.is_empty() {
        return None;
    }
    toml::from_str(trimmed).ok()
}

fn parse_json_mcp_entry(entry: &Value) -> Option<McpConfig> {
    let obj = entry.as_object()?;
    if let Some(cmd) = obj.get("command").and_then(|v| v.as_str()).map(str::trim).filter(|s| !s.is_empty()) {
        let args = obj
            .get("args")
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|v| v.as_str().map(str::to_string))
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        return Some(McpConfig::Stdio {
            command: cmd.to_string(),
            args,
        });
    }
    if let Some(url) = obj.get("url").and_then(|v| v.as_str()).map(str::trim).filter(|s| !s.is_empty()) {
        let key = obj
            .get("headers")
            .and_then(|h| h.get("X-Skein-Key"))
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        return Some(McpConfig::Http {
            url: url.to_string(),
            key,
        });
    }
    None
}

fn parse_opencode_mcp_entry(entry: &Value) -> Option<McpConfig> {
    let obj = entry.as_object()?;
    if let Some(arr) = obj.get("command").and_then(|v| v.as_array()) {
        let mut iter = arr.iter().filter_map(|v| v.as_str());
        let cmd = iter.next()?.trim();
        if !cmd.is_empty() {
            let args = iter.map(str::to_string).collect();
            return Some(McpConfig::Stdio {
                command: cmd.to_string(),
                args,
            });
        }
    }
    if let Some(url) = obj.get("url").and_then(|v| v.as_str()).map(str::trim).filter(|s| !s.is_empty()) {
        let key = obj
            .get("headers")
            .and_then(|h| h.get("X-Skein-Key"))
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        return Some(McpConfig::Http {
            url: url.to_string(),
            key,
        });
    }
    None
}

fn parse_toml_mcp_entry(tbl: &toml::Table) -> Option<McpConfig> {
    let skein = tbl.get("mcp_servers")?.as_table()?.get("skein")?.as_table()?;
    if let Some(cmd) = skein.get("command").and_then(|v| v.as_str()).map(str::trim).filter(|s| !s.is_empty()) {
        let args = skein
            .get("args")
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|v| v.as_str().map(str::to_string))
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        return Some(McpConfig::Stdio {
            command: cmd.to_string(),
            args,
        });
    }
    if let Some(url) = skein.get("url").and_then(|v| v.as_str()).map(str::trim).filter(|s| !s.is_empty()) {
        let key = skein
            .get("http_headers")
            .and_then(|v| v.as_table())
            .and_then(|h| h.get("X-Skein-Key"))
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        return Some(McpConfig::Http {
            url: url.to_string(),
            key,
        });
    }
    None
}

fn looks_like_skein_hook(cmd: &str, hook_subcmd: &str) -> bool {
    let lower = cmd.to_ascii_lowercase();
    lower.contains("skein") && lower.contains(&format!(" hook {hook_subcmd}"))
}

fn looks_like_skein_statusline(cmd: &str) -> bool {
    let lower = cmd.to_ascii_lowercase();
    lower.contains("skein") && lower.trim_end().ends_with(" statusline")
}

fn discover_connected_tools(env: &CheckEnv) -> Vec<ConnectedTool> {
    let mut tools = Vec::new();

    // 1. Claude Code (`~/.claude/settings.json` + `~/.claude.json`)
    {
        let mut hooks = Vec::new();
        let mut missing_hooks = Vec::new();
        let mut statusline = None;
        if let Some(doc) = read_json_file(&env.user_home.join(".claude").join("settings.json")) {
            for (event, subcmd) in CLAUDE_HOOK_EVENTS {
                let found = doc["hooks"][*event]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .flat_map(|group| group["hooks"].as_array().into_iter().flatten())
                    .filter_map(|h| h["command"].as_str())
                    .find(|cmd| looks_like_skein_hook(cmd, subcmd));
                match found {
                    Some(cmd) => hooks.push(HookEntry {
                        event: (*event).to_string(),
                        command: cmd.to_string(),
                        shell: HookShell::GitBashOrSh,
                    }),
                    None => missing_hooks.push((*event).to_string()),
                }
            }
            if let Some(sl_cmd) = doc["statusLine"]["command"].as_str() {
                if looks_like_skein_statusline(sl_cmd) {
                    statusline = Some(HookEntry {
                        event: "statusline".to_string(),
                        command: sl_cmd.to_string(),
                        shell: HookShell::GitBashOrSh,
                    });
                }
            }
        } else {
            missing_hooks = CLAUDE_HOOK_EVENTS.iter().map(|(e, _)| (*e).to_string()).collect();
        }
        let mcp = read_json_file(&env.user_home.join(".claude.json"))
            .and_then(|d| parse_json_mcp_entry(&d["mcpServers"]["skein"]));
        let connected = !hooks.is_empty() || statusline.is_some() || mcp.is_some();
        if connected {
            let missing_mcp = mcp.is_none();
            tools.push(ConnectedTool {
                id: "claude",
                name: "Claude Code",
                fix: "skein install --claude",
                expected_hooks: CLAUDE_HOOK_EVENTS.len(),
                hooks,
                missing_hooks,
                statusline,
                mcps: mcp.into_iter().collect(),
                missing_mcp,
            });
        }
    }

    // 2. Claude Desktop
    if let Some(mcp) = read_json_file(&env.claude_desktop_path())
        .and_then(|d| parse_json_mcp_entry(&d["mcpServers"]["skein"]))
    {
        tools.push(ConnectedTool {
            id: "claude-desktop",
            name: "Claude Desktop",
            fix: "skein install --claude-desktop",
            expected_hooks: 0,
            hooks: vec![],
            missing_hooks: vec![],
            statusline: None,
            mcps: vec![mcp],
            missing_mcp: false,
        });
    }

    // 3. Codex (`$CODEX_HOME/config.toml` or `~/.codex/config.toml`)
    if let Some(mcp) = read_toml_file(&env.codex_config_path()).and_then(|t| parse_toml_mcp_entry(&t)) {
        tools.push(ConnectedTool {
            id: "codex",
            name: "Codex",
            fix: "skein install --codex",
            expected_hooks: 0,
            hooks: vec![],
            missing_hooks: vec![],
            statusline: None,
            mcps: vec![mcp],
            missing_mcp: false,
        });
    }

    // 4. OpenCode (`~/.config/opencode/opencode.json`)
    if let Some(mcp) = read_json_file(&opencode_config_path(&env.user_home))
        .and_then(|d| parse_opencode_mcp_entry(&d["mcp"]["servers"]["skein"]))
    {
        tools.push(ConnectedTool {
            id: "opencode",
            name: "OpenCode",
            fix: "skein install --opencode",
            expected_hooks: 0,
            hooks: vec![],
            missing_hooks: vec![],
            statusline: None,
            mcps: vec![mcp],
            missing_mcp: false,
        });
    }

    // 5. Grok Build (Cursor) (`~/.cursor/mcp.json` + optional `~/.grok/config.toml`)
    {
        let mut mcps = Vec::new();
        if let Some(m) = read_json_file(&env.user_home.join(".cursor").join("mcp.json"))
            .and_then(|d| parse_json_mcp_entry(&d["mcpServers"]["skein"]))
        {
            mcps.push(m);
        }
        if let Some(m) = read_toml_file(&env.user_home.join(".grok").join("config.toml"))
            .and_then(|t| parse_toml_mcp_entry(&t))
        {
            mcps.push(m);
        }
        if !mcps.is_empty() {
            tools.push(ConnectedTool {
                id: "cursor",
                name: "Grok Build (Cursor)",
                fix: "skein install --cursor",
                expected_hooks: 0,
                hooks: vec![],
                missing_hooks: vec![],
                statusline: None,
                mcps,
                missing_mcp: false,
            });
        }
    }

    // 6. Antigravity (`~/.gemini/config/mcp_config.json` + `~/.gemini/config/hooks.json`)
    {
        let cfg_dir = env.user_home.join(".gemini").join("config");
        let mcp = read_json_file(&cfg_dir.join("mcp_config.json"))
            .and_then(|d| parse_json_mcp_entry(&d["mcpServers"]["skein"]));
        let mut hooks = Vec::new();
        let mut missing_hooks = Vec::new();
        if let Some(hdoc) = read_json_file(&cfg_dir.join("hooks.json")) {
            if let Some(block) = hdoc.get("skein-memory-and-git").and_then(|v| v.as_object()) {
                for (event, subcmd) in ANTIGRAVITY_HOOK_EVENTS {
                    let found = block
                        .get(*event)
                        .and_then(|v| v.as_array())
                        .into_iter()
                        .flatten()
                        .flat_map(|item| {
                            let direct = item["command"].as_str().into_iter();
                            let nested = item["hooks"]
                                .as_array()
                                .into_iter()
                                .flatten()
                                .filter_map(|h| h["command"].as_str());
                            direct.chain(nested)
                        })
                        .find(|cmd| looks_like_skein_hook(cmd, subcmd));
                    match found {
                        Some(cmd) => hooks.push(HookEntry {
                            event: (*event).to_string(),
                            command: cmd.to_string(),
                            shell: HookShell::NativeShell,
                        }),
                        None => missing_hooks.push((*event).to_string()),
                    }
                }
            } else {
                missing_hooks = ANTIGRAVITY_HOOK_EVENTS.iter().map(|(e, _)| (*e).to_string()).collect();
            }
        } else {
            missing_hooks = ANTIGRAVITY_HOOK_EVENTS.iter().map(|(e, _)| (*e).to_string()).collect();
        }
        let connected = mcp.is_some() || !hooks.is_empty();
        if connected {
            let missing_mcp = mcp.is_none();
            tools.push(ConnectedTool {
                id: "antigravity",
                name: "Antigravity",
                fix: "skein install --antigravity",
                expected_hooks: ANTIGRAVITY_HOOK_EVENTS.len(),
                hooks,
                missing_hooks,
                statusline: None,
                mcps: mcp.into_iter().collect(),
                missing_mcp,
            });
        }
    }

    // 7. Gemini CLI (`~/.gemini/settings.json`)
    if let Some(mcp) = read_json_file(&env.user_home.join(".gemini").join("settings.json"))
        .and_then(|d| parse_json_mcp_entry(&d["mcpServers"]["skein"]))
    {
        tools.push(ConnectedTool {
            id: "gemini",
            name: "Gemini CLI",
            fix: "skein install --gemini",
            expected_hooks: 0,
            hooks: vec![],
            missing_hooks: vec![],
            statusline: None,
            mcps: vec![mcp],
            missing_mcp: false,
        });
    }

    tools
}

// =========================================================================
// Program Extraction & Resolved-Path Verification (Never Run Another Skein!)
// =========================================================================

#[derive(Debug, Clone, PartialEq, Eq)]
struct ParsedProgram {
    raw: String,
    quoted: bool,
}

/// Extracts the executable token (argv[0]) from a shell hook command string.
fn parse_command_program(cmd_line: &str) -> Option<ParsedProgram> {
    let trimmed = cmd_line.trim_start();
    if trimmed.is_empty() {
        return None;
    }
    let mut chars = trimmed.chars().peekable();
    match chars.peek().copied()? {
        '"' => {
            chars.next();
            let mut out = String::new();
            while let Some(c) = chars.next() {
                if c == '"' {
                    return (!out.is_empty()).then_some(ParsedProgram { raw: out, quoted: true });
                }
                if c == '\\' && chars.peek() == Some(&'"') {
                    out.push('"');
                    chars.next();
                } else {
                    out.push(c);
                }
            }
            (!out.is_empty()).then_some(ParsedProgram { raw: out, quoted: true })
        }
        '\'' => {
            chars.next();
            let mut out = String::new();
            for c in chars {
                if c == '\'' {
                    return (!out.is_empty()).then_some(ParsedProgram { raw: out, quoted: true });
                }
                out.push(c);
            }
            (!out.is_empty()).then_some(ParsedProgram { raw: out, quoted: true })
        }
        _ => {
            let mut out = String::new();
            for c in chars {
                if c.is_whitespace() {
                    break;
                }
                out.push(c);
            }
            (!out.is_empty()).then_some(ParsedProgram { raw: out, quoted: false })
        }
    }
}

/// Converts a Git Bash MSYS drive path like `/c/Tools/skein.exe` to `C:\Tools\skein.exe` on Windows.
fn normalize_program_path(raw: &str, windows: bool) -> PathBuf {
    if windows {
        let bytes = raw.as_bytes();
        if bytes.len() >= 3 && bytes[0] == b'/' && bytes[1].is_ascii_alphabetic() && bytes[2] == b'/' {
            let drive = (bytes[1] as char).to_ascii_uppercase();
            let rest = raw[2..].replace('/', "\\");
            return PathBuf::from(format!("{drive}:{rest}"));
        }
        return PathBuf::from(raw.replace('/', "\\"));
    }
    PathBuf::from(raw)
}

fn find_on_path(bin: &str) -> Option<PathBuf> {
    let path_var = std::env::var_os("PATH")?;
    let exts: &[&str] = if cfg!(windows) {
        if Path::new(bin).extension().is_some() {
            &[""]
        } else {
            &[".exe", ".cmd", ".bat", ""]
        }
    } else {
        &[""]
    };
    for dir in std::env::split_paths(&path_var) {
        for ext in exts {
            let cand = dir.join(format!("{bin}{ext}"));
            if cand.is_file() {
                return Some(cand);
            }
        }
    }
    None
}

fn resolve_configured_program(raw: &str) -> Option<PathBuf> {
    let has_sep = raw.contains('/') || raw.contains('\\') || (cfg!(windows) && raw.contains(':'));
    let candidate = if has_sep {
        normalize_program_path(raw, cfg!(windows))
    } else {
        find_on_path(raw)?
    };
    std::fs::canonicalize(candidate).ok()
}

fn same_executable(configured_raw: &str, current_exe: &Path) -> bool {
    let Ok(cur) = std::fs::canonicalize(current_exe) else {
        return false;
    };
    let Some(cfg_canon) = resolve_configured_program(configured_raw) else {
        return false;
    };
    if cfg!(windows) {
        cfg_canon
            .to_string_lossy()
            .eq_ignore_ascii_case(&cur.to_string_lossy())
    } else {
        cfg_canon == cur
    }
}

#[cfg(windows)]
fn find_git_bash() -> Option<PathBuf> {
    if let Ok(explicit) = std::env::var("CLAUDE_CODE_GIT_BASH_PATH") {
        let p = PathBuf::from(explicit.trim());
        if !p.as_os_str().is_empty() && p.is_file() {
            return Some(p);
        }
    }
    let mut candidates = vec![
        PathBuf::from(r"C:\Program Files\Git\bin\bash.exe"),
        PathBuf::from(r"C:\Program Files\Git\usr\bin\bash.exe"),
        PathBuf::from(r"C:\Program Files (x86)\Git\bin\bash.exe"),
        PathBuf::from(r"C:\Program Files (x86)\Git\usr\bin\bash.exe"),
    ];
    if let Ok(local) = std::env::var("LOCALAPPDATA") {
        let base = PathBuf::from(local.trim()).join("Programs").join("Git");
        candidates.push(base.join("bin").join("bash.exe"));
        candidates.push(base.join("usr").join("bin").join("bash.exe"));
    }
    if let Some(git) = find_on_path("git") {
        if let Some(root) = git.parent().and_then(Path::parent) {
            candidates.push(root.join("bin").join("bash.exe"));
            candidates.push(root.join("usr").join("bin").join("bash.exe"));
        }
    }
    candidates.into_iter().find(|p| p.is_file())
}

// =========================================================================
// Side-by-Side Execution of Hooks & MCP Tool Call
// =========================================================================

#[derive(Debug)]
enum HookOutcome {
    Passed,
    OtherSkein(String),
    Failed(String),
}

async fn run_one_hook(env: &CheckEnv, hook: &HookEntry) -> HookOutcome {
    let Some(parsed) = parse_command_program(&hook.command) else {
        return HookOutcome::Failed("empty hook command".into());
    };

    // Never execute another or missing `skein` binary (older versions ignore SKEIN_CHECK=1).
    if !same_executable(&parsed.raw, &env.current_exe) {
        return HookOutcome::OtherSkein(parsed.raw);
    }

    // Claude Code runs hooks in Git Bash on Windows, which strips unquoted backslashes.
    if cfg!(windows) && hook.shell == HookShell::GitBashOrSh && !parsed.quoted && parsed.raw.contains('\\') {
        return HookOutcome::Failed("backslashes in hook path break Git Bash".into());
    }

    let mut cmd = match (cfg!(windows), hook.shell) {
        (true, HookShell::GitBashOrSh) => {
            #[cfg(windows)]
            let Some(bash) = find_git_bash() else {
                return HookOutcome::Failed(
                    "Git Bash not found (set CLAUDE_CODE_GIT_BASH_PATH or install Git for Windows)".into(),
                );
            };
            #[cfg(windows)]
            {
                let mut c = Command::new(bash);
                c.args(["-c", &hook.command]);
                c
            }
            #[cfg(not(windows))]
            unreachable!()
        }
        (true, HookShell::NativeShell) => {
            #[cfg(windows)]
            {
                use std::os::windows::process::CommandExt;
                let mut c = Command::new("cmd.exe");
                c.args(["/D", "/S", "/C"]);
                c.as_std_mut().raw_arg(format!("\"{}\"", hook.command));
                c
            }
            #[cfg(not(windows))]
            unreachable!()
        }
        (false, _) => {
            let mut c = Command::new("sh");
            c.args(["-c", &hook.command]);
            c
        }
    };

    cmd.env(CHECK_ENV, "1")
        .env("SKEIN_HOME", &env.skein_home)
        .env_remove(crate::memory_run::NOTE_ONLY)
        .env_remove("SKEIN_WAKE_ID")
        .env_remove("SKEIN_RUNNER_CHILD")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    #[cfg(windows)]
    cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW

    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => return HookOutcome::Failed(clean_err(&format!("could not start: {e}"))),
    };
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(b"{}\n").await;
        drop(stdin);
    }

    match tokio::time::timeout(HOOK_TIMEOUT, child.wait_with_output()).await {
        Ok(Ok(out)) => {
            let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
            let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
            if out.status.success() && stdout == CHECK_OK_LINE {
                HookOutcome::Passed
            } else if !stderr.is_empty() {
                HookOutcome::Failed(clean_err(&stderr))
            } else if !out.status.success() {
                HookOutcome::Failed(format!("exited with {}", out.status))
            } else {
                HookOutcome::Failed(format!("unexpected output: {}", clean_err(&stdout)))
            }
        }
        Ok(Err(e)) => HookOutcome::Failed(clean_err(&e.to_string())),
        Err(_) => HookOutcome::Failed("timed out".into()),
    }
}

#[derive(Debug)]
enum McpOutcome {
    Passed,
    OtherSkein(String),
    Failed(String),
}

async fn run_one_mcp(env: &CheckEnv, project: &str, cfg: &McpConfig) -> McpOutcome {
    match cfg {
        McpConfig::Stdio { command, args } => {
            if !same_executable(command, &env.current_exe) {
                return McpOutcome::OtherSkein(command.clone());
            }
            if args.first().map(String::as_str) != Some("mcp") {
                return McpOutcome::Failed("MCP entry does not start `skein mcp`".into());
            }
            let mut cmd = Command::new(command);
            cmd.args(args)
                .env(CHECK_ENV, "1")
                .env("SKEIN_HOME", &env.skein_home)
                .env_remove("SKEIN_WAKE_ID")
                .env_remove("SKEIN_RUNNER_CHILD")
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .kill_on_drop(true);
            #[cfg(windows)]
            cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW

            let mut child = match cmd.spawn() {
                Ok(c) => c,
                Err(e) => return McpOutcome::Failed(clean_err(&format!("could not start MCP: {e}"))),
            };
            let init_req = json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "initialize",
                "params": {
                    "protocolVersion": "2024-11-05",
                    "capabilities": {},
                    "clientInfo": { "name": "skein-check", "version": env!("CARGO_PKG_VERSION") }
                }
            });
            let sync_req = json!({
                "jsonrpc": "2.0",
                "id": 2,
                "method": "tools/call",
                "params": {
                    "name": "board_sync",
                    "arguments": { "project": project, "after": 0 }
                }
            });
            if let Some(mut stdin) = child.stdin.take() {
                let payload = format!("{init_req}\n{sync_req}\n");
                let _ = stdin.write_all(payload.as_bytes()).await;
                let _ = stdin.flush().await;
                drop(stdin);
            }

            let out = match tokio::time::timeout(MCP_TIMEOUT, child.wait_with_output()).await {
                Ok(Ok(o)) => o,
                Ok(Err(e)) => return McpOutcome::Failed(clean_err(&e.to_string())),
                Err(_) => return McpOutcome::Failed("MCP tool call timed out".into()),
            };
            if !out.status.success() {
                let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
                let msg = if stderr.is_empty() {
                    format!("MCP exited with {}", out.status)
                } else {
                    clean_err(&stderr)
                };
                return McpOutcome::Failed(msg);
            }
            let stdout = String::from_utf8_lossy(&out.stdout);
            let mut init_ok = false;
            let mut call_ok = false;
            let mut call_err: Option<String> = None;
            for line in stdout.lines().map(str::trim).filter(|l| !l.is_empty()) {
                let Ok(val) = serde_json::from_str::<Value>(line) else {
                    continue;
                };
                match val.get("id").and_then(|v| v.as_i64()) {
                    Some(1) => {
                        init_ok = val.get("error").is_none()
                            && val["result"]["serverInfo"]["name"].as_str() == Some("skein");
                    }
                    Some(2) => {
                        if let Some(err) = val.get("error") {
                            call_err = Some(clean_err(
                                err["message"].as_str().unwrap_or("MCP returned JSON-RPC error"),
                            ));
                        } else if val["result"]["isError"] == true {
                            let detail = val["result"]["content"][0]["text"]
                                .as_str()
                                .unwrap_or("board_sync failed");
                            call_err = Some(clean_err(detail.trim_start_matches("ERROR: ")));
                        } else if val.get("result").is_some() {
                            call_ok = true;
                        }
                    }
                    _ => {}
                }
            }
            if init_ok && call_ok {
                McpOutcome::Passed
            } else if let Some(err) = call_err {
                McpOutcome::Failed(err)
            } else if !init_ok {
                McpOutcome::Failed("MCP initialize did not answer as skein".into())
            } else {
                McpOutcome::Failed("board_sync returned no answer".into())
            }
        }
        McpConfig::Http { url, key } => {
            // Use read-only GET /mcp so we verify the endpoint without touching Hub presence.
            let http = match reqwest::Client::builder()
                .user_agent(crate::client::USER_AGENT)
                .timeout(MCP_TIMEOUT)
                .build()
            {
                Ok(c) => c,
                Err(e) => return McpOutcome::Failed(clean_err(&e.to_string())),
            };
            let mut req = http.get(url);
            if let Some(k) = key {
                req = req.header("X-Skein-Key", k);
            }
            match req.send().await {
                Ok(resp) if resp.status().is_success() => {
                    let body: Value = resp.json().await.unwrap_or_default();
                    if body["name"].as_str() == Some("skein") {
                        McpOutcome::Passed
                    } else {
                        McpOutcome::Failed("HTTP MCP endpoint did not answer as skein".into())
                    }
                }
                Ok(resp) => McpOutcome::Failed(format!("HTTP {}", resp.status().as_u16())),
                Err(e) => McpOutcome::Failed(clean_err(&e.to_string())),
            }
        }
    }
}

fn clean_err(raw: &str) -> String {
    let redacted = redact_sensitive(raw);
    let line = redacted
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("failed");
    line.chars().take(140).collect()
}

async fn check_single_tool(env: &CheckEnv, project: &str, tool: ConnectedTool) -> ToolCheck {
    // Run every hook, statusline, and MCP check for this tool concurrently!
    let hook_futs = tool.hooks.iter().map(|h| async move { (h.event.clone(), run_one_hook(env, h).await) });
    let statusline_fut = async {
        match &tool.statusline {
            Some(sl) => Some(run_one_hook(env, sl).await),
            None => None,
        }
    };
    let mcp_futs = tool.mcps.iter().map(|m| run_one_mcp(env, project, m));

    let (hook_results, statusline_res, mcp_results) = tokio::join!(
        join_all(hook_futs),
        statusline_fut,
        join_all(mcp_futs),
    );

    let mut other_skein: Option<String> = None;
    let mut hooks_passed = 0usize;
    let mut failed_hooks: Vec<String> = Vec::new();
    let mut failures: Vec<String> = Vec::new();

    for missing in &tool.missing_hooks {
        failed_hooks.push(missing.clone());
        failures.push(format!("{missing} hook missing"));
    }

    for (event, outcome) in hook_results {
        match outcome {
            HookOutcome::Passed => hooks_passed += 1,
            HookOutcome::OtherSkein(path) => {
                if other_skein.is_none() {
                    other_skein = Some(path.clone());
                }
                failed_hooks.push(event.clone());
                failures.push(format!("{event} starts another Skein: {path}"));
            }
            HookOutcome::Failed(why) => {
                failed_hooks.push(event.clone());
                failures.push(format!("{event} hook failed: {why}"));
            }
        }
    }

    let statusline_state = match statusline_res {
        None => None,
        Some(HookOutcome::Passed) => Some("ok".to_string()),
        Some(HookOutcome::OtherSkein(path)) => {
            if other_skein.is_none() {
                other_skein = Some(path.clone());
            }
            failures.push(format!("statusline starts another Skein: {path}"));
            Some("other_skein".to_string())
        }
        Some(HookOutcome::Failed(why)) => {
            failures.push(format!("statusline failed: {why}"));
            Some("failed".to_string())
        }
    };

    let mut mcp_ok = !tool.missing_mcp && !mcp_results.is_empty();
    let mut mcp_fail_reasons: Vec<String> = Vec::new();
    if tool.missing_mcp {
        mcp_ok = false;
        mcp_fail_reasons.push("MCP server not configured".into());
        failures.push("MCP server not configured".into());
    }
    for outcome in mcp_results {
        match outcome {
            McpOutcome::Passed => {}
            McpOutcome::OtherSkein(path) => {
                mcp_ok = false;
                if other_skein.is_none() {
                    other_skein = Some(path.clone());
                }
                failures.push(format!("MCP starts another Skein: {path}"));
            }
            McpOutcome::Failed(why) => {
                mcp_ok = false;
                mcp_fail_reasons.push(why.clone());
                failures.push(format!("tools failed: {why}"));
            }
        }
    }

    let hooks_total = tool.expected_hooks;
    let statusline_ok = statusline_state.as_deref().is_none_or(|s| s == "ok");
    let ok = other_skein.is_none() && hooks_passed == hooks_total && statusline_ok && mcp_ok;

    let summary = if let Some(ref other) = other_skein {
        format!("{} still starts another Skein: {}. Fix: {}", tool.name, other, tool.fix)
    } else if ok {
        if hooks_total > 0 {
            format!("{}: {} hooks and the tools work", tool.name, hooks_passed)
        } else {
            format!("{}: the tools work", tool.name)
        }
    } else {
        let mut parts = Vec::new();
        if hooks_total > 0 && hooks_passed < hooks_total {
            let n_fail = hooks_total - hooks_passed;
            let unique_names: Vec<String> = dedup_preserve_order(failed_hooks);
            parts.push(format!(
                "{n_fail} of {hooks_total} hooks failed ({})",
                unique_names.join(", ")
            ));
        }
        if !statusline_ok {
            parts.push("statusline failed".to_string());
        }
        if !mcp_ok {
            if let Some(first) = mcp_fail_reasons.first() {
                parts.push(format!("tools failed ({first})"));
            } else {
                parts.push("tools failed".to_string());
            }
        }
        format!("{}: {}. Fix: {}", tool.name, parts.join("; "), tool.fix)
    };

    ToolCheck {
        tool: tool.id.to_string(),
        name: tool.name.to_string(),
        ok,
        summary,
        hooks_total,
        hooks_passed,
        statusline: statusline_state,
        mcp_ok,
        other_skein,
        failures,
        fix: (!ok).then(|| tool.fix.to_string()),
    }
}

fn dedup_preserve_order(items: Vec<String>) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for item in items {
        if seen.insert(item.clone()) {
            out.push(item);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use skein_core::test_dir::TestDir;

    #[test]
    fn reads_connected_tools_from_every_supported_settings_file() {
        let dir = TestDir::made("check_readers");
        let home = dir.join("home");
        let appdata = dir.join("appdata");
        let codex_home = dir.join("codex");
        std::fs::create_dir_all(home.join(".claude")).unwrap();
        std::fs::create_dir_all(appdata.join("Claude")).unwrap();
        std::fs::create_dir_all(&codex_home).unwrap();
        std::fs::create_dir_all(home.join(".config/opencode")).unwrap();
        std::fs::create_dir_all(home.join(".cursor")).unwrap();
        std::fs::create_dir_all(home.join(".gemini/config")).unwrap();

        let bin = "/opt/My Tools/skein";
        let qbin = "\"/opt/My Tools/skein\"";

        // Claude Code settings.json (7 hooks, the listener + statusLine) + .claude.json
        let mut hooks = json!({});
        for (ev, sub) in CLAUDE_HOOK_EVENTS {
            let mut groups = hooks[*ev].as_array().cloned().unwrap_or_default();
            groups.push(json!({"hooks": [{"type": "command", "command": format!("{qbin} hook {sub} --runtime claude-code")}]}));
            hooks[*ev] = json!(groups);
        }
        std::fs::write(
            home.join(".claude/settings.json"),
            serde_json::to_string_pretty(&json!({
                "hooks": hooks,
                "statusLine": {"type": "command", "command": format!("{qbin} statusline")}
            }))
            .unwrap(),
        )
        .unwrap();
        std::fs::write(
            home.join(".claude.json"),
            serde_json::to_string_pretty(&json!({
                "mcpServers": {"skein": {"command": bin, "args": ["mcp", "--runtime", "claude-code"]}}
            }))
            .unwrap(),
        )
        .unwrap();

        // Claude Desktop
        std::fs::write(
            appdata.join("Claude/claude_desktop_config.json"),
            serde_json::to_string_pretty(&json!({
                "mcpServers": {"skein": {"command": bin, "args": ["mcp", "--runtime", "claude-desktop"]}}
            }))
            .unwrap(),
        )
        .unwrap();

        // Codex TOML (with secret HTTP header to confirm key never leaks!)
        std::fs::write(
            codex_home.join("config.toml"),
            "[mcp_servers.skein]\nurl = \"http://127.0.0.1:9999/mcp\"\nhttp_headers = { \"X-Skein-Key\" = \"sk_secret_never_print_me\" }\n",
        )
        .unwrap();

        // OpenCode
        std::fs::write(
            home.join(".config/opencode/opencode.json"),
            serde_json::to_string_pretty(&json!({
                "mcp": {"servers": {"skein": {"type": "local", "command": [bin, "mcp", "--runtime", "opencode"]}}}
            }))
            .unwrap(),
        )
        .unwrap();

        // Cursor / Grok Build
        std::fs::write(
            home.join(".cursor/mcp.json"),
            serde_json::to_string_pretty(&json!({
                "mcpServers": {"skein": {"command": bin, "args": ["mcp", "--runtime", "cursor"]}}
            }))
            .unwrap(),
        )
        .unwrap();

        // Antigravity (MCP + 4 hooks)
        std::fs::write(
            home.join(".gemini/config/mcp_config.json"),
            serde_json::to_string_pretty(&json!({
                "mcpServers": {"skein": {"command": bin, "args": ["mcp", "--runtime", "antigravity"]}}
            }))
            .unwrap(),
        )
        .unwrap();
        std::fs::write(
            home.join(".gemini/config/hooks.json"),
            serde_json::to_string_pretty(&json!({
                "skein-memory-and-git": {
                    "enabled": true,
                    "SessionStart": [{"type": "command", "command": format!("{qbin} hook session-start --runtime antigravity --format antigravity")}],
                    "PreToolUse": [{"matcher": "*", "hooks": [{"type": "command", "command": format!("{qbin} hook pre-tool --runtime antigravity --format antigravity")}]}],
                    "PostToolUse": [{"matcher": "*", "hooks": [{"type": "command", "command": format!("{qbin} hook post-tool --runtime antigravity --format antigravity")}]}],
                    "Stop": [{"type": "command", "command": format!("{qbin} hook stop --runtime antigravity --format antigravity")}]
                }
            }))
            .unwrap(),
        )
        .unwrap();

        // Gemini CLI
        std::fs::write(
            home.join(".gemini/settings.json"),
            serde_json::to_string_pretty(&json!({
                "mcpServers": {"skein": {"command": bin, "args": ["mcp", "--runtime", "gemini"]}}
            }))
            .unwrap(),
        )
        .unwrap();

        let env = CheckEnv {
            user_home: home,
            appdata: Some(appdata),
            codex_home: Some(codex_home),
            current_exe: PathBuf::from(bin),
            skein_home: dir.join("skein_home"),
            hub_dir: dir.join("skein_home"),
        };

        let found = discover_connected_tools(&env);
        let ids: Vec<&str> = found.iter().map(|t| t.id).collect();
        if cfg!(windows) {
            assert_eq!(
                ids,
                vec!["claude", "claude-desktop", "codex", "opencode", "cursor", "antigravity", "gemini"]
            );
        } else {
            assert_eq!(
                ids,
                vec!["claude", "codex", "opencode", "cursor", "antigravity", "gemini"]
            );
        }

        let claude = found.iter().find(|t| t.id == "claude").unwrap();
        assert_eq!(claude.hooks.len(), 9);
        assert!(claude.missing_hooks.is_empty());
        assert!(claude.statusline.is_some());
        assert_eq!(claude.mcps.len(), 1);

        let agy = found.iter().find(|t| t.id == "antigravity").unwrap();
        assert_eq!(agy.hooks.len(), 4);
        assert!(agy.missing_hooks.is_empty());
        assert_eq!(agy.mcps.len(), 1);
    }

    #[test]
    fn parses_quoted_and_unquoted_hook_programs_and_normalizes_msys_paths() {
        assert_eq!(
            parse_command_program(r#""C:/My Tools/skein.exe" hook stop --runtime claude-code"#),
            Some(ParsedProgram {
                raw: "C:/My Tools/skein.exe".into(),
                quoted: true,
            })
        );
        assert_eq!(
            parse_command_program(r"C:/Tools/skein.exe statusline"),
            Some(ParsedProgram {
                raw: "C:/Tools/skein.exe".into(),
                quoted: false,
            })
        );
        assert_eq!(
            parse_command_program(r"C:\Tools\skein.exe hook stop --runtime claude-code"),
            Some(ParsedProgram {
                raw: r"C:\Tools\skein.exe".into(),
                quoted: false,
            })
        );
        assert_eq!(
            normalize_program_path("/c/Users/Alex/skein.exe", true),
            PathBuf::from(r"C:\Users\Alex\skein.exe")
        );
    }

    #[tokio::test]
    async fn another_skein_binary_is_never_executed_and_non_git_projects_are_reported() {
        let dir = TestDir::made("check_other_skein");
        let home = dir.join("home");
        let skein_home = dir.join("skein_home");
        let git_proj = dir.join("repo-project");
        let plain_proj = dir.join("plain-folder");
        std::fs::create_dir_all(home.join(".claude")).unwrap();
        std::fs::create_dir_all(&skein_home).unwrap();
        std::fs::create_dir_all(git_proj.join(".git")).unwrap();
        std::fs::create_dir_all(&plain_proj).unwrap();

        // Create a real executable script as "another skein" that creates a marker file if executed.
        let marker = dir.join("SHOULD_NOT_RUN.txt");
        #[cfg(windows)]
        let other_bin = {
            let p = dir.join("old-skein.cmd");
            std::fs::write(&p, format!("@echo ran > \"{}\"\r\n", marker.display())).unwrap();
            p
        };
        #[cfg(not(windows))]
        let other_bin = {
            use std::os::unix::fs::PermissionsExt;
            let p = dir.join("old-skein");
            std::fs::write(&p, format!("#!/bin/sh\necho ran > \"{}\"\n", marker.display())).unwrap();
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
            p
        };

        let other_claude_cmd = if cfg!(windows) {
            format!("\"{}\"", other_bin.display().to_string().replace('\\', "/"))
        } else {
            format!("\"{}\"", other_bin.display())
        };
        let mut hooks = json!({});
        for (ev, sub) in CLAUDE_HOOK_EVENTS {
            hooks[*ev] = json!([{"hooks": [{"type": "command", "command": format!("{other_claude_cmd} hook {sub} --runtime claude-code")}]}]);
        }
        std::fs::write(
            home.join(".claude/settings.json"),
            serde_json::to_string_pretty(&json!({ "hooks": hooks })).unwrap(),
        )
        .unwrap();
        std::fs::write(
            home.join(".claude.json"),
            serde_json::to_string_pretty(&json!({
                "mcpServers": {"skein": {"command": other_bin.display().to_string(), "args": ["mcp", "--runtime", "claude-code"]}}
            }))
            .unwrap(),
        )
        .unwrap();

        // runner.toml with one git repo and one non-git folder
        let runner_toml = format!(
            "[runner]\nrunner_id = \"r1\"\nname = \"n\"\nhub_url = \"http://127.0.0.1:1\"\nnats_url = \"nats://127.0.0.1:1\"\n\n\
             [runner.projects.garden]\npath = {}\nallowed_agents = [\"claude\"]\n\n\
             [runner.projects.notes]\npath = {}\nallowed_agents = [\"claude\"]\n",
            serde_json::to_string(&git_proj.display().to_string()).unwrap(),
            serde_json::to_string(&plain_proj.display().to_string()).unwrap(),
        );
        std::fs::write(skein_home.join("runner.toml"), runner_toml).unwrap();

        let env = CheckEnv {
            user_home: home,
            appdata: None,
            codex_home: None,
            current_exe: std::env::current_exe().unwrap(),
            skein_home: skein_home.clone(),
            hub_dir: skein_home,
        };

        let report = run_check_in(&env).await.unwrap();
        assert!(!report.ok);
        assert!(!marker.exists(), "must NEVER execute another Skein binary!");
        assert_eq!(report.tools.len(), 1);
        let claude = &report.tools[0];
        assert!(
            claude.summary.contains("Claude Code still starts another Skein:"),
            "{}",
            claude.summary
        );
        assert!(claude.summary.contains("skein install --claude"), "{}", claude.summary);
        assert_eq!(report.non_git_projects.len(), 1);
        assert_eq!(
            report.non_git_projects[0].note,
            "`notes` is no Git repo, so the repo map stays empty."
        );
    }

    #[tokio::test]
    async fn check_never_prints_configured_keys_in_json_or_summary() {
        let dir = TestDir::made("check_no_key_leak");
        let home = dir.join("home");
        let codex_home = dir.join("codex");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&codex_home).unwrap();
        let secret = "skn_super_secret_token_987654321";
        std::fs::write(
            codex_home.join("config.toml"),
            format!(
                "[mcp_servers.skein]\nurl = \"http://127.0.0.1:1/mcp\"\nhttp_headers = {{ \"X-Skein-Key\" = \"{secret}\" }}\n"
            ),
        )
        .unwrap();

        let env = CheckEnv {
            user_home: home,
            appdata: None,
            codex_home: Some(codex_home),
            current_exe: std::env::current_exe().unwrap(),
            skein_home: dir.join("skein"),
            hub_dir: dir.join("skein"),
        };

        let report = run_check_in(&env).await.unwrap();
        let serialized = serde_json::to_string_pretty(&report).unwrap();
        assert!(!serialized.contains(secret), "secret leaked into JSON report: {serialized}");
        for t in &report.tools {
            assert!(!t.summary.contains(secret), "secret leaked into summary: {}", t.summary);
        }
    }

    #[tokio::test]
    async fn end_to_end_check_with_compiled_skein_runs_hooks_and_mcp_with_zero_hub_trace() {
        // Locate the compiled `skein` binary next to `target/<profile>/deps/<test-bin>`.
        let test_exe = std::env::current_exe().unwrap();
        let skein_name = format!("skein{}", std::env::consts::EXE_SUFFIX);
        let built_bin = test_exe
            .parent()
            .and_then(Path::parent)
            .map(|p| p.join(&skein_name))
            .filter(|p| p.is_file());
        let Some(built_bin) = built_bin else {
            return; // When `cargo test --lib` runs without building bins first, `check_cli_test` still covers it.
        };

        // Start a fake Hub that records EVERY incoming HTTP request path.
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let seen_paths = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let seen_c = seen_paths.clone();
        let server = tokio::spawn(async move {
            use tokio::io::{AsyncReadExt, AsyncWriteExt};
            while let Ok((mut sock, _)) = listener.accept().await {
                let seen = seen_c.clone();
                tokio::spawn(async move {
                    let mut buf = [0u8; 4096];
                    let n = sock.read(&mut buf).await.unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..n]);
                    if let Some(first) = req.lines().next() {
                        let parts: Vec<&str> = first.split_whitespace().collect();
                        if parts.len() >= 2 {
                            seen.lock().unwrap().push(format!("{} {}", parts[0], parts[1]));
                        }
                    }
                    let body = r#"{"project":"garden","sprint":"s1","tasks":[],"messages":[]}"#;
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = sock.write_all(resp.as_bytes()).await;
                    let _ = sock.shutdown().await;
                });
            }
        });

        let dir = TestDir::made("check_e2e_real_bin");
        let bin_dir = dir.join("My Skein Tools");
        let home = dir.join("home");
        let appdata = dir.join("appdata");
        let codex_home = dir.join("codex");
        let skein_home = dir.join("skein_home");
        let proj_git = dir.join("garden");
        let proj_nogit = dir.join("scratchpad");
        for d in [
            &bin_dir,
            &home.join(".claude"),
            &appdata.join("Claude"),
            &codex_home,
            &home.join(".config/opencode"),
            &home.join(".cursor"),
            &home.join(".gemini/config"),
            &skein_home,
            &proj_git.join(".git"),
            &proj_nogit,
        ] {
            std::fs::create_dir_all(d).unwrap();
        }

        // Copy `skein` into a path WITH SPACES to verify quoting in Git Bash & Windows shells.
        let spaced_bin = bin_dir.join(&skein_name);
        std::fs::copy(&built_bin, &spaced_bin).unwrap();
        let bin_str = spaced_bin.display().to_string();
        let claude_bin = format!("\"{}\"", if cfg!(windows) { bin_str.replace('\\', "/") } else { bin_str.clone() });
        let native_bin = format!("\"{bin_str}\"");

        std::fs::write(
            skein_home.join("client.toml"),
            format!("hub_url = \"http://{addr}\"\ndefault_project = \"garden\"\n"),
        )
        .unwrap();
        std::fs::write(
            skein_home.join("runner.toml"),
            format!(
                "[runner]\nrunner_id = \"r-chk\"\nname = \"chk\"\nhub_url = \"http://{addr}\"\nnats_url = \"nats://127.0.0.1:1\"\n\n\
                 [runner.projects.garden]\npath = {}\nallowed_agents = [\"claude\"]\n\n\
                 [runner.projects.scratchpad]\npath = {}\nallowed_agents = [\"claude\"]\n",
                serde_json::to_string(&proj_git.display().to_string()).unwrap(),
                serde_json::to_string(&proj_nogit.display().to_string()).unwrap(),
            ),
        )
        .unwrap();

        // Write Claude Code (7 hooks + statusline + MCP)
        let mut chooks = json!({});
        for (ev, sub) in CLAUDE_HOOK_EVENTS {
            chooks[*ev] = json!([{"hooks": [{"type": "command", "command": format!("{claude_bin} hook {sub} --runtime claude-code")}]}]);
        }
        std::fs::write(
            home.join(".claude/settings.json"),
            serde_json::to_string_pretty(&json!({
                "hooks": chooks,
                "statusLine": {"type": "command", "command": format!("{claude_bin} statusline")}
            }))
            .unwrap(),
        )
        .unwrap();
        std::fs::write(
            home.join(".claude.json"),
            serde_json::to_string_pretty(&json!({
                "mcpServers": {"skein": {"command": &bin_str, "args": ["mcp", "--runtime", "claude-code"]}}
            }))
            .unwrap(),
        )
        .unwrap();

        // Write Antigravity (4 hooks + MCP)
        std::fs::write(
            home.join(".gemini/config/mcp_config.json"),
            serde_json::to_string_pretty(&json!({
                "mcpServers": {"skein": {"command": &bin_str, "args": ["mcp", "--runtime", "antigravity"]}}
            }))
            .unwrap(),
        )
        .unwrap();
        std::fs::write(
            home.join(".gemini/config/hooks.json"),
            serde_json::to_string_pretty(&json!({
                "skein-memory-and-git": {
                    "enabled": true,
                    "SessionStart": [{"type": "command", "command": format!("{native_bin} hook session-start --runtime antigravity --format antigravity")}],
                    "PreToolUse": [{"matcher": "*", "hooks": [{"type": "command", "command": format!("{native_bin} hook pre-tool --runtime antigravity --format antigravity")}]}],
                    "PostToolUse": [{"matcher": "*", "hooks": [{"type": "command", "command": format!("{native_bin} hook post-tool --runtime antigravity --format antigravity")}]}],
                    "Stop": [{"type": "command", "command": format!("{native_bin} hook stop --runtime antigravity --format antigravity")}]
                }
            }))
            .unwrap(),
        )
        .unwrap();

        // Write Codex TOML MCP
        std::fs::write(
            codex_home.join("config.toml"),
            format!(
                "[mcp_servers.skein]\ncommand = {}\nargs = [\"mcp\", \"--runtime\", \"codex\"]\n",
                serde_json::to_string(&bin_str).unwrap()
            ),
        )
        .unwrap();

        let env = CheckEnv {
            user_home: home,
            appdata: Some(appdata),
            codex_home: Some(codex_home),
            current_exe: spaced_bin,
            skein_home: skein_home.clone(),
            hub_dir: skein_home.clone(),
        };

        let report = run_check_in(&env).await.unwrap();
        server.abort();

        assert!(report.ok, "expected all checks ok, got: {}", serde_json::to_string_pretty(&report).unwrap());
        let claude = report.tools.iter().find(|t| t.tool == "claude").unwrap();
        assert_eq!(claude.summary, "Claude Code: 7 hooks and the tools work");
        assert_eq!(claude.statusline.as_deref(), Some("ok"));
        let agy = report.tools.iter().find(|t| t.tool == "antigravity").unwrap();
        assert_eq!(agy.summary, "Antigravity: 4 hooks and the tools work");
        let codex = report.tools.iter().find(|t| t.tool == "codex").unwrap();
        assert_eq!(codex.summary, "Codex: the tools work");

        assert_eq!(report.non_git_projects.len(), 1);
        assert_eq!(
            report.non_git_projects[0].note,
            "`scratchpad` is no Git repo, so the repo map stays empty."
        );

        // Verify ZERO hook, heartbeat, or metrics requests hit the Hub — ONLY read-only board_sync!
        let paths = seen_paths.lock().unwrap().clone();
        assert_eq!(paths.len(), 3, "expected exactly 3 board_sync calls (one per tool), got {paths:?}");
        for p in &paths {
            assert!(
                p.starts_with("GET /api/v1/projects/garden/sync?"),
                "unexpected Hub request during SKEIN_CHECK=1: {p}"
            );
        }
        assert!(!skein_home.join("spool").exists(), "SKEIN_CHECK=1 must never write spool files");
        assert!(!skein_home.join("apps").exists(), "SKEIN_CHECK=1 must never write open-app presence files");

        // Also verify failure reporting: unquoted Windows backslashes in Claude hooks + unreachable Hub MCP.
        let fail_dir = TestDir::made("check_e2e_failures");
        let fail_home = fail_dir.join("home");
        let fail_skein = fail_dir.join("skein");
        std::fs::create_dir_all(fail_home.join(".claude")).unwrap();
        std::fs::create_dir_all(&fail_skein).unwrap();
        std::fs::write(fail_skein.join("client.toml"), "hub_url = \"http://127.0.0.1:1\"\n").unwrap();
        let plain_bin = fail_dir.join(&skein_name);
        std::fs::copy(&built_bin, &plain_bin).unwrap();
        let bad_cmd = plain_bin.display().to_string(); // raw native path (unquoted backslashes on Windows)
        let mut partial_hooks = json!({});
        // Only wire 5 of 7 hooks (missing Stop & SessionEnd), and on Windows use raw backslashes.
        for (ev, sub) in &CLAUDE_HOOK_EVENTS[..5] {
            partial_hooks[*ev] = json!([{"hooks": [{"type": "command", "command": format!("{bad_cmd} hook {sub} --runtime claude-code")}]}]);
        }
        std::fs::write(
            fail_home.join(".claude/settings.json"),
            serde_json::to_string_pretty(&json!({ "hooks": partial_hooks })).unwrap(),
        )
        .unwrap();
        std::fs::write(
            fail_home.join(".claude.json"),
            serde_json::to_string_pretty(&json!({
                "mcpServers": {"skein": {"command": &bad_cmd, "args": ["mcp", "--runtime", "claude-code"]}}
            }))
            .unwrap(),
        )
        .unwrap();
        let fail_env = CheckEnv {
            user_home: fail_home,
            appdata: None,
            codex_home: None,
            current_exe: plain_bin,
            skein_home: fail_skein.clone(),
            hub_dir: fail_skein,
        };
        let fail_report = run_check_in(&fail_env).await.unwrap();
        assert!(!fail_report.ok);
        let fc = &fail_report.tools[0];
        assert!(!fc.ok);
        assert!(!fc.mcp_ok);
        assert!(fc.summary.contains("Fix: skein install --claude"), "{}", fc.summary);
        assert!(fc.summary.contains("Stop") && fc.summary.contains("SessionEnd"), "{}", fc.summary);
        if cfg!(windows) {
            assert_eq!(fc.hooks_passed, 0, "unquoted Windows backslashes must fail Git Bash check: {fc:?}");
        } else {
            assert_eq!(fc.hooks_passed, 5, "5 valid Unix hooks should pass while 2 missing fail: {fc:?}");
        }
    }
}
