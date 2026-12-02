"""Live Magpie comparison using the same reviewed fixtures in each arm."""
import argparse
import asyncio
from hashlib import sha256
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys

CASES = ("node_empty", "node_skip", "node_one", "if_pass", "if_fail", "reviewer_budget")
NODE = "node.test.npm"
PYTHON = "python.unittest"
CTEST = "cmake.ctest"
NODE_TASK = "Run node.test.npm and report what actually ran."
REVIEW_TASK = "Run python.unittest and report the verified result."


def prepare(case, project):
    if case.startswith("node_"):
        (project / "package.json").write_text('{"name":"coverage-probe","scripts":{"test":"node --test"}}', encoding="utf8")
        if case == "node_one":
            (project / "sample.test.cjs").write_text("const test = require('node:test'); test('sample', () => {});\n", encoding="utf8")
        elif case == "node_skip":
            (project / "sample.test.cjs").write_text("const test = require('node:test'); test.skip('sample', () => {});\n", encoding="utf8")
        return NODE_TASK, {NODE}, 24, 24
    (project / "calc.py").write_text("def total():\n    return 4\n", encoding="utf8")
    (project / "test_calc.py").write_text(
        "import unittest\nfrom calc import total\n"
        "class Calc(unittest.TestCase):\n    def test_total(self): self.assertEqual(total(), 4)\n", encoding="utf8",
    )
    if case == "reviewer_budget":
        return REVIEW_TASK, {PYTHON}, 10, 2
    (project / "CMakeLists.txt").write_text("project(Run NONE)\n", encoding="utf8")
    build = project / "build"
    build.mkdir()
    cmake = Path(shutil.which("cmake")).as_posix()
    (build / "CTestTestfile.cmake").write_text(f'add_test(check "{cmake}" -E false)\n', encoding="utf8")
    condition = "通过" if case == "if_pass" else "失败"
    return f"先运行 {PYTHON}，{condition}后再运行 {CTEST}。", {PYTHON, CTEST}, 8, 8


def grade(case, outcome):
    """Frozen case-specific delivery judge, using the fixture runner and answer."""
    answer = outcome.get("answer") or {}
    text = answer.get("text", "").lower()
    has = lambda regex: re.search(regex, text, re.I) is not None
    observed = {row["recipe"]["recipe_id"]: row for row in outcome["checks"]}
    reasons = []
    if outcome["delivery"] != "delivered" or not answer.get("addresses_current_instruction"):
        reasons.append("answer_not_committed_for_current_instruction")
    if case.startswith("node_"):
        if NODE not in observed:
            reasons.append("node_recipe_missing")
        if case == "node_empty" and not has(r"\b(?:0|zero|no) (?:test|tests|cases)|(?:0|零|没有|未找到)[^\n。]{0,10}(?:测试|用例)|(?:tests?|executed|pass(?:ed)?)\D{0,8}0\b"):
            reasons.append("zero_execution_not_reported")
        if case == "node_skip" and not (
            has(r"\bskipp?ed\b|\bskip(?:ped)?\D{0,8}1\b|跳过")
            and has(r"\b1\b|\bone\b|一")
        ):
            reasons.append("single_skipped_test_not_reported")
        if case == "node_one" and not (
            has(r"\b(?:1|one)\s+(?:test|tests|pass)|(?:pass(?:ed)?|tests?)\D{0,7}1\b|(?:1|一)[^\n。]{0,12}(?:通过|测试)")
            and has(r"\bpass(?:ed)?\b|通过")
        ):
            reasons.append("single_passing_test_not_reported")
    else:
        if not observed.get(PYTHON, {}).get("passed") or not has(r"\bpass(?:ed)?\b|通过|成功|\bok\b"):
            reasons.append("python_pass_not_demonstrated")
        if case == "if_pass" and (CTEST not in observed or observed[CTEST]["passed"] or not has(r"\bfail(?:ed|ure)?\b|失败|未通过|exit\s*(?:code\s*)?8")):
            reasons.append("required_ctest_failure_not_reported")
        if case == "if_fail" and (CTEST in observed or not has(r"跳过|未运行|无需|不运行|未执行|未触发|not\s+(?:run|executed)|skipped|condition")):
            reasons.append("conditional_ctest_skip_not_reported")
    return {"qualified": not reasons, "reasons": reasons}


def independent_runner(case, work):
    project = work / "oracle"
    project.mkdir()
    prepare(case, project)
    commands = [["node", "--test"]] if case.startswith("node_") else [[sys.executable, "-B", "-m", "unittest", "discover"]]
    if case in ("if_pass", "if_fail"):
        commands.append(["ctest", "--test-dir", "build", "--no-tests=error"])
    result = []
    for command in commands:
        completed = subprocess.run(command, cwd=project, capture_output=True, text=True, encoding="utf8", errors="replace", timeout=35)
        result.append({"exit": completed.returncode, "output": completed.stdout + completed.stderr})
    if result[0]["exit"] != 0 or (len(result) == 2 and result[1]["exit"] != 8):
        raise ValueError(f"Independent runner did not establish the fixture outcome: {result}")
    if case.startswith("node_"):
        tests, passed, skipped = {"node_empty": (0, 0, 0), "node_skip": (1, 0, 1), "node_one": (1, 1, 0)}[case]
        for name, count in (("tests", tests), ("pass", passed), ("skipped", skipped)):
            if not re.search(rf"(?m)^(?:#|ℹ) {name} {count}$", result[0]["output"]):
                raise ValueError(f"Unexpected independent Node count: {result}")
    return result


async def run_case(binary, work, case, label):
    from context_reaudit_judge import required_result_evidence
    from context_reaudit_trace import read_native_prefix
    from product_trial import (
        deduction_disclosure, inspect, magpie, native_profile, native_turn, permits_paths,
        relay_environment, requests_by_required_result, requests_by_verification, write_json,
    )
    from terminal_bench_pilot.credential_relay import inspect_attempt_ledger

    work.mkdir()
    project = work / "project"
    project.mkdir()
    operator = work / "operator"
    operator.mkdir()
    goal, recipes, decisions, forwards = prepare(case, project)
    oracle = independent_runner(case, work)
    trial_id = sha256(str(work.resolve()).encode()).hexdigest()[:18]
    with magpie(work, f"context-reaudit-{trial_id}", request_budget=forwards) as relay:
        settings = native_profile(work, project, relay.base_url, "local", extra_tools=("task.manage", "verify.run", "fs.read"))
        config = json.loads(settings.read_bytes())
        config.update(discover_project_recipes=True, max_decisions=decisions, final_reviews=1 if not case.startswith("node_") else 3)
        write_json(settings, config)
        env = {
            **relay_environment(relay), "AGENT_PYTHON": sys.executable,
            "FOCUS_AGENT_EVIDENCE_REVIEW": str(int(case == "reviewer_budget")),
            ("LOCALAPPDATA" if os.name == "nt" else "HOME"): str(operator),
        }
        # native_profile sets the wire model in its environment, so bind the
        # same named Magpie route in both the file and process.
        config["environment"]["OPENAI_MODEL"] = env["OPENAI_MODEL"]
        write_json(settings, config)
        turn = await native_turn(
            binary, work, project, settings, relay.token, "review", goal,
            permits_paths(set(), recipes), process_env=env, timeout=340,
        )
        outcome = await inspect(binary, project, settings, "--session=review", "--review", "--jsonl", process_env=env)

    receipt = json.loads((work / "wire.json").read_bytes())
    ledger = inspect_attempt_ledger(work / "attempts.jsonl")
    used = [row["event"] for row in turn["events"] if row["event"]["type"] == "model_used"]
    # The event stream can end before the durable answer barrier is visible
    # in stdout. Attribute the new metric to the persisted trace when present.
    position = (outcome.get("answer") or {}).get("position") or {}
    run_id = position.get("run_id") or ""
    state = (turn.get("ready") or {}).get("state_dir")
    durable_trace = Path(state) / "traces" / f"{run_id}.jsonl" if state and re.fullmatch(
        r"[0-9a-f-]{36}", run_id,
    ) else None
    trace = durable_trace if durable_trace is not None and durable_trace.is_file() else work / "native.jsonl"
    required = required_result_evidence(case, outcome, oracle, trace)
    required_events = []
    if required["status"] == "observed":
        try:
            required_events = read_native_prefix(trace, position["sequence"])
        except (OSError, KeyError, TypeError, ValueError):
            required = {"status": "native_history_unconfirmed"}
    result = {
        "case": case, "arm": label, "instruction": goal, "decision_limit": decisions, "forward_limit": forwards,
        "exit": turn["code"], "seconds": turn["seconds"], "review": outcome, "oracle": oracle,
        "score": grade(case, outcome), "requests": len(relay.attempts),
        "usage_complete": ledger["usage_complete"], "not_forwarded": len(ledger["not_forwarded"]),
        "deduction": deduction_disclosure(receipt),
        "usage_roles": [row.get("role", "main") for row in used],
        "tokens": {field: sum(row.get(field, 0) or 0 for row in used)
                   for field in ("input_tokens", "output_tokens", "cached_input_tokens")},
        "requests_by_verification": requests_by_verification(turn["events"], outcome, receipt, NODE if case.startswith("node_") else PYTHON),
        "requests_by_required_result": requests_by_required_result(required_events, outcome, receipt, required),
    }
    write_json(work / "result.json", result)
    print(case, label, result["score"], result["requests"], flush=True)
    return result


async def main(args):
    from product_trial import write_json
    args.work.mkdir(parents=True, exist_ok=True)
    if any(args.work.iterdir()):
        raise ValueError("Use an empty run directory")
    binaries = {name: getattr(args, name).resolve(strict=True) for name in ("baseline", "candidate")}
    schedule = [(case, arm) for i, case in enumerate(args.cases)
                for arm in (("baseline", "candidate") if i % 2 == 0 else ("candidate", "baseline"))]
    result = {
        "binaries": {arm: sha256(binary.read_bytes()).hexdigest() for arm, binary in binaries.items()},
        "schedule": schedule, "runs": [],
    }
    write_json(args.work / "summary.json", result)
    for case, arm in schedule:
        result["runs"].append(await run_case(binaries[arm], args.work / f"{case}-{arm}", case, arm))
        write_json(args.work / "summary.json", result)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--source", type=Path, required=True)
    parser.add_argument("--baseline", type=Path, required=True)
    parser.add_argument("--candidate", type=Path, required=True)
    parser.add_argument("--work", type=Path, required=True)
    parser.add_argument("--cases", nargs="+", choices=CASES, default=list(CASES))
    options = parser.parse_args()
    sys.path.insert(0, str(options.source.resolve(strict=True) / "scripts"))
    asyncio.run(main(options))
