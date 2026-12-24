# Building & Publishing Skein Releases Locally (or via n8n) — Zero GitHub Actions Required

> **Portainer users:** You do **not** need GitHub Releases or GitHub Actions to run Skein Hub!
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
./scripts/build-release-local.sh --tag v2.1.0
```

This creates `dist/` containing:
- `skein-macos-arm64.tar.gz`
- `skein-macos-x64.tar.gz`
- `skein-linux-x64.tar.gz` (glibc 2.35+)
- `skein-linux-arm64.tar.gz` (glibc 2.35+)
- `skein-windows-x64.zip` (`skein.exe` + `LICENSE` + `README.md`)
- `SHA256SUMS.txt`
- `skein-packaging.zip` (Scoop / winget / Chocolatey / npx manifests with real SHA-256 hashes filled in!)

## 3. Publish to GitHub Releases (Zero Actions, Zero `gh` CLI)

Create a fine-grained GitHub Personal Access Token scoped to your repo with **Contents: Read and write**, then run:

```sh
GITHUB_TOKEN=github_pat_... ./scripts/build-release-local.sh --tag v2.1.0 --publish
```

Or publish an already-built `dist/` directory:

```sh
GITHUB_TOKEN=github_pat_... python3 scripts/publish-github-release.py v2.1.0 dist/
```

*(Prefer a browser? Drag and drop everything in `dist/` onto `https://github.com/paulsperfectpc/Skein/releases/new?tag=v2.1.0`.)*

Once published, all 1-click installers (`scripts/install.ps1`, `scripts/install.sh`, Scoop, winget, Chocolatey, `npx skein-cli`) immediately pull from that GitHub Release with SHA-256 verification!

## 4. Optional: Automate Releases with n8n

Import [`deploy/n8n-release-workflow.json`](../deploy/n8n-release-workflow.json) into n8n (**Workflows → Import from File**):

1. Open **Set Release Params** and set `repo_dir` to your Mac/Linux build host checkout path (and default `tag` for manual runs).
2. Open **SSH: Build & Publish GitHub Release** and attach an SSH credential pointing at your build machine (with `SKEIN_GITHUB_TOKEN` exported in its environment or passed via n8n credential/env).
3. *(Optional)* Add your n8n webhook URL (`/webhook/skein-release-tag`) in GitHub (**Repo Settings → Webhooks → Branch or tag creation**).
4. Click **Execute Workflow** (or push a `v*` tag) — n8n builds all binaries, writes `SHA256SUMS.txt`, and publishes the GitHub Release automatically!
