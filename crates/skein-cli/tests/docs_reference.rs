//! `docs/COMMANDS.md` and `docs/SETTINGS.md` each hold one part that the program writes itself:
//! the help of every command, and every setting with its default. These tests fail when that
//! part no longer says what the program says. To write it again after a change:
//!
//!   SKEIN_DOCS_WRITE=1 cargo test -p skein-cli --test docs_reference
//!
//! Everything outside the two marker lines is written by hand and is not touched.

use std::collections::BTreeMap;
use std::path::PathBuf;

const START: &str = "<!-- written by the program: start -->";
const END: &str = "<!-- written by the program: end -->";

/// What `skein <path> --help` prints, in a home folder of its own.
fn help(path: &[String]) -> String {
    let home = std::env::temp_dir().join(format!("skein-docs-{}", std::process::id()));
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_skein"))
        .args(path)
        .arg("--help")
        .env("HOME", &home)
        .env("USERPROFILE", &home)
        .env("SKEIN_HOME", home.join("skein"))
        .env("NO_COLOR", "1")
        .output()
        .expect("skein starts");
    let text = String::from_utf8_lossy(&out.stdout).replace("\r\n", "\n");
    text.lines().map(str::trim_end).collect::<Vec<_>>().join("\n").trim_end().to_string()
}

/// The names under "Commands:" in a help text.
fn subcommands(help: &str) -> Vec<String> {
    help.lines()
        .skip_while(|l| l.trim() != "Commands:")
        .skip(1)
        .take_while(|l| !l.trim().is_empty())
        .filter_map(|l| l.split_whitespace().next())
        .filter(|name| *name != "help")
        .map(str::to_string)
        .collect()
}

fn commands_part(path: &mut Vec<String>, out: &mut String) {
    let text = help(path);
    let name = std::iter::once("skein").chain(path.iter().map(String::as_str)).collect::<Vec<_>>().join(" ");
    out.push_str(&format!("### `{name}`\n\n```text\n{text}\n```\n\n"));
    for sub in subcommands(&text) {
        path.push(sub);
        commands_part(path, out);
        path.pop();
    }
}

/// `SKEIN_...` variables and the setting each one replaces, read from `apply_env_overrides`.
fn env_overrides() -> BTreeMap<String, String> {
    let source = include_str!("../../skein-core/src/config.rs");
    let from = source.find("pub fn apply_env_overrides").expect("apply_env_overrides is in config.rs");
    let body = &source[from..from + source[from..].find("pub fn resolved_data_dir").expect("end of the overrides")];
    let mut found = BTreeMap::new();
    for piece in body.split("std::env::var(\"").skip(1) {
        let var = &piece[..piece.find('"').unwrap()];
        let Some(at) = piece.find("self.") else { continue };
        let key: String = piece[at + 5..].chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '.').collect();
        found.entry(key).or_insert_with(|| var.to_string());
    }
    found
}

fn flatten(prefix: &str, value: &serde_json::Value, out: &mut BTreeMap<String, String>) {
    match value {
        serde_json::Value::Object(map) => {
            for (k, v) in map {
                flatten(&if prefix.is_empty() { k.clone() } else { format!("{prefix}.{k}") }, v, out);
            }
        }
        serde_json::Value::Null => {
            out.insert(prefix.to_string(), "not set".to_string());
        }
        // The settings hold small numbers like 0.1 in 32 bits. Show them as they are written.
        serde_json::Value::Number(n) if !n.is_i64() && !n.is_u64() => {
            out.insert(prefix.to_string(), format!("`{}`", n.as_f64().unwrap_or_default() as f32));
        }
        other => {
            out.insert(prefix.to_string(), format!("`{other}`"));
        }
    }
}

fn settings_part() -> String {
    let mut cfg = skein_core::config::SkeinConfig::default();
    // Left out of the file while empty. Named here so that the table shows them.
    cfg.hub.nats_token = Some(String::new());
    cfg.hub.nats_token_file = Some(String::new());
    cfg.memory.computer = Some(String::new());
    cfg.memory.api_key_env = Some(String::new());
    let mut keys = BTreeMap::new();
    flatten("", &serde_json::to_value(&cfg).unwrap(), &mut keys);
    let env = env_overrides();
    let mut out = String::from("| Setting in `config.toml` | Default | Environment variable |\n| :--- | :--- | :--- |\n");
    for (key, default) in keys {
        let default = if default == "`\"\"`" { "not set".to_string() } else { default };
        let var = env.get(&key).map(|v| format!("`{v}`")).unwrap_or_default();
        out.push_str(&format!("| `{key}` | {default} | {var} |\n"));
    }
    out
}

/// Compares the part between the markers with what the program says, or writes it.
fn check(file: &str, part: &str) {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../docs").join(file);
    let doc = std::fs::read_to_string(&path).unwrap_or_else(|_| panic!("docs/{file} is missing")).replace("\r\n", "\n");
    let (a, b) = (doc.find(START).expect("start marker") + START.len(), doc.find(END).expect("end marker"));
    let wanted = format!("\n\n{}\n\n", part.trim_end());
    if std::env::var("SKEIN_DOCS_WRITE").is_ok() {
        std::fs::write(&path, format!("{}{wanted}{}", &doc[..a], &doc[b..])).unwrap();
        return;
    }
    assert!(
        doc[a..b] == wanted,
        "docs/{file} no longer says what the program says. Write it again with: SKEIN_DOCS_WRITE=1 cargo test -p skein-cli --test docs_reference"
    );
}

#[test]
fn the_command_reference_says_what_the_program_says() {
    let mut part = String::new();
    commands_part(&mut Vec::new(), &mut part);
    assert!(part.contains("### `skein runner allow-edits`"), "the help of the subcommands was read");
    check("COMMANDS.md", &part);
}

#[test]
fn the_settings_reference_says_what_the_program_says() {
    let part = settings_part();
    assert!(part.contains("| `hub.http_addr` | `\"0.0.0.0:8787\"` | `SKEIN_HTTP_ADDR` |"), "{part}");
    check("SETTINGS.md", &part);
}
