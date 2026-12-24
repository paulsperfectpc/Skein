//! `skein runner install-service`: starts the outbound runner at login, as the logged-in user.
//! It must run in the user's own session: that is where the agent CLIs are signed in.

use anyhow::{bail, Context, Result};
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::runner::{default_runner_config_path, load_runner_config};
use skein_core::config::skein_home_dir;

const LAUNCHD_LABEL: &str = "dev.skein.runner";
const SYSTEMD_UNIT: &str = "skein-runner.service";
const WINDOWS_TASK: &str = "Skein Runner";

struct ServiceSpec {
    exe: String,
    config: String,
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
    let (exe, config, log) = (xml(&s.exe), xml(&s.config), xml(&s.log));
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key><string>{LAUNCHD_LABEL}</string>
  <key>ProgramArguments</key>
  <array>
    <string>{exe}</string>
    <string>runner</string>
    <string>start</string>
    <string>--config</string>
    <string>{config}</string>
  </array>
  <key>EnvironmentVariables</key>
  <dict>
{env}  </dict>
  <key>RunAtLoad</key><true/>
  <key>KeepAlive</key><true/>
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
         [Service]\nExecStart={} runner start --config {}\n{env}Restart=always\nRestartSec=30\n\n\
         [Install]\nWantedBy=default.target\n",
        arg(&s.exe),
        arg(&s.config)
    )
}

fn windows_task_xml(s: &ServiceSpec) -> String {
    let ps = |v: &str| format!("'{}'", v.replace('\'', "''"));
    // PowerShell only hides the console window, which would otherwise stay open all day.
    let args = format!(
        "-NoProfile -WindowStyle Hidden -Command \"& {} runner start --config {}\"",
        ps(&s.exe),
        ps(&s.config)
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
            home.join("Library/LaunchAgents").join(format!("{LAUNCHD_LABEL}.plist")),
            launchd_plist(s),
        )),
        "linux" => Ok((
            dirs::config_dir()
                .unwrap_or_else(|| home.join(".config"))
                .join("systemd/user")
                .join(SYSTEMD_UNIT),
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

fn stop_service() -> Result<()> {
    match std::env::consts::OS {
        "macos" => run("launchctl", &["bootout", &format!("{}/{LAUNCHD_LABEL}", launchd_domain()?)]),
        "linux" => run("systemctl", &["--user", "disable", "--now", SYSTEMD_UNIT]),
        _ => {
            let _ = run("schtasks", &["/End", "/TN", WINDOWS_TASK]);
            run("schtasks", &["/Delete", "/F", "/TN", WINDOWS_TASK])
        }
    }
}

pub fn install_service(config: Option<PathBuf>, dry_run: bool) -> Result<()> {
    let config = std::path::absolute(config.unwrap_or_else(default_runner_config_path))?;
    let spec = ServiceSpec {
        exe: std::env::current_exe()?.display().to_string(),
        config: config.display().to_string(),
        log: skein_home_dir().join("runner.log").display().to_string(),
        env: ["PATH", "SKEIN_HOME"]
            .into_iter()
            .filter_map(|k| std::env::var(k).ok().map(|v| (k, v)))
            .collect(),
        user: format!(
            "{}\\{}",
            std::env::var("USERDOMAIN").unwrap_or_default(),
            std::env::var("USERNAME").unwrap_or_default()
        ),
    };
    let (path, text) = service_file(&spec)?;
    if dry_run {
        println!("# {}\n{text}", path.display());
        return Ok(());
    }
    // A service with a broken allowlist would only fail again and again out of sight.
    let cfg = load_runner_config(&config)
        .context("set up the allowlist first: skein runner init --project <slug> --path <folder>")?;
    if cfg.projects.is_empty() {
        bail!("{} allows no projects yet; run `skein runner init` first", config.display());
    }

    std::fs::create_dir_all(skein_home_dir())?;
    std::fs::create_dir_all(path.parent().unwrap_or(Path::new(".")))?;
    if path.exists() {
        let _ = stop_service();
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
        "macos" => run("launchctl", &["bootstrap", &launchd_domain()?, &file])?,
        "linux" => {
            run("systemctl", &["--user", "daemon-reload"])?;
            run("systemctl", &["--user", "enable", "--now", SYSTEMD_UNIT])?;
            println!("To keep it running while you are logged out: loginctl enable-linger");
        }
        _ => {
            run("schtasks", &["/Create", "/F", "/TN", WINDOWS_TASK, "/XML", &file])?;
            run("schtasks", &["/Run", "/TN", WINDOWS_TASK])?;
        }
    }
    println!("The runner is installed and starts at every login ({file}).");
    println!("Allowed projects: {}", cfg.projects.keys().cloned().collect::<Vec<_>>().join(", "));
    println!("Remove it with: skein runner uninstall-service");
    Ok(())
}

pub fn uninstall_service() -> Result<()> {
    let path = service_file(&ServiceSpec {
        exe: String::new(),
        config: String::new(),
        log: String::new(),
        env: vec![],
        user: String::new(),
    })?
    .0;
    if !path.exists() {
        println!("The runner service is not installed.");
        return Ok(());
    }
    let stopped = stop_service();
    std::fs::remove_file(&path)?;
    if std::env::consts::OS == "linux" {
        let _ = run("systemctl", &["--user", "daemon-reload"]);
    }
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
            config: "/home/o'neil/$x/runner.toml".into(),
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

        let task = windows_task_xml(&spec());
        assert!(task.contains("<UserId>PC\\Sam &amp; Co</UserId>"));
        assert!(task.contains("InteractiveToken") && task.contains("LogonTrigger"));
        assert!(task.contains("&quot;&amp; '/opt/A &amp; B/100%/skein' runner start --config '/home/o''neil/$x/runner.toml'&quot;"), "{task}");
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
