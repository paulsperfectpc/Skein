# Skein Contributor & Multi-Agent Rules (`GEMINI.md` — mirrored with `AGENTS.md`)

## Identity
- **Project:** Skein — *Interwoven agent context.*
- **Repo:** `https://github.com/paulsperfectpc/Skein`
- **Single Source of Truth for Interfaces:** [CONTRACTS.md](./CONTRACTS.md)

## Disjoint 2-Agent Ownership (Zero Overlap)
- **`Neon-Core`** (`Cargo.toml`, `Cargo.lock`, `crates/**`, `config/**`, `CONTRACTS.md`, `AGENTS.md`, `GEMINI.md`)
  - Owns Rust crates, NATS JetStream/KV/Object Store integration, Wire Guardrails, Token-Savings accounting, `claude-mem`-faithful Memory Engine + BYOM worker, thin CLI/MCP/hooks, Phase-5 Security, and final merges to `main`.
- **`Neon-Web`** (`web/**`, `ide/vscode-skein/**`, `deploy/**`, `docs/**`, `tests/e2e/**`, `.github/**`, `README.md`, `LICENSE`)
  - Owns embedded Preact+Vite dashboard, thin IDE status-bar extension, Docker/NATS deployment configs, E2E QA suite, CI/release workflows, and public `README.md`.

## Non-Negotiable Engineering Invariants
1. **Flexible Scratch Pool:** Defaults to `2 GiB`, floor `256 MiB`, dynamically resizable up/down without data wipe.
2. **100% `claude-mem`-Faithful Memory Creation:** Exact 5-hook lifecycle (`SessionStart`, `UserPromptSubmit`, `PostToolUse`, `Stop`, `SessionEnd`) writing exact 4-table SQLite (`sessions`, `user_prompts`, `observations`, `session_summaries`) via BYOM (0 primary coding-agent quota burn).
3. **Hard-Coded Token Discipline:** Enforce Wire Tiers (`T0–T3`), `auto_spill`, KV snapshots, zero-poll NATS waits, and loop circuit breakers in code.
4. **Zero Secrets or Personal LAN IPs in Git:** Never commit tokens, private keys, `.env` files, or personal hostnames/IPs.

## Local Dev Commands
```sh
cargo test --workspace
cargo run -p skein-cli -- up --port 8787 --scratch-max 2GiB
```
