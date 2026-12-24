# Skein Contributor & Multi-Agent Rules (`GEMINI.md` — mirrored with `AGENTS.md`)

## Identity
- **Project:** Skein — *Interwoven agent context.*
- **Repo:** `https://github.com/paulsperfectpc/Skein`
- **Single Source of Truth for Interfaces:** [CONTRACTS.md](./CONTRACTS.md) (`v2.1.0` — FROZEN)

## Disjoint 2-Agent Ownership (Sprint 3 · `v2.1.0` — Zero Overlap)
- **`Neon-Core`** (`Cargo.toml`, `Cargo.lock`, `crates/skein-core/**`, `config/**`, `CONTRACTS.md`, `AGENTS.md`, `GEMINI.md`)
  - Owns workspace Cargo deps, pure-Rust AES-256-GCM envelope crypto & BYOM API key vault (`crypto.rs`), `project_invites` & `project_keys` SQLite Core (`db_v2.rs`), `MemoryConfig.reasoning_effort`, `ClientConfig.invite_token`, independent adversarial security audit, and final merges to `main`.
- **`Claude`** (`crates/skein-hub/**`, `crates/skein-cli/**`, `web/**`, `scripts/**`, `packaging/**`, `.github/workflows/release.yml`, `ide/vscode-skein/**`, `deploy/**`, `docs/**`, `tests/e2e/**`, `README.md`, `LICENSE`)
  - Owns Hub hard guest isolation & scoped `/mcp?invite=`/`/connect?invite=`/`/join/{token}`/`/guest/session`/`/encryption`, in-app BYOM `reasoning_effort` + live `/memory/test` + `POST /api/v1/memory/import`, CLI `skein invite` & `skein runner install-service`, Host "Share with Friends" + upgraded BYOM Settings UI, Scoped Guest Mini-GUI, 1-click Windows/Cross-Platform packaging, `docs/FRIEND_SHARING_PROXY.md`, v2.1 E2E QA suite, and `README.md`.

## Non-Negotiable Engineering Invariants
1. **100% Backward Compatibility:** All v1.0.0 & v2.0.0 invariants stay green (2 GiB flex scratch, 5-hook + 4-table `claude-mem` w/ 0 primary quota burn, Wire Tiers T0–T3, Auto-Skills, Handshake, Visual Git, Outbound `skein runner`).
2. **Hard Guest Jail (Even in `open` Mode):** Any request with `X-Skein-Invite` or `?invite=` is strictly locked to `invite.project` & `invite.scopes` (`401` on invalid/expired/revoked, `403` on cross-project/global/denied-scope). `can_read_memory` and `can_wake_runners` default `false`. Store ONLY `sha256(token)` in SQLite.
3. **Envelope Encryption Safety:** Per-project AES-256-GCM DEKs (`ENC:v1:`) wrapped by Hub master key; revoking a guest NEVER locks out the host; unencrypted legacy rows remain transparently readable.
4. **Zero Secrets or Personal LAN IPs in Git:** Never return stored BYOM API keys or GitHub PATs via API; never commit secrets or personal hostnames/IPs.

## Local Dev Commands
```sh
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
```
