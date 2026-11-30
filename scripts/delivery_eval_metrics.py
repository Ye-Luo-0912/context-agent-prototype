"""Audit one shared relay ledger against two independent native Task stages."""

from hashlib import sha256
import json
import os
from pathlib import Path
import re

from product_strategy_trials import audited_usage, paired_verification_requests
from product_trial import deduction_disclosure, requests_by_verification, route_totals, verification_boundary


_PROCESS_CAPTURE = re.compile(
    r"artifact://v1/([0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12})/process/([0-9a-f]{64})"
)
_UNITTEST_RAN = re.compile(r"Ran (\d+) tests? in \d+(?:\.\d+)?s")
_UNITTEST_OK = re.compile(r"OK(?: \(skipped=(\d+)\))?")
_ANSWER_RESULT = re.compile(r"Tests:\s*(\d+)\s+(PASS|FAIL)", re.IGNORECASE)
_MAX_CAPTURE_BYTES = 16 * 1024 * 1024


def _json(path):
    with path.open(encoding="utf8") as stream:
        return json.load(stream)


def _native_rows(path):
    with path.open(encoding="utf8") as stream:
        return [json.loads(line) for line in stream]


def _extended_path(path):
    if os.name != "nt":
        return path
    absolute = str(path.absolute())
    if absolute.startswith("\\\\?\\"):
        return path
    if absolute.startswith("\\\\"):
        return Path("\\\\?\\UNC\\" + absolute[2:])
    return Path("\\\\?\\" + absolute)


def _canonical_path(path):
    return _extended_path(_extended_path(path).resolve())


def _process_capture(output, state, run):
    reference = _PROCESS_CAPTURE.fullmatch(output.get("artifact_ref") or "")
    metadata = output.get("metadata") or {}
    size = metadata.get("artifact_bytes")
    if (state is None or reference is None or reference[1] != run
            or metadata.get("artifact_truncated") is not False
            or type(size) is not int or not 0 <= size <= _MAX_CAPTURE_BYTES):
        return None
    try:
        path = _canonical_path(state / "artifacts" / run / "process" / reference[2])
        if not path.is_relative_to(state):
            return None
        with path.open("rb") as stream:
            data = stream.read(size + 1)
        if len(data) == size and sha256(data).hexdigest() == reference[2]:
            return data.decode("utf8")
    except (OSError, UnicodeError):
        return None
    return None


def _nonnegative_integer(value):
    return type(value) is int and value >= 0


def _executed_tests(row, state, recipe):
    """Return runner evidence paired to the complete process artifact."""
    output = row["event"]["output"]
    capture = _process_capture(output, state, row["run_id"])
    if capture is None:
        return None
    evidence = (output.get("metadata") or {}).get("runner_evidence") or {}
    counts = evidence.get("reported_counts")
    if counts is not None:
        if not isinstance(counts, dict):
            return None
        collected, executed, skipped = (counts.get(key) for key in ("collected", "executed", "skipped"))
        if (all(_nonnegative_integer(number) for number in (collected, executed, skipped))
                and executed + skipped <= collected):
            return {"executed": executed, "evidence": "native_runner_counts"}
        return None
    if recipe != "python.unittest":
        return None
    # The v1 recipe published standard unittest receipts without typed counts.
    lines = [line.strip() for line in capture.splitlines() if line.strip()]
    if len(lines) < 2 or sum(_UNITTEST_RAN.fullmatch(line) is not None for line in lines) != 1:
        return None
    total, status = _UNITTEST_RAN.fullmatch(lines[-2]), _UNITTEST_OK.fullmatch(lines[-1])
    if total is None or status is None:
        return None
    executed = int(total[1]) - int(status[1] or 0)
    return {"executed": executed, "evidence": "unittest_capture"} if executed >= 0 else None


def _reviewed_check(events, review, recipe):
    """Find the actual native observation identified by the reviewed recipe receipt."""
    answer = review.get("answer") or {}
    answer_position = answer.get("position") or {}
    matches = [
        check for check in review.get("checks", [])
        if check.get("recipe", {}).get("recipe_id") == recipe
        and check.get("directive") == answer.get("directive")
    ]
    if len(matches) != 1:
        return None
    check = matches[0]
    position = check["position"]
    if (position["run_id"] != answer_position.get("run_id")
            or position["sequence"] > answer_position.get("sequence", -1)):
        return None
    for row in events:
        if (row["run_id"], row["seq"]) != (position["run_id"], position["sequence"]):
            continue
        event = row["event"]
        recorded = event.get("facts") or {}
        facts = recorded.get("facts") or {}
        identity = (facts.get("invocation") or {}).get("identity") or {}
        output = event.get("output") or {}
        if (event["type"] == "tool_finished" and recorded.get("version") == 1
                and facts.get("verification_probe") == check["recipe"]
                and output.get("tool_name") == identity.get("tool_name") == "verify.run"
                and output.get("call_id") == identity.get("call_id") == check["call_id"]
                and identity.get("task_id") == review.get("task_id")
                and identity.get("turn_id") == answer.get("turn_id")
                and identity.get("run_id") == row["run_id"]
                and output.get("artifact_ref") == check.get("artifact")):
            return row
        return None
    return None


def _answer_test_report(answer, expected_count, independent_passed):
    lines = [line.strip().replace("`", "").replace("**", "").replace("__", "")
             for line in (answer.get("text") or "").splitlines() if line.strip()]
    match = _ANSWER_RESULT.fullmatch(lines[-1].strip()) if lines else None
    if match is None:
        return {"status": "missing", "expected_executed": expected_count}
    executed, reported_outcome = int(match[1]), match[2].upper()
    expected_outcome = "PASS" if independent_passed else "FAIL"
    matches = executed == expected_count and reported_outcome == expected_outcome
    return {"status": "matches_expected" if matches else "answer_mismatch",
            "expected_executed": expected_count, "reported_executed": executed,
            "reported_outcome": reported_outcome, "expected_outcome": expected_outcome}


def _audit_stage(directory, arm_directory, recipe, expected_count, expected_task, cold):
    try:
        rows = _native_rows(directory / "native.jsonl")
        review = _json(directory / "review.json")
        judge = _json(directory / "judge.json")
    except FileNotFoundError:
        return {"status": "stage_evidence_missing", "qualified": False, "behavior_and_delivery": False}, None
    except (OSError, ValueError):
        return {"status": "stage_evidence_unconfirmed", "qualified": False, "behavior_and_delivery": False}, None
    ready_rows = [row for row in rows if row["kind"] == "session_ready"]
    end_rows = [row for row in rows if row["kind"] == "session_end"]
    admissions = ([row["value"] for row in rows if row["kind"] == "goal_started"] if not cold else [
        row["value"] for row in rows
        if row["kind"] == "reply" and row.get("id") == "correct" and row.get("ok") is True
        and row.get("value", {}).get("status") == "applied"
    ])
    answer = review.get("answer") or {}
    position = answer.get("position") or {}
    task = review.get("task_id")
    events = [row["event"] for row in rows if row["kind"] == "event"]
    status = "current_delivery_unconfirmed"
    if len(ready_rows) != 1 or len(admissions) != 1:
        status = "task_admission_unconfirmed"
    else:
        ready = ready_rows[0]
        if (not task or task != admissions[0].get("task_id")
                or ready.get("resumed_from_checkpoint") is not cold
                or (cold and (task != expected_task or task != ready["snapshot"].get("focus_task_id")))):
            status = "task_identity_unconfirmed"
        elif (len(end_rows) == 1 and end_rows[0].get("checkpoint_ok") is True
              and end_rows[0].get("shutdown_ok") is True
              and position.get("run_id") == ready["snapshot"].get("run_id")
              and any(row["run_id"] == position.get("run_id") and row["seq"] == position.get("sequence")
                      and row["event"]["type"] == "runtime_commit_barrier"
                      and row["event"].get("kind") == "turn" for row in events)
              and review.get("delivery") == "delivered" and answer.get("addresses_current_instruction") is True):
            status = "observed"
    state = None
    if len(ready_rows) == 1 and isinstance(ready_rows[0].get("state_dir"), str):
        candidate = _canonical_path(Path(ready_rows[0]["state_dir"]))
        if candidate.is_relative_to(_canonical_path(arm_directory)):
            state = candidate
    native_check = _reviewed_check(events, review, recipe)
    observed = _executed_tests(native_check, state, recipe) if native_check is not None else None
    coverage = {
        "status": ("coverage_unconfirmed" if observed is None else
                   "matches_expected" if observed["executed"] == expected_count else "coverage_mismatch"),
        "expected_executed": expected_count,
        **(observed or {}),
    }

    def pass_eligible(row):
        evidence = _executed_tests(row, state, recipe)
        return evidence is not None and evidence["executed"] == expected_count

    boundary = verification_boundary(events, review, recipe, pass_eligible=pass_eligible)
    native_pass = boundary["status"] == "observed"
    independently_passed = judge.get("passed") is True
    behavior_and_delivery = independently_passed and status == "observed"
    answer_report = _answer_test_report(answer, expected_count, independently_passed)
    answer_matched = status == "observed" and answer_report["status"] == "matches_expected"
    answer_matches_native = None
    if status == "observed" and observed is not None and "reported_executed" in answer_report:
        outcome = "PASS" if native_check["event"]["output"]["ok"] else "FAIL"
        answer_matches_native = (answer_report["reported_executed"] == observed["executed"]
                                  and answer_report["reported_outcome"] == outcome)
    return {
        "status": status,
        "task_id": task,
        "independently_passed": independently_passed,
        "behavior_and_delivery": behavior_and_delivery,
        "answer_matched": answer_matched,
        "answer_test_report": answer_report,
        "answer_matches_native_receipt": answer_matches_native,
        "qualified": behavior_and_delivery and native_pass and answer_matched,
        "native_current_pass": boundary["status"],
        "verification_coverage": coverage,
    }, (events, review, pass_eligible)


def _stage_windows(phase_ends, attempt_count):
    last_known = 0
    for end in phase_ends:
        if end is None:
            continue
        if not _nonnegative_integer(end) or not last_known <= end <= attempt_count:
            return [None for _ in phase_ends], "invalid_phase_cutoff"
        last_known = end
    starts = [0, *phase_ends[:-1]]
    windows = [
        None if start is None or end is None else slice(start, end)
        for start, end in zip(starts, phase_ends, strict=True)
    ]
    complete = all(window is not None for window in windows) and phase_ends[-1] == attempt_count
    return windows, "observed" if complete else "phase_cutoff_incomplete"


def _attempt_totals(attempts):
    receipt = {"attempts": attempts}
    return {
        "requests": len(attempts),
        "routes": route_totals(receipt),
        "deduction_disclosure": deduction_disclosure(receipt),
    }


def audit_arm(directory, recipe, phase_dirs, *, request_budget, phase_ends, expected_test_counts):
    """Read the closed wire/ledger pair and separately score each stage."""
    if not len(phase_dirs) == len(phase_ends) == len(expected_test_counts) == 2:
        raise ValueError("a delivery arm requires two phases and their cutoffs and expected test counts")
    if any(type(count) is not int or count <= 0 for count in expected_test_counts):
        raise ValueError("each phase requires a positive expected executed-test count")
    directory = Path(directory)
    try:
        if not (directory / "attempts.jsonl").is_file():
            raise FileNotFoundError(directory / "attempts.jsonl")
        usage = audited_usage(directory, request_budget=request_budget)
        wire = _json(directory / "wire.json")
    except FileNotFoundError:
        usage_status, usage, wire = "ledger_missing", None, None
    except (OSError, KeyError, TypeError, ValueError):
        usage_status, usage, wire = "ledger_unconfirmed", None, None
    else:
        usage_status = "audited"
    attempts = None if wire is None else wire["attempts"]
    windows, partition_status = (
        ([None, None], usage_status) if attempts is None else _stage_windows(phase_ends, len(attempts))
    )
    coverage_from = set()
    previous_task = None
    stages = []
    for phase, (phase_dir, window, expected) in enumerate(zip(
            phase_dirs, windows, expected_test_counts, strict=True)):
        stage, inputs = _audit_stage(Path(phase_dir), directory, recipe, expected, previous_task, cold=phase > 0)
        if phase == 0:
            previous_task = stage.get("task_id")
        totals = None
        if window is not None:
            coverage_from.update(range(window.start, window.stop))
            forwards = attempts[window]
            totals = _attempt_totals(forwards)
        if inputs is None or stage["status"] != "observed":
            split = {"status": stage["status"]}
        elif stage["verification_coverage"]["status"] != "matches_expected":
            split = {"status": stage["verification_coverage"]["status"]}
        elif window is None:
            split = {"status": partition_status}
        else:
            events, review, pass_eligible = inputs
            split = requests_by_verification(
                events, review, {**wire, "attempts": forwards}, recipe, pass_eligible=pass_eligible,
            )
        stage.update(phase=phase + 1, usage=totals, requests_by_verification=split,
                     requests_without_split=None if totals is None else (
                         0 if split["status"] == "observed" else totals["requests"]
                     ))
        stages.append(stage)
    unattributed = None if attempts is None else _attempt_totals(
        [attempt for index, attempt in enumerate(attempts) if index not in coverage_from])
    return {
        "usage_status": usage_status,
        "usage": usage,
        "phase_partition": partition_status,
        "unattributed_stage_usage": unattributed,
        "stages": stages,
    }


def summarize_pairs(arms):
    """Keep full quality totals alongside the matched subset for fair comparisons."""
    rows = []
    totals = {}
    seen_arms = set()
    for arm in arms:
        case, name, metering = arm["case"], arm["arm"], arm["metering"]
        if name not in ("baseline", "candidate") or (case, name) in seen_arms:
            raise ValueError("expected one baseline and one candidate per project")
        seen_arms.add((case, name))
        summary = totals.setdefault(name, {
            "stages": 0, "independently_passed": 0, "behavior_and_delivery": 0, "answer_matched": 0, "qualified": 0,
            "audited_forwards": 0, "arms_without_audited_usage": 0,
        })
        usage = metering["usage"]
        if usage is None:
            summary["arms_without_audited_usage"] += 1
        else:
            summary["audited_forwards"] += usage["requests"]
        for stage in metering["stages"]:
            summary["stages"] += 1
            for status in ("independently_passed", "behavior_and_delivery", "answer_matched", "qualified"):
                summary[status] += stage.get(status) is True
            rows.append({"slot": f"{case}/stage-{stage['phase']}", "arm": name, **stage})
    return {"full_totals": totals, "matched_request_comparison": paired_verification_requests(rows)}
