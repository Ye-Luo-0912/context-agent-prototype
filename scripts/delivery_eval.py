"""Freeze and run a paired, two-stage ordinary Agent delivery evaluation."""

import argparse
import asyncio
from contextlib import contextmanager
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys

import delivery_eval_cases as fixtures
import delivery_eval_metrics as metrics
from product_trial import (
    MAGPIE, OUTPUT_TOKENS, REQUESTS, digest, inspect, magpie, native_turn,
    ordinary_project, permits_paths, relay_environment, write_json,
)
from smoke_project_session import local_model
from terminal_bench_pilot.credential_relay import CredentialRelay


BASELINE = "81ed256c3f9195ddc1b279298abf16d3964f8c64"
CANDIDATE = "f481dd65359bd13f6147a5af00ecd5f636003f3e"
BINARIES = {
    "win32": (
        "56690b203f5fcd6856e40eecc8d18026f5d4de1cfcb85f48508e56872fb98211",
        "79714efdd125e0fbb370f89fee50b2c137b9e992ccc44fe10f7bafc539eab4e0",
    ),
    "linux": (
        "a488598ce82d80561aa16fa76ae15e970030c0f4301359d6251321856e5ebd5c",
        "0d6d7f2ce7874eee38dc5920cde60f794548e4dec8adc91811cf57b510ae2576",
    ),
}
INPUT_BUDGET = 390_000
OUTPUT_BUDGET = 98_000
TIMEOUT = 1_200


def inputs():
    home = Path(__file__).resolve().parent
    files = (
        Path(__file__), Path(fixtures.__file__), Path(metrics.__file__),
        home / "product_trial.py", home / "product_strategy_trials.py",
        home / "smoke_project_session.py", home / "terminal_bench_pilot" / "credential_relay.py",
    )
    return {path.name: digest(path) for path in files}


def source_files(project):
    """Compare project inputs independently of machine-local CMake output and CLI state."""
    generated = {"build", ".focus-agent", ".git", "__pycache__"}
    files = {}
    for directory, subdirectories, names in os.walk(project, followlinks=False):
        subdirectories[:] = sorted(set(subdirectories) - generated)
        for name in sorted(names):
            path = Path(directory) / name
            relative = path.relative_to(project).as_posix()
            if path.is_symlink():
                files[relative] = "symlink"
            elif path.is_file():
                files[relative] = digest(path)
    return files


def schedule():
    return [
        {"case": case.name, "arm": label}
        for index, case in enumerate(fixtures.CASES)
        for label in (("baseline", "candidate") if index % 2 == 0 else ("candidate", "baseline"))
    ]


def snapshot_inputs(executable_paths):
    hashes = [digest(executable_paths[label]) for label in ("baseline", "candidate")]
    if tuple(hashes) != BINARIES.get(sys.platform):
        raise ValueError("executables do not match the two pinned native builds on this platform")
    return {label: {"commit": commit, "sha256": sha}
            for label, commit, sha in zip(("baseline", "candidate"), (BASELINE, CANDIDATE), hashes, strict=True)}


def project_design(directory, case):
    scratch = directory / case.name
    scratch.mkdir()
    project = scratch / "project"
    project.mkdir()
    case.seed(project)
    return {"name": case.name, "recipe": case.recipe, "instructions": list(case.instructions),
            "expected_test_counts": list(case.expected_test_counts),
            "writable": sorted(case.writable), "initial_sources": source_files(project)}


def toolchain():
    return {"platform": sys.platform, "python": sys.version.split()[0],
            **{tool: subprocess.check_output([tool, "--version"], text=True, timeout=15).splitlines()[0]
               for tool in ("cmake", "ctest", "ninja")}}


def freeze(directory, binary):
    executables = snapshot_inputs(binary)
    directory.mkdir()
    design = {"schema": "agent.delivery.pair.v1", "mode_for_paid_run": "magpie",
              "binaries": executables, "inputs": inputs(), "toolchain": toolchain(),
              "supplier_model": MAGPIE, "max_requests_per_task": REQUESTS,
              "max_requests_total": REQUESTS * len(schedule()), "provider_output_limit": OUTPUT_TOKENS,
              "task_timeout_seconds": TIMEOUT, "input_budget_per_task": INPUT_BUDGET,
              "output_budget_per_task": OUTPUT_BUDGET, "schedule": schedule(),
              "cases": [project_design(directory, case) for case in fixtures.CASES]}
    path = directory / "design.json"
    write_json(path, design)
    print(f"{path} sha256={digest(path)}", flush=True)


@contextmanager
def mock_relay(directory, identity, plans):
    def usage(round_index, _packet):
        return {"prompt_tokens": 150 + round_index, "completion_tokens": 25 + round_index}

    with local_model(plans, usage_for_request=usage) as (model, endpoint):
        relay = CredentialRelay(
            upstream=endpoint, credential="", model="local-model", allow_unauthenticated_loopback=True,
            max_requests=REQUESTS, max_body_bytes=192 * 1024, max_output_tokens=OUTPUT_TOKENS,
            max_input_tokens_total=INPUT_BUDGET, max_output_tokens_total=OUTPUT_BUDGET,
            max_consecutive_unknown_attempts=1, ledger_identity=identity,
            attempt_ledger_path=directory / "attempts.jsonl",
        )
        try:
            yield relay, model
        finally:
            relay.close()
            relay.save_receipt(directory / "wire.json")


@contextmanager
def select_relay(mode, directory, identity, plans):
    if mode == "magpie":
        with magpie(directory, identity, input_budget=INPUT_BUDGET, output_budget=OUTPUT_BUDGET) as relay:
            yield relay, None, relay_environment(relay)
    else:
        with mock_relay(directory, identity, plans) as (relay, model):
            yield relay, model, {**relay_environment(relay), "OPENAI_MODEL": "local-model"}


async def run_stage(binary, case, stage, directory, project, relay, env, task_id):
    before = source_files(project)
    summary = {"stage": stage + 1, "task_id": task_id, "cold_restored": False, "exit_code": None}
    try:
        turn = await native_turn(
            binary, directory, project, None, relay.token, "delivery",
            case.instructions[stage], permits_paths(case.writable, {case.recipe}),
            expected_task=task_id, process_env=env, timeout=TIMEOUT + 15,
        )
        summary.update(task_id=turn["task_id"], exit_code=turn["code"],
                       cold_restored=bool((turn["ready"] or {}).get("resumed_from_checkpoint")),
                       approval_requests=len(turn["approvals"]), seconds=turn["seconds"])
    except (AssertionError, asyncio.TimeoutError, RuntimeError, OSError, ValueError) as failure:
        summary["native_error"] = type(failure).__name__
    after = source_files(project)
    changed = {name for name in before.keys() | after.keys() if before.get(name) != after.get(name)}
    unexpected = sorted(changed - case.writable)
    try:
        review = await inspect(binary, project, None, "--session=delivery", "--review", "--jsonl", process_env=env)
        write_json(directory / "review.json", review)
    except (OSError, RuntimeError, ValueError) as failure:
        summary["review_error"] = type(failure).__name__
    try:
        judgement = case.judge(project, stage) if not unexpected else {"passed": False}
    except (OSError, RuntimeError, ValueError, subprocess.SubprocessError) as failure:
        judgement = {"passed": False, "judge_error": type(failure).__name__}
    judgement["unexpected_source_changes"] = unexpected
    write_json(directory / "judge.json", judgement)
    budget = relay.cumulative_budget_snapshot(settle_timeout=0.16)
    count = budget.get("requests_used") if budget else None
    summary["request_cutoff"] = count
    summary["unknown_requests"] = budget.get("unknown_requests") if budget else None
    write_json(directory / "stage.json", summary)
    print(f"  stage {stage + 1}: exit={summary['exit_code']} judge={judgement['passed']} requests={count}", flush=True)
    return summary


async def run_arm(binary, case, frozen_case, directory, identity, mode):
    directory.mkdir()
    project = directory / "project"
    project.mkdir()
    case.seed(project)
    if source_files(project) != frozen_case["initial_sources"]:
        raise ValueError(f"{case.name}: project sources differ from the frozen seed")
    env, recipes = await ordinary_project(binary, directory, project, timeout_secs=TIMEOUT,
                                          discovery_env={"AGENT_PYTHON": sys.executable})
    if case.recipe not in recipes:
        raise ValueError(f"{case.name}: ordinary profile did not discover {case.recipe}")
    phases = [directory / f"stage-{n}" for n in (1, 2)]
    results = []
    plans = {}
    with select_relay(mode, directory, identity, plans) as (relay, local, provider):
        task_id = None
        for stage, phase in enumerate(phases):
            if stage and (not task_id or results[-1]["request_cutoff"] is None
                          or results[-1]["unknown_requests"] != 0 or results[-1].get("native_error")
                          or results[-1]["request_cutoff"] >= REQUESTS):
                break
            phase.mkdir()
            case.prepare_stage(project, stage)
            if local is not None:
                plans[phase.name] = case.scripted(project, stage)
                local.update(mode=phase.name, round=0)
            result = await run_stage(binary, case, stage, phase, project, relay, {**env, **provider}, task_id)
            results.append(result)
            task_id = result["task_id"]
    cutoffs = [row["request_cutoff"] for row in results] + [None] * (len(phases) - len(results))
    measured = metrics.audit_arm(directory, case.recipe, phases,
                                 request_budget=REQUESTS, phase_ends=cutoffs,
                                 expected_test_counts=case.expected_test_counts)
    write_json(directory / "metering.json", measured)
    return {"stages": results, "metering": measured}


def preflight_ok(rows):
    for row in rows:
        measured = row["metering"]
        if (len(row["stages"]) != 2 or not row["stages"][1]["cold_restored"]
                or any(stage["exit_code"] != 0 or stage["unknown_requests"] != 0 for stage in row["stages"])
                or measured["usage_status"] != "audited" or measured["phase_partition"] != "observed"
                or not all(stage["behavior_and_delivery"] and stage["answer_matched"] for stage in measured["stages"])):
            return False
        if row["case"] == "parking":
            if row["arm"] == "candidate":
                if not all(stage["qualified"] and stage["requests_by_verification"]["status"] == "observed"
                           for stage in measured["stages"]):
                    return False
            elif any(stage["verification_coverage"]["status"] != "coverage_mismatch"
                     for stage in measured["stages"]):
                return False
    return True


async def execute(design_path, directory, binary, mode, expected_manifest, offline_summary):
    actual_manifest = digest(design_path)
    if actual_manifest != expected_manifest:
        raise ValueError("supplied design digest does not match the frozen manifest")
    design = json.loads(design_path.read_text(encoding="utf-8"))
    if design["binaries"] != snapshot_inputs(binary) or design["inputs"] != inputs() or design["toolchain"] != toolchain():
        raise ValueError("binaries, evaluation scripts or toolchain differ from the frozen evidence")
    if (design["schedule"] != schedule() or design["max_requests_per_task"] != REQUESTS
            or design["max_requests_total"] != REQUESTS * len(schedule())
            or design["supplier_model"] != MAGPIE or design["provider_output_limit"] != OUTPUT_TOKENS
            or design["input_budget_per_task"] != INPUT_BUDGET or design["output_budget_per_task"] != OUTPUT_BUDGET
            or design["task_timeout_seconds"] != TIMEOUT):
        raise ValueError("evaluation scope or budget differs from the frozen manifest")
    if mode == "magpie":
        prior = json.loads(offline_summary.read_text(encoding="utf-8"))
        if prior.get("design_sha256") != actual_manifest or prior.get("mode") != "loopback" or not prior.get("preflight_passed"):
            raise ValueError("a passing local execution of this design is required")
    directory.mkdir()
    shutil.copyfile(design_path, directory / "design.json")
    write_json(directory / "admission.json", {"mode": mode, "design_sha256": actual_manifest,
                                             "upper_bound_requests": design["max_requests_total"]})
    rows = []
    cases = {case.name: case for case in fixtures.CASES}
    frozen = {case["name"]: case for case in design["cases"]}
    for index, entry in enumerate(schedule()):
        name, label = entry["case"], entry["arm"]
        case = cases[name]
        print(f"{mode}: {name} / {label}", flush=True)
        arm = await run_arm(binary[label], case, frozen[name], directory / f"{name}-{label}",
                            f"delivery-{directory.name}-{index}", mode)
        rows.append({**entry, **arm})
        write_json(directory / "progress.json", {"arms": rows})
    comparisons = metrics.summarize_pairs(rows)
    preflight = mode == "loopback" and preflight_ok(rows)
    write_json(directory / "summary.json", {"mode": mode, "design_sha256": actual_manifest,
                                            "preflight_passed": preflight,
                                            "comparison": comparisons, "arms": rows})
    return 0 if mode == "magpie" or preflight else 1


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    sub = parser.add_subparsers(dest="action", required=True)
    freezing, running = sub.add_parser("freeze"), sub.add_parser("run")
    for command in (freezing, running):
        command.add_argument("--baseline", type=Path, required=True)
        command.add_argument("--candidate", type=Path, required=True)
        command.add_argument("--output", type=Path, required=True)
    running.add_argument("--design", type=Path, required=True)
    running.add_argument("--design-sha256", required=True)
    running.add_argument("--mode", choices=("loopback", "magpie"), default="loopback")
    running.add_argument("--offline-summary", type=Path)
    args = parser.parse_args()
    binary = {"baseline": args.baseline.resolve(strict=True), "candidate": args.candidate.resolve(strict=True)}
    if args.action == "freeze":
        freeze(args.output.resolve(), binary)
        return 0
    if args.mode == "magpie" and args.offline_summary is None:
        parser.error("magpie mode requires --offline-summary for the same frozen design")
    return asyncio.run(execute(args.design, args.output.resolve(), binary, args.mode,
                               args.design_sha256, args.offline_summary))


if __name__ == "__main__":
    raise SystemExit(main())
