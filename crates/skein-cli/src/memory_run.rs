//! Memory notes written on this computer. The worker asks the Hub for a text, lets an AI tool of the person
//! here turn it into a note, and brings that back with the next question (CONTRACTS.md 7.6). The tool is the
//! vendor's own program with the sign-in it already has. The text comes from agents and files, so it can hold
//! anybody's orders: the tool gets no tools, no project files and no saved session.

use anyhow::{bail, Context, Result};
use clap::ValueEnum;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::fmt;
use std::io::{IsTerminal, Write};
use std::path::Path;
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::AsyncWriteExt;
use tokio::process::Command;

use skein_core::config::ClientConfig;

use crate::runner::{
    configure_process_group, kill_process_group, load_runner_config, refuse_for_woken_agents, save_runner_config,
    RunnerRuntime,
};

/// Set for a tool that writes a note. `skein hook` ends at once when it sees it.
pub const NOTE_ONLY: &str = "SKEIN_MEMORY_RUN";
const ROLE: &str = "You turn the text you get into a short note. You have no tools.";
/// The Hub waits 180 seconds for a note.
const WRITE_WITHIN: Duration = Duration::from_secs(170);
/// The Hub answers after at most 25 seconds.
const ANSWER_WITHIN: Duration = Duration::from_secs(40);
const LOOK_EVERY: u64 = 5;
/// shortcut: only Ollama at its usual address, until somebody needs it elsewhere.
const OLLAMA: &str = "http://127.0.0.1:11434";

#[derive(Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum MemorySwitch {
    On,
    Off,
}

/// OpenCode is missing on purpose: nothing documents how to start it without its tools.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ValueEnum)]
#[serde(rename_all = "lowercase")]
pub enum MemoryWith {
    Ollama,
    Claude,
    Codex,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryTool {
    pub with: MemoryWith,
    pub model: String,
}

impl fmt::Display for MemoryTool {
    /// The Hub counts everything that does not start with `ollama` toward the daily limit.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} {}", self.with.program(), self.model)
    }
}

impl MemoryWith {
    fn program(self) -> &'static str {
        match self {
            Self::Ollama => "ollama",
            Self::Claude => "claude",
            Self::Codex => "codex",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Ollama => "Ollama",
            Self::Claude => "Claude Code",
            Self::Codex => "Codex",
        }
    }

    fn small_model(self) -> &'static str {
        match self {
            Self::Ollama => "qwen3:4b",
            Self::Claude => "haiku",
            Self::Codex => "gpt-6-luna",
        }
    }

    /// Start options without any tool, MCP server, setting, instruction file or saved session. The text goes
    /// to standard input, because every program on the computer can read arguments.
    fn arguments(self, model: &str) -> Vec<&str> {
        match self {
            Self::Ollama => vec![],
            Self::Claude => vec![
                "-p",
                "--model",
                model,
                "--tools",
                "",
                "--strict-mcp-config",
                "--setting-sources",
                "",
                "--settings",
                r#"{"disableAllHooks":true}"#,
                "--disable-slash-commands",
                "--no-session-persistence",
                "--no-chrome",
                "--output-format",
                "json",
                "--system-prompt",
                ROLE,
            ],
            Self::Codex => {
                let mut args = vec!["exec", "--skip-git-repo-check", "--ephemeral", "--ignore-user-config", "--ignore-rules"];
                args.extend(["--sandbox", "read-only", "--color", "never", "--model", model]);
                for off in [
                    "features.shell_tool=false",
                    "features.unified_exec=false",
                    "features.view_image=false",
                    "features.apps=false",
                    "features.multi_agent=false",
                    "features.remote_plugin=false",
                    "features.hooks=false",
                    "features.memories=false",
                    "skills.bundled.enabled=false",
                    "web_search=\"disabled\"",
                    "model_reasoning_effort=\"low\"",
                ] {
                    args.extend(["-c", off]);
                }
                args.push("-");
                args
            }
        }
    }

    async fn is_here(self) -> bool {
        if self == Self::Ollama {
            return ollama("/api/version", None, Duration::from_secs(2)).await.is_ok();
        }
        for bin in binaries(self.program()) {
            let mut cmd = Command::new(bin);
            cmd.arg("--version").stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
            if cmd.status().await.is_ok_and(|s| s.success()) {
                return true;
            }
        }
        false
    }
}

fn binaries(program: &str) -> Vec<String> {
    if cfg!(windows) {
        vec![format!("{program}.exe"), format!("{program}.cmd")]
    } else {
        vec![program.to_string()]
    }
}

async fn ollama(path: &str, body: Option<Value>, within: Duration) -> Result<Value> {
    let http = reqwest::Client::builder().no_proxy().timeout(within).build()?;
    let url = format!("{OLLAMA}{path}");
    let request = body.map_or_else(|| http.get(&url), |b| http.post(&url).json(&b));
    let response = request.send().await.context("Ollama does not answer on this computer")?;
    let ok = response.status().is_success();
    let answer: Value = response.json().await.unwrap_or_default();
    if !ok {
        bail!("{}", answer["error"].as_str().unwrap_or("Ollama could not do it"));
    }
    Ok(answer)
}

// ---------- `skein runner memory` ----------

pub async fn set(path: &Path, state: Option<MemorySwitch>, with: Option<MemoryWith>, model: Option<String>) -> Result<()> {
    let load = || load_runner_config(path).context("connect this computer first: skein login <hub> <CODE>");
    let Some(state) = state else {
        if with.is_some() || model.is_some() {
            bail!("write `on` to switch it on: skein runner memory on --with claude");
        }
        match load()?.memory {
            Some(tool) => println!("`{tool}` writes memory notes on this computer. To stop it: skein runner memory off"),
            None => println!("This computer writes no memory notes. To switch it on: skein runner memory on"),
        }
        return Ok(());
    };
    refuse_for_woken_agents()?;
    let tool = if state == MemorySwitch::Off {
        None
    } else {
        load()?;
        if path.parent().is_some_and(|dir| ClientConfig::load_from(dir).is_member) {
            bail!("this Hub belongs to someone else. Its notes come from every project, so only its owner's computers write them");
        }
        let with = match with {
            Some(with) if !with.is_here().await => bail!("{} was not found on this computer", with.label()),
            Some(with) => with,
            None => choose().await?,
        };
        let model = model.unwrap_or_else(|| with.small_model().to_string());
        if with == MemoryWith::Ollama {
            download(&model).await?;
        }
        Some(MemoryTool { with, model })
    };
    let mut cfg = load()?;
    cfg.memory = tool.clone();
    save_runner_config(path, &cfg)?;
    match tool {
        Some(tool) => println!("`{tool}` is ready to write memory notes. Choose this computer in Skein, under Settings, Memory."),
        None => println!("This computer writes no more memory notes."),
    }
    Ok(())
}

fn ask(question: &str) -> Result<String> {
    print!("{question} ");
    std::io::stdout().flush()?;
    let mut line = String::new();
    std::io::stdin().read_line(&mut line)?;
    Ok(line.trim().to_ascii_lowercase())
}

async fn choose() -> Result<MemoryWith> {
    let mut here = Vec::new();
    for with in [MemoryWith::Ollama, MemoryWith::Claude, MemoryWith::Codex] {
        if with.is_here().await {
            here.push(with);
        }
    }
    let Some(first) = here.first().copied() else {
        bail!("found no Ollama, Claude Code or Codex on this computer. Install one of them, sign in to it, then run: skein runner memory on");
    };
    if here.len() == 1 || !std::io::stdin().is_terminal() {
        return Ok(first);
    }
    println!("What should write the memory notes?");
    for (n, with) in here.iter().enumerate() {
        let cost = if *with == MemoryWith::Ollama { "free, on this computer" } else { "counts toward the plan you have there" };
        println!("  {}  {} ({cost})", n + 1, with.label());
    }
    loop {
        let answer = ask("Number:")?;
        if let Some(with) = answer.parse::<usize>().ok().and_then(|n| here.get(n.checked_sub(1)?)) {
            return Ok(*with);
        }
        if answer.is_empty() {
            return Ok(first);
        }
    }
}

async fn download(model: &str) -> Result<()> {
    let tags = ollama("/api/tags", None, Duration::from_secs(10)).await?;
    let names = tags["models"].as_array().into_iter().flatten().filter_map(|m| m["name"].as_str());
    if names.into_iter().any(|n| n == model || n.strip_suffix(":latest") == Some(model)) {
        return Ok(());
    }
    let by_hand = format!("Ollama does not have the model yet. Run: ollama pull {model}");
    if !std::io::stdin().is_terminal() || ask(&format!("Download the model {model} with Ollama now? It has a few GB. [Y/n]"))?.starts_with('n') {
        bail!(by_hand);
    }
    let done = Command::new("ollama").args(["pull", model]).status().await;
    if !done.is_ok_and(|s| s.success()) {
        bail!(by_hand);
    }
    Ok(())
}

// ---------- In the worker ----------

fn set_here(rt: &RunnerRuntime) -> Option<MemoryTool> {
    load_runner_config(&rt.config_path).ok()?.memory
}

/// Waits, but only until somebody changes what is set.
async fn wait(rt: &RunnerRuntime, set: &Option<MemoryTool>, secs: u64) {
    for _ in 0..secs.div_ceil(LOOK_EVERY) {
        tokio::time::sleep(Duration::from_secs(LOOK_EVERY)).await;
        if set_here(rt) != *set {
            return;
        }
    }
}

pub async fn write_notes(rt: Arc<RunnerRuntime>) {
    let mut last = None;
    let mut done: Option<Value> = None;
    let mut pause = LOOK_EVERY;
    loop {
        let set = set_here(&rt);
        if set != last {
            match &set {
                Some(tool) => println!("[runner] `{tool}` writes memory notes here when the Hub asks for them"),
                None => println!("[runner] No more memory notes from this computer"),
            }
            last = set.clone();
        }
        let Some(tool) = &set else {
            done = None;
            wait(&rt, &set, 3600).await;
            continue;
        };
        let body = json!({"runner_id": rt.cfg.runner_id, "name": rt.cfg.name, "model": tool.to_string(), "done": done});
        match rt.client.post_json_within("/api/v1/memory/computers/work", &body, ANSWER_WITHIN).await {
            Ok((status, answer)) if status.is_success() => {
                done = None;
                pause = LOOK_EVERY;
                let job = &answer["job"];
                // Switched off or changed while the Hub had nothing: then it is not written like before.
                if let Some(id) = job["id"].as_str().filter(|_| set_here(&rt) == set) {
                    done = Some(match write(&rt, tool, job).await {
                        Ok(text) => json!({"id": id, "text": text}),
                        Err(e) => json!({"id": id, "error": format!("{e:#}")}),
                    });
                }
            }
            Ok((status, answer)) if matches!(status.as_u16(), 401 | 403 | 404) => {
                let why = answer["error"].as_str().unwrap_or("it may be an older Hub");
                eprintln!("[runner] The Hub takes no memory notes from this computer ({status}: {why}). Asking again in 10 minutes");
                done = None;
                wait(&rt, &set, 600).await;
            }
            _ => {
                wait(&rt, &set, pause).await;
                pause = (pause * 2).min(60);
            }
        }
    }
}

/// The error goes to the owner of the Hub. Nothing of the text or the note is printed here.
async fn write(rt: &RunnerRuntime, tool: &MemoryTool, job: &Value) -> Result<String> {
    let (system, prompt) = (job["system"].as_str().unwrap_or_default(), job["prompt"].as_str().unwrap_or_default());
    if tool.with == MemoryWith::Ollama {
        let body = json!({
            "model": tool.model, "stream": false, "think": false, "format": job["schema"],
            "options": {"temperature": 0.1, "num_ctx": 8192},
            "messages": [{"role": "system", "content": system}, {"role": "user", "content": prompt}]
        });
        let answer = ollama("/api/chat", Some(body), WRITE_WITHIN).await?;
        return Ok(answer["message"]["content"].as_str().unwrap_or_default().to_string());
    }
    let schema = &job["schema"];
    let text = format!("{system}\n\nAnswer only with a JSON object that fits this schema, nothing before or after it:\n{schema}\n\n{prompt}");
    let dir = std::env::temp_dir().join(format!("skein-note-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir(&dir)?;
    let note = run(rt, tool, &text, &dir).await;
    let _ = std::fs::remove_dir_all(&dir);
    note
}

async fn run(rt: &RunnerRuntime, tool: &MemoryTool, text: &str, dir: &Path) -> Result<String> {
    let label = tool.with.label();
    for bin in binaries(tool.with.program()) {
        let mut cmd = Command::new(bin);
        cmd.current_dir(dir)
            .env(NOTE_ONLY, "1")
            .args(tool.with.arguments(&tool.model))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        configure_process_group(&mut cmd);
        let mut child = match cmd.spawn() {
            Ok(child) => child,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => bail!("{label} could not be started: {e}"),
        };
        let pid = child.id().unwrap_or(0);
        rt.register_pgid(pid).await;
        let mut stdin = child.stdin.take().context("no standard input")?;
        let tell = async move {
            // A tool that ends early says why itself.
            let _ = stdin.write_all(text.as_bytes()).await;
        };
        let both = async { tokio::join!(tell, child.wait_with_output()).1 };
        let result = tokio::time::timeout(WRITE_WITHIN, both).await;
        if result.is_err() {
            kill_process_group(pid);
        }
        rt.unregister_pgid(pid).await;
        let output = result.with_context(|| format!("{label} took too long"))??;
        return read(tool.with, output.status.success(), &output.stdout, &output.stderr)
            .map_err(|why| anyhow::anyhow!("{label}: {why}"));
    }
    bail!("{label} was not found on this computer")
}

/// The note, or in one line why there is none.
fn read(with: MemoryWith, ok: bool, stdout: &[u8], stderr: &[u8]) -> std::result::Result<String, String> {
    let out = String::from_utf8_lossy(stdout);
    let mut said = out.trim().to_string();
    let mut ok = ok;
    if with == MemoryWith::Claude {
        if let Ok(answer) = serde_json::from_str::<Value>(&said) {
            ok &= answer["is_error"] != true;
            said = answer["result"].as_str().unwrap_or_default().to_string();
        }
    }
    if ok && !said.is_empty() {
        return Ok(said);
    }
    let err = String::from_utf8_lossy(stderr);
    let last = [said.as_str(), err.as_ref()].iter().find_map(|t| t.lines().map(str::trim).rfind(|l| !l.is_empty()).map(str::to_string));
    Err(last.unwrap_or_else(|| "it wrote nothing".to_string()).chars().take(200).collect())
}
