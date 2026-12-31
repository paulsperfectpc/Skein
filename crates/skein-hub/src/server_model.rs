//! The memory model on the machine of the Hub: checks what the machine can run, finds Ollama there, downloads the model
//! and uses it.

use std::{collections::HashMap, sync::{Arc, OnceLock}, time::Duration};

use anyhow::{bail, Result};
use axum::{extract::State, http::{HeaderMap, Method, StatusCode}, Json};
use futures::StreamExt;
use serde::Serialize;
use serde_json::{json, Value};

use skein_core::config::MemoryConfig;

use crate::guest::{api_err, ApiErr};
use crate::machine::Machine;
use crate::server::{authorize, err_500, HubState};

pub(crate) const PATH: &str = "/api/v1/memory/server";
pub const GIB: u64 = 1024 * 1024 * 1024;

/// A model that writes good notes, and the machine it needs. The best one comes first.
pub struct Model {
    pub name: &'static str,
    pub download: u64,
    /// For the whole machine, next to everything else that runs there.
    pub memory: u64,
    /// Of a graphics card, to hold the model and the text.
    pub card: u64,
    /// Of the processor, when it has to do the work alone.
    pub threads: usize,
}

// shortcut: estimates from the size of the models, measure them when somebody reports a full machine
pub const MODELS: [Model; 3] = [
    // Four times as fast as qwen3:4b on a laptop with 16 GB, and it invents less.
    Model { name: "gemma4:e2b", download: 4_600_000_000, memory: 12 * GIB, card: 7 * GIB, threads: 8 },
    Model { name: "qwen3:4b", download: 2_500_000_000, memory: 12 * GIB, card: 5 * GIB, threads: 8 },
    Model { name: "qwen3:1.7b", download: 1_400_000_000, memory: 6 * GIB, card: 3 * GIB, threads: 4 },
];

/// Next to the Hub, on the machine around its container, and in the container that Skein's compose file has.
const PLACES: [&str; 3] = ["http://127.0.0.1:11434", "http://host.docker.internal:11434", "http://ollama:11434"];

#[derive(Clone, Default, Serialize)]
pub(crate) struct Download {
    model: String,
    completed: u64,
    total: u64,
    /// Downloaded, and it has written a test note.
    done: bool,
    error: Option<String>,
}

struct Found {
    base_url: String,
    models: Vec<String>,
}

async fn models_at(base_url: String) -> Option<Found> {
    let http = reqwest::Client::builder().timeout(Duration::from_secs(2)).build().ok()?;
    let answer: Value = http.get(format!("{base_url}/api/tags")).send().await.ok()?.error_for_status().ok()?.json().await.ok()?;
    let models = answer["models"].as_array()?.iter().filter_map(|m| m["name"].as_str().map(str::to_string)).collect();
    Some(Found { base_url, models })
}

pub fn total_memory() -> Option<u64> {
    if let Ok(info) = std::fs::read_to_string("/proc/meminfo") {
        let kib = info.lines().find_map(|l| l.strip_prefix("MemTotal:"))?.trim().trim_end_matches(" kB").parse::<u64>().ok()?;
        return Some(kib * 1024);
    }
    let (program, args): (&str, &[&str]) = if cfg!(windows) {
        ("powershell", &["-NoProfile", "-Command", "(Get-CimInstance Win32_ComputerSystem).TotalPhysicalMemory"])
    } else {
        ("sysctl", &["-n", "hw.memsize"])
    };
    crate::machine::output(program, args)?.parse().ok()
}

/// The best of our models that runs well. When nobody knows the memory, the smallest one.
fn model_for(machine: &Machine) -> Option<&'static Model> {
    machine.model().or_else(|| MODELS.last().filter(|_| machine.memory().is_none()))
}

/// Whether an address means the machine of the Hub, seen from the Hub itself or from inside its container.
fn is_here(base_url: &str) -> bool {
    let host = reqwest::Url::parse(base_url).ok().and_then(|u| u.host_str().map(str::to_string)).unwrap_or_default();
    ["127.0.0.1", "localhost", "[::1]"].contains(&host.as_str())
        || (skein_core::auth::in_container() && ["host.docker.internal", "ollama", "172.17.0.1"].contains(&host.as_str()))
}

struct Look {
    found: Option<Found>,
    machine: &'static Machine,
    /// The model of `model` writes the notes already.
    in_use: bool,
    /// The model to use, and what still has to be downloaded for it.
    model: Option<(String, u64)>,
}

async fn look(state: &HubState) -> Look {
    let current = state.config.read().unwrap().memory.clone();
    let own = (current.provider == "ollama").then(|| current.base_url.trim().trim_end_matches('/').to_string()).filter(|u| is_here(u));
    // The two names mean something only inside a container. Elsewhere any machine in the network can have them.
    let usual = &PLACES[..if skein_core::auth::in_container() { PLACES.len() } else { 1 }];
    let places = own.into_iter().chain(usual.iter().map(|p| p.to_string())).map(models_at);
    let found = futures::future::join_all(places).await.into_iter().flatten().next();

    static MACHINE: OnceLock<Machine> = OnceLock::new();
    let looked = tokio::task::spawn_blocking(|| MACHINE.get_or_init(Machine::look)).await;
    let machine = looked.unwrap_or_else(|_| MACHINE.get_or_init(|| Machine::with(0, 0)));

    let there = |name: &str| found.as_ref().is_some_and(|f| f.models.iter().any(|m| m == name));
    let installed = [current.model.as_str()].into_iter().chain(MODELS.map(|m| m.name)).find(|m| there(m));
    let model = match installed {
        Some(name) => Some((name.to_string(), 0)),
        None => model_for(machine).map(|m| (m.name.to_string(), m.download)),
    };
    let in_use = found.as_ref().is_some_and(|f| current.provider == "ollama" && f.base_url == current.base_url.trim().trim_end_matches('/'))
        && installed == Some(current.model.as_str());
    Look { machine, in_use, model, found }
}

fn answer(state: &HubState, look: &Look) -> Json<Value> {
    Json(json!({
        "ollama": look.found.as_ref().map(|f| &f.base_url),
        "docker": skein_core::auth::in_container(),
        "machine": look.machine.to_string(),
        "threads": look.machine.threads(),
        "memory_bytes": look.machine.memory(),
        "in_use": look.in_use,
        "model": look.model.as_ref().map(|m| &m.0),
        "download_bytes": look.model.as_ref().map(|m| m.1),
        "download": *state.model_download.read().unwrap(),
    }))
}

pub(crate) async fn get(State(state): State<Arc<HubState>>, headers: HeaderMap) -> Result<Json<Value>, ApiErr> {
    authorize(&state, &headers, &Method::GET, PATH, b"", None, true)?;
    let look = look(&state).await;
    Ok(answer(&state, &look))
}

/// Uses the model that `get` names. It goes on when the browser is closed.
pub(crate) async fn start(State(state): State<Arc<HubState>>, headers: HeaderMap) -> Result<Json<Value>, ApiErr> {
    let ctx = authorize(&state, &headers, &Method::POST, PATH, b"", None, true)?;
    let look = look(&state).await;
    let Some(found) = &look.found else {
        return Err(api_err(StatusCode::CONFLICT, "ERR:NO_OLLAMA", "Ollama does not answer on this server."));
    };
    let Some((model, size)) = look.model.clone() else {
        return Err(api_err(StatusCode::CONFLICT, "ERR:TOO_SMALL", "This server is too small for a model."));
    };
    {
        let mut download = state.model_download.write().unwrap();
        if download.as_ref().is_some_and(|d| !d.done && d.error.is_none()) {
            drop(download);
            return Ok(answer(&state, &look));
        }
        *download = Some(Download { model: model.clone(), total: size, ..Default::default() });
    }
    let next = MemoryConfig {
        provider: "ollama".into(),
        base_url: found.base_url.clone(),
        model,
        ..state.config.read().unwrap().memory.clone()
    };
    state.use_memory_config(next.clone()).map_err(err_500)?;
    state.audit(&ctx, "hub", "http", "https", "memory.server_model", "global", next.model.as_bytes(), 0).await;

    let work = state.clone();
    tokio::spawn(async move {
        let result = download_and_test(&work, &next, size > 0).await;
        let error = result.err().map(|e| e.to_string());
        if let Some(error) = &error {
            work.byom.report(error);
        }
        if let Some(download) = work.model_download.write().unwrap().as_mut() {
            download.done = error.is_none();
            download.error = error;
        }
    });
    Ok(answer(&state, &look))
}

fn on_old_port(cfg: &MemoryConfig) -> bool {
    cfg.provider == "ollama" && cfg.base_url == PLACES[1]
}

/// Never away from an Ollama that answers: it may be somebody's own.
fn should_move(cfg: &MemoryConfig, at_old: Option<&Found>, at_new: Option<&Found>) -> bool {
    on_old_port(cfg) && at_old.is_none() && at_new.is_some_and(|f| f.models.contains(&cfg.model))
}

/// Skein's compose file used to open the port of its Ollama to the whole network, and Hubs went that way.
/// Now the port is closed, and the same Ollama answers only under its own name.
pub(crate) async fn follow_ollama(state: Arc<HubState>) {
    let [_, old, new] = PLACES;
    // Before the owner has chosen, the setup looks in all places by itself.
    if state.db.saved_settings().choose_memory || !state.db.has_owner_user().unwrap_or(false) {
        return;
    }
    // Both containers start at the same time.
    for _ in 0..12 {
        if !on_old_port(&state.config.read().unwrap().memory) {
            return;
        }
        let (at_old, at_new) = tokio::join!(models_at(old.into()), models_at(new.into()));
        if at_old.is_some() {
            return;
        }
        // Read again: the owner may have chosen something else meanwhile.
        let cfg = state.config.read().unwrap().memory.clone();
        if should_move(&cfg, at_old.as_ref(), at_new.as_ref()) {
            match state.use_memory_config(MemoryConfig { base_url: new.into(), ..cfg }) {
                Ok(()) => tracing::info!("the memory model moved from {old} to {new}"),
                Err(e) => tracing::warn!("could not save the new address of the memory model: {e:#}"),
            }
            return;
        }
        tokio::time::sleep(Duration::from_secs(5)).await;
    }
}

async fn download_and_test(state: &HubState, cfg: &MemoryConfig, missing: bool) -> Result<()> {
    if missing {
        let news = |completed, total| {
            if let Some(download) = state.model_download.write().unwrap().as_mut() {
                (download.completed, download.total) = (completed, total);
            }
        };
        pull(&cfg.base_url, &cfg.model, news).await?;
    }
    let test = state.byom.test_connection(cfg, None).await;
    if !test.ok {
        bail!("{}", test.detail);
    }
    *state.byom.problem.write().unwrap() = None;
    Ok(())
}

/// Lets Ollama download a model, and tells how many bytes of how many are there.
pub async fn pull(base_url: &str, model: &str, mut news_of: impl FnMut(u64, u64)) -> Result<()> {
    // While Ollama checks a finished download, it says nothing for a while.
    let http = reqwest::Client::builder().connect_timeout(Duration::from_secs(10)).read_timeout(Duration::from_secs(300)).build()?;
    let resp = http.post(format!("{base_url}/api/pull")).json(&json!({ "model": model })).send().await?;
    if !resp.status().is_success() {
        let status = resp.status();
        let said: Value = resp.json().await.unwrap_or_default();
        bail!("Ollama could not download {model}: {}", said["error"].as_str().map_or_else(|| status.to_string(), str::to_string));
    }
    let mut stream = resp.bytes_stream();
    let mut parts: HashMap<String, (u64, u64)> = HashMap::new();
    let mut waiting = Vec::new();
    while let Some(chunk) = stream.next().await {
        waiting.extend(chunk?);
        while let Some(end) = waiting.iter().position(|b| *b == b'\n') {
            let line: Vec<u8> = waiting.drain(..=end).collect();
            let news: Value = serde_json::from_slice(&line).unwrap_or_default();
            if let Some(error) = news["error"].as_str() {
                bail!("Ollama could not download {model}: {error}");
            }
            if news["status"] == "success" {
                return Ok(());
            }
            let (Some(part), Some(total)) = (news["digest"].as_str(), news["total"].as_u64()) else { continue };
            parts.insert(part.to_string(), (news["completed"].as_u64().unwrap_or(0), total));
            news_of(parts.values().map(|p| p.0).sum(), parts.values().map(|p| p.1).sum());
        }
    }
    bail!("The download stopped before it was complete. Try again, it goes on where it stopped.")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_closed_port_of_the_bundled_ollama_is_left() {
        let cfg = |provider: &str, base_url: &str| MemoryConfig {
            provider: provider.into(),
            base_url: base_url.into(),
            model: "qwen3:4b".into(),
            ..Default::default()
        };
        let has = |models: &[&str]| Found { base_url: String::new(), models: models.iter().map(|m| m.to_string()).collect() };
        let (old, bundled) = (cfg("ollama", PLACES[1]), has(&["other", "qwen3:4b"]));
        assert!(should_move(&old, None, Some(&bundled)));

        assert!(!should_move(&old, Some(&has(&[])), Some(&bundled)), "somebody's own Ollama answers there");
        assert!(!should_move(&old, None, None), "there is no other one");
        assert!(!should_move(&old, None, Some(&has(&["other"]))), "the other one lacks the model");
        for other in [cfg("lmstudio", PLACES[1]), cfg("ollama", PLACES[0]), cfg("ollama", "http://192.168.1.20:11434"), cfg("ollama", "http://host.docker.internal:11435")] {
            assert!(!should_move(&other, None, Some(&bundled)), "{} {}", other.provider, other.base_url);
        }
    }

    #[test]
    fn a_machine_gets_the_best_model_that_fits() {
        let fits = |memory, threads| model_for(&Machine::with(memory, threads)).map(|m| m.name);
        assert_eq!(fits(16, 8), Some("gemma4:e2b"));
        assert_eq!(fits(16, 4), Some("qwen3:1.7b"), "a slow processor");
        assert_eq!((fits(4, 8), fits(16, 2)), (None, None));
        assert!(total_memory().is_none_or(|m| m > GIB / 4));
    }

    #[test]
    fn only_this_machine_counts_as_this_server() {
        assert!(is_here("http://127.0.0.1:11434") && is_here("http://localhost:4000/"));
        for other in ["http://192.168.1.20:11434", "http://ollama:11434", "https://localhost.example.com", ""] {
            assert!(!is_here(other), "{other}");
        }
    }
}
