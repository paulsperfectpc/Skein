//! The Hubs this computer is signed in to. One is in use; every Hub keeps its own key and folders.

use anyhow::{bail, Context, Result};
use futures::StreamExt;
use serde::Serialize;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

use crate::client::SkeinClient;
use crate::runner::load_runner_config;
use crate::service;
use skein_core::config::{active_hub, hub_dir, skein_home_dir, ClientConfig};
use skein_core::security::sha256_hex;

#[derive(Serialize)]
pub struct Hub {
    #[serde(skip)]
    pub id: String,
    pub name: String,
    pub url: String,
    pub active: bool,
    /// Joined with an invite link: one project, and no agents are started here.
    pub guest: bool,
    /// Someone else's Hub, with an account of our own.
    pub member: bool,
    pub computer: String,
    pub folders: Vec<Folder>,
}

#[derive(Serialize)]
pub struct Folder {
    pub project: String,
    pub path: String,
    pub can_edit: bool,
}

fn clean(url: &str) -> String {
    url.trim().trim_end_matches('/').to_ascii_lowercase()
}

/// `https://skein.example.com/` -> `skein.example.com`
fn name_of(url: &str) -> String {
    let url = clean(url);
    url.split_once("://").map_or(url.as_str(), |(_, rest)| rest).to_string()
}

fn read(id: &str) -> Option<Hub> {
    let dir = hub_dir(id);
    if !dir.join("client.toml").exists() {
        return None;
    }
    let cfg = ClientConfig::load_from(&dir);
    let folders = load_runner_config(&dir.join("runner.toml")).map(|r| r.projects).unwrap_or_default();
    Some(Hub {
        id: id.to_string(),
        name: name_of(&cfg.hub_url),
        active: id == active_hub(),
        guest: cfg.invite_token.is_some(),
        member: cfg.is_member,
        computer: cfg.computer_name.unwrap_or_default(),
        folders: folders
            .into_iter()
            .map(|(project, f)| Folder { project, path: f.path, can_edit: f.can_edit })
            .collect(),
        url: cfg.hub_url,
    })
}

pub fn list() -> Vec<Hub> {
    let mut ids: Vec<String> = std::fs::read_dir(skein_home_dir().join("hubs"))
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|id| skein_core::config::is_hub_name(id))
        .collect();
    ids.sort();
    ids.insert(0, String::new());
    ids.iter().filter_map(|id| read(id)).collect()
}

pub fn is_known(url: &str) -> bool {
    list().iter().any(|h| clean(&h.url) == clean(url))
}

/// Where the files of this Hub go: its own place if we know it, the home folder for the first one,
/// a new folder for every other.
pub fn id_for(url: &str) -> String {
    let all = list();
    if let Some(known) = all.iter().find(|h| clean(&h.url) == clean(url)) {
        return known.id.clone();
    }
    if !hub_dir("").join("client.toml").exists() {
        return String::new();
    }
    let slug: String = name_of(url).chars().map(|c| if c.is_ascii_alphanumeric() || c == '.' { c } else { '-' }).collect();
    let slug = match slug.trim_matches(['.', '-']) {
        "" => "hub",
        s => s,
    };
    // http and https of the same address are two Hubs with the same name.
    let taken = |id: &String| hub_dir(id).join("client.toml").exists();
    std::iter::once(slug.to_string())
        .chain((2..).map(|n| format!("{slug}-{n}")))
        .find(|id| !taken(id))
        .unwrap_or_default()
}

fn find(which: &str) -> Result<Hub> {
    let mut all = list();
    let hit = all.iter().position(|h| clean(&h.url) == clean(which) || h.name == name_of(which));
    match hit {
        Some(i) => Ok(all.swap_remove(i)),
        None => bail!(
            "this computer is not signed in to {which}. Signed in to: {}",
            all.iter().map(|h| h.name.as_str()).collect::<Vec<_>>().join(", ")
        ),
    }
}

/// Switches this computer over. The worker stops first, so it never holds one Hub's key and another's folders.
pub fn switch_to(id: &str, force: bool) -> Result<()> {
    if id == active_hub() {
        return service::restart_if_on(force);
    }
    let on = service::is_on();
    if on {
        refuse_while_working(force)?;
        service::stop()?;
    }
    let file = skein_home_dir().join("active-hub");
    let tmp = file.with_extension("new");
    let saved = std::fs::create_dir_all(skein_home_dir())
        .and_then(|()| std::fs::write(&tmp, id))
        .and_then(|()| std::fs::rename(&tmp, &file));
    if on {
        service::start()?;
    }
    saved.context("saving which Skein is in use")
}

pub fn refuse_while_working(force: bool) -> Result<()> {
    let busy: Vec<String> = service::worker_state()
        .map(|w| w.agents)
        .unwrap_or_default()
        .into_iter()
        .filter(|a| a.working)
        .map(|a| format!("{} on {}", a.agent, a.project))
        .collect();
    if !busy.is_empty() && !force {
        bail!("AGENT_WORKING: this would stop {}. Wait until it is done, or add --force", busy.join(", "));
    }
    Ok(())
}

pub fn use_hub(which: &str, force: bool) -> Result<()> {
    let hub = find(which)?;
    switch_to(&hub.id, force)?;
    println!("This computer now uses {}.", hub.url);
    println!("Agent apps that are open stay where they were. Start them again to switch them too.");
    Ok(())
}

pub fn remove(which: &str) -> Result<()> {
    let hub = find(which)?;
    if hub.active && list().len() > 1 {
        bail!("{} is in use. Switch to another Skein first", hub.name);
    }
    if hub.active && service::is_on() {
        refuse_while_working(false)?;
        service::turn_off()?;
    }
    if hub.id.is_empty() {
        // The home folder also holds a Hub that runs on this computer, so only our own files go.
        for f in ["client.toml", "runner.toml", "runner.key", "device.nk", "metrics_cache.json"] {
            let _ = std::fs::remove_file(hub_dir("").join(f));
        }
        let _ = std::fs::remove_dir_all(hub_dir("").join("spool"));
    } else {
        std::fs::remove_dir_all(hub_dir(&hub.id))?;
    }
    println!("Signed out of {}. The key is gone from this computer.", hub.url);
    println!("To make it worthless as well, remove this computer in Skein: Settings, Computers.");
    Ok(())
}

/// Agents on this computer. One that was woken also has Skein open as an app, but is only one agent.
fn agents_here(worker: Option<&service::WorkerState>) -> Vec<Value> {
    let woken = worker.into_iter().flat_map(|w| {
        w.agents.iter().map(|a| (&a.agent, &a.project, &w.hub, if a.working { "working" } else { "waiting" }))
    });
    let open = service::open_apps();
    let mut seen = std::collections::BTreeMap::new();
    for (agent, project, hub, state) in woken.chain(open.iter().map(|a| (&a.agent, &a.project, &a.hub, "open"))) {
        seen.entry((project, agent, hub)).or_insert(state);
    }
    seen.into_iter()
        .map(|((project, agent, hub), state)| {
            // An app a person opened says through its hooks what it does. Without hooks it is just open.
            let doing = (state == "open").then(|| service::doing_of(agent, project, hub)).flatten();
            json!({"agent": agent, "project": project, "hub": hub, "state": doing.as_deref().unwrap_or(state)})
        })
        .collect()
}

/// Everything the tray icon shows. Reads files on this computer only.
pub fn overview() -> Value {
    let worker = service::worker_state();
    json!({
        "home": skein_home_dir(),
        "version": env!("CARGO_PKG_VERSION"),
        "hubs": list(),
        "installed": service::is_installed(),
        "on": service::is_on(),
        "tray_at_login": service::tray_at_login(),
        "here": agents_here(worker.as_ref()),
        "worker": worker,
    })
}

pub fn print_list() {
    let hubs = list();
    if hubs.is_empty() {
        println!("Not signed in to any Skein. In your Skein: Settings, Computers, Connect a computer.");
    }
    for h in hubs {
        let role = if h.guest { ", as a guest" } else { "" };
        println!("{} {}{role}", if h.active { "*" } else { " " }, h.url);
        for f in h.folders {
            println!("    {} -> {} ({})", f.project, f.path, if f.can_edit { "agents may change files" } else { "read only" });
        }
    }
}

/// Agents of the Hub in use that are awake or can be woken, on every computer.
pub async fn agents() -> Result<Value> {
    let client = SkeinClient::load();
    let projects: Vec<String> = if client.invite().is_some() {
        vec![client.resolve_project(None)]
    } else {
        let list = client.get_json("/api/v1/projects").await?;
        list["projects"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|p| p["slug"].as_str().map(str::to_string))
            .collect()
    };
    let here = client.computer_slug();
    // shortcut: one request per project, four at a time. Ask the Hub for one list when people have hundreds.
    let lists: Vec<Vec<Value>> = futures::stream::iter(projects)
        .map(|p| {
            let client = &client;
            async move {
                let res = client.get_json(&format!("/api/v1/projects/{p}/agents")).await.unwrap_or_default();
                res["agents"].as_array().cloned().unwrap_or_default()
            }
        })
        .buffered(4)
        .collect()
        .await;
    let agents: Vec<Value> = lists
        .into_iter()
        .flatten()
        .filter(|a| a["state"] == "awake" || a["state"] == "wakeable")
        .map(|a| {
            json!({
                "project": a["project"], "name": a["display_name"], "app": a["runtime"],
                "computer": a["computer"], "here": a["computer"] == here.as_str(), "state": a["state"],
            })
        })
        .collect();
    Ok(json!({ "hub": client.cfg.hub_url, "agents": agents }))
}

/// Hooks start anew for every event. Without this, a session begun on one Hub would send the rest of
/// what is typed to the next Hub as soon as someone switches.
pub fn hub_dir_of_session(session: Option<&str>, ended: bool) -> PathBuf {
    let active = skein_core::config::hub_home_dir();
    let Some(session) = session.filter(|_| std::env::var_os("SKEIN_HUB_DIR").is_none()) else {
        return active;
    };
    let dir = skein_home_dir().join("sessions");
    let file = dir.join(&sha256_hex(session.as_bytes())[..24]);
    if let Ok(id) = std::fs::read_to_string(&file) {
        if ended {
            let _ = std::fs::remove_file(&file);
        }
        return if id.is_empty() || skein_core::config::is_hub_name(&id) { hub_dir(&id) } else { active };
    }
    if !ended && std::fs::create_dir_all(&dir).is_ok() {
        forget_old_sessions(&dir);
        let _ = std::fs::write(&file, active_hub());
    }
    active
}

/// Apps that crash never say that a session ended.
fn forget_old_sessions(dir: &Path) {
    let month = std::time::Duration::from_secs(30 * 24 * 3600);
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let old = e.metadata().and_then(|m| m.modified()).is_ok_and(|t| t.elapsed().is_ok_and(|age| age > month));
        if old {
            let _ = std::fs::remove_file(e.path());
        }
    }
}

/// The project a folder was opened to on this Hub, for this folder or one inside it.
pub fn open_project(hub_dir: &Path, folder: &Path) -> Option<String> {
    let real = |p: &Path| p.canonicalize().unwrap_or_else(|_| p.to_path_buf());
    let folder = real(folder);
    let projects = load_runner_config(&hub_dir.join("runner.toml")).ok()?.projects;
    projects
        .into_iter()
        .filter(|(_, p)| folder.starts_with(real(&skein_core::config::expand_tilde(&p.path))))
        .max_by_key(|(_, p)| p.path.len())
        .map(|(slug, _)| slug)
}
