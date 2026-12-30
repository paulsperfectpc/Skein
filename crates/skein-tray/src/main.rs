//! The Skein icon next to the clock: which Hub this computer uses, which agents work here, on and off.
//! It decides nothing itself. Everything goes through the `skein` program next to it, so the terminal
//! and the icon always do the same.
#![cfg_attr(windows, windows_subsystem = "windows")]

mod icon;
mod tray;

use icon::Look;
use serde_json::{json, Value};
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
    /// Something the person asked for has ended: which button, and what went wrong.
    Done(Value, Result<String, String>),
}

/// Runs `skein` and returns what it printed.
fn skein(args: &[&str]) -> Result<String, String> {
    let here = std::env::current_exe().map_err(|e| e.to_string())?;
    let name = format!("skein{}", std::env::consts::EXE_SUFFIX);
    let mut exe = here.with_file_name(&name);
    if !exe.exists() {
        exe = here.canonicalize().unwrap_or(here).with_file_name(&name); // started through a link
    }
    let mut cmd = Command::new(&exe);
    cmd.args(args).stdin(Stdio::null());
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
    skein(args).and_then(|t| serde_json::from_str(&t).map_err(|e| e.to_string())).unwrap_or_else(|e| json!({ "error": e }))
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
        return ("Not signed in to a Hub".into(), Look::Off);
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
        menu.push(check("power".into(), "Worker on", on));
    }
    menu.push(Entry::Line);

    if hub.is_some() {
        let agents = state["here"].as_array().map(Vec::as_slice).unwrap_or_default();
        for a in agents {
            let what = match a["state"].as_str() {
                Some("working") => "working",
                Some("waiting") => "waiting for a message",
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
    hubs.push(item("add", "Add a Hub…"));
    menu.push(Entry::Sub("Switch Hub", hubs));
    if hub.is_some() {
        menu.push(item("open", "Open Skein"));
    }
    menu.push(item("settings", "Settings…"));
    menu.push(Entry::Line);
    menu.push(item("quit", if on { "Quit and turn the worker off" } else { "Quit" }));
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
        .with_title("Skein")
        .with_window_icon(win_icon)
        .with_inner_size(tao::dpi::LogicalSize::new(620.0, 640.0))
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
fn command(ask: &Value) -> Option<Vec<&str>> {
    let text = |k: &str| ask[k].as_str().unwrap_or_default();
    let on = ask["on"] == true;
    let force = ask["force"] == true;
    Some(match ask["do"].as_str()? {
        "power" if on => vec!["runner", "on"],
        "power" if force => vec!["runner", "off", "--force"],
        "power" => vec!["runner", "off"],
        "use" if force => vec!["hub", "use", "--force", "--", text("hub")],
        "use" => vec!["hub", "use", "--", text("hub")],
        "remove" => vec!["hub", "remove", "--", text("hub")],
        "login" => vec!["login", "--", text("hub"), text("code")],
        "edits" if on => vec!["runner", "allow-edits", "--", text("project")],
        "edits" => vec!["runner", "allow-edits", "--off", "--", text("project")],
        "at_login" => vec!["tray", "--at-login", if on { "true" } else { "false" }],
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
                    _ => self.ask(ask),
                }
            }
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

fn main() {
    if let Some(home) = parse_home_arg(std::env::args()) {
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
                    app.open_settings(target, Some(json!({ "show": "add" })));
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
        assert_eq!(summary(&json!({"hubs": []})).0, "Not signed in to a Hub");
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
            json!({"do": "use", "hub": "--force"}),
            json!({"do": "remove", "hub": "--help"}),
            json!({"do": "edits", "project": "--off", "on": true}),
        ] {
            let args = command(&ask).unwrap();
            let end = args.iter().position(|a| *a == "--").unwrap();
            assert!(args[..end].iter().all(|a| !a.contains("help") && *a != "--off" && *a != "--force"), "{args:?}");
        }
        assert!(command(&json!({"do": "anything"})).is_none());
    }
}
