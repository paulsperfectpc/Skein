//! `skein uninstall`: takes Skein off this computer in one go. It says first what it found, asks once, and asks
//! separately before it deletes anything that cannot be downloaded again. A Hub that lives on this computer is never
//! touched: this only removes what makes a computer a visitor of a Hub.

use anyhow::{bail, Result};
use std::io::{IsTerminal, Write};
use std::path::{Path, PathBuf};

use crate::client::SkeinClient;
use crate::{hubs, install, runner, service};
use skein_core::config::{hub_dir, skein_home_dir, ClientConfig};

pub struct Options {
    /// Only say what would go.
    pub dry_run: bool,
    /// Do not ask. The data stays unless `delete_data` says otherwise.
    pub yes: bool,
    pub delete_data: bool,
    /// Also while an agent that Skein started is at work: it is stopped.
    pub force: bool,
}

/// What Skein keeps for one Hub on this computer, and in its own folder. Only these names are ever deleted, so
/// anything else a person put there stays, and so does a Hub that lives in the same folder.
const OWN_FILES: [&str; 8] =
    ["client.toml", "runner.toml", "runner.key", "device.nk", "metrics_cache.json", "runner.log", "worker.json", "claude-for-others.json"];
const OWN_FOLDERS: [&str; 6] = ["spool", "listen", "hubs", "apps", "doing", "sessions"];
const PROGRAM_FILES: [&str; 5] = ["skein", "skein-tray", "skein.exe", "skein-tray.exe", "WebView2Loader.dll"];

/// On Windows the settings window of the icon keeps its browser data in this folder, next to the program.
const TRAY_BROWSER_DATA: &str = "skein-tray.exe.WebView2";

/// Everything Skein put on this computer, as far as it is there.
struct Found {
    service: bool,
    tray_at_login: bool,
    tools: Vec<PathBuf>,
    /// The Hubs this computer is signed in to: the name of its folder, and the address.
    hubs: Vec<(String, String)>,
    program: Vec<PathBuf>,
    /// Built from source: the files belong to a build folder, not to an installation.
    own_build: bool,
    /// Other programs live in the program's folder. Then the folder stays, and it stays in the PATH.
    shared_folder: bool,
    /// A second installation with a home folder of its own: only what starts this very program is its own.
    only_this: Option<String>,
    home: PathBuf,
    own_data: Vec<PathBuf>,
    /// Memory events that waited for a Hub and were never sent.
    unsent: usize,
    hub_here: Option<PathBuf>,
}

fn look(home_dir: &Path, exe: &Path) -> Found {
    let program_dir = exe.parent().unwrap_or(Path::new("."));
    let home = skein_home_dir();
    let only_this = service::custom_skein_home().map(|_| exe.display().to_string());
    let program = program_files(program_dir);
    let there = |names: &[&str], is_dir: bool| -> Vec<PathBuf> {
        (names.iter().map(|n| home.join(n))).filter(|p| if is_dir { p.is_dir() } else { p.is_file() }).collect()
    };
    let mut own_data = there(&OWN_FILES, false);
    own_data.extend(there(&OWN_FOLDERS, true));
    let spools = std::iter::once(home.join("spool")).chain(
        std::fs::read_dir(home.join("hubs")).into_iter().flatten().flatten().map(|hub| hub.path().join("spool")),
    );
    let unsent = spools.map(|dir| std::fs::read_dir(dir).map_or(0, |files| files.count())).sum();
    // A Hub keeps its database in `hub`, unless its owner chose another place. That place is theirs to know.
    let hub_here = Some(home.join("hub")).filter(|dir| dir.join("skein.sqlite3").is_file());
    let text = program_dir.display().to_string().replace('\\', "/");
    Found {
        service: service::is_installed(),
        tray_at_login: service::tray_at_login(),
        tools: install::remove_from_ai_tools(home_dir, false, only_this.as_deref()),
        hubs: hubs::list().into_iter().filter(|h| !h.url.is_empty()).map(|h| (h.id, h.url)).collect(),
        shared_folder: !only_skein_lives_in(program_dir, &program),
        program,
        only_this,
        own_build: text.contains("/target/debug") || text.contains("/target/release"),
        home,
        own_data,
        unsent,
        hub_here,
    }
}

/// Whether a folder holds nothing but Skein's own program files. Only then is it Skein's folder, which may leave the
/// PATH: in a folder that other programs share (`C:\tools`, `~/.local/bin`) they would no longer be found.
fn only_skein_lives_in(dir: &Path, program: &[PathBuf]) -> bool {
    std::fs::read_dir(dir).is_ok_and(|entries| entries.flatten().all(|entry| program.contains(&entry.path()) || entry.file_name() == TRAY_BROWSER_DATA))
}

/// The program, and what an update may have left beside it.
fn program_files(dir: &Path) -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            let name = path.file_name().and_then(|n| n.to_str()).unwrap_or_default();
            path.is_file() && PROGRAM_FILES.iter().any(|own| name == *own || name.starts_with(&format!("{own}.old")) || name == format!("{own}.new"))
        })
        .collect();
    files.sort();
    files
}

fn say(found: &Found, program_dir: &Path) {
    println!("Skein found this on this computer:");
    if found.service {
        println!("  - Skein Connect, which starts your agents, and its entry at login");
    }
    if found.tray_at_login {
        println!("  - The icon of Skein Connect next to the clock, and its entry at login");
    }
    for file in &found.tools {
        println!("  - Skein's own entries in {} (everything else in that file stays)", file.display());
    }
    for (_, url) in &found.hubs {
        println!("  - This computer's sign-in at {url}: its key stops working there");
    }
    if found.own_build {
        println!("  (This skein was built from source in {}. Its files stay where they are.)", program_dir.display());
    } else {
        for file in &found.program {
            println!("  - The program {}", file.display());
        }
        if cfg!(windows) && !found.program.is_empty() {
            if found.shared_folder {
                println!("  ({} stays in your PATH, because other programs live in that folder too.)", program_dir.display());
            } else {
                println!("  - The entry for {} in your PATH", program_dir.display());
            }
        }
    }
    if found.hub_here.is_some() {
        println!("  - With the program: Skein Server on this computer stops. It starts again, with everything in it, once Skein is installed again");
    }
    if found.only_this.is_some() {
        println!("  (This Skein has a folder of its own, {}. Only what starts this very program is taken out of your AI tools.)", found.home.display());
    }
    let nothing = !found.service && !found.tray_at_login && found.tools.is_empty() && found.hubs.is_empty() && (found.own_build || found.program.is_empty());
    if nothing {
        println!("  Nothing: no Skein Connect, no entries in AI tools, no sign-in and no program.");
    }
    println!();
    if found.own_data.is_empty() {
        println!("Skein keeps no data of its own in {}.", found.home.display());
    } else {
        println!("Skein's own settings and keys are in {}. They are kept unless you say otherwise.", found.home.display());
        if found.unsent > 0 {
            let events = if found.unsent == 1 { "1 memory event that was".to_string() } else { format!("{} memory events that were", found.unsent) };
            println!("  With them: {events} written while no Skein answered, and never sent.");
        }
    }
    if let Some(hub) = &found.hub_here {
        println!("A Skein Server lives on this computer, in {}. This command never deletes one:", hub.display());
        println!("its chats, memory, files and keys stay exactly where they are. But the program that runs it goes,");
        println!("so this Skein is off, for everybody who uses it, until Skein is installed here again.");
    }
}

fn ask(question: &str) -> bool {
    print!("{question} [y/N] ");
    let _ = std::io::stdout().flush();
    let mut answer = String::new();
    std::io::stdin().read_line(&mut answer).is_ok() && matches!(answer.trim().to_ascii_lowercase().as_str(), "y" | "yes")
}

/// Signs this computer out at each Hub, so that its key is worth nothing there. A Hub that does not answer, or one
/// from before 3.3 that has no such door, is named: then its owner removes the computer by hand.
async fn sign_out(hubs: &[(String, String)]) {
    for (id, url) in hubs {
        let client = SkeinClient::from_config(ClientConfig::load_from(&hub_dir(id)));
        let gone = tokio::time::timeout(std::time::Duration::from_secs(10), client.delete_path("/api/v1/computers/me")).await;
        match gone {
            Ok(Ok(())) => println!("Signed out at {url}. Its key no longer works there."),
            _ => println!(
                "{url} did not take the sign-out (it does not answer, or it is older than 3.3). To make this computer's key worthless, remove the computer there: Settings, Computers."
            ),
        }
    }
}

fn delete_own_data(found: &Found) -> Vec<PathBuf> {
    for path in &found.own_data {
        let _ = if path.is_dir() { std::fs::remove_dir_all(path) } else { std::fs::remove_file(path) };
    }
    // The folder itself only when nothing is left in it. What is left is not Skein's to delete.
    let _ = std::fs::remove_dir(&found.home);
    std::fs::read_dir(&found.home).into_iter().flatten().flatten().map(|entry| entry.path()).collect()
}

/// What the helper on Windows does after this program has ended. Each step stands for itself: one that fails does
/// not take the next one with it. The folder only goes when it is empty (asked first, because without a person to
/// answer PowerShell turns its question about a folder that is not empty into an error). And it only leaves the PATH
/// when the folder was Skein's alone.
const WINDOWS_HELPER: &str = "$ErrorActionPreference = 'SilentlyContinue'; Start-Sleep -Seconds 3; \
    $env:SKEIN_GONE -split '\\|' | Where-Object { $_ } | ForEach-Object { try { Remove-Item -LiteralPath $_ -Recurse -Force -Confirm:$false -ErrorAction Stop } catch {} }; \
    try { if (-not (Get-ChildItem -LiteralPath $env:SKEIN_GONE_DIR -Force)) { Remove-Item -LiteralPath $env:SKEIN_GONE_DIR -Force -Confirm:$false -ErrorAction Stop } } catch {}; \
    if ($env:SKEIN_GONE_FROM_PATH -eq '1') { try { \
      $key = Get-Item 'HKCU:\\Environment'; $path = [string]$key.GetValue('Path', '', 'DoNotExpandEnvironmentNames'); \
      $kept = ($path -split ';' | Where-Object { $_ -and $_.TrimEnd('\\') -ne $env:SKEIN_GONE_DIR.TrimEnd('\\') }) -join ';'; \
      if ($kept -ne $path) { Set-ItemProperty 'HKCU:\\Environment' Path $kept -Type ExpandString; [Environment]::SetEnvironmentVariable('SKEIN_PATH_REFRESH', $null, 'User') } \
    } catch {} }";

/// Deletes the program. On Windows a program that runs cannot be deleted, and this one runs right now, maybe also
/// inside an AI tool that is open. It can be renamed, though: so it is out of the way of a new installation at once,
/// and a helper that outlives this program deletes the files a moment later. What is still open then stays under
/// its `.old` name, also after that tool is closed, and the next installation clears it.
fn remove_program(files: &[PathBuf], dir: &Path, shared_folder: bool) -> Vec<PathBuf> {
    let mut left = Vec::new();
    for file in files {
        if std::fs::remove_file(file).is_ok() {
            continue;
        }
        let aside = PathBuf::from(format!("{}.old.{}", file.display(), &uuid::Uuid::new_v4().simple().to_string()[..6]));
        left.push(if std::fs::rename(file, &aside).is_ok() { aside } else { file.clone() });
    }
    let browser_data = dir.join(TRAY_BROWSER_DATA);
    if !files.is_empty() && browser_data.is_dir() && std::fs::remove_dir_all(&browser_data).is_err() {
        left.push(browser_data); // the window's helpers take a moment to let go of it
    }
    if cfg!(windows) {
        // The paths travel in the environment and never as part of the command, whatever letters a folder has.
        let script = WINDOWS_HELPER;
        let mut helper = std::process::Command::new("powershell");
        helper
            .args(["-NoProfile", "-NonInteractive", "-WindowStyle", "Hidden", "-Command", script])
            .env("SKEIN_GONE", left.iter().map(|p| p.display().to_string()).collect::<Vec<_>>().join("|"))
            .env("SKEIN_GONE_DIR", dir)
            .env("SKEIN_GONE_FROM_PATH", if shared_folder { "" } else { "1" })
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            // CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW: it outlives this program and shows no window.
            helper.creation_flags(0x0800_0200);
        }
        let _ = helper.spawn();
    } else {
        let _ = std::fs::remove_dir(dir); // only when it is empty, such as a folder of its own
    }
    left
}

/// Ends the icon's own program, and only the one of this installation.
fn close_tray(dir: &Path) {
    let tray = dir.join(format!("skein-tray{}", std::env::consts::EXE_SUFFIX));
    if cfg!(windows) {
        let script = "Get-CimInstance Win32_Process | Where-Object { $_.ExecutablePath -eq $env:SKEIN_TRAY } | ForEach-Object { Stop-Process -Id $_.ProcessId -Force -ErrorAction SilentlyContinue }";
        let _ = std::process::Command::new("powershell")
            .args(["-NoProfile", "-NonInteractive", "-WindowStyle", "Hidden", "-Command", script])
            .env("SKEIN_TRAY", &tray)
            .stdin(std::process::Stdio::null())
            .output();
    } else {
        // -x with -f: the whole command line has to be this program, with or without its `--home`.
        let _ = std::process::Command::new("pkill").args(["-f", &format!("^{}( |$)", regex_escape(&tray.display().to_string()))]).output();
    }
}

fn regex_escape(text: &str) -> String {
    text.chars().flat_map(|c| if c.is_ascii_alphanumeric() || c == '/' || c == '-' || c == '_' { vec![c] } else { vec!['\\', c] }).collect()
}

pub async fn run(options: Options) -> Result<()> {
    // Taking Skein away is for the person at this computer, like everything else about what it may do here.
    runner::refuse_for_woken_agents()?;
    let exe = std::env::current_exe()?;
    let program_dir = exe.parent().map(Path::to_path_buf).unwrap_or_default();
    let home_dir = dirs::home_dir().unwrap_or_else(|| PathBuf::from("."));
    let found = look(&home_dir, &exe);
    say(&found, &program_dir);
    if options.dry_run {
        println!("\nNothing was changed. Run `skein uninstall` without --dry-run to remove it.");
        return Ok(());
    }
    let someone_there = std::io::stdin().is_terminal();
    if !options.yes {
        if !someone_there {
            bail!("nobody is there to answer. Add --yes to remove what is listed above (the data stays), or --dry-run to only look");
        }
        println!();
        let question = if found.hub_here.is_some() { "Remove all of this, and stop Skein Server on this computer until Skein is installed again?" } else { "Remove all of this?" };
        if !ask(question) {
            println!("Nothing was changed.");
            return Ok(());
        }
    }
    let delete_data = !found.own_data.is_empty()
        && (options.delete_data
            || (!options.yes && someone_there && ask(&format!("Also delete Skein's own settings and keys in {}? When in doubt, keep them", found.home.display()))));

    if found.service {
        hubs::refuse_while_working(options.force)?;
    }
    println!();
    // First, while the keys are still there.
    sign_out(&found.hubs).await;
    // From here on nothing ends the command halfway: the key is dead already, so a computer that kept its hooks and
    // its program would only be broken. What does not work is named at the end, and everything else still goes.
    let mut failed: Vec<String> = Vec::new();
    if found.service {
        if let Err(e) = service::uninstall_service() {
            failed.push(format!("Skein Connect, which starts your agents, is still set up ({e:#}). Try: skein runner uninstall-service"));
        }
    }
    if found.tray_at_login {
        if let Err(e) = service::set_tray_at_login(false) {
            failed.push(format!("the icon still starts at login ({e:#})"));
        }
    }
    if !found.own_build {
        close_tray(&program_dir);
    }
    for file in install::remove_from_ai_tools(&home_dir, true, found.only_this.as_deref()) {
        println!("Took Skein's entries out of {}.", file.display());
    }
    if delete_data {
        let rest = delete_own_data(&found);
        println!("Deleted Skein's own settings and keys in {}.", found.home.display());
        if !rest.is_empty() && found.hub_here.is_none() {
            println!("Left there, because Skein did not put it there: {}", rest.iter().map(|p| p.display().to_string()).collect::<Vec<_>>().join(", "));
        }
    } else if !found.own_data.is_empty() {
        println!("Kept: Skein's own settings and keys in {}. A new installation finds them again.", found.home.display());
    }
    if !found.own_build {
        let left = remove_program(&found.program, &program_dir, found.shared_folder);
        if left.is_empty() && !cfg!(windows) {
            println!("The program is gone from {}.", program_dir.display());
        } else if cfg!(windows) {
            if found.shared_folder {
                println!("The program goes in a few seconds. {} stays in your PATH, because other programs live in that folder too.", program_dir.display());
            } else {
                println!("The program goes in a few seconds, and {} leaves your PATH. Open terminals have to be opened again to know.", program_dir.display());
            }
            println!("If an AI tool that uses Skein is still open, one file stays in that folder under an .old name. It does nothing there. Delete it once the tool is closed, or leave it: a new installation clears it.");
        } else {
            failed.push(format!("these files could not be deleted: {}", left.iter().map(|p| p.display().to_string()).collect::<Vec<_>>().join(", ")));
        }
    }
    println!();
    if let Some(hub) = &found.hub_here {
        println!("Skein Server on this computer cannot start again until Skein is installed again. Its data is untouched in {}.", hub.display());
    }
    if !failed.is_empty() {
        println!("Skein is off this computer, except for this:");
        for what in &failed {
            println!("  - {what}");
        }
        println!("To come back: https://github.com/paulsperfectpc/Skein#start-in-a-few-minutes");
        bail!("not everything could be removed, see above");
    }
    println!("Skein is off this computer. AI tools that are open keep their old settings until you start them again.");
    println!("To come back: https://github.com/paulsperfectpc/Skein#start-in-a-few-minutes");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_skeins_own_program_files_go() {
        let dir = skein_core::test_dir::TestDir::made("uninstall_program");
        for name in ["skein", "skein-tray", "skein.exe.old.ab12cd", "skein.new", "skeinlike", "notes.txt", "rustc"] {
            std::fs::write(dir.join(name), "x").unwrap();
        }
        std::fs::create_dir(dir.join("skein.old")).unwrap();
        let names = |files: &[PathBuf]| files.iter().map(|f| f.file_name().unwrap().to_str().unwrap().to_string()).collect::<Vec<_>>();
        let found = program_files(&dir);
        assert_eq!(names(&found), ["skein", "skein-tray", "skein.exe.old.ab12cd", "skein.new"]);
        // Other programs live here too, so on Windows the folder would stay in the PATH.
        assert!(!only_skein_lives_in(&dir, &found));
        let own = skein_core::test_dir::TestDir::made("uninstall_own_folder");
        for name in ["skein.exe", "skein-tray.exe", "WebView2Loader.dll", "skein.exe.old.12ab34"] {
            std::fs::write(own.join(name), "x").unwrap();
        }
        std::fs::create_dir_all(own.join(TRAY_BROWSER_DATA).join("EBWebView")).unwrap();
        assert!(only_skein_lives_in(&own, &program_files(&own)));
        if !cfg!(windows) {
            assert!(remove_program(&program_files(&own), &own, false).is_empty());
            assert!(!own.exists(), "its own folder goes, with the window's browser data");
        }
        // The helper never asks and never stops at a folder that is not empty, and touches the PATH only when told.
        assert!(WINDOWS_HELPER.contains("if (-not (Get-ChildItem") && WINDOWS_HELPER.contains("SKEIN_GONE_FROM_PATH -eq '1'"));
        if !cfg!(windows) {
            assert!(remove_program(&found, &dir, true).is_empty());
            let mut left: Vec<String> = std::fs::read_dir(&*dir).unwrap().flatten().map(|e| e.file_name().into_string().unwrap()).collect();
            left.sort();
            assert_eq!(left, ["notes.txt", "rustc", "skein.old", "skeinlike"], "and the folder stays, because it is not empty");
        }
        assert_eq!(regex_escape("/opt/my apps/skein-tray.exe"), "/opt/my\\ apps/skein-tray\\.exe");
    }
}
