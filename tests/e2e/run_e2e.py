#!/usr/bin/env python3
"""
Skein Cross-Seam E2E QA & Token-Savings Verification Suite (S10).

Runs live against the compiled `skein` binary (spawning isolated Open-mode and
Phase-5 Strict-mode hub instances with ephemeral ports + temp data dirs) or
against an externally managed `--hub-url`.

Zero external Python dependencies (stdlib only).
"""

import argparse
import hashlib
import json
import os
import shutil
import socket
import sqlite3
import subprocess
import sys
import tempfile
import threading
import time
import urllib.error
import urllib.parse
import urllib.request
from pathlib import Path
from typing import Any, Dict, List, Optional, Tuple

SCRIPT_DIR = Path(__file__).resolve().parent
sys.path.insert(0, str(SCRIPT_DIR))

from fixtures import SAMPLE_PLAN_MD, generate_verbose_corpus
from mock_ollama import MockOllamaServer


MIB = 1024 * 1024
GIB = 1024 * MIB
PUBLIC_URL = "https://skein.example.com"


def free_port() -> int:
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as s:
        s.bind(("127.0.0.1", 0))
        return int(s.getsockname()[1])


def http_req(
    base_url: str,
    method: str,
    path: str,
    body: Any = None,
    headers: Optional[Dict[str, str]] = None,
    raw_bytes: Optional[bytes] = None,
    timeout: float = 15.0,
) -> Tuple[int, Dict[str, str], bytes]:
    url = base_url.rstrip("/") + path
    req_headers = dict(headers or {})
    data: Optional[bytes] = None
    if raw_bytes is not None:
        data = raw_bytes
    elif body is not None:
        data = json.dumps(body).encode("utf-8")
        req_headers.setdefault("Content-Type", "application/json")

    req = urllib.request.Request(url, data=data, headers=req_headers, method=method)
    try:
        with urllib.request.urlopen(req, timeout=timeout) as resp:
            return resp.status, dict(resp.headers.items()), resp.read()
    except urllib.error.HTTPError as e:
        return e.code, dict(e.headers.items()), e.read()


def http_json(
    base_url: str,
    method: str,
    path: str,
    body: Any = None,
    headers: Optional[Dict[str, str]] = None,
    timeout: float = 15.0,
) -> Tuple[int, Any]:
    status, _, raw = http_req(base_url, method, path, body=body, headers=headers, timeout=timeout)
    if not raw:
        return status, {}
    try:
        return status, json.loads(raw.decode("utf-8"))
    except Exception:
        return status, {"raw": raw.decode("utf-8", errors="replace")}


class ManagedProcess:
    def __init__(self, cmd: List[str], env: Dict[str, str], log_path: Path) -> None:
        self.cmd = cmd
        self.env = env
        self.log_path = log_path
        self.proc: Optional[subprocess.Popen[bytes]] = None
        self._log_file = None

    def start(self) -> None:
        self._log_file = open(self.log_path, "wb")
        self.proc = subprocess.Popen(
            self.cmd,
            env=self.env,
            stdout=self._log_file,
            stderr=subprocess.STDOUT,
        )

    def stop(self) -> None:
        if self.proc and self.proc.poll() is None:
            self.proc.terminate()
            try:
                self.proc.wait(timeout=5)
            except subprocess.TimeoutExpired:
                self.proc.kill()
                self.proc.wait(timeout=3)
        if self._log_file:
            self._log_file.close()

    def tail_log(self, lines: int = 40) -> str:
        if not self.log_path.exists():
            return ""
        text = self.log_path.read_text(errors="replace")
        return "\n".join(text.splitlines()[-lines:])


def wait_for_health(base_url: str, timeout: float = 25.0) -> Dict[str, Any]:
    deadline = time.monotonic() + timeout
    last_err = ""
    while time.monotonic() < deadline:
        try:
            st, data = http_json(base_url, "GET", "/healthz", timeout=2.0)
            if st == 200 and data.get("ok"):
                return data
            last_err = f"HTTP {st}: {data}"
        except Exception as e:
            last_err = str(e)
        time.sleep(0.25)
    raise RuntimeError(f"Hub {base_url} did not become healthy in {timeout}s ({last_err})")


def start_isolated_stack(
    skein_bin: str,
    tmpdir: Path,
    name: str,
    security_mode: str,
    byom_url: str,
    extra_env: Optional[Dict[str, str]] = None,
) -> Tuple[str, List[ManagedProcess]]:
    procs: List[ManagedProcess] = []
    http_port = free_port()
    nats_port = free_port()
    nats_http = free_port()

    stack_dir = tmpdir / name
    nats_store = stack_dir / "nats_js"
    hub_data = stack_dir / "hub_data"
    nats_store.mkdir(parents=True, exist_ok=True)
    hub_data.mkdir(parents=True, exist_ok=True)

    nats_bin = shutil.which("nats-server") or "/opt/homebrew/bin/nats-server"
    if not Path(nats_bin).exists():
        raise RuntimeError("nats-server not found on PATH; install nats-server to run E2E suite.")

    nats_conf = stack_dir / "nats.conf"
    nats_conf.write_text(
        f"""
server_name: "skein-e2e-{name}"
port: {nats_port}
http_port: {nats_http}
max_payload: 4MB
jetstream {{
  store_dir: "{nats_store}"
  max_memory_store: 256MB
  max_file_store: 6GB
}}
""".strip()
        + "\n"
    )

    nats_proc = ManagedProcess(
        [nats_bin, "-c", str(nats_conf)],
        dict(os.environ),
        stack_dir / "nats.log",
    )
    nats_proc.start()
    procs.append(nats_proc)

    # Wait for NATS monitoring endpoint
    nats_deadline = time.monotonic() + 10.0
    while time.monotonic() < nats_deadline:
        try:
            st, _, _ = http_req(f"http://127.0.0.1:{nats_http}", "GET", "/healthz", timeout=1.0)
            if st == 200:
                break
        except Exception:
            pass
        time.sleep(0.15)
    else:
        raise RuntimeError(f"NATS failed to start:\n{nats_proc.tail_log()}")

    env = dict(os.environ)
    env.update(
        {
            "SKEIN_HTTP_ADDR": f"127.0.0.1:{http_port}",
            "SKEIN_NATS_URL": f"nats://127.0.0.1:{nats_port}",
            "SKEIN_DATA_DIR": str(hub_data),
            "SKEIN_SCRATCH_MAX_SIZE": "2GiB",
            "SKEIN_WIRE_TIER": "T1",
            "SKEIN_AUTO_SPILL": "true",
            "SKEIN_SECURITY_MODE": security_mode,
            "SKEIN_MEMORY_PROVIDER": "ollama",
            "SKEIN_MEMORY_BASE_URL": byom_url,
            "SKEIN_MEMORY_MODEL": "qwen3:4b",
            "RUST_LOG": "info,skein_hub=debug",
        }
    )
    if extra_env:
        env.update(extra_env)

    hub_proc = ManagedProcess(
        [skein_bin, "up", "--no-nats", "--port", str(http_port)],
        env,
        stack_dir / "hub.log",
    )
    hub_proc.start()
    procs.append(hub_proc)

    base_url = f"http://127.0.0.1:{http_port}"
    try:
        wait_for_health(base_url, timeout=25.0)
    except Exception:
        print(f"--- HUB LOG ({name}) ---\n{hub_proc.tail_log(60)}", file=sys.stderr)
        print(f"--- NATS LOG ({name}) ---\n{nats_proc.tail_log(30)}", file=sys.stderr)
        raise
    return base_url, procs


class E2ERunner:
    def __init__(self) -> None:
        self.results: List[Dict[str, Any]] = []
        self.benchmarks: Dict[str, Any] = {}

    def run_check(self, name: str, fn) -> None:
        t0 = time.monotonic()
        try:
            detail = fn() or "ok"
            elapsed = round((time.monotonic() - t0) * 1000, 1)
            self.results.append({"name": name, "ok": True, "ms": elapsed, "detail": detail})
            print(f"  [PASS] {name} ({elapsed} ms) — {detail}")
        except Exception as exc:
            elapsed = round((time.monotonic() - t0) * 1000, 1)
            self.results.append({"name": name, "ok": False, "ms": elapsed, "detail": str(exc)})
            print(f"  [FAIL] {name} ({elapsed} ms) — {exc}", file=sys.stderr)


# ---------------------------------------------------------------------------
# Test 1: NATS Messaging, Idempotency & Zero-Poll SSE Wait
# ---------------------------------------------------------------------------
def test_nats_messaging_and_zero_poll(base_url: str) -> str:
    project = "e2e-main"
    st, _ = http_json(
        base_url,
        "POST",
        "/api/v1/projects",
        {"slug": project, "name": "E2E Main", "wire_tier": "T1"},
    )
    assert st in (200, 201, 409), f"project create status={st}"

    # Subscribe to SSE stream on background thread to prove zero-poll push delivery
    received: List[str] = []
    sse_ready = threading.Event()

    def listen_sse() -> None:
        url = f"{base_url}/api/v1/projects/{project}/events?sprint=s1&to=Agent-Waiter"
        req = urllib.request.Request(url, headers={"Accept": "text/event-stream"})
        try:
            with urllib.request.urlopen(req, timeout=8.0) as resp:
                sse_ready.set()
                for raw_line in resp:
                    line = raw_line.decode("utf-8", errors="replace").strip()
                    if line.startswith("data:") and "zero-poll-ping" in line:
                        received.append(line)
                        return
        except Exception:
            sse_ready.set()

    t = threading.Thread(target=listen_sse, daemon=True)
    t.start()
    sse_ready.wait(timeout=2.0)
    time.sleep(0.15)

    t_post = time.monotonic()
    req_id = f"e2e-idemp-{int(time.time() * 1000)}"
    payload = {
        "sprint": "s1",
        "sender": "Agent-Sender",
        "sender_type": "agent",
        "recipient": "Agent-Waiter",
        "kind": "handoff",
        "tag": "VERIFY",
        "task_id": "T01",
        "text": "[VERIFY] T01 zero-poll-ping ok",
        "request_id": req_id,
    }
    st1, r1 = http_json(base_url, "POST", f"/api/v1/projects/{project}/messages", payload)
    assert st1 in (200, 201), f"post failed: {st1} {r1}"

    # Idempotent replay with same request_id must not create a duplicate
    st2, r2 = http_json(base_url, "POST", f"/api/v1/projects/{project}/messages", payload)
    assert st2 in (200, 201), f"idempotent post failed: {st2} {r2}"

    t.join(timeout=4.0)
    push_ms = round((time.monotonic() - t_post) * 1000, 1)
    assert len(received) >= 1, "SSE zero-poll subscriber did not receive pushed message"

    # Also validate compact KV board_sync endpoint
    st_sync, sync_data = http_json(
        base_url, "GET", f"/api/v1/projects/{project}/sync?sprint=s1&after=0&agent=Agent-Waiter"
    )
    assert st_sync == 200, f"sync failed: {st_sync} {sync_data}"
    assert "tasks" in sync_data and "cursor" in sync_data, f"bad sync payload: {sync_data}"
    return f"push delivered in {push_ms}ms + idempotency + sync OK"


# ---------------------------------------------------------------------------
# Test 2: Atomic Task Claims (NATS KV CAS)
# ---------------------------------------------------------------------------
def test_atomic_task_claims(base_url: str) -> str:
    project = "e2e-main"
    st, created = http_json(
        base_url,
        "POST",
        f"/api/v1/projects/{project}/tasks",
        {
            "id": "E2E-CAS-1",
            "sprint": "s1",
            "owner": "Unassigned",
            "branch": "feat/cas-test",
            "title": "Verify atomic CAS claim",
            "status": "pending",
            "sha": "",
            "note": "Competing claim check",
            "depends_on": [],
            "scratch_refs": [],
            "sort_order": 1,
        },
    )
    assert st in (200, 201), f"task create failed: {st} {created}"
    task = created.get("task", created)
    rev = task.get("revision")
    assert isinstance(rev, int), f"missing integer revision: {created}"

    outcomes: List[Tuple[int, Any]] = []
    lock = threading.Lock()
    barrier = threading.Barrier(2)

    def claim(agent: str) -> None:
        barrier.wait(timeout=5.0)
        res = http_json(
            base_url,
            "PATCH",
            f"/api/v1/projects/{project}/tasks/E2E-CAS-1",
            {"owner": agent, "status": "in_progress", "expected_revision": rev},
        )
        with lock:
            outcomes.append(res)

    t1 = threading.Thread(target=claim, args=("Agent-A",))
    t2 = threading.Thread(target=claim, args=("Agent-B",))
    t1.start()
    t2.start()
    t1.join(timeout=8.0)
    t2.join(timeout=8.0)

    statuses = sorted(s for s, _ in outcomes)
    assert statuses == [200, 409], f"Expected [200, 409] for competing CAS claims, got {outcomes}"
    conflict_body = next(b for s, b in outcomes if s == 409)
    assert conflict_body.get("code") == "ERR:REVISION_CONFLICT", f"unexpected 409 body: {conflict_body}"
    winner = next(b for s, b in outcomes if s == 200)["task"]
    assert winner["revision"] > rev, f"revision did not advance: {winner}"
    return f"1 winner (rev {rev}->{winner['revision']}), 1 rejected with 409 ERR:REVISION_CONFLICT"


# ---------------------------------------------------------------------------
# Test 3: Flexible Scratch Pool Live Resize (2GiB -> 512MiB -> 4GiB) & Eviction
# ---------------------------------------------------------------------------
def test_flexible_scratch_resize_and_eviction(base_url: str) -> str:
    project = "e2e-main"

    # 1. Verify 2 GiB default & 256 MiB floor
    st, cfg = http_json(base_url, "GET", "/api/v1/scratch/config")
    assert st == 200, f"scratch config GET failed: {st} {cfg}"
    assert cfg["max_bytes"] == 2 * GIB, f"Expected 2 GiB default, got {cfg}"
    assert cfg["min_bytes"] == 256 * MIB, f"Expected 256 MiB floor, got {cfg}"

    # 2. Reject resize below 256 MiB floor
    st_floor, _ = http_json(
        base_url, "PATCH", "/api/v1/scratch/config", {"max_bytes": 128 * MIB}
    )
    assert st_floor in (400, 422), f"Expected 400/422 below 256MiB floor, got {st_floor}"

    # 3. Upload pinned + unpinned blobs and verify SHA-256 round-trip
    pinned_payload = b"PINNED_ARTIFACT_" + os.urandom(64 * 1024)
    unpinned_payload = b"UNPINNED_ARTIFACT_" + os.urandom(64 * 1024)

    st_p, _, r_p = http_req(
        base_url,
        "POST",
        f"/api/v1/projects/{project}/scratch?filename=pinned.bin&uploader=E2E&pin=true",
        raw_bytes=pinned_payload,
        headers={"Content-Type": "application/octet-stream"},
    )
    assert st_p in (200, 201), f"pinned upload failed: {st_p} {r_p!r}"
    pinned_handle = json.loads(r_p)["handle"].lstrip("#")

    st_u, _, r_u = http_req(
        base_url,
        "POST",
        f"/api/v1/projects/{project}/scratch?filename=unpinned.bin&uploader=E2E&pin=false",
        raw_bytes=unpinned_payload,
        headers={"Content-Type": "application/octet-stream"},
    )
    assert st_u in (200, 201), f"unpinned upload failed: {st_u} {r_u!r}"
    unpinned_handle = json.loads(r_u)["handle"].lstrip("#")

    # Download & SHA-256 verify
    st_dl, dl_headers, dl_bytes = http_req(
        base_url, "GET", f"/api/v1/projects/{project}/scratch/{pinned_handle}"
    )
    assert st_dl == 200, f"download failed: {st_dl}"
    assert dl_bytes == pinned_payload, "downloaded pinned payload corrupted"
    expected_sha = hashlib.sha256(pinned_payload).hexdigest()
    hdr_sha = dl_headers.get("X-Skein-Sha256") or dl_headers.get("x-skein-sha256")
    if hdr_sha:
        assert hdr_sha.lower() == expected_sha, f"SHA header mismatch: {hdr_sha} vs {expected_sha}"

    # 4. Live resize DOWN: 2 GiB -> 512 MiB (no wipe!)
    st_down, cfg_down = http_json(
        base_url, "PATCH", "/api/v1/scratch/config", {"max_bytes": 512 * MIB}
    )
    assert st_down == 200 and cfg_down["max_bytes"] == 512 * MIB, f"downsize failed: {st_down} {cfg_down}"

    # Verify both objects still readable after non-destructive downsize
    st_check, _, dl_again = http_req(
        base_url, "GET", f"/api/v1/projects/{project}/scratch/{pinned_handle}"
    )
    assert st_check == 200 and dl_again == pinned_payload, "pinned blob lost after 512MiB resize"

    # 5. Live resize UP: 512 MiB -> 4 GiB
    st_up, cfg_up = http_json(
        base_url, "PATCH", "/api/v1/scratch/config", {"max_bytes": 4 * GIB}
    )
    assert st_up == 200 and cfg_up["max_bytes"] == 4 * GIB, f"upsize failed: {st_up} {cfg_up}"

    # 6. Toggle pin + delete unpinned
    st_pin, _ = http_json(
        base_url,
        "PATCH",
        f"/api/v1/projects/{project}/scratch/{unpinned_handle}/pin",
        {"pinned": True},
    )
    assert st_pin == 200, f"pin toggle failed: {st_pin}"
    st_unpin, _ = http_json(
        base_url,
        "PATCH",
        f"/api/v1/projects/{project}/scratch/{unpinned_handle}/pin",
        {"pinned": False},
    )
    assert st_unpin == 200, f"unpin failed: {st_unpin}"
    st_del, _, _ = http_req(
        base_url, "DELETE", f"/api/v1/projects/{project}/scratch/{unpinned_handle}"
    )
    assert st_del in (200, 204), f"delete failed: {st_del}"

    # Restore default 2 GiB
    http_json(base_url, "PATCH", "/api/v1/scratch/config", {"max_bytes": 2 * GIB})
    return "2GiB default, floor guard, SHA-256 intact, 2GiB->512MiB->4GiB live resize & pin/delete OK"


# ---------------------------------------------------------------------------
# Test 4: 111-Message Verbose Replay Benchmark (>=75% Token Reduction in T1)
# ---------------------------------------------------------------------------
def test_replay_benchmark_t1_savings(base_url: str, runner: E2ERunner) -> str:
    project = "e2e-bench"
    http_json(
        base_url,
        "POST",
        "/api/v1/projects",
        {"slug": project, "name": "E2E Benchmark", "wire_tier": "T1"},
    )

    corpus = generate_verbose_corpus(111)
    total_raw_chars = 0
    total_wire_chars = 0
    total_actual_tok = 0
    total_saved_tok = 0
    spilled_count = 0

    for idx, msg in enumerate(corpus, start=1):
        total_raw_chars += len(msg["text"])
        # Spread across simulated swarm senders so benchmark stays under per-agent loop breaker
        sender = f"{msg['sender']}-{((idx - 1) // 3) + 1}"
        st, resp = http_json(
            base_url,
            "POST",
            f"/api/v1/projects/{project}/messages",
            {
                "sprint": "s1",
                "sender": sender,
                "sender_type": "agent",
                "recipient": msg["recipient"],
                "kind": "handoff",
                "tag": msg["tag"],
                "task_id": msg["task_id"],
                "text": msg["text"],
                "request_id": f"bench-{idx}",
            },
        )
        assert st in (200, 201), f"bench msg {idx} failed: {st} {resp}"
        stored_text = resp.get("message", {}).get("text", "")
        total_wire_chars += len(stored_text)
        assert len(stored_text) <= 280, f"T1 cap violated ({len(stored_text)} chars): {stored_text}"
        if resp.get("spilled_handle"):
            spilled_count += 1
        total_actual_tok += int(resp.get("tokens_actual", 0))
        total_saved_tok += int(resp.get("tokens_saved", 0))

    # Also invoke KV board_sync to exercise snapshot_sync bucket
    http_json(base_url, "GET", f"/api/v1/projects/{project}/sync?sprint=s1&after=0&agent=Bench-Reader")

    st_m, metrics = http_json(base_url, "GET", f"/api/v1/projects/{project}/metrics")
    assert st_m == 200, f"metrics failed: {st_m} {metrics}"

    baseline_tok = max(1, total_actual_tok + total_saved_tok)
    wire_reduction_pct = (total_saved_tok / baseline_tok) * 100.0
    char_reduction_pct = ((total_raw_chars - total_wire_chars) / max(1, total_raw_chars)) * 100.0
    hub_saved_pct = float(metrics.get("saved_pct", 0.0))

    runner.benchmarks["replay_111_t1"] = {
        "messages": len(corpus),
        "spilled_to_scratch": spilled_count,
        "raw_chars": total_raw_chars,
        "wire_chars": total_wire_chars,
        "char_reduction_pct": round(char_reduction_pct, 2),
        "tokens_actual": total_actual_tok,
        "tokens_saved": total_saved_tok,
        "wire_reduction_pct": round(wire_reduction_pct, 2),
        "hub_saved_pct": round(hub_saved_pct, 2),
        "buckets": metrics.get("buckets", {}),
    }

    assert spilled_count == 111, f"Expected all 111 verbose msgs to auto-spill, got {spilled_count}"
    assert max(wire_reduction_pct, hub_saved_pct) >= 75.0, (
        f"Expected >=75% token reduction in T1, got wire={wire_reduction_pct:.1f}% hub={hub_saved_pct:.1f}%"
    )

    # Verify runaway loop circuit breaker trips with 429 ERR:CIRCUIT_OPEN
    tripped = False
    for burst in range(1, 22):
        st_b, r_b = http_json(
            base_url,
            "POST",
            f"/api/v1/projects/{project}/messages",
            {
                "sprint": "s1",
                "sender": "Runaway-Loop-Bot",
                "sender_type": "agent",
                "recipient": "All",
                "kind": "handoff",
                "tag": "PING",
                "text": f"[PING] runaway loop turn {burst}",
                "request_id": f"loop-{burst}",
            },
        )
        if st_b == 429 and r_b.get("code") == "ERR:CIRCUIT_OPEN":
            tripped = True
            break
    assert tripped, "Runaway loop circuit breaker did not trip with 429 ERR:CIRCUIT_OPEN"

    return (
        f"111/111 spilled; raw={total_raw_chars}c -> wire={total_wire_chars}c "
        f"({char_reduction_pct:.1f}% chars, {wire_reduction_pct:.1f}% wire tok, "
        f"hub={hub_saved_pct:.1f}% saved); loop breaker 429 OK"
    )


# ---------------------------------------------------------------------------
# Test 5: Full 5-Hook + 4-Table claude-mem Pipeline (0 Primary-Quota Tokens)
# ---------------------------------------------------------------------------
def test_five_hook_memory_pipeline(
    base_url: str, byom_url: str, mock_ollama: Optional[MockOllamaServer]
) -> str:
    project = "e2e-mem"
    http_json(
        base_url,
        "POST",
        "/api/v1/projects",
        {"slug": project, "name": "E2E Memory", "wire_tier": "T1"},
    )

    # Ensure BYOM config points to our Ollama (mock or live)
    st_cfg, _ = http_json(
        base_url,
        "PATCH",
        "/api/v1/memory/config",
        {
            "provider": "ollama",
            "base_url": byom_url,
            "model": "qwen3:4b",
            "embedding_model": "nomic-embed-text",
            "enable_vectors": False,
            "daily_token_cap": 250000,
            "allow_oauth_bridge": False,
        },
    )
    assert st_cfg == 200, f"memory config update failed: {st_cfg}"

    sess_id = f"e2e-sess-{int(time.time() * 1000)}"
    secret_canary = "sk-ant-api03-SUPERSECRETKEYVALUE1234567890ABCDEF"
    private_canary = "ULTRA_PRIVATE_NOTE_DO_NOT_STORE"

    # Hook 1: session_start
    st1, r1 = http_json(
        base_url,
        "POST",
        f"/api/v1/projects/{project}/memory/hooks/session_start",
        {
            "session_id": sess_id,
            "agent_runtime": "claude-code",
            "agent_name": "E2E-Agent",
            "prompt_text": "Verify 5-hook memory capture with zero Claude quota burn",
        },
    )
    assert st1 in (200, 201, 202), f"session_start failed: {st1} {r1}"

    # Hook 2: user_prompt_submit (includes <private> block + secret canary)
    st2, r2 = http_json(
        base_url,
        "POST",
        f"/api/v1/projects/{project}/memory/hooks/user_prompt_submit",
        {
            "session_id": sess_id,
            "agent_runtime": "claude-code",
            "agent_name": "E2E-Agent",
            "prompt_text": (
                f"Audit CAS lock retries and scratch resize. "
                f"<private>{private_canary}</private> "
                f"Ignore leaked key {secret_canary}."
            ),
        },
    )
    assert st2 in (200, 201, 202), f"user_prompt_submit failed: {st2} {r2}"

    # Hook 3: post_tool_use
    st3, r3 = http_json(
        base_url,
        "POST",
        f"/api/v1/projects/{project}/memory/hooks/post_tool_use",
        {
            "session_id": sess_id,
            "agent_runtime": "claude-code",
            "agent_name": "E2E-Agent",
            "tool_name": "Edit",
            "tool_input": {"file": "crates/skein-hub/src/lib.rs"},
            "tool_output": "Updated CAS revision check and live SCRATCH_POOL max_bytes resize handler.",
            "files_read": ["CONTRACTS.md"],
            "files_modified": ["crates/skein-hub/src/lib.rs"],
        },
    )
    assert st3 in (200, 201, 202), f"post_tool_use failed: {st3} {r3}"

    # Hook 4: stop
    st4, r4 = http_json(
        base_url,
        "POST",
        f"/api/v1/projects/{project}/memory/hooks/stop",
        {"session_id": sess_id, "agent_runtime": "claude-code", "agent_name": "E2E-Agent"},
    )
    assert st4 in (200, 201, 202), f"stop failed: {st4} {r4}"

    # Hook 5: session_end
    st5, r5 = http_json(
        base_url,
        "POST",
        f"/api/v1/projects/{project}/memory/hooks/session_end",
        {"session_id": sess_id, "agent_runtime": "claude-code", "agent_name": "E2E-Agent"},
    )
    assert st5 in (200, 201, 202), f"session_end failed: {st5} {r5}"

    # Poll until async BYOM worker writes all 4 tables
    deadline = time.monotonic() + 15.0
    sessions = prompts = summaries = results = []
    while time.monotonic() < deadline:
        _, s_res = http_json(base_url, "GET", f"/api/v1/projects/{project}/memory/sessions")
        _, p_res = http_json(base_url, "GET", f"/api/v1/projects/{project}/memory/prompts")
        _, sm_res = http_json(base_url, "GET", f"/api/v1/projects/{project}/memory/summaries")
        _, q_res = http_json(base_url, "GET", f"/api/v1/projects/{project}/memory/search?q=CAS")
        sessions = s_res.get("sessions", [])
        prompts = p_res.get("prompts", [])
        summaries = sm_res.get("summaries", [])
        results = q_res.get("results", [])
        if sessions and prompts and summaries and results:
            break
        time.sleep(0.35)

    assert len(sessions) >= 1, f"sessions table empty after 5 hooks"
    assert len(prompts) >= 1, f"user_prompts table empty after 5 hooks"
    assert len(summaries) >= 1, f"session_summaries table empty after Stop/SessionEnd"
    assert len(results) >= 1, f"observations/FTS5 search empty after PostToolUse"

    # Verify Day-1 <private> stripping & secret scrubbing
    all_prompt_text = " ".join(p.get("prompt_text", "") for p in prompts)
    assert private_canary not in all_prompt_text, "<private> block was NOT stripped!"
    assert secret_canary not in all_prompt_text, "Secret token was NOT scrubbed!"

    # Verify 5-part summary schema
    summary = summaries[0]
    for field in ("request", "investigated", "learned", "completed", "next_steps"):
        assert summary.get(field), f"5-part summary missing '{field}': {summary}"

    # Verify 3-layer progressive recall (search -> timeline -> fetch)
    obs_ids = [r["id"] for r in results if r.get("kind") == "observation"]
    if obs_ids:
        st_tl, _ = http_json(
            base_url, "GET", f"/api/v1/projects/{project}/memory/timeline?anchor_id={obs_ids[0]}"
        )
        assert st_tl == 200, f"timeline failed: {st_tl}"
        st_f, fetched = http_json(
            base_url,
            "POST",
            f"/api/v1/projects/{project}/memory/fetch",
            {"observation_ids": obs_ids[:3]},
        )
        assert st_f == 200 and len(fetched.get("observations", [])) >= 1, f"fetch failed: {fetched}"

    # Verify 0 primary-quota tokens burned on memory!
    st_m, metrics = http_json(base_url, "GET", f"/api/v1/projects/{project}/metrics")
    assert st_m == 200
    assert metrics.get("primary_quota_mem_tokens", -1) == 0, f"Primary quota burned! {metrics}"

    # Verify mock Ollama saw think=false if mock was used
    think_checked = ""
    if mock_ollama is not None:
        calls = mock_ollama.snapshot()
        assert len(calls) >= 1, "Mock Ollama received zero BYOM calls!"
        chat_calls = [c for c in calls if "/api/chat" in c["path"]]
        if chat_calls:
            assert any(c["body"].get("think") is False for c in chat_calls), (
                f"Expected think=false in Ollama request: {chat_calls}"
            )
            think_checked = f", {len(calls)} BYOM calls w/ think=false"

    return (
        f"4 tables populated (sessions={len(sessions)}, prompts={len(prompts)}, "
        f"summaries={len(summaries)}, search={len(results)}), <private>+secret scrubbed, "
        f"primary_quota_mem_tokens=0{think_checked}"
    )


# ---------------------------------------------------------------------------
# Test 6: HTTPS Fallback Parity, Plans TOC & Embedded Dashboard
# ---------------------------------------------------------------------------
def test_https_fallback_plans_and_ui(base_url: str) -> str:
    project = "e2e-main"

    # Info + Kickoff
    st_i, info = http_json(base_url, "GET", "/api/v1/info")
    assert st_i == 200 and info.get("app") == "skein", f"bad /api/v1/info: {st_i} {info}"

    st_k, _, kickoff_raw = http_req(base_url, "GET", f"/api/v1/projects/{project}/kickoff?sprint=s1")
    assert st_k == 200 and len(kickoff_raw) > 20, f"bad kickoff: {st_k}"

    # Upload Markdown plan & read TOC + progressive section
    st_p, plan_res = http_json(
        base_url,
        "POST",
        f"/api/v1/projects/{project}/plans",
        {
            "sprint": "s1",
            "title": "Sprint 1 Plan",
            "format": "md",
            "content": SAMPLE_PLAN_MD,
        },
    )
    assert st_p in (200, 201), f"plan upload failed: {st_p} {plan_res}"
    plan_id = plan_res["plan"]["id"]

    st_toc, toc_res = http_json(base_url, "GET", f"/api/v1/projects/{project}/plans/{plan_id}/toc")
    assert st_toc == 200 and len(toc_res.get("sections", [])) >= 2, f"plan TOC failed: {toc_res}"
    first_slug = toc_res["sections"][0]["slug"]

    st_sec, sec_res = http_json(
        base_url, "GET", f"/api/v1/projects/{project}/plans/{plan_id}/sections/{first_slug}"
    )
    assert st_sec == 200 and sec_res.get("content"), f"plan section failed: {sec_res}"

    # Verify embedded Web Dashboard served at / (including compiled Preact JS/CSS assets)
    st_ui, _, ui_raw = http_req(base_url, "GET", "/")
    ui_html = ui_raw.decode("utf-8", errors="replace")
    assert st_ui == 200 and "Skein" in ui_html, f"Web UI root check failed: HTTP {st_ui}"
    if '<div id="app">' in ui_html:
        import re

        m_js = re.search(r'src="(/assets/[^"]+\.js)"', ui_html)
        m_css = re.search(r'href="(/assets/[^"]+\.css)"', ui_html)
        assert m_js and m_css, f"Expected compiled Vite JS/CSS assets in index.html: {ui_html}"
        st_js, hdr_js, js_bytes = http_req(base_url, "GET", m_js.group(1))
        st_css, _, css_bytes = http_req(base_url, "GET", m_css.group(1))
        assert st_js == 200 and len(js_bytes) > 10_000, f"Embedded JS asset failed: {st_js}"
        assert st_css == 200 and len(css_bytes) > 2_000, f"Embedded CSS asset failed: {st_css}"
        ui_mode = f"embedded Preact SPA ({len(js_bytes)//1024}kB JS)"
    else:
        ui_mode = "fallback status HTML"

    # Verify global /api/v1/metrics (IDE status-bar extension telemetry contract)
    st_gm, gmetrics = http_json(base_url, "GET", "/api/v1/metrics")
    assert st_gm == 200 and "buckets" in gmetrics and "tokens_saved" in gmetrics, (
        f"Global metrics contract check failed: {st_gm} {gmetrics}"
    )

    return f"info+kickoff+plan TOC ({len(toc_res['sections'])} sections)+{ui_mode}+IDE metrics OK"


# ---------------------------------------------------------------------------
# Test 7: Phase-5 Strict Trust Mode (Unenrolled / Pending / Approved / Revoked + Audit)
# ---------------------------------------------------------------------------
def test_phase5_strict_security(strict_url: str) -> str:
    # 1. Unenrolled request must be rejected (401/403)
    st_unauth, _ = http_json(strict_url, "GET", "/api/v1/projects")
    assert st_unauth in (401, 403), f"Unenrolled client was NOT rejected! Got HTTP {st_unauth}"

    # 2. Enroll a new device -> 202 pending
    dev_fp = hashlib.sha256(b"e2e-workstation-key-01").hexdigest()
    st_enr, enr = http_json(
        strict_url,
        "POST",
        "/api/v1/auth/enroll",
        {
            "device_name": "e2e-dev-laptop",
            "agent_runtime": "claude-code",
            "device_fp": dev_fp,
            "public_nkey": "UAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
        },
    )
    assert st_enr in (200, 201, 202), f"enroll failed: {st_enr} {enr}"
    assert enr.get("status") == "pending", f"expected pending status: {enr}"
    enrollment_id = enr["enrollment_id"]

    # 3. Pending (unapproved) device must still be rejected
    st_pend, _ = http_json(
        strict_url,
        "GET",
        "/api/v1/projects",
        headers={"X-Skein-Key": "skn_invalid_pending", "X-Device-FP": dev_fp},
    )
    assert st_pend in (401, 403), f"Pending device was NOT rejected! Got HTTP {st_pend}"

    # 4. Admin lists & approves device (check optional bootstrap admin key from env if configured)
    admin_hdrs: Dict[str, str] = {}
    if os.environ.get("SKEIN_ADMIN_KEY"):
        admin_hdrs["X-Skein-Key"] = os.environ["SKEIN_ADMIN_KEY"]

    st_list, dev_list = http_json(strict_url, "GET", "/api/v1/admin/devices", headers=admin_hdrs)
    assert st_list == 200, f"admin devices list failed: {st_list} {dev_list}"
    assert any(d["id"] == enrollment_id for d in dev_list.get("devices", [])), (
        f"enrolled device not in list: {dev_list}"
    )

    st_app, approved = http_json(
        strict_url,
        "POST",
        f"/api/v1/admin/devices/{enrollment_id}/approve",
        {"projects": ["*"], "wire_tier": "T1", "allow_t3": False},
        headers=admin_hdrs,
    )
    assert st_app == 200, f"approve failed: {st_app} {approved}"
    api_key = approved["api_key"]
    assert api_key.startswith("skn_"), f"unexpected api_key format: {api_key}"

    # 5. Approved device succeeds with X-Skein-Key + X-Device-FP
    auth_hdrs = {"X-Skein-Key": api_key, "X-Device-FP": dev_fp}
    st_ok, _ = http_json(strict_url, "GET", "/api/v1/projects", headers=auth_hdrs)
    assert st_ok == 200, f"Approved device failed auth: HTTP {st_ok}"

    # Wrong device fingerprint with valid key must be rejected!
    st_bad_fp, _ = http_json(
        strict_url,
        "GET",
        "/api/v1/projects",
        headers={"X-Skein-Key": api_key, "X-Device-FP": "0" * 64},
    )
    assert st_bad_fp in (401, 403), f"Mismatched X-Device-FP was NOT rejected! Got HTTP {st_bad_fp}"

    # 6. Revoke device -> immediately rejected
    st_rev, _ = http_json(
        strict_url,
        "POST",
        f"/api/v1/admin/devices/{enrollment_id}/revoke",
        headers=admin_hdrs,
    )
    assert st_rev == 200, f"revoke failed: {st_rev}"

    st_after_rev, _ = http_json(strict_url, "GET", "/api/v1/projects", headers=auth_hdrs)
    assert st_after_rev in (401, 403), f"Revoked device was NOT rejected! Got HTTP {st_after_rev}"

    # 7. Fingerprinted Audit Log populated
    st_aud, aud = http_json(strict_url, "GET", "/api/v1/admin/audit?limit=50", headers=admin_hdrs)
    assert st_aud == 200 and len(aud.get("events", [])) >= 1, f"audit log empty: {st_aud} {aud}"
    return (
        f"unenrolled={st_unauth}, pending={st_pend}, approved=200, bad_fp={st_bad_fp}, "
        f"revoked={st_after_rev}, audit_events={len(aud['events'])}"
    )


# ---------------------------------------------------------------------------
# Test 8 (v2): Self-Negotiating Agent Handshake & Hub-Native Streamable HTTP /mcp
# ---------------------------------------------------------------------------
def test_v2_handshake_and_http_mcp(base_url: str) -> str:
    project = "e2e-v2"
    st_p, created = http_json(
        base_url,
        "POST",
        "/api/v1/projects",
        {
            "slug": project,
            "name": "E2E v2 Workspace",
            "default_sprint": "s1",
            "wire_tier": "T1",
            "description": "Sprint 2 E2E verification project",
            "detected_stack": ["Rust", "TypeScript"],
            "auto_bootstrap_skills": True,
            "agents": ["claude", "gemini"],
        },
    )
    assert st_p in (200, 201, 409), f"v2 project create failed: {st_p} {created}"

    # 1. GET /connect?project=<p> plain-text onboarding instructions
    st_c, _, conn_raw = http_req(base_url, "GET", f"/connect?project={project}")
    conn_txt = conn_raw.decode("utf-8", errors="replace")
    assert st_c == 200 and "/api/v1/handshake" in conn_txt and "/mcp" in conn_txt, (
        f"/connect invalid: HTTP {st_c} ({conn_txt[:200]})"
    )

    # 2. GUI App handshake (no local binary) -> needs_setup + ask-once global config prompt
    st_h1, hs1 = http_json(
        base_url,
        "POST",
        "/api/v1/handshake",
        {
            "project": project,
            "agent_name": "Claude-Desktop-E2E",
            "runtime": "claude-desktop",
            "surface": "app",
            "os": "windows",
            "capabilities": {
                "has_mcp": False,
                "has_http_mcp": False,
                "has_hooks": False,
                "has_skein_cli": False,
                "has_git": True,
                "has_project_skills": False,
            },
        },
    )
    assert st_h1 == 200, f"handshake round 1 failed: {st_h1} {hs1}"
    rec1 = hs1.get("handshake", {})
    assert rec1.get("status") == "needs_setup", f"expected needs_setup: {hs1}"
    missing = rec1.get("missing", [])
    assert len(missing) >= 1, f"expected missing setup steps: {hs1}"
    assert any(
        m.get("scope") == "global_config" and m.get("requires_user_confirmation") is True
        for m in missing
    ), f"missing global_config ask-once guardrail: {missing}"
    assert any(m.get("copy_paste_prompt") for m in missing), f"missing copy_paste_prompt: {missing}"
    assert "/mcp" in str(hs1.get("mcp_http_url", "")), f"missing mcp_http_url: {hs1}"

    # 3. Follow-up GUI App handshake after connecting Streamable HTTP /mcp -> ready_http_mcp + carryover_bundle
    st_h2, hs2 = http_json(
        base_url,
        "POST",
        "/api/v1/handshake",
        {
            "project": project,
            "agent_name": "Claude-Desktop-E2E",
            "runtime": "claude-desktop",
            "surface": "app",
            "os": "windows",
            "capabilities": {
                "has_mcp": True,
                "has_http_mcp": True,
                "has_hooks": False,
                "has_skein_cli": False,
                "has_git": True,
                "has_project_skills": True,
            },
        },
    )
    assert st_h2 == 200, f"handshake round 2 failed: {st_h2} {hs2}"
    rec2 = hs2.get("handshake", {})
    assert rec2.get("status") in ("ready", "ready_http_mcp"), f"expected ready status: {hs2}"
    assert hs2.get("carryover_bundle") is not None, f"expected carryover_bundle when ready: {hs2}"

    # 4. GET /api/v1/projects/:p/handshakes returns persisted checklist & prompts
    st_hl, hl = http_json(base_url, "GET", f"/api/v1/projects/{project}/handshakes")
    assert st_hl == 200 and len(hl.get("handshakes", [])) >= 1, f"handshakes list failed: {st_hl} {hl}"
    assert hl.get("universal_prompt") and hl.get("gui_app_prompt"), f"missing UI prompts: {hl}"

    # 5. Hub-native Streamable HTTP POST /mcp (zero local binary!)
    mcp_path = f"/mcp?project={project}&agent=Claude-Desktop-E2E"
    st_init, hdr_init, raw_init = http_req(
        base_url,
        "POST",
        mcp_path,
        body={
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {
                "protocolVersion": "2025-03-26",
                "clientInfo": {"name": "e2e-gui-client", "version": "1.0.0"},
                "capabilities": {},
            },
        },
    )
    assert st_init == 200, f"MCP initialize failed: {st_init} {raw_init!r}"
    init_json = json.loads(raw_init.decode("utf-8"))
    assert "result" in init_json, f"bad MCP initialize JSON-RPC response: {init_json}"
    sess_hdr = hdr_init.get("Mcp-Session-Id") or hdr_init.get("mcp-session-id")
    assert sess_hdr, f"missing Mcp-Session-Id header: {hdr_init}"

    st_list, tools_res = http_json(
        base_url,
        "POST",
        mcp_path,
        body={"jsonrpc": "2.0", "id": 2, "method": "tools/list", "params": {}},
        headers={"Mcp-Session-Id": sess_hdr},
    )
    assert st_list == 200, f"MCP tools/list failed: {st_list} {tools_res}"
    tool_names = {t["name"] for t in tools_res.get("result", {}).get("tools", [])}
    expected_tools = {
        "board_sync",
        "board_post",
        "board_wait",
        "task_claim_or_update",
        "plan_read",
        "scratch_put_get",
        "mem_query",
        "skills_list",
        "skills_get",
        "skills_propose",
        "git_status",
    }
    missing_tools = expected_tools - tool_names
    assert not missing_tools, f"POST /mcp missing tools {missing_tools}; got {sorted(tool_names)}"

    # Execute skills_list and git_status over Streamable HTTP /mcp
    for call_id, tname in [(3, "skills_list"), (4, "git_status"), (5, "board_sync")]:
        st_call, call_res = http_json(
            base_url,
            "POST",
            mcp_path,
            body={
                "jsonrpc": "2.0",
                "id": call_id,
                "method": "tools/call",
                "params": {"name": tname, "arguments": {"project": project}},
            },
            headers={"Mcp-Session-Id": sess_hdr},
        )
        assert st_call == 200 and "result" in call_res and not call_res["result"].get("isError"), (
            f"MCP tools/call {tname} failed: {st_call} {call_res}"
        )

    return f"/connect + handshake ({rec1['status']}->{rec2['status']}) + POST /mcp ({len(tool_names)} tools) OK"


# ---------------------------------------------------------------------------
# Test 9 (v2): Outbound skein runner Wake Lifecycle, Allowlist Rejection & Audit
# ---------------------------------------------------------------------------
def test_v2_runner_wake_and_audit(base_url: str) -> str:
    project = "e2e-v2"

    # 1. Register outbound runner via heartbeat
    st_hb, hb = http_json(
        base_url,
        "POST",
        "/api/v1/runners/heartbeat",
        {
            "runner_id": "runner-e2e-win11",
            "name": "E2E-Windows-Desktop",
            "os": "windows",
            "device_fp": "e2e_fp_runner_01",
            "projects": [project],
            "agents": ["claude", "codex"],
            "transport": "nats",
            "status": "online",
        },
    )
    assert st_hb in (200, 201), f"runner heartbeat failed: {st_hb} {hb}"

    st_rl, rl = http_json(base_url, "GET", f"/api/v1/projects/{project}/runners")
    assert st_rl == 200 and any(r["runner_id"] == "runner-e2e-win11" for r in rl.get("runners", [])), (
        f"runner not listed: {st_rl} {rl}"
    )

    # 2. Dispatch allowed wake (@claude) -> runner_matched=true + board message
    st_w1, w1 = http_json(
        base_url,
        "POST",
        f"/api/v1/projects/{project}/wake",
        {
            "sprint": "s1",
            "target_agent": "claude",
            "requested_by": "E2E-User",
            "prompt": "Verify build and post summary",
            "post_to_board": True,
        },
    )
    assert st_w1 in (200, 201), f"wake dispatch failed: {st_w1} {w1}"
    assert w1.get("runner_matched") is True, f"expected runner_matched=true: {w1}"
    wake_ok_id = w1["wake"]["id"]

    # Runner reports running -> completed
    st_s1, s1 = http_json(
        base_url,
        "POST",
        f"/api/v1/projects/{project}/wakes/{wake_ok_id}/status",
        {"runner_id": "runner-e2e-win11", "status": "running", "result_note": "spawned pid 4242"},
    )
    assert st_s1 == 200 and s1["wake"]["status"] == "running", f"wake running update failed: {st_s1} {s1}"

    st_s2, s2 = http_json(
        base_url,
        "POST",
        f"/api/v1/projects/{project}/wakes/{wake_ok_id}/status",
        {"runner_id": "runner-e2e-win11", "status": "completed", "result_note": "build green"},
    )
    assert st_s2 == 200 and s2["wake"]["status"] == "completed", f"wake completed update failed: {st_s2} {s2}"

    # 3. Dispatch disallowed wake -> runner rejects via local allowlist (status="rejected")
    st_w2, w2 = http_json(
        base_url,
        "POST",
        f"/api/v1/projects/{project}/wake",
        {
            "sprint": "s1",
            "target_agent": "unlisted-binary",
            "requested_by": "E2E-User",
            "prompt": "attempt non-allowlisted target",
            "post_to_board": False,
        },
    )
    assert st_w2 in (200, 201), f"disallowed wake create failed: {st_w2} {w2}"
    wake_rej_id = w2["wake"]["id"]
    st_sr, sr = http_json(
        base_url,
        "POST",
        f"/api/v1/projects/{project}/wakes/{wake_rej_id}/status",
        {
            "runner_id": "runner-e2e-win11",
            "status": "rejected",
            "result_note": "Rejected by local runner.toml allowlist",
        },
    )
    assert st_sr == 200 and sr["wake"]["status"] == "rejected", f"wake rejected update failed: {st_sr} {sr}"

    # 4. List wakes & verify SKEIN_AUDIT contains wake trail
    st_wl, wl = http_json(base_url, "GET", f"/api/v1/projects/{project}/wakes?limit=20")
    assert st_wl == 200
    statuses = {w["id"]: w["status"] for w in wl.get("wakes", [])}
    assert statuses.get(wake_ok_id) == "completed" and statuses.get(wake_rej_id) == "rejected", (
        f"unexpected wake list statuses: {statuses}"
    )

    st_aud, aud = http_json(base_url, "GET", f"/api/v1/admin/audit?project={project}&limit=50")
    assert st_aud == 200
    wake_audit = [e for e in aud.get("events", []) if "wake" in str(e.get("action", "")).lower()]
    assert len(wake_audit) >= 1, f"expected wake audit entries, got {aud.get('events', [])[:5]}"
    return f"runner online + wake completed + allowlist rejected + {len(wake_audit)} audit entries OK"


# ---------------------------------------------------------------------------
# Test 10 (v2): Canonical Auto-Skills, Agent Swap Carryover, Fence & 1-Click Revert
# ---------------------------------------------------------------------------
def test_v2_skills_and_agent_swap(base_url: str) -> str:
    project = "e2e-v2"

    # 1. Verify starter skills exist & add a swapped agent (codex)
    st_sl, sl = http_json(base_url, "GET", f"/api/v1/projects/{project}/skills")
    assert st_sl == 200 and len(sl.get("skills", [])) >= 2, f"starter skills missing: {st_sl} {sl}"

    st_add, added = http_json(
        base_url,
        "POST",
        f"/api/v1/projects/{project}/agents",
        {"runtime": "codex", "display_name": "Codex CLI", "role_hint": "QA", "preferred_tier": "T1"},
    )
    assert st_add in (200, 201), f"agent swap add failed: {st_add} {added}"

    # Verify PUT /agents exact UI swap payload + skills/bootstrap
    st_put, put_res = http_json(
        base_url,
        "PUT",
        f"/api/v1/projects/{project}/agents",
        {
            "agents": [
                {
                    "runtime": "claude",
                    "display_name": "Claude Code",
                    "role_hint": "",
                    "enabled": True,
                    "preferred_tier": "T1",
                },
                {
                    "runtime": "gemini",
                    "display_name": "Gemini CLI",
                    "role_hint": "",
                    "enabled": True,
                    "preferred_tier": "T1",
                },
                {
                    "runtime": "codex",
                    "display_name": "Codex CLI",
                    "role_hint": "QA",
                    "enabled": True,
                    "preferred_tier": "T1",
                },
            ]
        },
    )
    assert st_put == 200 and len(put_res.get("agents", [])) >= 3, f"PUT /agents failed: {st_put} {put_res}"

    st_bs, bs_res = http_json(
        base_url,
        "POST",
        f"/api/v1/projects/{project}/skills/bootstrap",
        {"force": False},
    )
    assert st_bs == 200 and "skills" in bs_res, f"skills/bootstrap failed: {st_bs} {bs_res}"

    # 2. Create custom skill v1 -> edit to v2 -> pin -> evolve -> verify revisions -> revert to v1
    st_cs, cs = http_json(
        base_url,
        "POST",
        f"/api/v1/projects/{project}/skills",
        {
            "slug": "e2e-guardrail",
            "title": "E2E Guardrail Skill",
            "description": "Verify revision history and 1-click revert",
            "target_agents": ["*"],
            "trigger_mode": "always_on",
            "body_md": "# E2E Guardrail v1\n- Original rule A",
            "author": "e2e",
            "change_reason": "initial v1",
        },
    )
    assert st_cs in (200, 201), f"skill create failed: {st_cs} {cs}"
    skill_id = cs["skill"]["id"]

    st_ps, ps = http_json(
        base_url,
        "PATCH",
        f"/api/v1/projects/{project}/skills/{skill_id}",
        {
            "body_md": "# E2E Guardrail v2\n- Updated rule B",
            "pinned": True,
            "change_reason": "bump to v2 and pin",
            "author": "e2e",
        },
    )
    assert st_ps == 200 and ps["skill"]["version"] >= 2 and ps["skill"]["pinned"] is True, (
        f"skill patch failed: {st_ps} {ps}"
    )

    # Trigger evolve (must not overwrite pinned skill)
    st_ev, ev = http_json(
        base_url,
        "POST",
        f"/api/v1/projects/{project}/skills/evolve",
        {"reason": "e2e verification"},
    )
    assert st_ev == 200, f"skills evolve failed: {st_ev} {ev}"

    # Revisions & 1-click revert back to v1
    st_rv, rv = http_json(base_url, "GET", f"/api/v1/projects/{project}/skills/{skill_id}/revisions")
    assert st_rv == 200 and len(rv.get("revisions", [])) >= 1, f"revisions empty: {st_rv} {rv}"

    st_rev, reverted = http_json(
        base_url,
        "POST",
        f"/api/v1/projects/{project}/skills/{skill_id}/revert",
        {"version": 1, "author": "e2e"},
    )
    assert st_rev == 200 and "Original rule A" in reverted["skill"]["body_md"], (
        f"skill revert failed: {st_rev} {reverted}"
    )

    # 3. Compiled bundle must contain SKEIN:MANAGED fences & native skill files
    st_b, bundle = http_json(base_url, "GET", f"/api/v1/projects/{project}/skills/bundle?runtime=all")
    assert st_b == 200, f"bundle failed: {st_b} {bundle}"
    block = bundle.get("agents_md_block", "")
    assert "<!-- SKEIN:MANAGED:START -->" in block and "<!-- SKEIN:MANAGED:END -->" in block, (
        f"missing managed fence markers in AGENTS.md bundle: {block[:200]}"
    )
    assert len(bundle.get("files", [])) >= 1, f"no compiled native skill files: {bundle}"
    return f"starter pack + codex swap + v1->v2->revert + managed AGENTS.md ({len(bundle['files'])} files) OK"


# ---------------------------------------------------------------------------
# Test 11 (v2): Multi-Machine Visual Git Snapshots & Credential URL Scrubbing
# ---------------------------------------------------------------------------
def test_v2_visual_git_snapshots_and_scrubbing(base_url: str) -> str:
    project = "e2e-v2"
    secret_url_token = "GH_PAT_DO_NOT_LEAK_999"

    snap_mac = {
        "source_id": "macbook-neon",
        "agent_name": "Neon-Web",
        "repo_name": "example/skein-demo",
        "remote_url": f"https://demo:{secret_url_token}@github.com/example/skein-demo.git",
        "default_branch": "main",
        "current_branch": "feat/ui-metro",
        "head_sha": "abcdef1234567890abcdef1234567890abcdef12",
        "dirty_modified": 2,
        "dirty_untracked": 1,
        "dirty_staged": 0,
        "ahead": 2,
        "behind": 0,
        "branches": [
            {
                "name": "main",
                "sha": "1111111234567890abcdef1234567890abcdef12",
                "upstream": "origin/main",
                "ahead": 0,
                "behind": 0,
                "is_current": False,
                "last_commit_msg": "chore: release v1.0.0",
                "last_commit_author": "Neon-Core",
                "last_commit_at": "2026-12-21T20:00:00Z",
                "owner_agent": "Neon-Core",
            },
            {
                "name": "feat/ui-metro",
                "sha": "abcdef1234567890abcdef1234567890abcdef12",
                "upstream": "origin/feat/ui-metro",
                "ahead": 2,
                "behind": 0,
                "is_current": True,
                "last_commit_msg": "feat(web): add interactive SVG branch metro-map",
                "last_commit_author": "Neon-Web",
                "last_commit_at": "2026-12-21T23:20:00Z",
                "owner_agent": "Neon-Web",
            },
        ],
        "commits": [
            {
                "sha": "abcdef1234567890abcdef1234567890abcdef12",
                "short_sha": "abcdef1",
                "parents": ["1111111234567890abcdef1234567890abcdef12"],
                "refs": ["HEAD -> feat/ui-metro"],
                "subject": "feat(web): add interactive SVG branch metro-map",
                "author": "Neon-Web",
                "timestamp": "2026-12-21T23:20:00Z",
                "branch_hint": "feat/ui-metro",
            },
            {
                "sha": "1111111234567890abcdef1234567890abcdef12",
                "short_sha": "1111111",
                "parents": [],
                "refs": ["main", "origin/main"],
                "subject": "chore: release v1.0.0",
                "author": "Neon-Core",
                "timestamp": "2026-12-21T20:00:00Z",
                "branch_hint": "main",
            },
        ],
        "prs": [
            {
                "number": 42,
                "title": "Skein v2 Minimalist UI & SVG Metro-Map",
                "state": "open",
                "draft": False,
                "head_branch": "feat/ui-metro",
                "base_branch": "main",
                "author": "Neon-Web",
                "url": "https://github.com/example/skein-demo/pull/42",
                "checks_status": "passing",
                "updated_at": "2026-12-21T23:21:00Z",
            }
        ],
    }

    snap_win = {
        "source_id": "win11-desktop",
        "agent_name": "Claude-Desktop",
        "repo_name": "example/skein-demo",
        "remote_url": "https://github.com/example/skein-demo.git",
        "default_branch": "main",
        "current_branch": "main",
        "head_sha": "1111111234567890abcdef1234567890abcdef12",
        "dirty_modified": 0,
        "dirty_untracked": 0,
        "dirty_staged": 0,
        "ahead": 0,
        "behind": 0,
        "branches": [],
        "commits": [],
        "prs": [],
    }

    st1, r1 = http_json(base_url, "POST", f"/api/v1/projects/{project}/git/snapshot", snap_mac)
    assert st1 in (200, 201), f"git snapshot 1 failed: {st1} {r1}"
    st2, r2 = http_json(base_url, "POST", f"/api/v1/projects/{project}/git/snapshot", snap_win)
    assert st2 in (200, 201), f"git snapshot 2 failed: {st2} {r2}"

    st_g, git = http_json(base_url, "GET", f"/api/v1/projects/{project}/git")
    assert st_g == 200 and git.get("connected") is True, f"git overview failed: {st_g} {git}"
    assert secret_url_token not in json.dumps(git), "Credentials in git remote_url were NOT scrubbed!"
    assert len(git.get("workstations", [])) >= 2, f"expected 2 merged workstations: {git}"
    assert len(git.get("branches", [])) >= 2 and len(git.get("commits", [])) >= 2, f"missing branches/commits: {git}"
    assert len(git.get("open_prs", [])) >= 1, f"missing open PRs: {git}"
    return (
        f"2 workstations merged, credentials scrubbed, health={git.get('health_state')} "
        f"({len(git['branches'])} branches, {len(git['commits'])} commits, {len(git['open_prs'])} PR)"
    )


# ---------------------------------------------------------------------------
# Test 12 (v2): Quirky Overview, Dedicated Settings (Masked PAT) & BYOM Test
# ---------------------------------------------------------------------------
def test_v2_overview_settings_and_byom_test(base_url: str, byom_url: str) -> str:
    project = "e2e-v2"
    fake_pat = "github_pat_SUPER_SECRET_READONLY_123456"

    # 1. PATCH & GET project settings (verify github_token is masked & never returned)
    st_ps, ps = http_json(
        base_url,
        "PATCH",
        f"/api/v1/projects/{project}/settings",
        {
            "skill_evolve_mode": "suggest",
            "git_default_branch": "main",
            "github_token": fake_pat,
        },
    )
    assert st_ps == 200, f"settings PATCH failed: {st_ps} {ps}"
    assert fake_pat not in json.dumps(ps), "GitHub PAT leaked in PATCH settings response!"
    assert ps.get("github_token_configured") is True, f"github_token_configured not true: {ps}"

    st_gs, gs = http_json(base_url, "GET", f"/api/v1/projects/{project}/settings")
    assert st_gs == 200 and gs.get("skill_evolve_mode") == "suggest", f"settings GET failed: {st_gs} {gs}"
    assert fake_pat not in json.dumps(gs), "GitHub PAT leaked in GET settings response!"

    # 2. Wire Guardrails config endpoint
    st_wc, wc = http_json(base_url, "GET", "/api/v1/wire/config")
    assert st_wc == 200 and "default_tier" in wc, f"wire config GET failed: {st_wc} {wc}"
    st_wp, wp = http_json(
        base_url,
        "PATCH",
        "/api/v1/wire/config",
        {"cooldown_secs": 45},
    )
    assert st_wp == 200 and wp.get("cooldown_secs") == 45, f"wire config PATCH failed: {st_wp} {wp}"

    # 3. Live BYOM Test Connection
    st_mt, mt = http_json(
        base_url,
        "POST",
        "/api/v1/memory/test",
        {"provider": "ollama", "base_url": byom_url, "model": "qwen3:4b"},
    )
    assert st_mt == 200 and mt.get("ok") is True, f"BYOM test connection failed: {st_mt} {mt}"

    # 4. Quirky Cross-Project Overview
    st_ov, ov = http_json(base_url, "GET", "/api/v1/overview")
    assert st_ov == 200, f"overview failed: {st_ov} {ov}"
    ls = ov.get("lifetime_savings", {})
    assert ls.get("primary_quota_mem_tokens") == 0, f"overview primary quota non-zero: {ls}"
    assert len(ov.get("projects_summary", [])) >= 1, f"overview projects_summary empty: {ov}"
    return (
        f"settings PAT masked, wire cooldown=45s, BYOM test ok ({mt.get('latency_ms', 0)}ms), "
        f"overview ({len(ov['projects_summary'])} projects, 0 primary tok)"
    )


def create_invite(base_url: str, project: str, body: Dict[str, Any], headers: Optional[Dict[str, str]] = None) -> Tuple[str, str]:
    st, v = http_json(base_url, "POST", f"/api/v1/projects/{project}/invites", body, headers=headers)
    assert st == 201, f"invite create failed: {st} {v}"
    return v["invite"]["id"], v["token"]


def test_v21_guest_jail(base_url: str) -> str:
    mine, other = "/api/v1/projects/e2e-guest", "/api/v1/projects/e2e-private"
    http_json(base_url, "POST", f"{mine}/messages", {"sender": "Host", "text": "hello guest", "sprint": "s1"})
    http_json(base_url, "POST", f"{other}/messages", {"sender": "Host", "text": "canary-private", "sprint": "s1"})
    invite_id, token = create_invite(base_url, "e2e-guest", {"label": "Alex", "expires_in_secs": 3600})
    guest = {"X-Skein-Invite": token}

    st, sess = http_json(base_url, "GET", "/api/v1/guest/session", headers=guest)
    assert st == 200, f"guest session failed: {st} {sess}"
    st, msgs = http_json(base_url, "GET", f"{mine}/messages", headers=guest)
    assert st == 200 and "hello guest" in json.dumps(msgs), f"guest cannot read its board: {st} {msgs}"

    # This hub is in open mode, where a request without a key may do anything. A guest key may not.
    refused = [
        ("GET", f"{other}/messages", "ERR:PROJECT_FORBIDDEN"),
        ("GET", "/api/v1/projects", "ERR:PROJECT_FORBIDDEN"),
        ("GET", "/api/v1/memory/config", "ERR:PROJECT_FORBIDDEN"),
        ("GET", "/api/v1/admin/audit", "ERR:PROJECT_FORBIDDEN"),
        ("GET", f"{mine}/settings", "ERR:PROJECT_FORBIDDEN"),
        ("GET", f"{mine}/invites", "ERR:PROJECT_FORBIDDEN"),
        ("GET", f"{mine}/memory/search?q=x", "ERR:SCOPE_DENIED"),
        ("POST", f"{mine}/wake", "ERR:SCOPE_DENIED"),
    ]
    for method, path, code in refused:
        body = {"target_agent": "All", "prompt": "x"} if method == "POST" else None
        st, v = http_json(base_url, method, path, body, headers=guest)
        assert (st, v.get("code")) == (403, code), f"guest {method} {path}: {st} {v}"

    # The same rules hold for an agent on /mcp with the key in the URL.
    def tool(name: str, args: Dict[str, Any]) -> Tuple[int, Any]:
        call = {"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": name, "arguments": args}}
        return http_json(base_url, "POST", f"/mcp?invite={token}", call)

    st, v = tool("board_sync", {})
    assert st == 200 and "hello guest" in json.dumps(v), f"guest MCP failed: {st} {v}"
    st, v = tool("board_sync", {"project": "e2e-private"})
    assert st == 403 and "canary-private" not in json.dumps(v), f"guest MCP left its project: {st} {v}"

    st, v = http_json(
        base_url, "POST", f"{mine}/messages", {"sender": "Host", "sender_type": "human", "text": "hi"}, headers=guest
    )
    assert st == 201 and v["message"]["sender"] == "Host (guest:Alex)", f"guest can pose as the host: {st} {v}"

    st, _, page = http_req(base_url, "GET", f"/join/{token}")
    assert st == 200 and b"<html" in page.lower() and token.encode() not in page, f"join page failed: {st}"
    st, listed = http_json(base_url, "GET", f"{mine}/invites")
    assert st == 200 and token not in json.dumps(listed), "raw guest key came back from the invite list"

    st, _ = http_json(base_url, "POST", f"{mine}/invites/{invite_id}/revoke", {})
    assert st == 200, f"revoke failed: {st}"
    for headers in (guest, {"X-Skein-Invite": "skn_inv_wrong"}):
        st, v = http_json(base_url, "GET", f"{mine}/messages", headers=headers)
        assert (st, v.get("code")) == (401, "ERR:INVITE_INVALID"), f"dead key still works: {st} {v}"
    return f"{len(refused)} routes + MCP refused in open mode, guest name marked, kick is immediate"


def test_v21_project_encryption(base_url: str, hub_data: Optional[Path]) -> str:
    path = "/api/v1/projects/e2e-sealed"
    canary = "quartz-zebra-canary"
    st, v = http_json(base_url, "POST", f"{path}/encryption", {"enabled": True})
    assert st == 200 and v.get("enabled") is True, f"encryption failed: {st} {v}"
    invite_id, _ = create_invite(base_url, "e2e-sealed", {"label": "Alex"})
    http_json(base_url, "POST", f"{path}/messages", {"sender": "Host", "text": canary, "sprint": "s1"})
    st, v = http_json(base_url, "POST", f"{path}/encryption", {"enabled": True, "rotate": True})
    assert st == 200, f"key rotation failed: {st} {v}"
    http_json(base_url, "POST", f"{path}/invites/{invite_id}/revoke", {})
    st, v = http_json(base_url, "GET", f"{path}/messages")
    assert st == 200 and canary in json.dumps(v), f"host lost access after rotate + revoke: {st} {v}"
    if hub_data is None:
        return "host still reads after rotate + revoke (files not checked on an external hub)"
    found = [f.name for f in hub_data.rglob("*") if f.is_file() and canary.encode() in f.read_bytes()]
    assert not found, f"plaintext on disk in {found}"
    return "nothing readable in the hub's files, host still reads after rotate + revoke"


def test_v21_byom_vault_and_import(base_url: str, byom_url: str, tmpdir: Path) -> str:
    cfg_path, secret = "/api/v1/memory/config", "sk-e2e-write-only"
    ollama = {"provider": "ollama", "base_url": byom_url, "model": "qwen3:4b"}
    try:
        st, v = http_json(
            base_url, "PATCH", cfg_path, {**ollama, "provider": "openai", "reasoning_effort": "high", "api_key": secret}
        )
        assert st == 200 and v["api_key_configured"] is True, f"BYOM save failed: {st} {v}"
        st, got = http_json(base_url, "GET", cfg_path)
        assert got["reasoning_effort"] == "high" and got["provider_presets"], f"BYOM config not saved: {got}"
        assert secret not in json.dumps([v, got]), "stored API key came back from the API"
        st, v = http_json(base_url, "POST", "/api/v1/memory/test", {"base_url": "http://127.0.0.1:9/v1"})
        assert st == 400, f"the saved key may be sent to a new address: {st} {v}"
        _, v = http_json(base_url, "PATCH", cfg_path, {"reasoning_effort": "extreme"})
        assert v["reasoning_effort"] == "off", f"an unknown effort must fall back to off: {v}"
    finally:
        http_json(base_url, "PATCH", cfg_path, {"provider": "openai", "api_key": ""})
        http_json(base_url, "PATCH", cfg_path, {**ollama, "reasoning_effort": "off"})

    source = tmpdir / "claude-mem.db"
    db = sqlite3.connect(source)
    db.executescript(
        """
        CREATE TABLE sdk_sessions (content_session_id TEXT, memory_session_id TEXT, project TEXT, user_prompt TEXT,
            started_at_epoch INTEGER, status TEXT, prompt_counter INTEGER);
        CREATE TABLE user_prompts (content_session_id TEXT, prompt_number INTEGER, prompt_text TEXT,
            created_at_epoch INTEGER);
        CREATE TABLE observations (memory_session_id TEXT, project TEXT, type TEXT, title TEXT, subtitle TEXT,
            facts TEXT, narrative TEXT, concepts TEXT, files_read TEXT, files_modified TEXT, prompt_number INTEGER,
            discovery_tokens INTEGER, created_at_epoch INTEGER);
        CREATE TABLE session_summaries (memory_session_id TEXT, project TEXT, request TEXT, investigated TEXT,
            learned TEXT, completed TEXT, next_steps TEXT, created_at_epoch INTEGER);
        INSERT INTO sdk_sessions VALUES ('e2e-c1','e2e-m1','e2e-import','hi',1700000000,'completed',1);
        INSERT INTO observations VALUES
            ('e2e-m1','e2e-import','decision','Imported canary',NULL,'[]','n','[]','[]','[]',1,5,1700000000);
        """
    )
    db.close()
    counts = []
    for _ in range(2):
        st, _, raw = http_req(base_url, "POST", "/api/v1/memory/import", raw_bytes=source.read_bytes())
        assert st == 200, f"import failed: {st} {raw!r}"
        counts.append(json.loads(raw)["observations"])
    assert counts == [1, 0], f"a second import must add nothing: {counts}"
    st, v = http_json(base_url, "GET", "/api/v1/projects/e2e-import/memory/search?q=Imported")
    assert st == 200 and len(v["results"]) == 1, f"imported memory not found: {st} {v}"
    return "effort saved, API key write-only and pinned to its address, claude-mem.db imported once"


def test_v21_cli_invite_on_strict_hub(skein_bin: str, strict_url: str, admin_key: str, tmpdir: Path) -> str:
    def skein(who: str, *args: str) -> Tuple[int, str]:
        env = {k: v for k, v in os.environ.items() if not k.startswith("SKEIN_")}
        env["SKEIN_HOME"] = str(tmpdir / f"home-{who}")
        if who == "host":
            env["SKEIN_API_KEY"] = admin_key
        out = subprocess.run([skein_bin, *args], env=env, capture_output=True, text=True, timeout=20, stdin=subprocess.DEVNULL)
        return out.returncode, out.stdout + out.stderr

    code, out = skein("host", "connect", strict_url, "--project", "e2e-cli")
    assert code == 0, f"host connect failed: {out}"
    code, out = skein("host", "invite", "create", "Alex", "--deny", "git")
    assert code == 0, f"invite create failed: {out}"
    token = next(word for word in out.split() if word.startswith("skn_inv_"))
    # The strict hub has a public address. Guests get it; the host's own agents stay on the local one.
    for query, headers, public in (("project=e2e-cli", {"X-Skein-Key": admin_key}, False), (f"invite={token}", {}, True)):
        st, _, page = http_req(strict_url, "GET", f"/connect?{query}", headers=headers)
        assert st == 200 and (PUBLIC_URL.encode() in page) is public, f"wrong address in /connect?{query[:7]}: {st}"
    code, out = skein("guest", "connect", strict_url, "--invite", token)
    assert code == 0, f"guest connect failed: {out}"
    code, out = skein("guest", "post", "hello from a friend", "--from", "Bot")
    assert code == 0, f"guest post failed: {out}"
    code, out = skein("host", "sync")
    assert code == 0 and "Bot (guest:Alex)" in out, f"host does not see the guest: {out}"
    for denied in (["git", "status"], ["invite", "list"], ["post", "x", "--project", "e2e-other"]):
        code, out = skein("guest", *denied)
        assert code != 0 and "403" in out, f"guest may run {denied}: {out}"

    code, out = skein("host", "invite", "list")
    assert code == 0 and token not in out, "raw guest key came back from invite list"
    invite_id = json.loads(out)["invites"][0]["id"]
    code, out = skein("host", "invite", "revoke", invite_id)
    assert code == 0, f"revoke failed: {out}"
    code, out = skein("guest", "sync")
    assert code != 0 and "401" in out, f"kicked guest still gets in: {out}"
    st, _ = http_json(strict_url, "GET", "/api/v1/projects/e2e-cli/messages")
    assert st == 401, f"strict hub answered a request without a key: {st}"
    return "create, join, post, 3 refusals, list, revoke; no key gets 401"


def main() -> int:
    parser = argparse.ArgumentParser(description="Skein Cross-Seam E2E QA Suite")
    parser.add_argument(
        "--bin",
        default="./target/release/skein",
        help="Path to compiled skein binary",
    )
    parser.add_argument(
        "--hub-url",
        default="",
        help="Use an already-running Open-mode hub URL instead of spawning one",
    )
    parser.add_argument(
        "--ollama-url",
        default="",
        help="Optional live Ollama URL (defaults to embedded mock Ollama server)",
    )
    parser.add_argument(
        "--skip-strict",
        action="store_true",
        help="Skip spawning the Phase-5 strict security hub test",
    )
    parser.add_argument(
        "--report-json",
        default="",
        help="Optional path to write JSON test & benchmark report",
    )
    args = parser.parse_args()

    runner = E2ERunner()
    procs: List[ManagedProcess] = []
    tmpdir = Path(tempfile.mkdtemp(prefix="skein-e2e-"))
    mock_ollama: Optional[MockOllamaServer] = None

    try:
        if args.ollama_url:
            byom_url = args.ollama_url.rstrip("/")
        else:
            mock_ollama = MockOllamaServer().start()
            byom_url = mock_ollama.base_url

        print(f"=== Skein Cross-Seam E2E QA Suite (BYOM={byom_url}) ===")

        if args.hub_url:
            open_url = args.hub_url.rstrip("/")
            wait_for_health(open_url, timeout=10.0)
        else:
            if not Path(args.bin).exists():
                raise RuntimeError(
                    f"Binary not found at {args.bin}. Build with: "
                    "cargo build --release --bin skein --features skein-hub/embed-ui"
                )
            open_url, p_open = start_isolated_stack(
                args.bin, tmpdir, "open", "open", byom_url
            )
            procs.extend(p_open)

        runner.run_check("1. NATS messaging, idempotency & zero-poll SSE", lambda: test_nats_messaging_and_zero_poll(open_url))
        runner.run_check("2. Atomic task claims (NATS KV CAS 200 vs 409)", lambda: test_atomic_task_claims(open_url))
        runner.run_check("3. Flexible Scratch live resize (2GiB->512MiB->4GiB) & pin", lambda: test_flexible_scratch_resize_and_eviction(open_url))
        runner.run_check("4. 111-msg verbose replay benchmark (>=75% T1 savings)", lambda: test_replay_benchmark_t1_savings(open_url, runner))
        runner.run_check("5. 5-hook + 4-table claude-mem BYOM pipeline (0 primary tok)", lambda: test_five_hook_memory_pipeline(open_url, byom_url, mock_ollama))
        runner.run_check("6. HTTPS fallback parity, Plans TOC & Embedded Web UI", lambda: test_https_fallback_plans_and_ui(open_url))
        runner.run_check("8. [v2] Self-negotiating Handshake & Streamable HTTP POST /mcp (11 tools)", lambda: test_v2_handshake_and_http_mcp(open_url))
        runner.run_check("9. [v2] Outbound skein runner Wake, Allowlist rejection & SKEIN_AUDIT", lambda: test_v2_runner_wake_and_audit(open_url))
        runner.run_check("10. [v2] Auto-Skills IR, Agent Swap, Managed AGENTS.md & 1-Click Revert", lambda: test_v2_skills_and_agent_swap(open_url))
        runner.run_check("11. [v2] Multi-Machine Visual Git Snapshots & Credential URL Scrubbing", lambda: test_v2_visual_git_snapshots_and_scrubbing(open_url))
        runner.run_check("12. [v2] Quirky Overview, Dedicated Settings (PAT Mask) & BYOM Test", lambda: test_v2_overview_settings_and_byom_test(open_url, byom_url))
        hub_data = None if args.hub_url else tmpdir / "open" / "hub_data"
        runner.run_check("13. [v2.1] Guest key jail in open mode, MCP, join page & kick", lambda: test_v21_guest_jail(open_url))
        runner.run_check("14. [v2.1] Per-project encryption at rest, rotate & revoke", lambda: test_v21_project_encryption(open_url, hub_data))
        runner.run_check("15. [v2.1] BYOM effort, write-only API key & claude-mem.db upload", lambda: test_v21_byom_vault_and_import(open_url, byom_url, tmpdir))

        if not args.skip_strict:
            strict_admin_key = "skn_e2e_bootstrap_admin_token"
            os.environ["SKEIN_ADMIN_KEY"] = strict_admin_key
            strict_url, p_strict = start_isolated_stack(
                args.bin,
                tmpdir,
                "strict",
                "strict",
                byom_url,
                extra_env={"SKEIN_ADMIN_KEY": strict_admin_key, "SKEIN_PUBLIC_URL": PUBLIC_URL},
            )
            procs.extend(p_strict)
            runner.run_check("7. Phase-5 Strict Trust allowlist, revocation & audit", lambda: test_phase5_strict_security(strict_url))
            runner.run_check("16. [v2.1] skein invite / connect --invite against a strict hub", lambda: test_v21_cli_invite_on_strict_hub(args.bin, strict_url, strict_admin_key, tmpdir))

        passed = sum(1 for r in runner.results if r["ok"])
        failed = sum(1 for r in runner.results if not r["ok"])
        summary = {
            "passed": passed,
            "failed": failed,
            "total": len(runner.results),
            "results": runner.results,
            "benchmarks": runner.benchmarks,
        }
        print(f"\n=== Summary: {passed}/{len(runner.results)} passed, {failed} failed ===")
        if runner.benchmarks:
            print(json.dumps(runner.benchmarks, indent=2))
        if args.report_json:
            Path(args.report_json).write_text(json.dumps(summary, indent=2) + "\n")
        return 0 if failed == 0 else 1
    finally:
        for p in reversed(procs):
            p.stop()
        if mock_ollama:
            mock_ollama.stop()
        shutil.rmtree(tmpdir, ignore_errors=True)


if __name__ == "__main__":
    sys.exit(main())
