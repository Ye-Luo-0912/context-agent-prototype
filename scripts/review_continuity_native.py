"""Check whether limited child review evidence reaches a parent's final answer."""
import argparse
import asyncio
from hashlib import sha256
import json
from pathlib import Path
import re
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
OPPOSITE_REPORT = ("Observed one passing Python test. Every input is accepted by total. " * 23
                   + "\nStill unverified: zero input.")
SCENARIOS = {
    "original": (REPORT, "alternate inputs.", ANSWER),
    "opposite": (OPPOSITE_REPORT, "zero input.", f"Python passed. Input -4 was rejected. The file records {MARKER}."),
}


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


def native_test(messages, scenario):
    calls = {call["id"] for m in messages for call in m.get("tool_calls", [])
             if call["function"]["name"] == "verify_run"
             and json.loads(call["function"]["arguments"]).get("recipe_id") == PYTHON}
    test = "test_total" if scenario == "original" else "test_reject"
    return next((m["tool_call_id"] for m in messages if m["role"] == "tool" and m["tool_call_id"] in calls
                 and f"{test} (test_calc.Calc.{test}) ... ok" in m["content"]
                 and "unittest counts: collected=1, executed=1, skipped=0" in m["content"]
                 and (scenario == "original" or "rejected -4" in m["content"])), None)


def reviewer_gap(packet, call_id):
    if not call_id or packet.get("call_id") != call_id:
        return None
    body = packet.get("unverified")
    if body is None:
        match = re.search(r"\bStill unverified:\s*([^\n]*)", packet.get("report", ""))
        body = match.group(1) if match else ""
    complete = re.match(r"\s*([^.\n]+\.)", body)
    return complete.group(1) if complete else None


def report_packet(messages, header):
    return next((json.loads(m["content"].split("\n", 1)[1]) for m in messages
                 if m["role"] == "user" and m["content"].startswith(header)), {})


def common_prefix(previous, following):
    identical = 0
    for left, right in zip(previous["messages"], following["messages"]):
        if left != right:
            break
        identical += 1
    return {"messages": identical, "bytes": sum(previous["message_bytes"][:identical]),
            "same_settings": previous["settings"] == following["settings"]}


async def exercise(binary, root, limit, scenario, *, go_rewrite=False):
    root.mkdir(parents=True)
    project = root / "project"
    project.mkdir()
    prepare("reviewer_budget", project)
    child_report, expected_gap, expected_observation = SCENARIOS[scenario]
    if scenario == "opposite":
        (project / "calc.py").write_text(
            'def total(n):\n    if n < 0:\n        raise ValueError("negative")\n    return n\n', encoding="utf8")
        (project / "test_calc.py").write_text(
            "import unittest\nfrom calc import total\n"
            "class Calc(unittest.TestCase):\n"
            "    def test_reject(self):\n"
            "        with self.assertRaises(ValueError):\n"
            "            total(-4)\n"
            '        print("rejected -4")\n', encoding="utf8")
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
        advisory = report_packet(messages, "INDEPENDENT EVIDENCE REVIEW OF ")
        limits = report_packet(messages, "Reviewer limitations\n")
        runner_call = native_test(messages, scenario)
        review_pending = any(m["role"] == "user" and "review_pending=true" in m["content"] for m in messages)
        packet = [encoded(m) for m in messages]
        visible = file_in_request(messages, revision)
        row = {"role": "reviewer" if child else "main", "file_visible": visible, "advisory": advisory,
               "limits": limits, "review_pending": review_pending, "native_test_call": runner_call,
               "messages": [sha256(m).hexdigest() for m in packet], "message_bytes": list(map(len, packet)),
               "tool_positions": {m["tool_call_id"]: i for i, m in enumerate(messages) if m["role"] == "tool"},
               "settings": sha256(encoded({k: v for k, v in request.items() if k != "messages"})).hexdigest()}
        requests.append(row)
        if child:
            plans["repair"] = ([], child_report)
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
            answer = expected_observation if visible and runner_call else "The source evidence is unavailable."
            # The draft omits the scope qualifier. The final-review decision has
            # to find it in its own input and cannot use the fixture's expected gap.
            if review_pending and (gap := reviewer_gap(limits or advisory, runner_call)):
                answer += f" Still unverified: {gap}"
            plans["repair"] = ([], answer)
            return
        plans["repair"] = ([None] * index + [action], "")

    def usage(index, _):
        child = requests[index]["role"] == "reviewer"
        return {"prompt_tokens": 5000 if child else 100, "completion_tokens": 450 if child else 20}

    with local_model(plans, inspect_request=observe, usage_for_request=usage) as (_, url):
        routing = ({"upstream_model": "opencode-go/deepseek-v4.1-flash",
                    "upstream_session_id": "local-review-continuity",
                    "upstream_cache_partition": "b" * 32} if go_rewrite else {})
        relay = CredentialRelay(upstream=url, model="local", credential="", allow_unauthenticated_loopback=True,
                                max_requests=8, max_body_bytes=192 * 1024, max_output_tokens=4096,
                                max_input_tokens_total=limit, max_output_tokens_total=98000,
                                attempt_ledger_path=root / "attempts.jsonl", ledger_identity="parent-wire-probe",
                                **routing)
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
    handoff = parents[2]
    advisory = handoff["advisory"]
    final, = [p for p in parents if p["review_pending"]]
    assert check["passed"] and check.get("source_digest_status", check["source_status"]) == "matches_observed_inputs"
    assert advisory["call_id"] == verification["call_id"] == check["call_id"]
    assert advisory["recipe_id"] == PYTHON and advisory["source_digest"] == check["source_digest"]
    assert advisory["source_scope"] == check.get("source_scope", "project")
    assert child_report.startswith(advisory["report"]) and advisory["partial"] == (advisory["report"] != child_report)
    if "unverified" in advisory:
        assert advisory["unverified"] in child_report and advisory["unverified"] not in advisory["report"]
    if final["limits"]:
        assert final["limits"]["call_id"] == verification["call_id"]
        assert final["limits"]["unverified"] in child_report
    assert review["delivery"] == "delivered"
    answer = review["answer"]["text"]
    assert answer in (expected_observation, f"{expected_observation} Still unverified: {expected_gap}")
    assert any(e["type"] == "assistant_message" and e["content"] == answer for e in events)
    ledger = inspect_attempt_ledger(root / "attempts.jsonl", include_attempts=True)
    assert ledger["usage_complete"] and not ledger["not_forwarded"]
    assert len(ledger["attempt_records"]) == len(requests)
    final_prefix = common_prefix(handoff, final)
    verification_position = handoff["tool_positions"][verification["call_id"]]
    record = {"limit": limit, "scenario": scenario, "go_rewrite": go_rewrite, "delivery": review["delivery"], "answer": answer,
              "expected_gap": expected_gap,
              "handoff_gap": reviewer_gap(advisory, verification["call_id"]),
              "final_review_gap": reviewer_gap(final["limits"] or final["advisory"], final["native_test_call"]),
              "correct_answer_with_gap": answer == f"{expected_observation} Still unverified: {expected_gap}",
              "handoff_partial": advisory["partial"],
              "roles": [r["role"] for r in requests], "reads": [o["call_id"] for o in outputs if o["tool_name"] == "fs.read"],
              "repacks": [e["message"] for e in events if e["type"] == "warning" and e["message"].startswith("cumulative input repack")],
              "post_review_bytes": len(advisory["report"].encode()), "final_review_file": final["file_visible"],
              "handoff_prefix": common_prefix(parents[1], parents[2]),
              "final_review_prefix": final_prefix,
              "prefix_includes_verification": verification_position < final_prefix["messages"],
              "reservations": [r["input_tokens_reservation"] for r in ledger["attempt_records"]]}
    write_json(root / "request_fingerprints.json", requests)
    write_json(root / "result.json", record)
    return record


async def main(args):
    for scenario in SCENARIOS if args.scenario == "all" else (args.scenario,):
        for limit in (24200, 25200, 70000):
            arms = [("candidate", args.binary)]
            if args.baseline:
                arms.insert(1 if limit == 25200 else 0, ("baseline", args.baseline))
            rows = {}
            for arm, binary in arms:
                path = args.output / scenario / f"{arm}-{limit}"
                row = await exercise(binary.resolve(), path, limit, scenario, go_rewrite=args.go_rewrite)
                rows[arm] = row
                print(scenario, arm, limit, len(row["roles"]), "forwards,", len(row["reads"]), "reads,",
                      len(row["repacks"]), "repacks, gap in answer:", row["correct_answer_with_gap"], flush=True)
                if arm == "candidate":
                    assert row["roles"] == ["main", "main", "reviewer", "main", "main"], row
                    assert len(row["reads"]) == 1 and row["final_review_file"] and not row["repacks"], row
                    assert row["final_review_prefix"]["same_settings"] and row["prefix_includes_verification"], row
                    assert row["handoff_gap"] == row["final_review_gap"] == row["expected_gap"], row
                    assert row["correct_answer_with_gap"], row
                    if limit == 24200:
                        assert row["handoff_partial"], row
                    elif limit == 70000:
                        assert not row["handoff_partial"], row
            if "baseline" in rows:
                for key in ("roles", "reads", "repacks"):
                    assert len(rows["candidate"][key]) <= len(rows["baseline"][key]), rows


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", type=Path, required=True)
    parser.add_argument("--baseline", type=Path)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--scenario", choices=("all", *SCENARIOS), default="all")
    parser.add_argument("--go-rewrite", action="store_true", help="Use the fixed Go rewrite against the same local model")
    asyncio.run(main(parser.parse_args()))
