#!/usr/bin/env python3
"""Publishes local Skein release artifacts directly to GitHub Releases via REST API.

Zero third-party dependencies (Python 3 stdlib only) and zero GitHub Actions needed!
Works standalone from a terminal OR as the final step of an n8n release workflow.

Usage:
  GITHUB_TOKEN=ghp_... python3 scripts/publish-github-release.py v2.1.0 dist/
  GITHUB_TOKEN=ghp_... python3 scripts/publish-github-release.py v2.1.0 dist/ --repo owner/repo
"""

import argparse
import json
import mimetypes
import os
import sys
import urllib.error
import urllib.parse
import urllib.request
from pathlib import Path

API_BASE = "https://api.github.com"
UPLOAD_BASE = "https://uploads.github.com"


def gh_request(method: str, url: str, token: str, data: bytes | None = None, content_type: str = "application/json") -> dict:
    headers = {
        "Authorization": f"Bearer {token}",
        "Accept": "application/vnd.github+json",
        "X-GitHub-Api-Version": "2022-11-28",
        "User-Agent": "skein-release-publisher/2.1",
    }
    if data is not None:
        headers["Content-Type"] = content_type
    req = urllib.request.Request(url, data=data, method=method, headers=headers)
    try:
        with urllib.request.urlopen(req, timeout=120) as resp:
            raw = resp.read()
            return json.loads(raw.decode()) if raw else {}
    except urllib.error.HTTPError as err:
        body = err.read().decode(errors="replace")
        raise RuntimeError(f"GitHub API {method} {url} failed ({err.code}): {body}") from err


def get_or_create_release(repo: str, tag: str, token: str, draft: bool, prerelease: bool) -> dict:
    encoded_tag = urllib.parse.quote(tag, safe="")
    try:
        return gh_request("GET", f"{API_BASE}/repos/{repo}/releases/tags/{encoded_tag}", token)
    except RuntimeError as err:
        if "(404)" not in str(err):
            raise

    payload = json.dumps(
        {
            "tag_name": tag,
            "name": f"Skein {tag}",
            "draft": draft,
            "prerelease": prerelease,
            "generate_release_notes": True,
        }
    ).encode()
    return gh_request("POST", f"{API_BASE}/repos/{repo}/releases", token, data=payload)


def upload_asset(repo: str, release: dict, path: Path, token: str) -> dict:
    # Replace existing asset with the same filename so re-runs are 100% idempotent
    for existing in release.get("assets", []):
        if existing.get("name") == path.name:
            gh_request("DELETE", f"{API_BASE}/repos/{repo}/releases/assets/{existing['id']}", token)

    ctype = mimetypes.guess_type(path.name)[0] or "application/octet-stream"
    if path.name.endswith(".txt"):
        ctype = "text/plain; charset=utf-8"
    elif path.name.endswith(".tar.gz"):
        ctype = "application/gzip"
    elif path.name.endswith(".zip"):
        ctype = "application/zip"

    encoded_name = urllib.parse.quote(path.name, safe="")
    upload_url = f"{UPLOAD_BASE}/repos/{repo}/releases/{release['id']}/assets?name={encoded_name}"
    return gh_request("POST", upload_url, token, data=path.read_bytes(), content_type=ctype)


def main() -> None:
    parser = argparse.ArgumentParser(description="Upload Skein dist/ assets to GitHub Releases without GitHub Actions.")
    parser.add_argument("tag", help="Release tag, e.g. v2.1.0")
    parser.add_argument("dist_dir", help="Directory containing built archives and SHA256SUMS.txt")
    parser.add_argument("--repo", default=os.environ.get("SKEIN_GITHUB_REPO", "paulsperfectpc/Skein"))
    parser.add_argument("--draft", action="store_true", help="Create as draft release")
    parser.add_argument("--prerelease", action="store_true", help="Mark as prerelease")
    args = parser.parse_args()

    token = (os.environ.get("GITHUB_TOKEN") or os.environ.get("GH_TOKEN") or "").strip()
    if not token:
        sys.exit("error: set GITHUB_TOKEN (or GH_TOKEN) with repo / contents:write permission")

    tag = args.tag if args.tag.startswith("v") else f"v{args.tag}"
    dist = Path(args.dist_dir)
    if not dist.is_dir():
        sys.exit(f"error: dist directory not found: {dist}")

    files = sorted(
        p
        for p in dist.iterdir()
        if p.is_file()
        and (p.name.startswith("skein-") or p.name == "SHA256SUMS.txt")
    )
    if not files:
        sys.exit(f"error: no release files found in {dist}")

    release = get_or_create_release(args.repo, tag, token, args.draft, args.prerelease)
    uploaded = []
    for f in files:
        asset = upload_asset(args.repo, release, f, token)
        uploaded.append({"name": f.name, "size": f.stat().st_size, "url": asset.get("browser_download_url", "")})

    print(
        json.dumps(
            {
                "ok": True,
                "repo": args.repo,
                "tag": tag,
                "release_id": release["id"],
                "release_url": release.get("html_url", ""),
                "assets": uploaded,
            },
            indent=2,
        )
    )


if __name__ == "__main__":
    main()
