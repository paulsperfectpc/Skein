//! `docs/COMMANDS.md` and `docs/SETTINGS.md` each hold one part that the program writes itself:
//! the help of every command, and every setting with its default. These tests fail when that
//! part no longer says what the program says. To write it again after a change:
//!
//!   SKEIN_DOCS_WRITE=1 cargo test -p skein-cli --test docs_reference
//!
//! Everything outside the two marker lines is written by hand and is not touched.
//!
//! The last two tests read every Markdown file of the repository. They fail when a link between
//! the documents leads to a file or a heading that is not there, and when a document under `docs/`
//! cannot be reached from `docs/README.md`. They do not open addresses on the internet.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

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

/// The Markdown files below a folder, without build folders and hidden folders.
fn documents(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let (path, name) = (entry.path(), entry.file_name().to_string_lossy().to_string());
        if path.is_dir() {
            let skip = matches!(name.as_str(), "target" | "node_modules" | "dist") || (name.starts_with('.') && name != ".github");
            if !skip {
                documents(&path, out);
            }
        } else if name.ends_with(".md") {
            out.push(path);
        }
    }
}

/// A document without its code blocks, where `](` and `#` mean something else.
fn prose(text: &str) -> String {
    let mut code = false;
    let mut out = String::new();
    for line in text.lines() {
        if line.trim_start().starts_with("```") {
            code = !code;
        } else if !code {
            out.push_str(line);
            out.push('\n');
        }
    }
    out
}

/// Where the links and pictures of a text lead: what stands in `](...)`.
fn link_targets(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = text;
    while let Some(at) = rest.find("](") {
        rest = &rest[at + 2..];
        let target = &rest[..rest.find(')').unwrap_or(0)];
        if !target.is_empty() && !target.contains(char::is_whitespace) {
            out.push(target.to_string());
        }
    }
    out
}

/// The anchors of a document: the ones GitHub makes from its headings, and its own `<a id="...">`.
fn anchors(text: &str) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    for line in prose(text).lines() {
        let title = line.trim_start_matches('#');
        if (1..=6).contains(&(line.len() - title.len())) && title.starts_with(' ') {
            // A link in a heading counts with its words only.
            let mut words = String::new();
            let mut rest = title.trim();
            while let Some(at) = rest.find("](") {
                words.push_str(&rest[..at]);
                rest = rest[at..].find(')').map_or("", |end| &rest[at + end + 1..]);
            }
            words.push_str(rest);
            let kept = words.to_lowercase().chars().filter(|c| c.is_alphanumeric() || matches!(c, '_' | '-' | ' ')).collect::<String>();
            out.insert(kept.replace(' ', "-"));
        }
        for piece in line.split("<a id=\"").skip(1) {
            out.insert(piece[..piece.find('"').unwrap_or(0)].to_string());
        }
    }
    out
}

/// A link inside the repository as (file it leads to, anchor). None for an address on the internet.
fn inside(from: &Path, target: &str) -> Option<(PathBuf, String)> {
    if ["http://", "https://", "mailto:"].iter().any(|start| target.starts_with(start)) {
        return None;
    }
    let (path, anchor) = target.split_once('#').unwrap_or((target, ""));
    let to = if path.is_empty() { from.to_path_buf() } else { from.parent()?.join(path) };
    Some((to, anchor.to_string()))
}

#[test]
fn every_link_between_the_documents_leads_somewhere() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut files = Vec::new();
    documents(&root, &mut files);
    let (mut count, mut broken) = (0, Vec::new());
    for file in &files {
        let text = std::fs::read_to_string(file).unwrap_or_default();
        let name = file.strip_prefix(&root).unwrap_or(file).display().to_string();
        for target in link_targets(&prose(&text)) {
            let Some((to, anchor)) = inside(file, &target) else { continue };
            count += 1;
            if !to.exists() {
                broken.push(format!("{name}: {target} (no such file)"));
            } else if !anchor.is_empty()
                && to.extension().is_some_and(|e| e == "md")
                && !anchors(&std::fs::read_to_string(&to).unwrap_or_default()).contains(&anchor)
            {
                broken.push(format!("{name}: {target} (no such heading)"));
            }
        }
    }
    assert!(count > 100, "the documents were read: {count} links");
    assert!(broken.is_empty(), "links that lead nowhere:\n{}", broken.join("\n"));
}

#[test]
fn every_document_under_docs_can_be_reached_from_the_docs_home() {
    let docs = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../docs").canonicalize().expect("docs/ is there");
    let (mut reached, mut todo) = (BTreeSet::new(), vec![docs.join("README.md")]);
    while let Some(file) = todo.pop() {
        let Ok(file) = file.canonicalize() else { continue };
        if file.extension().is_some_and(|e| e == "md") && reached.insert(file.clone()) {
            let text = std::fs::read_to_string(&file).unwrap_or_default();
            todo.extend(link_targets(&prose(&text)).iter().filter_map(|target| inside(&file, target)).map(|(to, _)| to));
        }
    }
    let mut all = Vec::new();
    documents(&docs, &mut all);
    let orphans: Vec<String> = all
        .iter()
        .filter(|file| !reached.contains(*file))
        .map(|file| file.file_name().unwrap().to_string_lossy().to_string())
        .collect();
    assert!(all.len() > 20, "docs/ was read: {} documents", all.len());
    assert!(orphans.is_empty(), "no link leads from docs/README.md to: {}", orphans.join(", "));
}
