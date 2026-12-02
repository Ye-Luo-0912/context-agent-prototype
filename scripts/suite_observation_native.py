"""Native regression for reporting a completed test run without extra tool calls."""
import argparse
import asyncio
from hashlib import sha256
import json
import os
from pathlib import Path

from context_reaudit_trial import NODE, PYTHON, grade, independent_runner, prepare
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
        "reviewer_budget": "Python unittest passed. One test was collected and one executed, exit code 0.",
    }[case]
    if mode == "compound":
        instruction += " Also investigate the test discovery configuration."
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
        })
        if mode == "stale":
            if ordinal == 1:
                (project / "sample.test.cjs").write_text(
                    "const test = require('node:test'); test('added', () => {});\n", encoding="utf8",
                )
            if ordinal == 2:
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
    if mode == "direct":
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
    else:
        assert "verify_run" in seen[1]["tools"] and not seen[1]["report_observed"], result
    print(f"{case} {mode}: {len(seen)} decisions, {len(runs)} tests, {reviews} reviews", flush=True)
    return result


async def main(args):
    binary = args.binary.resolve(strict=True)
    work = args.work.resolve()
    work.mkdir()
    cases = [("node_empty", "direct"), ("node_skip", "direct"), ("reviewer_budget", "direct"),
             ("node_empty", "stale"), ("node_skip", "compound")]
    result = {"binary_sha256": sha256(binary.read_bytes()).hexdigest(), "external_requests": 0, "cases": {}}
    for case, mode in cases:
        key = f"{case}-{mode}"
        result["cases"][key] = await probe(binary, work / key, case, mode)
    write_json(work / "summary.json", result)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, required=True)
    parser.add_argument("--work", type=Path, required=True)
    asyncio.run(main(parser.parse_args()))
