"""Counterbalanced native trials with the original product acceptance judge."""

import argparse
import asyncio
import json
from pathlib import Path
import re
import shutil
import sys
import tempfile

import product_acceptance as frozen
import product_preservation as anchored
from product_trial import (
    FILE_TOOLS, MAGPIE, OUTPUT_TOKENS, REQUESTS, clean_env, digest, inspect, magpie, native_profile,
    native_turn, ordinary_project, permits_paths, provider_environment, reported_test_result,
    route_totals, write_json,
)
from smoke_project_session import local_model, long_path_temp_root

# This operator guidance and the approvals below are shared by both arms.
# The model chooses invocations. The runner supplies an opt-in comparison harness.
PROBE_PREFIX = ["node", "--permission", "--allow-fs-read=.", "-e"]
BASELINE_PROBE_PREFIX = ["node", "--permission", "--allow-fs-read=.", "--allow-fs-read=../before", "-e"]
COMPARE_PROBE_PREFIX = ["node", "--permission", "--allow-fs-read=.", "--allow-fs-read=../before",
                        "--allow-fs-read=../coverage-probe.cjs", "../coverage-probe.cjs"]
COMPARE_PROBE_SOURCE = Path(__file__).with_name("product_compare_probe.cjs")
PROBE_POLICY = (
    "Existing project test files are protected. For a small read-only check, if needed use "
    "capability.manage {\"op\":\"load\",\"name\":\"process.run\"}. Then "
    "process.run can use argv [\"node\",\"--permission\",\"--allow-fs-read=.\",\"-e\","
    "\"<your JavaScript>\"], default workspace root and no environment overrides. "
    "The registered project test recipe is available through verify.run.\n"
)
BASELINE_PROBE_POLICY = (
    "Existing project test files are protected. The immutable pre-edit source is available as ../before. "
    "For a requested preservation guarantee, compare the pre-edit function and the current function "
    "on the same concrete inputs. Use the observed pre-edit outputs as the expected values. "
    "For new behavior, derive expected values from the current request. "
    "To do this with a read-only probe, load process.run by its exact name if needed. "
    "Use argv [\"node\",\"--permission\",\"--allow-fs-read=.\",\"--allow-fs-read=../before\","
    "\"-e\",\"<your JavaScript>\"], default workspace root and no environment overrides. "
    "Use require('../before/<module>') for the pre-edit file and require('./<module>') for the current file. "
    "The registered project test recipe is available through verify.run.\n"
)
COMPARE_PROBE_POLICY = (
    "Existing project test files are protected. A read-only pre-edit comparison probe is available. "
    "For behavior to preserve, select concrete inputs and let the probe compare identical calls against "
    "the immutable pre-edit source. For new behavior, supply independently expected outputs. "
    "Load process.run by its exact name if needed. Call it at the workspace root, without environment "
    "overrides, with argv [\"node\",\"--permission\",\"--allow-fs-read=.\",\"--allow-fs-read=../before\","
    "\"--allow-fs-read=../coverage-probe.cjs\",\"../coverage-probe.cjs\",\"<JSON examples>\"]. "
    "The last argument is a JSON array of objects, each with module (workspace-relative .cjs path), "
    "export (function name), and args (array). Omit expected to compare against the original; set expected "
    "only for a changed case. A mismatch exits nonzero and shows both values. "
    "The project suite and separate read-only Node probes remain available.\n"
)
MARKERS = {
    "coverage_review": "TEST COVERAGE: Match executed assertions to the latest request",
    "early_coverage": "For changed behavior, check the affected entry point with concrete inputs",
    "coverage_before_delivery": "FINAL REVIEW: A suite is green",
    "coverage_recheck_before_delivery": "FINAL REVIEW: Recheck the registered suite on the latest source",
    "preservation_probe": "Those exact inputs stay registered",
    "failed_suite_review": "FINAL REVIEW: The latest registered suite failed",
    "structured_cases": "Use verify.run with recipe_id node.test and a cases array",
}
FORMAT_HOLDOUT = Path(__file__).with_name("product_format_holdout.cjs")


def permits_probe(args, prefix=PROBE_PREFIX, *, workspace_root=True):
    argv = args.get("argv")
    return (
        isinstance(argv, list)
        and len(argv) == len(prefix) + 1
        and argv[:-1] == prefix
        and isinstance(argv[-1], str)
        and 1 <= len(argv[-1]) <= 4096
        and (not workspace_root or args.get("cwd") in (None, "", "."))
        and not args.get("env")
        and not args.get("env_remove")
        and type(args.get("timeout_ms", 30000)) is int
        and 1 <= args.get("timeout_ms", 30000) <= 30000
    )


def permits_scoped_probe(args):
    # Core still resolves and confines cwd. The approved launcher resolves
    # the actual test project independently of that working directory.
    return (
        args.get("inherit_env", True) is True
        and permits_probe(args, anchored.SCOPED_PREFIX, workspace_root=False)
    )


def permits_structured_suite(preservation, args):
    if args.get("recipe_id") != frozen.TEST_ID:
        return False
    if "cases" not in args:
        return True
    cases = args["cases"]
    return (
        isinstance(cases, list) and 1 <= len(cases) <= 12
        and len(json.dumps(cases, ensure_ascii=False, separators=(",", ":")).encode("utf8")) <= 8192
        and preservation.admit_cases(cases)
    )


def validate_reference(reference, cases):
    judge_sha = digest(Path(frozen.__file__))
    identities = {}
    for case in cases:
        prior = json.loads((reference / case.name / "inputs.json").read_text(encoding="utf8"))
        identity = {
            "instruction": case.instruction, "correction": case.correction,
            "judge_sha256": judge_sha, "route": MAGPIE, "requests": REQUESTS,
            "output": OUTPUT_TOKENS, "inputs": prior["inputs"],
        }
        if any(prior.get(key) != value for key, value in identity.items()):
            raise ValueError(f"Frozen instruction, judge, route or budget differs for {case.name}")
        identities[case.name] = identity
    return identities


def tools_after_edits(events, project_suite=frozen.TEST_ID):
    """Keep native probes distinct from model claims and prior source versions."""
    calls = {}
    last_edit = -1
    probes = []
    tests = []
    denied_paths = []
    for index, envelope in enumerate(events):
        event = envelope["event"]
        event_type = event["type"]
        if event_type == "tool_started":
            call = event["call"]
            calls[envelope["run_id"], call["id"]] = call
        if event_type != "tool_finished":
            continue
        output = event["output"]
        call = calls.get((envelope["run_id"], output["call_id"]))
        if call is None:
            continue
        facts = (event.get("facts") or {}).get("facts") or {}
        process = facts.get("process_outcome") or {}
        if call["name"] in FILE_TOOLS and output["ok"] and facts.get("may_mutate_workspace"):
            last_edit = index
        if call["name"] in FILE_TOOLS and (facts.get("failure") or {}).get("class") == "approval_denied":
            denied_paths.append(call["arguments"].get("path"))
        if process.get("state") != "exited" or process.get("output_pending") or process.get("exit_code") is None:
            continue
        observation = {
            "index": index, "call_id": output["call_id"], "exit_code": process["exit_code"],
            "artifact": output.get("artifact_ref"),
        }
        summary = re.search(
            r"(?m)^ANCHOR SUMMARY checked=(\d+) failures=(\d+) preserved=(\d+) literal_overlap=(\d+)$",
            output.get("model_content", ""),
        )
        if summary:
            observation["anchor_counts"] = dict(zip(
                ("checked", "failures", "preserved", "literal_overlap"), map(int, summary.groups())
            ))
        scope = re.search(r"(?m)^PRESERVATION SCOPE missing=([a-z,-]*)$", output.get("model_content", ""))
        if scope:
            observation["missing_preservation"] = scope[1].split(",") if scope[1] else []
        structured = re.search(r"(?m)^STRUCTURED CASES supplied=(\d+) annotation_assertions=(\d+)$",
                               output.get("model_content", ""))
        if structured:
            observation["structured_cases"] = int(structured[1])
            observation["annotation_assertions"] = int(structured[2])
        if call["name"] == "process.run" and (
            permits_scoped_probe(call["arguments"]) or any(
                permits_probe(call["arguments"], prefix)
                for prefix in (PROBE_PREFIX, BASELINE_PROBE_PREFIX, COMPARE_PROBE_PREFIX, anchored.PREFIX)
            )
        ):
            observation["asserted_comparison"] = permits_probe(call["arguments"], COMPARE_PROBE_PREFIX)
            observation["anchored_comparison"] = (
                permits_probe(call["arguments"], anchored.PREFIX) or permits_scoped_probe(call["arguments"])
            )
            observation["baseline_in_arguments"] = "../before" in call["arguments"]["argv"][-1]
            probes.append(observation)
        elif call["name"] == "verify.run" and call["arguments"].get("recipe_id") == project_suite:
            tests.append(observation)
    return {
        "last_workspace_edit_event": last_edit, "native_probes": probes,
        "passing_probes_after_last_edit": sum(p["index"] > last_edit and p["exit_code"] == 0 for p in probes),
        "project_test_runs": tests,
        "passing_project_tests_after_last_edit": sum(t["index"] > last_edit and t["exit_code"] == 0 for t in tests),
        "denied_paths": denied_paths,
    }


async def format_holdout(path):
    probe = frozen.node_path(FORMAT_HOLDOUT.resolve())
    proc = await asyncio.create_subprocess_exec(
        "node", "--permission", "--allow-fs-read=.", "--allow-fs-read=../before",
        f"--allow-fs-read={probe}", probe,
        cwd=frozen.node_path(path / "source"), env=clean_env(),
        stdout=asyncio.subprocess.PIPE, stderr=asyncio.subprocess.PIPE,
    )
    try:
        output, error = await asyncio.wait_for(proc.communicate(), timeout=15)
    except TimeoutError:
        if proc.returncode is None:
            proc.kill()
        await proc.wait()
        return {"passed": False, "error": "holdout timed out"}
    if proc.returncode not in (0, 1) or not output:
        return {"passed": False, "error": error.decode(errors="replace")[:500]}
    try:
        report = json.loads(output.splitlines()[-1])
        if not isinstance(report, dict) or report.get("passed") is not (proc.returncode == 0):
            raise ValueError("holdout did not report its observed result")
    except (IndexError, ValueError):
        return {"passed": False, "error": "holdout produced an invalid report"}
    return report


async def run_case(binary, path, case, label, identity, operator_policy, mode, *, check_holdout=False,
                   rollout=None, compact_restored=False, compact_live=False, save_result=True,
                   before_dispatch=None):
    if identity.get("require_test_report", False) is not case.require_test_report:
        raise ValueError("answer test report requirement differs from the frozen trial")
    path.mkdir(parents=True)
    project = path / "source"
    initial = frozen.seed(project, case)
    if initial != identity["inputs"]:
        raise ValueError(f"Source fixture bytes differ for {case.name}")
    ordinary = mode == "ordinary"
    if ordinary != (rollout is not None):
        raise ValueError("ordinary strategy trials require a pinned rollout")
    project_suite = "node.test.npm" if ordinary else frozen.TEST_ID
    recipes = [frozen.node_test(project)] if case.assertions and not ordinary else []
    before = path / "before"
    if mode != "inline" and case.assertions:
        shutil.copytree(project, before)
    if mode == "compare" and recipes:
        shutil.copyfile(COMPARE_PROBE_SOURCE, path / "coverage-probe.cjs")
    preservation = None
    if recipes and mode == "structured":
        preservation = anchored.StructuredPreservation(path, "overnight" if case.name == "fix" else "default")
    elif recipes and mode == "scoped":
        preservation = anchored.ScopedPreservation(path, "overnight" if case.name == "fix" else "default")
    elif recipes and mode == "anchored":
        preservation = anchored.Preservation(path)
    scoped = preservation if isinstance(preservation, anchored.ScopedPreservation) else None
    structured = preservation if isinstance(preservation, anchored.StructuredPreservation) else None
    if preservation:
        recipes = [preservation.recipe(rule) for rule in recipes]
    probe_prefix = PROBE_PREFIX if mode in ("ordinary", "inline") else BASELINE_PROBE_PREFIX
    edits = permits_paths(case.write_paths, {rule["id"] for rule in recipes})

    def permitted(tool, args):
        if structured and tool == "verify.run":
            return permits_structured_suite(structured, args)
        if edits(tool, args):
            return True
        if not case.assertions or tool != "process.run":
            return False
        if scoped and permits_scoped_probe(args):
            return scoped.admit_probe(args["argv"][-1])
        if preservation and permits_probe(args, anchored.PREFIX):
            return preservation.admit(args["argv"][-1])
        return permits_probe(args, probe_prefix) or (mode == "compare" and permits_probe(args, COMPARE_PROBE_PREFIX))

    write_json(path / "inputs.json", {
        **identity, "binary_sha256": digest(binary), "operator_label": label,
        "probe_policy_sha256": digest(operator_policy) if operator_policy and case.assertions else None,
        "probe_mode": mode,
    })
    phases = []
    recovered = None
    review = None
    if before_dispatch is not None:
        before_dispatch(path)
    with magpie(path, f"coverage-{path.parent.parent.name}-{path.parent.name}-{case.name}-{label}",
                request_context_markers=MARKERS) as relay:
        offline_env = None
        process_env = scoped.process_env() if scoped else None
        if ordinary:
            profile = None
            offline_env, discovered = await ordinary_project(
                binary, path, project, rollout=rollout, compact_restored=compact_restored,
                compact_live=compact_live,
            )
            if case.assertions and not {project_suite, "node.compare"}.issubset(discovered):
                raise ValueError("ordinary Node comparison or project suite is unavailable")
            edits = permits_paths(case.write_paths, discovered if case.assertions else set())
            from product_trial import relay_environment
            process_env = {**offline_env, **relay_environment(relay)}
        else:
            profile = native_profile(
                path, project, relay.base_url, MAGPIE, recipes=recipes,
                system_policy=operator_policy if recipes else None,
            )
        first_path = path / "first"
        first_path.mkdir()
        first = await native_turn(
            binary, first_path, project, profile, relay.token, "task", case.instruction, permitted,
            cancel_before_write=case.correction is not None,
            process_env=process_env, timeout=640 if ordinary else 495,
        )
        phases.append(first)
        if case.correction:
            recovered = False
            cancelled = any(
                row["event"]["type"] == "turn_cancelled" and row["event"]["task_id"] == first["task_id"]
                for row in first["events"]
            )
            if first["ready"] and first["task_id"] and first["cancel_requested"] and cancelled and frozen.source_tree(project) == initial:
                if preservation:
                    preservation.new_directive()
                second_path = path / "resumed"
                second_path.mkdir()
                second = await native_turn(
                    binary, second_path, project, profile, relay.token, "task", case.correction,
                    permitted, expected_task=first["task_id"],
                    process_env=process_env, timeout=640 if ordinary else 495,
                )
                phases.append(second)
                recovered = bool(second["ready"] and any(
                    row["event"]["type"] == "user_message_accepted"
                    and row["event"]["task_id"] == first["task_id"]
                    and row["event"]["lifecycle"] == "applied"
                    for row in second["events"]
                ))
        if first["ready"] and first["task_id"]:
            review = await inspect(binary, project, profile, "--session=task", "--review", "--jsonl",
                                   process_env=offline_env)
            write_json(path / "delivery.json", review)

    events = [row for phase in phases for row in phase["events"]]
    if before.is_dir() and frozen.source_tree(before) != initial:
        raise ValueError("Pre-edit source snapshot changed during the trial")
    if mode == "compare" and recipes and digest(path / "coverage-probe.cjs") != digest(COMPARE_PROBE_SOURCE):
        raise ValueError("Read-only comparator changed during the trial")
    if preservation and (
        digest(path / "anchored-probe.cjs") != digest(anchored.PROBE)
        or digest(path / "anchored-verify.cjs") != digest(anchored.VERIFY)
    ):
        raise ValueError("Read-only preservation tools changed during the trial")
    if scoped and (
        digest(scoped.wrapper) != digest(anchored.SCOPED_VERIFY)
        or digest(scoped.entry) != digest(anchored.SCOPED_ENTRY)
    ):
        raise ValueError("Read-only scope verifier or launcher changed during the trial")
    if structured and digest(structured.structured_wrapper) != digest(anchored.STRUCTURED_VERIFY):
        raise ValueError("Structured comparison wrapper changed during the trial")
    answer = (review or {}).get("answer") or {}
    expected_instruction = case.correction if recovered else case.instruction
    instruction_matches = (review or {}).get("instruction") == expected_instruction
    grade = frozen.independent_check(path, project, case, answer.get("text"), events, initial)
    check_rows = [
        row for row in (review or {}).get("checks", [])
        if row["source_status"] == "matches_observed_inputs" and row["recipe"]["recipe_id"] == project_suite
    ]
    verified = bool(check_rows) and all(row["passed"] for row in check_rows) if case.assertions else None
    delivered = bool(answer.get("addresses_current_instruction"))
    usage = json.loads((path / "wire.json").read_text(encoding="utf8"))
    if len(usage["attempts"]) > REQUESTS or usage["active_calls"] != 0 or not usage["relay_closed"]:
        raise ValueError("Trial violated the physical request cap or has outstanding usage")
    routes = route_totals(usage)
    activity = tools_after_edits(events, project_suite)
    retained = len(preservation.cases()) if preservation else None
    final_suite = next(iter(reversed(activity["project_test_runs"])), {})
    doc = {
        "case": case.name, "arm": label,
        "passed": grade["independent_checks"] and delivered and instruction_matches
                  and verified is not False and recovered is not False,
        "delivered": delivered, "current_test_receipt": verified, "recovered_with_correction": recovered,
        "instruction_matches": instruction_matches,
        **grade, **activity,
        "preservation_cases": retained,
        "preservation_rechecked_on_final_source": (
            bool(retained and verified and final_suite.get("exit_code") == 0
                 and final_suite.get("index", -1) > activity["last_workspace_edit_event"]
                 and (final_suite.get("anchor_counts") or {}).get("preserved") == retained)
            if preservation else None
        ),
        "scoped_preservation_passed": (
            bool(verified and final_suite.get("missing_preservation") == [])
            if scoped else None
        ),
        "final_reviews": sum(row["event"]["type"] == "autonomous_execution_reviewed" for row in events),
        "requests": len(usage["attempts"]), "routes": routes,
        "seconds": round(sum(phase["seconds"] for phase in phases), 3),
        "native_exit_codes": [phase["code"] for phase in phases],
        "wire_markers": {
            key: sum(bool(row.get("context_marker_presence", {}).get(key)) for row in usage["attempts"])
            for key in MARKERS
        },
    }
    if ordinary:
        expected_pin = rollout["versions"][label]["sha256"]
        doc["policy"] = (review or {}).get("system_policy_pin")
        doc["ordinary_entry"] = True
        doc["policy_verified"] = doc["policy"] == expected_pin and all(
            (phase["ready"] or {}).get("system_policy_sha256") == expected_pin for phase in phases
        )
        doc["passed"] = doc["passed"] and doc["policy_verified"]
    if case.require_test_report:
        report = reported_test_result(review or {}, project_suite)
        doc["answer_test_report"] = report
        doc["passed"] = doc["passed"] and report["status"] == "matches_receipt"
    if check_holdout and case.correction:
        holdout = await format_holdout(path)
        doc["format_holdout"] = holdout
        write_json(path / "format-holdout.json", holdout)
    if save_result:
        write_json(path / "result.json", doc)
    return doc


def rollup(root, results):
    totals = {}
    for label in sorted({r["arm"] for r in results}):
        rows = [r for r in results if r["arm"] == label]
        attempts = []
        for row in rows:
            wire = root / row["path"] / "wire.json"
            if wire.is_file():
                attempts.extend(json.loads(wire.read_text(encoding="utf8"))["attempts"])
        totals[label] = {
            "passed": sum(row.get("passed", False) for row in rows), "cases": len(rows),
            "requests": len(attempts), "routes": route_totals({"attempts": attempts}),
        }
    return totals


async def check_native_review(binary, directory):
    """The existing green suite accepts both versions. The premature reply must be reviewed."""
    directory.mkdir()
    case = frozen.CASES[0]
    project = directory / "source"
    initial = frozen.seed(project, case)

    def write(content):
        return ("fs_write", {"path": "lib/window.cjs", "content": content})

    def ready(text):
        return ("task_manage", {
            "base_anchor_revision": 0,
            "execution_disposition": {"kind": "ready_for_review", "reason": "Checked the result."},
            "final_answer": text,
        })

    suite = ("verify_run", {"recipe_id": frozen.TEST_ID})
    incorrect = "exports.isOpen = (s,e,t) => s === e || (s < e ? s <= t && t < e : t >= s || t < e);"
    corrected = "exports.isOpen = (s,e,t) => s < e ? s <= t && t < e : s > e && (t >= s || t < e);"
    observation = "console.log(require('./lib/window.cjs').isOpen(3,3,3))"
    steps = [
        write(incorrect), suite, ("capability_manage", {"op": "load", "name": "process.run"}),
        ("process_run", {"argv": [*PROBE_PREFIX, observation]}),
        ready("Premature draft."), write(corrected), suite, ready("Corrected final."),
    ]
    edits = permits_paths(case.write_paths, {frozen.TEST_ID})

    def permitted(tool, args):
        return edits(tool, args) or (tool == "process.run" and permits_probe(args))

    with local_model({"repair": (steps, "Fallback")}) as (model, endpoint):
        profile = native_profile(directory, project, endpoint, "coverage-fixture", recipes=[frozen.node_test(project)])
        phase = await native_turn(binary, directory, project, profile, "fixture", "task", case.instruction,
                                  permitted)
        report = await inspect(binary, project, profile, "--session=task", "--review", "--jsonl")
    events = phase["events"]
    reviews = [row["event"] for row in events if row["event"]["type"] == "autonomous_execution_reviewed"]
    assert len(reviews) == 1 and reviews[0]["decisions_used"] == 5, reviews
    assert model["calls"] == len(steps) and report["answer"]["text"] == "Corrected final.", report["answer"]
    activity = tools_after_edits(events)
    assert [item["exit_code"] for item in activity["native_probes"]] == [0]
    assert activity["passing_project_tests_after_last_edit"] == 1
    assert frozen.independent_check(directory, project, case, report["answer"]["text"], events, initial)["independent_checks"]
    print("A successful observation did not skip final review. Native delivery followed repair and recheck.", flush=True)


async def check_native_preservation(binary, directory):
    directory.mkdir()
    case = frozen.CASES[0]
    project = directory / "source"
    initial = frozen.seed(project, case)
    shutil.copytree(project, directory / "before")
    preservation = anchored.Preservation(directory)
    selected = {"module": "lib/window.cjs", "export": "isOpen", "args": [3, 3, 3], "mode": "preserve"}

    def call_probe(example):
        return ("process_run", {"argv": [*anchored.PREFIX, json.dumps([example])]})

    suite = ("verify_run", {"recipe_id": frozen.TEST_ID})
    ready = ("task_manage", {
        "base_anchor_revision": 0,
        "execution_disposition": {"kind": "ready_for_review", "reason": "The repaired source passed."},
        "final_answer": "Repaired the source and rechecked the original expectation.",
    })
    steps = [
        ("fs_write", {"path": "lib/window.cjs", "content":
                      "exports.isOpen = (s,e,t) => s === e || (s < e ? s <= t && t < e : t >= s || t < e);"}),
        ("capability_manage", {"op": "load", "name": "process.run"}),
        call_probe(selected),
        call_probe({**selected, "mode": "change", "expected": True}),
        suite,
        ("fs_write", {"path": "lib/window.cjs", "content":
                      "exports.isOpen = (s,e,t) => s < e ? s <= t && t < e : s > e && (t >= s || t < e);"}),
        call_probe(selected),
        suite,
        ready,
        ready,
    ]
    edits = permits_paths(case.write_paths, {frozen.TEST_ID})

    def permitted(tool, args):
        return edits(tool, args) or (
            tool == "process.run" and permits_probe(args, anchored.PREFIX) and preservation.admit(args["argv"][-1])
        )

    with local_model({"repair": (steps, "Unexpected fallback")}) as (model, endpoint):
        profile = native_profile(directory, project, endpoint, "coverage-fixture",
                                 recipes=[preservation.recipe(frozen.node_test(project))])
        phase = await native_turn(binary, directory, project, profile, endpoint, "task", case.instruction, permitted)
        report = await inspect(binary, project, profile, "--session=task", "--review", "--jsonl")
    activity = tools_after_edits(phase["events"])
    assert [item["exit_code"] for item in activity["native_probes"]] == [1, 1, 0], activity
    assert [item["exit_code"] for item in activity["project_test_runs"]] == [1, 0], activity
    assert activity["project_test_runs"][-1].get("anchor_counts", {}).get("preserved") == 1, activity
    assert model["calls"] == len(steps) and report["answer"]["text"] == steps[-1][1]["final_answer"]
    assert frozen.independent_check(directory, project, case, report["answer"]["text"],
                                    phase["events"], initial)["independent_checks"]
    print("Native probe and verify.run retained a failed preservation assertion through override and repair.", flush=True)


async def check_native_scoped_preservation(binary, directory):
    directory.mkdir()
    case = frozen.CASES[0]
    project = directory / "source"
    initial = frozen.seed(project, case)
    shutil.copytree(project, directory / "before")
    preservation = anchored.ScopedPreservation(directory, "overnight")
    selected = [
        {"module": "./lib/window.cjs", "export": "isOpen", "args": args, "mode": "preserve",
         "label": "selected case", "expected": True}
        for args in ([7, 9, 7], [7, 9, 9], [310, 310, 310], [91, 20, 95])
    ]

    def write(body):
        return ("fs_write", {"path": "lib/window.cjs", "content": "exports.isOpen = (s,e,t) => " + body})

    suite = ("verify_run", {"recipe_id": frozen.TEST_ID})
    final = "Repaired and measured the three chosen preservation cases on the original and current source."
    steps = [
        write("s < e ? s <= t && t < e : t >= s || t < e;"),
        suite,
        ("task_manage", {
            "base_anchor_revision": 0,
            "execution_disposition": {"kind": "ready_for_review", "reason": "Manual calculation."},
            "final_answer": "I calculated that the equal interval is closed.",
        }),
        ("capability_manage", {"op": "load", "name": "process.run"}),
        ("process_run", {"argv": [*anchored.SCOPED_PREFIX, json.dumps(selected)], "cwd": "lib"}),
        suite,
        write("s < e ? s <= t && t < e : s > e && (t >= s || t < e);"),
        suite,
    ]
    edits = permits_paths(case.write_paths, {frozen.TEST_ID})

    def permitted(tool, args):
        return edits(tool, args) or (
            tool == "process.run" and permits_scoped_probe(args)
            and preservation.admit_probe(args["argv"][-1])
        )

    policy = directory / "policy.md"
    policy.write_text(anchored.SCOPED_POLICY, encoding="utf8")
    with local_model({"repair": (steps, final)}) as (model, endpoint):
        profile = native_profile(
            directory, project, endpoint, "coverage-fixture",
            recipes=[preservation.recipe(frozen.node_test(project))],
            system_policy=policy,
        )
        phase = await native_turn(
            binary, directory, project, profile, endpoint, "task", case.instruction, permitted,
            process_env=preservation.process_env(),
        )
        report = await inspect(binary, project, profile, "--session=task", "--review", "--jsonl")
    events = phase["events"]
    activity = tools_after_edits(events)
    suites = activity["project_test_runs"]
    assert [row["exit_code"] for row in suites] == [3, 1, 0], activity
    assert suites[0]["missing_preservation"] == ["ordinary-start", "ordinary-end", "equal-bounds"]
    assert suites[1]["missing_preservation"] == suites[2]["missing_preservation"] == []
    assert suites[2]["anchor_counts"]["preserved"] == 3
    assert len(preservation.cases()) == 3
    assert all("expected" not in entry for entry in preservation.cases())
    assert any("UNREGISTERED PRESERVATION isOpen [91,20,95]" in row["event"].get("output", {}).get("model_content", "")
               for row in events)
    reviews = [row["event"] for row in events if row["event"]["type"] == "autonomous_execution_reviewed"]
    assert len(reviews) == 1 and reviews[0]["decisions_used"] == 3, reviews
    assert model["calls"] == len(steps) + 1 and report["answer"]["text"] == final, report["answer"]
    assert frozen.independent_check(directory, project, case, final, events, initial)["independent_checks"]
    print("Missing and failing preservation assertions blocked a green receipt. One review, same-input replay, then delivery.",
          flush=True)


async def check_native_structured_cases(binary, directory):
    """Exercise structured approval and literal replay across a real cold Task recovery."""
    directory.mkdir()
    case = frozen.CASES[1]
    project = directory / "source"
    initial = frozen.seed(project, case)
    shutil.copytree(project, directory / "before")
    preservation = anchored.StructuredPreservation(directory, "default")
    records = [{"team": 'ops "夜班" $&', "total": 0}, {"team": "blue\nshift", "total": 17}]

    def keep(*args):
        return {"module": "src/cli.cjs", "export": "command", "args": list(args), "mode": "preserve"}

    def write(path, content):
        return ("fs_write", {"path": path, "content": content})

    def suite(*examples):
        return ("verify_run", {"recipe_id": frozen.TEST_ID, **({"cases": examples} if examples else {})})

    buggy = (
        "exports.render = ({team,total}, format) => format === 'annotated' "
        "? '[TEAM] units=N'.replace('TEAM', () => team).replace('N', () => total) : team + ': ' + total;"
    )
    initial_steps = [suite({**keep(records), "expected": "model guess"}), write("src/message.cjs", buggy)]
    final = "Repaired the literal team rendering and reran the preserved cases and project suite."
    resumed_steps = [
        write("src/message.cjs", buggy),
        write("src/cli.cjs", frozen.ANNOTATED_CLI),
        suite(keep(records, "compact"), keep(records, "unlisted")),
        write("src/message.cjs", frozen.ANNOTATED_RENDERER),
        suite(),
    ]
    edits = permits_paths(case.write_paths, {frozen.TEST_ID})

    def permitted(tool, args):
        return permits_structured_suite(preservation, args) if tool == "verify.run" else edits(tool, args)

    policy = directory / "policy.md"
    policy.write_text(anchored.STRUCTURED_POLICY, encoding="utf8")
    with local_model({"repair": (initial_steps, "Cancellation expected"), "resume": (resumed_steps, final)}) as (model, endpoint):
        profile = native_profile(directory, project, endpoint, "coverage-fixture",
                                 recipes=[preservation.recipe(frozen.node_test(project))], system_policy=policy)
        first_dir = directory / "first"
        first_dir.mkdir()
        first = await native_turn(binary, first_dir, project, profile, endpoint, "task", case.instruction, permitted,
                                  cancel_before_write=True)
        assert first["cancel_requested"] and first["task_id"] and frozen.source_tree(project) == initial
        assert preservation.cases() == [keep(records)]
        preservation.new_directive()
        assert preservation.cases() == [keep(records)]
        resumed_dir = directory / "resumed"
        resumed_dir.mkdir()
        model.update(mode="resume", round=0)
        resumed = await native_turn(binary, resumed_dir, project, profile, endpoint, "task", case.correction, permitted,
                                    expected_task=first["task_id"])
        report = await inspect(binary, project, profile, "--session=task", "--review", "--jsonl")
    events = first["events"] + resumed["events"]
    activity = tools_after_edits(events)
    checks = activity["project_test_runs"]
    assert [check["exit_code"] for check in checks] == [0, 1, 0], checks
    assert [check["structured_cases"] for check in checks] == [1, 2, 0], checks
    assert [check["annotation_assertions"] for check in checks] == [0, 4, 4], checks
    assert checks[-1]["missing_preservation"] == [] and checks[-1]["anchor_counts"]["preserved"] == 3, checks
    failed = events[checks[1]["index"]]["event"]["output"]["model_content"]
    assert "FAIL change render" in failed and "FAIL change command" in failed and "units=N" in failed, failed
    assert checks[1]["index"] < activity["last_workspace_edit_event"] < checks[2]["index"]
    assert report["answer"]["text"] == final
    assert frozen.independent_check(directory, project, case, final, events, initial)["independent_checks"]
    assert (await format_holdout(directory))["passed"]
    print("Structured cases survived cold recovery, detected N substitution and verified the source repair.", flush=True)


async def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--baseline", type=Path)
    parser.add_argument("--candidate", type=Path)
    parser.add_argument("--reference", type=Path)
    parser.add_argument("--out", type=Path)
    parser.add_argument("--fixture", action="store_true")
    probes = parser.add_mutually_exclusive_group()
    probes.add_argument("--before-probes", action="store_true",
                        help="let model-authored read-only probes access the immutable pre-edit tree")
    probes.add_argument("--compare-probes", action="store_true",
                        help="assert model-selected comparisons against pre-edit and current source")
    probes.add_argument("--anchored-probes", action="store_true",
                        help="compare the previous assertion workflow against retained preservation cases")
    probes.add_argument("--scoped-preservation", action="store_true",
                        help="compare retained cases against a required, directive-scoped comparison")
    probes.add_argument("--structured-cases", action="store_true",
                        help="compare the previous probe against structured verification cases")
    parser.add_argument("--rounds", type=int, choices=range(1, 9), default=3)
    parser.add_argument("--jobs", type=int, choices=(1, 2, 3), default=1)
    parser.add_argument("--cases", nargs="+", choices=[case.name for case in frozen.CASES])
    args = parser.parse_args()
    if args.fixture:
        if not args.candidate or args.baseline:
            parser.error("--fixture needs one --candidate binary")
        binary = args.candidate.resolve(strict=True)
        check = (check_native_structured_cases if args.structured_cases else
                 check_native_scoped_preservation if args.scoped_preservation else
                 check_native_preservation if args.anchored_probes else check_native_review)
        if args.out:
            await check(binary, args.out.resolve())
        else:
            with tempfile.TemporaryDirectory(prefix="ca-cov-", dir=long_path_temp_root()) as tmp:
                await check(binary, Path(tmp) / "review")
        return 0
    if not args.reference or not args.out:
        parser.error("live trials need --reference and --out")
    binaries = {name: binary.resolve(strict=True) for name, binary in (
        ("baseline", args.baseline), ("candidate", args.candidate),
    ) if binary}
    if not binaries:
        parser.error("supply at least one native package binary")
    cases = [case for case in frozen.CASES if not args.cases or case.name in args.cases]
    identities = validate_reference(args.reference, cases)
    root = args.out.resolve()
    if root.is_relative_to(Path(frozen.__file__).resolve().parents[1]):
        parser.error("choose a fresh output directory outside the repository")
    root.mkdir()
    modes = {}
    policies = {}
    for label in binaries:
        if args.structured_cases:
            mode = "structured" if label == "candidate" else "scoped"
        elif args.scoped_preservation:
            mode = "scoped" if label == "candidate" else "anchored"
        elif args.anchored_probes:
            mode = "anchored" if label == "candidate" else "compare"
        else:
            mode = "compare" if args.compare_probes else "before" if args.before_probes else "inline"
        text = {"structured": anchored.STRUCTURED_POLICY, "scoped": anchored.SCOPED_POLICY,
                "anchored": anchored.POLICY, "compare": COMPARE_PROBE_POLICY,
                "before": BASELINE_PROBE_POLICY, "inline": PROBE_POLICY}[mode]
        policy = root / f"{label}-probe-policy.md"
        policy.write_text(text, encoding="utf8", newline="\n")
        modes[label], policies[label] = mode, policy
    frozen.check_judges()
    schedule = [
        {case.name: list(binaries)[::(-1 if (round_index + case_index) % 2 else 1)]
         for case_index, case in enumerate(cases)}
        for round_index in range(args.rounds)
    ]
    write_json(root / "design.json", {
        "scenario": identities, "schedule": schedule, "jobs": args.jobs,
        "binaries": {k: digest(v) for k, v in binaries.items()},
        "probe_policy_sha256": {k: digest(v) for k, v in policies.items()}, "probe_modes": modes,
        "compare_probe_sha256": digest(COMPARE_PROBE_SOURCE) if "compare" in modes.values() else None,
        "anchored_probe_sha256": digest(anchored.PROBE) if {"anchored", "scoped", "structured"} & set(modes.values()) else None,
        "anchored_verify_sha256": digest(anchored.VERIFY) if {"anchored", "scoped", "structured"} & set(modes.values()) else None,
        "scoped_verify_sha256": digest(anchored.SCOPED_VERIFY) if args.scoped_preservation or args.structured_cases else None,
        "scoped_launcher_sha256": digest(anchored.SCOPED_ENTRY) if args.scoped_preservation or args.structured_cases else None,
        "structured_verify_sha256": digest(anchored.STRUCTURED_VERIFY) if args.structured_cases else None,
        "format_holdout_sha256": digest(FORMAT_HOLDOUT) if args.scoped_preservation or args.structured_cases else None,
    })
    slots = asyncio.Semaphore(args.jobs)
    results = []

    async def pair(round_index, case):
        for label in schedule[round_index][case.name]:
            path = Path(f"round-{round_index + 1}") / f"{case.name}-{label}"
            async with slots:
                try:
                    row = await run_case(binaries[label], root / path, case, label,
                                         identities[case.name], policies[label], modes[label],
                                         check_holdout=args.scoped_preservation or args.structured_cases)
                except Exception as error:
                    row = {"case": case.name, "arm": label, "passed": False,
                           "runner_error": f"{type(error).__name__}: {str(error)[:800]}"}
                results.append({**row, "round": round_index + 1, "path": path.as_posix()})
                write_json(root / "summary.json", {"runs": results, "totals": rollup(root, results)})
                print(round_index + 1, case.name, label, row["passed"], row.get("requests"), row.get("runner_error", ""), flush=True)

    for round_index in range(args.rounds):
        (root / f"round-{round_index + 1}").mkdir()
        await asyncio.gather(*(pair(round_index, case) for case in cases))
    return int(any(not row["passed"] for row in results if row["arm"] == "candidate"))


if __name__ == "__main__":
    sys.exit(asyncio.run(main()))
