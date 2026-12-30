//! `skein runner install-service`: starts the outbound runner at login, as the logged-in user.
//! It must run in the user's own session: that is where the agent CLIs are signed in.
//! Also the on/off switch, what the worker tells the tray icon, and the icon's own start at login.

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use crate::runner::{default_runner_config_path, load_runner_config};
use skein_core::config::skein_home_dir;
use skein_core::security::sha256_hex;

/// A second Skein folder on one computer (`SKEIN_HOME`) has a service of its own.
fn suffix() -> String {
    let home = skein_home_dir();
    if dirs::home_dir().is_some_and(|h| h.join(".skein") == home) {
        return String::new();
    }
    format!("-{}", &sha256_hex(home.display().to_string().as_bytes())[..8])
}

fn launchd_label() -> String {
    format!("dev.skein.runner{}", suffix())
}

fn systemd_unit_name() -> String {
    format!("skein-runner{}.service", suffix())
}

fn windows_task() -> String {
    format!("Skein Runner{}", suffix())
}

struct ServiceSpec {
    exe: String,
    /// Only when asked for. Without it the worker follows the Hub in use.
    config: Option<String>,
    log: String,
    /// Services start with a bare PATH, which would hide `claude`, `codex` and `agy`.
    env: Vec<(&'static str, String)>,
    user: String,
}

fn xml(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

fn launchd_plist(s: &ServiceSpec) -> String {
    let env: String = s
        .env
        .iter()
        .map(|(k, v)| format!("    <key>{k}</key><string>{}</string>\n", xml(v)))
        .collect();
    let (exe, log, label) = (xml(&s.exe), xml(&s.log), launchd_label());
    let config: String = s
        .config
        .iter()
        .map(|c| format!("    <string>--config</string>\n    <string>{}</string>\n", xml(c)))
        .collect();
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key><string>{label}</string>
  <key>ProgramArguments</key>
  <array>
    <string>{exe}</string>
    <string>runner</string>
    <string>start</string>
{config}  </array>
  <key>EnvironmentVariables</key>
  <dict>
{env}  </dict>
  <key>RunAtLoad</key><true/>
  <key>KeepAlive</key><dict><key>SuccessfulExit</key><false/></dict>
  <key>ThrottleInterval</key><integer>30</integer>
  <key>StandardOutPath</key><string>{log}</string>
  <key>StandardErrorPath</key><string>{log}</string>
</dict>
</plist>
"#
    )
}

fn systemd_unit(s: &ServiceSpec) -> String {
    // systemd expands % everywhere, and $ in ExecStart only.
    let quote = |v: &str| format!("\"{}\"", v.replace('\\', "\\\\").replace('"', "\\\"").replace('%', "%%"));
    let arg = |v: &str| quote(v).replace('$', "$$");
    let env: String = s.env.iter().map(|(k, v)| format!("Environment={}\n", quote(&format!("{k}={v}")))).collect();
    format!(
        "[Unit]\nDescription=Skein outbound runner\n\n\
         [Service]\nExecStart={} runner start{}\n{env}Restart=on-failure\nRestartSec=30\n\n\
         [Install]\nWantedBy=default.target\n",
        arg(&s.exe),
        s.config.iter().map(|c| format!(" --config {}", arg(c))).collect::<String>()
    )
}

fn windows_task_xml(s: &ServiceSpec) -> String {
    let ps = |v: &str| format!("'{}'", v.replace('\'', "''").replace('"', ""));
    let env_prefix: String = s
        .env
        .iter()
        .filter(|(_, v)| !v.is_empty())
        .map(|(k, v)| match *k {
            // What is installed later is only in the PATH of that day.
            "PATH" => format!("$env:PATH+={}; ", ps(&format!(";{v}"))),
            k => format!("$env:{k}={}; ", ps(v)),
        })
        .collect();
    // PowerShell only hides the console window, which would otherwise stay open all day.
    let args = format!(
        "-NoProfile -WindowStyle Hidden -Command \"{env_prefix}& {} runner start{}\"",
        ps(&s.exe),
        s.config.iter().map(|c| format!(" --config {}", ps(c))).collect::<String>()
    );
    let (user, args) = (xml(&s.user), xml(&args));
    format!(
        r#"<?xml version="1.0" encoding="UTF-16"?>
<Task version="1.2" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <RegistrationInfo><Description>Skein outbound runner</Description></RegistrationInfo>
  <Triggers><LogonTrigger><Enabled>true</Enabled><UserId>{user}</UserId></LogonTrigger></Triggers>
  <Principals>
    <Principal id="Author">
      <UserId>{user}</UserId>
      <LogonType>InteractiveToken</LogonType>
      <RunLevel>LeastPrivilege</RunLevel>
    </Principal>
  </Principals>
  <Settings>
    <MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>
    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>
    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>
    <ExecutionTimeLimit>PT0S</ExecutionTimeLimit>
    <RestartOnFailure><Interval>PT1M</Interval><Count>999</Count></RestartOnFailure>
  </Settings>
  <Actions Context="Author">
    <Exec><Command>powershell.exe</Command><Arguments>{args}</Arguments></Exec>
  </Actions>
</Task>
"#
    )
}

/// Where the service definition lives, and its content, on this OS.
fn service_file(s: &ServiceSpec) -> Result<(PathBuf, String)> {
    let home = dirs::home_dir().context("cannot find your home folder")?;
    match std::env::consts::OS {
        "macos" => Ok((
            home.join("Library/LaunchAgents").join(format!("{}.plist", launchd_label())),
            launchd_plist(s),
        )),
        "linux" => Ok((
            dirs::config_dir()
                .unwrap_or_else(|| home.join(".config"))
                .join("systemd/user")
                .join(systemd_unit_name()),
            systemd_unit(s),
        )),
        "windows" => Ok((skein_home_dir().join("runner-task.xml"), windows_task_xml(s))),
        os => bail!("install-service does not support {os}; run `skein runner start` instead"),
    }
}

fn run(program: &str, args: &[&str]) -> Result<()> {
    let out = Command::new(program)
        .args(args)
        .output()
        .with_context(|| format!("running {program}"))?;
    if !out.status.success() {
        let text = [out.stderr, out.stdout].concat();
        bail!("`{program} {}` failed: {}", args.join(" "), String::from_utf8_lossy(&text).trim());
    }
    Ok(())
}

fn launchd_domain() -> Result<String> {
    let out = Command::new("id").arg("-u").output()?;
    Ok(format!("gui/{}", String::from_utf8_lossy(&out.stdout).trim()))
}

fn launchd_target() -> Result<String> {
    Ok(format!("{}/{}", launchd_domain()?, launchd_label()))
}

fn definition() -> Result<PathBuf> {
    let nothing = ServiceSpec { exe: String::new(), config: None, log: String::new(), env: vec![], user: String::new() };
    Ok(service_file(&nothing)?.0)
}

pub fn is_installed() -> bool {
    definition().is_ok_and(|p| p.exists())
}

/// On: it runs now and starts again at the next login.
pub fn is_on() -> bool {
    is_installed()
        && match std::env::consts::OS {
            "macos" => launchd_target().is_ok_and(|t| run("launchctl", &["print", &t]).is_ok()),
            "linux" => run("systemctl", &["--user", "is-enabled", &systemd_unit_name()]).is_ok(),
            // The words of schtasks depend on the language of Windows, its XML does not.
            _ => Command::new("schtasks").args(["/Query", "/XML", "/TN", &windows_task()]).output().is_ok_and(|o| {
                o.status.success() && !String::from_utf8_lossy(&o.stdout).replace('\0', "").contains("<Enabled>false</Enabled>")
            }),
        }
}

/// Stops it until `start`, and waits until it is gone: a new one may not start next to it.
pub fn stop() -> Result<()> {
    match std::env::consts::OS {
        "macos" => {
            let target = launchd_target()?;
            let asked = run("launchctl", &["bootout", &target]);
            let since = Instant::now();
            while run("launchctl", &["print", &target]).is_ok() {
                if since.elapsed() > Duration::from_secs(20) {
                    asked?;
                    bail!("the worker does not stop");
                }
                std::thread::sleep(Duration::from_millis(100));
            }
            Ok(())
        }
        "linux" => run("systemctl", &["--user", "stop", &systemd_unit_name()]),
        _ => {
            let worker_pid = raw_worker_pid();
            let _ = run("schtasks", &["/End", "/TN", &windows_task()]);
            // Ending the task ends the PowerShell around the worker, not always the worker itself.
            if let Some(pid) = worker_pid {
                // Windows gives numbers out again, so an old one may be somebody else's program by now.
                let _ = run("taskkill", &["/T", "/F", "/FI", &format!("PID eq {pid}"), "/FI", "IMAGENAME eq skein.exe"]);
            }
            forget_worker_state();
            Ok(())
        }
    }
}

pub fn start() -> Result<()> {
    match std::env::consts::OS {
        "macos" => run("launchctl", &["bootstrap", &launchd_domain()?, &definition()?.display().to_string()]),
        "linux" => run("systemctl", &["--user", "start", &systemd_unit_name()]),
        _ => run("schtasks", &["/Run", "/TN", &windows_task()]),
    }
}

/// Off stays off, also after the next login.
pub fn turn_off() -> Result<()> {
    if !is_on() {
        if worker_state().is_some() {
            bail!("the worker was started in a terminal window. Stop it there with Ctrl+C");
        }
        return Ok(());
    }
    stop()?;
    match std::env::consts::OS {
        "macos" => run("launchctl", &["disable", &launchd_target()?]),
        "linux" => run("systemctl", &["--user", "disable", &systemd_unit_name()]),
        _ => run("schtasks", &["/Change", "/DISABLE", "/TN", &windows_task()]),
    }
}

pub fn turn_on() -> Result<()> {
    if !is_installed() {
        return install_service(None, false);
    }
    if is_on() {
        // Somebody may have ended the process by hand.
        return if worker_state().is_some() { Ok(()) } else { stop().and_then(|()| start()) };
    }
    match std::env::consts::OS {
        "macos" => run("launchctl", &["enable", &launchd_target()?])?,
        "linux" => run("systemctl", &["--user", "enable", &systemd_unit_name()])?,
        _ => run("schtasks", &["/Change", "/ENABLE", "/TN", &windows_task()])?,
    }
    start()
}

/// The worker reads its folders and its key once, when it starts.
pub fn restart_if_on(force: bool) -> Result<()> {
    if !is_on() {
        return Ok(());
    }
    crate::hubs::refuse_while_working(force)?;
    stop()?;
    start()
}

/// What the worker says about itself. A file, because the tray icon only has to read it.
#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct WorkerState {
    pub pid: u32,
    pub hub: String,
    pub connected: bool,
    /// `refused`: the Hub does not accept this computer. `unreachable`: it does not answer.
    pub problem: Option<String>,
    pub agents: Vec<WorkerAgent>,
    pub updated_at: i64,
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct WorkerAgent {
    pub project: String,
    pub agent: String,
    /// Or it only waits for the next message.
    pub working: bool,
}

pub const STATE_EVERY_SECS: i64 = 10;

fn worker_state_path() -> PathBuf {
    skein_home_dir().join("worker.json")
}

pub fn save_worker_state(state: &WorkerState) -> Result<()> {
    let path = worker_state_path();
    let tmp = path.with_extension("new");
    std::fs::write(&tmp, serde_json::to_vec(state)?)?;
    skein_core::auth::enforce_owner_only_perms(&tmp);
    Ok(std::fs::rename(&tmp, &path)?)
}

pub fn forget_worker_state() {
    let _ = std::fs::remove_file(worker_state_path());
}

/// None when no worker runs. One that crashed leaves its last words, which are too old then.
pub fn worker_state() -> Option<WorkerState> {
    let state: WorkerState = serde_json::from_slice(&std::fs::read(worker_state_path()).ok()?).ok()?;
    let age = chrono::Utc::now().timestamp() - state.updated_at;
    (age < 3 * STATE_EVERY_SECS).then_some(state)
}

/// Reads the PID from `worker.json` without the freshness cutoff, so `stop()` can still terminate
/// a slow-to-start or temporarily stalled worker process on Windows.
fn raw_worker_pid() -> Option<u32> {
    let state: WorkerState = serde_json::from_slice(&std::fs::read(worker_state_path()).ok()?).ok()?;
    (state.pid > 0).then_some(state.pid)
}

/// An app on this computer that is connected through `skein mcp`.
#[derive(Serialize, Deserialize)]
pub struct OpenApp {
    pub agent: String,
    pub project: String,
    pub hub: String,
    updated_at: i64,
}

fn apps_dir() -> PathBuf {
    skein_home_dir().join("apps")
}

/// Every app has its own file, so that nobody has to wait for anybody.
pub fn save_open_app(agent: &str, project: &str, hub: &str) {
    let app = OpenApp {
        agent: agent.into(),
        project: project.into(),
        hub: hub.into(),
        updated_at: chrono::Utc::now().timestamp(),
    };
    let _ = std::fs::create_dir_all(apps_dir());
    let _ = std::fs::write(
        apps_dir().join(std::process::id().to_string()),
        serde_json::to_vec(&app).unwrap_or_default(),
    );
}

pub fn forget_open_app() {
    let _ = std::fs::remove_file(apps_dir().join(std::process::id().to_string()));
}

/// They report every 15 seconds. One that was killed is forgotten after three times that.
pub fn open_apps() -> Vec<OpenApp> {
    let now = chrono::Utc::now().timestamp();
    let mut apps = Vec::new();
    for file in std::fs::read_dir(apps_dir()).into_iter().flatten().flatten() {
        let app = std::fs::read(file.path()).ok().and_then(|b| serde_json::from_slice::<OpenApp>(&b).ok());
        match app {
            Some(app) if now - app.updated_at <= 45 => apps.push(app),
            Some(_) => drop(std::fs::remove_file(file.path())),
            None => {} // being written right now
        }
    }
    apps
}

/// The program with the icon, next to this one. Servers do not have it.
fn tray_exe() -> Result<PathBuf> {
    let here = std::env::current_exe()?;
    let name = format!("skein-tray{}", std::env::consts::EXE_SUFFIX);
    let mut exe = here.with_file_name(&name);
    if !exe.exists() {
        exe = here.canonicalize()?.with_file_name(&name); // Homebrew and winget only put a link on the PATH
    }
    if !exe.exists() {
        bail!("{} is missing. It is part of the Skein download for Mac, Windows and Linux", exe.display());
    }
    Ok(exe)
}

const RUN_KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";

fn tray_login_file() -> Option<PathBuf> {
    match std::env::consts::OS {
        "macos" => Some(dirs::home_dir()?.join(format!("Library/LaunchAgents/dev.skein.tray{}.plist", suffix()))),
        "linux" => Some(dirs::config_dir()?.join(format!("autostart/skein-tray{}.desktop", suffix()))),
        _ => None,
    }
}

pub fn tray_at_login() -> bool {
    match tray_login_file() {
        Some(f) => f.exists(),
        None => run("reg", &["query", RUN_KEY, "/v", &format!("Skein{}", suffix())]).is_ok(),
    }
}

/// Like the worker, the icon needs `SKEIN_HOME`, and `claude` on the PATH when it sets the worker up.
fn desktop_entry(exe: &str, env: &[(&str, String)]) -> String {
    // Escaped once inside the quotes and once more as a value of the file, as the Desktop Entry spec asks.
    let arg = |v: &str| {
        let quoted = ['\\', '"', '`', '$'].iter().fold(v.to_string(), |v, c| v.replace(*c, &format!("\\{c}")));
        format!("\"{}\"", quoted.replace('\\', "\\\\").replace('%', "%%"))
    };
    let env: String = env.iter().map(|(k, v)| format!("{} ", arg(&format!("{k}={v}")))).collect();
    format!("[Desktop Entry]\nType=Application\nName=Skein\nExec=/usr/bin/env {env}{}\nTerminal=false\n", arg(exe))
}

fn custom_skein_home() -> Option<PathBuf> {
    (!suffix().is_empty()).then(skein_home_dir)
}

fn windows_tray_run_value(exe: &Path, custom_home: Option<&Path>) -> String {
    match custom_home {
        Some(home) => format!("\"{}\" --home \"{}\"", exe.display(), home.display()),
        None => format!("\"{}\"", exe.display()),
    }
}

pub fn set_tray_at_login(on: bool) -> Result<()> {
    let name = format!("Skein{}", suffix());
    let custom_home = custom_skein_home();
    let Some(file) = tray_login_file() else {
        if on {
            let exe = windows_tray_run_value(&tray_exe()?, custom_home.as_deref());
            return run("reg", &["add", RUN_KEY, "/v", &name, "/t", "REG_SZ", "/d", &exe, "/f"]);
        }
        return if tray_at_login() { run("reg", &["delete", RUN_KEY, "/v", &name, "/f"]) } else { Ok(()) };
    };
    if !on {
        return match std::fs::remove_file(&file) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.into()),
            _ => Ok(()),
        };
    }
    let exe = tray_exe()?.display().to_string();
    let text = if cfg!(target_os = "macos") {
        // With the PATH of now: the icon may later have to set up the worker, which needs `claude` on it.
        let env: String = service_env().iter().map(|(k, v)| format!("<key>{k}</key><string>{}</string>", xml(v))).collect();
        format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<plist version=\"1.0\"><dict>\n\
             <key>Label</key><string>dev.skein.tray{}</string>\n\
             <key>ProgramArguments</key><array><string>{}</string></array>\n\
             <key>EnvironmentVariables</key><dict>{env}</dict>\n\
             <key>RunAtLoad</key><true/>\n<key>LimitLoadToSessionType</key><string>Aqua</string>\n\
             </dict></plist>\n",
            suffix(),
            xml(&exe)
        )
    } else {
        desktop_entry(&exe, &service_env())
    };
    std::fs::create_dir_all(file.parent().unwrap_or(Path::new(".")))?;
    Ok(std::fs::write(&file, text)?)
}

/// Shows the icon, and lets go of it: closing this terminal must not close the icon,
/// and piped commands like `skein login ... | Out-Null` on Windows must not wait on it.
pub fn open_tray() -> Result<()> {
    use std::process::Stdio;
    let mut cmd = Command::new(tray_exe()?);
    cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut cmd, 0);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // CREATE_NEW_PROCESS_GROUP | DETACHED_PROCESS
        cmd.creation_flags(0x0000_0208);
        spawn_without_inheriting_std_handles(&mut cmd)
    }
    #[cfg(not(windows))]
    {
        cmd.spawn()?;
        Ok(())
    }
}

/// On Windows, `CreateProcessW` with redirected stdio passes `bInheritHandles = TRUE`, so any
/// inheritable parent pipe (such as PowerShell's `| Out-Null`) would otherwise be inherited by the
/// long-lived tray process. Temporarily clear `HANDLE_FLAG_INHERIT` on our own standard handles
/// around `spawn()` and restore them immediately after.
#[cfg(windows)]
fn spawn_without_inheriting_std_handles(cmd: &mut Command) -> Result<()> {
    const HANDLE_FLAG_INHERIT: u32 = 0x0000_0001;
    const STD_HANDLES: [u32; 3] = [0xFFFF_FFF6, 0xFFFF_FFF5, 0xFFFF_FFF4]; // stdin, stdout, stderr
    extern "system" {
        fn GetStdHandle(n_std_handle: u32) -> isize;
        fn GetHandleInformation(h_object: isize, lpdw_flags: *mut u32) -> i32;
        fn SetHandleInformation(h_object: isize, dw_mask: u32, dw_flags: u32) -> i32;
    }

    let mut saved: Vec<(isize, u32)> = Vec::new();
    for id in STD_HANDLES {
        unsafe {
            let h = GetStdHandle(id);
            if h != 0 && h != -1 {
                let mut flags: u32 = 0;
                if GetHandleInformation(h, &mut flags) != 0
                    && (flags & HANDLE_FLAG_INHERIT) != 0
                    && SetHandleInformation(h, HANDLE_FLAG_INHERIT, 0) != 0
                {
                    saved.push((h, flags));
                }
            }
        }
    }
    let spawned = cmd.spawn();
    for (h, flags) in saved {
        unsafe {
            let _ = SetHandleInformation(h, HANDLE_FLAG_INHERIT, flags & HANDLE_FLAG_INHERIT);
        }
    }
    spawned?;
    Ok(())
}

fn service_env() -> Vec<(&'static str, String)> {
    ["PATH", "SKEIN_HOME"].into_iter().filter_map(|k| std::env::var(k).ok().map(|v| (k, v))).collect()
}

pub fn install_service(config: Option<PathBuf>, dry_run: bool) -> Result<()> {
    let spec = ServiceSpec {
        exe: std::env::current_exe()?.display().to_string(),
        config: config.as_ref().map(std::path::absolute).transpose()?.map(|c| c.display().to_string()),
        log: skein_home_dir().join("runner.log").display().to_string(),
        env: service_env(),
        user: format!(
            "{}\\{}",
            std::env::var("USERDOMAIN").unwrap_or_default(),
            std::env::var("USERNAME").unwrap_or_default()
        ),
    };
    let config = config.unwrap_or_else(default_runner_config_path);
    let (path, text) = service_file(&spec)?;
    if dry_run {
        println!("# {}\n{text}", path.display());
        return Ok(());
    }
    // A service with a broken allowlist would only fail again and again out of sight.
    let cfg = load_runner_config(&config)
        .context("set up the allowlist first: skein runner init --project <slug> --path <folder>")?;
    if cfg.projects.is_empty() && cfg.memory.is_none() {
        bail!("{} allows no projects yet; run `skein runner init` first", config.display());
    }

    std::fs::create_dir_all(skein_home_dir())?;
    std::fs::create_dir_all(path.parent().unwrap_or(Path::new(".")))?;
    if is_on() {
        crate::hubs::refuse_while_working(false)?;
        stop()?;
    }
    // schtasks only accepts the UTF-16 that the XML header declares.
    let bytes = if cfg!(windows) {
        "\u{feff}".encode_utf16().chain(text.encode_utf16()).flat_map(u16::to_le_bytes).collect()
    } else {
        text.into_bytes()
    };
    std::fs::write(&path, bytes)?;
    let file = path.display().to_string();
    match std::env::consts::OS {
        "macos" => {
            // Switched off once, launchd would refuse it for good.
            run("launchctl", &["enable", &launchd_target()?])?;
            start()?;
        }
        "linux" => {
            run("systemctl", &["--user", "daemon-reload"])?;
            run("systemctl", &["--user", "enable", "--now", &systemd_unit_name()])?;
            println!("To keep it running while you are logged out: loginctl enable-linger");
        }
        _ => {
            run("schtasks", &["/Create", "/F", "/TN", &windows_task(), "/XML", &file])?;
            start()?;
        }
    }
    println!("The runner is installed and starts at every login ({file}).");
    println!("Allowed projects: {}", cfg.projects.keys().cloned().collect::<Vec<_>>().join(", "));
    println!("Switch it with: skein runner off, skein runner on. Remove it with: skein runner uninstall-service");
    // Nothing runs hidden: where there is an icon, it shows that the worker is there.
    let screen = !cfg!(target_os = "linux") || ["DISPLAY", "WAYLAND_DISPLAY"].iter().any(|v| std::env::var_os(v).is_some());
    if screen && tray_exe().is_ok() && set_tray_at_login(true).and_then(|()| open_tray()).is_ok() {
        println!("The Skein icon shows whether it runs and which Hub it uses.");
        #[cfg(windows)]
        println!("On Windows 11, look behind the ^ arrow next to the clock if you do not see it.");
    }
    Ok(())
}

pub fn uninstall_service() -> Result<()> {
    let path = definition()?;
    if !path.exists() {
        println!("The runner service is not installed.");
        return Ok(());
    }
    let stopped = if is_on() { stop() } else { Ok(()) };
    match std::env::consts::OS {
        "macos" => {}
        "linux" => drop(run("systemctl", &["--user", "disable", &systemd_unit_name()])),
        _ => run("schtasks", &["/Delete", "/F", "/TN", &windows_task()])?,
    }
    std::fs::remove_file(&path)?;
    if std::env::consts::OS == "linux" {
        let _ = run("systemctl", &["--user", "daemon-reload"]);
    }
    // Installing the service put it there.
    set_tray_at_login(false)?;
    match stopped {
        Ok(()) => println!("The runner service is removed. {} is unchanged.", default_runner_config_path().display()),
        Err(e) => println!("Removed {}, but stopping it reported: {e:#}", path.display()),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec() -> ServiceSpec {
        ServiceSpec {
            exe: "/opt/A & B/100%/skein".into(),
            config: Some("/home/o'neil/$x/runner.toml".into()),
            log: "/tmp/runner.log".into(),
            env: vec![("PATH", "/a b/bin:/usr/bin".into())],
            user: "PC\\Sam & Co".into(),
        }
    }

    #[test]
    fn service_definitions_escape_odd_paths() {
        let plist = launchd_plist(&spec());
        assert!(plist.contains("<string>/opt/A &amp; B/100%/skein</string>"));
        assert!(plist.contains("<key>PATH</key><string>/a b/bin:/usr/bin</string>"));

        let unit = systemd_unit(&spec());
        assert!(unit.contains(r#"ExecStart="/opt/A & B/100%%/skein" runner start --config "/home/o'neil/$$x/runner.toml""#), "{unit}");
        assert!(unit.contains("Environment=\"PATH=/a b/bin:/usr/bin\"\n"));

        let entry = desktop_entry("/opt/A & B/100%/skein-tray", &[("SKEIN_HOME", r#"/home/sam/$x "y\z"#.into())]);
        assert!(entry.contains(r#"Exec=/usr/bin/env "SKEIN_HOME=/home/sam/\\$x \\"y\\\\z" "/opt/A & B/100%%/skein-tray""#), "{entry}");

        let task = windows_task_xml(&spec());
        assert!(task.contains("<UserId>PC\\Sam &amp; Co</UserId>"));
        assert!(task.contains("InteractiveToken") && task.contains("LogonTrigger"));
        assert!(task.contains("$env:PATH+=';/a b/bin:/usr/bin'; "), "{task}");
        assert!(task.contains("&amp; '/opt/A &amp; B/100%/skein' runner start --config '/home/o''neil/$x/runner.toml'&quot;"), "{task}");
    }

    #[test]
    fn windows_task_and_tray_preserve_custom_skein_home() {
        let mut s = spec();
        s.env.push(("SKEIN_HOME", r"C:\Temp\o'neil\skein-test".into()));
        let task = windows_task_xml(&s);
        assert!(task.contains(r"$env:SKEIN_HOME='C:\Temp\o''neil\skein-test'; "), "{task}");

        assert_eq!(
            windows_tray_run_value(Path::new(r"C:\Skein\skein-tray.exe"), None),
            r#""C:\Skein\skein-tray.exe""#
        );
        assert_eq!(
            windows_tray_run_value(
                Path::new(r"C:\Skein\skein-tray.exe"),
                Some(Path::new(r"C:\Temp\skein-test")),
            ),
            r#""C:\Skein\skein-tray.exe" --home "C:\Temp\skein-test""#
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_accepts_the_launch_agent() {
        let f = std::env::temp_dir().join(format!("skein-{}.plist", uuid::Uuid::new_v4()));
        std::fs::write(&f, launchd_plist(&spec())).unwrap();
        run("plutil", &["-lint", &f.display().to_string()]).unwrap();
        let _ = std::fs::remove_file(f);
    }
}
