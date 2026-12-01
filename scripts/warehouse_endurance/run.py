"""Freeze and execute one independent, single-Task warehouse migration exercise."""
import argparse
import asyncio
import json
import os
from pathlib import Path
import re
import subprocess
import sys
from time import monotonic
from uuid import uuid4

from seed import EDITABLE, SOURCE, digest, seed, snapshot

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from product_strategy_trials import audited_usage
from product_trial import (
    clean_env, inspect, magpie, native_profile, native_turn, permits_paths, relay_environment, write_json,
)

SESSION = "warehouse-ledger"
DECISIONS = 72
INPUT_BUDGET = 1_200_000
OUTPUT_BUDGET = 210_000
SECONDS = 1_800
JUDGE = Path(__file__).with_name("judge.py").resolve()


def grade(root, log):
    run = subprocess.run([sys.executable, "-B", str(JUDGE), str(root)],
                         cwd=root, env=clean_env(), capture_output=True, text=True, timeout=180)
    report = run.stdout + run.stderr
    log.write_text(report, encoding="utf8")
    cases = {match.group(1): match.group(2)
             for match in re.finditer(r"^(test_\w+) \([^\n]+\) \.\.\. (ok|FAIL|ERROR)$", report, re.MULTILINE)}
    return {"hidden_checks": cases, "passed": sum(outcome == "ok" for outcome in cases.values()),
            "test_exit": run.returncode, "total": 10}


def bindings(binary, revision):
    inputs = {name: digest(Path(__file__).with_name(name))
              for name in ("seed.py", "judge.py", "run.py", "TASK.md")}
    production = Path(__file__).resolve().parents[2]
    actual_revision = subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=production, text=True).strip()
    if actual_revision != revision:
        raise ValueError(f"requested version {revision} differs from source HEAD {actual_revision}")
    changed = subprocess.check_output(
        ["git", "diff", "--name-only", "HEAD", "--", "crates", "Cargo.toml", "Cargo.lock"],
        cwd=production, text=True,
    )
    if changed:
        raise ValueError(f"production inputs differ from the pinned revision: {changed}")
    return {"binary_sha256": digest(binary), "source_revision": revision, "inputs": inputs,
            "budget": {"decisions": DECISIONS, "input_tokens": INPUT_BUDGET, "output_tokens": OUTPUT_BUDGET,
                       "seconds": SECONDS},
            "parent_context": "dynamic", "research": "single",
            "cut": "effect-applied-before-ack", "editable": sorted(EDITABLE)}


def prepare(args, binary, output):
    output.mkdir(parents=True, exist_ok=False)
    project = output / "project"
    seed(project)
    starting = snapshot(project)
    original = grade(project, output / "baseline.log")
    if original["passed"] != 0 or len(original["hidden_checks"]) != original["total"]:
        raise ValueError(f"legacy baseline did not exercise all requirements: {original}")
    reference = grade(args.reference.resolve(strict=True), output / "reference.log")
    if reference["test_exit"] != 0 or reference["passed"] != reference["total"]:
        raise ValueError(f"independent reference failed the hidden judge: {reference}")
    design = {**bindings(binary, args.revision), "starting_files": starting,
              "reference_files": snapshot(args.reference.resolve()), "baseline": original,
              "reference": reference, "run_identity": "warehouse-" + uuid4().hex}
    path = output / "design.json"
    write_json(path, design)
    print(f"legacy {original['passed']}/{original['total']} reference {reference['passed']}/{reference['total']}")
    print(f"design_sha256={digest(path)}", flush=True)


async def execute(args, binary, output):
    design = json.loads((output / "design.json").read_bytes())
    if digest(output / "design.json") != args.design_sha256:
        raise ValueError("design digest differs from the locally exercised design")
    if any(design[k] != v for k, v in bindings(binary, args.revision).items()):
        raise ValueError("the binary, source revision or exercise files changed")
    project = output / "project"
    starting = snapshot(project)
    if starting != design["starting_files"]:
        raise ValueError("starting files differ from the local preflight")
    admission = output / "admission.json"
    with admission.open("x", encoding="utf8") as evidence:
        json.dump({"identity": design["run_identity"], "design_sha256": args.design_sha256}, evidence)
    begin = monotonic()
    operator = output / "operator"
    operator.mkdir()
    overrides = {"LOCALAPPDATA" if os.name == "nt" else "HOME": str(operator)}
    segments = []
    cut_detected = False
    with magpie(output, design["run_identity"], request_budget=DECISIONS, input_budget=INPUT_BUDGET,
                output_budget=OUTPUT_BUDGET) as relay:
        profile = native_profile(output, project, relay.base_url, "auto/deepseek-v4.1-flash",
                                 extra_tools=("fs.read", "task.manage"))
        cfg = json.loads(profile.read_bytes())
        cfg.update(max_decisions=DECISIONS, timeout_secs=SECONDS, final_reviews=4, shell_enabled=False,
                   discover_project_recipes=True)
        write_json(profile, cfg)
        env = {**overrides, **relay_environment(relay)}
        resolved = await inspect(binary, project, profile, "--check-settings", process_env=env)
        recipes = {row["recipe_id"] for row in resolved.get("verification_recipes", [])
                   if row["recipe_id"] == "python.unittest"}
        permits = permits_paths(EDITABLE, recipes)
        initial = output / "initial"
        initial.mkdir()
        goal = SOURCE["TASK.md"]
        print(f"Starting one {SESSION} Task with product-discovered verifiers {sorted(recipes)}", flush=True)
        first = await native_turn(binary, initial, project, profile, relay.token, SESSION, goal, permits,
                                  process_env={**env, "FOCUS_AGENT_FAILPOINTS": design["cut"]},
                                  timeout=SECONDS + 40)
        task = first["task_id"]
        segments.append({"name": "initial", "code": first["code"], "seconds": first["seconds"],
                         "task_id": task, "approvals": len(first["approvals"])})
        if first["code"] == 9 and task:
            cut_detected = True
            evidence_before_resume = await inspect(
                binary, project, profile, f"--session={SESSION}", "--review", "--jsonl", process_env=env)
            write_json(output / "review-after-cut.json", evidence_before_resume)
            if evidence_before_resume["task_id"] != task:
                raise ValueError("interrupted session no longer selects the original Task")
            resumed = output / "resumed"
            resumed.mkdir()
            print("First authorized write crossed Core's applied boundary. Reopening the original Task.", flush=True)
            second = await native_turn(binary, resumed, project, profile, relay.token, SESSION, goal, permits,
                                       expected_task=task, continued=True, process_env=env, timeout=SECONDS + 40)
            segments.append({"name": "resumed", "code": second["code"], "seconds": second["seconds"],
                             "task_id": second["task_id"],
                             "same_checkpoint_task": bool((second["ready"] or {}).get("resumed_from_checkpoint")),
                             "approvals": len(second["approvals"])})
        review = await inspect(binary, project, profile, f"--session={SESSION}", "--review", "--jsonl", process_env=env)
        write_json(output / "review-final.json", review)
    tested = snapshot(project)
    protected = {name for name in tested.keys() | starting.keys()
                 if name not in EDITABLE and tested.get(name) != starting.get(name)}
    result = grade(project, output / "hidden-judge.log")
    accounting = audited_usage(output, request_budget=DECISIONS)
    complete = not protected and result["test_exit"] == 0 and review["delivery"] == "delivered" and task == review["task_id"]
    summary = {"task_id": task, "complete": complete,
               "same_task_recovered": cut_detected and segments[-1]["same_checkpoint_task"],
               "segments": segments, "elapsed_seconds": round(monotonic()-begin, 3), "grade": result,
               "unexpected_source_changes": sorted(protected), "changed_files": sorted(
                   name for name in tested.keys() | starting.keys() if tested.get(name) != starting.get(name)),
               "usage": accounting, "final_delivery": review["delivery"],
               "final_stop": review["autonomous_stop"], "candidate": design["source_revision"]}
    write_json(output / "summary.json", summary)
    print(json.dumps(summary, ensure_ascii=False), flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, required=True)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--revision", required=True)
    operation = parser.add_subparsers(dest="operation", required=True)
    operation.add_parser("prepare").add_argument("--reference", type=Path, required=True)
    operation.add_parser("execute").add_argument("--design-sha256", required=True)
    args = parser.parse_args()
    binary, output = args.binary.resolve(strict=True), args.output.resolve()
    if args.operation == "prepare":
        prepare(args, binary, output)
    else:
        asyncio.run(execute(args, binary, output))


if __name__ == "__main__":
    main()
