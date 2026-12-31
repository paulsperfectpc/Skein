//! Safe, name-only local project folder discovery for `skein setup` and `skein-tray`.
//!
//! Privacy and safety guarantees:
//! - Inspects directory and file NAMES only — never opens or reads file contents.
//! - Searches at most 3 levels deep from the chosen root.
//! - Never follows symlinks or directory junctions.
//! - Skips hidden folders and common build/system/cache directories.
//! - Stops descending into a folder once a project marker is found (no project inside another).
//! - The home folder itself and filesystem/drive roots may be searched, but are never returned
//!   as projects themselves.

use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::path::{Component, Path, PathBuf};

use crate::client::sanitize_slug;

pub const MAX_SEARCH_DEPTH: usize = 3;
const MAX_DIRS_VISITED: usize = 20_000;
const MAX_PROJECTS_FOUND: usize = 500;

/// Exact filenames/dirnames that mark a folder as a software project (matched by name only).
const EXACT_MARKERS: &[&str] = &[
    ".git",
    "Cargo.toml",
    "package.json",
    "pyproject.toml",
    "go.mod",
    "pom.xml",
    "build.gradle",
    "build.gradle.kts",
    "composer.json",
    "Gemfile",
    "mix.exs",
    "Package.swift",
    "CMakeLists.txt",
    "Makefile",
    "setup.py",
    "deno.json",
    "bun.lockb",
    "project.godot",
];

/// File extensions (lowercase, without leading dot) that mark a folder as a project.
const EXTENSION_MARKERS: &[&str] = &[
    "sln",
    "csproj",
    "fsproj",
    "vbproj",
    "xcodeproj",
    "xcworkspace",
];

/// Directory names (lowercased) that are always skipped during discovery.
const SKIP_DIRS: &[&str] = &[
    "node_modules",
    "target",
    "vendor",
    "venv",
    "__pycache__",
    "bower_components",
    "pods",
    "deriveddata",
    "library",
    "appdata",
    "application data",
    "local settings",
    "program files",
    "program files (x86)",
    "programdata",
    "windows",
    "system volume information",
    "$recycle.bin",
    "recovery",
    "perflogs",
    "applications",
    "movies",
    "music",
    "pictures",
    "photos",
    "public",
    "downloads",
    "onedrivetemp",
    "saved games",
    "contacts",
    "favorites",
    "links",
    "searches",
    "videos",
    "start menu",
    "templates",
    "cookies",
    "nethood",
    "printhood",
    "recent",
    "sendto",
    "proc",
    "sys",
    "run",
    "tmp",
    "var",
    "etc",
    "usr",
    "sbin",
    "snap",
    "lost+found",
    "system",
    "volumes",
];

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DiscoveredProject {
    /// Display name of the project folder (e.g. `Skein` or `my-app`).
    pub name: String,
    /// Normalized default project slug (e.g. `skein` or `my-app`).
    pub slug: String,
    /// Clean absolute path on this computer (never sent to the Hub).
    pub path: String,
    /// Project marker filename/dirname that identified this folder (e.g. `.git`, `Cargo.toml`).
    pub marker: String,
}

/// Strips the Windows verbatim `\\?\` prefix so paths stay readable and consistent in `runner.toml`.
pub fn clean_path(path: &Path) -> PathBuf {
    #[cfg(windows)]
    {
        let s = path.to_string_lossy();
        if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
            return PathBuf::from(format!(r"\\{rest}"));
        }
        if let Some(rest) = s.strip_prefix(r"\\?\") {
            return PathBuf::from(rest);
        }
    }
    path.to_path_buf()
}

/// Produces a normalized comparison key for paths (resolving canonical form where possible and
/// folding ASCII case on Windows so `C:\Users\Alice` and `c:\users\alice` compare equal).
pub fn path_key(path: &Path) -> String {
    let resolved = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    let cleaned = clean_path(&resolved);
    let raw = cleaned.to_string_lossy().replace('\\', "/");
    let trimmed = if raw.len() > 1 && !(raw.len() == 3 && raw.ends_with(":/")) {
        raw.trim_end_matches('/').to_string()
    } else {
        raw
    };
    if cfg!(windows) {
        trimmed.to_ascii_lowercase()
    } else {
        trimmed
    }
}

/// Returns `true` if `path` is a filesystem root (`/`, `C:\`, `\\server\share\`), the user's
/// home directory itself or a folder above it — folders that may be *searched*, but must never be opened as a project.
pub fn is_forbidden_project_root(path: &Path, home: Option<&Path>) -> bool {
    let resolved = clean_path(&path.canonicalize().unwrap_or_else(|_| path.to_path_buf()));
    if is_filesystem_root(&resolved) || is_filesystem_root(path) {
        return true;
    }
    if let Some(h) = home {
        if Path::new(&path_key(h)).starts_with(path_key(&resolved)) {
            return true;
        }
    }
    false
}

fn is_filesystem_root(path: &Path) -> bool {
    if path.parent().is_none() {
        return true;
    }
    // Handle bare Windows drive roots or paths with only Prefix + RootDir components.
    let mut non_root_count = 0usize;
    let mut has_root_or_prefix = false;
    for comp in path.components() {
        match comp {
            Component::Prefix(_) | Component::RootDir => has_root_or_prefix = true,
            Component::CurDir => {}
            Component::Normal(_) | Component::ParentDir => non_root_count += 1,
        }
    }
    has_root_or_prefix && non_root_count == 0
}

fn is_skipped_dir_name(name: &str) -> bool {
    if name.is_empty() || name.starts_with('.') {
        return true;
    }
    let lower = name.to_ascii_lowercase();
    SKIP_DIRS.contains(&lower.as_str())
}

/// Inspects only entry NAMES inside a folder and returns the best matching project marker, if any.
fn detect_marker(entry_names: &[String]) -> Option<String> {
    // Prefer `.git` when present alongside language manifests.
    for exact in EXACT_MARKERS {
        if let Some(hit) = entry_names.iter().find(|n| {
            if cfg!(windows) {
                n.eq_ignore_ascii_case(exact)
            } else {
                n.as_str() == *exact
            }
        }) {
            return Some(hit.clone());
        }
    }
    let mut ext_hits: Vec<&String> = entry_names
        .iter()
        .filter(|name| {
            Path::new(name.as_str())
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|ext| {
                    let lower = ext.to_ascii_lowercase();
                    EXTENSION_MARKERS.contains(&lower.as_str())
                })
        })
        .collect();
    ext_hits.sort();
    ext_hits.first().map(|s| (*s).clone())
}

/// Suggests common project root directories that currently exist on this computer.
pub fn suggest_project_roots(home: Option<&Path>) -> Vec<PathBuf> {
    let Some(home) = home else {
        return Vec::new();
    };
    const CANDIDATES: &[&str] = &[
        "Projects",
        "projects",
        "Code",
        "code",
        "src",
        "dev",
        "Developer",
        "Repos",
        "repos",
        "workspace",
        "Workspace",
        "work",
        "Documents/GitHub",
        "Documents/Projects",
        "Documents/Code",
        "source/repos",
    ];
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    let mut consider = |p: PathBuf| {
        if p.is_dir() {
            let key = path_key(&p);
            if seen.insert(key) {
                out.push(clean_path(&p));
            }
        }
    };
    for rel in CANDIDATES {
        consider(home.join(rel));
    }
    // Windows 11 with OneDrive Known Folder Move redirects Documents under %OneDrive%.
    #[cfg(windows)]
    if let Some(onedrive) = std::env::var_os("OneDrive").filter(|v| !v.is_empty()) {
        let base = PathBuf::from(onedrive);
        if base.starts_with(home) {
            for rel in ["Documents/GitHub", "Documents/Projects", "Documents/Code", "Projects"] {
                consider(base.join(rel));
            }
        }
    }
    out
}

/// Discovers projects under `root` using the current user's home directory as the forbidden-root boundary.
pub fn find_projects(root: &Path) -> Vec<DiscoveredProject> {
    let home = dirs::home_dir();
    find_projects_with_home(root, home.as_deref())
}

/// Discovers projects under `root` up to `MAX_SEARCH_DEPTH` levels deep without following symlinks
/// or reading file contents. Never returns `home` itself or a filesystem/drive root as a project.
pub fn find_projects_with_home(root: &Path, home: Option<&Path>) -> Vec<DiscoveredProject> {
    let Ok(meta) = std::fs::symlink_metadata(root) else {
        return Vec::new();
    };
    if !meta.is_dir() || meta.file_type().is_symlink() {
        return Vec::new();
    }
    let start = clean_path(&root.canonicalize().unwrap_or_else(|_| root.to_path_buf()));
    let mut found = Vec::new();
    let mut visited = 0usize;
    let mut seen_paths = HashSet::new();
    scan_dir(
        &start,
        0,
        home,
        &mut visited,
        &mut seen_paths,
        &mut found,
    );
    found.sort_by(|a, b| {
        a.name
            .to_ascii_lowercase()
            .cmp(&b.name.to_ascii_lowercase())
            .then_with(|| a.path.cmp(&b.path))
    });
    found
}

fn scan_dir(
    dir: &Path,
    depth: usize,
    home: Option<&Path>,
    visited: &mut usize,
    seen_paths: &mut HashSet<String>,
    found: &mut Vec<DiscoveredProject>,
) {
    if depth > MAX_SEARCH_DEPTH || *visited >= MAX_DIRS_VISITED || found.len() >= MAX_PROJECTS_FOUND {
        return;
    }
    *visited += 1;

    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };

    let mut names = Vec::new();
    let mut subdirs = Vec::new();

    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        names.push(name.clone());

        if depth < MAX_SEARCH_DEPTH && !is_skipped_dir_name(&name) {
            // `DirEntry::file_type()` does NOT follow symlinks/junctions.
            if let Ok(ft) = entry.file_type() {
                if ft.is_dir() && !ft.is_symlink() {
                    subdirs.push(entry.path());
                }
            }
        }
    }

    let forbidden = is_forbidden_project_root(dir, home);
    if !forbidden {
        if let Some(marker) = detect_marker(&names) {
            let clean = clean_path(dir);
            let key = path_key(&clean);
            if seen_paths.insert(key) {
                let name = clean
                    .file_name()
                    .map(|n| n.to_string_lossy().to_string())
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| "project".to_string());
                let slug = sanitize_slug(&name);
                found.push(DiscoveredProject {
                    name,
                    slug,
                    path: clean.display().to_string(),
                    marker,
                });
            }
            // No project inside another project: stop descending here!
            return;
        }
    }

    if depth >= MAX_SEARCH_DEPTH {
        return;
    }

    subdirs.sort();
    for sub in subdirs {
        if *visited >= MAX_DIRS_VISITED || found.len() >= MAX_PROJECTS_FOUND {
            break;
        }
        scan_dir(&sub, depth + 1, home, visited, seen_paths, found);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use skein_core::test_dir::TestDir;

    fn mk_dir(p: &Path) {
        std::fs::create_dir_all(p).unwrap();
    }

    fn mk_file(p: &Path) {
        if let Some(parent) = p.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(p, b"").unwrap();
    }

    #[test]
    fn finds_common_project_markers_and_stops_at_project_boundary() {
        let tmp = TestDir::new("discover_markers");
        let root = tmp.join("Projects");
        mk_dir(&root.join("alpha/.git"));
        // Nested project inside `alpha` MUST NOT be returned!
        mk_file(&root.join("alpha/subapp/package.json"));
        mk_file(&root.join("beta/Cargo.toml"));
        mk_file(&root.join("gamma/package.json"));
        mk_file(&root.join("delta/pyproject.toml"));
        mk_file(&root.join("epsilon/go.mod"));
        mk_file(&root.join("zeta/MySolution.sln"));
        // Plain notes folder without any marker -> ignored
        mk_file(&root.join("notes/todo.txt"));

        let found = find_projects_with_home(&root, Some(tmp.as_ref()));
        let slugs: Vec<&str> = found.iter().map(|p| p.slug.as_str()).collect();
        assert_eq!(slugs, vec!["alpha", "beta", "delta", "epsilon", "gamma", "zeta"]);
        assert_eq!(found.iter().find(|p| p.slug == "alpha").unwrap().marker, ".git");
        assert_eq!(found.iter().find(|p| p.slug == "zeta").unwrap().marker, "MySolution.sln");
    }

    #[test]
    fn enforces_max_depth_3_and_skips_hidden_and_junk_dirs() {
        let tmp = TestDir::new("discover_depth");
        let root = tmp.join("code");
        // Depth 1, 2, 3 -> found
        mk_dir(&root.join("d1/.git"));
        mk_file(&root.join("org/d2/Cargo.toml"));
        mk_file(&root.join("org/team/d3/go.mod"));
        // Depth 4 -> too deep, NOT found
        mk_file(&root.join("org/team/sub/d4/package.json"));
        // Hidden and junk dirs -> skipped
        mk_file(&root.join(".hidden/secret/Cargo.toml"));
        mk_file(&root.join("node_modules/pkg/package.json"));
        mk_file(&root.join("Library/pkg/Cargo.toml"));
        mk_file(&root.join("AppData/pkg/package.json"));
        mk_file(&root.join("target/debug/Cargo.toml"));

        let found = find_projects_with_home(&root, Some(tmp.as_ref()));
        let slugs: Vec<&str> = found.iter().map(|p| p.slug.as_str()).collect();
        assert_eq!(slugs, vec!["d1", "d2", "d3"]);
    }

    #[test]
    fn home_folder_and_drive_roots_can_be_searched_but_never_ticked_as_projects() {
        let tmp = TestDir::new("discover_home");
        let fake_home = tmp.join("fake_home");
        // Even if the home folder itself has `.git` and `package.json`, it MUST NOT be returned!
        mk_dir(&fake_home.join(".git"));
        mk_file(&fake_home.join("package.json"));
        // A real project inside home MUST still be found!
        mk_dir(&fake_home.join("Projects/garden/.git"));
        // AppData / Library inside home MUST be skipped!
        mk_file(&fake_home.join("AppData/Roaming/tool/package.json"));
        mk_file(&fake_home.join("Library/Caches/tool/Cargo.toml"));

        assert!(is_forbidden_project_root(&fake_home, Some(&fake_home)));
        assert!(is_forbidden_project_root(fake_home.parent().unwrap(), Some(&fake_home)), "it holds the home folder");
        assert!(is_forbidden_project_root(Path::new("/"), Some(&fake_home)));
        #[cfg(windows)]
        {
            assert!(is_forbidden_project_root(Path::new(r"C:\"), Some(&fake_home)));
            assert!(is_forbidden_project_root(Path::new("C:/"), Some(&fake_home)));
            let upper = PathBuf::from(fake_home.to_string_lossy().to_uppercase());
            assert!(is_forbidden_project_root(&upper, Some(&fake_home)));
        }

        let found = find_projects_with_home(&fake_home, Some(&fake_home));
        let slugs: Vec<&str> = found.iter().map(|p| p.slug.as_str()).collect();
        assert_eq!(slugs, vec!["garden"]);
    }

    #[test]
    fn does_not_follow_symlinks() {
        let tmp = TestDir::new("discover_symlink");
        let root = tmp.join("root");
        let external = tmp.join("outside_proj");
        mk_dir(&root);
        mk_dir(&external.join(".git"));
        mk_dir(&root.join("real_proj/.git"));

        let link = root.join("linked_proj");
        #[cfg(unix)]
        let linked = std::os::unix::fs::symlink(&external, &link).is_ok();
        #[cfg(windows)]
        let linked = std::os::windows::fs::symlink_dir(&external, &link).is_ok();

        let found = find_projects_with_home(&root, Some(tmp.as_ref()));
        let slugs: Vec<&str> = found.iter().map(|p| p.slug.as_str()).collect();
        assert_eq!(slugs, vec!["real_proj"]);
        if linked {
            assert!(!slugs.contains(&"linked_proj"), "symlinked folder must never be followed");
        }
    }

    #[test]
    fn suggest_project_roots_lists_only_existing_deduped_dirs() {
        let tmp = TestDir::new("discover_suggest");
        let home = tmp.join("home");
        mk_dir(&home.join("Projects"));
        mk_dir(&home.join("Documents/GitHub"));
        mk_dir(&home.join("source/repos"));

        let suggested = suggest_project_roots(Some(&home));
        assert_eq!(suggested.len(), 3);
        assert!(suggested.iter().any(|p| p.ends_with("Projects")));
        assert!(suggested.iter().any(|p| p.ends_with(Path::new("Documents").join("GitHub"))));
        assert!(suggested.iter().any(|p| p.ends_with(Path::new("source").join("repos"))));
    }

    #[test]
    fn clean_path_handles_windows_verbatim_prefixes() {
        #[cfg(windows)]
        {
            assert_eq!(
                clean_path(Path::new(r"\\?\C:\Users\Alex\Projects\app")),
                PathBuf::from(r"C:\Users\Alex\Projects\app")
            );
            assert_eq!(
                clean_path(Path::new(r"\\?\UNC\server\share\repo")),
                PathBuf::from(r"\\server\share\repo")
            );
        }
        assert_eq!(
            clean_path(Path::new("/home/alex/projects/app")),
            PathBuf::from("/home/alex/projects/app")
        );
    }
}
