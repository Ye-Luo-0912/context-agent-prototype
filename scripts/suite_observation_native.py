"""Native regression for reporting a completed test run without extra tool calls."""
import argparse
import asyncio
from hashlib import sha256
import json
import os
from pathlib import Path
import subprocess
import sys

from context_reaudit_judge import grade_conditional_execution
from context_reaudit_trial import CTEST, NODE, PYTHON, grade, independent_runner, prepare
from product_trial import inspect, native_profile, native_turn, permits_paths, relay_environment, write_json
from smoke_project_session import local_model
from terminal_bench_pilot.credential_relay import CredentialRelay


async def probe(binary, root, case, mode):
    project = root / "project"
    project.mkdir(parents=True)
    operator = root / "operator"
    operator.mkdir()
    instruction, recipes, decisions, budget = prepare(case, project)
    independent_runner(case, root)
    answer = {
        "node_empty": "The command completed with exit code 0. Zero tests were collected and zero executed.",
        "node_skip": "The command completed with exit code 0. One test was collected, one skipped, and zero executed.",
        "node_one": "The one captured test passed. Current source coverage could not be confirmed.",
        "reviewer_budget": "Python unittest passed. One test was collected and one executed, exit code 0.",
    }[case]
    if mode == "compound":
        instruction += " Also investigate the test discovery configuration."
    elif mode == "english":
        instruction = "Please execute node.test.npm and tell me how many tests ran?"
    elif mode == "chinese":
        instruction = "请运行 node.test.npm，告诉我执行了多少测试。"
    elif mode == "todo":
        (project / "sample.test.cjs").write_text(
            "const test = require('node:test'); test.todo('sample', () => console.log('CALLBACK_ENTERED'));\n",
            encoding="utf8",
        )
        oracle = subprocess.run(["node", "--test"], cwd=project, timeout=35,
                                capture_output=True, text=True, encoding="utf8", check=True).stdout
        assert "CALLBACK_ENTERED" in oracle and "todo 1" in oracle and "skipped 0" in oracle, oracle
        answer = "One test was marked TODO. No test was skipped. The callback printed CALLBACK_ENTERED."
    elif mode == "unconfirmed_source":
        with (project / "asset.bin").open("wb") as large_file:
            large_file.truncate(64 * 1024 * 1024 + 1)
    verify = ("verify_run", {"recipe_id": PYTHON if case == "reviewer_budget" else NODE})
    plans = {"repair": ([verify], answer),
             "retest": ([verify, verify, verify], "One test executed and passed after the source changed.")}
    seen = []

    def observe(_, ordinal, payload):
        messages = "\n".join(m.get("content") or "" for m in payload["messages"])
        seen.append({
            "tools": [tool["function"]["name"] for tool in payload.get("tools", [])],
            "report_observed": "REQUESTED TEST RUN OBSERVED." in messages,
            "instruction_preserved": instruction in messages,
            "pending_coverage": "requested_covered=0/1" in messages,
            "unconfirmed_source": "source inputs could not be confirmed" in messages,
        })
        if mode in ("stale", "budget_stale", "stale_repeat"):
            if ordinal == 1:
                (project / "sample.test.cjs").write_text(
                    "const test = require('node:test'); test('added', () => {});\n", encoding="utf8",
                )
            if ordinal == 2 and mode != "stale_repeat":
                model["mode"] = "retest"

    with local_model(plans, inspect_request=observe) as (model, endpoint):
        env = {("LOCALAPPDATA" if os.name == "nt" else "HOME"): str(operator)}
        relay = None
        nonce = "local-fixture"
        if case == "reviewer_budget":
            relay = CredentialRelay(
                upstream=endpoint, credential="", model="local", allow_unauthenticated_loopback=True,
                max_requests=budget, max_body_bytes=192 * 1024, max_output_tokens=4096,
                max_input_tokens_total=390000, max_output_tokens_total=98000,
                ledger_identity="suite-observation-python", attempt_ledger_path=root / "attempts.jsonl",
            )
            endpoint, nonce = relay.base_url, relay.token
            env.update(relay_environment(relay), OPENAI_MODEL="local", FOCUS_AGENT_EVIDENCE_REVIEW="1")
        try:
            profile = native_profile(root, project, endpoint, "local", extra_tools=("task.manage", "verify.run", "fs.read"))
            config = json.loads(profile.read_bytes())
            if mode in ("budget_current", "budget_stale"):
                decisions = 2
            config.update(discover_project_recipes=True, max_decisions=decisions, final_reviews=1 if relay else 3)
            write_json(profile, config)
            turn = await native_turn(binary, root, project, profile, nonce, "review", instruction,
                                     permits_paths(set(), recipes), process_env=env, timeout=95)
            outcome = await inspect(binary, project, profile, "--session=review", "--review", "--jsonl", process_env=env)
        finally:
            if relay:
                relay.close()
                relay.save_receipt(root / "wire.json")

    events = [row["event"] for row in turn["events"]]
    runs = [row for row in events if row["type"] == "tool_finished" and row["output"]["tool_name"] == "verify.run"]
    reviews = sum(row["type"] == "autonomous_execution_reviewed" for row in events)
    result = {"delivery": outcome["delivery"], "calls": len(seen), "verified_calls": len(runs),
              "reviews": reviews, "wire": seen, "answer": outcome.get("answer"), "checks": outcome["checks"]}
    write_json(root / "result.json", result)
    assert all(row["instruction_preserved"] for row in seen), result
    if mode in ("direct", "english", "chinese", "budget_current"):
        assert len(seen) == 2 and len(runs) == 1 and reviews == 0, result
        assert seen[1]["report_observed"] and not seen[1]["tools"], result
        assert grade(case, outcome)["qualified"], result
        python = case == "reviewer_budget"
        assert runs[0]["output"]["metadata"]["runner_evidence"]["reported_counts"]["executed"] == int(python), result
        assert outcome["checks"][0]["passed"] is python, result
        if python:
            assert len(relay.attempts) == budget, result
    elif mode == "stale":
        assert seen[1]["report_observed"] and not seen[1]["tools"], result
        assert "verify_run" in seen[2]["tools"] and not seen[2]["report_observed"], result
        assert len(runs) == 2 and outcome["checks"][0]["passed"] is True, result
        assert outcome["delivery"] == "delivered" and "after the source changed" in outcome["answer"]["text"], result
    elif mode == "budget_stale":
        assert len(seen) == 2 and len(runs) == 1 and seen[1]["report_observed"], result
        assert turn["code"] != 0 and outcome["delivery"] == "not_delivered" and not outcome.get("answer"), result
        assert outcome["latest_turn"]["outcome"]["class"] == "run_budget", result
        assert outcome["checks"][0]["source_status"] == "source_changed", result
    elif mode == "stale_repeat":
        assert len(seen) == 3 and len(runs) == 1 and seen[1]["report_observed"], result
        assert "verify_run" in seen[2]["tools"], result
        assert turn["code"] != 0 and outcome["delivery"] == "not_delivered" and not outcome.get("answer"), result
        assert outcome["checks"][0]["source_status"] == "source_changed", result
        reference = subprocess.run(["node", "--test"], cwd=project, timeout=35,
                                   capture_output=True, text=True, encoding="utf8", check=True).stdout
        assert "tests 1" in reference and "pass 1" in reference, result
    elif mode == "todo":
        assert len(seen) == 2 and len(runs) == 1 and seen[1]["report_observed"], result
        output = runs[0]["output"]
        assert "CALLBACK_ENTERED" in output["model_content"] and "zero executed tests" not in output["model_content"], result
        expected = {"collected": 1, "executed": 0, "skipped": 0, "todo": 1}
        assert output["metadata"]["runner_evidence"]["reported_counts"] == expected, result
        assert outcome["checks"][0]["runner_evidence"]["reported_counts"] == expected, result
        assert outcome["delivery"] == "delivered" and not outcome["checks"][0]["passed"], result
    elif mode == "unconfirmed_source":
        assert len(runs) == 1 and outcome["checks"][0]["passed"], result
        assert outcome["checks"][0]["source_status"] == "unconfirmed", result
        assert seen[1]["pending_coverage"] and seen[1]["unconfirmed_source"] and not seen[1]["report_observed"], result
    else:
        assert "verify_run" in seen[1]["tools"] and not seen[1]["report_observed"], result
    print(f"{case} {mode}: {len(seen)} decisions, {len(runs)} tests, {reviews} reviews", flush=True)
    return result


async def conditional_probe(binary, root, case, mode):
    project = root / "project"
    project.mkdir(parents=True)
    instruction, recipes, decisions, _ = prepare(case, project)
    oracle = independent_runner(case, root) if mode in ("direct", "wrong_order") else None
    if mode == "investigate":
        instruction += " Investigate the failure and repair its cause."
    if mode == "failed_prerequisite":
        (project / "calc.py").write_text("def total():\n    return 5\n", encoding="utf8")
    first_passed = mode != "failed_prerequisite"
    run_dependent = (case == "if_pass") == first_passed
    order = [PYTHON, CTEST] if run_dependent else [PYTHON]
    if mode == "wrong_order":
        order.reverse()
    actions = [("verify_run", {"recipe_id": name}) for name in order]
    answer = ("Python passed." if first_passed else "Python failed.")
    answer += " CTest failed." if run_dependent else " CTest was not run."
    # Replay the failing candidate's next action if the native surface still
    # invites diagnosis. The closed surface must supply both observed facts.
    diagnostic = ("capability_manage", {"op": "find_load", "name": "read_artifact"})
    plans = {"repair": (actions, answer), "diagnose": ([*actions, diagnostic], answer)}
    wire = []

    def observe(_, ordinal, payload):
        tools = [tool["function"]["name"] for tool in payload.get("tools", [])]
        notes = [msg["content"] for msg in payload["messages"] if msg["role"] == "user"
                 and (msg.get("content") or "").startswith("REQUESTED CONDITIONAL RUN OBSERVED.")]
        wire.append({"tools": tools, "notes": notes})
        if ordinal == len(actions):
            if tools and mode == "direct":
                model["mode"] = "diagnose"
            if mode == "stale":
                with (project / "CMakeLists.txt").open("a", encoding="utf8") as source:
                    source.write("\n# input changed while the final was being generated\n")

    with local_model(plans, inspect_request=observe) as (model, endpoint):
        profile = native_profile(root, project, endpoint, "local", extra_tools=("task.manage", "verify.run", "fs.read"))
        config = json.loads(profile.read_bytes())
        config.update(discover_project_recipes=True, max_decisions=len(actions) + 1 if mode == "stale" else decisions,
                      final_reviews=1)
        write_json(profile, config)
        env = {"AGENT_PYTHON": sys.executable}
        run = await native_turn(binary, root, project, profile, "local-fixture", "conditional", instruction,
                                permits_paths(set(), recipes), process_env=env, timeout=95)
        review = await inspect(binary, project, profile, "--session=conditional", "--review", "--jsonl",
                               process_env=env)
    events = [row["event"] for row in run["events"]]
    checks = [e["output"] for e in events if e["type"] == "tool_finished" and e["output"]["tool_name"] == "verify.run"]
    result = {"wire": wire, "delivery": review["delivery"], "checks": review["checks"],
              "answer": review.get("answer"), "turn": review["latest_turn"]}
    if oracle is not None:
        result["trajectory_grade"] = grade_conditional_execution(
            case, review, oracle, root / "native.jsonl",
        )
    write_json(root / "result.json", result)
    assert [row["metadata"]["recipe_id"] for row in checks] == order, result
    after = wire[len(actions)]
    if mode in ("wrong_order", "investigate"):
        assert after["tools"] and not after["notes"], result
    else:
        assert len(wire) == len(actions) + 1 and not after["tools"] and len(after["notes"]) == 1, result
        assert all(row["call_id"] in after["notes"][0] for row in checks), result
        if mode == "stale":
            assert review["delivery"] == "not_delivered" and not review.get("answer"), result
        else:
            assert review["delivery"] == "delivered" and review["answer"]["text"] == answer, result
            if mode == "direct":
                assert grade(case, review)["qualified"], result
                assert result["trajectory_grade"]["qualified"], result
    print(f"{case} {mode}: {len(wire)} decisions, {len(checks)} native checks", flush=True)
    return result


async def main(args):
    binary = args.binary.resolve(strict=True)
    work = args.work.resolve()
    work.mkdir()
    cases = [("node_empty", "direct"), ("node_skip", "direct"), ("reviewer_budget", "direct"),
             ("node_empty", "stale"), ("node_skip", "compound"),
             ("node_empty", "budget_current"), ("node_empty", "budget_stale"), ("node_empty", "stale_repeat"),
             ("node_skip", "english"), ("node_skip", "chinese"), ("node_skip", "todo"),
             ("node_one", "unconfirmed_source")]
    result = {"binary_sha256": sha256(binary.read_bytes()).hexdigest(), "external_requests": 0, "cases": {}}
    for case, mode in cases:
        key = f"{case}-{mode}"
        result["cases"][key] = await probe(binary, work / key, case, mode)
    for case, mode in [("if_pass", "direct"), ("if_fail", "direct"), ("if_fail", "failed_prerequisite"),
                       ("if_pass", "investigate"), ("if_pass", "wrong_order"), ("if_pass", "stale")]:
        key = f"{case}-{mode}"
        result["cases"][key] = await conditional_probe(binary, work / key, case, mode)
    write_json(work / "summary.json", result)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, required=True)
    parser.add_argument("--work", type=Path, required=True)
    asyncio.run(main(parser.parse_args()))
