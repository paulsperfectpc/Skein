# Skein IDE Status-Bar Extension (`ide/vscode-skein`)

Lightweight (~160-line) status-bar extension for **VS Code**, **Grok Build** (formerly Cursor), **Windsurf**, and **Antigravity**.

## What It Shows
- **Live Status-Bar Pill:** `⚡ Skein: Saved 41.2k tok · 6/12 tasks`
- **Hover Breakdown Tooltip:** 4 auditable savings buckets (`Wire Compression`, `KV Snapshot Sync`, `BYOM Memory Offload`, `Scratch Pool Offload`), BYOM provider & `0` primary quota memory burn badge, Flexible Scratch Pool usage, and polls avoided.
- **One-Click Launch:** Click the status-bar pill to open the Skein Web Dashboard directly in your browser.

## Build & Install

```sh
cd ide/vscode-skein
npm ci
npm run compile
```

Or wire automatically with the Skein CLI:

```sh
skein install --vscode
```

## Settings

| Setting | Default | Description |
| :--- | :--- | :--- |
| `skein.hubUrl` | `http://127.0.0.1:8787` | Skein Hub HTTP/WebSocket URL |
| `skein.telemetryUrl` | *(uses `hubUrl`)* | Optional local telemetry override (`http://127.0.0.1:8788`) |
| `skein.project` | `""` | Optional project slug (blank = global metrics) |
| `skein.apiKey` | `""` | Optional `X-Skein-Key` header for Strict Trust Mode |
| `skein.deviceFp` | `""` | Optional `X-Device-FP` header for Strict Trust Mode |
