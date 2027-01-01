//! The Skein icon next to the clock: which Hub this computer uses, which agents work here, on and off.
//! It decides nothing itself. Everything goes through the `skein` program next to it, so the terminal
//! and the icon always do the same.
#![cfg_attr(windows, windows_subsystem = "windows")]

mod icon;
mod tray;

use icon::Look;
use serde_json::{json, Value};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};
use std::time::Duration;
use tao::event::{Event, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoopBuilder, EventLoopProxy, EventLoopWindowTarget};
use tao::window::{Window, WindowBuilder};
use tray::{Entry, Tray};
use wry::{WebView, WebViewBuilder};

enum Msg {
    /// What `skein hub list --json` says.
    State(Value),
    /// What `skein hub agents` says.
    Agents(Value),
    Menu(String),
    /// A click in the settings window.
    Page(String),
    /// Projects found under a folder chosen by the user (`Ok(Value::Null)` means cancelled).
    Found(Result<Value, String>),
    /// Something the person asked for has ended: which button, and what went wrong.
    Done(Value, Result<String, String>),
}

/// Finds the sibling `skein` executable next to `skein-tray`.
fn find_skein_exe() -> Result<PathBuf, String> {
    let here = std::env::current_exe().map_err(|e| e.to_string())?;
    let name = format!("skein{}", std::env::consts::EXE_SUFFIX);
    let mut exe = here.with_file_name(&name);
    if !exe.exists() {
        exe = here.canonicalize().unwrap_or(here).with_file_name(&name); // started through a link
    }
    Ok(exe)
}

/// Runs `skein` and returns what it printed.
fn skein<S: AsRef<str>>(args: &[S]) -> Result<String, String> {
    let exe = find_skein_exe()?;
    let mut cmd = Command::new(&exe);
    cmd.args(args.iter().map(AsRef::as_ref)).stdin(Stdio::null());
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(&mut cmd, 0x0800_0000); // no black window
    let out = cmd.output().map_err(|e| format!("{}: {e}", exe.display()))?;
    let text = |b: &[u8]| String::from_utf8_lossy(b).trim().to_string();
    if out.status.success() {
        Ok(text(&out.stdout))
    } else {
        Err(text(&out.stderr).trim_start_matches("Error: ").to_string())
    }
}

fn skein_json(args: &[&str]) -> Value {
    skein(args)
        .and_then(|t| serde_json::from_str(&t).map_err(|e| e.to_string()))
        .unwrap_or_else(|e| json!({ "error": e }))
}

/// Encodes a PowerShell script as UTF-16LE Base64 for `-EncodedCommand` so quotes and newlines
/// inside C# COM interop are never mangled by Windows command-line parsing.
#[cfg(any(windows, test))]
fn encode_utf16le_base64(script: &str) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let bytes: Vec<u8> = script.encode_utf16().flat_map(u16::to_le_bytes).collect();
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = *chunk.get(1).unwrap_or(&0) as u32;
        let b2 = *chunk.get(2).unwrap_or(&0) as u32;
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((triple >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((triple >> 12) & 0x3f) as usize] as char);
        out.push(if chunk.len() > 1 { TABLE[((triple >> 6) & 0x3f) as usize] as char } else { '=' });
        out.push(if chunk.len() > 2 { TABLE[(triple & 0x3f) as usize] as char } else { '=' });
    }
    out
}

/// Opens the system's native folder chooser without adding extra native-UI crates.
/// Returns `Ok(None)` if the person cancelled the dialog.
fn pick_folder() -> Result<Option<String>, String> {
    #[cfg(windows)]
    {
        // Vista+ IFileOpenDialog (modern Explorer folder picker) via PowerShell STA, hidden console,
        // with FolderBrowserDialog fallback if COM interop is unavailable.
        const SCRIPT: &str = r#"
$ProgressPreference = 'SilentlyContinue'
[Console]::OutputEncoding = [System.Text.Encoding]::UTF8
$code = @'
using System;
using System.Runtime.InteropServices;
public static class SkeinFolderPicker {
    [ComImport, Guid("DC1C5A9C-E88A-4dde-A5A1-60F82A20AEF7")]
    private class FileOpenDialog {}
    [ComImport, Guid("42f85136-db7e-439c-85f1-e4075d135fc8"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
    private interface IFileOpenDialog {
        [PreserveSig] int Show(IntPtr parent);
        void SetFileTypes(); void SetFileTypeIndex(); void GetFileTypeIndex();
        void Advise(); void Unadvise();
        void SetOptions(uint fos);
        void GetOptions(out uint fos);
        void SetDefaultFolder(); void SetFolder(); void GetFolder(); void GetCurrentSelection();
        void SetFileName(); void GetFileName();
        void SetTitle([MarshalAs(UnmanagedType.LPWStr)] string title);
        void SetOkButtonLabel(); void SetFileNameLabel();
        void GetResult(out IShellItem item);
    }
    [ComImport, Guid("43826D1E-E718-42EE-BC55-A1E261C37BFE"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
    private interface IShellItem {
        void BindToHandler(); void GetParent();
        void GetDisplayName(uint sigdnName, [MarshalAs(UnmanagedType.LPWStr)] out string name);
    }
    public static string Pick() {
        var dialog = (IFileOpenDialog)new FileOpenDialog();
        uint opts;
        dialog.GetOptions(out opts);
        dialog.SetOptions(opts | 0x20u | 0x40u); // FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM
        dialog.SetTitle("Choose the folder that holds your projects");
        int hr = dialog.Show(IntPtr.Zero);
        if (hr != 0) return null;
        IShellItem item;
        dialog.GetResult(out item);
        string path;
        item.GetDisplayName(0x80058000u, out path); // SIGDN_FILESYSPATH
        return path;
    }
}
'@
try {
    Add-Type -TypeDefinition $code -Language CSharp -ErrorAction Stop | Out-Null
    $p = [SkeinFolderPicker]::Pick()
    if ($p) { [Console]::Write($p) }
} catch {
    Add-Type -AssemblyName System.Windows.Forms
    $d = New-Object System.Windows.Forms.FolderBrowserDialog
    $d.Description = 'Choose the folder that holds your projects'
    $d.ShowNewFolderButton = $false
    if ($d.ShowDialog() -eq [System.Windows.Forms.DialogResult]::OK -and $d.SelectedPath) {
        [Console]::Write($d.SelectedPath)
    }
}
"#;
        let encoded = encode_utf16le_base64(SCRIPT);
        let mut cmd = Command::new("powershell.exe");
        cmd.args(["-NoProfile", "-NonInteractive", "-STA", "-EncodedCommand", &encoded])
            .stdin(Stdio::null());
        std::os::windows::process::CommandExt::creation_flags(&mut cmd, 0x0800_0000);
        let out = cmd
            .output()
            .map_err(|e| format!("Could not open the folder chooser: {e}"))?;
        if !out.status.success() {
            let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
            return Err(if err.is_empty() {
                "Could not open the folder chooser.".into()
            } else {
                err
            });
        }
        let picked = String::from_utf8_lossy(&out.stdout).trim().to_string();
        Ok((!picked.is_empty()).then_some(picked))
    }

    #[cfg(target_os = "macos")]
    {
        // Not `choose folder`: started from here it opens behind the other windows.
        const SCRIPT: &str = "
ObjC.import('AppKit');
$.NSApplication.sharedApplication.setActivationPolicy(1);
const panel = $.NSOpenPanel.openPanel;
panel.canChooseFiles = false;
panel.canChooseDirectories = true;
panel.message = 'Choose the folder that holds your projects';
panel.level = 3;
$.NSApp.activateIgnoringOtherApps(true);
panel.runModal == 1 ? panel.URL.path.js : ''
";
        let out = Command::new("osascript")
            .args(["-l", "JavaScript", "-e", SCRIPT])
            .stdin(Stdio::null())
            .output()
            .map_err(|e| format!("Could not open the folder chooser: {e}"))?;
        if !out.status.success() {
            return Err(String::from_utf8_lossy(&out.stderr).trim().to_string());
        }
        let picked = String::from_utf8_lossy(&out.stdout).trim().to_string();
        Ok((!picked.is_empty()).then_some(picked))
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let try_cmd = |bin: &str, args: &[&str]| -> Option<Result<Option<String>, String>> {
            match Command::new(bin).args(args).stdin(Stdio::null()).output() {
                Ok(out) if out.status.success() => {
                    let picked = String::from_utf8_lossy(&out.stdout).trim().to_string();
                    Some(Ok((!picked.is_empty()).then_some(picked)))
                }
                Ok(out) if out.status.code() == Some(1) => Some(Ok(None)), // cancelled
                Ok(out) => {
                    let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
                    Some(Err(if err.is_empty() {
                        format!("{bin} exited with {}", out.status)
                    } else {
                        err
                    }))
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
                Err(e) => Some(Err(format!("Could not run {bin}: {e}"))),
            }
        };
        if let Some(res) = try_cmd(
            "zenity",
            &[
                "--file-selection",
                "--directory",
                "--title=Choose the folder that holds your projects",
            ],
        ) {
            return res;
        }
        if let Some(res) = try_cmd(
            "kdialog",
            &[
                "--getexistingdirectory",
                ".",
                "--title",
                "Choose the folder that holds your projects",
            ],
        ) {
            return res;
        }
        Err("No folder chooser (zenity or kdialog) was found. Type a folder path below instead.".into())
    }
}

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

fn find_projects_in(folder: &str) -> Result<Value, String> {
    let folder = strip_matching_quotes(folder);
    let raw = skein(&["runner", "find", "--json", "--", folder])?;
    serde_json::from_str(&raw).map_err(|e| format!("Could not read project list: {e}"))
}

fn active_hub(state: &Value) -> Option<&Value> {
    state["hubs"].as_array()?.iter().find(|h| h["active"] == true)
}

fn app_name(id: &str) -> &str {
    match id {
        "claude" => "Claude",
        "gemini" => "Gemini",
        "codex" => "Codex",
        "opencode" => "OpenCode",
        "cursor" => "Grok Build",
        "windsurf" => "Windsurf",
        "vscode" => "VS Code",
        other => other,
    }
}

/// One line about how things are, and how the icon looks.
fn summary(state: &Value) -> (String, Look) {
    if state["error"].is_string() {
        return ("Skein cannot be started".into(), Look::Attention);
    }
    let Some(hub) = active_hub(state) else {
        return ("Not signed in to a Skein".into(), Look::Off);
    };
    let name = hub["name"].as_str().unwrap_or_default();
    let worker = &state["worker"];
    match worker["problem"].as_str() {
        _ if worker.is_null() => (format!("Off, {name}"), Look::Off),
        None => (format!("Connected to {name}"), Look::Connected),
        Some("connecting") => (format!("Connecting to {name}"), Look::Off),
        Some("guest") => (format!("Guest on {name}"), Look::Connected),
        Some("refused") => (format!("{name} no longer accepts this computer"), Look::Attention),
        Some(_) => (format!("{name} does not answer"), Look::Attention),
    }
}

/// What the menu says, the same on every system.
fn menu(state: &Value) -> Vec<Entry> {
    let item = |id: &str, text: &str| Entry::Item { id: id.into(), text: text.into() };
    let check = |id: String, text: &str, on: bool| Entry::Check { id, text: text.into(), on };
    let hub = active_hub(state);
    let on = !state["worker"].is_null();
    let mut menu = vec![Entry::Info(summary(state).0)];
    if hub.is_some() {
        menu.push(check("power".into(), "Skein Connect on", on));
    }
    menu.push(Entry::Line);

    if hub.is_some() {
        let agents = state["here"].as_array().map(Vec::as_slice).unwrap_or_default();
        for a in agents {
            let what = match a["state"].as_str() {
                Some("working") => "working",
                Some("waiting") => "waiting for a message",
                Some("idle") => "idle",
                Some("needs your OK") => "needs your OK",
                _ => "open",
            };
            let (app, project) = (a["agent"].as_str().unwrap_or_default(), a["project"].as_str().unwrap_or_default());
            menu.push(Entry::Info(format!("{} on {project}, {what}", app_name(app))));
        }
        if agents.is_empty() {
            menu.push(Entry::Info("No agents running right now".into()));
        }
        menu.push(Entry::Line);
    }

    let mut hubs: Vec<Entry> = Vec::new();
    for h in state["hubs"].as_array().into_iter().flatten() {
        let (url, name) = (h["url"].as_str().unwrap_or_default(), h["name"].as_str().unwrap_or_default());
        hubs.push(check(format!("use {url}"), name, h["active"] == true));
    }
    hubs.push(item("add", "Add a Skein…"));
    menu.push(Entry::Sub("Switch Skein", hubs));
    if hub.is_some() {
        menu.push(item("open", "Open Skein"));
    }
    menu.push(item("settings", "Settings…"));
    menu.push(Entry::Line);
    menu.push(item("quit", if on { "Quit and turn Skein Connect off" } else { "Quit" }));
    menu
}

/// Opens the Hub in the browser. The address comes from a file, so only real web addresses count.
fn open_in_browser(url: &str) {
    if !(url.starts_with("https://") || url.starts_with("http://")) {
        return;
    }
    let mut cmd = match std::env::consts::OS {
        "macos" => Command::new("open"),
        "windows" => {
            let mut c = Command::new("rundll32");
            c.arg("url.dll,FileProtocolHandler");
            c
        }
        _ => Command::new("xdg-open"),
    };
    let _ = cmd.arg(url).spawn();
}

struct Settings {
    window: Window,
    view: WebView,
}

fn open_settings(target: &EventLoopWindowTarget<Msg>, proxy: &EventLoopProxy<Msg>) -> Option<Settings> {
    let win_icon = tao::window::Icon::from_rgba(icon::pixels(Look::Connected, false), icon::SIZE, icon::SIZE).ok();
    let window = WindowBuilder::new()
        .with_title("Skein Connect")
        .with_window_icon(win_icon)
        .with_inner_size(tao::dpi::LogicalSize::new(620.0, 680.0))
        .with_min_inner_size(tao::dpi::LogicalSize::new(440.0, 420.0))
        .build(target)
        .ok()?;
    let proxy = proxy.clone();
    let view = WebViewBuilder::new()
        .with_html(include_str!("settings.html"))
        .with_ipc_handler(move |req| drop(proxy.send_event(Msg::Page(req.into_body()))))
        // Our own page and nothing else.
        .with_navigation_handler(|url| url == "about:blank" || url.starts_with("data:text/html"));
    #[cfg(not(target_os = "linux"))]
    let view = view.build(&window).ok()?;
    #[cfg(target_os = "linux")]
    let view = {
        use tao::platform::unix::WindowExtUnix;
        use wry::WebViewBuilderExtUnix;
        view.build_gtk(window.default_vbox()?).ok()?
    };
    window.set_focus();
    Some(Settings { window, view })
}

/// What a button in the window or the menu stands for. `--`: an address is never read as an option.
fn command(ask: &Value) -> Option<Vec<String>> {
    let text = |k: &str| ask[k].as_str().unwrap_or_default().trim().to_string();
    let on = ask["on"] == true;
    let force = ask["force"] == true;
    let strs = |slice: &[&str]| slice.iter().map(|s| (*s).to_string()).collect::<Vec<_>>();
    Some(match ask["do"].as_str()? {
        "power" if on => strs(&["runner", "on"]),
        "power" if force => strs(&["runner", "off", "--force"]),
        "power" => strs(&["runner", "off"]),
        "use" if force => vec!["hub".into(), "use".into(), "--force".into(), "--".into(), text("hub")],
        "use" => vec!["hub".into(), "use".into(), "--".into(), text("hub")],
        "remove" => vec!["hub".into(), "remove".into(), "--".into(), text("hub")],
        "connect" => {
            let hub = text("hub");
            if hub.is_empty() {
                strs(&["login"])
            } else {
                vec!["login".into(), "--".into(), hub]
            }
        }
        "login" => vec!["login".into(), "--".into(), text("hub"), text("code")],
        "edits" if on => vec!["runner".into(), "allow-edits".into(), "--".into(), text("project")],
        "edits" => vec!["runner".into(), "allow-edits".into(), "--off".into(), "--".into(), text("project")],
        "add_projects" => {
            let entries = ask["entries"].as_array()?;
            if entries.is_empty() {
                return None;
            }
            let mut args = strs(&["runner", "add"]);
            if ask["create_missing"] == true {
                args.push("--create".into());
            }
            for e in entries {
                let project = e["project"].as_str().unwrap_or_default().trim();
                let path = e["path"].as_str().unwrap_or_default().trim();
                if project.is_empty() || path.is_empty() {
                    return None;
                }
                args.push("--entry".into());
                args.push(format!("{project}={path}"));
            }
            args
        }
        "auto_add" if on => vec!["runner".into(), "auto-add".into(), "--".into(), text("folder")],
        "auto_add" => vec!["runner".into(), "auto-add".into(), "--off".into(), "--".into(), text("folder")],
        "at_login" => vec!["tray".into(), "--at-login".into(), if on { "true" } else { "false" }.into()],
        _ => return None,
    })
}

struct App {
    proxy: EventLoopProxy<Msg>,
    tray: Option<Tray>,
    state: Value,
    agents: Value,
    settings: Option<Settings>,
    /// Shown as soon as the page is there.
    waiting: Option<Value>,
    window_open: Arc<AtomicBool>,
    look_again: mpsc::Sender<()>,
}

impl App {
    fn show(&self) {
        let Some(tray) = &self.tray else { return };
        let (text, look) = summary(&self.state);
        tray.show(&format!("Skein: {text}"), look, menu(&self.state));
    }

    fn tell_page(&self, what: Value) {
        if let Some(s) = &self.settings {
            let _ = s.view.evaluate_script(&format!("tell({what})"));
        }
    }

    fn tell_page_all(&mut self) {
        self.tell_page(json!({ "state": self.state, "agents": self.agents }));
        if let Some(w) = self.waiting.take() {
            self.tell_page(w);
        }
    }

    fn open_settings(&mut self, target: &EventLoopWindowTarget<Msg>, then: Option<Value>) {
        self.waiting = then;
        if let Some(s) = &self.settings {
            s.window.set_minimized(false);
            s.window.set_focus();
            return self.tell_page_all();
        }
        self.settings = open_settings(target, &self.proxy);
        self.window_open.store(true, Ordering::Relaxed);
        let _ = self.look_again.send(());
    }

    fn ask(&self, ask: Value) {
        let proxy = self.proxy.clone();
        std::thread::spawn(move || {
            let result = command(&ask).map_or(Err("unknown button".into()), |args| skein(&args));
            // Not the one-time code, the page does not need it again.
            let ask = json!({ "do": ask["do"], "hub": ask["hub"], "on": ask["on"] });
            let _ = proxy.send_event(Msg::Done(ask, result));
        });
    }

    fn pick_projects(&self) {
        let proxy = self.proxy.clone();
        std::thread::spawn(move || {
            let res = match pick_folder() {
                Ok(None) => Ok(Value::Null),
                Ok(Some(folder)) => find_projects_in(&folder),
                Err(e) => Err(e),
            };
            let _ = proxy.send_event(Msg::Found(res));
        });
    }

    fn scan_folder(&self, folder: String) {
        let proxy = self.proxy.clone();
        std::thread::spawn(move || {
            let cleaned = strip_matching_quotes(&folder);
            let res = if cleaned.is_empty() {
                Err("Type a folder path to search.".into())
            } else {
                find_projects_in(cleaned)
            };
            let _ = proxy.send_event(Msg::Found(res));
        });
    }

    fn open_hub(&self) {
        if let Some(url) = active_hub(&self.state).and_then(|h| h["url"].as_str()) {
            open_in_browser(url);
        }
    }

    fn handle(&mut self, msg: Msg, target: &EventLoopWindowTarget<Msg>) -> ControlFlow {
        match msg {
            Msg::State(state) => {
                // An open menu closes when it is replaced, so only when something changed.
                let same = |a: &Value, b: &Value| {
                    let strip = |v: &Value| {
                        let mut v = v.clone();
                        if let Some(w) = v["worker"].as_object_mut() {
                            w.remove("updated_at");
                        }
                        v
                    };
                    strip(a) == strip(b)
                };
                if !same(&state, &self.state) {
                    self.state = state;
                    self.show();
                    self.tell_page(json!({ "state": self.state }));
                }
            }
            Msg::Agents(agents) => {
                self.agents = agents;
                self.tell_page(json!({ "agents": self.agents }));
            }
            Msg::Menu(id) => match id.as_str() {
                "power" => self.ask(json!({ "do": "power", "on": self.state["worker"].is_null() })),
                "add" => self.open_settings(target, Some(json!({ "show": "add" }))),
                "settings" => self.open_settings(target, None),
                "open" => self.open_hub(),
                "quit" if self.state["worker"].is_null() => return ControlFlow::Exit,
                "quit" => self.ask(json!({ "do": "power", "on": false, "hub": "quit" })),
                id => {
                    if let Some(url) = id.strip_prefix("use ") {
                        self.ask(json!({ "do": "use", "hub": url }));
                    }
                }
            },
            Msg::Page(text) => {
                let ask: Value = serde_json::from_str(&text).unwrap_or_default();
                match ask["do"].as_str() {
                    Some("ready") => self.tell_page_all(),
                    Some("open") => self.open_hub(),
                    Some("pick_projects") => self.pick_projects(),
                    Some("scan_folder") => {
                        let folder = ask["folder"].as_str().unwrap_or_default().to_string();
                        self.scan_folder(folder);
                    }
                    _ => self.ask(ask),
                }
            }
            Msg::Found(res) => match res {
                Ok(Value::Null) => self.tell_page(json!({ "found_cancelled": true })),
                Ok(report) => self.tell_page(json!({ "found": report })),
                Err(e) => self.tell_page(json!({ "failed": { "do": "pick_projects" }, "error": e })),
            },
            Msg::Done(ask, result) => {
                let _ = self.look_again.send(());
                match result {
                    Ok(_) if ask["hub"] == "quit" => return ControlFlow::Exit,
                    Ok(_) => self.tell_page(json!({ "done": ask })),
                    // Also from the menu: a refusal needs a place where it can be read and answered.
                    Err(e) => self.open_settings(target, Some(json!({ "failed": ask, "error": e }))),
                }
                self.show(); // the system already moved the check mark
            }
        }
        ControlFlow::Wait
    }
}

/// Looks every three seconds, or at once after something was clicked. The agents on other computers
/// come from the Hub, so only while somebody looks at them.
fn watch(proxy: EventLoopProxy<Msg>, window_open: Arc<AtomicBool>, clicked: mpsc::Receiver<()>) {
    let mut round = 0u32;
    loop {
        if proxy.send_event(Msg::State(skein_json(&["hub", "list", "--json"]))).is_err() {
            return;
        }
        if !window_open.load(Ordering::Relaxed) {
            round = 0;
        } else {
            if round.is_multiple_of(5) {
                let _ = proxy.send_event(Msg::Agents(skein_json(&["hub", "agents"])));
            }
            round += 1;
        }
        match clicked.recv_timeout(Duration::from_secs(3)) {
            Ok(()) => round = 0,
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => return,
        }
    }
}

/// Optional `--home <dir>` passed by autostart entries when a custom `SKEIN_HOME` is used.
fn parse_home_arg<I, S>(args: I) -> Option<String>
where
    I: IntoIterator<Item = S>,
    S: Into<String>,
{
    let mut iter = args.into_iter().skip(1).map(Into::into);
    while let Some(arg) = iter.next() {
        if arg == "--home" {
            return iter.next().filter(|v| !v.trim().is_empty());
        }
        if let Some(rest) = arg.strip_prefix("--home=") {
            if !rest.trim().is_empty() {
                return Some(rest.to_string());
            }
        }
    }
    None
}

/// Options for windowless worker supervision (`skein-tray --worker [--home <dir>] [--config <file>] [--append-path <path>]`).
/// In this mode `skein-tray` opens neither an icon nor a window, runs sibling `skein runner start`
/// with `CREATE_NO_WINDOW`, and exits with the worker's exact exit code so Task Scheduler restarts work.
#[derive(Debug, Default, PartialEq, Eq)]
struct WorkerArgs {
    home: Option<String>,
    config: Option<String>,
    append_path: Option<String>,
}

fn parse_worker_args<I, S>(args: I) -> Option<WorkerArgs>
where
    I: IntoIterator<Item = S>,
    S: Into<String>,
{
    let mut is_worker = false;
    let mut out = WorkerArgs::default();
    let mut iter = args.into_iter().skip(1).map(Into::into);
    while let Some(arg) = iter.next() {
        if arg == "--worker" {
            is_worker = true;
        } else if arg == "--home" {
            out.home = iter.next().filter(|v| !v.trim().is_empty());
        } else if let Some(rest) = arg.strip_prefix("--home=") {
            if !rest.trim().is_empty() {
                out.home = Some(rest.to_string());
            }
        } else if arg == "--config" {
            out.config = iter.next().filter(|v| !v.trim().is_empty());
        } else if let Some(rest) = arg.strip_prefix("--config=") {
            if !rest.trim().is_empty() {
                out.config = Some(rest.to_string());
            }
        } else if arg == "--append-path" {
            out.append_path = iter.next().filter(|v| !v.trim().is_empty());
        } else if let Some(rest) = arg.strip_prefix("--append-path=") {
            if !rest.trim().is_empty() {
                out.append_path = Some(rest.to_string());
            }
        }
    }
    is_worker.then_some(out)
}

/// Appends saved PATH entries to the end of the current PATH without replacing current entries
/// or duplicating entries already present. Uses raw separator splitting so Windows PATH entries
/// containing literal quotes never cause `std::env::join_paths` to fail.
fn merge_path(current: Option<&str>, saved: &str, sep: char, case_insensitive: bool) -> String {
    let normalize = |entry: &str| -> String {
        let mut s = entry.trim().trim_matches('"').trim_end_matches(['\\', '/']).to_string();
        if case_insensitive {
            s.make_ascii_lowercase();
        }
        s
    };
    let mut seen = std::collections::HashSet::new();
    let mut parts: Vec<&str> = Vec::new();
    for raw in current.into_iter().flat_map(|c| c.split(sep)) {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        seen.insert(normalize(trimmed));
        parts.push(trimmed);
    }
    for raw in saved.split(sep) {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        if seen.insert(normalize(trimmed)) {
            parts.push(trimmed);
        }
    }
    parts.join(&sep.to_string())
}

/// Keeps the worker child tree bound to this wrapper on Windows so ending the scheduled task
/// (`schtasks /End`) terminates `skein.exe` and any child processes automatically via the kernel.
#[cfg(windows)]
mod worker_job {
    use std::ffi::c_void;
    use std::os::windows::io::AsRawHandle;

    const JOB_OBJECT_EXTENDED_LIMIT_INFORMATION_CLASS: u32 = 9;
    const JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE: u32 = 0x0000_2000;

    #[repr(C)]
    #[derive(Default)]
    struct JobObjectBasicLimitInformation {
        per_process_user_time_limit: i64,
        per_job_user_time_limit: i64,
        limit_flags: u32,
        minimum_working_set_size: usize,
        maximum_working_set_size: usize,
        active_process_limit: u32,
        affinity: usize,
        priority_class: u32,
        scheduling_class: u32,
    }

    #[repr(C)]
    #[derive(Default)]
    struct IoCounters {
        read_operation_count: u64,
        write_operation_count: u64,
        other_operation_count: u64,
        read_transfer_count: u64,
        write_transfer_count: u64,
        other_transfer_count: u64,
    }

    #[repr(C)]
    #[derive(Default)]
    pub(super) struct JobObjectExtendedLimitInformation {
        basic_limit_information: JobObjectBasicLimitInformation,
        io_info: IoCounters,
        process_memory_limit: usize,
        job_memory_limit: usize,
        peak_process_memory_used: usize,
        peak_job_memory_used: usize,
    }

    extern "system" {
        fn CreateJobObjectW(lp_job_attributes: *mut c_void, lp_name: *const u16) -> isize;
        fn SetInformationJobObject(
            h_job: isize,
            job_object_information_class: u32,
            lp_job_object_information: *const c_void,
            cb_job_object_information_length: u32,
        ) -> i32;
        fn AssignProcessToJobObject(h_job: isize, h_process: isize) -> i32;
        fn CloseHandle(h_object: isize) -> i32;
    }

    pub(super) struct WorkerJob(isize);

    impl WorkerJob {
        pub(super) fn create() -> Option<Self> {
            unsafe {
                let handle = CreateJobObjectW(std::ptr::null_mut(), std::ptr::null());
                if handle == 0 {
                    return None;
                }
                let mut info = JobObjectExtendedLimitInformation::default();
                info.basic_limit_information.limit_flags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
                let ok = SetInformationJobObject(
                    handle,
                    JOB_OBJECT_EXTENDED_LIMIT_INFORMATION_CLASS,
                    (&raw const info).cast::<c_void>(),
                    std::mem::size_of::<JobObjectExtendedLimitInformation>() as u32,
                );
                if ok == 0 {
                    let _ = CloseHandle(handle);
                    return None;
                }
                Some(Self(handle))
            }
        }

        pub(super) fn assign(&self, child: &std::process::Child) {
            unsafe {
                let _ = AssignProcessToJobObject(self.0, child.as_raw_handle() as isize);
            }
        }
    }

    impl Drop for WorkerJob {
        fn drop(&mut self) {
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }
}

fn run_worker(args: WorkerArgs) -> i32 {
    let Ok(exe) = find_skein_exe() else {
        return 1;
    };
    let mut cmd = Command::new(&exe);
    cmd.args(["runner", "start"]);
    if let Some(config) = &args.config {
        cmd.arg("--config").arg(config);
    }
    if let Some(home) = &args.home {
        cmd.env("SKEIN_HOME", home);
    }
    if let Some(saved_path) = &args.append_path {
        let current = std::env::var("PATH").ok();
        let sep = if cfg!(windows) { ';' } else { ':' };
        let merged = merge_path(current.as_deref(), saved_path, sep, cfg!(windows));
        if !merged.is_empty() {
            cmd.env("PATH", merged);
        }
    }
    cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(&mut cmd, 0x0800_0000); // CREATE_NO_WINDOW

    #[cfg(windows)]
    let job = worker_job::WorkerJob::create();

    let Ok(mut child) = cmd.spawn() else {
        return 1;
    };
    #[cfg(windows)]
    if let Some(ref j) = job {
        j.assign(&child);
    }

    let code = match child.wait() {
        Ok(status) => status.code().unwrap_or(1),
        Err(_) => 1,
    };
    #[cfg(windows)]
    drop(job);
    code
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if let Some(worker) = parse_worker_args(&args) {
        std::process::exit(run_worker(worker));
    }
    if let Some(home) = parse_home_arg(&args) {
        std::env::set_var("SKEIN_HOME", home);
    }
    let state = skein_json(&["hub", "list", "--json"]);
    // One icon is enough. The lock ends with this program, however it ends.
    let lock = state["home"].as_str().map(|home| {
        let _ = std::fs::create_dir_all(home);
        std::fs::File::create(std::path::Path::new(home).join("tray.lock"))
    });
    if let Some(Ok(file)) = &lock {
        if matches!(file.try_lock(), Err(std::fs::TryLockError::WouldBlock)) {
            return;
        }
    }

    #[cfg_attr(not(target_os = "macos"), allow(unused_mut))]
    let mut events = EventLoopBuilder::<Msg>::with_user_event().build();
    #[cfg(target_os = "macos")]
    {
        use tao::platform::macos::{ActivationPolicy, EventLoopExtMacOS};
        events.set_activation_policy(ActivationPolicy::Accessory); // no icon in the Dock
    }
    let proxy = events.create_proxy();
    let (look_again, clicked) = mpsc::channel();
    let window_open = Arc::new(AtomicBool::new(false));
    let to_loop = events.create_proxy();
    let mut on_click = Some(move |id| drop(to_loop.send_event(Msg::Menu(id))));

    let mut app = App {
        proxy: proxy.clone(),
        tray: None,
        state,
        agents: Value::Null,
        settings: None,
        waiting: None,
        window_open: window_open.clone(),
        look_again,
    };
    let mut start = Some((proxy, window_open, clicked));
    events.run(move |event, target, flow| {
        let _keep = &lock;
        *flow = ControlFlow::Wait;
        match event {
            // The Mac only takes the icon once the program really runs.
            Event::NewEvents(tao::event::StartCause::Init) => {
                #[cfg(target_os = "macos")]
                edit_menu();
                app.tray = on_click.take().and_then(Tray::new);
                app.show();
                if app.state["hubs"].as_array().is_none_or(Vec::is_empty) {
                    app.open_settings(target, Some(json!({ "show": "connect" })));
                }
                if let Some((proxy, window_open, clicked)) = start.take() {
                    std::thread::spawn(move || watch(proxy, window_open, clicked));
                }
            }
            Event::UserEvent(msg) => *flow = app.handle(msg, target),
            Event::WindowEvent { event: WindowEvent::CloseRequested, .. } => {
                app.settings = None;
                app.window_open.store(false, Ordering::Relaxed);
            }
            _ => {}
        }
    });
}

/// Without this menu, Command+V does nothing in the window: that is how the Mac does it.
#[cfg(target_os = "macos")]
fn edit_menu() {
    use tray_icon::menu::{Menu, PredefinedMenuItem, Submenu};
    let edit = Submenu::new("Edit", true);
    let _ = edit.append_items(&[
        &PredefinedMenuItem::undo(None),
        &PredefinedMenuItem::cut(None),
        &PredefinedMenuItem::copy(None),
        &PredefinedMenuItem::paste(None),
        &PredefinedMenuItem::select_all(None),
        &PredefinedMenuItem::close_window(None),
    ]);
    let bar = Menu::new();
    let _ = bar.append_items(&[&Submenu::new("Skein", true), &edit]);
    bar.init_for_nsapp();
    std::mem::forget(bar); // it belongs to the system from here on
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_headline_says_what_is_going_on() {
        let state = |worker: Value| json!({"hubs": [{"name": "old", "active": false}, {"name": "skein.example", "active": true}], "worker": worker});
        for (worker, text, look) in [
            (Value::Null, "Off, skein.example", Look::Off),
            (json!({"problem": null}), "Connected to skein.example", Look::Connected),
            (json!({"problem": "refused"}), "skein.example no longer accepts this computer", Look::Attention),
            (json!({"problem": "unreachable"}), "skein.example does not answer", Look::Attention),
        ] {
            let (said, looks) = summary(&state(worker));
            assert!(said == text && looks == look, "{said}");
        }
        assert_eq!(summary(&json!({"hubs": []})).0, "Not signed in to a Skein");
    }

    #[test]
    fn the_menu_only_offers_what_works_now() {
        fn ids(menu: &[Entry]) -> Vec<String> {
            menu.iter()
                .flat_map(|e| match e {
                    Entry::Item { id, .. } => vec![id.clone()],
                    Entry::Check { id, on, .. } => vec![format!("{id}={on}")],
                    Entry::Sub(_, inside) => ids(inside),
                    Entry::Info(_) | Entry::Line => vec![],
                })
                .collect()
        }
        assert_eq!(ids(&menu(&json!({"hubs": []}))), ["add", "settings", "quit"]);
        let hubs = json!([{"name": "a", "url": "https://a", "active": true}, {"name": "b", "url": "https://b"}]);
        let here = json!([{"agent": "claude", "project": "garden", "state": "working"}]);
        let with_hub = menu(&json!({"hubs": hubs, "worker": {"problem": null}, "here": here}));
        assert_eq!(ids(&with_hub), ["power=true", "use https://a=true", "use https://b=false", "add", "open", "settings", "quit"]);
        assert!(with_hub.iter().any(|e| matches!(e, Entry::Info(t) if t == "Claude on garden, working")));
        let asks = menu(&json!({"hubs": hubs, "worker": {"problem": null}, "here": [{"agent": "codex", "project": "garden", "state": "needs your OK"}]}));
        assert!(asks.iter().any(|e| matches!(e, Entry::Info(t) if t == "Codex on garden, needs your OK")), "{:?}", asks.iter().filter_map(|e| if let Entry::Info(t) = e { Some(t) } else { None }).collect::<Vec<_>>());
        let idle = menu(&json!({"hubs": hubs, "worker": {"problem": null}, "here": []}));
        assert!(idle.iter().any(|e| matches!(e, Entry::Info(t) if t == "No agents running right now")));
    }

    #[test]
    fn parses_custom_home_arg_for_autostart() {
        assert_eq!(parse_home_arg(["skein-tray"]), None);
        assert_eq!(
            parse_home_arg(["skein-tray", "--home", r"C:\tmp\skein-test"]),
            Some(r"C:\tmp\skein-test".to_string())
        );
        assert_eq!(
            parse_home_arg(["skein-tray", "--home=/tmp/skein-test"]),
            Some("/tmp/skein-test".to_string())
        );
    }

    #[test]
    fn what_people_type_is_never_an_option() {
        for ask in [
            json!({"do": "login", "hub": "--runner-config=/x", "code": "--name"}),
            json!({"do": "connect", "hub": "--help"}),
            json!({"do": "use", "hub": "--force"}),
            json!({"do": "remove", "hub": "--help"}),
            json!({"do": "edits", "project": "--off", "on": true}),
        ] {
            let args = command(&ask).unwrap();
            let end = args.iter().position(|a| a == "--").unwrap();
            assert!(
                args[..end].iter().all(|a| !a.contains("help") && a != "--off" && a != "--force"),
                "{args:?}"
            );
        }
        assert!(command(&json!({"do": "anything"})).is_none());
    }

    #[test]
    fn connect_and_add_projects_build_expected_cli_args() {
        assert_eq!(command(&json!({"do": "connect"})).unwrap(), vec!["login"]);
        assert_eq!(
            command(&json!({"do": "connect", "hub": "http://localhost:8787"})).unwrap(),
            vec!["login", "--", "http://localhost:8787"]
        );
        assert_eq!(
            command(&json!({
                "do": "add_projects",
                "create_missing": true,
                "entries": [
                    {"project": "garden", "path": r"C:\Users\Alex\Projects\garden"},
                    {"project": "api", "path": r"C:\Users\Alex\Projects\api"}
                ]
            }))
            .unwrap(),
            vec![
                "runner",
                "add",
                "--create",
                "--entry",
                r"garden=C:\Users\Alex\Projects\garden",
                "--entry",
                r"api=C:\Users\Alex\Projects\api"
            ]
        );
        assert!(command(&json!({"do": "add_projects", "entries": []})).is_none());
    }

    #[test]
    fn utf16le_base64_matches_powershell_encoded_command() {
        // "hi" in UTF-16LE is [0x68, 0x00, 0x69, 0x00] -> "aABpAA=="
        assert_eq!(encode_utf16le_base64("hi"), "aABpAA==");
        assert_eq!(encode_utf16le_base64(""), "");
    }

    #[test]
    fn strips_windows_copy_as_path_quotes() {
        assert_eq!(strip_matching_quotes(r#" "C:\Users\Alex\Projects" "#), r"C:\Users\Alex\Projects");
        assert_eq!(strip_matching_quotes("'/home/alex/code'"), "/home/alex/code");
        assert_eq!(strip_matching_quotes(r"C:\Users\Alex\Projects"), r"C:\Users\Alex\Projects");
    }

    #[test]
    fn parses_worker_args_and_leaves_tray_mode_alone() {
        assert_eq!(parse_worker_args(["skein-tray"]), None);
        assert_eq!(parse_worker_args(["skein-tray", "--home", r"C:\tmp\h"]), None);
        assert_eq!(
            parse_worker_args(["skein-tray", "--worker"]),
            Some(WorkerArgs::default())
        );
        assert_eq!(
            parse_worker_args([
                "skein-tray",
                "--worker",
                "--home",
                r"C:\Temp\o'neil & co\",
                "--config",
                r"C:\Temp\my runner.toml",
                "--append-path",
                r"C:\Tools\bin;C:\Program Files\Node",
            ]),
            Some(WorkerArgs {
                home: Some(r"C:\Temp\o'neil & co\".into()),
                config: Some(r"C:\Temp\my runner.toml".into()),
                append_path: Some(r"C:\Tools\bin;C:\Program Files\Node".into()),
            })
        );
        assert_eq!(
            parse_worker_args([
                "skein-tray",
                "--worker",
                "--home=/tmp/h",
                "--config=/tmp/c.toml",
                "--append-path=/a:/b",
            ]),
            Some(WorkerArgs {
                home: Some("/tmp/h".into()),
                config: Some("/tmp/c.toml".into()),
                append_path: Some("/a:/b".into()),
            })
        );
    }

    #[test]
    fn merge_path_appends_saved_at_end_without_replacing_or_duplicating() {
        // Current entries stay first; missing saved entries are appended at the end.
        assert_eq!(
            merge_path(
                Some(r"C:\Windows\System32;C:\NewTool\"),
                r"c:\windows\system32\;C:\Users\Alex\.local\bin;" ,
                ';',
                true,
            ),
            r"C:\Windows\System32;C:\NewTool\;C:\Users\Alex\.local\bin"
        );
        // Handles literal quotes in existing Windows PATH entries cleanly.
        assert_eq!(
            merge_path(
                Some(r#""C:\Program Files\Git\cmd";C:\Windows"#),
                r"C:\Program Files\Git\cmd;C:\Extra Bin",
                ';',
                true,
            ),
            r#""C:\Program Files\Git\cmd";C:\Windows;C:\Extra Bin"#
        );
        assert_eq!(merge_path(None, "/a:/b", ':', false), "/a:/b");
    }

    #[cfg(windows)]
    #[test]
    fn windows_job_object_struct_matches_win32_abi_size() {
        let expected = if cfg!(target_pointer_width = "64") { 144 } else { 112 };
        assert_eq!(
            std::mem::size_of::<worker_job::JobObjectExtendedLimitInformation>(),
            expected
        );
        assert!(worker_job::WorkerJob::create().is_some());
    }
}
