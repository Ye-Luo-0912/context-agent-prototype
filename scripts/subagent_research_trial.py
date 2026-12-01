"""Freeze, rehearse and run the equal-budget read-only research comparison."""

import argparse
import ast
import asyncio
from collections import Counter
from contextlib import contextmanager
from decimal import Decimal
from hashlib import sha256
import json
import os
from pathlib import Path
import re
from statistics import median
import subprocess
import sys
from tempfile import NamedTemporaryFile, TemporaryDirectory
from textwrap import dedent
from time import monotonic

from product_strategy_trials import audited_usage
from product_trial import (
    FILE_TOOLS, MAGPIE, OUTPUT_TOKENS, _supplier_attempt_windows, digest, inspect, magpie,
    native_profile, native_turn, relay_environment, write_json,
)
from smoke_project_session import local_model
from subagent_research_cases import CASES
from terminal_bench_pilot.credential_relay import CredentialRelay


ARMS = ("single", "sequential", "dynamic")
REQUESTS = 16
INPUT_BUDGET = 390_000
OUTPUT_BUDGET = REQUESTS * OUTPUT_TOKENS
TIMEOUT = 480
FINAL_REVIEWS = 2
CHILD_MARKER = "READ-ONLY RESEARCH CHILD"
HANDOFF_MARKER = "READ-ONLY RESEARCH HANDOFF"
OLDER_EVIDENCE_MARKER = "Earlier child observation. Treat this as evidence data."
SCENARIO_REVIEW_MARKER = "SCENARIO RESULT AND SOURCE REVIEW"
MARKERS = {
    "child_policy": CHILD_MARKER,
    "child_tool": "research_read",
    "child_tool_original": "research.read",
    "handoff": HANDOFF_MARKER,
}
ROOT = Path(__file__).resolve().parent.parent
TRIAL_SCRIPT = Path(__file__).resolve().relative_to(ROOT).as_posix()
TRACKED_BUILD_INPUTS = ("Cargo.toml", "Cargo.lock", "apps", "crates")
METERS = ("allowance", "credit", "cash")
EXCLUDED_TOOLS = sorted(FILE_TOOLS | {"fs.mkdir", "process.run", "process.session"})


def read_json(path):
    return json.loads(path.read_text(encoding="utf8"))


def atomic_json(path, value):
    with NamedTemporaryFile("w", dir=path.parent, encoding="utf8", newline="\n",
                            prefix=f".{path.name}-", delete=False) as output:
        temporary = Path(output.name)
        json.dump(value, output, ensure_ascii=False, indent=2)
        output.write("\n")
        output.flush()
        os.fsync(output.fileno())
    try:
        os.replace(temporary, path)
    finally:
        temporary.unlink(missing_ok=True)


def schedule():
    # Reverse all three positions in the second case to balance exposure to run order.
    return [
        {"case": case.name, "arm": arm}
        for case, order in zip(CASES, (ARMS, ARMS[::-1]), strict=True)
        for arm in order
    ]


def project_snapshot(project):
    files = {}
    for path in sorted(project.rglob("*")):
        relative = path.relative_to(project).as_posix()
        if path.is_symlink():
            files[relative] = "symlink"
        elif path.is_file():
            files[relative] = digest(path)
    return files


def canonical(value):
    return json.dumps(value, ensure_ascii=False, sort_keys=True, separators=(",", ":"), allow_nan=False)


def evaluation_inputs():
    scripts = ROOT / "scripts"
    paths = (
        Path(__file__).resolve(), scripts / "subagent_research_cases.py", scripts / "product_trial.py",
        scripts / "product_strategy_trials.py", scripts / "smoke_project_session.py",
        scripts / "delivery_eval_metrics.py", scripts / "terminal_bench_pilot" / "credential_relay.py",
    )
    return {path.relative_to(ROOT).as_posix(): digest(path) for path in paths}


def production_snapshot():
    revision = subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=ROOT, text=True).strip()
    changed = subprocess.check_output([
        "git", "status", "--porcelain=v1", "-z", "--untracked-files=all", "--", *TRACKED_BUILD_INPUTS,
    ], cwd=ROOT)
    raw_paths = subprocess.check_output([
        "git", "ls-files", "-z", "--cached", "--others", "--exclude-standard", "--", *TRACKED_BUILD_INPUTS,
    ], cwd=ROOT)
    paths = sorted(set(raw_paths.decode("utf8").split("\0")) - {""})
    hashes = {path: digest(ROOT / path) for path in paths if (ROOT / path).is_file()}
    return {"git_head": revision, "build_inputs_dirty": bool(changed), "build_input_count": len(hashes),
            "build_inputs_sha256": sha256(canonical(hashes).encode()).hexdigest()}


def frozen_scoring(source):
    names = {"canonical", "reject_duplicate_keys", "answer_packet", "validate_delivery", "judge"}
    modules = {node.name: node for node in ast.parse(source).body if isinstance(node, ast.FunctionDef)}
    return {name: sha256(ast.dump(modules[name]).encode()).hexdigest() for name in sorted(names)}


def frozen_arm_protocol(source):
    nodes = ast.parse(source).body
    arm = next(node for node in nodes if isinstance(node, ast.AsyncFunctionDef) and node.name == "run_arm")
    assignments = {"EXCLUDED_TOOLS", "start", "elapsed", "qualified"}
    calls = {"native_profile", "native_turn", "inspect", "audited_usage"}
    protocol = [
        node for node in [*nodes, *ast.walk(arm)]
        if (isinstance(node, ast.Assign) and any(isinstance(target, ast.Name) and target.id in assignments
                                                for target in node.targets))
        or (isinstance(node, ast.Call) and
            (isinstance(node.func, ast.Name) and node.func.id in calls
             or isinstance(node.func, ast.Attribute) and isinstance(node.func.value, ast.Name)
             and node.func.value.id == "config" and node.func.attr == "update"))
    ]
    return sha256(ast.dump(ast.Module(body=protocol, type_ignores=[])).encode()).hexdigest()


def read_original_design(path, expected_sha):
    if digest(path) != expected_sha:
        raise ValueError("original frozen design digest differs")
    design = read_json(path)
    revision = design["binary"]["git_head"]
    if design["schema"] != "agent.read-only-research.triad.v1" or not re.fullmatch(r"[0-9a-f]{40}", revision):
        raise ValueError("unrecognized original trial provenance")
    original_source = subprocess.check_output(["git", "show", f"{revision}:{TRIAL_SCRIPT}"], cwd=ROOT)
    if sha256(original_source).hexdigest() != design["inputs"][TRIAL_SCRIPT]:
        raise ValueError("original evaluator source differs from its frozen digest")
    return design, frozen_scoring(original_source), frozen_arm_protocol(original_source)


def verified_retest(candidate, original, original_sha, original_scoring, original_protocol):
    settings = candidate.keys() - {"binary", "inputs"}
    if original.keys() != candidate.keys() or any(candidate[key] != original[key] for key in settings):
        raise ValueError("retest changed the original cases, model, schedule, platform, or budgets")
    candidate_helpers = {key: value for key, value in candidate["inputs"].items() if key != TRIAL_SCRIPT}
    original_helpers = {key: value for key, value in original["inputs"].items() if key != TRIAL_SCRIPT}
    if candidate_helpers != original_helpers:
        raise ValueError("retest changed frozen fixture, transport, or scoring dependencies")
    current_source = Path(__file__).read_bytes()
    if frozen_scoring(current_source) != original_scoring:
        raise ValueError("retest changed frozen answer parsing or scoring")
    if frozen_arm_protocol(current_source) != original_protocol:
        raise ValueError("retest changed frozen native settings, delivery, timing, or metering")
    return {"original_design_sha256": original_sha, "original_binary_sha256": original["binary"]["sha256"],
            "scoring_ast_sha256": original_scoring, "arm_protocol_ast_sha256": original_protocol,
            "parent_scenario_verification": True}


def design_for(binary, build_revision, original_path=None, original_sha=None):
    cases = []
    for case in CASES:
        with TemporaryDirectory() as directory:
            project = Path(directory)
            case.seed(project)
            cases.append({"name": case.name, "instruction": case.instruction, "scope": case.scope,
                          "sources": project_snapshot(project),
                          "oracle_sha256": sha256(canonical(case.expected).encode()).hexdigest()})
    design = {
        "schema": "agent.read-only-research.triad.v1",
        "binary": {"label": build_revision, "sha256": digest(binary), **production_snapshot()},
        "inputs": evaluation_inputs(), "platform": sys.platform, "python": sys.version.split()[0],
        "supplier_model": MAGPIE, "max_requests_per_arm": REQUESTS, "max_requests_total": REQUESTS * len(schedule()),
        "input_reservation_per_arm": INPUT_BUDGET, "output_tokens_per_arm": OUTPUT_BUDGET,
        "provider_output_limit": OUTPUT_TOKENS, "task_timeout_seconds": TIMEOUT, "max_child_decisions": 5,
        "parent_context": "dynamic", "final_reviews": FINAL_REVIEWS, "schedule": schedule(), "cases": cases,
    }
    if original_path is not None:
        original, original_scoring, original_protocol = read_original_design(original_path, original_sha)
        design["retest"] = verified_retest(design, original, original_sha, original_scoring, original_protocol)
    return design


def freeze(binary, build_revision, output, original_path=None, original_sha=None):
    design = design_for(binary, build_revision, original_path, original_sha)
    output.mkdir(parents=True)
    if original_path is not None:
        original_body = original_path.read_bytes()
        if sha256(original_body).hexdigest() != original_sha:
            raise ValueError("original design changed during freeze")
        (output / "original-design.json").write_bytes(original_body)
    path = output / "design.json"
    atomic_json(path, design)
    print(f"{path} sha256={digest(path)}", flush=True)


def reject_duplicate_keys(pairs):
    result = {}
    for key, value in pairs:
        if key in result:
            raise ValueError("duplicate JSON property")
        result[key] = value
    return result


def answer_packet(text):
    text = text.strip()
    fence = re.fullmatch(r"```(?:json)?[ \t]*\r?\n(.+)\r?\n```", text, re.DOTALL | re.IGNORECASE)
    if fence:
        text = fence.group(1)
    packet = json.loads(text, object_pairs_hook=reject_duplicate_keys)
    if not isinstance(packet, dict) or set(packet) != {"cases"} or not isinstance(packet["cases"], list):
        raise ValueError("expected one cases list")
    rows = {}
    for row in packet["cases"]:
        if (not isinstance(row, dict) or set(row) != {"id", "result", "sources"}
                or not isinstance(row["id"], str) or row["id"] in rows
                or not isinstance(row["result"], dict) or not isinstance(row["sources"], list)
                or any(not isinstance(source, str) for source in row["sources"])
                or len(set(row["sources"])) != len(row["sources"])):
            raise ValueError("unexpected or repeated case result")
        canonical(row["result"])
        rows[row["id"]] = row
    return rows


def validate_delivery(rows, review, exit_code):
    if exit_code != 0:
        return "native_exit_unconfirmed"
    ready = [row for row in rows if row["kind"] == "session_ready"]
    starts = [row["value"] for row in rows if row["kind"] == "goal_started"]
    endings = [row for row in rows if row["kind"] == "session_end"]
    answer = review.get("answer") or {}
    position = answer.get("position") or {}
    if len(ready) != 1 or len(starts) != 1 or ready[0].get("resumed_from_checkpoint") is not False:
        return "fresh_task_unconfirmed"
    if not review.get("task_id") or review["task_id"] != starts[0].get("task_id"):
        return "task_identity_unconfirmed"
    if (len(endings) != 1 or endings[0].get("checkpoint_ok") is not True
            or endings[0].get("shutdown_ok") is not True
            or position.get("run_id") != ready[0]["snapshot"].get("run_id")
            or review.get("delivery") != "delivered" or answer.get("addresses_current_instruction") is not True):
        return "current_delivery_unconfirmed"
    for row in rows:
        if row["kind"] == "event":
            envelope = row["event"]
            event = envelope["event"]
            if (envelope["run_id"] == position.get("run_id") and envelope["seq"] == position.get("sequence")
                    and event["type"] == "runtime_commit_barrier" and event.get("kind") == "turn"):
                return "observed"
    return "delivery_commit_unconfirmed"


def judge(case, text):
    try:
        observed = answer_packet(text)
    except (TypeError, AttributeError, ValueError):
        return {"passed": False, "status": "result_format_unconfirmed", "scenarios": {}}
    rows = {}
    for name, (value, required) in case.expected.items():
        row = observed.get(name, {})
        paths = set(row.get("sources", []))
        rows[name] = {"result_exact": "result" in row and canonical(row["result"]) == canonical(value),
                      "missing_sources": sorted(set(required) - paths),
                      "unrecognized_sources": sorted(paths - set(case.scope))}
    extra = sorted(observed.keys() - case.expected.keys())
    return {"passed": not extra and all(row["result_exact"] and not row["missing_sources"]
                                       and not row["unrecognized_sources"] for row in rows.values()),
            "status": "scored", "unexpected_scenarios": extra, "scenarios": rows}


def native_committed_text(rows, review, instruction):
    """Recover the sole answer committed by this fresh, single-turn trial."""
    answer = review["answer"]
    position = answer["position"]
    turn_id, task_id = answer["turn_id"], review["task_id"]
    if (not all(isinstance(value, str) and value for value in (turn_id, task_id, position["run_id"]))
            or review.get("history") != "complete"):
        return None
    events = []
    for row in rows:
        if row["kind"] != "event":
            continue
        envelope = row["event"]
        seq = envelope["seq"]
        if envelope["run_id"] != position["run_id"] or type(seq) is not int:
            return None
        if envelope["event"]["type"] in {"model_delta", "model_retrying"}:
            if seq != len(events):
                return None
            continue
        if seq != len(events) + 1:
            return None
        events.append(envelope["event"])

    commits = [i for i, e in enumerate(events)
               if e["type"] == "runtime_commit_barrier" and e.get("kind") == "turn"]
    messages = [i for i, e in enumerate(events) if e["type"] == "assistant_message"]
    completed = [i for i, e in enumerate(events) if e["type"] == "turn_completed"]
    if len(commits) != 1 or len(messages) != 1 or len(completed) != 1:
        return None
    commit, message, end = commits[0], messages[0], completed[0]
    identity = events[commit].get("turn") or {}
    if (type(position["sequence"]) is not int or commit + 1 != position["sequence"]
            or message >= end or end + 1 != commit
            or identity.get("task_id") != task_id or identity.get("turn_id") != turn_id):
        return None

    # AssistantMessage does not carry a turn ID. Reconstruct the producer
    # from the last native dispatch and start, as the native review reader does.
    starts = [i for i, e in enumerate(events[:commit]) if e["type"] == "model_started"]
    dispatches = [i for i, e in enumerate(events[:commit]) if e["type"] == "model_dispatch_recorded_v1"]
    if not starts or not dispatches or not dispatches[-1] < starts[-1] < message:
        return None
    start, dispatch = events[starts[-1]], events[dispatches[-1]]
    context, directive = dispatch["context"], dispatch["directive"]
    if (not start.get("operation_id") or context["operation_id"] != start["operation_id"]
            or start["turn_id"] != turn_id or context["turn_id"] != turn_id
            or directive != answer.get("directive") or directive["task_id"] != task_id
            or directive["digest"] != sha256(instruction.encode("utf8")).hexdigest()):
        return None
    applied = [e for e in events[:dispatches[-1]]
               if e["type"] == "user_message_accepted" and e.get("lifecycle") == "applied"]
    if (len(applied) != 1 or not directive.get("input_id")
            or any(applied[0].get(key) != directive[key] for key in ("task_id", "input_id", "digest"))
            or applied[0].get("turn_id") != turn_id):
        return None
    text = events[message].get("content")
    return text if isinstance(text, str) and text.strip() else None


def score_native_delivery(case, rows, review, exit_code):
    """Run the frozen factual oracle only on a bound native answer."""
    try:
        delivery = validate_delivery(rows, review, exit_code)
        if delivery == "observed":
            text = native_committed_text(rows, review, case.instruction)
            if text is None:
                delivery = "native_answer_unconfirmed"
            elif text != review["answer"].get("text"):
                delivery = "native_answer_mismatch"
            else:
                return delivery, judge(case, text)
    except (AttributeError, KeyError, TypeError):
        delivery = "native_receipt_malformed"
    return delivery, {"passed": False, "status": delivery, "scenarios": {}}


def role_attribution(events, wire, marker_names=MARKERS):
    """Identify forwarded work only when final wire surface and native windows agree."""
    attempts = wire["attempts"]
    windows = [_supplier_attempt_windows(events, [attempt]) for attempt in attempts]
    claims = Counter(result[0][0] for result in windows if result)
    per_attempt = []
    for index, attempt in enumerate(attempts):
        markers = attempt.get("context_marker_presence", {})
        marks_known = set(markers) == set(marker_names)
        child_surface = markers.get("child_tool") is True or markers.get("child_tool_original") is True
        child = (markers.get("child_policy") is True and child_surface
                 and attempt.get("request_shape", {}).get("tool_count") == 1)
        ordinary = marks_known and markers.get("child_policy") is False and not child_surface
        observed = "child" if child else "parent" if ordinary else "unknown"
        operation = None
        window = windows[index]
        if window and claims[window[0][0]] == 1:
            operation = events[window[0][0]]["event"]["attempt"]["operation_id"]
        row = {
            "attempt": attempt["attempt"], "wire_role": observed,
            "role": observed if operation is not None else "unknown", "native_operation_id": operation,
            "handoff_on_wire": markers.get("handoff"),
        }
        if "scenario_review" in marker_names:
            row["scenario_review_on_wire"] = markers.get("scenario_review")
        per_attempt.append(row)
    counts = Counter(row["role"] for row in per_attempt)
    return {"status": "native_attempts_matched" if not counts["unknown"] else "native_attempts_partial",
            "counts": {role: counts[role] for role in ("parent", "child", "unknown")}, "attempts": per_attempt}


def adversarial_answer(case):
    packet = json.loads(case.sample_answer())
    missing = packet["cases"].pop()["id"]
    first = packet["cases"][0]
    entry = case.entry.split(": ", 1)[0]
    first["result"] = {}
    first["sources"].remove(entry)
    return json.dumps(packet, ensure_ascii=False), missing, entry


def native_review_confirmed(events, attempts, task_id, turn_id):
    """Legacy metric name for a review round delivered to and concluded by the parent."""
    if not task_id or not turn_id:
        return False
    current = [row["event"] for row in events if row["event"].get("turn_id") == turn_id]
    stops = [event.get("reason") for event in current
             if event["type"] == "autonomous_execution_stopped" and event.get("task_id") == task_id]
    delivered = {event["operation_id"] for event in current
                 if event["type"] == "review_input_delivery" and event.get("operation_id")
                 and event.get("scenario_review") in {"full", "compact"}}
    on_wire = {attempt["native_operation_id"] for attempt in attempts
               if attempt["role"] == "parent" and attempt.get("scenario_review_on_wire") is True}
    return stops == ["model_ready_for_review"] and bool(delivered) and delivered == on_wire


def scenario_review_scope(events, turn_id):
    if turn_id is None:
        return None
    return next((event["outcome"]["status"] for row in reversed(events)
                 if (event := row["event"])["type"] == "scenario_review_finished"
                 and event.get("turn_id") == turn_id), None)


def reviewed_fixture_answer(fixture):
    """Build the internal witness for a registered rehearsal fixture."""
    if callable(construct := getattr(fixture, "review_answer", None)):
        return construct()
    answer = json.loads(fixture.sample_answer())
    trace = {}
    for item in answer["cases"]:
        scenario = item["id"]
        result = item["result"]
        arguments = fixture.scenarios[scenario]
        steps = []
        fields = {}
        if "status" in result:
            branch = f"The dispatch rules returned {result['status']} for the requested user and event."
        elif "error" in result:
            branch = "item is known; island route is unavailable for this item"
        else:
            sku, count, _, _, _ = arguments
            unit_price, grams_each = {"cedar": (1250, 650), "alder": (995, 240)}[sku]
            subtotal = unit_price * count
            discount = result["discount"]
            net = subtotal - discount
            grams = grams_each * count
            kg = (grams + 999) // 1000
            free = result["shipping"] == 0
            island = result["zone"] == "island"
            unit_fee, fixed_fee = (125, 500) if island else (75, 300)
            steps = [
                ["subtotal", "mul", [unit_price, "i:/1"], subtotal],
                ["discount", "floor_div", ["s:subtotal", 10], discount] if result["rule"] == "member_bundle"
                else ["discount", "copy", [240], discount],
                ["net", "sub", ["s:subtotal", "s:discount"], net],
                ["grams", "mul", [grams_each, "i:/1"], grams],
                ["kg", "ceil_div", ["s:grams", 1000], kg],
            ]
            if free:
                steps.append(["shipping", "copy", [0], 0])
            else:
                steps.extend([
                    ["weight_fee", "mul", [unit_fee, "s:kg"], unit_fee * kg],
                    ["shipping", "add", [fixed_fee, "s:weight_fee"], result["shipping"]],
                ])
            steps.append(["total", "add", ["s:net", "s:shipping"], result["total"]])
            fields = {f"/{key}": f"s:{key}" for key in ("discount", "shipping", "total")}
            branch = "island shipping" if island else "metro free shipping" if free else "metro paid shipping"
        lines = [[path, 1, len(dedent(fixture.files[path]).lstrip("\n").splitlines())] for path in item["sources"]]
        trace[scenario] = {"input": arguments, "branch": branch, "lines": lines, "steps": steps, "fields": fields}
    answer["review"] = trace
    return json.dumps(answer)


def scripted_request_plan(case, arm, retest=False, *, reviewed_answer=None):
    entry = case.entry.split(": ", 1)[0]
    dependency = next(path for path in case.scope if path.split("/")[0] != entry.split("/")[0])
    child_paths = [entry, dependency] if arm != "single" else []
    plan = [("child", ("research_read", {"path": path, "start_line": 1, "line_count": 100}), None)
            for path in child_paths]
    if child_paths:
        plan.append(("child", None, f"Read {entry}:1 and {dependency}:1. Parent should verify every branch and calculation."))
    plan.extend(("parent", ("fs_read", {"path": path}), None) for path in case.scope)
    if retest:
        draft = adversarial_answer(case)[0]
        if arm == "sequential":
            plan.append(("parent", ("task_manage", {
                "base_anchor_revision": 0,
                "execution_disposition": {"kind": "ready_for_review", "reason": "Source inspection finished."},
                "final_answer": draft,
            }), None))
        else:
            plan.append(("parent", None, draft))
    # A stable candidate answer settles on the first ordinary delivery review.
    final = case.sample_answer()
    if retest:
        final = reviewed_fixture_answer(case) if reviewed_answer is None else reviewed_answer
    plan.extend(("parent", None, final) for _ in range(2))
    return plan


def wire_markers(retest):
    return {**MARKERS, "scenario_review": SCENARIO_REVIEW_MARKER} if retest else MARKERS


def assistant_draft_visible(messages, proposal):
    parsed = answer_packet(proposal)
    for message in messages:
        if message.get("role") != "assistant":
            continue
        bodies = [message.get("content")]
        for call in message.get("tool_calls") or []:
            function = call.get("function") or {}
            if function.get("name") in {"task_manage", "task.manage"}:
                arguments = json.loads(function["arguments"])
                bodies.append(arguments.get("final_answer"))
        for body in bodies:
            if isinstance(body, str):
                try:
                    if answer_packet(body) == parsed:
                        return True
                except ValueError:
                    pass
    return False


@contextmanager
def loopback(directory, identity, case, arm, retest=False, *, observer=None):
    plan = scripted_request_plan(case, arm, retest)
    revisions = project_snapshot(directory / "project")
    packets = []
    replies = {}

    def observe(mode, index, request):
        if observer is not None:
            observer(index, request)
        functions = sorted(tool["function"]["name"] for tool in request.get("tools", []))
        messages = request.get("messages", [])
        system = [str(item.get("content", "")) for item in messages if item.get("role") == "system"]
        user = [str(item.get("content", "")) for item in messages if item.get("role") == "user"]
        tool = [str(item.get("content", "")) for item in messages if item.get("role") == "tool"]
        advisory = [text for text in user if HANDOFF_MARKER in text]
        earlier = [text for text in user if OLDER_EVIDENCE_MARKER in text]

        def revisions_in(carriers):
            return sorted(path for path, revision in revisions.items()
                          if any(path in carrier and revision in carrier for carrier in carriers))

        packet = {
            "round": index + 1, "tools": functions, "child_policy": any(CHILD_MARKER in text for text in system),
            "handoff_user": bool(advisory), "handoff_verified_revisions": revisions_in(advisory),
            "handoff_system": any(HANDOFF_MARKER in text for text in system),
            "tool_messages": len(tool), "tool_verified_revisions": revisions_in(tool),
            "earlier_user_observation": bool(earlier), "earlier_verified_revisions": revisions_in(earlier),
        }
        if retest:
            reviews = [text for text in user if SCENARIO_REVIEW_MARKER in text]
            bad_proposal, missing, entry = adversarial_answer(case)
            findings = []
            current_sources = set()
            for review in reviews:
                try:
                    local_checks = json.loads(review.strip().rsplit("\n", 1)[-1])
                except ValueError:
                    continue
                if not isinstance(local_checks, dict):
                    continue
                if isinstance(local_checks.get("findings"), list):
                    findings.extend(row for row in local_checks["findings"] if isinstance(row, dict))
                if isinstance(local_checks.get("cited_source_states"), dict):
                    current_sources.update(path for path, state in local_checks["cited_source_states"].items()
                                           if state == "current_read")
            packet.update(scenario_review_user=bool(reviews),
                          scenario_review_system=any(SCENARIO_REVIEW_MARKER in text for text in system),
                          scenario_review_proposal_as_assistant=assistant_draft_visible(messages, bad_proposal),
                          scenario_review_current_sources=sorted(current_sources),
                          scenario_review_missing_id={"issue": "missing_id", "id": missing} in findings,
                          scenario_review_missing_entry={
                              "issue": "missing_entry_source", "id": next(iter(case.expected)), "path": entry,
                          } in findings)
        packets.append(packet)
        if index >= len(plan):
            replies[mode] = ([], "Unexpected request after the planned final answer.")
            return
        role, action, content = plan[index]
        packet["expected_role"] = role
        if retest and role == "parent":
            draft = action[1].get("final_answer") if action else content
            if draft is not None:
                packet["scripted_answer_sha256"] = sha256(draft.encode()).hexdigest()
        if action is not None:
            if action[0] == "research_read" and "research.read" in functions:
                action = ("research.read", action[1])
            replies[mode] = ([None] * index + [action], "")
        else:
            replies[mode] = ([], content)

    def usage(index, _request):
        usage = {"prompt_tokens": 150 + index, "completion_tokens": 25 + index}
        if index % 3 == 0:
            usage["opencode"] = {"billing_source": "loopback-meter", "allowance": "0.05"}
        elif index % 3 == 1:
            usage["opencode"] = {"billing_source": "loopback-meter"}
        else:
            usage["credit"] = "0"
        return usage

    with local_model(replies, inspect_request=observe, usage_for_request=usage) as (_, upstream):
        relay = CredentialRelay(
            upstream=upstream, credential="", model="local-model", allow_unauthenticated_loopback=True,
            max_requests=REQUESTS, max_body_bytes=192 * 1024, max_output_tokens=OUTPUT_TOKENS,
            max_input_tokens_total=INPUT_BUDGET, max_output_tokens_total=OUTPUT_BUDGET,
            max_consecutive_unknown_attempts=1, ledger_identity=identity,
            attempt_ledger_path=directory / "attempts.jsonl", request_context_markers=wire_markers(retest),
            trace_wire_prefix=True,
        )
        try:
            yield relay, {**relay_environment(relay), "OPENAI_MODEL": "local-model"}, packets
        finally:
            relay.close()
            relay.save_receipt(directory / "wire.json")
            write_json(directory / "loopback-packets.json", packets)


@contextmanager
def select_relay(mode, directory, identity, case, arm, retest=False):
    if mode == "loopback":
        with loopback(directory, identity, case, arm, retest) as relay:
            yield relay
    else:
        with magpie(directory, identity, request_context_markers=wire_markers(retest), request_budget=REQUESTS,
                    input_budget=INPUT_BUDGET, output_budget=OUTPUT_BUDGET) as relay:
            yield relay, relay_environment(relay), None


async def run_arm(binary, case, frozen_case, directory, identity, mode, arm, retest=False):
    directory.mkdir()
    project = directory / "project"
    project.mkdir()
    case.seed(project)
    before = project_snapshot(project)
    if before != frozen_case["sources"]:
        raise ValueError(f"source seed drift for {case.name}")
    operator = directory / "operator"
    operator.mkdir()
    environment = {"LOCALAPPDATA" if os.name == "nt" else "HOME": str(operator)}
    turn, review, native_error, review_error = {}, {}, None, None
    with select_relay(mode, directory, identity, case, arm, retest) as (relay, provider, packets):
        profile = native_profile(directory, project, relay.base_url, provider["OPENAI_MODEL"],
                                 extra_tools=("fs.read",))
        config = read_json(profile)
        config.update(max_decisions=REQUESTS, timeout_secs=TIMEOUT, final_reviews=FINAL_REVIEWS,
                      disabled_tools=EXCLUDED_TOOLS, shell_enabled=False, discover_project_recipes=False)
        write_json(profile, config)
        mode_env = {} if arm == "single" else {
            "FOCUS_AGENT_RESEARCH_MODE": arm, "FOCUS_AGENT_RESEARCH_PATHS": canonical(frozen_case["scope"]),
        }
        process_env = {**environment, **provider, **mode_env}
        start = monotonic()
        try:
            turn = await native_turn(
                binary, directory, project, profile, relay.token, "read-only-research",
                frozen_case["instruction"], lambda _tool, _arguments: False, process_env=process_env,
                timeout=TIMEOUT + 15,
            )
        except (AssertionError, asyncio.TimeoutError, OSError, ValueError, RuntimeError) as exc:
            native_error = type(exc).__name__
        elapsed = round(monotonic() - start, 3)
        try:
            review = await inspect(
                binary, project, profile, "--session=read-only-research", "--review", "--jsonl",
                process_env=process_env,
            )
            write_json(directory / "review.json", review)
        except (asyncio.TimeoutError, OSError, ValueError, RuntimeError) as exc:
            review_error = type(exc).__name__
    after = project_snapshot(project)
    changed = sorted(name for name in before.keys() | after.keys() if before.get(name) != after.get(name))
    rows = []
    if (directory / "native.jsonl").exists():
        try:
            rows = [json.loads(line) for line in (directory / "native.jsonl").read_text(encoding="utf8").splitlines()]
        except ValueError:
            native_error = "invalid_native_jsonl"
    events = [row["event"] for row in rows if row["kind"] == "event"]
    delivery, verdict = score_native_delivery(case, rows, review, turn.get("code"))
    qualified = delivery == "observed" and verdict["passed"] and not changed
    verdict.update(qualified=qualified, delivery=delivery, changed_sources=changed)
    write_json(directory / "judge.json", verdict)
    usage = audited_usage(directory, request_budget=REQUESTS)
    roles = role_attribution(events, read_json(directory / "wire.json"), wire_markers(retest))
    write_json(directory / "metering.json", {"usage": usage, "roles": roles})
    result = {
        "qualified": qualified, "delivery": delivery, "scenarios_passed": sum(
            row["result_exact"] and not row["missing_sources"] and not row["unrecognized_sources"]
            for row in verdict["scenarios"].values()),
        "scenarios_total": len(case.expected), "seconds": elapsed, "native_exit_code": turn.get("code"),
        "task_id": turn.get("task_id"), "denied_approvals": len(turn.get("approvals", [])),
        "native_error": native_error, "review_error": review_error, "changed_sources": changed,
        "usage": usage, "roles": roles,
    }
    if retest:
        result["research_stopped"] = [row["event"] for row in events if row["event"]["type"] == "research_stopped"]
        result["scenario_review_requests"] = sum(row.get("scenario_review_on_wire") is True
                                                 for row in roles["attempts"] if row["role"] == "parent")
        turn_id = (review.get("answer") or {}).get("turn_id")
        result["review_delivery_confirmed"] = native_review_confirmed(
            events, roles["attempts"], review.get("task_id"), turn_id)
        result["scenario_review_scope"] = scenario_review_scope(events, turn_id)
    if packets is not None:
        result["loopback_passed"] = loopback_ok(arm, result, packets, scripted_request_plan(case, arm, retest),
                                                case if retest else None)
    atomic_json(directory / "arm.json", result)
    return result


def loopback_ok(arm, result, packets, plan, case=None):
    possible_request_counts = {len(plan)} if case is None else {len(plan) - 1, len(plan)}
    if (not result["qualified"] or len(packets) not in possible_request_counts
            or result["usage"]["requests"] != len(packets)
            or not result["usage"]["usage_complete"] or result["usage"]["unresolved_usage"]
            or result["roles"]["counts"]["unknown"] or result["native_error"] or result["review_error"]):
        return False
    plan = plan[:len(packets)]
    role_counts = Counter(role for role, _, _ in plan)
    if result["roles"]["counts"]["child"] != role_counts["child"]:
        return False
    for packet, (role, _, _) in zip(packets, plan, strict=True):
        if role == "child":
            if (not packet["child_policy"] or len(packet["tools"]) != 1
                    or packet["tools"][0] not in {"research_read", "research.read"}
                    or packet["handoff_user"] or packet["handoff_system"]):
                return False
        elif (packet["child_policy"] or "research_read" in packet["tools"] or "research.read" in packet["tools"]
              or packet["handoff_system"]):
            return False
    parent_packets = [packet for packet, (role, _, _) in zip(packets, plan, strict=True) if role == "parent"]
    if case is not None:
        answer_packets = [packet for packet in parent_packets if "scripted_answer_sha256" in packet]
        if len(answer_packets) not in {2, 3}:
            return False
        proposal, *reviews = answer_packets
        rejected = sha256(adversarial_answer(case)[0].encode()).hexdigest()
        corrected = sha256(reviewed_fixture_answer(case).encode()).hexdigest()
        if (not result["review_delivery_confirmed"] or result["research_stopped"]
                or any(packet["scenario_review_system"] for packet in packets)
                or any(packet["scenario_review_user"] for packet in packets[:proposal["round"]])
                or proposal["scripted_answer_sha256"] != rejected
                or not reviews[0]["scenario_review_user"]
                or not reviews[0]["scenario_review_missing_id"]
                or not reviews[0]["scenario_review_missing_entry"]
                or reviews[0]["scenario_review_current_sources"] != case.scope
                or any(packet["scenario_review_proposal_as_assistant"] for packet in reviews)
                or result["scenario_review_requests"] < 1
                or any(packet["scripted_answer_sha256"] != corrected for packet in reviews)):
            return False
    if arm == "single":
        return not any(packet["handoff_user"] for packet in parent_packets)
    first, second = [action[1]["path"] for role, action, _ in plan if role == "child" and action]
    sources = sorted([first, second])
    if (packets[0]["tool_messages"] != 0 or packets[1]["tool_verified_revisions"] != [first]
            or not all(packet["handoff_user"] and packet["handoff_verified_revisions"] == sources
                       for packet in parent_packets)):
        return False
    third = packets[2]
    if arm == "sequential":
        return (third["tool_messages"] == 2 and third["tool_verified_revisions"] == sources
                and not third["earlier_user_observation"])
    return (third["tool_messages"] == 1 and third["tool_verified_revisions"] == [second]
            and third["earlier_verified_revisions"] == [first])


def aggregate(rows):
    comparison = {}
    for arm in ARMS:
        group = [row for row in rows if row["arm"] == arm]
        routes = {}
        roles = Counter()
        for row in group:
            roles.update(row["roles"]["counts"])
            for route, coverage in row["usage"]["deduction_disclosure"]["by_route"].items():
                item = routes.setdefault(route, {"requests": 0, "amount_reported": 0, "amount_missing": 0,
                                                 "reported_amounts": {}, "meter_receipts": {}})
                item["requests"] += coverage["settled_requests"]
                item["amount_reported"] += coverage["amount_reported"]
                item["amount_missing"] += coverage["amount_missing"]
                observed = row["usage"]["routes"][route]
                for meter in METERS:
                    if meter in observed:
                        item["reported_amounts"][meter] = (
                            item["reported_amounts"].get(meter, Decimal(0)) + Decimal(observed[meter]))
                        item["meter_receipts"][meter] = item["meter_receipts"].get(meter, 0) + observed[meter + "_receipts"]
        for item in routes.values():
            item["reported_amounts"] = {key: str(value) for key, value in item["reported_amounts"].items()}
        unresolved = sum(row["usage"]["unresolved_usage"] for row in group)
        qualified = sum(row["qualified"] for row in group)
        comparison[arm] = {
            "qualified": qualified, "total": len(group), "qualified_rate": qualified / len(group),
            "median_seconds": round(median(row["seconds"] for row in group), 3),
            "total_seconds": round(sum(row["seconds"] for row in group), 3),
            "requests": sum(row["usage"]["requests"] for row in group),
            "roles": dict(roles), "unresolved_usage": unresolved,
            "deductions_unknown_requests": unresolved + sum(item["amount_missing"] for item in routes.values()),
            "deductions_by_route": routes,
        }
    return comparison


async def execute(binary, design_path, expected_sha, output, mode, offline_summary, authorized_max_requests):
    actual_sha = digest(design_path)
    design = read_json(design_path)
    retest = design.get("retest")
    original_path = design_path.with_name("original-design.json") if retest else None
    original_sha = retest["original_design_sha256"] if retest else None
    if expected_sha != actual_sha or design != design_for(binary, design["binary"]["label"],
                                                           original_path, original_sha):
        raise ValueError("design digest, binary, production source, or evaluation inputs drifted")
    if mode == "magpie":
        prior = read_json(offline_summary)
        if (prior.get("design_sha256") != actual_sha or prior.get("mode") != "loopback"
                or prior.get("preflight_passed") is not True
                or [row.get("loopback_passed") for row in prior.get("arms", [])] != [True] * len(schedule())):
            raise ValueError("the identical frozen design requires a passing loopback rehearsal")
        if authorized_max_requests != design["max_requests_total"]:
            raise ValueError("explicit authorization matching the frozen physical forward maximum is required")
    output.mkdir(parents=True)
    (output / "design.json").write_bytes(design_path.read_bytes())
    if original_path is not None:
        (output / "original-design.json").write_bytes(original_path.read_bytes())
    admission = {"mode": mode, "design_sha256": actual_sha,
                 "physical_forward_maximum": design["max_requests_total"], "directory": str(output)}
    if mode == "magpie":
        # A repeated launch cannot spend the same authorized allocation twice.
        with (design_path.parent / "magpie-claim.json").open("x", encoding="utf8") as claim:
            json.dump(admission, claim, ensure_ascii=False)
            claim.write("\n")
            claim.flush()
            os.fsync(claim.fileno())
    atomic_json(output / "admission.json", admission)
    rows = []
    cases = {case.name: case for case in CASES}
    frozen = {case["name"]: case for case in design["cases"]}
    for index, entry in enumerate(design["schedule"], 1):
        name, arm = entry["case"], entry["arm"]
        print(f"{mode} {index}/{len(schedule())} {name}/{arm}", flush=True)
        result = await run_arm(binary, cases[name], frozen[name], output / f"{name}-{arm}",
                               f"read-only-research-{mode}-{actual_sha[:12]}-{output.name}-{index}",
                               mode, arm, bool(retest))
        rows.append({**entry, **result})
        atomic_json(output / "progress.json", {"arms": rows})
        print(f"  qualified={result['qualified']} seconds={result['seconds']} requests={result['usage']['requests']}",
              flush=True)
    preflight_passed = mode == "loopback" and all(row["loopback_passed"] for row in rows)
    summary = {"schema": design["schema"], "mode": mode, "design_sha256": actual_sha,
               "preflight_passed": preflight_passed, "comparison": aggregate(rows), "arms": rows}
    atomic_json(output / "summary.json", summary)
    return 0 if mode == "magpie" or preflight_passed else 1


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="action", required=True)
    freezing, running = commands.add_parser("freeze"), commands.add_parser("run")
    for command in (freezing, running):
        command.add_argument("--binary", type=Path, required=True)
        command.add_argument("--output", type=Path, required=True)
    freezing.add_argument("--build-revision", required=True)
    freezing.add_argument("--original-design", type=Path)
    freezing.add_argument("--original-design-sha256")
    running.add_argument("--design", type=Path, required=True)
    running.add_argument("--design-sha256", required=True)
    running.add_argument("--mode", choices=("loopback", "magpie"), default="loopback")
    running.add_argument("--offline-summary", type=Path)
    running.add_argument("--authorized-max-requests", type=int)
    args = parser.parse_args()
    binary, output = args.binary.resolve(strict=True), args.output.resolve()
    if args.action == "freeze":
        if (args.original_design is None) != (args.original_design_sha256 is None):
            parser.error("--original-design and --original-design-sha256 must be used together")
        freeze(binary, args.build_revision, output, args.original_design, args.original_design_sha256)
        return 0
    if args.mode == "magpie" and args.offline_summary is None:
        parser.error("magpie mode requires --offline-summary")
    return asyncio.run(execute(binary, args.design.resolve(strict=True), args.design_sha256, output,
                               args.mode, args.offline_summary, args.authorized_max_requests))


if __name__ == "__main__":
    sys.exit(main())
