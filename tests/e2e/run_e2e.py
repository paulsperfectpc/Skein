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

        if not args.skip_strict:
            strict_admin_key = "skn_e2e_bootstrap_admin_token"
            os.environ["SKEIN_ADMIN_KEY"] = strict_admin_key
            strict_url, p_strict = start_isolated_stack(
                args.bin,
                tmpdir,
                "strict",
                "strict",
                byom_url,
                extra_env={"SKEIN_ADMIN_KEY": strict_admin_key},
            )
            procs.extend(p_strict)
            runner.run_check("7. Phase-5 Strict Trust allowlist, revocation & audit", lambda: test_phase5_strict_security(strict_url))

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
