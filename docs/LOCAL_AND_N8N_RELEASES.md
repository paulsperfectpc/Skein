# Building & Publishing Skein Releases Locally (or via n8n) — Zero GitHub Actions Required

*Applies to version 3.3.0, checked January 2, 2027.*

> **Portainer users:** You do **not** need GitHub Releases or GitHub Actions to run Skein Server!
> Portainer pulls `main` directly and builds the multi-stage Docker image (`deploy/Dockerfile`) on your Docker host.

This guide is for publishing downloadable CLI binaries (`skein-windows-x64.zip`, `skein-macos-arm64.tar.gz`, `skein-macos-x64.tar.gz`, `skein-linux-x64.tar.gz`, `skein-linux-arm64.tar.gz`, `SHA256SUMS.txt`, and `skein-packaging.zip`) to GitHub Releases **without using GitHub Actions**.

## 1. One-Time Build Host Setup (macOS)

Because Skein uses pure-Rust TLS (`rustls`), `zig` + `cargo-zigbuild` can cross-compile all 5 platforms right from one Mac:

```sh
brew install zig cargo-zigbuild
rustup target add \
  x86_64-apple-darwin \
  x86_64-unknown-linux-gnu \
  aarch64-unknown-linux-gnu \
  x86_64-pc-windows-gnu
```

## 2. Build All 5 OS Archives Locally

```sh
./scripts/build-release-local.sh --tag v3.3.0
```

This creates `dist/` containing:
- `skein-macos-arm64.tar.gz`
- `skein-macos-x64.tar.gz`
- `skein-linux-x64.tar.gz` (glibc 2.35+)
- `skein-linux-arm64.tar.gz` (glibc 2.35+)
- `skein-windows-x64.zip` (`skein.exe`, `skein-tray.exe`, `WebView2Loader.dll`, `LICENSE` and `README.md`)
- `SHA256SUMS.txt`
- `skein-packaging.zip` (Scoop / winget / Chocolatey / npx manifests with real SHA-256 hashes filled in!)

## 3. Publish to GitHub Releases (Zero Actions, Zero `gh` CLI)

Create a fine-grained GitHub Personal Access Token for this repository only, with **Contents: Read and write** and one day to live. Whoever has it can change what every new computer installs, so type it for this one command and never put it into a shell profile:

```sh
GITHUB_TOKEN=github_pat_... ./scripts/build-release-local.sh --tag v3.3.0 --publish
```

Or publish an already-built `dist/` directory:

```sh
GITHUB_TOKEN=github_pat_... python3 scripts/publish-github-release.py v3.3.0 dist/
```

A file that a release already has is never replaced. Make a new version instead.

*(Prefer a browser? Drag and drop everything in `dist/` onto `https://github.com/paulsperfectpc/Skein/releases/new?tag=v3.3.0`.)*

Once published, all 1-click installers (`scripts/install.ps1`, `scripts/install.sh`, Scoop, winget, Chocolatey, `npx @paulsperfectpc/skein`) immediately pull from that GitHub Release with SHA-256 verification!

## 4. Optional: Automate Releases with n8n

Import [`deploy/n8n-release-workflow.json`](../deploy/n8n-release-workflow.json) into n8n (**Workflows → Import from File**):

1. Open **Set Release Params** and set `repo_dir` to your Mac/Linux build host checkout path (and default `tag` for manual runs).
2. Open **SSH: Build & Publish GitHub Release** and attach an SSH credential pointing at your build machine and pass `SKEIN_GITHUB_TOKEN` from an n8n credential.
3. Click **Execute Workflow** — n8n builds all binaries, writes `SHA256SUMS.txt`, and publishes the GitHub Release automatically!
