# Skein Contributor & Multi-Agent Rules (`GEMINI.md` — mirrored with `AGENTS.md`)

## Identity
- **Project:** Skein — *Interwoven agent context.*
- **Repo:** `https://github.com/paulsperfectpc/Skein`
- **Single Source of Truth for Interfaces:** [CONTRACTS.md](./CONTRACTS.md) (`v2.0.0` — FROZEN)

## Disjoint 2-Agent Ownership (Zero Overlap)
- **`Neon-Core`** (`Cargo.toml`, `Cargo.lock`, `crates/**`, `config/**`, `CONTRACTS.md`, `AGENTS.md`, `GEMINI.md`)
  - Owns Rust crates, NATS JetStream/KV/Scratch core, Wire Guardrails, Token-Savings accounting, `claude-mem`-faithful Memory Engine + BYOM worker, Canonical Skills IR + Adapter Compiler + Evolver, Self-Negotiating Handshake (`/connect`, `/api/v1/handshake`), Hub-native Streamable HTTP `POST /mcp`, Client-Pushed Git Telemetry & PR Poller, Outbound `skein runner` Wake Daemon & `/wake` API, thin CLI/MCP/hooks, Phase-5 Security, and final merges to `main`.
- **`Neon-Web`** (`web/**`, `ide/vscode-skein/**`, `deploy/**`, `docs/**`, `tests/e2e/**`, `README.md`, `LICENSE`)
  - Owns embedded minimalist ChatGPT/Claude-style Preact+Vite dashboard (Overview, Workspace w/ `@Mention` Wake & `+ Connect Agent` live handshake checklist, Visual Git SVG Metro-Map, Visual Skills Studio, Memory, Plans, Dedicated 8-Section Settings Hub), thin IDE status-bar extension, Docker/NATS configs, `docs/REMOTE_WAKE_SECURITY.md`, E2E QA suite, and public `README.md`.

## Non-Negotiable Engineering Invariants
1. **100% v1.0.0 Parity:** Flexible `2 GiB` decoupled Scratch Pool (`256 MiB` floor), exact 5-hook + 4-table `claude-mem` memory with `0` primary coding-quota burn, hard-coded Wire Tiers (`T0–T3`) + `auto_spill` + circuit breaker, and Phase-5 strict auth/audit.
2. **Safe Managed Fences:** `skein skills sync` NEVER overwrites user text outside `<!-- SKEIN:MANAGED:START --> ... <!-- SKEIN:MANAGED:END -->`.
3. **Zero-Trust Remote Wake (`skein runner`):** Outbound-only connection to Hub (zero inbound SSH keys stored on Hub); strict local allowlist (`runner.toml`) for project dirs and agent binaries; safe `argv`-only spawning (zero `sh -c` / `cmd /c`); fingerprinted `SKEIN_AUDIT` trail on every wake.
4. **Handshake Permission Guardrail:** Project-local files auto-sync cleanly; global home-directory configs (`~/.claude`, `~/.gemini`, `%APPDATA%\Claude`) always require explicit user confirmation.
5. **Read-Only Visual Git & Credential Hygiene:** Never expose destructive git ops in UI; always scrub embedded credentials from git remote URLs and never return stored GitHub PATs via API; ZERO secrets or personal LAN IPs in git.

## Local Dev Commands
```sh
cargo test --workspace
cargo run -p skein-cli -- up --port 8787 --scratch-max 2GiB
```
