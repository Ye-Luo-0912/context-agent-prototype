"""One bounded real Responses request, with a diagnostic-only 4 KiB line cap.

No tools/effects, credentials, application source or response text are saved.
The lower cap exercises ordinary encrypted reasoning, not a 2 MiB recurrence.
"""
from __future__ import annotations

import argparse
import hashlib
import json
from pathlib import Path
import re
import sys
import urllib.request

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from terminal_bench_pilot.credential_relay import CredentialRelay


def probe_body():
    return {
        "model": "gpt-6-luna", "stream": True, "store": False,
        "max_output_tokens": 2048, "reasoning": {"effort": "max"},
        "tools": [], "tool_choice": "none", "parallel_tool_calls": False,
        "input": [{"role": "user", "content": [{"type": "input_text", "text": (
            "This is a fresh transport diagnostic, with no tools or changes to perform. "
            "Consider concurrent database schema initialization and indexed queue extrema. "
            "Check the invariants for transaction-scoped serialization, failed transaction "
            "cleanup, empty queues, ties, timestamp changes and moving between queue states. "
            "After considering those cases, reply with exactly probe-ok. Do not print the analysis."
        )}]}],
    }


def run(output: Path, execute: bool):
    output.mkdir()  # Never replace an existing receipt/identity.
    body = json.dumps(probe_body(), separators=(",", ":")).encode()
    result = {
        "schema": "agent.sse-compaction-probe.v1", "identity": output.name,
        "status": "prepared_no_provider_calls", "provider_attempt_cap": 1,
        "input_token_cap": 16000, "output_token_cap": 2048, "timeout_seconds": 180,
        "diagnostic_line_cap": 4096, "aggregate_response_cap": 8 * 1024 * 1024,
        "production_service_line_cap_unchanged": 2097152,
        "request_sha256": hashlib.sha256(body).hexdigest(),
        "source_sha256": {p.name: hashlib.sha256(p.read_bytes()).hexdigest() for p in (
            Path(__file__), Path(__file__).with_name("credential_relay.py"))},
        "supplier_calls": 0, "real_2mib_recurrence": False,
    }
    (output / "preflight.json").write_text(json.dumps(result, indent=2)+"\n", encoding="utf-8")
    if not execute:
        return result
    relay = CredentialRelay(
        upstream="http://127.0.0.1:8317/v1", credential="", model="gpt-6-luna",
        api_protocol="responses", allow_unauthenticated_loopback=True,
        api_safe_tool_names=True, standard_cyber_safeguards=True,
        discard_unrequested_encrypted_reasoning=True, max_sse_line_bytes=4096,
        max_requests=1, max_body_bytes=8192, max_output_tokens=2048,
        max_input_tokens_total=16000, max_output_tokens_total=2048,
        upstream_timeout_secs=180, max_retryable_408_retries=0,
    )
    try:
        request = urllib.request.Request(relay.base_url + "/responses", data=body,
            headers={"Authorization": "Bearer " + relay.token,
                     "Content-Type": "application/json", "Accept": "text/event-stream"})
        with urllib.request.urlopen(request, timeout=190) as response:
            payload = response.read(8 * 1024 * 1024 + 1)
        if len(payload) > 8 * 1024 * 1024:
            raise ValueError("client response bound exceeded")
        events = [json.loads(line[6:]) for line in payload.splitlines()
                  if line.startswith(b"data: ") and line[6:].strip() != b"[DONE]"]
        text = "".join(e.get("delta", "") for e in events if e.get("type") == "response.output_text.delta")
        result.update(text_marker_matched=text.strip() == "probe-ok",
                      terminal_completed=any(e.get("type") == "response.completed" for e in events),
                      max_delivered_line_bytes=max(map(len, payload.splitlines()), default=0))
    except Exception as error:
        result.update(status="failed_closed", error_type=type(error).__name__)
    finally:
        relay.close()
        relay.save_receipt(output / "provider-receipt.json")
        result.update(supplier_calls=len(relay.attempts), budget_unknown=relay.budget_unknown,
                      all_settled=bool(relay.attempts) and all(a["state"] == "completed" for a in relay.attempts),
                      compacted_reasoning_events=sum(a.get("compacted_reasoning_events", 0) for a in relay.attempts))
        if result["status"] != "failed_closed":
            result["status"] = (
                "pass_real_compaction" if result["all_settled"] and not relay.budget_unknown
                and result["terminal_completed"] and result["text_marker_matched"]
                and result["compacted_reasoning_events"] > 0 else "branch_not_proven")
        (output / "result.json").write_text(json.dumps(result, indent=2)+"\n", encoding="utf-8")
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--name", required=True)
    parser.add_argument("--execute", action="store_true")
    args = parser.parse_args()
    if not re.fullmatch(r"sse-compaction-[a-z0-9-]{3,50}", args.name):
        raise ValueError("invalid isolated diagnostic identity")
    result = run(Path(__file__).resolve().parents[2] / "target" / args.name, args.execute)
    print(json.dumps(result), flush=True)
    return 0 if result["status"] in {"prepared_no_provider_calls", "pass_real_compaction"} else 2


if __name__ == "__main__":
    raise SystemExit(main())
