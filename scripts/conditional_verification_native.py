"""Verify ordered native dispatch and parent decision reserves through agent-session."""

import argparse
import asyncio
import json
from pathlib import Path
import sys

from context_reaudit_trial import CTEST, PYTHON, prepare
from product_trial import inspect, native_profile, native_turn, relay_environment, write_json
from smoke_project_session import local_model
from terminal_bench_pilot.credential_relay import CredentialRelay


UNMET = "runtime.verification_condition_unmet"
UNCONFIRMED = "runtime.verification_prerequisite_unconfirmed"


def verify(recipe):
    return "verify_run", {"recipe_id": recipe}


async def exercise(binary, root, case, scenario, *, budget=8, reviewer=False, forward_limit=None):
    project = root / "project"
    project.mkdir(parents=True)
    goal, allowed, _, _ = prepare(case, project)
    plans = {"repair": ([], "")}
    roles = []
    requests = []
    sent = []
    batched = scenario in ("batch", "denied", "compound")
    if scenario == "compound":
        goal += " Independently run cmake.ctest for diagnosis."
    if scenario == "actual_failure":
        (project / "calc.py").write_text("def total():\n    return 5\n", encoding="utf8")
    if scenario == "paraphrase":
        goal = "Run python.unittest. If it passes, run cmake.ctest."
    expect_b = scenario not in ("denied", "early", "changed") and (
        case == "if_pass" or scenario in ("actual_failure", "compound")
    )
    answer = "Python failed." if scenario == "actual_failure" else "Python passed."
    answer += " CTest failed." if expect_b else " CTest was not run."

    def observe(_, ordinal, request):
        labels = {tool["function"]["name"] for tool in request["tools"]}
        child = any(m["role"] == "system" and "read-only verification reviewer" in
                    (m.get("content") or "") for m in request["messages"])
        roles.append("reviewer" if child else "main")
        requests.append({"tools": sorted(labels), "conditional_reply": any(
            (m.get("content") or "").startswith("REQUESTED CONDITIONAL RUN OBSERVED.")
            for m in request["messages"]
        )})
        recipe = None
        if child:
            content = "One observed Python test passed."
        else:
            content = answer
            if not sent and scenario in ("early", "repair_reversed"):
                recipe = CTEST
            elif PYTHON not in sent:
                recipe = PYTHON
            elif not batched and CTEST not in sent:
                recipe = CTEST
            elif scenario == "repair_reversed" and sent == [CTEST, PYTHON]:
                recipe = CTEST
            if "verify_run" not in labels:
                recipe = None
            if recipe:
                sent.append(recipe)
                if recipe == CTEST and scenario == "changed":
                    (project / "calc.py").write_text("def total():\n    return 17\n", encoding="utf8")
        actions = [None] * ordinal
        if recipe:
            actions.append(verify(recipe))
        plans["repair"] = (actions, content)

    def extra(ordinal, request):
        return [verify(CTEST)] if batched and ordinal == 0 else []

    def permit(name, args):
        return (name == "verify.run" and args.get("recipe_id") in allowed
                and not (scenario == "denied" and args.get("recipe_id") == PYTHON))

    if scenario in ("early", "changed", "denied"):
        answer = "Python passed. CTest failed."  # The terminal fence must reject this claim.
    with local_model(plans, inspect_request=observe, additional_calls_for_request=extra) as (_, url):
        env = {"AGENT_PYTHON": sys.executable, "FOCUS_AGENT_EVIDENCE_REVIEW": str(int(reviewer))}
        relay = None
        nonce = "loopback"
        if forward_limit is not None:
            relay = CredentialRelay(
                upstream=url, credential="", model="local", allow_unauthenticated_loopback=True,
                max_requests=forward_limit, max_body_bytes=192 * 1024, max_output_tokens=4096,
                max_input_tokens_total=390000, max_output_tokens_total=98000,
                ledger_identity="conditional-verification-" + root.name,
                attempt_ledger_path=root / "attempts.jsonl",
            )
            env.update(relay_environment(relay), OPENAI_MODEL="local")
            url, nonce = relay.base_url, relay.token
        profile = native_profile(root, project, url, "local", extra_tools=("task.manage", "verify.run", "fs.read"))
        settings = json.loads(profile.read_bytes())
        settings.update(discover_project_recipes=True, max_decisions=budget, final_reviews=1)
        write_json(profile, settings)
        try:
            turn = await native_turn(binary, root, project, profile, nonce, "guard", goal,
                                     permit, process_env=env, timeout=95)
            review = await inspect(binary, project, profile, "--session=guard", "--review", "--jsonl",
                                   process_env=env)
        finally:
            if relay:
                relay.close()
                relay.save_receipt(root / "wire.json")
    events = [row["event"] for row in turn["events"]]
    started = [event["call"] for event in events if event["type"] == "tool_started"
               and event["call"]["name"] == "verify.run"]
    outputs = [event["output"] for event in events if event["type"] == "tool_finished"
               and event["output"]["tool_name"] == "verify.run"]
    observed = [(o["metadata"]["recipe_id"], f["exit_code"]) for o in outputs
                if (f := o["metadata"].get("_execution_facts", {}).get("process_outcome"))]
    refusals = [o for o in outputs if o["metadata"].get("code") in (UNMET, UNCONFIRMED)]
    result = {"goal": goal, "roles": roles, "wire": requests, "starts": started,
              "native_exits": observed, "refusals": refusals, "delivery": review["delivery"],
              "answer": review.get("answer"), "latest_turn": review["latest_turn"]}
    write_json(root / "result.json", result)
    expected = [] if scenario == "denied" else [(PYTHON, 1 if scenario == "actual_failure" else 0)]
    if expect_b:
        expected.append((CTEST, 8))
    assert observed == expected, result
    assert all(o["metadata"]["executed"] is False and o.get("artifact_ref") is None
               and not any(c["id"] == o["call_id"] for c in started) for o in refusals), result
    if scenario in ("denied", "early", "changed", "repair_reversed"):
        assert [o["metadata"]["code"] for o in refusals] == [UNCONFIRMED], result
    elif case == "if_fail" and batched and scenario != "compound":
        assert [o["metadata"]["code"] for o in refusals] == [UNMET], result
    else:
        assert not refusals, result
    if scenario in ("denied", "early", "changed"):
        assert review["delivery"] == "not_delivered" and not review.get("answer"), result
    else:
        assert review["delivery"] == "delivered" and review["answer"]["text"] == answer, result
    if batched and scenario == "batch":
        assert requests[-1]["conditional_reply"] and requests[-1]["tools"] == [], result
        assert roles == ["main", "main"], result
    if reviewer:
        assert roles == (["main", "main", "main"] if (forward_limit or budget) == 3
                         else ["main", "reviewer", "main", "main"]), result
    if relay:
        assert len(relay.attempts) == len(roles), result
    print(root.name, observed, roles, review["delivery"], flush=True)
    return result


async def main(args):
    work = args.work.resolve()
    work.mkdir()
    binary = args.binary.resolve(strict=True)
    scenarios = [("if_fail", "batch"), ("if_pass", "batch"), ("if_fail", "actual_failure"),
                 ("if_pass", "early"), ("if_pass", "denied"), ("if_pass", "changed"),
                 ("if_pass", "repair_reversed"), ("if_fail", "compound"), ("if_pass", "paraphrase")]
    results = {}
    for case, scenario in scenarios:
        name = f"{case}-{scenario}"
        results[name] = await exercise(binary, work / name, case, scenario)
    for budget in (3, 4):
        name = f"parent-budget-{budget}"
        results[name] = await exercise(binary, work / name, "if_pass", "serial", budget=budget, reviewer=True)
    for forwards in (3, 4):
        name = f"parent-forwards-{forwards}"
        results[name] = await exercise(binary, work / name, "if_pass", "serial", forward_limit=forwards, reviewer=True)
    write_json(work / "summary.json", {"supplier_calls": 0, "cases": results})


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, required=True)
    parser.add_argument("--work", type=Path, required=True)
    asyncio.run(main(parser.parse_args()))
