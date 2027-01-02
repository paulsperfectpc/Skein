# Skein IDE Status-Bar Extension (`ide/vscode-skein`)

A small status-bar extension for **VS Code**. It comes as source that you build yourself. Editors built on VS Code, such as Grok Build (formerly Cursor), Windsurf and Antigravity, should load it too. We have not tested that yet.

## What It Shows
- **Live Status-Bar Pill:** `⚡ Skein: Saved 41.2k tok · 6/12 tasks`
- **Hover Breakdown Tooltip:** 4 auditable savings buckets (`Wire Compression`, `KV Snapshot Sync`, `BYOM Memory Offload`, `Scratch Pool Offload`), BYOM provider & `0` primary quota memory burn badge, Flexible Scratch Pool usage, and polls avoided.
- **One click:** click the status-bar pill to open your Skein in the browser.

## Build & Install

```sh
cd ide/vscode-skein
npm ci
npm run compile
```

`skein install --vscode` does not install the extension. It only prints where this folder is. Build it with the lines above.

## Settings

| Setting | Default | Description |
| :--- | :--- | :--- |
| `skein.hubUrl` | `http://127.0.0.1:8787` | Address of your Skein (HTTP and WebSocket) |
| `skein.telemetryUrl` | *(uses `hubUrl`)* | Optional local telemetry override (`http://127.0.0.1:8788`) |
| `skein.project` | `""` | Optional project slug (blank = global metrics) |
| `skein.apiKey` | `""` | Optional `X-Skein-Key` header for Strict Trust Mode |
| `skein.deviceFp` | `""` | Optional `X-Device-FP` header for Strict Trust Mode |
