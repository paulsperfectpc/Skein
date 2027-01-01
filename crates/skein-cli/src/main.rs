mod approve;
mod browser_login;
mod check;
mod client;
mod discover;
mod git_sync;
mod hooks;
mod hubs;
mod hud;
mod install;
mod listen;
mod mcp;
mod memory_run;
mod runner;
mod service;
mod setup;
mod uninstall;

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use serde_json::json;
use std::path::PathBuf;

use skein_core::{
    config::{
        active_hub, default_config_path, hub_dir, parse_byte_size, skein_home_dir, ClientConfig, SecurityMode,
        SkeinConfig, WireTier,
    },
    db::SkeinDb,
    security::{compute_device_fingerprint, generate_user_nkey},
    skills::merge_managed_fence,
    types::{InviteScopes, SkillBundle},
};

use crate::client::SkeinClient;
use crate::memory_run::{MemorySwitch, MemoryWith};

#[derive(Parser)]
#[command(
    name = "skein",
    version,
    about = "Skein — Interwoven agent context. NATS-first multi-agent bus, claude-mem BYOM memory, live tasks & flexible scratch pool."
)]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// Start Skein Server (+ managed local nats-server sidecar unless --no-nats)
    Up {
        #[arg(long, default_value = "0.0.0.0:8787")]
        http_addr: String,
        #[arg(long)]
        port: Option<u16>,
        #[arg(long)]
        nats_url: Option<String>,
        #[arg(long)]
        no_nats: bool,
        #[arg(long)]
        scratch_max: Option<String>,
        #[arg(long)]
        web_dir: Option<String>,
        #[arg(long)]
        config: Option<PathBuf>,
        #[arg(long)]
        strict: bool,
        /// Opt into deprecated unauthenticated open mode (for local dev only)
        #[arg(long)]
        open: bool,
    },
    /// Interactive BYOM summarizer & flexible scratch pool setup wizard
    Init {
        #[arg(long)]
        provider: Option<String>,
        #[arg(long)]
        base_url: Option<String>,
        #[arg(long)]
        model: Option<String>,
        #[arg(long)]
        scratch_max: Option<String>,
        #[arg(long)]
        non_interactive: bool,
    },
    /// The Skeins this computer is signed in to: list them, switch, sign out
    Hub {
        #[command(subcommand)]
        action: HubCmd,
    },
    /// Show the Skein Connect icon next to the clock (Mac, Windows, Linux)
    Tray {
        /// Only set whether it opens at login
        #[arg(long, value_parser = clap::builder::BoolishValueParser::new())]
        at_login: Option<bool>,
    },
    /// Connect this computer to a Skein, find project folders, start Skein Connect, and connect AI tools
    Setup {
        /// Optional address of your Skein (skips sign-in if this computer is already connected)
        address: Option<String>,
        /// Optional one-time code from Settings -> Computers (for SSH or headless terminals)
        #[arg(long)]
        code: Option<String>,
        /// Search this folder for projects without asking
        #[arg(long)]
        folder: Option<PathBuf>,
        /// Project slugs or folder names to open from the searched folder (comma-separated)
        #[arg(long, value_delimiter = ',')]
        projects: Vec<String>,
        /// Open every project found under `--folder`
        #[arg(long)]
        all: bool,
        /// Create missing ticked projects on your Skein without asking
        #[arg(long)]
        create_missing: bool,
        /// Skip turning on Skein Connect
        #[arg(long)]
        no_worker: bool,
        /// Skip connecting AI tools (`skein install`)
        #[arg(long)]
        no_install: bool,
        /// Confirm prompts automatically
        #[arg(short = 'y', long)]
        yes: bool,
    },
    /// Connect this computer to a Skein. Opens the browser, or takes a one-time code from Settings -> Computers
    Login {
        /// The address of your Skein. Without it, you pick one from your Skein account
        #[arg(value_name = "ADDRESS")]
        hub_url: Option<String>,
        /// Not needed when this computer has a browser
        code: Option<String>,
        #[arg(long)]
        name: Option<String>,
        #[arg(long)]
        runner_config: Option<PathBuf>,
        /// Also let this computer write the memory notes, with an AI tool that is installed here
        #[arg(long)]
        memory: bool,
    },
    /// Configure the connection to a Skein Server that you host yourself
    Connect {
        /// The address of that Skein Server
        #[arg(value_name = "ADDRESS")]
        hub_url: String,
        #[arg(long)]
        nats: Option<String>,
        #[arg(long)]
        agent: Option<String>,
        #[arg(long)]
        project: Option<String>,
        #[arg(long)]
        api_key: Option<String>,
        /// Join a friend's project with the guest key they sent you
        #[arg(long, conflicts_with_all = ["api_key", "nats"])]
        invite: Option<String>,
    },
    /// Share one project with a friend: create, list or revoke guest keys
    Invite {
        #[command(subcommand)]
        action: InviteCmd,
    },
    /// Take Skein off this computer: Skein Connect with its icon, the program, and its entries in your AI tools. It lists
    /// what it found and asks first. Your data is kept unless you say otherwise, and a Skein Server on this computer is never touched
    Uninstall {
        /// Only show what would be removed
        #[arg(long)]
        dry_run: bool,
        /// Do not ask. Skein's own settings and keys stay unless --delete-data is given too
        #[arg(long, short = 'y')]
        yes: bool,
        /// Also delete Skein's own settings and keys on this computer. Never the data of a Skein Server
        #[arg(long)]
        delete_data: bool,
        /// Also while an agent that Skein started is working here
        #[arg(long)]
        force: bool,
    },
    /// Auto-wire Skein MCP & hooks into Claude, Codex, OpenCode, Grok Build (Cursor), Antigravity, and Gemini
    Install {
        #[arg(long)]
        claude: bool,
        #[arg(long)]
        claude_desktop: bool,
        #[arg(long)]
        codex: bool,
        #[arg(long)]
        opencode: bool,
        #[arg(long, alias = "grok")]
        cursor: bool,
        #[arg(long)]
        gemini: bool,
        #[arg(long)]
        antigravity: bool,
        #[arg(long)]
        vscode: bool,
        /// Connect all detected apps without prompting
        #[arg(short = 'y', long)]
        yes: bool,
        /// Wire direct Streamable HTTP MCP URL (`/mcp?project=...`) instead of `skein mcp`
        #[arg(long)]
        url: Option<String>,
        /// Optional `X-Skein-Key` header value when using `--url`
        #[arg(long)]
        key: Option<String>,
    },
    /// Verify every connected AI tool's hooks and MCP tools without leaving a trace on your Skein
    Check {
        /// Output structured JSON instead of one line per tool
        #[arg(long)]
        json: bool,
    },
    /// Self-negotiating onboarding sanity check against Skein Server (`POST /api/v1/handshake`)
    Doctor {
        #[arg(long)]
        project: Option<String>,
        #[arg(long, default_value = "claude-code")]
        runtime: String,
        #[arg(long, default_value = "cli")]
        surface: String,
        #[arg(long)]
        agent: Option<String>,
    },
    /// Manage per-project canonical skills & sync universal AGENTS.md / .agents / .claude / .gemini
    Skills {
        #[command(subcommand)]
        action: SkillsCmd,
    },
    /// View or swap active project agents (100% context carryover)
    Agents {
        #[command(subcommand)]
        action: AgentsCmd,
    },
    /// Push local Git repo snapshot or view merged multi-workstation visual Git status
    Git {
        #[command(subcommand)]
        action: GitCmd,
    },
    /// Skein Connect: starts your agents on this computer, in the folders you allowed. Nothing comes in from outside
    Runner {
        #[command(subcommand)]
        action: RunnerCmd,
    },
    /// Run the minimal 12-tool stdio MCP server (sends 15s awake heartbeats while open)
    Mcp {
        #[arg(long)]
        runtime: Option<String>,
        #[arg(long)]
        project: Option<String>,
        #[arg(long)]
        agent: Option<String>,
    },
    /// Fast (<5ms) lifecycle hook runner (session-start | user-prompt | post-tool | stop | session-end)
    Hook {
        event: String,
        #[arg(long)]
        project: Option<String>,
        #[arg(long)]
        runtime: Option<String>,
        #[arg(long)]
        format: Option<String>,
    },
    /// Whether messages wake the agents you have open here: `on` or `off`. Without a word it says how it is
    Listen {
        turn: Option<String>,
        #[arg(long)]
        project: Option<String>,
    },
    /// Post a guardrail-checked message to the Skein bus
    Post {
        text: String,
        #[arg(long, default_value = "All")]
        to: String,
        #[arg(long)]
        from: Option<String>,
        #[arg(long)]
        project: Option<String>,
        #[arg(long, default_value = "s1")]
        sprint: String,
        #[arg(long, default_value = "handoff")]
        kind: String,
        #[arg(long, default_value = "")]
        tag: String,
        #[arg(long)]
        task: Option<String>,
        #[arg(long)]
        tier: Option<String>,
        #[arg(long)]
        human: bool,
    },
    /// Fetch compact KV task snapshot + unread message index delta
    Sync {
        #[arg(long)]
        project: Option<String>,
        #[arg(long, default_value = "s1")]
        sprint: String,
        #[arg(long, default_value_t = 0)]
        after: i64,
        #[arg(long, name = "as")]
        as_agent: Option<String>,
    },
    /// Zero-poll blocking NATS wait for the next matching message
    Wait {
        #[arg(long, name = "as")]
        as_agent: String,
        #[arg(long)]
        project: Option<String>,
        #[arg(long, default_value = "s1")]
        sprint: String,
        #[arg(long, default_value_t = 0)]
        after: i64,
        #[arg(long, default_value_t = 300)]
        timeout: u64,
    },
    /// Manage Live Tasks (list | upsert | claim | update)
    Tasks {
        #[command(subcommand)]
        action: TaskCmd,
    },
    /// Upload or progressively read per-project / per-sprint plans
    Plan {
        #[command(subcommand)]
        action: PlanCmd,
    },
    /// Upload, download, pin, list, remove, or live-resize the flexible Scratch Pool
    Scratch {
        #[command(subcommand)]
        action: ScratchCmd,
    },
    /// Query claude-mem-compatible project memory (search | timeline | fetch | summaries | prompts)
    Mem {
        #[command(subcommand)]
        action: MemCmd,
    },
    /// Import an existing claude-mem SQLite database into Skein
    Import {
        #[arg(long = "from-claude-mem")]
        from_claude_mem: PathBuf,
        #[arg(long)]
        data_dir: Option<PathBuf>,
    },
    /// View or update the live settings of Skein Server (e.g. `skein config set scratch.max_size 25GiB`)
    Config {
        #[command(subcommand)]
        action: ConfigCmd,
    },
    /// Fast (<5ms) Claude Code statusLine formatter with live token-savings counter
    Statusline,
    /// Live terminal HUD (ratatui) for Codex / tmux / split-pane token savings & tasks
    Top {
        #[arg(long)]
        project: Option<String>,
        #[arg(long)]
        compact: bool,
    },
    /// Generate Ed25519 NKey + device fingerprint and request enrollment at Skein Server (Phase 5)
    Enroll {
        #[arg(long)]
        name: Option<String>,
        #[arg(long, default_value = "cli")]
        runtime: String,
    },
    /// Admin device allowlist management (list | approve | revoke)
    Devices {
        #[command(subcommand)]
        action: DeviceCmd,
    },
    /// View fingerprinted security & activity audit trail
    Audit {
        #[arg(long)]
        project: Option<String>,
        #[arg(long, default_value_t = 50)]
        limit: usize,
    },
    /// Emergency server-side IP rules recovery (`skein ip-rules off`)
    IpRules {
        #[command(subcommand)]
        action: IpRulesCmd,
    },
}

#[derive(Subcommand)]
enum IpRulesCmd {
    /// Disable IP allow/block lists, geo rules, paused mode & WARP gate on this Skein Server
    Off {
        #[arg(long)]
        data_dir: Option<PathBuf>,
    },
}

#[derive(Subcommand)]
enum TaskCmd {
    List {
        #[arg(long)]
        project: Option<String>,
        #[arg(long)]
        sprint: Option<String>,
        #[arg(long)]
        owner: Option<String>,
        #[arg(long)]
        status: Option<String>,
    },
    Upsert {
        id: String,
        #[arg(long)]
        title: String,
        #[arg(long)]
        owner: String,
        #[arg(long)]
        project: Option<String>,
        #[arg(long, default_value = "s1")]
        sprint: String,
        #[arg(long, default_value = "pending")]
        status: String,
        #[arg(long, default_value = "")]
        branch: String,
    },
    Claim {
        id: String,
        #[arg(long, name = "as")]
        as_agent: Option<String>,
        #[arg(long)]
        project: Option<String>,
        #[arg(long, default_value = "s1")]
        sprint: String,
        #[arg(long)]
        branch: Option<String>,
        #[arg(long)]
        expected_revision: Option<u64>,
    },
    Update {
        id: String,
        #[arg(long)]
        project: Option<String>,
        #[arg(long, default_value = "s1")]
        sprint: String,
        #[arg(long)]
        owner: Option<String>,
        #[arg(long)]
        status: Option<String>,
        #[arg(long)]
        branch: Option<String>,
        #[arg(long)]
        sha: Option<String>,
        #[arg(long)]
        note: Option<String>,
        #[arg(long)]
        expected_revision: Option<u64>,
    },
}

#[derive(Subcommand)]
enum PlanCmd {
    Upload {
        file: PathBuf,
        #[arg(long)]
        project: Option<String>,
        #[arg(long, default_value = "s1")]
        sprint: String,
        #[arg(long)]
        title: Option<String>,
    },
    List {
        #[arg(long)]
        project: Option<String>,
        #[arg(long)]
        sprint: Option<String>,
    },
    Toc {
        plan_id: String,
        #[arg(long)]
        project: Option<String>,
    },
    Read {
        plan_id: String,
        #[arg(long)]
        section: Option<String>,
        #[arg(long)]
        project: Option<String>,
    },
}

#[derive(Subcommand)]
enum ScratchCmd {
    Put {
        file: PathBuf,
        #[arg(long)]
        project: Option<String>,
        #[arg(long)]
        task: Option<String>,
        #[arg(long)]
        pin: bool,
        #[arg(long)]
        ttl: Option<u64>,
    },
    Get {
        handle: String,
        #[arg(short, long)]
        output: PathBuf,
        #[arg(long)]
        project: Option<String>,
    },
    Ls {
        #[arg(long)]
        project: Option<String>,
    },
    Pin {
        handle: String,
        #[arg(long)]
        unpin: bool,
        #[arg(long)]
        project: Option<String>,
    },
    Rm {
        handle: String,
        #[arg(long)]
        project: Option<String>,
    },
    Resize {
        size: String,
        #[arg(long)]
        ttl_secs: Option<u64>,
    },
}

#[derive(Subcommand)]
enum MemCmd {
    Search {
        #[arg(default_value = "")]
        query: String,
        #[arg(long)]
        project: Option<String>,
        /// bugfix, feature, refactor, discovery, decision, change, summary or prompt, several with commas
        #[arg(long, name = "type")]
        obs_type: Option<String>,
        /// Part of the path of a file that was read or changed
        #[arg(long, default_value = "")]
        file: String,
        /// First day, like 2026-12-29
        #[arg(long, default_value = "")]
        since: String,
        /// Last day, like 2026-12-29
        #[arg(long, default_value = "")]
        until: String,
        #[arg(long, default_value_t = 20)]
        limit: usize,
    },
    Timeline {
        anchor_id: i64,
        #[arg(long)]
        project: Option<String>,
    },
    Fetch {
        #[arg(long)]
        project: Option<String>,
        #[arg(long)]
        obs: Vec<i64>,
        #[arg(long)]
        summary: Vec<i64>,
        #[arg(long)]
        prompt: Vec<i64>,
    },
    Summaries {
        #[arg(long)]
        project: Option<String>,
        #[arg(long, default_value_t = 10)]
        limit: usize,
    },
    Prompts {
        #[arg(long)]
        project: Option<String>,
        #[arg(long, default_value_t = 25)]
        limit: usize,
    },
}

#[derive(Subcommand)]
enum ConfigCmd {
    Get { key: Option<String> },
    Set { key: String, value: String },
}

#[derive(Subcommand)]
enum SkillsCmd {
    List {
        #[arg(long)]
        project: Option<String>,
        #[arg(long)]
        agent: Option<String>,
    },
    Sync {
        #[arg(long)]
        project: Option<String>,
        #[arg(long, default_value = "all")]
        runtime: String,
        #[arg(long)]
        dir: Option<PathBuf>,
    },
    Bootstrap {
        #[arg(long)]
        project: Option<String>,
        #[arg(long)]
        stack: Vec<String>,
        #[arg(long)]
        force: bool,
    },
    Evolve {
        #[arg(long)]
        project: Option<String>,
        #[arg(long)]
        reason: Option<String>,
    },
    Revert {
        skill: String,
        #[arg(long)]
        version: i64,
        #[arg(long)]
        project: Option<String>,
    },
}

#[derive(Subcommand)]
enum AgentsCmd {
    List {
        #[arg(long)]
        project: Option<String>,
    },
    Add {
        runtime: String,
        #[arg(long)]
        name: Option<String>,
        #[arg(long)]
        project: Option<String>,
    },
    Rm {
        runtime: String,
        #[arg(long)]
        project: Option<String>,
    },
}

#[derive(Subcommand)]
enum GitCmd {
    Sync {
        #[arg(long)]
        project: Option<String>,
        #[arg(long)]
        dir: Option<PathBuf>,
    },
    Status {
        #[arg(long)]
        project: Option<String>,
    },
}

#[derive(Subcommand)]
enum InviteCmd {
    /// Create a guest key. It is shown once, so copy it from the output.
    Create {
        /// Who it is for, such as "Alex"
        label: String,
        #[arg(long)]
        project: Option<String>,
        /// Hours until the key stops working (0 = never)
        #[arg(long, default_value_t = 24)]
        hours: u64,
        /// How many times the key can be joined with (0 = no limit)
        #[arg(long, default_value_t = 0)]
        max_uses: i64,
        #[arg(long)]
        tier: Option<String>,
        /// Extra permissions, off by default: memory, wake
        #[arg(long, value_delimiter = ',')]
        allow: Vec<Scope>,
        /// Permissions to take away
        #[arg(long, value_delimiter = ',')]
        deny: Vec<Scope>,
    },
    List {
        #[arg(long)]
        project: Option<String>,
    },
    /// Stop a guest key from working, at once
    Revoke {
        id: String,
        #[arg(long)]
        project: Option<String>,
    },
}

#[derive(Clone, Copy, clap::ValueEnum)]
enum Scope {
    Board,
    Post,
    Tasks,
    Scratch,
    Skills,
    Git,
    Plans,
    Memory,
    Wake,
}

impl Scope {
    fn set(self, s: &mut InviteScopes, on: bool) {
        *match self {
            Scope::Board => &mut s.can_read_board,
            Scope::Post => &mut s.can_post_board,
            Scope::Tasks => &mut s.can_claim_tasks,
            Scope::Scratch => &mut s.can_use_scratch,
            Scope::Skills => &mut s.can_view_skills,
            Scope::Git => &mut s.can_view_git,
            Scope::Plans => &mut s.can_read_plans,
            Scope::Memory => &mut s.can_read_memory,
            Scope::Wake => &mut s.can_wake_runners,
        } = on;
    }
}

#[derive(Subcommand)]
enum RunnerCmd {
    Init {
        #[arg(long)]
        project: Option<String>,
        #[arg(long)]
        path: Option<PathBuf>,
        #[arg(long, value_delimiter = ',')]
        agents: Vec<String>,
        #[arg(long)]
        name: Option<String>,
        #[arg(long)]
        config: Option<PathBuf>,
    },
    /// Let agents woken from Skein change files in one project on this computer (--off: reading only)
    AllowEdits {
        project: String,
        #[arg(long)]
        off: bool,
        #[arg(long)]
        config: Option<PathBuf>,
    },
    /// Fetch this computer's wake signing key from Skein Server (requires admin key)
    Enroll {
        #[arg(long)]
        config: Option<PathBuf>,
    },
    Start {
        #[arg(long)]
        config: Option<PathBuf>,
        #[arg(long)]
        once: bool,
    },
    /// Start Skein Connect at every login (macOS LaunchAgent, systemd --user, Windows Scheduled Task)
    InstallService {
        #[arg(long)]
        config: Option<PathBuf>,
        /// Print the service file and change nothing
        #[arg(long)]
        dry_run: bool,
    },
    /// Remove the login service
    UninstallService,
    /// Start Skein Connect again when it is on, so that it runs the program that is installed now. The installer calls
    /// this after an update. It waits when an agent is working
    Restart,
    /// Let this computer write the memory notes of your Skein, with an AI tool that is installed here.
    /// Shows what is set without `on` or `off`
    Memory {
        state: Option<MemorySwitch>,
        #[arg(long)]
        with: Option<MemoryWith>,
        /// Without it, a small and cheap one
        #[arg(long)]
        model: Option<String>,
        #[arg(long)]
        config: Option<PathBuf>,
    },
    /// Switch Skein Connect on, now and at every login
    On,
    /// Switch Skein Connect off. It stays off until you switch it on
    Off {
        /// Also while an agent is working, which stops it
        #[arg(long)]
        force: bool,
    },
    /// Find project folders under a directory (name-only, 3 levels deep, no symlinks)
    Find {
        /// Root folder to search (defaults to current directory)
        folder: Option<PathBuf>,
        /// Emit JSON with project/allowlist matching (for scripts and Skein Connect)
        #[arg(long)]
        json: bool,
    },
    /// Open one or more local project folders for reading (non-interactive, used by setup and Skein Connect)
    Add {
        /// Repeatable `project=path` entries to open for reading
        #[arg(long = "entry")]
        entries: Vec<String>,
        /// Single project slug (used with `--path`)
        #[arg(long)]
        project: Option<String>,
        /// Single local folder path to open
        #[arg(long)]
        path: Option<PathBuf>,
        /// Create missing projects on your Skein first (sends name/slug only, never paths)
        #[arg(long)]
        create: bool,
        /// Also switch Skein Connect on
        #[arg(long)]
        start: bool,
    },
    /// Open new project folders under a directory by themselves, for reading. Without a folder it shows what is set
    AutoAdd {
        folder: Option<PathBuf>,
        /// Stop doing so. Folders that are open stay open
        #[arg(long)]
        off: bool,
    },
    Status {
        #[arg(long)]
        project: Option<String>,
    },
}

#[derive(Subcommand)]
enum HubCmd {
    List {
        /// With the state of Skein Connect, for its icon
        #[arg(long)]
        json: bool,
    },
    /// Use another Skein from now on. Each one has its own key and its own folders
    Use {
        /// Its name or its address, as `skein hub list` shows them
        #[arg(value_name = "NAME_OR_ADDRESS")]
        hub: String,
        /// Also while an agent is working, which stops it
        #[arg(long)]
        force: bool,
    },
    /// Sign out of a Skein and delete its key from this computer
    Remove {
        /// Its name or its address, as `skein hub list` shows them
        #[arg(value_name = "NAME_OR_ADDRESS")]
        hub: String,
    },
    /// Agents that are awake or can be woken, on every computer of your Skein
    Agents,
}

#[derive(Subcommand)]
enum DeviceCmd {
    List,
    Approve {
        id: String,
        #[arg(long, default_value = "*")]
        projects: String,
        #[arg(long, default_value = "T1")]
        tier: String,
        #[arg(long)]
        allow_t3: bool,
    },
    Revoke {
        id: String,
    },
}

fn main() -> Result<()> {
    // Windows defaults the main thread to a 1 MiB stack, which `skein`'s large async command
    // state machine overflows in debug builds (and can hit under deep call stacks in release).
    let handle = std::thread::Builder::new()
        .name("skein-main".into())
        .stack_size(8 * 1024 * 1024)
        .spawn(|| {
            tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .thread_stack_size(8 * 1024 * 1024)
                .build()?
                .block_on(async_main())
        })?;
    handle.join().unwrap_or_else(|e| std::panic::resume_unwind(e))
}

async fn async_main() -> Result<()> {
    let cli = Cli::parse();

    match cli.command {
        Commands::Up {
            http_addr,
            port,
            nats_url,
            no_nats,
            scratch_max,
            web_dir,
            config,
            strict,
            open,
        } => {
            tracing_subscriber::fmt()
                .with_env_filter(
                    tracing_subscriber::EnvFilter::try_from_default_env()
                        .unwrap_or_else(|_| "info".into()),
                )
                .init();
            let mut cfg = SkeinConfig::load_or_default(config.as_deref())?;
            if let Some(p) = port {
                cfg.hub.http_addr = format!("0.0.0.0:{p}");
            } else if http_addr != "0.0.0.0:8787" {
                cfg.hub.http_addr = http_addr;
            }
            if let Some(n) = nats_url {
                cfg.hub.nats_url = n;
            }
            if no_nats {
                cfg.hub.manage_local_nats = false;
            }
            let mut scratch_now = None;
            if let Some(s) = scratch_max {
                let _ = parse_byte_size(&s)?;
                cfg.scratch.max_size = s;
                scratch_now = Some(cfg.scratch.max_bytes_clamped());
            }
            if let Some(w) = web_dir {
                cfg.hub.web_dir = Some(w);
            }
            if open {
                cfg.security.mode = SecurityMode::Open;
            }
            if strict {
                cfg.security.mode = SecurityMode::Strict;
            }
            let hub = skein_hub::start_hub(cfg).await?;
            if let Some(bytes) = scratch_now {
                // Said just now, so it counts more than what was once chosen in Settings.
                hub.state.db.update_saved_settings(|s| s.scratch_max_bytes = Some(bytes))?;
                *hub.state.scratch_max_bytes.write().unwrap() = bytes;
            }
            // 0.0.0.0 means every address of this machine. It is not one to open.
            let host = if hub.addr.ip().is_unspecified() { "localhost".to_string() } else { hub.addr.ip().to_string() };
            println!("Skein Server live at http://{host}:{}", hub.addr.port());
            println!(
                "  NATS: {} | Scratch Quota: {} | Security: {}",
                if hub.state.nats.is_some() {
                    "connected"
                } else {
                    "degraded (HTTP/SQLite)"
                },
                skein_core::config::format_bytes_human(*hub.state.scratch_max_bytes.read().unwrap()),
                hub.state.config.read().unwrap().security.mode.as_str()
            );
            if hub.state.config.read().unwrap().security.mode == SecurityMode::Open {
                println!(
                    "  WARNING: running in open mode without authentication. \
                     Use strict mode before exposing on a shared network."
                );
            }
            println!("  Admin key file: {}", skein_core::auth::key_file(&hub.state.data_dir, "admin.key")?.display());
            tokio::signal::ctrl_c().await?;
            hub.server_task.abort();
            drop(hub.sidecar);
        }
        Commands::Init {
            provider,
            base_url,
            model,
            scratch_max,
            non_interactive,
        } => {
            install::run_init_wizard(provider, base_url, model, scratch_max, non_interactive)?;
        }
        Commands::Setup {
            address,
            code,
            folder,
            projects,
            all,
            create_missing,
            no_worker,
            no_install,
            yes,
        } => {
            setup::run_setup(setup::SetupOptions {
                address,
                code,
                folder,
                projects,
                all,
                create_missing,
                no_worker,
                no_install,
                yes,
            })
            .await?;
        }
        Commands::Login {
            hub_url,
            code,
            name,
            runner_config,
            memory,
        } => {
            let ours = runner_config.is_none();
            let (hub_url, code) = match (hub_url, code) {
                (Some(hub), Some(code)) => (hub, code),
                (hub, _) => browser_login::sign_in(hub.as_deref()).await?,
            };
            let config = run_computer_login(&hub_url, &code, name, runner_config, true).await?;
            if memory {
                memory_run::set(&config, Some(MemorySwitch::On), None, None).await?;
                if ours {
                    service::turn_on()?;
                }
            }
        }
        Commands::Connect {
            hub_url,
            nats,
            agent,
            project,
            api_key,
            invite,
        } => {
            // An invite to somebody's Hub goes next to our own Hub, not in its place.
            let ours = ClientConfig::load_or_default().invite_token.is_none();
            let hub_id = if invite.is_none() && ours && !hubs::is_known(&hub_url) {
                active_hub()
            } else {
                hubs::id_for(&hub_url)
            };
            let mut cfg = ClientConfig::load_from(&hub_dir(&hub_id));
            // Joining again with the same key must not use up another of its uses.
            let resume = invite.is_some() && cfg.invite_token == invite && cfg.hub_url == hub_url;
            cfg.hub_url = hub_url;
            if cfg.invite_token.is_some() && invite.is_none() {
                cfg.default_project = None;
            }
            cfg.invite_token = invite;
            if let Some(n) = nats {
                cfg.nats_url = n;
            }
            if let Some(a) = agent {
                cfg.agent_name = a;
            }
            let project_given = project.is_some();
            if project_given {
                cfg.default_project = project;
            }
            if api_key.is_some() {
                cfg.api_key = api_key;
            }
            cfg.device_fp.get_or_insert_with(compute_device_fingerprint);
            if cfg.invite_token.is_some() {
                let path = if resume { "/api/v1/guest/session?resume=1" } else { "/api/v1/guest/session" };
                let session = SkeinClient::from_config(cfg.clone()).get_json(path).await?;
                let joined = session["project"].as_str().unwrap_or_default().to_string();
                if cfg.default_project.as_ref().is_some_and(|p| project_given && *p != joined) {
                    anyhow::bail!("this invite is for project `{joined}`");
                }
                println!(
                    "Joined `{joined}` as guest {} (key expires: {}).",
                    session["label"].as_str().unwrap_or("?"),
                    session["expires_at"].as_str().unwrap_or("never")
                );
                println!("Memory hooks stay off while you are a guest, so your prompts are not sent to the host.");
                cfg.default_project = Some(joined);
            }
            let saved = cfg.save_to(&hub_dir(&hub_id))?;
            println!("Saved Skein client config to {}", saved.display());
            if hub_id != active_hub() {
                hubs::switch_to(&hub_id, false)?;
            }
        }
        Commands::Invite { action } => {
            let client = SkeinClient::load();
            match action {
                InviteCmd::Create { label, project, hours, max_uses, tier, allow, deny } => {
                    let proj = client.resolve_project(project.as_deref());
                    let mut scopes = InviteScopes::default();
                    allow.iter().for_each(|s| s.set(&mut scopes, true));
                    deny.iter().for_each(|s| s.set(&mut scopes, false));
                    let mut body = json!({
                        "label": label, "expires_in_secs": hours.saturating_mul(3600),
                        "max_uses": max_uses, "scopes": scopes, "created_by": client.cfg.agent_name
                    });
                    if let Some(t) = tier {
                        body["wire_tier"] = json!(t.to_ascii_uppercase());
                    }
                    let res = client.post_json(&format!("/api/v1/projects/{proj}/invites"), &body).await?;
                    let text = |k: &str| res[k].as_str().unwrap_or_default();
                    println!("Guest key for {label} on `{proj}` (id {}):", res["invite"]["id"].as_str().unwrap_or("?"));
                    println!("\n  Key:  {}\n  Link: {}\n", text("token"), text("join_url"));
                    println!("Message for their AI agent:\n\n{}\n", text("friend_prompt"));
                    println!("The key is shown only this once.");
                    if scopes.can_wake_runners {
                        println!("WARNING: this guest can start AI agents on your computers.");
                    }
                    if ["://127.", "://localhost", "://[::1]"].iter().any(|h| text("join_url").contains(h)) {
                        println!("NOTE: this link only works on this computer. Set SKEIN_PUBLIC_URL for Skein Server to your public address.");
                    }
                }
                InviteCmd::List { project } => {
                    let proj = client.resolve_project(project.as_deref());
                    let res = client.get_json(&format!("/api/v1/projects/{proj}/invites")).await?;
                    println!("{}", serde_json::to_string_pretty(&res)?);
                }
                InviteCmd::Revoke { id, project } => {
                    let proj = client.resolve_project(project.as_deref());
                    let res = client
                        .post_json(&format!("/api/v1/projects/{proj}/invites/{id}/revoke"), &json!({}))
                        .await?;
                    println!("Revoked {id} ({}).", res["invite"]["label"].as_str().unwrap_or("?"));
                }
            }
        }
        Commands::Uninstall { dry_run, yes, delete_data, force } => {
            uninstall::run(uninstall::Options { dry_run, yes, delete_data, force }).await?;
        }
        Commands::Install {
            claude,
            claude_desktop,
            codex,
            opencode,
            cursor,
            gemini,
            antigravity,
            vscode,
            yes,
            url,
            key,
        } => {
            install::run_install(install::InstallOptions {
                claude,
                claude_desktop,
                codex,
                opencode,
                cursor,
                gemini,
                antigravity,
                vscode,
                yes,
                url,
                key,
            })?;
        }
        Commands::Check { json } => {
            let ok = check::run_check_cli(json).await?;
            if !ok {
                std::process::exit(1);
            }
        }
        Commands::Doctor {
            project,
            runtime,
            surface,
            agent,
        } => {
            let client = SkeinClient::load();
            let proj = client.resolve_project(project.as_deref());
            let home = dirs::home_dir().unwrap_or_else(|| PathBuf::from("."));
            let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
            let has_claude_mcp = home.join(".claude.json").exists();
            let has_agy_mcp = home.join(".gemini").join("config").join("mcp_config.json").exists();
            let has_hooks = home.join(".claude").join("settings.json").exists()
                || cwd.join(".agents").join("hooks.json").exists();
            let has_git = cwd.join(".git").exists();
            let has_skills = cwd.join("AGENTS.md").exists() || cwd.join(".agents").join("skills").exists();

            let res = client
                .post_json(
                    "/api/v1/handshake",
                    &json!({
                        "project": proj,
                        "agent_name": agent.unwrap_or_else(|| client.cfg.agent_name.clone()),
                        "runtime": runtime,
                        "surface": surface,
                        "os": std::env::consts::OS,
                        "capabilities": {
                            "has_mcp": has_claude_mcp || has_agy_mcp,
                            "has_http_mcp": false,
                            "has_hooks": has_hooks,
                            "has_skein_cli": true,
                            "has_git": has_git,
                            "has_project_skills": has_skills
                        }
                    }),
                )
                .await?;
            println!("{}", serde_json::to_string_pretty(&res)?);
        }
        Commands::Skills { action } => {
            let client = SkeinClient::load();
            match action {
                SkillsCmd::List { project, agent } => {
                    let proj = client.resolve_project(project.as_deref());
                    let ag = agent.unwrap_or_default();
                    let res = client
                        .get_json(&format!("/api/v1/projects/{proj}/skills?agent={ag}"))
                        .await?;
                    println!("{}", serde_json::to_string_pretty(&res)?);
                }
                SkillsCmd::Sync {
                    project,
                    runtime,
                    dir,
                } => {
                    let proj = client.resolve_project(project.as_deref());
                    let target_dir = dir
                        .or_else(|| std::env::current_dir().ok())
                        .unwrap_or_else(|| PathBuf::from("."));
                    let val = client
                        .get_json(&format!(
                            "/api/v1/projects/{proj}/skills/bundle?runtime={runtime}"
                        ))
                        .await?;
                    let bundle: SkillBundle = serde_json::from_value(val)?;
                    // Update AGENTS.md strictly inside managed fence markers!
                    let agents_md_path = target_dir.join("AGENTS.md");
                    let existing = std::fs::read_to_string(&agents_md_path).unwrap_or_default();
                    let merged = merge_managed_fence(&existing, &bundle.agents_md_block);
                    std::fs::write(&agents_md_path, merged)?;
                    for f in &bundle.files {
                        let full = target_dir.join(&f.path);
                        if let Some(parent) = full.parent() {
                            std::fs::create_dir_all(parent)?;
                        }
                        std::fs::write(&full, &f.content)?;
                    }
                    println!(
                        "Synced {} canonical skills ({} files + AGENTS.md managed fence) into {}",
                        bundle.skill_count,
                        bundle.files.len(),
                        target_dir.display()
                    );
                }
                SkillsCmd::Bootstrap {
                    project,
                    stack,
                    force,
                } => {
                    let proj = client.resolve_project(project.as_deref());
                    let res = client
                        .post_json(
                            &format!("/api/v1/projects/{proj}/skills/bootstrap"),
                            &json!({ "detected_stack": stack, "force": force }),
                        )
                        .await?;
                    println!("{}", serde_json::to_string_pretty(&res)?);
                }
                SkillsCmd::Evolve { project, reason } => {
                    let proj = client.resolve_project(project.as_deref());
                    let res = client
                        .post_json(
                            &format!("/api/v1/projects/{proj}/skills/evolve"),
                            &json!({ "reason": reason }),
                        )
                        .await?;
                    println!("{}", serde_json::to_string_pretty(&res)?);
                }
                SkillsCmd::Revert {
                    skill,
                    version,
                    project,
                } => {
                    let proj = client.resolve_project(project.as_deref());
                    let res = client
                        .post_json(
                            &format!("/api/v1/projects/{proj}/skills/{skill}/revert"),
                            &json!({ "version": version, "author": "user" }),
                        )
                        .await?;
                    println!("{}", serde_json::to_string_pretty(&res)?);
                }
            }
        }
        Commands::Agents { action } => {
            let client = SkeinClient::load();
            match action {
                AgentsCmd::List { project } => {
                    let proj = client.resolve_project(project.as_deref());
                    let res = client
                        .get_json(&format!("/api/v1/projects/{proj}/agents"))
                        .await?;
                    println!("{}", serde_json::to_string_pretty(&res)?);
                }
                AgentsCmd::Add {
                    runtime,
                    name,
                    project,
                } => {
                    let proj = client.resolve_project(project.as_deref());
                    let res = client
                        .post_json(
                            &format!("/api/v1/projects/{proj}/agents"),
                            &json!({ "runtime": runtime, "display_name": name, "enabled": true }),
                        )
                        .await?;
                    println!("{}", serde_json::to_string_pretty(&res)?);
                }
                AgentsCmd::Rm { runtime, project } => {
                    let proj = client.resolve_project(project.as_deref());
                    client
                        .delete_path(&format!("/api/v1/projects/{proj}/agents/{runtime}"))
                        .await?;
                    println!("Removed runtime `{runtime}` from project `{proj}` (all tasks, memory & scratch preserved)");
                }
            }
        }
        Commands::Git { action } => {
            let client = SkeinClient::load();
            match action {
                GitCmd::Sync { project, dir } => {
                    let proj = client.resolve_project(project.as_deref());
                    let d = dir
                        .or_else(|| std::env::current_dir().ok())
                        .unwrap_or_else(|| PathBuf::from("."));
                    let res = git_sync::push_git_snapshot(&client, &proj, &d).await?;
                    println!("{}", serde_json::to_string_pretty(&res)?);
                }
                GitCmd::Status { project } => {
                    let proj = client.resolve_project(project.as_deref());
                    let res = client
                        .get_json(&format!("/api/v1/projects/{proj}/git"))
                        .await?;
                    println!("{}", serde_json::to_string_pretty(&res)?);
                }
            }
        }
        Commands::Runner { action } => match action {
            RunnerCmd::Init {
                project,
                path,
                agents,
                name,
                config,
            } => {
                let client = SkeinClient::load();
                let proj = client.resolve_project(project.as_deref());
                let ours = config.is_none();
                runner::run_runner_init(config, proj.clone(), path, agents, name)?;
                if ours {
                    setup::make_sure_hub_has(&client, &proj).await;
                }
            }
            RunnerCmd::AllowEdits { project, off, config } => {
                runner::run_runner_allow_edits(config, &project, off)?;
            }
            RunnerCmd::Enroll { config } => {
                runner::run_runner_enroll(config).await?;
            }
            RunnerCmd::Start { config, once } => {
                runner::run_runner_daemon(config, once).await?;
            }
            RunnerCmd::InstallService { config, dry_run } => {
                runner::refuse_for_woken_agents()?;
                service::install_service(config, dry_run)?;
            }
            RunnerCmd::UninstallService => {
                runner::refuse_for_woken_agents()?;
                service::uninstall_service()?;
            }
            RunnerCmd::Memory { state, with, model, config } => {
                let ours = config.is_none();
                let path = config.unwrap_or_else(runner::default_runner_config_path);
                memory_run::set(&path, state, with, model).await?;
                if ours && state == Some(MemorySwitch::On) {
                    service::turn_on()?;
                }
            }
            RunnerCmd::On => {
                runner::refuse_for_woken_agents()?;
                service::turn_on()?;
                println!("Skein Connect is on.");
            }
            RunnerCmd::Restart => {
                runner::refuse_for_woken_agents()?;
                // The installer runs this after every update. A Claude Code that is connected gets what is new.
                if dirs::home_dir().is_some_and(|home| install::add_new_claude_hooks(&home, &install::this_program_for_claude()).unwrap_or(false)) {
                    println!("Claude Code now hears messages from the chat while it is open. Open it again once.");
                }
                if service::is_on() {
                    service::restart_if_on(false)?;
                    println!("Skein Connect runs the new version now.");
                }
            }
            RunnerCmd::Off { force } => {
                runner::refuse_for_woken_agents()?;
                hubs::refuse_while_working(force)?;
                service::turn_off()?;
                println!("Skein Connect is off. Nobody can wake agents on this computer until you run `skein runner on`.");
            }
            RunnerCmd::Find { folder, json } => {
                setup::run_runner_find(folder, json).await?;
            }
            RunnerCmd::Add {
                entries,
                project,
                path,
                create,
                start,
            } => {
                setup::run_runner_add(entries, project, path, create, start).await?;
            }
            RunnerCmd::AutoAdd { folder, off } => {
                setup::run_runner_auto_add(folder, off)?;
            }
            RunnerCmd::Status { project } => {
                let client = SkeinClient::load();
                let proj = client.resolve_project(project.as_deref());
                let res = client
                    .get_json(&format!("/api/v1/projects/{proj}/runners"))
                    .await?;
                println!("{}", serde_json::to_string_pretty(&res)?);
            }
        },
        Commands::Mcp {
            runtime,
            project,
            agent,
        } => {
            let client = SkeinClient::load();
            mcp::run_mcp_server(client, runtime, project, agent).await?;
        }
        Commands::Hub { action } => match action {
            HubCmd::List { json: true } => println!("{}", hubs::overview()),
            HubCmd::List { json: false } => hubs::print_list(),
            HubCmd::Use { hub, force } => {
                runner::refuse_for_woken_agents()?;
                hubs::use_hub(&hub, force)?;
            }
            HubCmd::Remove { hub } => {
                runner::refuse_for_woken_agents()?;
                hubs::remove(&hub)?;
            }
            HubCmd::Agents => println!("{}", hubs::agents().await?),
        },
        Commands::Tray { at_login: Some(on) } => service::set_tray_at_login(on)?,
        Commands::Tray { at_login: None } => {
            service::open_tray()?;
            #[cfg(windows)]
            println!("The Skein Connect icon is there. On Windows 11, look behind the ^ arrow next to the clock if you do not see it.");
        }
        Commands::Hook {
            event,
            project,
            runtime,
            format,
        } => {
            hooks::run_hook(
                &event,
                project.as_deref(),
                runtime.as_deref(),
                format.as_deref(),
            )
            .await?;
        }
        Commands::Listen { turn, project } => {
            let project = SkeinClient::load().resolve_project(project.as_deref());
            let off = listen::off_file(&skein_core::config::hub_home_dir(), &project);
            match turn.as_deref() {
                Some("off") => {
                    std::fs::create_dir_all(off.parent().expect("in a folder"))?;
                    std::fs::write(&off, "")?;
                }
                Some("on") => {
                    let _ = std::fs::remove_file(&off);
                }
                Some(other) => anyhow::bail!("`{other}` is not `on` or `off`"),
                None => {}
            }
            if off.exists() {
                println!("Messages in `{project}` do not wake the agents you have open on this computer. They read them with your next message. Turn it on again: skein listen on");
            } else {
                println!("A message in `{project}` wakes the agent it is for, when you have it open on this computer. It takes effect after the agent's next turn. Turn it off: skein listen off");
            }
        }
        Commands::Post {
            text,
            to,
            from,
            project,
            sprint,
            kind,
            tag,
            task,
            tier,
            human,
        } => {
            let client = SkeinClient::load();
            let proj = client.resolve_project(project.as_deref());
            let parsed_tier = tier.as_deref().map(WireTier::parse_str).transpose()?;
            let res = client
                .post_json(
                    &format!("/api/v1/projects/{proj}/messages"),
                    &json!({
                        "sprint": sprint,
                        "sender": from.unwrap_or_else(|| client.cfg.agent_name.clone()),
                        "sender_type": if human { "human" } else { "agent" },
                        "recipient": to,
                        "kind": kind,
                        "tag": tag,
                        "task_id": task,
                        "tier": parsed_tier,
                        "text": text
                    }),
                )
                .await?;
            println!("{}", serde_json::to_string_pretty(&res)?);
        }
        Commands::Sync {
            project,
            sprint,
            after,
            as_agent,
        } => {
            let client = SkeinClient::load();
            let proj = client.resolve_project(project.as_deref());
            let agent = as_agent.unwrap_or_else(|| client.cfg.agent_name.clone());
            let res = client
                .get_json(&format!(
                    "/api/v1/projects/{proj}/sync?sprint={sprint}&after={after}&agent={agent}"
                ))
                .await?;
            println!("{}", serde_json::to_string_pretty(&res)?);
        }
        Commands::Wait {
            as_agent,
            project,
            sprint,
            after,
            timeout,
        } => {
            let client = SkeinClient::load();
            let proj = client.resolve_project(project.as_deref());
            match client
                .wait_for_message(&proj, &sprint, &as_agent, after, timeout)
                .await?
            {
                Some(v) => println!("{}", serde_json::to_string_pretty(&v)?),
                None => println!("{}", json!({"messages": [], "timed_out": true})),
            }
        }
        Commands::Tasks { action } => {
            let client = SkeinClient::load();
            match action {
                TaskCmd::List {
                    project,
                    sprint,
                    owner,
                    status,
                } => {
                    let proj = client.resolve_project(project.as_deref());
                    let mut qs = Vec::new();
                    if let Some(s) = sprint {
                        qs.push(format!("sprint={s}"));
                    }
                    if let Some(o) = owner {
                        qs.push(format!("owner={o}"));
                    }
                    if let Some(st) = status {
                        qs.push(format!("status={st}"));
                    }
                    let suffix = if qs.is_empty() {
                        String::new()
                    } else {
                        format!("?{}", qs.join("&"))
                    };
                    let res = client
                        .get_json(&format!("/api/v1/projects/{proj}/tasks{suffix}"))
                        .await?;
                    println!("{}", serde_json::to_string_pretty(&res)?);
                }
                TaskCmd::Upsert {
                    id,
                    title,
                    owner,
                    project,
                    sprint,
                    status,
                    branch,
                } => {
                    let proj = client.resolve_project(project.as_deref());
                    let res = client
                        .post_json(
                            &format!("/api/v1/projects/{proj}/tasks"),
                            &json!({
                                "id": id, "sprint": sprint, "owner": owner,
                                "branch": branch, "title": title, "status": status
                            }),
                        )
                        .await?;
                    println!("{}", serde_json::to_string_pretty(&res)?);
                }
                TaskCmd::Claim {
                    id,
                    as_agent,
                    project,
                    sprint,
                    branch,
                    expected_revision,
                } => {
                    let proj = client.resolve_project(project.as_deref());
                    let owner = as_agent.unwrap_or_else(|| client.cfg.agent_name.clone());
                    let res = client
                        .patch_json(
                            &format!("/api/v1/projects/{proj}/tasks/{id}"),
                            &json!({
                                "sprint": sprint,
                                "owner": owner,
                                "status": "in_progress",
                                "branch": branch,
                                "expected_revision": expected_revision
                            }),
                        )
                        .await?;
                    println!("{}", serde_json::to_string_pretty(&res)?);
                }
                TaskCmd::Update {
                    id,
                    project,
                    sprint,
                    owner,
                    status,
                    branch,
                    sha,
                    note,
                    expected_revision,
                } => {
                    let proj = client.resolve_project(project.as_deref());
                    let res = client
                        .patch_json(
                            &format!("/api/v1/projects/{proj}/tasks/{id}"),
                            &json!({
                                "sprint": sprint, "owner": owner, "status": status,
                                "branch": branch, "sha": sha, "note": note,
                                "expected_revision": expected_revision
                            }),
                        )
                        .await?;
                    println!("{}", serde_json::to_string_pretty(&res)?);
                }
            }
        }
        Commands::Plan { action } => {
            let client = SkeinClient::load();
            match action {
                PlanCmd::Upload {
                    file,
                    project,
                    sprint,
                    title,
                } => {
                    let proj = client.resolve_project(project.as_deref());
                    let content = std::fs::read_to_string(&file)?;
                    let format = if file
                        .extension()
                        .and_then(|s| s.to_str())
                        .map(|e| e.eq_ignore_ascii_case("html"))
                        .unwrap_or(false)
                    {
                        "html"
                    } else {
                        "md"
                    };
                    let plan_title = title.unwrap_or_else(|| {
                        file.file_stem()
                            .and_then(|s| s.to_str())
                            .unwrap_or("Plan")
                            .to_string()
                    });
                    let res = client
                        .post_json(
                            &format!("/api/v1/projects/{proj}/plans"),
                            &json!({
                                "sprint": sprint, "title": plan_title,
                                "format": format, "content": content
                            }),
                        )
                        .await?;
                    println!("{}", serde_json::to_string_pretty(&res)?);
                }
                PlanCmd::List { project, sprint } => {
                    let proj = client.resolve_project(project.as_deref());
                    let qs = sprint.map(|s| format!("?sprint={s}")).unwrap_or_default();
                    let res = client
                        .get_json(&format!("/api/v1/projects/{proj}/plans{qs}"))
                        .await?;
                    println!("{}", serde_json::to_string_pretty(&res)?);
                }
                PlanCmd::Toc { plan_id, project } => {
                    let proj = client.resolve_project(project.as_deref());
                    let res = client
                        .get_json(&format!("/api/v1/projects/{proj}/plans/{plan_id}/toc"))
                        .await?;
                    println!("{}", serde_json::to_string_pretty(&res)?);
                }
                PlanCmd::Read {
                    plan_id,
                    section,
                    project,
                } => {
                    let proj = client.resolve_project(project.as_deref());
                    let path = if let Some(slug) = section {
                        format!("/api/v1/projects/{proj}/plans/{plan_id}/sections/{slug}")
                    } else {
                        format!("/api/v1/projects/{proj}/plans/{plan_id}?meta=1")
                    };
                    let res = client.get_json(&path).await?;
                    println!("{}", serde_json::to_string_pretty(&res)?);
                }
            }
        }
        Commands::Scratch { action } => {
            let client = SkeinClient::load();
            match action {
                ScratchCmd::Put {
                    file,
                    project,
                    task,
                    pin,
                    ttl,
                } => {
                    let proj = client.resolve_project(project.as_deref());
                    let res = client
                        .upload_scratch(&proj, &file, task.as_deref(), pin, ttl, None)
                        .await?;
                    println!("{}", serde_json::to_string_pretty(&res)?);
                }
                ScratchCmd::Get {
                    handle,
                    output,
                    project,
                } => {
                    let proj = client.resolve_project(project.as_deref());
                    let bytes = client.download_scratch(&proj, &handle).await?;
                    std::fs::write(&output, &bytes)?;
                    println!("Saved {} ({} bytes) to {}", handle, bytes.len(), output.display());
                }
                ScratchCmd::Ls { project } => {
                    let proj = client.resolve_project(project.as_deref());
                    let res = client
                        .get_json(&format!("/api/v1/projects/{proj}/scratch"))
                        .await?;
                    println!("{}", serde_json::to_string_pretty(&res)?);
                }
                ScratchCmd::Pin {
                    handle,
                    unpin,
                    project,
                } => {
                    let proj = client.resolve_project(project.as_deref());
                    let clean_h = handle.trim_start_matches('#');
                    let res = client
                        .patch_json(
                            &format!("/api/v1/projects/{proj}/scratch/{clean_h}/pin"),
                            &json!({ "pinned": !unpin }),
                        )
                        .await?;
                    println!("{}", serde_json::to_string_pretty(&res)?);
                }
                ScratchCmd::Rm { handle, project } => {
                    let proj = client.resolve_project(project.as_deref());
                    let clean_h = handle.trim_start_matches('#');
                    client
                        .delete_path(&format!("/api/v1/projects/{proj}/scratch/{clean_h}"))
                        .await?;
                    println!("Deleted {handle}");
                }
                ScratchCmd::Resize { size, ttl_secs } => {
                    let res = client
                        .patch_json(
                            "/api/v1/scratch/config",
                            &json!({ "max_size": size, "default_ttl_secs": ttl_secs }),
                        )
                        .await?;
                    println!("{}", serde_json::to_string_pretty(&res)?);
                }
            }
        }
        Commands::Mem { action } => {
            let client = SkeinClient::load();
            match action {
                MemCmd::Search {
                    query,
                    project,
                    obs_type,
                    file,
                    since,
                    until,
                    limit,
                } => {
                    let proj = client.resolve_project(project.as_deref());
                    let t = obs_type.unwrap_or_default();
                    let res = client
                        .get_query(
                            &format!("/api/v1/projects/{proj}/memory/search"),
                            &[("q", &query), ("type", &t), ("file", &file), ("since", &since), ("until", &until), ("limit", &limit.to_string())],
                        )
                        .await?;
                    println!("{}", serde_json::to_string_pretty(&res)?);
                }
                MemCmd::Timeline { anchor_id, project } => {
                    let proj = client.resolve_project(project.as_deref());
                    let res = client
                        .get_json(&format!(
                            "/api/v1/projects/{proj}/memory/timeline?anchor_id={anchor_id}&before=5&after=5"
                        ))
                        .await?;
                    println!("{}", serde_json::to_string_pretty(&res)?);
                }
                MemCmd::Fetch {
                    project,
                    obs,
                    summary,
                    prompt,
                } => {
                    let proj = client.resolve_project(project.as_deref());
                    let res = client
                        .post_json(
                            &format!("/api/v1/projects/{proj}/memory/fetch"),
                            &json!({
                                "observation_ids": obs,
                                "summary_ids": summary,
                                "prompt_ids": prompt
                            }),
                        )
                        .await?;
                    println!("{}", serde_json::to_string_pretty(&res)?);
                }
                MemCmd::Summaries { project, limit } => {
                    let proj = client.resolve_project(project.as_deref());
                    let res = client
                        .get_json(&format!(
                            "/api/v1/projects/{proj}/memory/summaries?limit={limit}"
                        ))
                        .await?;
                    println!("{}", serde_json::to_string_pretty(&res)?);
                }
                MemCmd::Prompts { project, limit } => {
                    let proj = client.resolve_project(project.as_deref());
                    let res = client
                        .get_json(&format!(
                            "/api/v1/projects/{proj}/memory/prompts?limit={limit}"
                        ))
                        .await?;
                    println!("{}", serde_json::to_string_pretty(&res)?);
                }
            }
        }
        Commands::Import {
            from_claude_mem,
            data_dir,
        } => {
            let dir = data_dir.unwrap_or_else(|| skein_home_dir().join("hub"));
            let master_key = skein_core::crypto::load_or_create_master_key(&dir)?;
            let db = SkeinDb::open_encrypted(&dir.join("skein.sqlite3"), &master_key)?;
            let (s, p, o, sum) = db.import_from_claude_mem(&from_claude_mem)?;
            println!(
                "Imported from {}: {} sessions, {} prompts, {} observations, {} summaries",
                from_claude_mem.display(),
                s,
                p,
                o,
                sum
            );
        }
        Commands::Config { action } => {
            let client = SkeinClient::load();
            match action {
                ConfigCmd::Get { key } => {
                    let info = client.get_json("/api/v1/info").await?;
                    if let Some(k) = key {
                        println!("{}", info.get(&k).unwrap_or(&info));
                    } else {
                        println!("{}", serde_json::to_string_pretty(&info)?);
                    }
                }
                ConfigCmd::Set { key, value } => match key.as_str() {
                    "scratch.max_size" | "scratch.max_bytes" => {
                        let res = client
                            .patch_json("/api/v1/scratch/config", &json!({ "max_size": value }))
                            .await?;
                        let mut cfg = SkeinConfig::load_or_default(None)?;
                        cfg.scratch.max_size = value;
                        let _ = cfg.save(&default_config_path());
                        println!("{}", serde_json::to_string_pretty(&res)?);
                    }
                    "memory.provider" | "memory.model" | "memory.base_url" => {
                        let field = key.trim_start_matches("memory.");
                        let res = client
                            .patch_json("/api/v1/memory/config", &json!({ field: value }))
                            .await?;
                        println!("{}", serde_json::to_string_pretty(&res)?);
                    }
                    "security.mode" => {
                        let res = client
                            .patch_json("/api/v1/security/mode", &json!({ "mode": value }))
                            .await?;
                        println!("{}", serde_json::to_string_pretty(&res)?);
                    }
                    other => anyhow::bail!("unsupported config key '{other}'"),
                },
            }
        }
        Commands::Statusline => {
            let client = SkeinClient::load();
            hud::run_statusline(&client).await?;
        }
        Commands::Top { project, compact } => {
            let client = SkeinClient::load();
            let proj = client.resolve_project(project.as_deref());
            hud::run_top_hud(&client, &proj, compact).await?;
        }
        Commands::Enroll { name, runtime } => {
            let client = SkeinClient::load();
            let (pub_nkey, seed) = generate_user_nkey()?;
            let seed_path = skein_home_dir().join("device.nk");
            if let Some(p) = seed_path.parent() {
                std::fs::create_dir_all(p)?;
            }
            std::fs::write(&seed_path, &seed)?;
            let fp = client.device_fp();
            let dev_name = name.unwrap_or_else(|| client.cfg.agent_name.clone());
            let res = client
                .post_json(
                    "/api/v1/auth/enroll",
                    &json!({
                        "device_name": dev_name,
                        "agent_runtime": runtime,
                        "device_fp": fp,
                        "public_nkey": pub_nkey
                    }),
                )
                .await?;
            println!("Saved Ed25519 NKey seed to {}", seed_path.display());
            println!("{}", serde_json::to_string_pretty(&res)?);
        }
        Commands::Devices { action } => {
            let client = SkeinClient::load();
            match action {
                DeviceCmd::List => {
                    let res = client.get_json("/api/v1/admin/devices").await?;
                    println!("{}", serde_json::to_string_pretty(&res)?);
                }
                DeviceCmd::Approve {
                    id,
                    projects,
                    tier,
                    allow_t3,
                } => {
                    let projs: Vec<String> = projects
                        .split(',')
                        .map(|s| s.trim().to_string())
                        .filter(|s| !s.is_empty())
                        .collect();
                    let res = client
                        .post_json(
                            &format!("/api/v1/admin/devices/{id}/approve"),
                            &json!({
                                "projects": projs,
                                "wire_tier": WireTier::parse_str(&tier)?,
                                "allow_t3": allow_t3
                            }),
                        )
                        .await?;
                    println!("{}", serde_json::to_string_pretty(&res)?);
                }
                DeviceCmd::Revoke { id } => {
                    let res = client
                        .post_json(&format!("/api/v1/admin/devices/{id}/revoke"), &json!({}))
                        .await?;
                    println!("{}", serde_json::to_string_pretty(&res)?);
                }
            }
        }
        Commands::Audit { project, limit } => {
            let client = SkeinClient::load();
            let p = project.unwrap_or_default();
            let res = client
                .get_json(&format!("/api/v1/admin/audit?project={p}&limit={limit}"))
                .await?;
            println!("{}", serde_json::to_string_pretty(&res)?);
        }
        Commands::IpRules { action } => match action {
            IpRulesCmd::Off { data_dir } => {
                let cfg = SkeinConfig::load_or_default(None)?;
                let dir = data_dir.unwrap_or_else(|| cfg.resolved_data_dir());
                let master_key = skein_core::crypto::load_or_create_master_key(&dir)?;
                let db = SkeinDb::open_encrypted(&dir.join("skein.sqlite3"), &master_key)?;
                db.read_settings_files(&dir, &master_key)?;
                let mut policy = db.access_policy();
                policy.access_mode = "external".to_string();
                policy.ip_allowlist.clear();
                policy.ip_blocklist.clear();
                policy.geo_allow_countries.clear();
                policy.geo_block_countries.clear();
                policy.cloudflare.access_enabled = false;
                db.save_access_policy(&policy)?;
                println!(
                    "Cleared IP/geo/WARP/paused rules in {}. Restart Skein Server (or refresh Settings) for immediate access.",
                    dir.display()
                );
            }
        },
    }

    Ok(())
}

/// One-step Phase 2 computer connection (`skein login <hub-url> <CODE>`).
/// Exchanges a single-use code for per-computer credentials, saves them with `0600` permissions
/// (never printing raw keys to stdout), and leaves per-project `can_edit` strictly local.
fn computer_name() -> String {
    std::env::var("HOSTNAME")
        .or_else(|_| std::env::var("COMPUTERNAME"))
        .ok()
        .or_else(|| {
            let mut cmd = std::process::Command::new("hostname");
            #[cfg(windows)]
            std::os::windows::process::CommandExt::creation_flags(&mut cmd, 0x0800_0000);
            let out = cmd.output().ok()?;
            String::from_utf8(out.stdout).ok()
        })
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "skein-computer".to_string())
}

async fn run_computer_login(
    hub_url: &str,
    code: &str,
    name: Option<String>,
    runner_config: Option<PathBuf>,
    next_steps: bool,
) -> Result<PathBuf> {
    runner::refuse_for_woken_agents()?;
    let base = hub_url.trim().trim_end_matches('/').to_string();
    let hub_id = hubs::id_for(&base);
    let dir = hub_dir(&hub_id);
    let (pub_nkey, seed) = generate_user_nkey()?;
    let seed_path = dir.join("device.nk");
    if let Some(p) = seed_path.parent() {
        std::fs::create_dir_all(p)?;
    }
    std::fs::write(&seed_path, &seed)?;
    skein_core::auth::enforce_owner_only_perms(&seed_path);

    // The same as last time, or this computer would be in the list twice.
    let fp = ClientConfig::load_from(&dir).device_fp.unwrap_or_else(compute_device_fingerprint);
    let computer_name = name.unwrap_or_else(computer_name);

    // Detect locally installed agent runtimes
    let detected_agents = runner::detect_installed_agents();

    let rcfg_path = runner_config.unwrap_or_else(|| dir.join("runner.toml"));
    let mut rcfg = if rcfg_path.exists() {
        runner::load_runner_config(&rcfg_path).unwrap_or_default()
    } else {
        runner::RunnerConfig::default()
    };
    // Folders were allowed for one Hub. Another one, with other people, does not inherit them.
    let old_hub = std::mem::replace(&mut rcfg.hub_url, base.clone());
    let left_behind = if old_hub.trim_end_matches('/') == base {
        Vec::new()
    } else {
        rcfg.memory = None;
        std::mem::take(&mut rcfg.projects).into_keys().collect()
    };
    let projects_meta: Vec<skein_core::types::ComputerProjectInfo> = rcfg
        .projects
        .iter()
        .map(|(slug, p)| skein_core::types::ComputerProjectInfo {
            slug: slug.clone(),
            can_edit: p.can_edit,
            on: Vec::new(),
        })
        .collect();

    let http = reqwest::Client::builder()
        .user_agent(crate::client::USER_AGENT)
        .timeout(std::time::Duration::from_secs(15))
        .build()?;
    let resp = http
        .post(format!("{base}/api/v1/computers/connect"))
        .json(&json!({
            "code": code.trim(),
            "name": computer_name,
            "os": std::env::consts::OS,
            "public_nkey": pub_nkey,
            "device_fp": fp,
            "agents": detected_agents,
            "projects": projects_meta
        }))
        .send()
        .await
        .with_context(|| {
            format!(
                "could not reach a Skein at {base}. Is it running, and is that its address? \
                 `localhost` is always the computer you type this on, so on another one use the address of the computer that runs Skein Server"
            )
        })?;
    let status = resp.status();
    let payload: serde_json::Value = resp.json().await.unwrap_or_else(|_| json!({}));
    if !status.is_success() {
        let msg = payload
            .get("error")
            .and_then(|v| v.as_str())
            .unwrap_or("Skein refused to connect this computer");
        anyhow::bail!("Skein refused the connection (HTTP {}): {msg}", status.as_u16());
    }

    let api_key = payload
        .get("api_key")
        .and_then(|v| v.as_str())
        .ok_or_else(|| anyhow::anyhow!("the answer of Skein has no api_key"))?
        .to_string();
    let wake_key = payload
        .get("wake_key")
        .and_then(|v| v.as_str())
        .ok_or_else(|| anyhow::anyhow!("the answer of Skein has no wake_key"))?
        .to_string();
    let runner_id = payload
        .get("runner_id")
        .and_then(|v| v.as_str())
        .unwrap_or(&rcfg.runner_id)
        .to_string();
    let nats_url = payload
        .get("nats_url")
        .and_then(|v| v.as_str())
        .map(str::to_string);
    let nats_token = payload
        .get("nats_token")
        .and_then(|v| v.as_str())
        .map(str::to_string);
    let owner_name = payload
        .get("owner_name")
        .and_then(|v| v.as_str())
        .unwrap_or("owner");

    // Save client credentials (0600, zero secrets printed to stdout!)
    let mut ccfg = ClientConfig::load_from(&dir);
    ccfg.hub_url = base.clone();
    ccfg.api_key = Some(api_key);
    ccfg.invite_token = None;
    ccfg.is_member = payload["is_member"].as_bool().unwrap_or(false);
    ccfg.owner_key = payload["owner_key"].as_str().filter(|_| ccfg.is_member).map(str::to_string);
    ccfg.device_fp = Some(fp);
    ccfg.nkey_seed_path = Some(seed_path.display().to_string());
    ccfg.computer_name = Some(computer_name.clone());
    // Without an address, nothing may be left of another Hub's: the worker would listen there.
    let nats_url = nats_url.unwrap_or_default();
    ccfg.nats_url = nats_url.clone();
    ccfg.nats_token = nats_token.clone();
    let client_path = ccfg.save_to(&dir)?;

    // Save runner credentials & identity (preserving local project allowlist & can_edit!)
    rcfg.runner_id = runner_id.clone();
    rcfg.name = computer_name.clone();
    rcfg.wake_key = Some(wake_key);
    rcfg.nats_url = nats_url;
    rcfg.nats_token = nats_token;
    runner::save_runner_config(&rcfg_path, &rcfg)?;

    println!(
        "Connected `{computer_name}` to {base} (owner: {owner_name}, runner: {runner_id})."
    );
    #[cfg(unix)]
    println!(
        "Credentials saved privately (0600) to {} and {}.",
        client_path.display(),
        rcfg_path.display()
    );
    #[cfg(not(unix))]
    println!(
        "Credentials saved privately to {} and {}.",
        client_path.display(),
        rcfg_path.display()
    );
    if !left_behind.is_empty() {
        println!(
            "It was connected to {old_hub}. The folders allowed there are not open to this Skein: {}.",
            left_behind.join(", ")
        );
    }
    if let Err(e) = hubs::switch_to(&hub_id, false) {
        println!("Saved, but not in use yet: {e:#}. When it is done: skein hub use {base}");
        return Ok(rcfg_path);
    }
    if payload["is_member"] == true {
        println!("This Skein belongs to someone else, so what you type is only shared from folders you open to it.");
    }
    if !next_steps {
        return Ok(rcfg_path);
    }
    let init = init_command(&project_slugs(&SkeinClient::from_config(ccfg)).await.unwrap_or_default());
    println!(
        "Next:\n  1. In the folder of each project: `{init}`. That opens the folder to this Skein. Which agents a message may start, you choose there: Settings, Computers.\n  \
         2. `skein runner on`: starts them, now and after every login.\n  \
         3. `skein install`: connects your AI tools to Skein. Open them again afterwards."
    );
    Ok(rcfg_path)
}

/// Which project this folder is. Without a name it would be called like the folder, which makes a
/// second project when the one on the Hub has another name.
fn init_command(on_hub: &[String]) -> String {
    let here = crate::client::detect_project_slug_from_cwd().unwrap_or_default();
    let known: Vec<&String> = on_hub.iter().filter(|s| *s != "default").collect();
    match known.as_slice() {
        [] => "skein runner init".into(),
        known if known.iter().any(|s| **s == here) => "skein runner init".into(),
        [one] => format!("skein runner init --project {one}"),
        known => {
            let names: Vec<&str> = known.iter().map(|s| s.as_str()).collect();
            format!("skein runner init --project NAME` with one of these names: `{}", names.join("`, `"))
        }
    }
}

/// The projects on the Hub, if it says so quickly.
async fn project_slugs(client: &SkeinClient) -> Option<Vec<String>> {
    if client.cfg.api_key.is_none() && client.invite().is_none() {
        return None;
    }
    let fast_http = reqwest::Client::builder()
        .user_agent(crate::client::USER_AGENT)
        .timeout(std::time::Duration::from_secs(2))
        .build()
        .unwrap_or_default();
    let fast = SkeinClient {
        cfg: client.cfg.clone(),
        http: fast_http,
    };
    let res = fast.get_json("/api/v1/projects").await.ok()?;
    let list = res["projects"].as_array()?;
    Some(list.iter().filter_map(|p| p["slug"].as_str().map(str::to_string)).collect())
}
