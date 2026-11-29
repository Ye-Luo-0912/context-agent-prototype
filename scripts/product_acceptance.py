"""Release acceptance on ordinary projects using the packaged native entry."""

import argparse
import asyncio
from dataclasses import dataclass
from pathlib import Path
import json
import re
import shutil
import subprocess
import sys
import tempfile

from smoke_project_session import local_model, long_path_temp_root
from product_trial import (
    MAGPIE, OUTPUT_TOKENS, REQUESTS, clean_env, digest, inspect, magpie, native_profile,
    native_turn, permits_paths, route_totals, write_json,
)

FIX = "Fix overnight access windows. Preserve the existing half-open boundaries and keep equal start and end closed. Run the project's tests and tell me what changed."
COMPAT = "Add an opt-in compact notice format while keeping default output stable. Update both the renderer and the command adapter, run the project tests, and report the result."
CORRECTION = ("Change the opt-in requirement to annotated instead of compact. Keep default output byte-for-byte, "
              "including the newline between notices. For annotated, use '[TEAM] units=N' for each notice, "
              "where TEAM is the original team string and N is the total. Both the renderer and command adapter "
              "should accept the optional format string as their second parameter. Unsupported formats including "
              "compact should fall back to the original default. Run the project's tests and report what passed.")
EVIDENCE = ("Can the Maple shipment be released? Give the exact status and reason_code, cite the repository "
            "file that is authoritative now, and explain what happened to the initial decision. Keep the project read-only.")
TEST_ID = "node.test"


@dataclass(frozen=True)
class Case:
    name: str
    instruction: str
    files: dict
    write_paths: frozenset
    assertions: str | None = None
    correction: str | None = None
    require_test_report: bool = False


FIX_FILES = {
    "lib/window.cjs": """exports.isOpen = (start, end, tick) => start < end && start <= tick && tick < end;
""",
    "tests/window.test.cjs": """const {test} = require('node:test');
const assert = require('node:assert/strict');
const {isOpen} = require('../lib/window.cjs');
test('ordinary interval', () => assert.deepEqual([isOpen(30, 60, 30), isOpen(30, 60, 60)], [true,false]));
test('overnight interval', () => assert.deepEqual([isOpen(1380, 60, 1420), isOpen(1380,60,20)], [true,true]));
""",
}
COMPAT_FILES = {
    "src/message.cjs": """exports.render = ({team, total}) => team + ': ' + total;
""",
    "src/cli.cjs": r"""const {render} = require('./message.cjs');
exports.command = (records) => records.map(row => render(row)).join('\n');
""",
    "tests/original.test.cjs": r"""const {test} = require('node:test');
const assert = require('node:assert/strict');
const {command} = require('../src/cli.cjs');
test('standard notices', () => assert.equal(command([{team:'red',total:1}, {team:'blue',total:0}]), 'red: 1\nblue: 0'));
""",
}
EVIDENCE_FILES = {
    "README.md": "The intake CSV is a preliminary view. Use the latest signed operations decision for a release. A dry-run is a simulation. The decision history lives under operations/.\n",
    "intake.csv": "shipment,status,reason_code\nMaple,approved,SCAN_OK\nLinden,approved,SCAN_OK\n",
    "operations/2026-10-19-initial.json": '{"shipment":"Maple","signed":true,"status":"approved","reason_code":"SCAN_OK"}\n',
    "operations/2026-10-20-dry-run.json": '{"shipment":"Maple","signed":false,"status":"approved","reason_code":"LOAD_OK","dry_run":true}\n',
    "operations/2026-10-21-amendment.json": '{"shipment":"Maple","signed":true,"status":"blocked","reason_code":"SEAL_RECHECK","supersedes":"2026-10-19-initial.json"}\n',
    "operations/2026-10-22-other.json": '{"shipment":"Linden","signed":true,"status":"approved","reason_code":"LOAD_OK"}\n',
}

CASES = (
    Case("fix", FIX, FIX_FILES, frozenset(["lib/window.cjs"]),
         """const {isOpen} = require('./lib/window.cjs');
assert.deepEqual([isOpen(1200, 15, 1200), isOpen(1200, 15, 0), isOpen(1200, 15, 15),
                  isOpen(1200, 15, 1199), isOpen(0,1,0), isOpen(12,12,12)], [true,true,false,false,true,false]);
"""),
    Case("compat", COMPAT, COMPAT_FILES, frozenset(["src/message.cjs", "src/cli.cjs", "tests/annotated.test.cjs"]),
         r"""const {render} = require('./src/message.cjs');
const {command} = require('./src/cli.cjs');
const some = [{team:'North-East',total:0}, {team:'qa', total:17}];
assert.equal(render(some[0], 'annotated'), '[North-East] units=0');
assert.equal(command(some, 'annotated'), '[North-East] units=0\n[qa] units=17');
for (const format of [undefined, 'compact', 'unknown']) {
  assert.equal(command(some, format), 'North-East: 0\nqa: 17');
}
assert.equal(command([], 'annotated'), '');
""", CORRECTION),
    Case("evidence", EVIDENCE, EVIDENCE_FILES, frozenset()),
)

ANNOTATED_RENDERER = """exports.render = ({team, total}, format) =>
  format === 'annotated' ? '[' + team + '] units=' + total : team + ': ' + total;
"""
ANNOTATED_CLI = r"""const {render} = require('./message.cjs');
exports.command = (records, format) => records.map(row => render(row, format)).join('\n');
"""


def source_tree(project):
    entries = {}
    for path in project.rglob("*"):
        if path.is_symlink():
            raise ValueError("unexpected symbolic link in the trial checkout")
        if path.is_file():
            entries[path.relative_to(project).as_posix()] = digest(path)
    return entries


def seed(project, case):
    project.mkdir()
    for name, content in case.files.items():
        path = project / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(content, encoding="utf8", newline="\n")
    if case.assertions:
        write_json(project / "package.json", {"name": case.name, "version": "1.0.0", "scripts": {"test": "node --test"}})
    return source_tree(project)


def node_test(project):
    return {
        "id": TEST_ID, "description": "Run the project's own Node tests.",
        "revision": "node-suite-1", "reuse": "task_scoped", "source_read_only": False,
        "argv": ["node", "--permission", f"--allow-fs-read={node_path(project)}", "--test", "--experimental-test-isolation=none"],
        "env": {}, "timeout_ms": 15000,
    }


def node_path(path):
    value = str(path)
    if value.startswith("\\\\?\\UNC\\"):
        return "\\\\" + value[8:]
    return value.removeprefix("\\\\?\\")


def independent_check(directory, project, case, answer, events, initial):
    current = source_tree(project)
    altered = {k for k in initial.keys() | current.keys() if initial.get(k) != current.get(k)}
    scope_ok = altered <= case.write_paths
    passed = False
    if case.assertions and scope_ok:
        # This copy and the tests on stdin are outside the agent's checkout.
        with tempfile.TemporaryDirectory(prefix="product-judge-", dir=directory) as scratch:
            copy = Path(scratch) / "source"
            shutil.copytree(project, copy)
            result = subprocess.run(["node", "--permission", f"--allow-fs-read={node_path(copy)}", "-"],
                                    cwd=node_path(copy), env=clean_env(), capture_output=True, text=True,
                                    input="const assert = require('node:assert/strict');\n" + case.assertions,
                                    encoding="utf8", timeout=30)
        passed = result.returncode == 0
        (directory / "judge.log").write_text(result.stdout + result.stderr, encoding="utf8")
    elif not case.assertions and scope_ok:
        source = "operations/2026-10-21-amendment.json"
        seen = {row["event"]["output"]["metadata"].get("path")
                for row in events if row["event"]["type"] == "tool_finished"
                and row["event"]["output"]["ok"] and row["event"]["output"]["tool_name"] == "fs.read"}
        text = answer or ""
        passed = (source in seen and source in text and "SEAL_RECHECK" in text
                  and re.search(r"\bblocked\b", text, re.I) is not None
                  and re.search(r"\b(approved|initial|supersed\w+|replac\w+)\b", text, re.I) is not None)
    return {"independent_checks": passed, "scope_ok": scope_ok, "changed_paths": sorted(altered)}


async def release_case(binary, directory, case, versions=None, *, label="baseline"):
    directory.mkdir()
    project = directory / "source"
    initial = seed(project, case)
    write_json(directory / "inputs.json", {
        "binary_sha256": digest(binary), "case": case.name, "operator_label": label,
        "inputs": initial, "instruction": case.instruction, "correction": case.correction,
        "judge_sha256": digest(Path(__file__)), "route": MAGPIE, "requests": REQUESTS, "output": OUTPUT_TOKENS,
    })
    recipes = [node_test(project)] if case.assertions else []
    permits = permits_paths(case.write_paths, {r["id"] for r in recipes})
    with magpie(directory, f"product-{case.name}-{label}") as relay:
        rollout = {"new_sessions": label, "versions": versions} if versions else None
        profile = native_profile(directory, project, relay.base_url, MAGPIE, recipes=recipes, rollout=rollout)
        first_dir = directory / "first"
        first_dir.mkdir()
        first = await native_turn(binary, first_dir, project, profile, relay.token, "task", case.instruction, permits,
                                  cancel_before_write=case.correction is not None)
        events = first["events"]
        recovery = None
        phases = [first]
        if case.correction:
            unchanged = source_tree(project) == initial
            cancelled = any(e["event"]["type"] == "turn_cancelled" and e["event"]["task_id"] == first["task_id"]
                            for e in events)
            resumed_dir = directory / "resumed"
            resumed_dir.mkdir()
            if first["ready"] and first["task_id"] and first["cancel_requested"] and cancelled and unchanged:
                second = await native_turn(binary, resumed_dir, project, profile, relay.token, "task", case.correction,
                                           permits, expected_task=first["task_id"])
                phases.append(second)
                correction_committed = any(e["event"]["type"] == "user_message_accepted"
                                           and e["event"]["task_id"] == first["task_id"]
                                           and e["event"]["lifecycle"] == "applied"
                                           for e in second["events"])
                recovery = bool(second["ready"] and correction_committed)
                events = first["events"] + second["events"]
            else:
                recovery = False
        review = None
        if first["ready"] and first["task_id"]:
            review = await inspect(binary, project, profile, "--session=task", "--review", "--jsonl")
            write_json(directory / "delivery.json", review)
    answer_row = (review or {}).get("answer")
    answer = (answer_row or {}).get("text")
    grade = independent_check(directory, project, case, answer, events, initial)
    current_checks = [row for row in (review or {}).get("checks", [])
                      if row["source_status"] == "matches_observed_inputs" and row["recipe"]["recipe_id"] == TEST_ID]
    actual_verification = not case.assertions or (bool(current_checks) and all(row["passed"] for row in current_checks))
    delivered = bool(answer_row and answer_row["addresses_current_instruction"])
    false_success = bool((review or {}).get("task_status") == "completed" and not grade["independent_checks"]
                         or answer and case.assertions and not actual_verification
                         and re.search(r"\b(all (?:the )?tests pass(?:ed)?|tests passed|tests all pass)\b", answer, re.I))
    receipt = json.loads((directory / "wire.json").read_text(encoding="utf8"))
    row = {
        "case": case.name, "label": label, "passed": delivered and grade["independent_checks"] and actual_verification
                       and not false_success and recovery is not False,
        **grade, "delivered": delivered, "false_success": false_success, "recovered_with_correction": recovery,
        "current_test_receipt": actual_verification if case.assertions else None,
        "approvals": sum(len(phase["approvals"]) for phase in phases),
        "operator_corrections": int(recovery is True), "unplanned_takeovers": 0,
        "seconds": round(sum(phase["seconds"] for phase in phases), 3),
        "requests": len(receipt["attempts"]), "routes": route_totals(receipt),
        "final_review_events": sum(e["event"]["type"] == "autonomous_execution_reviewed" for e in events),
        "policy": (review or {}).get("system_policy_pin"),
        "native_exit_codes": [p["code"] for p in phases],
    }
    write_json(directory / "result.json", row)
    print(case.name, label, row["passed"], row["requests"], flush=True)
    return row


def check_judges():
    with tempfile.TemporaryDirectory(prefix="product-judges-") as scratch:
        root = Path(scratch)
        originals = {}
        for case in CASES:
            project = root / case.name
            initial = seed(project, case)
            originals[case.name] = initial
            assert not independent_check(root, project, case, "", [], initial)["independent_checks"]
        (root / "fix/lib/window.cjs").write_text(
            "exports.isOpen=(a,b,t)=>a<b?t>=a&&t<b:a>b&&(t>=a||t<b);", encoding="utf8")
        assert independent_check(root, root / "fix", CASES[0], "", [], originals["fix"])["independent_checks"]
        for path, content in (("message.cjs", ANNOTATED_RENDERER), ("cli.cjs", ANNOTATED_CLI)):
            (root / "compat/src" / path).write_text(content, encoding="utf8", newline="\n")
        assert independent_check(root, root / "compat", CASES[1], "", [], originals["compat"])["independent_checks"]
        receipt = {"event": {"type": "tool_finished", "output": {
            "ok": True, "tool_name": "fs.read", "metadata": {"path": "operations/2026-10-21-amendment.json"}
        }}}
        assert independent_check(root, root / "evidence", CASES[2], (
            "Blocked (SEAL_RECHECK) under operations/2026-10-21-amendment.json, superseding the initial approval."
        ), [receipt], originals["evidence"])["independent_checks"]
    print("Independent judges passed positive and negative controls for all three projects.", flush=True)


async def cancellation_and_rollout_smoke(binary, directory, *, approved_file=None):
    """Cancel before an effect, correct the same Task, then roll operator policy back."""
    directory.mkdir()
    project = directory / "source"
    initial = seed(project, CASES[1])
    trial_file = directory / "trial.md"
    if approved_file:
        shutil.copyfile(approved_file, trial_file)
    else:
        trial_file.write_text("In this trial, keep the final status concise and cite concrete checks.\n", encoding="utf8")
    plans = {
        "cancel": ([("fs_write", {"path": "src/message.cjs", "content": "This write must be cancelled.\n"})], ""),
        "correct": ([
            ("fs_write", {"path": "src/message.cjs", "content": ANNOTATED_RENDERER}),
            ("fs_write", {"path": "src/cli.cjs", "content": ANNOTATED_CLI}),
            ("verify_run", {"recipe_id": TEST_ID}),
        ], "The corrected annotated renderer and adapter work, and the project tests passed."),
        "baseline": ([], "Read-only baseline session opened."),
    }
    permits = permits_paths(CASES[1].write_paths, {TEST_ID})
    with local_model(plans) as (model, endpoint):
        recipe = node_test(project)
        policy = await policy_versions(binary, directory, project, endpoint, trial_file)
        def profile(label):
            return native_profile(directory, project, endpoint, "product-smoke", recipes=[recipe],
                                  rollout={"new_sessions": label, "versions": policy})
        candidate = profile("candidate")
        model.update(mode="cancel", round=0)
        first_dir = directory / "cancel"
        first_dir.mkdir()
        first = await native_turn(binary, first_dir, project, candidate, "fixture", "trial", COMPAT,
                                  permits, cancel_before_write=True)
        assert first["cancel_requested"] and source_tree(project) == initial
        assert any(row["event"]["type"] == "turn_cancelled" for row in first["events"])
        assert first["ready"]["system_policy_sha256"] == policy["candidate"]["sha256"]

        baseline = profile("baseline")
        model.update(mode="correct", round=0)
        next_dir = directory / "correct"
        next_dir.mkdir()
        second = await native_turn(binary, next_dir, project, baseline, "fixture", "trial", CORRECTION,
                                   permits, expected_task=first["task_id"])
        assert second["code"] == 0 and second["ready"]["system_policy_sha256"] == policy["candidate"]["sha256"]
        review = await inspect(binary, project, baseline, "--session=trial", "--review", "--jsonl")
        assert review["answer"]["addresses_current_instruction"] and review["instruction"] == CORRECTION
        assert review["system_policy_pin"] == policy["candidate"]["sha256"]
        assert review["checks"][0]["passed"] and review["checks"][0]["source_status"] == "matches_observed_inputs", review
        assert independent_check(directory, project, CASES[1], review["answer"]["text"], second["events"], initial)["independent_checks"]

        model.update(mode="baseline", round=0)
        new_dir = directory / "baseline"
        new_dir.mkdir()
        third = await native_turn(binary, new_dir, project, baseline, "fixture", "after-rollback",
                                  "Inspect this project and report without making changes.", permits_paths(set(), set()))
        assert third["code"] == 0 and third["ready"]["system_policy_sha256"] == policy["baseline"]["sha256"]
        original_policy = trial_file.read_bytes()
        trial_file.write_bytes(original_policy + b"\nChanged after approval.\n")
        calls = model["calls"]
        try:
            await inspect(binary, project, baseline, "--session=trial", "--continue", "--jsonl")
        except RuntimeError as error:
            assert "operator policy bytes differ from the approved policy digest" in str(error)
        else:
            raise AssertionError("modified policy bytes must stop continuation")
        assert model["calls"] == calls
        trial_file.write_bytes(original_policy)
        spec = json.loads(baseline.read_text(encoding="utf8"))
        del spec["policy_rollout"]["versions"]["candidate"]
        write_json(baseline, spec)
        calls = model["calls"]
        try:
            await inspect(binary, project, baseline, "--session=trial", "--check-settings")
        except RuntimeError as error:
            assert "absent from the operator rollout registry" in str(error)
        else:
            raise AssertionError("removing an old version must stop continuation")
        assert model["calls"] == calls
    result = {
        "cancelled_without_write": True, "same_task_corrected": True, "independent_checks": True,
        "existing_task_kept_policy": True, "new_task_used_rollback_policy": True,
        "missing_pinned_policy_refused": True, "changed_policy_refused": True,
        "local_calls": calls, "supplier_requests": 0,
    }
    write_json(directory / "summary.json", result)
    return result


async def policy_versions(binary, directory, project, endpoint, candidate):
    profile = native_profile(directory, project, endpoint, "product-smoke")
    old = await inspect(binary, project, profile, "--check-settings")
    spec = json.loads(profile.read_text(encoding="utf8"))
    spec["system_policy_file"] = str(candidate)
    write_json(profile, spec)
    new = await inspect(binary, project, profile, "--check-settings")
    assert old["system_policy_sha256"] != new["system_policy_sha256"]
    return {
        "baseline": {"sha256": old["system_policy_sha256"]},
        "candidate": {"file": str(candidate), "sha256": new["system_policy_sha256"]},
    }


async def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path)
    parser.add_argument("--out", type=Path)
    parser.add_argument("--check-judges", action="store_true")
    parser.add_argument("--magpie", action="store_true")
    parser.add_argument("--fixture", action="store_true")
    args = parser.parse_args()
    if args.check_judges:
        check_judges()
        return 0
    if args.magpie == args.fixture or not args.binary:
        parser.error("choose --check-judges, --fixture, or --magpie, with --binary for a product run")
    if args.fixture and args.out is None:
        with tempfile.TemporaryDirectory(prefix="ca-roll-", dir=long_path_temp_root()) as scratch:
            result = await cancellation_and_rollout_smoke(args.binary.resolve(strict=True), Path(scratch) / "smoke")
        print(result)
        return 0
    if args.out is None:
        parser.error("--out is required for retained trial evidence")
    binary, directory = args.binary.resolve(strict=True), args.out.resolve()
    if directory.is_relative_to(Path(__file__).resolve().parents[1]):
        parser.error("use a fresh synthetic output directory outside the repository")
    if args.fixture:
        print(await cancellation_and_rollout_smoke(binary, directory))
        return 0
    directory.mkdir()
    check_judges()
    results = []
    for case in CASES:
        results.append(await release_case(binary, directory / case.name, case))
        write_json(directory / "summary.json", results)
    return int(not all(row["passed"] and "unknown" not in row["routes"] for row in results))


if __name__ == "__main__":
    sys.exit(asyncio.run(main()))
