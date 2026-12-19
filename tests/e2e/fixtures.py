#!/usr/bin/env python3
"""
Synthetic 111-message verbose multi-agent coordination corpus + sample sprint plan
for Skein E2E benchmarks.

Matches empirical verbose multi-agent statistics (~626 char median, ~1,587 char p90,
up to ~3,100 chars, ~22k+ total tokens) using 100% synthetic software-engineering
handoff content with zero private or personal data.
"""

from typing import Dict, List


SAMPLE_PLAN_MD = """# Sprint 1 Execution Plan

## 1. Objectives
Ship NATS JetStream messaging, atomic KV task locks, flexible 2 GiB scratch pool,
and 100% claude-mem-faithful BYOM memory capture.

## 2. Token Guardrails
Enforce T0/T1/T2/T3 wire caps with automatic scratch spilling and live BPE counters.

## 3. Security Gate
Activate TLS 1.3, Ed25519 NKeys/JWTs, pending device approval, and fingerprinted audit logs.
"""


def generate_verbose_corpus(count: int = 111) -> List[Dict[str, str]]:
    tags = ["CONTRACT", "VERIFY", "DONE", "CLAIM", "BUG", "DECISION", "HANDOFF"]
    senders = ["Agent-Alpha", "Agent-Beta", "Agent-Gamma", "Agent-Delta"]
    modules = [
        "nats_jetstream_broker",
        "kv_cas_task_ledger",
        "scratch_object_store",
        "wire_tier_guardrail",
        "byom_memory_worker",
        "embedded_web_dashboard",
        "strict_auth_middleware",
    ]

    messages: List[Dict[str, str]] = []
    for i in range(1, count + 1):
        tag = tags[i % len(tags)]
        sender = senders[i % len(senders)]
        recipient = senders[(i + 1) % len(senders)] if i % 3 != 0 else "All"
        mod = modules[i % len(modules)]
        task_id = f"T{(i % 24) + 1:02d}"
        sha = f"{(0xA100000 + i * 7919) & 0xFFFFFFF:07x}"

        # Mirror realistic verbose prose distribution (median ~650c, p90 ~1,650c)
        base_prose = (
            f"[{tag}] {task_id} sha={sha} module={mod}\n"
            f"Hey {recipient}, quick detailed update after completing my latest pass on `{mod}`. "
            f"I inspected the full state transition table, re-ran every unit and integration check "
            f"across the workspace, and verified that all edge cases around serialization, retries, "
            f"idempotency keys, and concurrent updates behave cleanly under load.\n\n"
            f"Key changes applied in commit {sha}:\n"
            f"- Refactored `{mod}` handler to validate payloads strictly before touching persistent state.\n"
            f"- Added regression coverage for timeout recovery, empty streams, and out-of-order deliveries.\n"
            f"- Confirmed zero compiler warnings and clean latency profile (<4ms p99 local loopback).\n"
            f"Please review the schema delta and let me know if you want any follow-up adjustments "
            f"before I merge into the integration branch."
        )

        # ~15% of messages are long p90/max prose logs (~1,600 - 2,800 chars)
        if i % 7 == 0:
            extra_trace = "\n\nDetailed verification log excerpt:\n" + "\n".join(
                f"  step {s:02d}: checked invariant_{s} on {mod} (expected=ok, actual=ok, elapsed_ms={s * 2 + 1})"
                for s in range(1, 16)
            )
            base_prose += extra_trace

        if i % 19 == 0:
            extra_diff = "\n\nExtended architectural rationale:\n" + (
                "Because multiple autonomous coding agents reconnect asynchronously across sprints, "
                "replaying full unstructured transcripts compounds context window overhead linearly "
                "with session duration. Offloading diffs and verification transcripts to content-"
                "addressed object storage keeps the coordination stream concise and fast. " * 4
            )
            base_prose += extra_diff

        messages.append(
            {
                "sender": sender,
                "recipient": recipient,
                "tag": tag,
                "task_id": task_id,
                "text": base_prose,
            }
        )

    return messages
