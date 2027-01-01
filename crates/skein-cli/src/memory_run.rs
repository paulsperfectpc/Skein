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
use skein_hub::{byom::{sample_request, MAX_ANSWER_TOKENS}, server_model::{self, MODELS}};

use skein_hub::machine::Machine;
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
/// An agent makes a note for almost every step. With slower ones, they pile up.
const NOTE_WITHIN: u64 = 45;

/// shortcut: an installed worker only knows the usual address of Ollama, until somebody needs another one.
fn ollama_url() -> String {
    std::env::var("SKEIN_OLLAMA_URL").unwrap_or_else(|_| "http://127.0.0.1:11434".to_string())
}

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
    /// The hardware and the speed, for the page where the owner chooses this computer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub about: Option<String>,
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

    /// The model for a tool that runs it somewhere else.
    fn small_model(self) -> &'static str {
        if self == Self::Codex { "gpt-6-luna" } else { "haiku" }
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
                let mut args = vec![
                    "exec",
                    "--skip-git-repo-check",
                    "--ephemeral",
                    "--ignore-user-config",
                    "--ignore-rules",
                    "--no-subagents",
                    "--no-read-memories",
                    "--sandbox",
                    "read-only",
                    "--color",
                    "never",
                    "--model",
                    model,
                    "--web-search",
                    "disabled",
                    "--effort",
                    "low",
                ];
                for off in [
                    "approval_policy=\"never\"",
                    "features.shell_tool=false",
                    "features.unified_exec=false",
                    "features.view_image=false",
                    "features.apps=false",
                    "features.multi_agent=false",
                    "features.remote_plugin=false",
                    "features.plugins=false",
                    "features.hooks=false",
                    "features.memories=false",
                    "features.goals=false",
                    "features.sleep_tool=false",
                    "features.browser_use=false",
                    "features.computer_use=false",
                    "features.image_generation=false",
                    "features.code_mode_host=false",
                    "skills.bundled.enabled=false",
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
            #[cfg(windows)]
            cmd.creation_flags(0x0800_0000);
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
    let url = format!("{}{path}", ollama_url());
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
    let load = || load_runner_config(path).context("connect this computer first: skein login <address> <CODE>");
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
            bail!("this Skein belongs to someone else. Its notes come from every project, so only its owner's computers write them");
        }
        let machine = Machine::look();
        let with = match with {
            Some(with) => with,
            None => choose(&machine).await?,
        };
        Some(if with == MemoryWith::Ollama {
            wait_for_ollama().await?;
            model_here(&machine, model).await?
        } else {
            if !with.is_here().await {
                bail!("{} was not found on this computer", with.label());
            }
            MemoryTool { with, model: model.unwrap_or_else(|| with.small_model().to_string()), about: None }
        })
    };
    let mut cfg = load()?;
    cfg.memory = tool.clone();
    save_runner_config(path, &cfg)?;
    match tool {
        Some(tool) => println!("`{tool}` is ready to write memory notes. Go back to your Skein in the browser and choose this computer there."),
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

async fn choose(machine: &Machine) -> Result<MemoryWith> {
    println!("This computer: {machine}.");
    let asks = std::io::stdin().is_terminal();
    let fits = machine.model();
    if fits.is_none() {
        println!("That is not enough for an AI model of its own.");
    }
    let ollama = MemoryWith::Ollama.is_here().await;
    // Nobody is there to say yes to a download of some GB, so then it has to be there already.
    let ready = ollama && (asks || model_is_here(fits.map_or("", |m| m.name)).await?);
    let mut here = Vec::new();
    if fits.is_some() && (asks || ready) {
        here.push(MemoryWith::Ollama);
    }
    for with in [MemoryWith::Claude, MemoryWith::Codex] {
        if with.is_here().await {
            here.push(with);
        }
    }
    let Some(first) = here.first().copied() else {
        bail!("found nothing here that can write notes. Install Ollama, Claude Code or Codex, then run: skein runner memory on");
    };
    if !asks {
        return Ok(first);
    }
    println!("What should write the memory notes?");
    for (n, with) in here.iter().enumerate() {
        match (with, fits) {
            (MemoryWith::Ollama, Some(model)) => println!(
                "  {}  An AI model on this computer: {}, {:.1} GB (free{})",
                n + 1,
                model.name,
                model.download as f64 / 1e9,
                if ollama { "" } else { ", needs the free program Ollama" }
            ),
            _ => println!("  {}  {} (counts toward the plan you have there)", n + 1, with.label()),
        }
    }
    loop {
        let answer = ask("Number:")?;
        if let Some(with) = answer.parse::<usize>().ok().and_then(|n| here.get(n.checked_sub(1)?)) {
            return Ok(*with);
        }
    }
}

async fn wait_for_ollama() -> Result<()> {
    if MemoryWith::Ollama.is_here().await {
        return Ok(());
    }
    let get = "Get Ollama from https://ollama.com/download and start it";
    if !std::io::stdin().is_terminal() {
        bail!("Ollama does not answer on this computer. {get}");
    }
    println!("{get}. This goes on by itself as soon as it runs.");
    while !MemoryWith::Ollama.is_here().await {
        tokio::time::sleep(Duration::from_secs(3)).await;
    }
    Ok(())
}

async fn model_is_here(model: &str) -> Result<bool> {
    let tags = ollama("/api/tags", None, Duration::from_secs(10)).await?;
    let mut names = tags["models"].as_array().into_iter().flatten().filter_map(|m| m["name"].as_str());
    Ok(names.any(|n| n == model || n.strip_suffix(":latest") == Some(model)))
}

/// Downloads a model and lets it write a real note. A computer that is too slow gets a smaller one.
async fn model_here(machine: &Machine, wanted: Option<String>) -> Result<MemoryTool> {
    let chosen = wanted.is_some();
    let too_small = || format!("This computer ({machine}) is too small for an AI model of its own. Others can write the notes: skein runner memory on --with claude");
    let mut model = match wanted {
        Some(model) => model,
        None => machine.model().with_context(too_small)?.name.to_string(),
    };
    loop {
        if !model_is_here(&model).await? {
            println!("Downloading {model} with Ollama.");
            let shows = std::io::stdout().is_terminal();
            let news = |done: u64, total: u64| {
                if shows {
                    print!("\r{:>3} % of {:.1} GB ", done * 100 / total.max(1), total as f64 / 1e9);
                    let _ = std::io::stdout().flush();
                }
            };
            let result = server_model::pull(&ollama_url(), &model, news).await;
            if shows {
                println!();
            }
            result?;
        }
        println!("{model} writes a test note.");
        let secs = time_a_note(&model).await?;
        if secs <= NOTE_WITHIN || chosen {
            println!("Done, that took {secs} seconds.{}", if secs > NOTE_WITHIN { " That is slow, so notes will come late." } else { "" });
            let about = Some(format!("{machine}. A note takes {secs} {}.", if secs == 1 { "second" } else { "seconds" }));
            return Ok(MemoryTool { with: MemoryWith::Ollama, model, about });
        }
        println!("That took {secs} seconds. It is too slow, because agents make many notes.");
        let smaller = MODELS.last().filter(|m| m.name != model);
        model = smaller.with_context(|| "This computer is too slow for an AI model of its own. Others can write the notes: skein runner memory on --with claude")?.name.to_string();
    }
}

/// In seconds, without the time to load the model, which only the first note after a break needs.
async fn time_a_note(model: &str) -> Result<u64> {
    let (system, prompt, schema) = sample_request();
    let answer = ollama_note(model, system, &prompt, &schema).await?;
    let note = answer["message"]["content"].as_str().unwrap_or_default();
    if !serde_json::from_str::<Value>(note).is_ok_and(|n| n["title"].is_string()) {
        bail!("{model} answered, but not with a note. Try another model: skein runner memory on --with ollama --model <model>");
    }
    let took = |part: &str| answer[part].as_u64().unwrap_or(0);
    Ok(Duration::from_nanos(took("total_duration").saturating_sub(took("load_duration"))).as_secs().max(1))
}

async fn ollama_note(model: &str, system: &str, prompt: &str, schema: &Value) -> Result<Value> {
    let body = json!({
        "model": model, "stream": false, "think": false, "format": schema,
        "options": {"temperature": 0.1, "num_ctx": 8192, "num_predict": MAX_ANSWER_TOKENS},
        "messages": [{"role": "system", "content": system}, {"role": "user", "content": prompt}]
    });
    ollama("/api/chat", Some(body), WRITE_WITHIN).await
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
                Some(tool) => println!("[runner] `{tool}` writes memory notes here when Skein asks for them"),
                None => println!("[runner] No more memory notes from this computer"),
            }
            last = set.clone();
        }
        let Some(tool) = &set else {
            done = None;
            wait(&rt, &set, 3600).await;
            continue;
        };
        let body = json!({"runner_id": rt.cfg.runner_id, "name": rt.cfg.name, "model": tool.to_string(), "about": tool.about, "done": done});
        match rt.client.post_json_within("/api/v1/memory/computers/work", &body, Some(ANSWER_WITHIN)).await {
            Ok((status, answer)) if status.is_success() => {
                done = None;
                pause = LOOK_EVERY;
                let job = &answer["job"];
                // Switched off or changed while the Hub had nothing: tell the Hub when switching tools
                // so a waiting test call does not hang for 180s.
                if let Some(id) = job["id"].as_str() {
                    done = match set_here(&rt) {
                        Some(ref current) if Some(current) == set.as_ref() => {
                            Some(match write(&rt, tool, job).await {
                                Ok(text) => json!({"id": id, "text": text}),
                                Err(e) => json!({"id": id, "error": format!("{e:#}")}),
                            })
                        }
                        Some(_) => Some(json!({"id": id, "error": "memory tool changed on this computer, try again"})),
                        None => None,
                    };
                }
            }
            Ok((status, answer)) if matches!(status.as_u16(), 401 | 403 | 404) => {
                let why = answer["error"].as_str().unwrap_or("it may be an older Skein Server");
                eprintln!("[runner] Skein takes no memory notes from this computer ({status}: {why}). Asking again in 10 minutes");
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
        let answer = ollama_note(&tool.model, system, prompt, &job["schema"]).await?;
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
        for name in crate::runner::NOT_FOR_AGENTS {
            cmd.env_remove(name);
        }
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
    // It does not know one of the locks above. Then it writes nothing, and is never started with fewer.
    if ["unexpected argument", "unknown option"].iter().any(|e| err.contains(e)) {
        return Err("this version is too old for Skein. Update it, then try again".to_string());
    }
    let last = [said.as_str(), err.as_ref()].iter().find_map(|t| t.lines().map(str::trim).rfind(|l| !l.is_empty()).map(str::to_string));
    Err(last.unwrap_or_else(|| "it wrote nothing".to_string()).chars().take(200).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;
    use tokio::io::AsyncReadExt;

    /// An Ollama that is fast only with the small model, and starts without any.
    async fn slow_ollama(asked: Arc<Mutex<Vec<String>>>) -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move {
            let mut models: Vec<Value> = vec![];
            loop {
                let (mut stream, _) = listener.accept().await.unwrap();
                let mut request = Vec::new();
                let body = loop {
                    stream.read_buf(&mut request).await.unwrap();
                    let text = String::from_utf8_lossy(&request).into_owned();
                    let Some((head, body)) = text.split_once("\r\n\r\n") else { continue };
                    let length = head.lines().find_map(|l| l.to_ascii_lowercase().strip_prefix("content-length: ")?.parse().ok());
                    if body.len() >= length.unwrap_or(0) {
                        break serde_json::from_str::<Value>(body).unwrap_or_default();
                    }
                };
                let path = String::from_utf8_lossy(&request).split(' ').nth(1).unwrap().to_string();
                let model = body["model"].as_str().unwrap_or_default().to_string();
                asked.lock().unwrap().push(format!("{path} {model}").trim().to_string());
                let secs: u64 = if model == "qwen3:1.7b" { 9 } else { 80 };
                let answer = match path.as_str() {
                    "/api/pull" => {
                        models.push(json!({ "name": model }));
                        json!({"status": "success"})
                    }
                    "/api/chat" => json!({
                        "message": {"content": "{\"title\": \"All pages answer\"}"},
                        "total_duration": (secs + 30) * 1_000_000_000, "load_duration": 30_000_000_000_u64
                    }),
                    _ => json!({ "models": models }),
                }
                .to_string()
                    + "\n";
                let head = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", answer.len());
                stream.write_all((head + &answer).as_bytes()).await.unwrap();
            }
        });
        url
    }

    /// Whoever changes this list has to try it: ask the tool which tools it has, and let it read a file.
    #[test]
    fn a_tool_that_writes_notes_can_do_nothing_else() {
        let claude = r#"-p --model haiku --tools  --strict-mcp-config --setting-sources  --settings {"disableAllHooks":true} --disable-slash-commands --no-session-persistence --no-chrome --output-format json --system-prompt"#;
        assert_eq!(MemoryWith::Claude.arguments("haiku").join(" "), format!("{claude} {ROLE}"));
        let codex = "exec --skip-git-repo-check --ephemeral --ignore-user-config --ignore-rules --no-subagents --no-read-memories \
            --sandbox read-only --color never --model m --web-search disabled --effort low -c approval_policy=\"never\" \
            -c features.shell_tool=false -c features.unified_exec=false -c features.view_image=false -c features.apps=false \
            -c features.multi_agent=false -c features.remote_plugin=false -c features.plugins=false -c features.hooks=false \
            -c features.memories=false -c features.goals=false -c features.sleep_tool=false -c features.browser_use=false \
            -c features.computer_use=false -c features.image_generation=false -c features.code_mode_host=false \
            -c skills.bundled.enabled=false -";
        assert_eq!(MemoryWith::Codex.arguments("m").join(" "), codex);

        let old = b"error: unexpected argument '--no-subagents' found\n\nFor more information, try '--help'.\n";
        assert!(read(MemoryWith::Codex, false, b"", old).unwrap_err().contains("too old"));
    }

    #[tokio::test]
    async fn a_slow_computer_gets_a_smaller_model_or_an_honest_no() {
        let asked = Arc::new(Mutex::new(vec![]));
        std::env::set_var("SKEIN_OLLAMA_URL", slow_ollama(asked.clone()).await);

        let tool = model_here(&Machine::with(16, 8), None).await.unwrap();
        assert_eq!(tool.to_string(), "ollama qwen3:1.7b");
        assert_eq!(tool.about.as_deref(), Some("Test processor, 16 GB of memory. A note takes 9 seconds."));
        let asked = asked.lock().unwrap().clone();
        let pulls: Vec<_> = asked.iter().filter(|a| a.starts_with("/api/pull")).collect();
        assert_eq!(pulls, ["/api/pull gemma4:e2b", "/api/pull qwen3:1.7b"], "the best one is tried first");

        // Somebody who names a model gets it, slow or not.
        let tool = model_here(&Machine::with(16, 8), Some("qwen3:4b".into())).await.unwrap();
        assert!(tool.model == "qwen3:4b" && tool.about.unwrap().contains("80 seconds"));
        let no = model_here(&Machine::with(4, 2), None).await.unwrap_err().to_string();
        assert!(no.contains("too small") && no.contains("--with claude"), "{no}");
    }
}
