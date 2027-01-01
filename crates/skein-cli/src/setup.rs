//! Guided setup (`skein setup [address]`) and non-interactive project discovery/allowlist commands
//! (`skein runner find`, `skein runner add`) shared by the terminal and the tray window.
//!
//! Privacy and safety rules:
//! - Folders are chosen strictly on this computer, never from the Hub.
//! - The Hub learns only the names of ticked projects (when creating missing ones) and whether
//!   agents may edit them. It never receives local paths, the search root, or unticked folders.
//! - New project folders are only opened by themselves under a folder that was chosen for it, and
//!   only to a Hub of one's own.
//! - Every newly opened folder defaults to reading only (`can_edit = false`).
//! - Running setup again is always safe: it shows what is open already and removes nothing unasked.
//! - Woken agents and guests cannot run setup, find, or add.

use anyhow::{bail, Context, Result};
use crossterm::event::{self, Event, KeyCode, KeyEventKind};
use crossterm::terminal;
use serde::Serialize;
use serde_json::json;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::{self, IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use skein_core::config::{active_hub, expand_tilde, hub_home_dir};

use crate::browser_login;
use crate::client::{sanitize_slug, SkeinClient};
use crate::discover::{self, clean_path, is_forbidden_project_root, path_key, DiscoveredProject};
use crate::hubs;
use crate::install::{self, InstallOptions};
use crate::runner::{self, AllowedProjectConfig, RunnerConfig};
use crate::service;

#[derive(Debug, Default, Clone)]
pub struct SetupOptions {
    pub address: Option<String>,
    pub code: Option<String>,
    pub folder: Option<PathBuf>,
    pub projects: Vec<String>,
    pub all: bool,
    pub create_missing: bool,
    pub no_worker: bool,
    pub no_install: bool,
    pub yes: bool,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct FoundProjectView {
    pub name: String,
    pub slug: String,
    pub path: String,
    pub marker: String,
    pub already_open: bool,
    pub open_slug: Option<String>,
    pub hub_match: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct FindProjectsReport {
    pub root: String,
    pub hub_url: String,
    pub is_member: bool,
    /// New project folders in `root` are opened by themselves.
    pub auto_add: bool,
    pub hub_projects: Vec<String>,
    pub projects: Vec<FoundProjectView>,
}

/// A file that cannot be read stops everything. Taken for empty, saving it again would lose the key and every folder.
fn open_projects(path: &Path) -> Result<BTreeMap<String, AllowedProjectConfig>> {
    Ok(if path.exists() { runner::load_runner_config(path)?.projects } else { BTreeMap::new() })
}

/// Refuses guests from modifying local folder allowlists or running setup on a guest invite.
fn refuse_for_guests(client: &SkeinClient) -> Result<()> {
    if client.invite().is_some() {
        bail!("guests cannot open folders on this computer. Sign in with your own account or pass the address of a Skein.");
    }
    Ok(())
}

/// Fetches project slugs from the active Hub (read-only). Never sends any local paths or folder names.
async fn fetch_hub_project_slugs(client: &SkeinClient) -> Vec<String> {
    hub_project_slugs(client).await.unwrap_or_default()
}

async fn hub_project_slugs(client: &SkeinClient) -> Result<Vec<String>> {
    if client.cfg.api_key.is_none() {
        bail!("this computer is not signed in to a Skein");
    }
    let fast_http = reqwest::Client::builder()
        .user_agent(crate::client::USER_AGENT)
        .timeout(Duration::from_secs(3))
        .build()
        .unwrap_or_default();
    let fast = SkeinClient {
        cfg: client.cfg.clone(),
        http: fast_http,
    };
    let res = fast.get_json("/api/v1/projects").await?;
    let list = res["projects"].as_array().context("Skein did not say which projects it has")?;
    Ok(list.iter().filter_map(|p| p["slug"].as_str().map(str::to_string)).collect())
}

/// `skein runner init` in a folder of a new project is enough: the Hub gets it too.
pub async fn make_sure_hub_has(client: &SkeinClient, slug: &str) {
    let hub = &client.cfg.hub_url;
    // Without a sign-in or a Hub that answers there is nobody to ask. The folder is open here all the same.
    let Ok(slugs) = hub_project_slugs(client).await else { return };
    if slugs.iter().any(|s| s == slug) {
        return;
    }
    if client.cfg.is_member || client.invite().is_some() {
        eprintln!(
            "`{slug}` is not on {hub}, and only its owner can add projects. It has: {}. To use one of them: `skein runner init --project <name>`",
            slugs.join(", ")
        );
        return;
    }
    for (slug, res) in create_missing_projects_on_hub(client, &[(slug.to_string(), String::new())]).await {
        match res {
            Ok(()) => println!("Created the project `{slug}` on {hub}."),
            Err(e) => eprintln!("Could not create `{slug}` on {hub}: {e:#}. Create it there, the folder is open already."),
        }
    }
}

fn load_or_new(config_path: &Path, client: &SkeinClient) -> Result<RunnerConfig> {
    if config_path.exists() {
        return runner::load_runner_config(config_path);
    }
    Ok(RunnerConfig { hub_url: client.cfg.hub_url.clone(), nats_url: client.cfg.nats_url.clone(), ..RunnerConfig::default() })
}

/// `skein runner auto-add [folder] [--off]`
pub fn run_runner_auto_add(folder: Option<PathBuf>, off: bool) -> Result<()> {
    runner::refuse_for_woken_agents()?;
    let client = SkeinClient::load();
    refuse_for_guests(&client)?;
    let config_path = runner::default_runner_config_path();
    let mut cfg = load_or_new(&config_path, &client)?;
    let Some(folder) = folder else {
        if cfg.auto_add.is_empty() {
            println!("New project folders are not opened by themselves. Switch it on with: skein runner auto-add <folder>");
        }
        for root in cfg.auto_add.keys() {
            println!("New project folders in {root} are opened by themselves, read only.");
        }
        return Ok(());
    };
    let folder = expand_tilde(&folder.to_string_lossy());
    let root = clean_path(&folder.canonicalize().unwrap_or(folder)).display().to_string();
    if off {
        cfg.auto_add.retain(|r, _| path_key(Path::new(r)) != path_key(Path::new(&root)));
        runner::save_runner_config(&config_path, &cfg)?;
        println!("New project folders in {root} are no longer opened by themselves. What is open stays open.");
        return Ok(());
    }
    if !Path::new(&root).is_dir() {
        bail!("folder does not exist: {root}");
    }
    if client.cfg.is_member {
        bail!("this Skein belongs to somebody else, so every folder is opened to it by hand: skein runner add");
    }
    // Only what comes later. What is there already and not open was left out on purpose.
    let seen = discover::find_projects(Path::new(&root)).into_iter().map(|p| p.path).collect();
    cfg.auto_add.insert(root.clone(), seen);
    runner::save_runner_config(&config_path, &cfg)?;
    println!("New project folders in {root} are opened by themselves from now on. Agents can read them, not change files.");
    println!("{}", skein_core::mem_save::SWITCH_HELP);
    Ok(())
}

fn is_auto_added(config_path: &Path, root: &Path) -> Result<bool> {
    let cfg = if config_path.exists() { runner::load_runner_config(config_path)? } else { return Ok(false) };
    Ok(cfg.auto_add.keys().any(|r| path_key(Path::new(r)) == path_key(root)))
}

/// Opens the project folders that are new, and gives them to the Hub when it does not have them. Only for a Hub of
/// one's own: nobody else gets to know a folder that nobody picked.
pub async fn open_new_folders(client: &SkeinClient, config_path: &Path) -> Result<Vec<String>> {
    let cfg = runner::load_runner_config(config_path)?;
    let mut opened = vec![];
    if client.cfg.is_member || client.invite().is_some() {
        return Ok(opened);
    }
    for (root, seen) in &cfg.auto_add {
        let seen: HashSet<String> = seen.iter().map(|p| path_key(Path::new(p))).collect();
        let dir = PathBuf::from(root);
        let mut new = tokio::task::spawn_blocking(move || discover::find_projects(&dir)).await?;
        new.retain(|p| !seen.contains(&path_key(Path::new(&p.path))));
        if new.is_empty() {
            continue;
        }
        let slugs = hub_project_slugs(client).await?;
        let open = open_projects(config_path)?;
        for p in match_discovered_projects(&new, &open, &slugs) {
            if !p.already_open {
                if !slugs.contains(&p.slug) {
                    for (slug, res) in create_missing_projects_on_hub(client, &[(p.slug.clone(), p.name.clone())]).await {
                        res.with_context(|| format!("Skein did not take the project `{slug}`"))?;
                    }
                }
                let entry = [(p.slug.clone(), PathBuf::from(&p.path))];
                apply_allowed_projects(config_path, client, &entry, dirs::home_dir().as_deref())?;
                opened.push(p.slug);
            }
            let mut cfg = runner::load_runner_config(config_path)?;
            if let Some(seen) = cfg.auto_add.get_mut(root) {
                seen.push(p.path);
                runner::save_runner_config(config_path, &cfg)?;
            }
        }
    }
    Ok(opened)
}

/// Matches discovered folders against already-open folders in `runner.toml` and existing Hub projects
/// (by slug/name only). Disambiguates duplicate slugs across discovered folders using parent names.
pub fn match_discovered_projects(
    discovered: &[DiscoveredProject],
    existing_open: &BTreeMap<String, AllowedProjectConfig>,
    hub_slugs: &[String],
) -> Vec<FoundProjectView> {
    let mut open_by_path: HashMap<String, String> = HashMap::new();
    for (slug, entry) in existing_open {
        open_by_path.insert(path_key(&expand_tilde(&entry.path)), slug.clone());
    }

    let hub_by_norm: HashMap<String, String> = hub_slugs
        .iter()
        .filter(|s| s.as_str() != "default")
        .map(|s| (sanitize_slug(s), s.clone()))
        .collect();

    // Count duplicate default slugs among not-yet-open projects so we can disambiguate cleanly.
    let mut slug_counts: HashMap<String, usize> = HashMap::new();
    for p in discovered {
        if !open_by_path.contains_key(&path_key(Path::new(&p.path))) {
            *slug_counts.entry(p.slug.clone()).or_insert(0) += 1;
        }
    }

    let mut used_slugs: HashSet<String> = existing_open.keys().cloned().collect();
    let mut out = Vec::with_capacity(discovered.len());

    for p in discovered {
        let pkey = path_key(Path::new(&p.path));
        if let Some(existing_slug) = open_by_path.get(&pkey) {
            let hub_match = hub_by_norm.get(&sanitize_slug(existing_slug)).cloned();
            out.push(FoundProjectView {
                name: p.name.clone(),
                slug: existing_slug.clone(),
                path: p.path.clone(),
                marker: p.marker.clone(),
                already_open: true,
                open_slug: Some(existing_slug.clone()),
                hub_match,
            });
            continue;
        }

        let hub_match = hub_by_norm.get(&p.slug).cloned();
        let mut slug = hub_match.clone().unwrap_or_else(|| p.slug.clone());

        if slug_counts.get(&p.slug).copied().unwrap_or(0) > 1 || used_slugs.contains(&slug) {
            if let Some(parent_name) = Path::new(&p.path)
                .parent()
                .and_then(|par| par.file_name())
                .map(|n| sanitize_slug(&n.to_string_lossy()))
                .filter(|s| !s.is_empty() && s != "default")
            {
                let combined = sanitize_slug(&format!("{parent_name}-{}", p.slug));
                if !used_slugs.contains(&combined) {
                    slug = combined;
                }
            }
            if used_slugs.contains(&slug) {
                let base = slug.clone();
                let mut n = 2usize;
                while used_slugs.contains(&format!("{base}-{n}")) {
                    n += 1;
                }
                slug = format!("{base}-{n}");
            }
        }
        used_slugs.insert(slug.clone());

        out.push(FoundProjectView {
            name: p.name.clone(),
            slug,
            path: p.path.clone(),
            marker: p.marker.clone(),
            already_open: false,
            open_slug: None,
            hub_match,
        });
    }
    out
}

/// Inserts ticked `(slug, path)` entries into `runner.toml` with `can_edit = false` (reading only)
/// unless the exact same `(slug, path)` already had `can_edit = true`. Never removes existing entries.
pub fn apply_allowed_projects(
    config_path: &Path,
    client: &SkeinClient,
    entries: &[(String, PathBuf)],
    home: Option<&Path>,
) -> Result<Vec<(String, PathBuf)>> {
    for (slug, dir) in entries {
        if slug.trim().is_empty() {
            bail!("project name cannot be empty");
        }
        if !dir.is_dir() {
            bail!("folder does not exist: {}", dir.display());
        }
        if is_forbidden_project_root(dir, home) {
            bail!(
                "cannot open {} as a project (choose a project folder inside it instead)",
                dir.display()
            );
        }
    }

    let mut cfg = load_or_new(config_path, client)?;
    let detected_agents = runner::detect_installed_agents();
    let mut added = Vec::new();
    for (slug, dir) in entries {
        let clean = clean_path(&dir.canonicalize().unwrap_or_else(|_| dir.clone()));
        let dir_s = clean.display().to_string();
        let existing_same = cfg
            .projects
            .get(slug)
            .is_some_and(|p| path_key(Path::new(&p.path)) == path_key(&clean));
        let can_edit = cfg
            .projects
            .get(slug)
            .is_some_and(|p| p.can_edit && path_key(Path::new(&p.path)) == path_key(&clean));
        let allowed_agents = cfg
            .projects
            .get(slug)
            .filter(|_| existing_same)
            .map(|p| p.allowed_agents.clone())
            .filter(|a| !a.is_empty())
            .unwrap_or_else(|| detected_agents.clone());

        cfg.projects.insert(
            slug.clone(),
            AllowedProjectConfig {
                path: dir_s,
                allowed_agents,
                can_edit,
            },
        );
        added.push((slug.clone(), clean));
    }

    runner::save_runner_config(config_path, &cfg)?;
    Ok(added)
}

/// Creates missing ticked projects on the Hub (`POST /api/v1/projects`).
/// Sends ONLY `slug` and display `name` — NEVER any local folder path.
async fn create_missing_projects_on_hub(
    client: &SkeinClient,
    items: &[(String, String)], // (slug, display_name)
) -> Vec<(String, Result<()>)> {
    let mut results = Vec::with_capacity(items.len());
    for (slug, display_name) in items {
        let name = if display_name.trim().is_empty() {
            slug.clone()
        } else {
            display_name.clone()
        };
        let res = client
            .post_json(
                "/api/v1/projects",
                &json!({ "slug": slug, "name": name }),
            )
            .await
            .map(|_| ());
        results.push((slug.clone(), res));
    }
    results
}

/// `skein runner find [folder] [--json]` — non-interactive discovery + Hub/allowlist matching.
pub async fn run_runner_find(folder: Option<PathBuf>, json_out: bool) -> Result<()> {
    runner::refuse_for_woken_agents()?;
    let client = SkeinClient::load();
    refuse_for_guests(&client)?;

    let raw_dir = folder
        .map(|p| expand_tilde(&p.to_string_lossy()))
        .or_else(|| std::env::current_dir().ok())
        .unwrap_or_else(|| PathBuf::from("."));
    if !raw_dir.is_dir() {
        bail!("folder does not exist: {}", raw_dir.display());
    }
    let root = clean_path(&raw_dir.canonicalize().unwrap_or(raw_dir));

    let discovered = discover::find_projects(&root);
    let rcfg_path = runner::default_runner_config_path();
    let existing_open = open_projects(&rcfg_path)?;
    let hub_projects = fetch_hub_project_slugs(&client).await;
    let projects = match_discovered_projects(&discovered, &existing_open, &hub_projects);

    if json_out {
        let report = FindProjectsReport {
            root: root.display().to_string(),
            hub_url: client.cfg.hub_url.clone(),
            is_member: client.cfg.is_member,
            auto_add: is_auto_added(&rcfg_path, &root)?,
            hub_projects,
            projects,
        };
        println!("{}", serde_json::to_string(&report)?);
        return Ok(());
    }

    if projects.is_empty() {
        println!("No projects found under {} (searched 3 levels deep).", root.display());
        return Ok(());
    }
    println!("Found {} project(s) under {}:", projects.len(), root.display());
    for p in &projects {
        let status = if p.already_open {
            format!("already open as `{}`", p.open_slug.as_deref().unwrap_or(&p.slug))
        } else if let Some(ref m) = p.hub_match {
            format!("matches the project `{m}`")
        } else {
            "not on your Skein yet".to_string()
        };
        println!("  - {} ({}) -> {} [{}]", p.slug, p.marker, p.path, status);
    }
    Ok(())
}

/// Removes a single pair of matching surrounding quotes (e.g. from Windows Explorer "Copy as path"
/// or drag-and-drop into a terminal).
fn strip_matching_quotes(raw: &str) -> &str {
    let trimmed = raw.trim();
    if trimmed.len() >= 2 {
        let bytes = trimmed.as_bytes();
        if (bytes[0] == b'"' && bytes[bytes.len() - 1] == b'"')
            || (bytes[0] == b'\'' && bytes[bytes.len() - 1] == b'\'')
        {
            return trimmed[1..trimmed.len() - 1].trim();
        }
    }
    trimmed
}

/// Parses a `slug=path` entry passed to `skein runner add --entry ...`.
pub fn parse_add_entry(raw: &str) -> Result<(String, PathBuf)> {
    let Some((left, right)) = raw.split_once('=') else {
        bail!("expected `project=path`, got `{raw}`");
    };
    let slug = sanitize_slug(left.trim());
    let path_str = strip_matching_quotes(right);
    if slug.is_empty() || path_str.is_empty() {
        bail!("expected `project=path`, got `{raw}`");
    }
    Ok((slug, expand_tilde(path_str)))
}

/// `skein runner add` — allows one or more local folders (reading only) without interactive prompts.
/// Used by both scripts/tests and `skein-tray`'s "Add projects" dialog.
pub async fn run_runner_add(
    raw_entries: Vec<String>,
    project: Option<String>,
    path: Option<PathBuf>,
    create_missing: bool,
    start_worker: bool,
) -> Result<()> {
    runner::refuse_for_woken_agents()?;
    let client = SkeinClient::load();
    refuse_for_guests(&client)?;

    let mut pairs: Vec<(String, PathBuf)> = Vec::new();
    for raw in &raw_entries {
        pairs.push(parse_add_entry(raw)?);
    }
    if let Some(p) = path {
        let dir = expand_tilde(&p.to_string_lossy());
        let slug = project.unwrap_or_else(|| {
            dir.file_name()
                .map(|n| sanitize_slug(&n.to_string_lossy()))
                .unwrap_or_else(|| "project".to_string())
        });
        pairs.push((sanitize_slug(&slug), dir));
    }
    if pairs.is_empty() {
        bail!("pass at least one `--entry project=path` or `--path <folder>`");
    }

    let home = dirs::home_dir();
    if create_missing && !client.cfg.is_member && client.cfg.api_key.is_some() {
        let existing_hub: HashSet<String> = fetch_hub_project_slugs(&client)
            .await
            .into_iter()
            .map(|s| sanitize_slug(&s))
            .collect();
        let to_create: Vec<(String, String)> = pairs
            .iter()
            .filter(|(slug, _)| !existing_hub.contains(&sanitize_slug(slug)))
            .map(|(slug, dir)| {
                let display = dir
                    .file_name()
                    .map(|n| n.to_string_lossy().to_string())
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| slug.clone());
                (slug.clone(), display)
            })
            .collect();
        for (slug, res) in create_missing_projects_on_hub(&client, &to_create).await {
            if let Err(e) = res {
                eprintln!("Note: could not create `{slug}` on your Skein ({e:#}); the folder is still allowed here.");
            }
        }
    }

    let rcfg_path = runner::default_runner_config_path();
    let added = apply_allowed_projects(&rcfg_path, &client, &pairs, home.as_deref())?;
    for (slug, dir) in &added {
        println!("Opened `{slug}` -> {} (read only)", dir.display());
    }

    if start_worker {
        service::turn_on()?;
    }
    Ok(())
}

async fn sign_in(hub: Option<&str>) -> Result<()> {
    let (hub, code) = browser_login::sign_in(hub).await?;
    connect(&hub, &code).await
}

async fn connect(hub: &str, code: &str) -> Result<()> {
    crate::run_computer_login(hub, code, None, None, false).await.map(|_| ())
}

/// A computer that was removed on the Hub still has its files here.
async fn still_accepted(hub: &str) -> Result<bool> {
    let client = SkeinClient::load();
    if client.invite().is_some() {
        return Ok(true); // refused with its own words later
    }
    match client.get_json("/api/v1/projects").await {
        Ok(_) => Ok(true),
        Err(e) if e.to_string().starts_with("HTTP 401") => Ok(false),
        Err(e) => Err(e.context(format!("{hub} does not answer as it should. Try again in a minute"))),
    }
}

/// Signs in, unless this computer is connected already.
async fn ensure_signed_in(opts: &SetupOptions) -> Result<()> {
    let typed = opts.address.as_deref().map(str::trim).filter(|a| !a.is_empty()).map(browser_login::with_scheme);
    if let Some(code) = &opts.code {
        let hub = typed.context(
            "pass the address of your Skein together with `--code`, for example: skein setup <address> --code <CODE>",
        )?;
        return connect(&hub, code).await;
    }
    let hub = match typed {
        Some(hub) if !hubs::is_known(&hub) => return sign_in(Some(&hub)).await,
        Some(hub) => {
            if hubs::id_for(&hub) != active_hub() {
                hubs::use_hub(&hub, false)?;
            }
            Some(hub)
        }
        None => hubs::list().into_iter().find(|h| h.active && !h.guest).map(|h| h.url),
    };
    if let Some(hub) = hub {
        if still_accepted(&hub).await? {
            println!("Already connected to {hub}.");
            return Ok(());
        }
        println!("{hub} no longer accepts this computer. Connecting it again.");
        return sign_in(Some(&hub)).await;
    }
    if !io::stdin().is_terminal() {
        return sign_in(None).await;
    }
    println!("This computer is not connected to a Skein yet.");
    println!("  1) A Skein of your account (opens browser)");
    println!("  2) A Skein of your own (enter its address)");
    loop {
        match prompt_line("Choose 1 or 2 [1]: ")?.as_str() {
            "" | "1" => return sign_in(None).await,
            "2" => {
                let addr = prompt_line("Address of your Skein (for example http://localhost:8787): ")?;
                if addr.is_empty() {
                    bail!("cancelled: no address entered");
                }
                return sign_in(Some(&addr)).await;
            }
            _ => println!("Please enter 1 or 2."),
        }
    }
}

fn prompt_line(prompt: &str) -> Result<String> {
    print!("{prompt}");
    io::stdout().flush()?;
    let mut buf = String::new();
    io::stdin().read_line(&mut buf)?;
    Ok(buf.trim().to_string())
}

/// Enter means yes. Nobody there to ask means no.
fn prompt_yes_no(prompt: &str) -> Result<bool> {
    if !io::stdin().is_terminal() {
        return Ok(false);
    }
    let ans = prompt_line(&format!("{prompt} [Y/n]: "))?.to_ascii_lowercase();
    Ok(ans.is_empty() || ans.starts_with('y'))
}

/// Interactive folder picker: suggests common project roots that exist on this computer,
/// plus the current working directory, and lets the user pick one or type any folder path.
fn choose_search_folder(home: Option<&Path>) -> Result<Option<PathBuf>> {
    let mut suggestions = discover::suggest_project_roots(home);
    if let Ok(cwd) = std::env::current_dir() {
        let cwd_clean = clean_path(&cwd);
        if !suggestions.iter().any(|p| path_key(p) == path_key(&cwd_clean)) {
            suggestions.push(cwd_clean);
        }
    }

    println!("\nWhere do your project folders live?");
    for (idx, dir) in suggestions.iter().enumerate() {
        println!("  {}) {}", idx + 1, dir.display());
    }
    println!("  0) Skip adding folders for now");

    loop {
        let raw = prompt_line("Choose a number or type a folder path [1]: ")?;
        if raw.is_empty() {
            return Ok(suggestions.first().cloned());
        }
        if raw == "0" || raw.eq_ignore_ascii_case("skip") || raw.eq_ignore_ascii_case("none") {
            return Ok(None);
        }
        if let Ok(n) = raw.parse::<usize>() {
            if n >= 1 && n <= suggestions.len() {
                return Ok(Some(suggestions[n - 1].clone()));
            }
            println!("Please choose a number between 0 and {}, or type a folder path.", suggestions.len());
            continue;
        }
        let expanded = expand_tilde(strip_matching_quotes(&raw));
        if expanded.is_dir() {
            return Ok(Some(clean_path(&expanded)));
        }
        println!("Folder not found: {}. Try again or enter 0 to skip.", expanded.display());
    }
}

/// Parses a plain text selection like `1,3-4`, `all`, `none`, or empty into 0-based indices.
pub fn parse_selection_input(input: &str, selectable_count: usize) -> Result<Vec<usize>> {
    let trimmed = input.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("none") || trimmed == "0" {
        return Ok(Vec::new());
    }
    if trimmed.eq_ignore_ascii_case("all") || trimmed == "*" {
        return Ok((0..selectable_count).collect());
    }
    let mut chosen = Vec::new();
    let mut seen = HashSet::new();
    for part in trimmed.split([',', ' ']).filter(|s| !s.is_empty()) {
        if let Some((a, b)) = part.split_once('-') {
            let start: usize = a.trim().parse().context("invalid range start")?;
            let end: usize = b.trim().parse().context("invalid range end")?;
            if start == 0 || end == 0 || start > end || end > selectable_count {
                bail!("range `{part}` is outside 1..={selectable_count}");
            }
            for n in start..=end {
                if seen.insert(n - 1) {
                    chosen.push(n - 1);
                }
            }
        } else {
            let n: usize = part.parse().with_context(|| format!("invalid number `{part}`"))?;
            if n == 0 || n > selectable_count {
                bail!("number `{n}` is outside 1..={selectable_count}");
            }
            if seen.insert(n - 1) {
                chosen.push(n - 1);
            }
        }
    }
    Ok(chosen)
}

/// Interactive checkbox picker (`↑`/`↓`, `Space` to tick, `a` toggle all, `Enter` confirm, `Esc` cancel).
/// Automatically falls back to numbered text selection when stdout/stdin is not a TTY or raw mode fails.
fn pick_projects_interactive(items: &[FoundProjectView]) -> Result<Vec<usize>> {
    let selectable: Vec<usize> = items
        .iter()
        .enumerate()
        .filter(|(_, p)| !p.already_open)
        .map(|(i, _)| i)
        .collect();

    if selectable.is_empty() {
        println!("Every project found here is already open to this Skein.");
        return Ok(Vec::new());
    }

    if io::stdin().is_terminal() && io::stdout().is_terminal() {
        if let Ok(picked) = run_crossterm_checklist(items, &selectable) {
            return Ok(picked);
        }
    }

    // Fallback: numbered text prompt (works over dumb SSH, redirected stdin, and tests).
    println!("\nProjects found (all open as read only by default):");
    for (idx, &item_i) in selectable.iter().enumerate() {
        let p = &items[item_i];
        let tag = match &p.hub_match {
            Some(m) => format!("matches the project `{m}`"),
            None => "new on your Skein".to_string(),
        };
        let row = format!("  {}) {} ({}) — {} [{}]", idx + 1, p.slug, p.marker, p.path, tag);
        println!("{}", row.replace(char::is_control, ""));
    }
    let already = items.len() - selectable.len();
    if already > 0 {
        println!("  ({already} already open — kept as-is)");
    }
    loop {
        let raw = prompt_line("Pick numbers (e.g. 1,3), 'all', or Enter to skip: ")?;
        match parse_selection_input(&raw, selectable.len()) {
            Ok(rel) => return Ok(rel.into_iter().map(|r| selectable[r]).collect()),
            Err(e) => println!("{e}. Try again."),
        }
    }
}

fn run_crossterm_checklist(items: &[FoundProjectView], selectable: &[usize]) -> Result<Vec<usize>> {
    let (cols, rows) = terminal::size()?;
    if selectable.len() + 4 > rows as usize {
        bail!("more projects than lines on the screen");
    }
    // A row that wraps would be counted wrong when the list is drawn again.
    // shortcut: counts letters, not columns, so a long Chinese or Japanese path can still wrap.
    let fit = |row: String| -> String { row.chars().filter(|c| !c.is_control()).take(cols as usize - 1).collect() };
    let mut checked = vec![false; selectable.len()];
    let mut cursor = 0usize;

    terminal::enable_raw_mode()?;
    let res = (|| -> Result<Vec<usize>> {
        let mut stdout = io::stdout();
        let mut drawn_lines = 0usize;

        loop {
            if drawn_lines > 0 {
                write!(stdout, "\x1b[{drawn_lines}A\r\x1b[J")?;
            }
            let mut lines = 0usize;
            for row in ["Tick the projects this Skein may use", "Up/Down move, Space tick, a all, Enter confirm, Esc skip:"] {
                write!(stdout, "{}\r\n", fit(row.into()))?;
                lines += 1;
            }

            for (pos, &item_i) in selectable.iter().enumerate() {
                let p = &items[item_i];
                let arrow = if pos == cursor { ">" } else { " " };
                let box_ch = if checked[pos] { "x" } else { " " };
                let tag = match &p.hub_match {
                    Some(m) => format!("on your Skein: {m}"),
                    None => "new on your Skein".to_string(),
                };
                let row = format!(" {arrow} [{box_ch}] {} ({}, {tag}) — {}", p.slug, p.marker, p.path);
                write!(stdout, "{}\r\n", fit(row))?;
                lines += 1;
            }
            let already = items.len() - selectable.len();
            if already > 0 {
                write!(stdout, "{}\r\n", fit(format!("     ({already} already open — kept unchanged)")))?;
                lines += 1;
            }
            stdout.flush()?;
            drawn_lines = lines;

            if let Event::Key(key) = event::read()? {
                if key.kind != KeyEventKind::Press {
                    continue;
                }
                match key.code {
                    KeyCode::Up | KeyCode::Char('k') => {
                        cursor = cursor.saturating_sub(1);
                    }
                    KeyCode::Down | KeyCode::Char('j') => {
                        if cursor + 1 < selectable.len() {
                            cursor += 1;
                        }
                    }
                    KeyCode::Char(' ') => {
                        checked[cursor] = !checked[cursor];
                    }
                    KeyCode::Char('a') | KeyCode::Char('A') => {
                        let any_unchecked = checked.iter().any(|c| !*c);
                        checked.fill(any_unchecked);
                    }
                    KeyCode::Enter => {
                        let picked: Vec<usize> = selectable
                            .iter()
                            .enumerate()
                            .filter(|(pos, _)| checked[*pos])
                            .map(|(_, &item_i)| item_i)
                            .collect();
                        return Ok(picked);
                    }
                    KeyCode::Esc | KeyCode::Char('q') => {
                        return Ok(Vec::new());
                    }
                    KeyCode::Char('c')
                        if key
                            .modifiers
                            .contains(crossterm::event::KeyModifiers::CONTROL) =>
                    {
                        // Raw mode takes the signal away, and here it means stop, not skip.
                        terminal::disable_raw_mode()?;
                        println!("\nStopped. Run `skein setup` again whenever you like.");
                        std::process::exit(130);
                    }
                    _ => {}
                }
            }
        }
    })();
    let _ = terminal::disable_raw_mode();
    println!();
    res
}

/// Guided setup (`skein setup [address]`):
/// 1. Sign in (or keep current Hub if already signed in)
/// 2. Pick a folder and find projects (name-only, 3 levels deep, no symlinks)
/// 3. Tick projects, match with Hub by name, offer to create missing ones
/// 4. Open ticked folders (reading only, never removing existing ones)
/// 5. Turn the background worker on
/// 6. Run `skein install` (asks before connecting AI tools)
pub async fn run_setup(opts: SetupOptions) -> Result<()> {
    runner::refuse_for_woken_agents()?;

    // Step 1: Ensure signed in to a Hub
    ensure_signed_in(&opts).await?;

    let client = SkeinClient::load();
    refuse_for_guests(&client)?;

    // Show what is already open so re-running setup is always clear and safe.
    let rcfg_path = hub_home_dir().join("runner.toml");
    let existing_open = open_projects(&rcfg_path)?;
    if !existing_open.is_empty() {
        println!("\nAlready open to {}:", client.cfg.hub_url);
        for (slug, entry) in &existing_open {
            println!(
                "  - {} -> {} ({})",
                slug,
                entry.path,
                if entry.can_edit {
                    "agents may change files"
                } else {
                    "read only"
                }
            );
        }
    }

    // Step 2 & 3: Choose folder -> find projects -> tick -> match/create -> allow
    let home = dirs::home_dir();
    let search_folder = if let Some(ref f) = opts.folder {
        let exp = expand_tilde(&f.to_string_lossy());
        if !exp.is_dir() {
            bail!("folder does not exist: {}", exp.display());
        }
        Some(clean_path(&exp))
    } else if io::stdin().is_terminal() {
        choose_search_folder(home.as_deref())?
    } else {
        None
    };

    if let Some(root) = &search_folder {
        let discovered = discover::find_projects(root);
        let hub_slugs = fetch_hub_project_slugs(&client).await;
        let views = match_discovered_projects(&discovered, &existing_open, &hub_slugs);

        if views.is_empty() {
            println!(
                "No project folders were found under {} (looked 3 levels deep for .git, package.json, Cargo.toml, pyproject.toml, go.mod, *.sln, etc.).",
                root.display()
            );
        } else {
            let picked_indices: Vec<usize> = if opts.all {
                views
                    .iter()
                    .enumerate()
                    .filter(|(_, p)| !p.already_open)
                    .map(|(i, _)| i)
                    .collect()
            } else if !opts.projects.is_empty() {
                let wanted: HashSet<String> = opts.projects.iter().map(|s| sanitize_slug(s)).collect();
                views
                    .iter()
                    .enumerate()
                    .filter(|(_, p)| {
                        !p.already_open
                            && (wanted.contains(&sanitize_slug(&p.slug))
                                || wanted.contains(&sanitize_slug(&p.name)))
                    })
                    .map(|(i, _)| i)
                    .collect()
            } else {
                pick_projects_interactive(&views)?
            };

            let picked: Vec<&FoundProjectView> = picked_indices.iter().map(|&i| &views[i]).collect();
            if !picked.is_empty() {
                // Offer to create any ticked projects that do not exist on the Hub yet,
                // BEFORE opening the folders locally.
                let existing_hub_norm: HashSet<String> =
                    hub_slugs.iter().map(|s| sanitize_slug(s)).collect();
                let missing: Vec<(String, String)> = picked
                    .iter()
                    .filter(|p| {
                        p.hub_match.is_none()
                            && !existing_hub_norm.contains(&sanitize_slug(&p.slug))
                    })
                    .map(|p| (p.slug.clone(), p.name.clone()))
                    .collect();

                if !missing.is_empty() {
                    if client.cfg.is_member {
                        let names: Vec<&str> = missing.iter().map(|(s, _)| s.as_str()).collect();
                        println!(
                            "Note: this Skein belongs to someone else, so projects cannot be created from here ({}). Ask its owner to add them.",
                            names.join(", ")
                        );
                    } else if client.cfg.api_key.is_some() {
                        let names: Vec<&str> = missing.iter().map(|(s, _)| s.as_str()).collect();
                        let should_create = opts.create_missing
                            || opts.yes
                            || prompt_yes_no(
                                &format!(
                                    "Create {} missing project(s) on your Skein ({})?",
                                    missing.len(),
                                    names.join(", ")
                                ),
                            )?;
                        if should_create {
                            for (slug, res) in create_missing_projects_on_hub(&client, &missing).await {
                                match res {
                                    Ok(()) => println!("  Created project `{slug}` on your Skein."),
                                    Err(e) => eprintln!("  Could not create `{slug}` on your Skein: {e:#}"),
                                }
                            }
                        }
                    }
                }

                let pairs: Vec<(String, PathBuf)> = picked
                    .iter()
                    .map(|p| (p.slug.clone(), PathBuf::from(&p.path)))
                    .collect();
                let added = apply_allowed_projects(&rcfg_path, &client, &pairs, home.as_deref())?;
                for (slug, dir) in &added {
                    println!("  Opened `{slug}` -> {} (read only)", dir.display());
                }
                println!(
                    "Woken agents can read these folders, not change files. Allow edits later with: `skein runner allow-edits <project>`"
                );
            }
        }
    }

    if let Some(root) = search_folder.filter(|_| !client.cfg.is_member) {
        let question = format!(
            "\nOpen new project folders in {} by themselves from now on? Agents can read them, not change files.",
            root.display()
        );
        if !is_auto_added(&rcfg_path, &root)? && (opts.yes || prompt_yes_no(&question)?) {
            run_runner_auto_add(Some(root), false)?;
        }
    }

    // Step 4: Background worker on
    if !opts.no_worker {
        println!();
        if service::is_on() {
            println!("Skein Connect is already on.");
        } else {
            match service::turn_on() {
                Ok(()) => println!("Skein Connect is on (and starts at every login)."),
                Err(e) => eprintln!("Could not start Skein Connect by itself: {e:#}\nRun `skein runner on` or `skein runner start` manually."),
            }
        }
    }

    // Step 5: Connect installed AI tools (still asks before changing anything!)
    if !opts.no_install {
        println!();
        install::run_install(InstallOptions {
            yes: opts.yes,
            ..InstallOptions::default()
        })?;

        println!();
        match crate::check::run_check_current().await {
            Ok(report) => crate::check::print_report(&report),
            Err(e) => eprintln!("Could not check connected AI tools: {e:#}"),
        }
    }

    let final_count = runner::load_runner_config(&rcfg_path)
        .map(|c| c.projects.len())
        .unwrap_or(0);
    println!(
        "\nSetup finished for {} ({} project{} open, reading only by default).",
        client.cfg.hub_url,
        final_count,
        if final_count == 1 { "" } else { "s" }
    );
    println!("{}", skein_core::mem_save::SWITCH_HELP);
    println!("Then send a message there to try it: {}", client.cfg.hub_url);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use skein_core::config::ClientConfig;
    use skein_core::test_dir::TestDir;

    #[test]
    fn match_discovered_marks_already_open_matches_hub_and_disambiguates_dupes() {
        let tmp = TestDir::new("setup_match");
        let p_open = tmp.join("work/garden");
        let p_api_1 = tmp.join("work/api");
        let p_api_2 = tmp.join("personal/api");
        let p_web = tmp.join("work/WebApp");
        for p in [&p_open, &p_api_1, &p_api_2, &p_web] {
            std::fs::create_dir_all(p).unwrap();
        }

        let mut existing = BTreeMap::new();
        existing.insert(
            "my-garden".to_string(),
            AllowedProjectConfig {
                path: p_open.display().to_string(),
                allowed_agents: vec!["claude".into()],
                can_edit: true,
            },
        );

        let discovered = vec![
            DiscoveredProject {
                name: "garden".into(),
                slug: "garden".into(),
                path: p_open.display().to_string(),
                marker: ".git".into(),
            },
            DiscoveredProject {
                name: "api".into(),
                slug: "api".into(),
                path: p_api_1.display().to_string(),
                marker: "Cargo.toml".into(),
            },
            DiscoveredProject {
                name: "api".into(),
                slug: "api".into(),
                path: p_api_2.display().to_string(),
                marker: "go.mod".into(),
            },
            DiscoveredProject {
                name: "WebApp".into(),
                slug: "webapp".into(),
                path: p_web.display().to_string(),
                marker: "package.json".into(),
            },
        ];

        let hub_slugs = vec!["default".into(), "my-garden".into(), "webapp".into()];
        let views = match_discovered_projects(&discovered, &existing, &hub_slugs);

        assert!(views[0].already_open);
        assert_eq!(views[0].open_slug.as_deref(), Some("my-garden"));
        assert_eq!(views[0].hub_match.as_deref(), Some("my-garden"));

        assert!(!views[1].already_open);
        assert_eq!(views[1].slug, "work-api");
        assert_eq!(views[1].hub_match, None);

        assert!(!views[2].already_open);
        assert_eq!(views[2].slug, "personal-api");
        assert_eq!(views[2].hub_match, None);

        assert!(!views[3].already_open);
        assert_eq!(views[3].slug, "webapp");
        assert_eq!(views[3].hub_match.as_deref(), Some("webapp"));
    }

    #[test]
    fn apply_allowed_projects_defaults_read_only_preserves_existing_and_refuses_home_root() {
        let tmp = TestDir::new("setup_apply");
        let fake_home = tmp.join("home");
        let proj1 = fake_home.join("Projects/alpha");
        let proj2 = fake_home.join("Projects/beta");
        std::fs::create_dir_all(&proj1).unwrap();
        std::fs::create_dir_all(&proj2).unwrap();

        let rcfg_path = tmp.join("runner.toml");
        let mut init_cfg = RunnerConfig::default();
        init_cfg.projects.insert(
            "alpha".into(),
            AllowedProjectConfig {
                path: clean_path(&proj1.canonicalize().unwrap()).display().to_string(),
                allowed_agents: vec!["claude".into()],
                can_edit: true,
            },
        );
        runner::save_runner_config(&rcfg_path, &init_cfg).unwrap();

        let client = SkeinClient::from_config(ClientConfig::default());

        // Home folder itself must be rejected
        assert!(apply_allowed_projects(
            &rcfg_path,
            &client,
            &[("home".into(), fake_home.clone())],
            Some(&fake_home)
        )
        .is_err());

        // Adding beta keeps alpha untouched (including its can_edit = true) and opens beta as read only!
        apply_allowed_projects(
            &rcfg_path,
            &client,
            &[("beta".into(), proj2.clone())],
            Some(&fake_home),
        )
        .unwrap();

        let damaged = tmp.join("damaged.toml");
        std::fs::write(&damaged, "[runner\nwake_key = \"mine\"").unwrap();
        assert!(apply_allowed_projects(&damaged, &client, &[("beta".into(), proj2.clone())], None).is_err());
        assert!(std::fs::read_to_string(&damaged).unwrap().contains("mine"), "never replaced by an empty one");

        let saved = runner::load_runner_config(&rcfg_path).unwrap();
        assert_eq!(saved.projects.len(), 2);
        assert!(saved.projects["alpha"].can_edit, "existing project must stay editable");
        assert!(!saved.projects["beta"].can_edit, "new project must default to read only");
    }

    #[test]
    fn parse_selection_input_handles_numbers_ranges_all_and_empty() {
        assert_eq!(parse_selection_input("", 4).unwrap(), Vec::<usize>::new());
        assert_eq!(parse_selection_input("none", 4).unwrap(), Vec::<usize>::new());
        assert_eq!(parse_selection_input("all", 3).unwrap(), vec![0, 1, 2]);
        assert_eq!(parse_selection_input("1,3", 4).unwrap(), vec![0, 2]);
        assert_eq!(parse_selection_input("2-4", 4).unwrap(), vec![1, 2, 3]);
        assert!(parse_selection_input("5", 4).is_err());
        assert!(parse_selection_input("3-2", 4).is_err());
    }

    #[test]
    fn parse_add_entry_handles_windows_and_unix_paths() {
        let (s1, p1) = parse_add_entry(r"my-app=C:\Users\Alex\Projects\My App").unwrap();
        assert_eq!(s1, "my-app");
        assert_eq!(p1, PathBuf::from(r"C:\Users\Alex\Projects\My App"));

        let (s2, p2) = parse_add_entry("api=/home/alex/code/api").unwrap();
        assert_eq!(s2, "api");
        assert_eq!(p2, PathBuf::from("/home/alex/code/api"));

        // Windows Explorer "Copy as path" wraps paths in double quotes.
        let (s3, p3) = parse_add_entry(r#"quoted="C:\Users\Alex\My Projects\demo""#).unwrap();
        assert_eq!(s3, "quoted");
        assert_eq!(p3, PathBuf::from(r"C:\Users\Alex\My Projects\demo"));
        assert_eq!(strip_matching_quotes(r#" "C:\Users\Alex\Projects" "#), r"C:\Users\Alex\Projects");
        assert_eq!(strip_matching_quotes(r"C:\Users\Alex\Projects"), r"C:\Users\Alex\Projects");

        assert!(parse_add_entry("no-equals-sign").is_err());
    }

    #[test]
    fn guests_are_refused() {
        let cfg = ClientConfig { invite_token: Some("skn_inv_test".into()), ..Default::default() };
        let client = SkeinClient::from_config(cfg);
        assert!(refuse_for_guests(&client).is_err());
    }
}
