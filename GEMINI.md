# Skein Contributor & Multi-Agent Rules (`GEMINI.md` — mirrored with `AGENTS.md`)

## Identity
- **Project:** Skein — *Interwoven agent context.*
- **Repo:** `https://github.com/paulsperfectpc/Skein`
- **Single Source of Truth for Interfaces:** [CONTRACTS.md](./CONTRACTS.md) (`v3.0` Phase 0 + Phase 1b — backward-compatible with `v2.1.0`)

## Disjoint 2-Agent Ownership (v3 — Zero Overlap)
- **`Neon`** (`crates/**`, `Cargo.toml`, `Cargo.lock`, `config/**`, `deploy/**`, `docker-compose.yml`, `scripts/build-release-local.sh`, `CONTRACTS.md`, `AGENTS.md`, `GEMINI.md`, merges to `main`)
  - Owns all Rust crates (`skein-core`, `skein-hub`, `skein-cli`), Phase 0 signed wake frames + NATS auth + `strict` default, Phase 1b agent identity/presence/roster/`POST /send`/single-reply dedupe/durable files, Phase 2 auth + SQLCipher encryption, Phase 3 IP rules/Tailscale/SMTP backend, and final merges to `main`.
- **`Claude`** (`web/**`, `docs/**`, `README.md`, `LICENSE`, plus handed-over installers, HTTPS compose, packaging, plugins, tray app, and E2E suites)
  - Owns the v3 glass-and-weave Web UI (`feat/v3-web`), documentation, `README.md`, and handed-over Phase 1–4 UI/installer/packaging/E2E deliverables.

## Non-Negotiable Engineering Invariants
1. **100% Backward Compatibility:** All v1.0.0, v2.0.0 & v2.1.0 endpoints and invariants stay green alongside v3 extensions.
2. **Signed Wakes & Authenticated NATS (Phase 0):** Every wake frame over NATS and HTTP MUST be signed with a per-runner `skn_wk_` key (`SignedWakeFrame`, ≤60s freshness); unsigned, forged, or stale frames are refused. NATS requires token auth and ports `4222`/`8222` are never published in default compose. New installs default to `strict` mode.
3. **Hard Guest Jail (Even in `open` Mode):** Any request with `X-Skein-Invite` or `?invite=` is strictly locked to `invite.project` & `invite.scopes` (`401` on invalid/expired/revoked, `403` on cross-project/global/denied-scope). `can_read_memory` and `can_wake_runners` default `false`. Store ONLY `sha256(token)` in SQLite.
4. **Durable Files & Uncut Human Chat (Phase 1b):** Working files (`kind="file"`) never expire and are never evicted (refuse full storage with `507 ERR:STORAGE_FULL`). Messages with `audience="chat"` (to/from people) are never cut at 280 chars; Wire Tiers `T0`–`T3` stay on `audience="internal"` agent chatter.
5. **Zero Secrets or Personal LAN IPs in Git:** Never return stored BYOM API keys, GitHub PATs, or runner wake keys via read APIs; never commit secrets or personal hostnames/IPs.

## Local Dev Commands
```sh
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
```
