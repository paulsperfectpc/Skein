use anyhow::Result;
use serde_json::{json, Value};
use std::io::{self, Write};
use std::path::PathBuf;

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
        println!("  1) Ollama (Local Free — Recommended: qwen3:4b or qwen2.5-coder:7b)");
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
                cfg.memory.model = prompt_default("Gemini model", "gemini-2.5-flash-lite")?;
            }
            "4" => {
                cfg.memory.provider = "openrouter".into();
                cfg.memory.base_url = "https://openrouter.ai/api/v1".into();
                cfg.memory.model = prompt_default("OpenRouter model", "google/gemini-2.5-flash-lite")?;
            }
            "5" => {
                cfg.memory.provider = "openai".into();
                cfg.memory.base_url = "https://api.openai.com/v1".into();
                cfg.memory.model = prompt_default("OpenAI model", "gpt-4o-mini")?;
            }
            "6" => {
                cfg.memory.provider = "anthropic".into();
                cfg.memory.base_url = "https://api.anthropic.com".into();
                cfg.memory.model = prompt_default("Anthropic model", "claude-haiku-4-5")?;
            }
            "7" => {
                cfg.memory.provider = "deterministic".into();
                cfg.memory.model = "none".into();
            }
            _ => {
                cfg.memory.provider = "ollama".into();
                cfg.memory.base_url = prompt_default("Ollama URL", "http://127.0.0.1:11434")?;
                cfg.memory.model = prompt_default("Ollama model (8GB VRAM sweet spot: qwen3:4b)", "qwen3:4b")?;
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

/// Auto-wires thin `skein mcp`, lifecycle hooks, Claude `statusLine`, and native Antigravity configs.
pub fn run_install(claude: bool, codex: bool, gemini: bool, antigravity: bool, vscode: bool) -> Result<()> {
    let bin_path = std::env::current_exe()
        .ok()
        .map(|p| p.display().to_string())
        .unwrap_or_else(|| "skein".to_string());
    let home = dirs::home_dir().unwrap_or_else(|| PathBuf::from("."));

    if claude {
        let settings_path = home.join(".claude").join("settings.json");
        let mut doc = read_json_or_obj(&settings_path);
        doc["statusLine"] = json!({
            "type": "command",
            "command": format!("{bin_path} statusline")
        });
        doc["hooks"] = json!({
            "SessionStart": [{"hooks": [{"type": "command", "command": format!("{bin_path} hook session-start --runtime claude-code")}]}],
            "UserPromptSubmit": [{"hooks": [{"type": "command", "command": format!("{bin_path} hook user-prompt --runtime claude-code")}]}],
            "PreToolUse": [{"hooks": [{"type": "command", "command": format!("{bin_path} hook pre-tool --runtime claude-code")}]}],
            "PostToolUse": [{"hooks": [{"type": "command", "command": format!("{bin_path} hook post-tool --runtime claude-code")}]}],
            "Stop": [{"hooks": [{"type": "command", "command": format!("{bin_path} hook stop --runtime claude-code")}]}],
            "SessionEnd": [{"hooks": [{"type": "command", "command": format!("{bin_path} hook session-end --runtime claude-code")}]}]
        });
        write_json(&settings_path, &doc)?;

        let mcp_path = home.join(".claude.json");
        let mut mcp_doc = read_json_or_obj(&mcp_path);
        if !mcp_doc["mcpServers"].is_object() {
            mcp_doc["mcpServers"] = json!({});
        }
        mcp_doc["mcpServers"]["skein"] = json!({
            "command": bin_path,
            "args": ["mcp", "--runtime", "claude-code"]
        });
        write_json(&mcp_path, &mcp_doc)?;
        println!(
            "Installed Claude Code MCP + 5 claude-mem hooks + live statusLine ({})",
            settings_path.display()
        );
    }

    if codex {
        let codex_mcp = home.join(".codex").join("skein-mcp.json");
        write_json(
            &codex_mcp,
            &json!({
                "mcpServers": {
                    "skein": {
                        "command": bin_path,
                        "args": ["mcp", "--runtime", "codex"]
                    }
                }
            }),
        )?;
        println!(
            "Wrote Codex MCP snippet to {} (and run `skein top --compact` in a split pane for the live HUD)",
            codex_mcp.display()
        );
    }

    if gemini {
        let gem_path = home.join(".gemini").join("settings.json");
        let mut doc = read_json_or_obj(&gem_path);
        if !doc["mcpServers"].is_object() {
            doc["mcpServers"] = json!({});
        }
        doc["mcpServers"]["skein"] = json!({
            "command": bin_path,
            "args": ["mcp", "--runtime", "gemini"]
        });
        write_json(&gem_path, &doc)?;
        println!("Installed Gemini CLI MCP server in {}", gem_path.display());
    }

    if antigravity {
        // 1. Global Antigravity MCP config (`~/.gemini/config/mcp_config.json`)
        let agy_mcp = home.join(".gemini").join("config").join("mcp_config.json");
        let mut doc = read_json_or_obj(&agy_mcp);
        if !doc["mcpServers"].is_object() {
            doc["mcpServers"] = json!({});
        }
        doc["mcpServers"]["skein"] = json!({
            "command": bin_path,
            "args": ["mcp", "--runtime", "antigravity"]
        });
        write_json(&agy_mcp, &doc)?;

        // 2. Workspace Antigravity lifecycle hooks (`.agents/hooks.json` with camelCase protojson contract!)
        if let Ok(cwd) = std::env::current_dir() {
            let hooks_path = cwd.join(".agents").join("hooks.json");
            let mut hdoc = read_json_or_obj(&hooks_path);
            hdoc["skein-memory-and-git"] = json!({
                "enabled": true,
                "SessionStart": [{
                    "type": "command",
                    "command": format!("{bin_path} hook session-start --runtime antigravity --format antigravity"),
                    "timeout": 5
                }],
                "PreToolUse": [{
                    "matcher": "*",
                    "hooks": [{
                        "type": "command",
                        "command": format!("{bin_path} hook pre-tool --runtime antigravity --format antigravity"),
                        "timeout": 5
                    }]
                }],
                "PostToolUse": [{
                    "matcher": "*",
                    "hooks": [{
                        "type": "command",
                        "command": format!("{bin_path} hook post-tool --runtime antigravity --format antigravity"),
                        "timeout": 5
                    }]
                }],
                "Stop": [{
                    "type": "command",
                    "command": format!("{bin_path} hook stop --runtime antigravity --format antigravity"),
                    "timeout": 5
                }]
            });
            write_json(&hooks_path, &hdoc)?;
            println!(
                "Installed Antigravity MCP ({}) + workspace hooks ({})",
                agy_mcp.display(),
                hooks_path.display()
            );
        } else {
            println!("Installed Antigravity MCP server in {}", agy_mcp.display());
        }
    }

    if vscode {
        println!(
            "VS Code / Cursor / Antigravity status-bar widget source lives in `ide/vscode-skein`.\n\
             Build & install with: `cd ide/vscode-skein && npm install && npm run build`"
        );
    }

    if !claude && !codex && !gemini && !antigravity && !vscode {
        println!("Specify at least one target: --claude, --codex, --gemini, --antigravity, or --vscode");
    }

    Ok(())
}

fn read_json_or_obj(path: &PathBuf) -> Value {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .filter(|v: &Value| v.is_object())
        .unwrap_or_else(|| json!({}))
}

fn write_json(path: &PathBuf, doc: &Value) -> Result<()> {
    if let Some(p) = path.parent() {
        std::fs::create_dir_all(p)?;
    }
    std::fs::write(path, serde_json::to_string_pretty(doc)?)?;
    Ok(())
}
