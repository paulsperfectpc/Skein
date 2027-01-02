# Skein Cross-Seam E2E QA & Token-Savings Suite (`tests/e2e`)

Zero-dependency Python 3 E2E verification suite validating every cross-seam invariant of **Skein** (`CONTRACTS.md`):

1. **NATS Messaging & Zero-Poll Wait:** Durable message publish, `request_id` idempotency, and real-time push delivery via SSE (`/events`) / zero-poll `skein wait`.
2. **Atomic Task Claims (NATS KV CAS):** Competing updates with identical `expected_revision` — exactly one succeeds (`200`) and stale claimant gets `409 ERR:REVISION_CONFLICT`.
3. **Flexible Scratch Pool Live Resize & Eviction:** Verifies `2 GiB` default, `256 MiB` minimum floor rejection, live resize (`2 GiB → 512 MiB → 4 GiB`) with zero wipe of pinned/fitting artifacts, `zstd` round-trip SHA-256 integrity, pin toggle, and LRU eviction behavior.
4. **111-Message Verbose Replay Benchmark (`>=75%` T1 Token Reduction):** Replays 111 realistic verbose multi-agent coordination messages through `T1` (`TERSE`, ≤280 chars) + `auto_spill=true` + KV `board_sync`, verifying `>=75%` token reduction and auditable 4-bucket `METRICS` accounting.
5. **5-Hook + 4-Table `claude-mem` Pipeline (0 Primary-Quota Tokens):** Runs `SessionStart`, `UserPromptSubmit` (with `<private>` & secret scrubbing assertions), `PostToolUse`, `Stop`, and `SessionEnd` against an embedded Mock Ollama BYOM server (or live Ollama via `--ollama-url`), validating `"think": false`, all 4 SQLite tables (`sessions`, `user_prompts`, `observations`, 5-part `session_summaries`), 3-layer progressive recall, and `primary_quota_mem_tokens == 0`.
6. **HTTPS Fallback & Web/Plan Parity:** Verifies REST/SSE fallback, Plans upload/TOC/section reads, dynamic Kickoff Brief, Metrics, and embedded Web Dashboard serving (`/`).
7. **Phase-5 Strict Trust Mode:** Verifies unenrolled rejection (`401`/`403`), `POST /api/v1/auth/enroll` pending queue, admin approve (`api_key` + `nats_jwt`), authenticated access with `X-Skein-Key` + `X-Device-FP`, instant revocation rejection, and fingerprinted `GET /api/v1/admin/audit` trail.
8. **v2 Surfaces (checks 8–12):** Handshake and HTTP `/mcp`, remote wake and its allowlist, skills and agent swap, Git snapshots, Overview and Settings.
9. **v2.1 Guests (checks 13 and 16):** A guest key in `open` mode reaches one project and its granted permissions only, over REST, MCP and the CLI. Its name is marked, and a kick works at once. Repeated through `skein invite` against a Skein Server in `strict` mode.
10. **v2.1 Encryption (check 14):** With encryption on, a canary text is in none of Skein Server's files, and the host still reads it after a key rotation and a revoked guest.
11. **v2.1 BYOM and Import (check 15):** Effort is saved, API keys never come back and are not sent to a new address, and a `claude-mem.db` upload adds its rows once.

## Usage

```sh
# Auto-launch local skein binary (builds if needed or uses --bin) + run all suites
python3 tests/e2e/run_e2e.py --bin ./target/release/skein

# Run against a Skein Server that already runs in open mode (starts none itself)
python3 tests/e2e/run_e2e.py --hub-url http://127.0.0.1:8787 --skip-strict

# Run memory tests against a live local Ollama server instead of mock
python3 tests/e2e/run_e2e.py --bin ./target/release/skein --ollama-url http://127.0.0.1:11434
```
