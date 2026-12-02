"""Native closeout under a transparent, strictly metered local relay."""
import argparse
import asyncio
import json
import os
from pathlib import Path
import sys

from product_trial import inspect, native_profile, native_turn, permits_paths, relay_environment, write_json
from smoke_project_session import local_model
from terminal_bench_pilot.credential_relay import CredentialRelay, inspect_attempt_ledger

RECIPE = "python.unittest"
READS = 4
USAGE = 16000
USER_MARKER = "PRESERVE_THE_ORIGINAL_TASK_2A71"
ANSWER = "The current Python suite passed. The checked function returns 4."


def setup_project(root):
    root.mkdir()
    (root / "calc.py").write_text("def total():\n    return 4\n", encoding="utf8")
    (root / "test_calc.py").write_text(
        "import unittest\nfrom calc import total\n"
        "class Calc(unittest.TestCase):\n    def test_total(self): self.assertEqual(total(), 4)\n",
        encoding="utf8",
    )
    for i in range(READS):
        (root / f"prior-{i}.txt").write_text(
            "\n".join(f"Historical optional row {j:03d} for read {i}. " + "artifact audit " * 7
                      for j in range(62)),
            encoding="utf8",
        )


def matches_native_receipt(note, output, check):
    facts = output["metadata"]["_execution_facts"]
    probe = facts["verification_probe"]
    if (not check or not check["passed"]
            or check.get("source_digest_status", check["source_status"]) != "matches_observed_inputs"
            or probe != check["recipe"] or check["artifact"] != output["artifact_ref"]
            or check["call_id"] != output["call_id"] or not check.get("source_digest")
            or check["source_digest"] != facts.get("verification_source_digest")
            or check.get("source_scope", "project") != facts.get("verification_source_scope", "project")):
        return False
    header = (f'CURRENT VERIFIED RECEIPT ({output["artifact_ref"]}). Recipe '
              f'{json.dumps(probe["recipe_id"])} @ {json.dumps(probe["recipe_revision"])} completed on current workspace revision ')
    if not note.startswith(header):
        return False
    lines = note.splitlines()
    if len(lines) < 2 or not lines[1].startswith("Verified basis "):
        return False
    expected = {"call_id": output["call_id"], "source_digest": facts["verification_source_digest"],
                "source_scope": facts.get("verification_source_scope", "project")}
    return json.loads(lines[1].removeprefix("Verified basis ")) == expected


async def exercise(binary, output, input_limit, *, observe_wire=True, impossible=False):
    output.mkdir(parents=True)
    project = output / "source"
    setup_project(project)
    operator = output / "operator"
    operator.mkdir()
    env_name = "LOCALAPPDATA" if os.name == "nt" else "HOME"
    env = {env_name: str(operator)}
    goal = (f"{USER_MARKER}. Read the supporting notes and verify calc.py using the registered "
            "Python unit-test suite. Report the value of total and the observed test result.")
    if impossible:
        goal += "\nRequired instruction body.\n" + "retain this requirement exactly\n" * 105
    actions = [("fs_read", {"path": f"prior-{i}.txt"}) for i in range(READS)]
    actions.append(("verify_run", {"recipe_id": RECIPE}))
    actions.append(("task_manage", {
        "base_anchor_revision": 0,
        "execution_disposition": {"kind": "ready_for_review", "reason": "Current source was tested.",
                                  "evidence_call_ids": [f"call-repair-{READS}"]},
        "final_answer": ANSWER,
    }))
    messages_seen = []
    receipt_messages = []

    def observe(_, __, request):
        text = "\n".join(message["content"] for message in request["messages"]
                         if isinstance(message.get("content"), str))
        receipt_messages.append([msg["content"] for msg in request["messages"]
                                 if msg.get("role") == "user" and isinstance(msg.get("content"), str)
                                 and msg["content"].startswith("CURRENT VERIFIED RECEIPT (")])
        calls = [call["id"] for msg in request["messages"] for call in msg.get("tool_calls", [])]
        results = [msg["tool_call_id"] for msg in request["messages"] if msg["role"] == "tool"]
        assert calls == results, "closeout must retain complete protocol exchanges"
        messages_seen.append({
            "preserves_goal": USER_MARKER in text,
            "retained_tool_results": len(results),
            "advertised_tools": sorted(t["function"]["name"] for t in request["tools"]),
        })

    with local_model(
        {"repair": (actions, ANSWER)}, inspect_request=observe,
        usage_for_request=lambda i, r: {"prompt_tokens": USAGE, "completion_tokens": 20},
    ) as (model, upstream):
        relay = CredentialRelay(
            upstream=upstream, credential="", model="local", allow_unauthenticated_loopback=True,
            max_requests=24, max_body_bytes=192*1024, max_output_tokens=4096,
            max_input_tokens_total=input_limit, max_output_tokens_total=98000,
            ledger_identity="closeout-" + output.name, attempt_ledger_path=output / "attempts.jsonl",
        )
        if not observe_wire:
            snapshot = relay.cumulative_budget_snapshot
            relay.cumulative_budget_snapshot = lambda **args: snapshot(
                **{k: v for k, v in args.items() if k != "include_wire_reservation"},
            )
        try:
            settings = native_profile(output, project, relay.base_url, "local",
                                      extra_tools=("fs.read", "task.manage", "verify.run"))
            conf = json.loads(settings.read_bytes())
            conf["discover_project_recipes"] = True
            write_json(settings, conf)
            process_env = {**env, **relay_environment(relay), "OPENAI_MODEL": "local"}
            turn = await native_turn(binary, output, project, settings, relay.token, "closeout",
                                     goal, permits_paths(set(), {RECIPE}), process_env=process_env, timeout=90)
            review = await inspect(binary, project, settings, "--session=closeout", "--review", "--jsonl",
                                   process_env=env)
        finally:
            relay.close()
            relay.save_receipt(output / "wire.json")
    rows = [row["event"] for row in turn["events"]]
    proofs = [event["output"] for event in rows if event["type"] == "tool_finished"
              and event["output"]["tool_name"] == "verify.run" and event["output"]["ok"]]
    check = next((row for row in review["checks"] if row["recipe"]["recipe_id"] == RECIPE), None)
    for observation, notes in zip(messages_seen, receipt_messages, strict=True):
        observation["source_receipt"] = any(matches_native_receipt(note, output, check)
                                            for note in notes for output in proofs)
    repacks = [row["message"] for row in rows if isinstance(row.get("message"), str)
               and row["message"].startswith("cumulative input repack")]
    attempts = inspect_attempt_ledger(output / "attempts.jsonl")
    assert attempts["usage_complete"] and model["calls"] == len(relay.attempts)
    assert all(row["preserves_goal"] for row in messages_seen)
    record = {"exit": turn["code"], "outcome": review["latest_turn"]["outcome"],
              "delivery": review["delivery"], "answer": review["answer"]["text"] if review["answer"] else None,
              "checks": [r["passed"] for r in review["checks"] if r["recipe"]["recipe_id"] == RECIPE],
              "forwards": len(relay.attempts), "rejections": dict(relay.rejections),
              "not_forwarded": len(attempts["not_forwarded"]),
              "reservations": [row["input_tokens_reservation"] for row in relay.attempts],
              "repacks": repacks, "messages": messages_seen, "input_limit": input_limit}
    write_json(output / "result.json", record)
    return record


async def check_final_source_basis(binary, root, *, change_source, submit_answer):
    root.mkdir()
    project = root / "source"
    setup_project(project)
    operator = root / "operator"
    operator.mkdir()
    env = {"LOCALAPPDATA" if os.name == "nt" else "HOME": str(operator),
           "AGENT_PYTHON": sys.executable}
    verify = ("verify_run", {"recipe_id": RECIPE})
    submit = ("task_manage", {
        "base_anchor_revision": 0,
        "execution_disposition": {"kind": "ready_for_review", "reason": "The suite ran.",
                                  "evidence_call_ids": ["call-repair-0"]},
        "final_answer": ANSWER,
    })
    plain = "The earlier suite checked the prior version. The current source still needs verification."
    plans = {"repair": ([verify], "Initial review draft."),
             "submit": ([verify, verify, submit], "Unexpected fourth request."),
             "plain": ([], plain)}

    def observe(_, decision, request):
        if decision == 2:
            if change_source:
                (project / "calc.py").write_text("def total():\n    return 5\n", encoding="utf8")
            model["mode"] = "submit" if submit_answer else "plain"

    with local_model(plans, inspect_request=observe) as (model, endpoint):
        settings = native_profile(root, project, endpoint, "local",
                                  extra_tools=("verify.run", "task.manage"))
        config = json.loads(settings.read_bytes())
        config.update(discover_project_recipes=True, max_decisions=8, timeout_secs=120, final_reviews=1)
        write_json(settings, config)
        turn = await native_turn(binary, root, project, settings, "local-final", "closeout",
                                 "Run python.unittest and report its results.",
                                 permits_paths(set(), {RECIPE}), process_env=env, timeout=105)
        review = await inspect(binary, project, settings, "--session=closeout", "--review", "--jsonl",
                               process_env=env)
    events = [envelope["event"] for envelope in turn["events"]]
    assert model["calls"] == 3 and any(event["type"] == "autonomous_execution_reviewed"
                                      for event in events), review
    expected_source = "source_changed" if change_source else "matches_observed_inputs"
    assert [check["source_digest_status"] for check in review["checks"]
            if check["recipe"]["recipe_id"] == RECIPE] == [expected_source], review
    answer = (review.get("answer") or {}).get("text")
    if change_source and submit_answer:
        assert review["delivery"] == "not_delivered" and answer != ANSWER, review
        assert review["latest_turn"]["outcome"]["class"] == "run_budget", review
    else:
        assert review["delivery"] == "delivered" and answer == (ANSWER if submit_answer else plain), review
    return {"delivery": review["delivery"], "source": expected_source, "calls": model["calls"]}


async def run(args):
    root = args.output.resolve()
    root.mkdir()
    binary = args.binary.resolve(strict=True)
    legacy = args.baseline.resolve(strict=True) if args.baseline else binary
    calibration = await exercise(legacy, root / "open", 2_000_000, observe_wire=False)
    work_decisions = READS + 1
    used_before_close = work_decisions * USAGE
    original_close = calibration["reservations"][work_decisions]
    previous_minimum = max(i * USAGE + cost for i, cost in enumerate(calibration["reservations"][:work_decisions]))
    limit = max(previous_minimum + 768, used_before_close + original_close - 3000)
    assert limit + 700 < used_before_close + original_close, calibration["reservations"]
    # The packet still fits even though a second packet of this size would
    # not. Physical forward slots and the remaining input budget are distinct.
    current = calibration if binary == legacy else await exercise(binary, root / "current-open", 2_000_000)
    fit_limit = max(i * USAGE + size for i, size in enumerate(current["reservations"])) + 2048
    fits = await exercise(binary, root / "fits", fit_limit)
    assert fits["delivery"] == "delivered" and fits["answer"] == ANSWER and not fits["repacks"], fits
    assert fits["forwards"] == work_decisions + 1 and not fits["rejections"], fits
    assert fits["messages"][-1]["retained_tool_results"] == work_decisions, fits
    baseline = await exercise(legacy, root / "without-wire-contract", limit, observe_wire=False)
    result = await exercise(binary, root / "bounded", limit)
    refused = await exercise(binary, root / "unfit", 5000, impossible=True)
    assert baseline["checks"] == [True] and baseline["delivery"] == "not_delivered", baseline
    assert baseline["forwards"] == work_decisions and baseline["rejections"] == {"input_limit": 1}, baseline
    assert result["checks"] == [True] and result["delivery"] == "delivered" and result["answer"] == ANSWER, result
    assert result["forwards"] == work_decisions + 1 and not result["rejections"] and result["repacks"], result
    assert result["messages"][-1]["source_receipt"] and "verify_run" in result["messages"][-1]["advertised_tools"]
    assert refused["outcome"]["class"] == "run_input_budget" and refused["forwards"] == 0 and not refused["rejections"], refused
    final_source = {}
    for label, changed, submitted in (("stale", True, True), ("current", False, True), ("plain", True, False)):
        final_source[label] = await check_final_source_basis(
            binary, root / f"final-{label}", change_source=changed, submit_answer=submitted)
    write_json(root / "summary.json", {"baseline": baseline, "fits": fits, "candidate": result, "cannot_fit": refused,
                                       "final_source": final_source})
    print(f"Final delivered with {result['forwards']} local forwards and zero relay input refusals", flush=True)


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--binary", type=Path, required=True)
    p.add_argument("--baseline", type=Path)
    p.add_argument("--output", type=Path, required=True)
    asyncio.run(run(p.parse_args()))
