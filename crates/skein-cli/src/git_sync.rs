//! Fast (<25ms) local Git + optional `gh pr list` telemetry collector for Skein's Visual Repo Map.

use anyhow::{bail, Result};
use serde_json::Value;
use std::path::Path;
use std::process::Command;

use skein_core::skills::{parse_github_owner_repo, scrub_git_url};
use skein_core::types::{GitBranch, GitCommit, GitPr, GitSnapshotInput};

use crate::client::SkeinClient;

fn run_git(dir: &Path, args: &[&str]) -> Option<String> {
    let mut cmd = Command::new("git");
    cmd.current_dir(dir).args(args);
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(&mut cmd, 0x0800_0000);
    let out = cmd.output().ok()?;
    if !out.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&out.stdout).to_string())
}

pub fn collect_git_snapshot(dir: &Path, agent_name: &str, source_id: &str) -> Result<GitSnapshotInput> {
    if run_git(dir, &["rev-parse", "--is-inside-work-tree"]).is_none() {
        bail!("directory {} is not a git repository", dir.display());
    }

    let remote_raw = run_git(dir, &["remote", "get-url", "origin"])
        .unwrap_or_default()
        .trim()
        .to_string();
    let remote_url = scrub_git_url(&remote_raw);

    // `group/project` for every place a repo can live at, not only GitHub.
    let repo_name = parse_github_owner_repo(&remote_url)
        .map(|(o, r)| format!("{o}/{r}"))
        .or_else(|| skein_core::skills::repo_path(&remote_url))
        .unwrap_or_else(|| {
            dir.file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_else(|| "repo".to_string())
        });

    // Detect default branch (origin/HEAD or main/master fallback)
    let default_branch = run_git(dir, &["symbolic-ref", "--short", "refs/remotes/origin/HEAD"])
        .map(|s| s.trim().trim_start_matches("origin/").to_string())
        .filter(|s| !s.is_empty())
        .or_else(|| {
            if run_git(dir, &["show-ref", "--verify", "--quiet", "refs/heads/main"]).is_some() {
                Some("main".to_string())
            } else if run_git(dir, &["show-ref", "--verify", "--quiet", "refs/heads/master"]).is_some() {
                Some("master".to_string())
            } else {
                None
            }
        })
        .unwrap_or_else(|| "main".to_string());

    // Parse `git status --porcelain=v2 --branch`
    let mut current_branch = String::new();
    let mut head_sha = String::new();
    let mut ahead: i64 = 0;
    let mut behind: i64 = 0;
    let mut dirty_modified: i64 = 0;
    let mut dirty_untracked: i64 = 0;
    let mut dirty_staged: i64 = 0;

    if let Some(status_out) = run_git(dir, &["status", "--porcelain=v2", "--branch"]) {
        for line in status_out.lines() {
            if let Some(rest) = line.strip_prefix("# branch.oid ") {
                head_sha = rest.trim().to_string();
            } else if let Some(rest) = line.strip_prefix("# branch.head ") {
                current_branch = rest.trim().to_string();
            } else if let Some(rest) = line.strip_prefix("# branch.ab ") {
                for tok in rest.split_whitespace() {
                    if let Some(a) = tok.strip_prefix('+') {
                        ahead = a.parse().unwrap_or(0);
                    } else if let Some(b) = tok.strip_prefix('-') {
                        behind = b.parse().unwrap_or(0);
                    }
                }
            } else if line.starts_with("? ") {
                dirty_untracked += 1;
            } else if line.starts_with("1 ") || line.starts_with("2 ") || line.starts_with("u ") {
                let xy = line.split_whitespace().nth(1).unwrap_or("..");
                let mut chars = xy.chars();
                let x = chars.next().unwrap_or('.');
                let y = chars.next().unwrap_or('.');
                if x != '.' {
                    dirty_staged += 1;
                }
                if y != '.' {
                    dirty_modified += 1;
                }
            }
        }
    }

    // Branches list
    let mut branches = Vec::new();
    if let Some(refs_out) = run_git(
        dir,
        &[
            "for-each-ref",
            "--sort=-committerdate",
            "--format=%(refname:short)\x1f%(objectname:short)\x1f%(upstream:short)\x1f%(subject)\x1f%(authorname)\x1f%(committerdate:iso-strict)",
            "refs/heads",
        ],
    ) {
        for line in refs_out.lines().take(30) {
            let parts: Vec<&str> = line.split('\x1f').collect();
            if parts.len() < 6 {
                continue;
            }
            let bname = parts[0].to_string();
            let is_cur = bname == current_branch;
            let (b_ahead, b_behind) = if bname == default_branch {
                (0, 0)
            } else {
                count_ahead_behind(dir, &default_branch, &bname)
            };
            branches.push(GitBranch {
                name: bname,
                sha: parts[1].to_string(),
                upstream: parts[2].to_string(),
                ahead: if is_cur && ahead > b_ahead { ahead } else { b_ahead },
                behind: if is_cur && behind > b_behind { behind } else { b_behind },
                is_current: is_cur,
                last_commit_msg: parts[3].to_string(),
                last_commit_author: parts[4].to_string(),
                last_commit_at: parts[5].to_string(),
                owner_agent: if is_cur {
                    agent_name.to_string()
                } else {
                    String::new()
                },
            });
        }
    }

    // Recent commit DAG (last 40 commits across all branches)
    let mut commits = Vec::new();
    if let Some(log_out) = run_git(
        dir,
        &[
            "log",
            "--all",
            "-n",
            "40",
            "--format=%H\x1f%h\x1f%P\x1f%D\x1f%s\x1f%an\x1f%aI",
        ],
    ) {
        for line in log_out.lines() {
            let parts: Vec<&str> = line.split('\x1f').collect();
            if parts.len() < 7 {
                continue;
            }
            let parents: Vec<String> = parts[2]
                .split_whitespace()
                .map(str::to_string)
                .collect();
            let refs: Vec<String> = parts[3]
                .split(',')
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect();
            let branch_hint = refs
                .iter()
                .find_map(|r| {
                    let clean = r
                        .trim_start_matches("HEAD -> ")
                        .trim_start_matches("origin/");
                    if clean.starts_with("tag:") || clean == "HEAD" {
                        None
                    } else {
                        Some(clean.to_string())
                    }
                })
                .unwrap_or_default();
            commits.push(GitCommit {
                sha: parts[0].to_string(),
                short_sha: parts[1].to_string(),
                parents,
                refs,
                subject: parts[4].to_string(),
                author: parts[5].to_string(),
                timestamp: parts[6].to_string(),
                branch_hint,
            });
        }
    }

    // Optional local `gh pr list` enrichment (silently skipped if `gh` absent or unauthed)
    let prs = collect_gh_open_prs(dir);

    Ok(GitSnapshotInput {
        source_id: source_id.to_string(),
        agent_name: agent_name.to_string(),
        repo_name,
        remote_url,
        default_branch,
        current_branch,
        head_sha,
        dirty_modified,
        dirty_untracked,
        dirty_staged,
        ahead,
        behind,
        branches,
        commits,
        prs,
    })
}

fn count_ahead_behind(dir: &Path, base: &str, branch: &str) -> (i64, i64) {
    let spec = format!("{base}...{branch}");
    if let Some(out) = run_git(dir, &["rev-list", "--left-right", "--count", &spec]) {
        let mut nums = out.split_whitespace();
        let behind = nums.next().and_then(|s| s.parse().ok()).unwrap_or(0);
        let ahead = nums.next().and_then(|s| s.parse().ok()).unwrap_or(0);
        return (ahead, behind);
    }
    (0, 0)
}

fn collect_gh_open_prs(dir: &Path) -> Vec<GitPr> {
    let mut cmd = Command::new("gh");
    cmd.current_dir(dir).args([
        "pr",
        "list",
        "--state",
        "open",
        "--limit",
        "20",
        "--json",
        "number,title,isDraft,headRefName,baseRefName,author,url,statusCheckRollup,updatedAt",
    ]);
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(&mut cmd, 0x0800_0000);
    let Ok(out) = cmd.output() else {
        return vec![];
    };
    if !out.status.success() {
        return vec![];
    }
    let Ok(arr) = serde_json::from_slice::<Vec<Value>>(&out.stdout) else {
        return vec![];
    };
    let mut prs = Vec::new();
    for item in arr {
        let number = item["number"].as_u64().unwrap_or(0);
        if number == 0 {
            continue;
        }
        let checks_status = parse_gh_checks(&item["statusCheckRollup"]);
        prs.push(GitPr {
            number,
            title: item["title"].as_str().unwrap_or("").to_string(),
            state: "open".to_string(),
            draft: item["isDraft"].as_bool().unwrap_or(false),
            head_branch: item["headRefName"].as_str().unwrap_or("").to_string(),
            base_branch: item["baseRefName"].as_str().unwrap_or("main").to_string(),
            author: item["author"]["login"].as_str().unwrap_or("").to_string(),
            url: item["url"].as_str().unwrap_or("").to_string(),
            checks_status,
            updated_at: item["updatedAt"].as_str().unwrap_or("").to_string(),
        });
    }
    prs
}

fn parse_gh_checks(rollup: &Value) -> String {
    let Some(arr) = rollup.as_array() else {
        return "none".to_string();
    };
    if arr.is_empty() {
        return "none".to_string();
    }
    let mut saw_pending = false;
    for c in arr {
        let concl = c["conclusion"]
            .as_str()
            .or_else(|| c["state"].as_str())
            .unwrap_or("")
            .to_ascii_uppercase();
        if matches!(concl.as_str(), "FAILURE" | "ERROR" | "TIMED_OUT" | "CANCELLED") {
            return "failing".to_string();
        }
        if concl.is_empty() || concl == "PENDING" || concl == "IN_PROGRESS" || concl == "QUEUED" {
            saw_pending = true;
        }
    }
    if saw_pending {
        "pending".to_string()
    } else {
        "passing".to_string()
    }
}

pub async fn push_git_snapshot(client: &SkeinClient, project: &str, dir: &Path) -> Result<Value> {
    let source_id = client
        .cfg
        .device_fp
        .as_deref()
        .map(|fp| format!("{}-{}", client.cfg.agent_name, &fp[..fp.len().min(8)]))
        .unwrap_or_else(|| client.cfg.agent_name.clone());
    let snap = collect_git_snapshot(dir, &client.cfg.agent_name, &source_id)?;
    let body = serde_json::to_value(&snap)?;
    client
        .post_json(&format!("/api/v1/projects/{project}/git/snapshot"), &body)
        .await
}
