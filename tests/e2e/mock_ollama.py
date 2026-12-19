#!/usr/bin/env python3
"""
Lightweight mock Ollama HTTP server for Skein E2E tests.

Validates that Skein's BYOM memory worker:
  - Calls /api/chat (or /api/generate) with structured JSON output
  - Passes `"think": false` for Qwen3/3.5 compatibility when configured
  - Produces 0 primary coding-agent quota tokens

Returns valid JSON conforming to Skein's `observations` and 5-part
`session_summaries` schemas.
"""

import json
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from typing import Any, Dict, List


class MockOllamaServer:
    def __init__(self, host: str = "127.0.0.1", port: int = 0) -> None:
        self.requests_seen: List[Dict[str, Any]] = []
        self._lock = threading.Lock()
        parent = self

        class Handler(BaseHTTPRequestHandler):
            def log_message(self, format: str, *args: Any) -> None:
                return  # Keep test output clean

            def _send_json(self, status: int, payload: Dict[str, Any]) -> None:
                raw = json.dumps(payload).encode("utf-8")
                self.send_response(status)
                self.send_header("Content-Type", "application/json")
                self.send_header("Content-Length", str(len(raw)))
                self.end_headers()
                self.wfile.write(raw)

            def do_GET(self) -> None:
                if self.path.startswith("/api/tags"):
                    self._send_json(
                        200,
                        {
                            "models": [
                                {"name": "qwen3:4b", "size": 2700000000},
                                {"name": "nomic-embed-text", "size": 274000000},
                            ]
                        },
                    )
                else:
                    self._send_json(200, {"status": "ok"})

            def do_POST(self) -> None:
                length = int(self.headers.get("Content-Length", "0"))
                raw = self.rfile.read(length) if length > 0 else b"{}"
                try:
                    body = json.loads(raw.decode("utf-8"))
                except Exception:
                    body = {}

                with parent._lock:
                    parent.requests_seen.append({"path": self.path, "body": body})

                if self.path.startswith("/api/embeddings") or self.path.startswith("/api/embed"):
                    self._send_json(200, {"embedding": [0.01] * 16, "embeddings": [[0.01] * 16]})
                    return

                # Decide whether caller is asking for a 5-part session summary or an observation
                prompt_blob = json.dumps(body).lower()
                is_summary = (
                    "investigated" in prompt_blob
                    and "next_steps" in prompt_blob
                ) or "session_summar" in prompt_blob

                if is_summary:
                    structured = {
                        "request": "Implement and verify NATS JetStream task CAS locks and scratch pool resize.",
                        "investigated": "Audited KV revision conflicts, Object Store stream max_bytes updates, and hook redaction.",
                        "learned": "Atomic expected_revision prevents double-claims; live max_bytes updates preserve pinned blobs.",
                        "completed": "Verified 5-hook memory capture, CAS claims, and 2 GiB flexible scratch resize end-to-end.",
                        "next_steps": "Run Phase-5 strict mode allowlist checks and cut v1.0.0 release binaries.",
                    }
                else:
                    structured = {
                        "type": "feature",
                        "title": "Verified atomic KV task claim & flexible scratch resize",
                        "subtitle": "CAS revision lock + zstd scratch pool",
                        "facts": [
                            "Competing task claims return 409 ERR:REVISION_CONFLICT",
                            "Scratch pool defaults to 2 GiB and resizes live without wipe",
                        ],
                        "narrative": "Captured tool execution verifying Skein JetStream KV CAS semantics and BYOM offload.",
                        "concepts": ["pattern", "contract"],
                        "files_read": ["CONTRACTS.md"],
                        "files_modified": ["crates/skein-hub/src/lib.rs"],
                    }

                content_str = json.dumps(structured)
                if self.path.startswith("/api/generate"):
                    self._send_json(
                        200,
                        {
                            "model": body.get("model", "qwen3:4b"),
                            "response": content_str,
                            "done": True,
                            "eval_count": 64,
                            "prompt_eval_count": 128,
                        },
                    )
                else:
                    self._send_json(
                        200,
                        {
                            "model": body.get("model", "qwen3:4b"),
                            "message": {"role": "assistant", "content": content_str},
                            "done": True,
                            "eval_count": 64,
                            "prompt_eval_count": 128,
                        },
                    )

        self._server = ThreadingHTTPServer((host, port), Handler)
        self.port = self._server.server_address[1]
        self.base_url = f"http://{host}:{self.port}"
        self._thread = threading.Thread(target=self._server.serve_forever, daemon=True)

    def start(self) -> "MockOllamaServer":
        self._thread.start()
        return self

    def stop(self) -> None:
        self._server.shutdown()
        self._server.server_close()

    def count(self) -> int:
        with self._lock:
            return len(self.requests_seen)

    def snapshot(self) -> List[Dict[str, Any]]:
        with self._lock:
            return list(self.requests_seen)
