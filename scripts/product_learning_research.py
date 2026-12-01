"""Read-only, evidence-bound intake for the frozen research triad fixtures."""

from hashlib import sha256
import json
from pathlib import Path
from textwrap import dedent

from product_strategy_trials import audited_usage
from subagent_research_trial import (
    CASES,
    REQUESTS,
    answer_packet,
    canonical,
    native_review_confirmed,
    reject_duplicate_keys,
    role_attribution,
    schedule,
    scenario_review_scope,
    score_native_delivery,
    wire_markers,
)


SCHEMA = "agent.read-only-research.triad.v1"
HOLDOUT_SCHEMA = "agent.read-only-research.holdout.v1"
SCHEMAS = {SCHEMA, HOLDOUT_SCHEMA}
MAX_RECEIPT_BYTES = 16 * 1024 * 1024
MAX_PROJECT_FILES = 128
MAX_PROJECT_ENTRIES = 256
TURN_ONLY_REVIEW_EVENTS = {"scenario_review_scheduled", "review_input_delivery", "scenario_review_checked"}
REVIEW_INCIDENTS = {
    "dispatched_unconfirmed": ("research_review_unconfirmed", "workflow"),
    "input_omitted": ("research_review_input_omitted", "workflow"),
    "delivery_unconfirmed": ("research_review_delivery_unconfirmed", "operator"),
}


def archive_path(root, relative):
    path = root / relative
    resolved = path.resolve(strict=True)
    if resolved != path or not resolved.is_relative_to(root) or resolved == root:
        raise ValueError("research archive entry leaves its recorded path")
    return resolved


def archive_bytes(root, relative, *, limit=MAX_RECEIPT_BYTES):
    path = archive_path(root, relative)
    if not path.is_file():
        raise ValueError("research archive entry is not a regular file")
    with path.open("rb") as source:
        data = source.read(limit + 1)
    if len(data) > limit:
        raise ValueError("research archive entry exceeds its intake bound")
    return data


def decode(data):
    return json.loads(data, object_pairs_hook=reject_duplicate_keys)


def source_digests(root, arm):
    project = archive_path(root, f"{arm}/project")
    digests = {}
    for count, entry in enumerate(project.rglob("*"), 1):
        if count > MAX_PROJECT_ENTRIES:
            raise ValueError("research project has too many archived entries")
        path = archive_path(root, entry.relative_to(root))
        if path.is_file():
            if len(digests) >= MAX_PROJECT_FILES:
                raise ValueError("research project has too many archived files")
            digests[path.relative_to(project).as_posix()] = sha256(
                archive_bytes(root, entry.relative_to(root), limit=512 * 1024)
            ).hexdigest()
    return digests


def attributed_turn_events(rows, task_id, instruction):
    """Keep terminal diagnoses only from the uniquely identified native turn."""
    expected = sha256(instruction.encode("utf8")).hexdigest()
    ready = [row for row in rows if row["kind"] == "session_ready"]
    if len(ready) != 1 or ready[0].get("resumed_from_checkpoint") is not False:
        return []
    run = ready[0]["snapshot"]["run_id"]
    events = []
    for row in rows:
        if row["kind"] != "event":
            continue
        env = row["event"]
        if env["run_id"] != run or type(env["seq"]) is not int:
            return []
        event = env["event"]
        if event["type"] in {"model_delta", "model_retrying"}:
            if env["seq"] != len(events):
                return []
            continue
        if env["seq"] != len(events) + 1:
            return []
        events.append(event)
    applied = [event for event in events
               if event["type"] == "user_message_accepted" and event.get("lifecycle") == "applied"]
    if (not task_id or len(applied) != 1 or applied[0].get("task_id") != task_id
            or applied[0].get("digest") != expected or not applied[0].get("turn_id")):
        return []
    turn_id = applied[0]["turn_id"]
    current = []
    for event in events:
        if event["type"] == "model_attempt":
            identity = event["attempt"]
            if identity.get("turn_id") == turn_id and identity.get("task_id") == task_id:
                current.append(event)
        elif event.get("turn_id") == turn_id and (
            event.get("task_id") == task_id
            or ("task_id" not in event and event["type"] in TURN_ONLY_REVIEW_EVENTS)
        ):
            current.append(event)
    return current


def reported_output_overruns(current_operations, attempts, wire):
    for attempt, receipt in zip(attempts, wire["attempts"], strict=True):
        reserved = receipt.get("output_tokens_reservation")
        if (attempt["role"] in {"child", "parent"} and attempt["native_operation_id"] in current_operations
                and receipt["state"] == "completed"
                and receipt.get("reported_output_limit_exceeded") is True
                and type(reserved) is int and reserved > 0):
            reported = receipt["usage"]["completion_tokens"]
            if type(reported) is int and reported > reserved:
                yield attempt, reserved, reported


def review_stage(current, attempts, confirmed):
    """Attribute dispatch and checks to their scheduled round in native order."""
    terminal = {event["reason"] for event in current if event["type"] == "autonomous_execution_stopped"}
    review_terminals = sorted({"final_review_limit", "scenario_review_input_budget"} & terminal)
    on_wire = {attempt["native_operation_id"] for attempt in attempts
               if attempt["role"] == "parent" and attempt.get("scenario_review_on_wire") is True}
    rounds = []
    for event in current:
        kind = event["type"]
        if kind == "scenario_review_scheduled":
            rounds.append({"stage": "delivery_unconfirmed", "deliveries": []})
        elif kind == "review_input_delivery" and event.get("scenario_review") in {"full", "compact", "omitted_input_budget"}:
            if not rounds:
                # Older exports can contain a dispatch without the schedule event.
                rounds.append({"stage": "delivery_unconfirmed", "deliveries": []})
            operation = event.get("operation_id")
            projection = event["scenario_review"]
            if projection == "omitted_input_budget":
                delivery = "input_omitted" if operation is None else "delivery_unconfirmed"
            else:
                delivery = "dispatched_unconfirmed" if operation in on_wire else "delivery_unconfirmed"
            rounds[-1]["deliveries"].append({"projection": projection, "operation_id": operation, "stage": delivery})
            rounds[-1]["stage"] = delivery
        elif (kind == "scenario_review_checked" and event.get("after_review") is True and rounds
              and rounds[-1]["stage"] == "dispatched_unconfirmed"):
            counts = event.get("findings", {}).values()
            rounds[-1]["remaining_checks"] = sum(count for count in counts if type(count) is int and count > 0)

    outcome = next((event["outcome"]["status"] for event in reversed(current)
                    if event["type"] == "scenario_review_finished"), "confirmed")
    if confirmed and outcome in {"confirmed", "evidence_checked"}:
        if rounds and rounds[-1]["stage"] == "dispatched_unconfirmed":
            rounds[-1]["stage"] = outcome
        return outcome, [], rounds
    if not current:
        return "unknown", [], rounds
    if rounds:
        return rounds[-1]["stage"], review_terminals, rounds
    if review_terminals:
        return "delivery_unconfirmed", review_terminals, rounds
    return "not_started", [], rounds


def decision_limit_observation(current, attempts, settled_children):
    limit = next((idx for idx, event in enumerate(current) if event["type"] == "research_stopped"
                  and event.get("reason", {}).get("kind") == "child_decision_limit"), None)
    if limit is None:
        return None
    stop = current[limit]
    handoffs = {event["operation_id"]: event["research_handoff"] for event in current[limit + 1:]
                if event["type"] == "review_input_delivery" and event.get("operation_id")
                and event.get("research_handoff") in {"full", "compact"}}
    delivered = [handoffs[attempt["native_operation_id"]] for attempt in attempts
                 if attempt["role"] == "parent" and attempt.get("handoff_on_wire") is True
                 and attempt["native_operation_id"] in handoffs]
    return {
        "child_decisions": stop["child_decisions"],
        "usage_confirmed_stop": stop.get("operation_id") in settled_children,
        "child_requests": sum(attempt["role"] == "child" for attempt in attempts),
        "verified_compact_requests": delivered.count("compact"),
        "verified_full_requests": delivered.count("full"),
    }


def read_research_archive(root, design, incident):
    """Export facts and fingerprints. The original answer, sources and oracle stay local."""
    root = Path(root).resolve(strict=True)
    try:
        return _read_research_archive(root, design, incident)
    except (AttributeError, KeyError, OSError, TypeError) as error:
        raise ValueError("research archive metadata is missing or malformed") from error


def _read_research_archive(root, design, incident):
    design_bytes = archive_bytes(root, "design.json")
    summary_bytes = archive_bytes(root, "summary.json")
    admission_bytes = archive_bytes(root, "admission.json")
    summary, admission = decode(summary_bytes), decode(admission_bytes)
    design_sha = sha256(design_bytes).hexdigest()
    schema = design.get("schema")
    if schema == HOLDOUT_SCHEMA:
        from subagent_research_holdout_trial import MAX_REPETITIONS, case_spec, run_path, schedule as repeated
        from subagent_research_holdouts import HOLDOUTS

        count = design["repetitions"]
        if type(count) is not int or not 1 <= count <= MAX_REPETITIONS or design["scenario_review"] is not True:
            raise ValueError("invalid research archive repetition or review configuration")
        expected_schedule = repeated(count)
        cases = {case.name: case for case in HOLDOUTS}
        if design["cases"] != [case_spec(case) for case in HOLDOUTS]:
            raise ValueError("research holdout fixture or oracle has changed")
    else:
        expected_schedule = schedule()
        cases = {case.name: case for case in CASES}
        run_path = ordinary_run_path

    if (decode(design_bytes) != design or schema not in SCHEMAS
            or summary["schema"] != schema or summary["mode"] != "magpie"
            or admission["mode"] != summary["mode"]
            or summary["design_sha256"] != design_sha or admission["design_sha256"] != design_sha
            or type(design["max_requests_per_arm"]) is not int or design["max_requests_per_arm"] != REQUESTS
            or design["max_requests_total"] != REQUESTS * len(expected_schedule)
            or admission["physical_forward_maximum"] != design["max_requests_total"]):
        raise ValueError("research archive design or physical admission differs from its receipt")
    identity_keys = ("case", "arm", "repetition") if schema == HOLDOUT_SCHEMA else ("case", "arm")
    if (design["schedule"] != expected_schedule
            or [{key: row[key] for key in identity_keys} for row in summary["arms"]] != expected_schedule):
        raise ValueError("research archive schedule is incomplete or duplicated")

    if sorted(row["name"] for row in design["cases"]) != sorted(cases):
        raise ValueError("research archive has an unregistered fixture")
    specs = {row["name"]: row for row in design["cases"]}
    for name, case in cases.items():
        spec = specs[name]
        expected_sources = {path: sha256(dedent(body).lstrip("\n").encode("utf8")).hexdigest()
                            for path, body in case.files.items()}
        if (spec["scope"] != case.scope or spec["sources"] != expected_sources
                or spec["instruction"] != case.instruction
                or spec["oracle_sha256"] != sha256(canonical(case.expected).encode()).hexdigest()):
            raise ValueError("research archive fixture or oracle has changed")

    receipts = {"design.json": design_sha, "summary.json": sha256(summary_bytes).hexdigest(),
                "admission.json": sha256(admission_bytes).hexdigest()}
    result = []
    for row in summary["arms"]:
        case = cases[row["case"]]
        arm = run_path(row)
        result.extend(arm_incidents(root, arm, row, case, specs[case.name], receipts, design, incident))
    return result


def ordinary_run_path(row):
    return f"{row['case']}-{row['arm']}"


def arm_incidents(root, arm, row, case, spec, receipts, design, incident):
    files = {name: archive_bytes(root, f"{arm}/{name}") for name in
             ("arm.json", "native.jsonl", "review.json", "judge.json", "wire.json", "attempts.jsonl")}
    if decode(files["arm.json"]) != {key: value for key, value in row.items() if key not in {"case", "arm", "repetition"}}:
        raise ValueError("research archive arm differs from the completed summary")
    native = [decode(line) for line in files["native.jsonl"].splitlines()]
    review, archived_grade, wire = (decode(files[name]) for name in ("review.json", "judge.json", "wire.json"))
    if review.get("task_id") != row["task_id"]:
        raise ValueError("research archive native task differs from the completed summary")
    delivery, grade = score_native_delivery(case, native, review, row["native_exit_code"])
    sources = source_digests(root, arm)
    changed = sorted(path for path in spec["sources"].keys() | sources.keys()
                     if spec["sources"].get(path) != sources.get(path))
    qualified = delivery == "observed" and grade["passed"] and not changed
    grade.update(qualified=qualified, delivery=delivery, changed_sources=changed)
    passed = sum(item["result_exact"] and not item["missing_sources"] and not item["unrecognized_sources"]
                 for item in grade["scenarios"].values())
    if (grade != archived_grade or delivery != row["delivery"] or qualified != row["qualified"]
            or changed != row["changed_sources"] or passed != row["scenarios_passed"]
            or len(case.expected) != row["scenarios_total"]):
        raise ValueError("research archive judge differs from the original oracle and committed answer")
    # The ledger auditor cross-checks the hash-chained ledger against the wire
    # receipt. Snapshot both inputs again before referencing its result.
    usage = audited_usage(archive_path(root, arm), request_budget=design["max_requests_per_arm"])
    if usage != row["usage"] or any(
        archive_bytes(root, f"{arm}/{name}") != files[name] for name in ("wire.json", "attempts.jsonl")
    ):
        raise ValueError("research archive usage differs from the audited ledger")
    events = [item["event"] for item in native if item["kind"] == "event"]
    markers = wire_markers(bool(design.get("retest") or design.get("scenario_review")))
    roles = role_attribution(events, wire, markers)
    if roles != row["roles"]:
        raise ValueError("research archive attribution differs from the native operations and receipts")
    current = attributed_turn_events(native, row["task_id"], case.instruction)
    evidence = {**receipts, **{f"{arm}/{name}": sha256(files[name]).hexdigest() for name in
                ("native.jsonl", "review.json", "judge.json", "wire.json", "attempts.jsonl")}}
    result = []

    def add(kind, scope, **observation):
        result.append(incident(kind, scope, case.name, case.instruction,
                               {"arm": row["arm"], **observation}, evidence))

    admitted = {event["attempt"]["operation_id"] for event in current
                if event["type"] == "model_attempt" and event["state"]["kind"] == "admitted"}
    overruns = list(reported_output_overruns(admitted, roles["attempts"], wire))
    for attempt, reserved, reported in overruns:
        add("research_provider_output_reservation_exceeded", "operator",
            role=attempt["role"], attempt=attempt["attempt"], reserved_output=reserved, reported_output=reported)
    provider_budget_stop = bool(overruns) and any(
        event["type"] == "autonomous_execution_stopped" and event["reason"] == "cumulative_budget"
        for event in current
    )
    answer_turn = (review.get("answer") or {}).get("turn_id")
    review_delivered = native_review_confirmed(events, roles["attempts"], row["task_id"], answer_turn)
    for field in ("native_review_confirmed", "review_delivery_confirmed"):
        if field in row and row[field] is not review_delivered:
            raise ValueError("research archive review delivery differs from the native turn and wire")
    if ("scenario_review_scope" in row
            and row["scenario_review_scope"] != scenario_review_scope(events, answer_turn)):
        raise ValueError("research archive review scope differs from the native turn")
    stage, review_terminals, review_rounds = review_stage(current, roles["attempts"], review_delivered)
    if changed:
        add("research_source_changed", "operator", files_changed=len(changed))
    if delivery != "observed" or grade["status"] != "scored":
        add("research_delivery_unconfirmed", "operator" if provider_budget_stop else "workflow",
            delivery=delivery, scoring=grade["status"], parent_requests=roles["counts"]["parent"],
            review_stage=stage, review_rounds=review_rounds)
    elif not changed:
        answer = answer_packet(review["answer"]["text"])
        scores = grade["scenarios"]
        incorrect = sum(not check["result_exact"] for scenario, check in scores.items() if scenario in answer)
        missing = len(scores.keys() - answer.keys())
        unexpected = len(grade["unexpected_scenarios"])
        if incorrect or missing or unexpected:
            add("research_business_result_mismatch", "workflow", incorrect_results=incorrect,
                missing_scenarios=missing, unexpected_scenarios=unexpected, scenario_count=len(scores))
        source_gaps = [check for scenario, check in scores.items() if scenario in answer
                       and (check["missing_sources"] or check["unrecognized_sources"])]
        if source_gaps:
            add("research_source_chain_gap", "workflow", affected_scenarios=len(source_gaps),
                missing_citations=sum(len(check["missing_sources"]) for check in source_gaps),
                unrecognized_citations=sum(len(check["unrecognized_sources"]) for check in source_gaps))

    stops = [event for event in current if event["type"] == "research_stopped"]
    if "research_stopped" in row and row["research_stopped"] != stops:
        raise ValueError("research archive child termination differs from the native turn")
    settled_children = {
        attempt["native_operation_id"]
        for attempt, wire_row in zip(roles["attempts"], wire["attempts"], strict=True)
        if usage["usage_complete"] and attempt["role"] == "child" and wire_row["state"] == "completed"
        and attempt["native_operation_id"] in admitted
    }
    output_limits = [stop for stop in stops if stop.get("reason", {}).get("kind") == "model_failed"
                     and stop["reason"].get("class") == "model_output_limit"]
    if output_limits:
        add("research_child_output_limit", "workflow", child_stops=len(output_limits),
            usage_confirmed_stops=sum(
                stop.get("operation_id") in settled_children
                and stop["reason"].get("usage_covers_dispatch") is True for stop in output_limits))
    elif (current and row["arm"] != "single" and not stops and roles["counts"]["child"]
          and not (provider_budget_stop and any(attempt["role"] == "child" for attempt, _, _ in overruns))
          and not any(attempt["role"] == "parent" and attempt["handoff_on_wire"] is True
                      for attempt in roles["attempts"])):
        add("research_child_report_unconfirmed", "workflow", child_requests=roles["counts"]["child"])

    decision_limit = decision_limit_observation(current, roles["attempts"], settled_children)
    if decision_limit is not None:
        add("research_child_decision_limit", "workflow", **decision_limit)

    if stage in REVIEW_INCIDENTS:
        kind, scope = REVIEW_INCIDENTS[stage]
        add(kind, scope, terminal_reasons=review_terminals, review_rounds=review_rounds)

    disclosure = usage["deduction_disclosure"]
    add("research_usage_attributed" if usage["usage_complete"] and not (
        disclosure["amount_missing"] or disclosure["route_unattributed"]
    ) else "research_usage_unconfirmed", "operator", requests=usage["requests"],
        unresolved_attempts=usage["unresolved_usage"], amount_missing=disclosure["amount_missing"],
        route_unattributed=disclosure["route_unattributed"], routes=usage["routes"])
    return result
