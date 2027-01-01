use anyhow::{bail, Context, Result};
use serde_json::{json, Value};
use std::io::{self, IsTerminal, Write};
use std::path::{Path, PathBuf};

use skein_core::config::{default_config_path, SkeinConfig};

/// Interactive (or flag-driven) BYOM & Scratch setup wizard (`skein init`).
pub fn run_init_wizard(
    provider: Option<String>,
    base_url: Option<String>,
    model: Option<String>,
    scratch_max: Option<String>,
    non_interactive: bool,
) -> Result<()> {
    let mut cfg = SkeinConfig::load_or_default(None)?;

    if non_interactive || provider.is_some() {
        if let Some(p) = provider {
            cfg.memory.provider = p;
        }
        if let Some(u) = base_url {
            cfg.memory.base_url = u;
        }
        if let Some(m) = model {
            cfg.memory.model = m;
        }
        if let Some(s) = scratch_max {
            cfg.scratch.max_size = s;
        }
    } else {
        println!("=== Skein Setup Wizard — Interwoven agent context. ===");
        println!("Choose your BYOM memory summarizer (never burns Claude/Codex primary quota!):");
        println!("  1) Ollama (Local Free — Recommended: gemma4:e2b, or qwen3:1.7b on a small computer)");
        println!("  2) LM Studio (Local OpenAI-compatible)");
        println!("  3) Gemini API (Flash / Flash-Lite)");
        println!("  4) OpenRouter API");
        println!("  5) OpenAI / Codex API");
        println!("  6) Anthropic API (Haiku)");
        println!("  7) Tier-0 Deterministic Mode (0 LLM tokens)");
        print!("Select [1-7, default 1]: ");
        io::stdout().flush()?;
        let mut choice = String::new();
        io::stdin().read_line(&mut choice)?;
        match choice.trim() {
            "2" => {
                cfg.memory.provider = "lmstudio".into();
                cfg.memory.base_url = prompt_default("LM Studio URL", "http://127.0.0.1:1234/v1")?;
                cfg.memory.model = prompt_default("Model name", "qwen2.5-coder-7b-instruct")?;
            }
            "3" => {
                cfg.memory.provider = "gemini".into();
                cfg.memory.base_url = "https://generativelanguage.googleapis.com".into();
                cfg.memory.model = prompt_default("Gemini model", first_model("gemini"))?;
            }
            "4" => {
                cfg.memory.provider = "openrouter".into();
                cfg.memory.base_url = "https://openrouter.ai/api/v1".into();
                cfg.memory.model = prompt_default("OpenRouter model", first_model("openrouter"))?;
            }
            "5" => {
                cfg.memory.provider = "openai".into();
                cfg.memory.base_url = "https://api.openai.com/v1".into();
                cfg.memory.model = prompt_default("OpenAI model", first_model("openai"))?;
            }
            "6" => {
                cfg.memory.provider = "anthropic".into();
                cfg.memory.base_url = "https://api.anthropic.com".into();
                cfg.memory.model = prompt_default("Anthropic model", first_model("anthropic"))?;
            }
            "7" => {
                cfg.memory.provider = "deterministic".into();
                cfg.memory.model = "none".into();
            }
            _ => {
                cfg.memory.provider = "ollama".into();
                cfg.memory.base_url = prompt_default("Ollama URL", "http://127.0.0.1:11434")?;
                cfg.memory.model = prompt_default("Ollama model", "gemma4:e2b")?;
            }
        }
        cfg.scratch.max_size =
            prompt_default("Flexible Scratch Pool quota (min 256MiB, default 2GiB)", "2GiB")?;
    }

    // Validate flexible scratch floor before saving
    let _ = cfg.scratch.max_bytes()?;
    let path = default_config_path();
    cfg.save(&path)?;
    println!("Saved Skein config to {}", path.display());
    println!(
        "  Memory BYOM: {} ({}) | Scratch Quota: {} | Wire Tier: {}",
        cfg.memory.provider,
        cfg.memory.model,
        cfg.scratch.max_size,
        cfg.wire.default_tier.as_str()
    );
    Ok(())
}

fn first_model(provider: &str) -> &'static str {
    static PRESETS: std::sync::LazyLock<serde_json::Value> = std::sync::LazyLock::new(skein_core::config::byom_provider_presets);
    PRESETS[provider]["models"][0].as_str().unwrap_or_default()
}

fn prompt_default(label: &str, default_val: &str) -> Result<String> {
    print!("{label} [{default_val}]: ");
    io::stdout().flush()?;
    let mut buf = String::new();
    io::stdin().read_line(&mut buf)?;
    let t = buf.trim();
    if t.is_empty() {
        Ok(default_val.to_string())
    } else {
        Ok(t.to_string())
    }
}

#[derive(Debug, Default, Clone)]
pub struct InstallOptions {
    pub claude: bool,
    pub claude_desktop: bool,
    pub codex: bool,
    pub opencode: bool,
    pub cursor: bool,
    pub gemini: bool,
    pub antigravity: bool,
    pub vscode: bool,
    pub yes: bool,
    pub url: Option<String>,
    pub key: Option<String>,
}

impl InstallOptions {
    fn any_explicit_target(&self) -> bool {
        self.claude
            || self.claude_desktop
            || self.codex
            || self.opencode
            || self.cursor
            || self.gemini
            || self.antigravity
            || self.vscode
    }
}

#[derive(Debug, Clone)]
enum McpTarget {
    Stdio { bin_path: String, runtime: &'static str },
    Http { url: String, key: Option<String> },
}

impl McpTarget {
    fn has_key(&self) -> bool {
        matches!(self, Self::Http { key: Some(_), .. })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DetectedApp {
    ClaudeCode,
    ClaudeDesktop,
    Codex,
    OpenCode,
    CursorGrok,
    Antigravity,
    GeminiCli,
}

impl DetectedApp {
    fn label(self) -> &'static str {
        match self {
            Self::ClaudeCode => "Claude Code",
            Self::ClaudeDesktop => "Claude Desktop",
            Self::Codex => "Codex (CLI & Desktop App)",
            Self::OpenCode => "OpenCode",
            Self::CursorGrok => "Grok Build (formerly Cursor)",
            Self::Antigravity => "Antigravity (CLI & Desktop App)",
            Self::GeminiCli => "Gemini CLI",
        }
    }

    fn flag(self) -> &'static str {
        match self {
            Self::ClaudeCode => "--claude",
            Self::ClaudeDesktop => "--claude-desktop",
            Self::Codex => "--codex",
            Self::OpenCode => "--opencode",
            Self::CursorGrok => "--cursor",
            Self::Antigravity => "--antigravity",
            Self::GeminiCli => "--gemini",
        }
    }
}

fn quote_if_spaces(path: &str) -> String {
    if path.contains(' ') {
        format!("\"{path}\"")
    } else {
        path.to_string()
    }
}

pub(crate) fn codex_home_dir(home: &Path) -> PathBuf {
    std::env::var("CODEX_HOME")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(".codex"))
}

pub(crate) fn claude_desktop_config_path(home: &Path) -> PathBuf {
    #[cfg(target_os = "windows")]
    {
        if let Ok(appdata) = std::env::var("APPDATA") {
            let trimmed = appdata.trim();
            if !trimmed.is_empty() {
                return PathBuf::from(trimmed)
                    .join("Claude")
                    .join("claude_desktop_config.json");
            }
        }
        home.join("AppData")
            .join("Roaming")
            .join("Claude")
            .join("claude_desktop_config.json")
    }
    #[cfg(target_os = "macos")]
    {
        home.join("Library")
            .join("Application Support")
            .join("Claude")
            .join("claude_desktop_config.json")
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        if let Ok(xdg) = std::env::var("XDG_CONFIG_HOME") {
            let trimmed = xdg.trim();
            if !trimmed.is_empty() {
                return PathBuf::from(trimmed)
                    .join("Claude")
                    .join("claude_desktop_config.json");
            }
        }
        home.join(".config")
            .join("Claude")
            .join("claude_desktop_config.json")
    }
}

pub(crate) fn opencode_config_path(home: &Path) -> PathBuf {
    home.join(".config").join("opencode").join("opencode.json")
}

fn binary_on_paths(dirs: &[PathBuf], names: &[&str]) -> bool {
    let exts: &[&str] = if cfg!(windows) {
        &[".exe", ".cmd", ".bat", ""]
    } else {
        &[""]
    };
    names.iter().any(|bin| {
        dirs.iter()
            .any(|d| exts.iter().any(|ext| d.join(format!("{bin}{ext}")).is_file()))
    })
}

fn detect_installed_apps_in(
    home: &Path,
    path_dirs: &[PathBuf],
    appdata: Option<&Path>,
    localappdata: Option<&Path>,
) -> Vec<DetectedApp> {
    let mut found = Vec::new();

    if binary_on_paths(path_dirs, &["claude"])
        || home.join(".claude").is_dir()
        || home.join(".claude.json").is_file()
    {
        found.push(DetectedApp::ClaudeCode);
    }

    let claude_desktop_dir = if cfg!(windows) {
        appdata
            .map(|a| a.join("Claude"))
            .unwrap_or_else(|| home.join("AppData").join("Roaming").join("Claude"))
    } else {
        claude_desktop_config_path(home)
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_default()
    };
    let claude_app_present = claude_desktop_dir.is_dir()
        || (cfg!(target_os = "macos") && Path::new("/Applications/Claude.app").exists());
    if claude_app_present {
        found.push(DetectedApp::ClaudeDesktop);
    }

    if binary_on_paths(path_dirs, &["codex"]) || codex_home_dir(home).is_dir() {
        found.push(DetectedApp::Codex);
    }

    if binary_on_paths(path_dirs, &["opencode"])
        || home.join(".config").join("opencode").is_dir()
    {
        found.push(DetectedApp::OpenCode);
    }

    let cursor_appdata = cfg!(windows) && appdata.is_some_and(|a| a.join("Cursor").is_dir());
    let cursor_mac = cfg!(target_os = "macos")
        && (Path::new("/Applications/Cursor.app").exists()
            || Path::new("/Applications/Grok Build.app").exists());
    if binary_on_paths(path_dirs, &["grok", "cursor-agent", "cursor", "grok-build"])
        || home.join(".cursor").is_dir()
        || home.join(".grok").is_dir()
        || cursor_appdata
        || cursor_mac
    {
        found.push(DetectedApp::CursorGrok);
    }

    let agy_local = cfg!(windows) && localappdata.is_some_and(|a| a.join("Antigravity").is_dir());
    if binary_on_paths(path_dirs, &["agy"])
        || home.join(".gemini").join("config").is_dir()
        || agy_local
    {
        found.push(DetectedApp::Antigravity);
    }

    if binary_on_paths(path_dirs, &["gemini"])
        || home.join(".gemini").join("settings.json").is_file()
    {
        found.push(DetectedApp::GeminiCli);
    }

    found
}

fn target_for(opts: &InstallOptions, bin_path: &str, runtime: &'static str) -> McpTarget {
    if let Some(ref url) = opts.url {
        McpTarget::Http {
            url: url.trim().to_string(),
            key: opts
                .key
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string),
        }
    } else {
        McpTarget::Stdio {
            bin_path: bin_path.to_string(),
            runtime,
        }
    }
}

fn json_mcp_entry(target: &McpTarget) -> Value {
    match target {
        McpTarget::Stdio { bin_path, runtime } => json!({
            "command": bin_path,
            "args": ["mcp", "--runtime", runtime]
        }),
        McpTarget::Http { url, key } => {
            let mut server = json!({ "url": url });
            if let Some(k) = key {
                server["headers"] = json!({ "X-Skein-Key": k });
            }
            server
        }
    }
}

fn opencode_mcp_entry(target: &McpTarget) -> Value {
    match target {
        McpTarget::Stdio { bin_path, runtime } => json!({
            "type": "local",
            "command": [bin_path, "mcp", "--runtime", runtime]
        }),
        McpTarget::Http { url, key } => {
            let mut server = json!({
                "type": "remote",
                "url": url
            });
            if let Some(k) = key {
                server["headers"] = json!({ "X-Skein-Key": k });
            }
            server
        }
    }
}

fn toml_string(s: &str) -> String {
    serde_json::to_string(s).unwrap_or_else(|_| format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\"")))
}

fn render_toml_skein_section(target: &McpTarget) -> String {
    match target {
        McpTarget::Stdio { bin_path, runtime } => format!(
            "[mcp_servers.skein]\ncommand = {}\nargs = [\"mcp\", \"--runtime\", {}]\n",
            toml_string(bin_path),
            toml_string(runtime)
        ),
        McpTarget::Http { url, key } => {
            let mut out = format!("[mcp_servers.skein]\nurl = {}\n", toml_string(url));
            if let Some(k) = key {
                out.push_str(&format!(
                    "http_headers = {{ \"X-Skein-Key\" = {} }}\n",
                    toml_string(k)
                ));
            }
            out
        }
    }
}

/// Safely merges `[mcp_servers.skein]` into a TOML config file (e.g. `~/.codex/config.toml` or `~/.grok/config.toml`).
/// Refuses to overwrite invalid TOML, and preserves all existing user tables, settings, and comments.
fn merge_toml_mcp_server(path: &Path, target: &McpTarget) -> Result<()> {
    let existing = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(e).with_context(|| format!("cannot read {}", path.display())),
    };
    let clean = existing.trim_start_matches('\u{feff}');
    let parsed: toml::Table = if clean.trim().is_empty() {
        toml::Table::new()
    } else {
        toml::from_str(clean)
            .with_context(|| format!("{} is not valid TOML, so Skein did not change it", path.display()))?
    };

    let section = render_toml_skein_section(target);
    let has_existing_skein = parsed
        .get("mcp_servers")
        .and_then(|v| v.as_table())
        .is_some_and(|t| t.contains_key("skein"));

    let updated = if clean.trim().is_empty() {
        section
    } else if !has_existing_skein {
        let mut out = clean.to_string();
        if !out.ends_with('\n') {
            out.push('\n');
        }
        if !out.ends_with("\n\n") {
            out.push('\n');
        }
        out.push_str(&section);
        out
    } else if let Some(replaced) = replace_toml_section(clean, "[mcp_servers.skein]", &section) {
        replaced
    } else {
        // Fallback when user wrote inline dotted keys like `mcp_servers.skein.command = ...`
        let mut tbl = parsed;
        let mcp = tbl
            .entry("mcp_servers".to_string())
            .or_insert_with(|| toml::Value::Table(toml::Table::new()));
        let Some(mcp_tbl) = mcp.as_table_mut() else {
            bail!(
                "`mcp_servers` in {} is not a table, so Skein did not change it",
                path.display()
            );
        };
        let mut skein_tbl = toml::Table::new();
        match target {
            McpTarget::Stdio { bin_path, runtime } => {
                skein_tbl.insert("command".into(), toml::Value::String(bin_path.clone()));
                skein_tbl.insert(
                    "args".into(),
                    toml::Value::Array(vec![
                        toml::Value::String("mcp".into()),
                        toml::Value::String("--runtime".into()),
                        toml::Value::String((*runtime).into()),
                    ]),
                );
            }
            McpTarget::Http { url, key } => {
                skein_tbl.insert("url".into(), toml::Value::String(url.clone()));
                if let Some(k) = key {
                    let mut hdrs = toml::Table::new();
                    hdrs.insert("X-Skein-Key".into(), toml::Value::String(k.clone()));
                    skein_tbl.insert("http_headers".into(), toml::Value::Table(hdrs));
                }
            }
        }
        mcp_tbl.insert("skein".into(), toml::Value::Table(skein_tbl));
        toml::to_string_pretty(&tbl)?
    };

    // Always validate final TOML before touching disk!
    let _: toml::Table = toml::from_str(&updated)
        .with_context(|| format!("internal error producing TOML for {}", path.display()))?;

    if let Some(p) = path.parent() {
        std::fs::create_dir_all(p)?;
    }
    std::fs::write(path, updated)?;
    if target.has_key() {
        skein_core::auth::enforce_owner_only_perms(path);
    }
    Ok(())
}

/// Replaces a top-level `[header]` section (including sub-tables like `[mcp_servers.skein.http_headers]`)
/// up to the next unrelated `[...]` table header, preserving all surrounding comments and formatting.
/// Where a table and its sub-tables stand in a TOML text: the first line, and the line after the last.
fn toml_section_lines(lines: &[&str], header: &str) -> Option<(usize, usize)> {
    let prefix = header.strip_suffix(']')?;
    let start = lines.iter().position(|l| l.trim() == header)?;
    let mut end = start + 1;
    while end < lines.len() {
        let t = lines[end].trim();
        if t.starts_with('[') && !t.starts_with("[[") {
            let is_subtable = t.starts_with(&format!("{prefix}."));
            if !is_subtable {
                break;
            }
        } else if t.starts_with("[[") {
            break;
        }
        end += 1;
    }
    // Walk back over blank lines and `#` comment lines that belong to the next table (or trailing notes).
    while end > start + 1 {
        let prev = lines[end - 1].trim();
        if prev.is_empty() || prev.starts_with('#') {
            end -= 1;
        } else {
            break;
        }
    }
    Some((start, end))
}

fn replace_toml_section(text: &str, header: &str, replacement: &str) -> Option<String> {
    let lines: Vec<&str> = text.lines().collect();
    let (start, end) = toml_section_lines(&lines, header)?;
    let mut out = String::new();
    for line in &lines[..start] {
        out.push_str(line);
        out.push('\n');
    }
    out.push_str(replacement);
    if end < lines.len() {
        if !lines[end].trim().is_empty() && !out.ends_with("\n\n") {
            out.push('\n');
        }
        for line in &lines[end..] {
            out.push_str(line);
            out.push('\n');
        }
    }
    Some(out)
}

fn merge_mcp_servers_json(path: &Path, target: &McpTarget) -> Result<()> {
    let mut doc = read_json_or_obj(path)?;
    if !doc["mcpServers"].is_object() {
        doc["mcpServers"] = json!({});
    }
    doc["mcpServers"]["skein"] = json_mcp_entry(target);
    write_json(path, &doc)?;
    if target.has_key() {
        skein_core::auth::enforce_owner_only_perms(path);
    }
    Ok(())
}

fn merge_opencode_json(path: &Path, target: &McpTarget) -> Result<()> {
    let mut doc = read_json_or_obj(path)?;
    if doc.get("$schema").is_none() {
        doc["$schema"] = json!("https://opencode.ai/config.json");
    }
    if !doc["mcp"].is_object() {
        doc["mcp"] = json!({});
    }
    if !doc["mcp"]["servers"].is_object() {
        doc["mcp"]["servers"] = json!({});
    }
    doc["mcp"]["servers"]["skein"] = opencode_mcp_entry(target);
    write_json(path, &doc)?;
    if target.has_key() {
        skein_core::auth::enforce_owner_only_perms(path);
    }
    Ok(())
}

/// Removes Skein's old project-level `skein-memory-and-git` hook entry from `.agents/hooks.json`
/// in `project_dir` so Antigravity does not fire every lifecycle hook twice alongside global hooks.
/// Leaves every other hook entry untouched, and leaves non-plain/broken JSON files alone.
fn remove_legacy_project_antigravity_hook(project_dir: &Path) -> Result<Option<PathBuf>> {
    let legacy = project_dir.join(".agents").join("hooks.json");
    if !legacy.is_file() {
        return Ok(None);
    }
    let Ok(mut doc) = read_json_or_obj(&legacy) else {
        return Ok(None);
    };
    let removed = doc
        .as_object_mut()
        .is_some_and(|obj| obj.remove("skein-memory-and-git").is_some());
    if !removed {
        return Ok(None);
    }
    write_json(&legacy, &doc)?;
    Ok(Some(legacy))
}

fn install_antigravity_global(home: &Path, bin_path: &str, target: &McpTarget) -> Result<(PathBuf, PathBuf)> {
    let config_dir = home.join(".gemini").join("config");
    let agy_mcp = config_dir.join("mcp_config.json");
    merge_mcp_servers_json(&agy_mcp, target)?;

    let hooks_path = config_dir.join("hooks.json");
    let mut hdoc = read_json_or_obj(&hooks_path)?;
    let cmd_bin = quote_if_spaces(bin_path);
    hdoc["skein-memory-and-git"] = json!({
        "enabled": true,
        "SessionStart": [{
            "type": "command",
            "command": format!("{cmd_bin} hook session-start --runtime antigravity --format antigravity"),
            "timeout": 30
        }],
        "PreToolUse": [{
            "matcher": "*",
            "hooks": [{
                "type": "command",
                "command": format!("{cmd_bin} hook pre-tool --runtime antigravity --format antigravity"),
                "timeout": 5
            }]
        }],
        "PostToolUse": [{
            "matcher": "*",
            "hooks": [{
                "type": "command",
                "command": format!("{cmd_bin} hook post-tool --runtime antigravity --format antigravity"),
                "timeout": 5
            }]
        }],
        "Stop": [{
            "type": "command",
            "command": format!("{cmd_bin} hook stop --runtime antigravity --format antigravity"),
            "timeout": 5
        }]
    });
    write_json(&hooks_path, &hdoc)?;
    Ok((agy_mcp, hooks_path))
}

/// Auto-wires Skein MCP, lifecycle hooks, Claude `statusLine`, and global Antigravity / Codex /
/// OpenCode / Grok Build (Cursor) / Claude Desktop configs. Never replaces user settings.
pub fn run_install(mut opts: InstallOptions) -> Result<()> {
    let bin_path = std::env::current_exe()
        .ok()
        .map(|p| p.display().to_string())
        .unwrap_or_else(|| "skein".to_string());
    let home = dirs::home_dir().unwrap_or_else(|| PathBuf::from("."));

    if !opts.any_explicit_target() {
        let path_dirs: Vec<PathBuf> = std::env::var_os("PATH")
            .map(|p| std::env::split_paths(&p).collect())
            .unwrap_or_default();
        let appdata = std::env::var("APPDATA")
            .ok()
            .map(|s| PathBuf::from(s.trim()))
            .filter(|p| !p.as_os_str().is_empty());
        let localappdata = std::env::var("LOCALAPPDATA")
            .ok()
            .map(|s| PathBuf::from(s.trim()))
            .filter(|p| !p.as_os_str().is_empty());
        let detected = detect_installed_apps_in(
            &home,
            &path_dirs,
            appdata.as_deref(),
            localappdata.as_deref(),
        );
        if detected.is_empty() {
            println!("No supported AI tools were detected automatically.");
            println!("Pass a specific target: --claude, --claude-desktop, --codex, --opencode, --cursor (or --grok), --antigravity, --gemini, or --vscode.");
            return Ok(());
        }
        println!("Found these AI tools on this computer:");
        for app in &detected {
            println!("  - {} ({})", app.label(), app.flag());
        }
        if !opts.yes {
            if !io::stdin().is_terminal() {
                println!(
                    "Run `skein install --yes` to connect all of them, or pass specific flags (for example: `skein install {}`).",
                    detected[0].flag()
                );
                return Ok(());
            }
            print!("Connect these to Skein? Existing settings are kept. [Y/n]: ");
            io::stdout().flush()?;
            let mut reply = String::new();
            io::stdin().read_line(&mut reply)?;
            if reply.trim().to_ascii_lowercase().starts_with('n') {
                println!("Cancelled. Nothing was changed.");
                return Ok(());
            }
        }
        for app in detected {
            match app {
                DetectedApp::ClaudeCode => opts.claude = true,
                DetectedApp::ClaudeDesktop => opts.claude_desktop = true,
                DetectedApp::Codex => opts.codex = true,
                DetectedApp::OpenCode => opts.opencode = true,
                DetectedApp::CursorGrok => opts.cursor = true,
                DetectedApp::Antigravity => opts.antigravity = true,
                DetectedApp::GeminiCli => opts.gemini = true,
            }
        }
    }

    if opts.claude {
        let settings_path = home.join(".claude").join("settings.json");
        let mut doc = read_json_or_obj(&settings_path)?;
        if !add_claude_hooks(&mut doc, &for_claude(&bin_path, cfg!(windows))) {
            println!("Kept your own statusLine. Skein's is `{bin_path} statusline`.");
        }
        write_json(&settings_path, &doc)?;

        let mcp_path = home.join(".claude.json");
        let target = target_for(&opts, &bin_path, "claude-code");
        merge_mcp_servers_json(&mcp_path, &target)?;
        println!(
            "Connected Claude Code MCP ({}) + memory hooks ({})",
            mcp_path.display(),
            settings_path.display()
        );
    }

    if opts.claude_desktop {
        // Claude Desktop's JSON config only supports local stdio MCP servers (`command`/`args`).
        let cd_path = claude_desktop_config_path(&home);
        let target = McpTarget::Stdio {
            bin_path: bin_path.clone(),
            runtime: "claude-desktop",
        };
        merge_mcp_servers_json(&cd_path, &target)?;
        println!(
            "Connected Claude Desktop MCP ({}). Restart Claude Desktop to load Skein.",
            cd_path.display()
        );
    }

    if opts.codex {
        let codex_cfg = codex_home_dir(&home).join("config.toml");
        let target = target_for(&opts, &bin_path, "codex");
        merge_toml_mcp_server(&codex_cfg, &target)?;
        println!(
            "Connected Codex CLI & Codex Desktop App ({}).",
            codex_cfg.display()
        );
    }

    if opts.opencode {
        let oc_cfg = opencode_config_path(&home);
        let target = target_for(&opts, &bin_path, "opencode");
        merge_opencode_json(&oc_cfg, &target)?;
        println!("Connected OpenCode MCP ({}).", oc_cfg.display());
    }

    if opts.cursor {
        let cursor_mcp = home.join(".cursor").join("mcp.json");
        let target = target_for(&opts, &bin_path, "cursor");
        merge_mcp_servers_json(&cursor_mcp, &target)?;
        println!(
            "Connected Grok Build (formerly Cursor) MCP ({}).",
            cursor_mcp.display()
        );
        let grok_dir = home.join(".grok");
        if grok_dir.is_dir() {
            let grok_cfg = grok_dir.join("config.toml");
            merge_toml_mcp_server(&grok_cfg, &target)?;
            println!("Connected Grok CLI MCP ({}).", grok_cfg.display());
        }
    }

    if opts.gemini {
        let gem_path = home.join(".gemini").join("settings.json");
        let target = target_for(&opts, &bin_path, "gemini");
        merge_mcp_servers_json(&gem_path, &target)?;
        println!("Connected Gemini CLI MCP ({}).", gem_path.display());
    }

    if opts.antigravity {
        let target = target_for(&opts, &bin_path, "antigravity");
        let (agy_mcp, hooks_path) = install_antigravity_global(&home, &bin_path, &target)?;
        println!(
            "Connected Antigravity MCP ({}) + global hooks ({}).",
            agy_mcp.display(),
            hooks_path.display()
        );
        if let Ok(cwd) = std::env::current_dir() {
            if let Ok(Some(legacy)) = remove_legacy_project_antigravity_hook(&cwd) {
                println!(
                    "Removed old project-level Skein hook from {} (global hooks now cover every project).",
                    legacy.display()
                );
            }
        }
    }

    if opts.vscode {
        println!(
            "VS Code / Grok Build (formerly Cursor) / Antigravity status-bar widget source lives in `ide/vscode-skein`.\n\
             Build & install with: `cd ide/vscode-skein && npm install && npm run build`"
        );
    }

    Ok(())
}

/// After an update: gives a Claude Code that Skein is connected to the hooks this version added, such as the listener.
/// Leaves a Claude Code alone that Skein was never connected to. Says whether it changed something.
/// Only where the hooks that are there call this very program (`running`: its path as `skein install` writes it). If
/// they call another `skein`, an older one or one in another folder, the new hooks would call something that program
/// does not know, so the file stays as it is.
pub fn add_new_claude_hooks(home: &Path, running: &str) -> Result<bool> {
    let settings_path = home.join(".claude").join("settings.json");
    let Ok(mut doc) = read_json_or_obj(&settings_path) else {
        return Ok(false);
    };
    let commands = |doc: &Value, event: &str| -> Vec<String> {
        let groups = doc["hooks"][event].as_array().cloned().unwrap_or_default();
        groups.iter().flat_map(|g| g["hooks"].as_array().cloned().unwrap_or_default()).filter_map(|h| h["command"].as_str().map(str::to_string)).collect()
    };
    let ours = commands(&doc, "Stop");
    let Some(bin) = ours.iter().filter(|c| c.contains("skein")).find_map(|c| c.strip_suffix(" hook stop --runtime claude-code")) else {
        return Ok(false);
    };
    if ours.iter().any(|c| c.ends_with(" hook listen --runtime claude-code")) {
        return Ok(false);
    }
    let same = if cfg!(windows) { bin.eq_ignore_ascii_case(running) } else { bin == running };
    if !same {
        return Ok(false);
    }
    add_claude_hooks(&mut doc, bin);
    write_json(&settings_path, &doc)?;
    Ok(true)
}

/// This program, as Skein writes it into the hooks of Claude Code.
pub(crate) fn this_program_for_claude() -> String {
    let bin = std::env::current_exe().map_or_else(|_| "skein".to_string(), |p| p.display().to_string());
    for_claude(&bin, cfg!(windows))
}

/// Settings for Claude Code with nothing but Skein's hooks in them.
pub(crate) fn only_our_claude_hooks() -> Value {
    let mut doc = json!({});
    add_claude_hooks(&mut doc, &this_program_for_claude());
    doc
}

/// Claude Code on Windows runs hooks in Git Bash, which takes every `\\` out of a path without quotes.
fn for_claude(path: &str, windows: bool) -> String {
    quote_if_spaces(&if windows { path.replace('\\', "/") } else { path.to_string() })
}

/// How long Claude Code lets the listener run before it ends it. The next turn starts a new one.
pub(crate) const LISTEN_SECS: u64 = 2_000_000;

/// Adds Skein's hooks next to the ones that are there, and replaces those of an earlier install.
/// Returns false when there is a statusLine that is not from Skein.
fn add_claude_hooks(doc: &mut Value, bin_path: &str) -> bool {
    let ours = |command: &Value, end: &str| command.as_str().is_some_and(|c| c.contains("skein") && c.ends_with(end));
    if !doc["hooks"].is_object() {
        doc["hooks"] = json!({});
    }
    for (event, hook) in [
        ("SessionStart", "session-start"),
        ("UserPromptSubmit", "user-prompt"),
        ("PreToolUse", "pre-tool"),
        ("PostToolUse", "post-tool"),
        ("PostToolUseFailure", "post-tool-failure"),
        ("Stop", "stop"),
        ("SessionEnd", "session-end"),
        ("PermissionRequest", "permission-request"),
    ] {
        let end = format!(" hook {hook} --runtime claude-code");
        let mut groups = doc["hooks"][event].as_array().cloned().unwrap_or_default();
        for group in &mut groups {
            if let Some(hooks) = group["hooks"].as_array_mut() {
                hooks.retain(|h| !ours(&h["command"], &end));
            }
        }
        groups.retain(|g| g["hooks"].as_array().is_none_or(|h| !h.is_empty()));
        let mut hook_entry = json!({"type": "command", "command": format!("{bin_path}{end}")});
        if event == "PermissionRequest" {
            // It waits for a person in the chat, a little longer than the Hub keeps the question open.
            hook_entry["timeout"] = json!(skein_core::db_approvals::APPROVAL_SECS + 60);
        }
        groups.push(json!({"hooks": [hook_entry]}));
        doc["hooks"][event] = json!(groups);
    }
    // The listener: runs beside the session and wakes it when a message arrives, also while it is idle. It starts with
    // the session and again after every turn, and the newest one stays.
    let end = " hook listen --runtime claude-code";
    for event in ["SessionStart", "Stop"] {
        let mut groups = doc["hooks"][event].as_array().cloned().unwrap_or_default();
        for group in &mut groups {
            if let Some(hooks) = group["hooks"].as_array_mut() {
                hooks.retain(|h| !ours(&h["command"], end));
            }
        }
        groups.retain(|g| g["hooks"].as_array().is_none_or(|h| !h.is_empty()));
        let listen = json!({"type": "command", "command": format!("{bin_path}{end}"), "asyncRewake": true, "timeout": LISTEN_SECS});
        groups.push(json!({"hooks": [listen]}));
        doc["hooks"][event] = json!(groups);
    }
    let free = doc["statusLine"].is_null() || ours(&doc["statusLine"]["command"], " statusline");
    if free {
        doc["statusLine"] = json!({"type": "command", "command": format!("{bin_path} statusline")});
    }
    free
}

/// Whether a command or an entry names this very program file, however its path was written: with `\` or `/`,
/// doubled as JSON and TOML do, in quotes or not.
fn names_program(text: &str, program: &str) -> bool {
    let plain = |s: &str| {
        let mut out = String::new();
        for c in s.chars().map(|c| if c == '\\' { '/' } else { c }) {
            if c != '/' || !out.ends_with('/') {
                out.push(if cfg!(windows) { c.to_ascii_lowercase() } else { c });
            }
        }
        out
    };
    let (text, program) = (plain(text), plain(program));
    !program.is_empty()
        && text.match_indices(&program).any(|(at, _)| text[at + program.len()..].chars().next().is_none_or(|next| matches!(next, '"' | '\'' | ' ')))
}

/// Takes Skein's hooks and its status line out of the settings of Claude Code. Everything else stays, also what
/// looks empty: a missing key is not written, and a group or an event of the person's own that had nothing in it is
/// theirs. `only`: see `remove_from_ai_tools`. True when something of Skein's was in there.
fn strip_claude_hooks(doc: &mut Value, only: Option<&str>) -> bool {
    let ours = |command: &Value, end: &str| {
        command.as_str().is_some_and(|c| c.contains("skein") && c.ends_with(end) && only.is_none_or(|program| names_program(c, program)))
    };
    let mut found = false;
    // `get_mut`, never `doc["hooks"]`: indexing a value that may be changed puts the key in when it is not there.
    if let Some(events) = doc.get_mut("hooks").and_then(Value::as_object_mut) {
        let mut emptied = Vec::new();
        for (event, groups) in events.iter_mut() {
            let Some(groups) = groups.as_array_mut() else { continue };
            let had = groups.len();
            groups.retain_mut(|group| {
                let Some(hooks) = group.get_mut("hooks").and_then(Value::as_array_mut) else { return true };
                let before = hooks.len();
                hooks.retain(|h| !(ours(&h["command"], " --runtime claude-code") && h["command"].as_str().is_some_and(|c| c.contains(" hook "))));
                found |= hooks.len() != before;
                hooks.len() == before || !hooks.is_empty()
            });
            if groups.is_empty() && had > 0 {
                emptied.push(event.clone());
            }
        }
        for event in &emptied {
            events.remove(event);
        }
        if events.is_empty() && !emptied.is_empty() {
            doc.as_object_mut().map(|d| d.remove("hooks"));
        }
    }
    if ours(doc.get("statusLine").and_then(|line| line.get("command")).unwrap_or(&Value::Null), " statusline") {
        doc.as_object_mut().map(|d| d.remove("statusLine"));
        found = true;
    }
    found
}

/// Takes Skein's own entries out of the settings of every AI tool it can set up, and leaves everything else in those
/// files as it is. With `apply: false` it only says which files have such entries. A file that is no plain JSON or
/// TOML is left alone, as at the installation.
///
/// `only`: the file of one `skein` program. Then only the entries that start that very program go. That is for a
/// second installation with a home folder of its own: the person's normal Skein keeps its entries. An entry that
/// names no program (a link to a Hub) stays then, too.
pub(crate) fn remove_from_ai_tools(home: &Path, apply: bool, only: Option<&str>) -> Vec<PathBuf> {
    let mut changed = Vec::new();
    let gemini = home.join(".gemini");
    // The file, and where in it Skein's entry is.
    let in_json: [(PathBuf, &[&str]); 7] = [
        (home.join(".claude.json"), &["mcpServers", "skein"]),
        (claude_desktop_config_path(home), &["mcpServers", "skein"]),
        (home.join(".cursor").join("mcp.json"), &["mcpServers", "skein"]),
        (gemini.join("settings.json"), &["mcpServers", "skein"]),
        (gemini.join("config").join("mcp_config.json"), &["mcpServers", "skein"]),
        (gemini.join("config").join("hooks.json"), &["skein-memory-and-git"]),
        (opencode_config_path(home), &["mcp", "servers", "skein"]),
    ];
    for (path, place) in in_json {
        let Some(mut doc) = path.is_file().then(|| read_json_or_obj(&path).ok()).flatten() else { continue };
        let (key, parents) = place.split_last().unwrap();
        let parent = parents.iter().try_fold(&mut doc, |at, name| at.get_mut(*name));
        let Some(parent) = parent.and_then(Value::as_object_mut) else { continue };
        let is_this = parent.get(*key).is_some_and(|entry| only.is_none_or(|program| names_program(&entry.to_string(), program)));
        if is_this && parent.remove(*key).is_some() && (!apply || write_json(&path, &doc).is_ok()) {
            changed.push(path);
        }
    }
    let claude = home.join(".claude").join("settings.json");
    if let Some(mut doc) = claude.is_file().then(|| read_json_or_obj(&claude).ok()).flatten() {
        if strip_claude_hooks(&mut doc, only) && (!apply || write_json(&claude, &doc).is_ok()) {
            changed.push(claude);
        }
    }
    for path in [codex_home_dir(home).join("config.toml"), home.join(".grok").join("config.toml")] {
        let Ok(text) = std::fs::read_to_string(&path) else { continue };
        let lines: Vec<&str> = text.lines().collect();
        let Some((start, end)) = toml_section_lines(&lines, "[mcp_servers.skein]") else { continue };
        if only.is_some_and(|program| !names_program(&lines[start..end].join("\n"), program)) {
            continue;
        }
        if let Some(without) = replace_toml_section(&text, "[mcp_servers.skein]", "") {
            if !apply || std::fs::write(&path, without).is_ok() {
                changed.push(path);
            }
        }
    }
    changed
}

/// A file that is there but cannot be read stays as it is. Starting empty would delete what is in it.
fn read_json_or_obj(path: &Path) -> Result<Value> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(json!({})),
        Err(e) => return Err(e).with_context(|| format!("cannot read {}", path.display())),
    };
    if text.trim().is_empty() {
        return Ok(json!({}));
    }
    let doc: Value = serde_json::from_str(text.trim_start_matches('\u{feff}'))
        .with_context(|| format!("{} is not plain JSON, so Skein did not change it", path.display()))?;
    anyhow::ensure!(doc.is_object(), "{} is not a JSON object, so Skein did not change it", path.display());
    Ok(doc)
}

fn write_json(path: &Path, doc: &Value) -> Result<()> {
    if let Some(p) = path.parent() {
        std::fs::create_dir_all(p)?;
    }
    std::fs::write(path, serde_json::to_string_pretty(doc)?)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use skein_core::test_dir::TestDir;

    #[test]
    fn uninstall_takes_out_what_install_put_in_and_nothing_else() {
        let home = TestDir::made("uninstall_tools");
        let claude = home.join(".claude/settings.json");
        let mcp = home.join(".claude.json");
        let codex = codex_home_dir(&home).join("config.toml");
        for file in [&claude, &mcp, &codex] {
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        }
        // What the person had before Skein came.
        let mine = json!({"matcher": "Bash", "hooks": [{"type": "command", "command": "my-check.sh"}]});
        let before = json!({"model": "opus", "hooks": {"PreToolUse": [mine]}});
        let others = json!({"mcpServers": {"github": {"command": "gh-mcp"}}, "theme": "dark"});
        let toml_before = "model = \"gpt\"\n\n[mcp_servers.other]\ncommand = \"x\"\n";
        // Then `skein install`.
        let mut with = before.clone();
        assert!(add_claude_hooks(&mut with, "/opt/skein"));
        write_json(&claude, &with).unwrap();
        let mut servers = others.clone();
        servers["mcpServers"]["skein"] = json!({"command": "/opt/skein", "args": ["mcp"]});
        write_json(&mcp, &servers).unwrap();
        std::fs::write(&codex, format!("{toml_before}\n[mcp_servers.skein]\ncommand = \"/opt/skein\"\nargs = [\"mcp\"]\n")).unwrap();

        let mut found = remove_from_ai_tools(&home, false, None);
        found.sort();
        assert_eq!(found, { let mut all = vec![claude.clone(), mcp.clone(), codex.clone()]; all.sort(); all }, "only looking");
        assert_eq!(read_json_or_obj(&claude).unwrap(), with, "and nothing changed yet");

        // A second installation, with a home folder of its own, only takes out what starts that very program.
        assert!(remove_from_ai_tools(&home, true, Some("/test/skein")).is_empty(), "the normal installation's entries are not its own");
        assert_eq!(read_json_or_obj(&claude).unwrap(), with);
        assert_eq!(remove_from_ai_tools(&home, true, None).len(), 3);
        assert_eq!(read_json_or_obj(&claude).unwrap(), before);
        assert_eq!(read_json_or_obj(&mcp).unwrap(), others);
        let codex_now = std::fs::read_to_string(&codex).unwrap();
        assert!(codex_now.contains("[mcp_servers.other]") && codex_now.contains("model = \"gpt\"") && !codex_now.contains("skein"), "{codex_now}");
        assert!(remove_from_ai_tools(&home, true, None).is_empty(), "a second time finds nothing");

        // Settings that had nothing but Skein's hooks are left as an empty object, not as a broken file.
        let mut only_ours = json!({});
        add_claude_hooks(&mut only_ours, "/opt/skein");
        assert!(strip_claude_hooks(&mut only_ours, None));
        assert_eq!(only_ours, json!({}));
        // Nothing is put in that was not there: no `"hooks": null`, which Claude Code may refuse the whole file for.
        let mut line_only = json!({"model": "opus", "statusLine": {"type": "command", "command": "/opt/skein statusline"}});
        assert!(strip_claude_hooks(&mut line_only, None));
        assert_eq!(line_only, json!({"model": "opus"}));
        // What the person left empty themselves stays as they left it.
        let theirs = json!({"hooks": {"Stop": [], "PreToolUse": [{"matcher": "Bash"}, {"hooks": []}]}});
        let mut same = theirs.clone();
        assert!(!strip_claude_hooks(&mut same, None));
        assert_eq!(same, theirs);

        // Two installations side by side: the test one takes out its own hooks, status line and servers, and leaves
        // those of the normal one, also when both stand in the same event.
        let mut both = json!({});
        add_claude_hooks(&mut both, "/home/alex/.local/bin/skein");
        let normal = both.clone();
        for (event, groups) in normal["hooks"].as_object().unwrap() {
            let test: Vec<Value> = groups.as_array().unwrap().iter().map(|g| serde_json::from_str(&g.to_string().replace("/home/alex/.local/bin/skein", "\\\"/tmp/try it/skein\\\"")).unwrap()).collect();
            both["hooks"][event].as_array_mut().unwrap().extend(test);
        }
        assert!(strip_claude_hooks(&mut both, Some("/tmp/try it/skein")));
        assert_eq!(both, normal);
        assert!(!strip_claude_hooks(&mut both, Some("/home/alex/.local/bin/skein-other")), "a longer name is another program");
        assert!(names_program(r#"{"command":"C:\\Users\\alex\\Skein\\skein.exe","args":["mcp"]}"#, "C:\\Users\\alex\\Skein\\skein.exe"));
        assert!(names_program("command = \"/opt/skein\"", "/opt/skein") && !names_program(r#"{"url":"https://hub.example/mcp"}"#, "/opt/skein"));
    }

    #[test]
    fn install_keeps_what_belongs_to_the_user() {
        let mine = json!({"matcher": "Bash", "hooks": [{"type": "command", "command": "my-check.sh"}]});
        let mut doc = json!({"model": "opus", "statusLine": {"command": "mine"}, "hooks": {"PreToolUse": [mine], "Notification": [mine]}});
        assert!(!add_claude_hooks(&mut doc, "/old/skein"));
        assert!(!add_claude_hooks(&mut doc, "/new/skein"), "a second install changes nothing but the path");
        assert_eq!(for_claude(r"C:\Tools\skein.exe", true), "C:/Tools/skein.exe");
        assert_eq!(for_claude(r"C:\My Tools\skein.exe", true), r#""C:/My Tools/skein.exe""#);
        assert_eq!(for_claude("/usr/local/bin/skein", false), "/usr/local/bin/skein");
        assert_eq!((&doc["model"], &doc["statusLine"]["command"]), (&json!("opus"), &json!("mine")));
        assert_eq!(doc["hooks"]["Notification"], json!([mine]));
        assert_eq!(doc["hooks"]["PreToolUse"][0], mine);
        assert_eq!(doc["hooks"]["PreToolUse"].as_array().unwrap().len(), 2);
        assert_eq!(doc["hooks"]["PreToolUse"][1]["hooks"][0]["command"], "/new/skein hook pre-tool --runtime claude-code");

        let mut empty = json!({});
        assert!(add_claude_hooks(&mut empty, "skein") && add_claude_hooks(&mut empty, "skein"));
        assert_eq!(empty["hooks"].as_object().unwrap().len(), 8);
        // The question for a permission waits for a person in the chat, so it gets more time than the others.
        assert_eq!(empty["hooks"]["PermissionRequest"][0]["hooks"][0], json!({"type": "command", "command": "skein hook permission-request --runtime claude-code", "timeout": 660}));
        assert_eq!(empty["hooks"]["PostToolUseFailure"][0]["hooks"][0]["command"], "skein hook post-tool-failure --runtime claude-code");
        // The listener runs in the background beside the session, at its start and after every turn, and only once each.
        for event in ["SessionStart", "Stop"] {
            let listen: Vec<&Value> = doc["hooks"][event].as_array().unwrap().iter().filter(|g| g["hooks"][0]["command"] == "/new/skein hook listen --runtime claude-code").collect();
            assert_eq!(listen.len(), 1, "{}", doc["hooks"][event]);
            assert_eq!((&listen[0]["hooks"][0]["asyncRewake"], &listen[0]["hooks"][0]["timeout"]), (&json!(true), &json!(LISTEN_SECS)));
        }
    }

    #[test]
    fn an_update_adds_the_listener_only_where_skein_is_connected() {
        let home = skein_core::test_dir::TestDir::made("new_hooks");
        std::fs::create_dir(home.join(".claude")).unwrap();
        let settings = home.join(".claude/settings.json");
        let read = || read_json_or_obj(&settings).unwrap();
        // Somebody else's Claude Code: nothing of Skein in it, and nothing is added.
        write_json(&settings, &json!({"hooks": {"Stop": [{"hooks": [{"type": "command", "command": "my-check.sh"}]}]}})).unwrap();
        assert!(!add_new_claude_hooks(&home, "/opt/skein").unwrap());
        assert_eq!(read()["hooks"]["Stop"].as_array().unwrap().len(), 1);

        // Connected by 3.1.1, which had no listener.
        let mut old = read();
        add_claude_hooks(&mut old, "/opt/skein");
        for event in ["SessionStart", "Stop"] {
            old["hooks"][event].as_array_mut().unwrap().retain(|g| !g["hooks"][0]["command"].as_str().unwrap().contains(" hook listen"));
        }
        write_json(&settings, &old).unwrap();
        // The hooks call another skein than the one that runs, such as an older one elsewhere: they stay as they are.
        assert!(!add_new_claude_hooks(&home, "/somewhere/else/skein").unwrap());
        assert_eq!(read(), old);
        assert!(add_new_claude_hooks(&home, "/opt/skein").unwrap());
        let now = read();
        assert_eq!(now["hooks"]["Stop"][2]["hooks"][0]["command"], "/opt/skein hook listen --runtime claude-code", "{now}");
        assert_eq!(now["hooks"]["Stop"][0]["hooks"][0]["command"], "my-check.sh");
        assert!(!add_new_claude_hooks(&home, "/opt/skein").unwrap(), "once is enough");
    }

    #[test]
    fn a_file_that_is_not_plain_json_is_left_alone() {
        let dir = TestDir::made("install");
        let path = dir.join("settings.json");
        assert_eq!(read_json_or_obj(&path).unwrap(), json!({}));
        for (text, fine) in [("", true), ("\u{feff}{\"a\":1}", true), ("{ // note\n}", false), ("[]", false)] {
            std::fs::write(&path, text).unwrap();
            assert_eq!(read_json_or_obj(&path).is_ok(), fine, "{text}");
        }
    }

    #[test]
    fn codex_config_toml_merges_preserving_comments_and_refuses_invalid_toml() {
        let dir = TestDir::made("codex_toml");
        let path = dir.join("config.toml");

        let orig = "# Keep my comment\n[tui]\nstatus_line = [\"model\"]\n\n[mcp_servers.other]\ncommand = \"echo\"\nargs = [\"hi\"]\n";
        std::fs::write(&path, orig).unwrap();

        merge_toml_mcp_server(
            &path,
            &McpTarget::Stdio {
                bin_path: r"C:\Tools\skein.exe".into(),
                runtime: "codex",
            },
        )
        .unwrap();
        let text1 = std::fs::read_to_string(&path).unwrap();
        assert!(text1.contains("# Keep my comment"));
        let tbl1: toml::Table = toml::from_str(&text1).unwrap();
        assert_eq!(tbl1["tui"]["status_line"][0].as_str(), Some("model"));
        assert_eq!(tbl1["mcp_servers"]["other"]["command"].as_str(), Some("echo"));
        assert_eq!(tbl1["mcp_servers"]["skein"]["command"].as_str(), Some(r"C:\Tools\skein.exe"));

        // Second merge updates skein to HTTP with X-Skein-Key header without losing other sections
        merge_toml_mcp_server(
            &path,
            &McpTarget::Http {
                url: "https://hub.example/mcp?project=demo".into(),
                key: Some("sk_test_123".into()),
            },
        )
        .unwrap();
        let text2 = std::fs::read_to_string(&path).unwrap();
        assert!(text2.contains("# Keep my comment"));
        let tbl2: toml::Table = toml::from_str(&text2).unwrap();
        assert_eq!(tbl2["mcp_servers"]["other"]["command"].as_str(), Some("echo"));
        assert_eq!(tbl2["mcp_servers"]["skein"]["url"].as_str(), Some("https://hub.example/mcp?project=demo"));
        assert_eq!(tbl2["mcp_servers"]["skein"]["http_headers"]["X-Skein-Key"].as_str(), Some("sk_test_123"));
        assert!(tbl2["mcp_servers"]["skein"].get("command").is_none());

        // Broken TOML must NEVER be overwritten!
        std::fs::write(&path, "[broken\nfoo = ").unwrap();
        assert!(merge_toml_mcp_server(
            &path,
            &McpTarget::Stdio { bin_path: "skein".into(), runtime: "codex" }
        )
        .is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "[broken\nfoo = ");

    }

    #[test]
    fn opencode_cursor_and_antigravity_merge_preserving_user_entries() {
        let dir = TestDir::made("install_all");

        // OpenCode v2 preserves existing `claude-mem` server
        let oc = opencode_config_path(&dir);
        std::fs::create_dir_all(oc.parent().unwrap()).unwrap();
        std::fs::write(
            &oc,
            r#"{"$schema":"https://opencode.ai/config.json","mcp":{"servers":{"claude-mem":{"type":"local","command":["cm"]}}}}"#,
        )
        .unwrap();
        merge_opencode_json(
            &oc,
            &McpTarget::Stdio {
                bin_path: "/usr/local/bin/skein".into(),
                runtime: "opencode",
            },
        )
        .unwrap();
        let oc_doc: Value = serde_json::from_str(&std::fs::read_to_string(&oc).unwrap()).unwrap();
        assert_eq!(oc_doc["mcp"]["servers"]["claude-mem"]["type"], "local");
        assert_eq!(oc_doc["mcp"]["servers"]["skein"]["type"], "local");
        assert_eq!(
            oc_doc["mcp"]["servers"]["skein"]["command"],
            json!(["/usr/local/bin/skein", "mcp", "--runtime", "opencode"])
        );

        // Antigravity installs into global ~/.gemini/config/{mcp_config,hooks}.json preserving user hooks & servers
        let agy_dir = dir.join(".gemini").join("config");
        std::fs::create_dir_all(&agy_dir).unwrap();
        std::fs::write(agy_dir.join("mcp_config.json"), r#"{"mcpServers":{"mine":{"command":"x"}}}"#).unwrap();
        std::fs::write(agy_dir.join("hooks.json"), r#"{"my-lint":{"enabled":true}}"#).unwrap();
        let (mcp_p, hooks_p) = install_antigravity_global(
            &dir,
            r"C:\Program Files\Skein\skein.exe",
            &McpTarget::Stdio {
                bin_path: r"C:\Program Files\Skein\skein.exe".into(),
                runtime: "antigravity",
            },
        )
        .unwrap();
        let amcp: Value = serde_json::from_str(&std::fs::read_to_string(&mcp_p).unwrap()).unwrap();
        assert_eq!(amcp["mcpServers"]["mine"]["command"], "x");
        assert_eq!(amcp["mcpServers"]["skein"]["args"], json!(["mcp", "--runtime", "antigravity"]));
        let ahooks: Value = serde_json::from_str(&std::fs::read_to_string(&hooks_p).unwrap()).unwrap();
        assert_eq!(ahooks["my-lint"]["enabled"], true);
        assert!(ahooks["skein-memory-and-git"]["SessionStart"][0]["command"]
            .as_str()
            .unwrap()
            .starts_with(r#""C:\Program Files\Skein\skein.exe" hook session-start"#));

        // Detection finds only tools present in isolated home/bin
        let bin_dir = dir.join("bin");
        std::fs::create_dir_all(&bin_dir).unwrap();
        let ext = if cfg!(windows) { ".exe" } else { "" };
        std::fs::write(bin_dir.join(format!("opencode{ext}")), b"").unwrap();
        let found = detect_installed_apps_in(&dir, &[bin_dir], None, None);
        assert!(found.contains(&DetectedApp::OpenCode));
        assert!(found.contains(&DetectedApp::Antigravity));
        assert!(!found.contains(&DetectedApp::ClaudeCode));
        assert!(!found.contains(&DetectedApp::CursorGrok));

    }

    #[test]
    fn replace_toml_section_preserves_comments_above_next_table() {
        let orig = "# top comment\n[mcp_servers.skein]\ncommand = \"old-skein\"\nargs = [\"mcp\"]\n\n# keep me: other server\n# second comment line\n[mcp_servers.other]\ncommand = \"echo\"\n";
        let target = McpTarget::Stdio {
            bin_path: "new-skein".into(),
            runtime: "codex",
        };
        let replacement = render_toml_skein_section(&target);
        let once = replace_toml_section(orig, "[mcp_servers.skein]", &replacement).unwrap();
        assert!(once.contains("# top comment"));
        assert!(once.contains("# keep me: other server"));
        assert!(once.contains("# second comment line"));
        assert!(once.contains("[mcp_servers.other]"));
        let tbl: toml::Table = toml::from_str(&once).unwrap();
        assert_eq!(tbl["mcp_servers"]["skein"]["command"].as_str(), Some("new-skein"));
        assert_eq!(tbl["mcp_servers"]["other"]["command"].as_str(), Some("echo"));

        // Re-running must be idempotent and never accumulate blank lines or lose comments
        let twice = replace_toml_section(&once, "[mcp_servers.skein]", &replacement).unwrap();
        assert_eq!(once, twice);
    }

    #[test]
    fn remove_legacy_antigravity_project_hook_keeps_other_hooks_and_ignores_broken_json() {
        let dir = TestDir::new("agy_legacy");
        let agents = dir.join(".agents");
        std::fs::create_dir_all(&agents).unwrap();
        let hooks = agents.join("hooks.json");

        // Removes only `skein-memory-and-git` and keeps user hooks intact
        std::fs::write(
            &hooks,
            r#"{"skein-memory-and-git":{"enabled":true},"my-lint":{"enabled":true}}"#,
        )
        .unwrap();
        assert_eq!(
            remove_legacy_project_antigravity_hook(&dir).unwrap(),
            Some(hooks.clone())
        );
        let after: Value = serde_json::from_str(&std::fs::read_to_string(&hooks).unwrap()).unwrap();
        assert!(after.get("skein-memory-and-git").is_none());
        assert_eq!(after["my-lint"]["enabled"], true);

        // Second call is a no-op
        assert_eq!(remove_legacy_project_antigravity_hook(&dir).unwrap(), None);

        // Broken JSON stays untouched
        std::fs::write(&hooks, "{ // not plain json\n").unwrap();
        assert_eq!(remove_legacy_project_antigravity_hook(&dir).unwrap(), None);
        assert_eq!(std::fs::read_to_string(&hooks).unwrap(), "{ // not plain json\n");

    }

    #[test]
    fn writing_http_key_sets_owner_only_perms() {
        let dir = TestDir::made("key_perms");
        let target = McpTarget::Http {
            url: "https://hub.example/mcp?project=demo".into(),
            key: Some("sk_secret_test".into()),
        };
        let toml_p = dir.join("config.toml");
        let json_p = dir.join("mcp.json");
        let oc_p = dir.join("opencode.json");
        merge_toml_mcp_server(&toml_p, &target).unwrap();
        merge_mcp_servers_json(&json_p, &target).unwrap();
        merge_opencode_json(&oc_p, &target).unwrap();

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            for p in [&toml_p, &json_p, &oc_p] {
                let mode = std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
                assert_eq!(mode, 0o600, "{} should be 0600 when a key is written", p.display());
            }
        }
    }
}
