"""Freeze and run paired read-only triads on independent evidence fixtures."""

import argparse
import asyncio
from decimal import Decimal
from hashlib import sha256
import json
import os
from pathlib import Path
import re
import subprocess
import sys
from tempfile import TemporaryDirectory

import subagent_research_trial as triad
from subagent_research_holdouts import HOLDOUTS


SCHEMA = "agent.read-only-research.holdout.v1"
MAX_REPETITIONS = 6


def schedule(repetitions):
    rows = []
    indexed = tuple(enumerate(HOLDOUTS))
    for repetition in range(1, repetitions + 1):
        for slot, case in (indexed if repetition % 2 else indexed[::-1]):
            first = (slot + repetition - 1) % len(triad.ARMS)
            for arm in triad.ARMS[first:] + triad.ARMS[:first]:
                rows.append({"case": case.name, "arm": arm, "repetition": repetition})
    return rows


def case_spec(case):
    with TemporaryDirectory() as directory:
        project = Path(directory)
        case.seed(project)
        sources = triad.project_snapshot(project)
        source_bytes = sum((project / name).stat().st_size for name in sources)
    return {
        "name": case.name, "family": case.family, "length": case.length,
        "instruction": case.instruction, "scope": case.scope, "sources": sources,
        "source_bytes": source_bytes, "expected_scenarios": len(case.expected),
        "oracle_sha256": sha256(triad.canonical(case.expected).encode()).hexdigest(),
    }


def design_for(binary, revision, repetitions):
    if not 1 <= repetitions <= MAX_REPETITIONS:
        raise ValueError("unsupported repetition count")
    if not re.fullmatch(r"[0-9a-f]{40}", revision):
        raise ValueError("the binary build needs its full source revision")
    snapshot = triad.production_snapshot()
    match = subprocess.run(
        ["git", "diff", "--quiet", revision, snapshot["git_head"], "--", *triad.TRACKED_BUILD_INPUTS],
        cwd=triad.ROOT, check=False,
    )
    if snapshot["build_inputs_dirty"] or match.returncode:
        raise ValueError("evaluator worktree and named build revision have different production source")
    inputs = triad.evaluation_inputs()
    for file in (Path(__file__).resolve(), Path(__file__).with_name("subagent_research_holdouts.py").resolve()):
        inputs[file.relative_to(triad.ROOT).as_posix()] = triad.digest(file)
    ordered = schedule(repetitions)
    return {
        "schema": SCHEMA, "platform": sys.platform,
        "python": sys.version.split()[0], "supplier_model": triad.MAGPIE,
        "binary": {"built_from": revision, "sha256": triad.digest(binary), **snapshot},
        "inputs": inputs, "repetitions": repetitions, "schedule": ordered,
        "max_requests_per_arm": triad.REQUESTS,
        "max_requests_total": triad.REQUESTS * len(ordered),
        "input_reservation_per_arm": triad.INPUT_BUDGET,
        "output_tokens_per_arm": triad.OUTPUT_BUDGET,
        "provider_output_limit": triad.OUTPUT_TOKENS, "task_timeout_seconds": triad.TIMEOUT,
        "final_reviews": triad.FINAL_REVIEWS, "parent_context": "dynamic",
        "child_paths": "same fixture scope in both child arms",
        "scenario_review": True,
        "cases": [case_spec(case) for case in HOLDOUTS],
    }


def freeze(binary, revision, output, repetitions):
    design = design_for(binary, revision, repetitions)
    output.mkdir(parents=True)
    path = output / "design.json"
    triad.atomic_json(path, design)
    print(f"{path} sha256={triad.digest(path)} maximum={design['max_requests_total']}", flush=True)


def run_path(entry):
    return f"r{entry['repetition']}/{entry['case']}-{entry['arm']}"


def summarize(rows):
    comparison = triad.aggregate(rows)
    for group in comparison.values():
        qualified = group["qualified"]
        fully_disclosed = group["deductions_unknown_requests"] == 0 and group["requests"] > 0
        # Preserve independent units and route identities. Unknown usage
        # must never become a zero cost or an apparently normalized total.
        group["deductions_per_qualified_by_route"] = {
            route: {meter: str(Decimal(value) / qualified)
                    for meter, value in item["reported_amounts"].items()}
            for route, item in group["deductions_by_route"].items()
        } if fully_disclosed and qualified else None
        group["fully_disclosed"] = fully_disclosed
    indexed = {(row["case"], row["repetition"], row["arm"]): row for row in rows}
    pairs = {}
    for candidate in triad.ARMS[1:]:
        matched = [(row, indexed[row["case"], row["repetition"], candidate])
                   for row in rows if row["arm"] == "single"]
        pairs[candidate] = {
            "matched": len(matched),
            "added_qualified": sum(not baseline["qualified"] and arm["qualified"] for baseline, arm in matched),
            "lost_qualified": sum(baseline["qualified"] and not arm["qualified"] for baseline, arm in matched),
            "both_qualified": sum(baseline["qualified"] and arm["qualified"] for baseline, arm in matched),
        }
    return comparison, pairs


def checked_preflight(path, expected_sha, design, design_sha):
    if path is None or expected_sha is None:
        raise ValueError("paid run requires the digest of the matching offline summary")
    raw = path.read_bytes()
    if sha256(raw).hexdigest() != expected_sha:
        raise ValueError("offline result differs from the admitted summary digest")
    summary = json.loads(raw)
    keys = ("case", "arm", "repetition")
    rows = summary.get("arms", [])
    if (summary.get("schema") != SCHEMA or summary.get("mode") != "loopback"
            or summary.get("design_sha256") != design_sha
            or summary.get("preflight_passed") is not True
            or [{k: row.get(k) for k in keys} for row in rows] != design["schedule"]
            or not all(row.get("loopback_passed") is True and row.get("qualified") is True
                       and row.get("review_delivery_confirmed", row.get("native_review_confirmed")) is True
                       for row in rows)):
        raise ValueError("offline rehearsal did not pass the complete frozen matrix")


async def execute(binary, path, expected_sha, output, mode, offline, offline_sha, authorized):
    raw = path.read_bytes()
    actual_sha = sha256(raw).hexdigest()
    design = json.loads(raw)
    if actual_sha != expected_sha or design != design_for(
        binary, design["binary"]["built_from"], design["repetitions"],
    ):
        raise ValueError("frozen source, fixture, binary, schedule, or budget drifted")
    maximum = design["max_requests_total"]
    if mode == "magpie":
        if authorized is None or authorized < maximum:
            raise ValueError("paid request allocation is below the frozen maximum")
        checked_preflight(offline, offline_sha, design, actual_sha)
    output.mkdir(parents=True)
    (output / "design.json").write_bytes(raw)
    admission = {
        "mode": mode, "design_sha256": actual_sha,
        "physical_forward_maximum": maximum, "offline_summary_sha256": offline_sha,
    }
    if mode == "magpie":
        with path.with_name("magpie-claim.json").open("x", encoding="utf-8") as handle:
            json.dump({**admission, "output": str(output)}, handle)
            handle.write("\n")
            handle.flush()
            os.fsync(handle.fileno())
    triad.atomic_json(output / "admission.json", admission)
    frozen = {row["name"]: row for row in design["cases"]}
    cases = {case.name: case for case in HOLDOUTS}
    rows = []
    for index, entry in enumerate(design["schedule"], 1):
        name, arm = entry["case"], entry["arm"]
        directory = output / run_path(entry)
        directory.parent.mkdir(exist_ok=True)
        print(f"{mode} {index}/{len(design['schedule'])} {run_path(entry)}", flush=True)
        result = await triad.run_arm(
            binary, cases[name], frozen[name], directory,
            f"holdout-{mode}-{actual_sha[:16]}-{index}", mode, arm, retest=True,
        )
        rows.append({**entry, **result})
        triad.atomic_json(output / "progress.json", {
            "expected": len(design["schedule"]), "completed": len(rows), "arms": rows,
        })
        print(f"  qualified={result['qualified']} review_delivered={result['review_delivery_confirmed']} "
              f"review_scope={result['scenario_review_scope']} "
              f"seconds={result['seconds']} requests={result['usage']['requests']}", flush=True)
    if triad.digest(binary) != design["binary"]["sha256"] or triad.production_snapshot() != {
        k: v for k, v in design["binary"].items() if k not in {"built_from", "sha256"}
    }:
        raise ValueError("binary or production source changed during the comparison")
    passed = mode == "loopback" and all(row["loopback_passed"] for row in rows)
    comparison, pairs = summarize(rows)
    triad.atomic_json(output / "summary.json", {
        "schema": SCHEMA, "mode": mode, "design_sha256": actual_sha, "preflight_passed": passed,
        "comparison": comparison, "paired_outcomes": pairs,
        "by_length": {length: summarize([r for r in rows if frozen[r["case"]]["length"] == length])[0]
                      for length in ("short", "long")},
        "arms": rows,
    })
    return 0 if mode == "magpie" or passed else 1


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    subparsers = parser.add_subparsers(dest="command", required=True)
    freezing, running = subparsers.add_parser("freeze"), subparsers.add_parser("run")
    for command in (freezing, running):
        command.add_argument("--binary", type=Path, required=True)
        command.add_argument("--output", type=Path, required=True)
    freezing.add_argument("--build-revision", required=True)
    freezing.add_argument("--repetitions", type=int, default=2)
    running.add_argument("--design", type=Path, required=True)
    running.add_argument("--design-sha256", required=True)
    running.add_argument("--mode", choices=("loopback", "magpie"), default="loopback")
    running.add_argument("--offline-summary", type=Path)
    running.add_argument("--offline-summary-sha256")
    running.add_argument("--authorized-max-requests", type=int)
    args = parser.parse_args()
    binary, output = args.binary.resolve(strict=True), args.output.resolve()
    if args.command == "freeze":
        freeze(binary, args.build_revision, output, args.repetitions)
        return 0
    return asyncio.run(execute(binary, args.design.resolve(strict=True), args.design_sha256,
                               output, args.mode, args.offline_summary, args.offline_summary_sha256,
                               args.authorized_max_requests))


if __name__ == "__main__":
    sys.exit(main())
