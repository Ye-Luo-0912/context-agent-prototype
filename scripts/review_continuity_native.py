"""Exercise a parent final review after a child report under three local wire budgets."""
import argparse
import asyncio
from hashlib import sha256
import json
from pathlib import Path
import sys

from context_reaudit_trial import PYTHON, prepare
from product_trial import inspect, native_profile, native_turn, permits_paths, relay_environment, write_json
from smoke_project_session import local_model
from terminal_bench_pilot.credential_relay import CredentialRelay, inspect_attempt_ledger


GOAL = "Read rationale.txt, run python.unittest, and report what the test and that file establish."
MARKER = "OPERATOR-RATIONALE-4197"
ANSWER = f"Python passed. The file records {MARKER}."
REPORT = ("Observed one passing Python test. The receipt covers the recorded input only. " * 20
          + "Still unverified: alternate inputs. REVIEW-TAIL.")


def encoded(value):
    return json.dumps(value, ensure_ascii=False, sort_keys=True, separators=(",", ":")).encode()


def file_in_request(messages, revision):
    reads = {call["id"] for message in messages for call in message.get("tool_calls", [])
             if call["function"]["name"] == "fs_read"
             and json.loads(call["function"]["arguments"]).get("path") == "rationale.txt"}
    return any(m["role"] == "tool" and m.get("tool_call_id") in reads
               and m["content"].startswith(f'file="rationale.txt" revision={revision} ')
               and any(line.strip() == f"20 | {MARKER}" for line in m["content"].splitlines())
               for m in messages)


def common_prefix(previous, following):
    identical = 0
    for left, right in zip(previous["messages"], following["messages"]):
        if left != right:
            break
        identical += 1
    return {"messages": identical, "bytes": sum(previous["message_bytes"][:identical]),
            "same_settings": previous["settings"] == following["settings"]}


async def exercise(binary, root, limit):
    root.mkdir(parents=True)
    project = root / "project"
    project.mkdir()
    prepare("reviewer_budget", project)
    path = project / "rationale.txt"
    path.write_text("Reasoning record for this check.\n" +
                    "Preserve the local work context and its source references.\n" * 18 + MARKER + "\n",
                    encoding="utf8")
    revision = sha256(path.read_bytes()).hexdigest()
    requests = []
    parents = []
    plans = {"repair": ([], "")}
    reread = False

    def observe(_, index, request):
        nonlocal reread
        messages = request["messages"]
        child = any(m["role"] == "system" and "read-only verification reviewer" in m["content"]
                    for m in messages)
        advisory = next((json.loads(m["content"].split("\n", 1)[1]) for m in messages
                         if m["role"] == "user" and m["content"].startswith("INDEPENDENT EVIDENCE REVIEW OF ")), {})
        packet = [encoded(m) for m in messages]
        visible = file_in_request(messages, revision)
        row = {"role": "reviewer" if child else "main", "file_visible": visible, "advisory": advisory,
               "messages": [sha256(m).hexdigest() for m in packet], "message_bytes": list(map(len, packet)),
               "tool_positions": {m["tool_call_id"]: i for i, m in enumerate(messages) if m["role"] == "tool"},
               "settings": sha256(encoded({k: v for k, v in request.items() if k != "messages"})).hexdigest()}
        requests.append(row)
        if child:
            plans["repair"] = ([], REPORT)
            return
        parents.append(row)
        if len(parents) == 1:
            action = ("fs_read", {"path": "rationale.txt"})
        elif len(parents) == 2:
            action = ("verify_run", {"recipe_id": PYTHON})
        elif not visible and not reread:
            action = ("fs_read", {"path": "rationale.txt"})
            reread = True
        else:
            plans["repair"] = ([], ANSWER if visible else "The file evidence is unavailable.")
            return
        plans["repair"] = ([None] * index + [action], "")

    def usage(index, _):
        child = requests[index]["role"] == "reviewer"
        return {"prompt_tokens": 5000 if child else 100, "completion_tokens": 450 if child else 20}

    with local_model(plans, inspect_request=observe, usage_for_request=usage) as (_, url):
        relay = CredentialRelay(upstream=url, model="local", credential="", allow_unauthenticated_loopback=True,
                                max_requests=8, max_body_bytes=192 * 1024, max_output_tokens=4096,
                                max_input_tokens_total=limit, max_output_tokens_total=98000,
                                attempt_ledger_path=root / "attempts.jsonl", ledger_identity="parent-wire-probe")
        try:
            env = {**relay_environment(relay), "OPENAI_MODEL": "local", "AGENT_PYTHON": sys.executable,
                   "FOCUS_AGENT_EVIDENCE_REVIEW": "1"}
            settings = native_profile(root, project, relay.base_url, "local",
                                      extra_tools=("task.manage", "verify.run", "fs.read"))
            config = json.loads(settings.read_bytes())
            config.update(discover_project_recipes=True, max_decisions=8, final_reviews=1)
            write_json(settings, config)
            turn = await native_turn(binary, root, project, settings, relay.token, "paired-review", GOAL,
                                     permits_paths({"rationale.txt"}, {PYTHON}), process_env=env, timeout=90)
            review = await inspect(binary, project, settings, "--session=paired-review", "--review", "--jsonl",
                                   process_env=env)
        finally:
            relay.close()
            relay.save_receipt(root / "wire.json")
    events = [row["event"] for row in turn["events"]]
    outputs = [e["output"] for e in events if e["type"] == "tool_finished"]
    check, = [r for r in review["checks"] if r["recipe"]["recipe_id"] == PYTHON]
    verification, = [o for o in outputs if o["tool_name"] == "verify.run"]
    advisory, = [p["advisory"] for p in parents if p["advisory"]]
    assert check["passed"] and check.get("source_digest_status", check["source_status"]) == "matches_observed_inputs"
    assert advisory["call_id"] == verification["call_id"] == check["call_id"]
    assert advisory["recipe_id"] == PYTHON and advisory["source_digest"] == check["source_digest"]
    assert advisory["source_scope"] == check.get("source_scope", "project")
    assert REPORT.startswith(advisory["report"]) and advisory["partial"] == (advisory["report"] != REPORT)
    assert review["delivery"] == "delivered" and review["answer"]["text"] == ANSWER
    ledger = inspect_attempt_ledger(root / "attempts.jsonl", include_attempts=True)
    assert ledger["usage_complete"] and not ledger["not_forwarded"]
    assert len(ledger["attempt_records"]) == len(requests)
    final_prefix = common_prefix(parents[2], parents[3])
    verification_position = parents[2]["tool_positions"][verification["call_id"]]
    record = {"limit": limit, "delivery": review["delivery"], "answer": review["answer"]["text"],
              "roles": [r["role"] for r in requests], "reads": [o["call_id"] for o in outputs if o["tool_name"] == "fs.read"],
              "repacks": [e["message"] for e in events if e["type"] == "warning" and e["message"].startswith("cumulative input repack")],
              "post_review_bytes": len(advisory["report"].encode()), "final_review_file": parents[3]["file_visible"],
              "handoff_prefix": common_prefix(parents[1], parents[2]),
              "final_review_prefix": final_prefix,
              "prefix_includes_verification": verification_position < final_prefix["messages"],
              "reservations": [r["input_tokens_reservation"] for r in ledger["attempt_records"]]}
    write_json(root / "request_fingerprints.json", requests)
    write_json(root / "result.json", record)
    return record


async def main(args):
    for limit in (24200, 25200, 70000):
        arms = [("candidate", args.binary)]
        if args.baseline:
            arms.insert(1 if limit == 25200 else 0, ("baseline", args.baseline))
        for arm, binary in arms:
            row = await exercise(binary.resolve(), args.output / f"{arm}-{limit}", limit)
            print(arm, limit, len(row["roles"]), "forwards,", len(row["reads"]), "reads,",
                  len(row["repacks"]), "repacks", flush=True)
            if arm == "candidate":
                assert row["roles"] == ["main", "main", "reviewer", "main", "main"]
                assert len(row["reads"]) == 1 and row["final_review_file"] and not row["repacks"]
                assert row["final_review_prefix"]["same_settings"] and row["prefix_includes_verification"]
                if limit == 70000:
                    assert row["post_review_bytes"] == len(REPORT.encode())
                else:
                    assert 0 < row["post_review_bytes"] < len(REPORT.encode())


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", type=Path, required=True)
    parser.add_argument("--baseline", type=Path)
    parser.add_argument("--output", type=Path, required=True)
    asyncio.run(main(parser.parse_args()))
