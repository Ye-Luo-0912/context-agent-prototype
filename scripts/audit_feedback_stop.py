"""Offline audit of an interrupted recheck. Never change the interrupted run.

Pass the separate, ID-matched usage rows of the completed requests in the
interrupted case. The unknown request must have no assigned usage or price.
"""

import argparse
from pathlib import Path

from audit_adaptive_decisions import trace_decisions, verified
from audit_continuation_behavior import TOKENS, gateway_match
from audit_guide_outcomes import audit_case, tokens
from continuation_behavior_trial import check, fingerprint, write_json
from decision_adoption_trial import FREE, load
from decision_evidence_loopback import events


def interrupted(folder, spec, matched, used):
    receipt = load(folder / "provider" / "receipt.json")
    check(receipt["relay_closed"] and receipt["budget_unknown"] and not receipt["ledger_write_failed"]
          and not receipt["active_calls_after_close"] and receipt["max_requests"] == spec["max_forwards"],
          "expected a closed ledger with unknown usage")
    attempts = receipt["attempts"]
    check(0 < len(attempts) <= spec["max_forwards"], "unexpected attempt count")
    last = attempts[-1]
    decisions = load(folder / "provider" / "decisions.json")
    trace = list(events(folder))
    starts = [e["operation_id"] for e in trace if e["type"] == "model_started"]
    dispatches = {e["context"]["operation_id"] for e in trace if e["type"] == "model_dispatch_recorded_v1"}
    native = [e for e in trace if e["type"] == "model_used"]
    check(len(starts) == len(set(starts)) == len(attempts) == len(native)
          and len(set(starts) & dispatches) == len(dispatches)
          and not spec["setup"] and load(folder / "review.json")["delivery"] == "not_delivered",
          "wrong number of calls or unexpected delivery")
    completed = []
    for event, att, op, record, match in zip(native[:-1], attempts[:-1], starts[:-1], decisions, matched, strict=True):
        audit = event["usage"]["attempt_accounting"]
        check(event["attempts"] == 1 and event["retries"] == 0 and audit["operation_id"] == op
              and audit["admitted"] == audit["fully_reported"] == audit["settled"] == 1
              and att["state"] == "completed" and att["request_sha256"] == record["body_sha256"]
              and record["child"] == (op not in dispatches)
              and [event[k] for k in TOKENS] == [att[k] for k in TOKENS]
              and gateway_match(att, match, used) == "response_id_sha256", "unmatched completed call")
        completed.append(dict(child=record["child"], input=att["input_tokens"], cached=att["cached_input_tokens"],
                              uncached=att["input_tokens"] - att["cached_input_tokens"], output=att["output_tokens"]))
    audit = native[-1]["usage"]["attempt_accounting"]
    check(last["state"] == "unknown" and last["stream_failure_boundary"] == "relay_http_status"
          and last["upstream_status_code"] == 429 and audit["fully_reported"] == 0
          and not last.get("billing") and not last.get("response_id_sha256")
          and audit["operation_id"] == starts[-1] and native[-1]["attempts"] == 1 and native[-1]["retries"] == 0
          and not any(e["type"] == "task_completed" for e in trace), "unexpected boundary")
    return dict(name=spec["name"], completed=completed, child=starts[-1] not in dispatches, upstream_status=429,
                delivered=False, usage=None, cost=None)


def partial(directory, matched, used):
    plan = load(directory / "plan.json")
    dry = load(directory / "rehearse" / "results.json")
    root = directory / "measured"
    log = load(root / "results.json")
    check(log["plan"] == dry["plan"] == fingerprint(plan) and plan["model"] == FREE
          and dry["complete"] and dry["attempts"] == 0 and not log["complete"], "wrong or finished plan")
    check(len({s["name"] for s in plan["cases"]}) == len(plan["cases"])
          and all(s["feedback"] and s["recheck"] for s in plan["cases"]), "unexpected plan")
    done, skipped, later = {}, [], []
    boundary = None
    reported = iter(log["cases"])
    for spec in plan["cases"]:
        name, parent = spec["name"], spec["conditional_on"]
        folder = root / (parent or name) / name
        if boundary:
            check(not folder.exists(), "case present beyond the stop")
            later.append(name)
            continue
        if parent and not done[parent]["approved"]:
            check(not folder.exists(), "consumer before approval")
            skipped.append(name)
            continue
        row = next(reported, None)
        if row is None:
            boundary = interrupted(folder, spec, matched, used)
            continue
        case = audit_case(folder, spec, row, used)
        case["actions"] = trace_decisions(folder.parent, spec, row)
        case["condition"] = spec["page"] or spec["kind"]
        for step, seen in zip(case["sent"], row["requests"][len(spec["setup"]):], strict=True):
            step["full_targets"] = len(set(seen["numbered_targets"]))
            step["tools_open"] = seen["tools_open"]
            step["nearby"] = [[r["start_line"], r["end_line"]] for r in seen["nearby"]]
        done[name] = case
    check(boundary and skipped == log["skipped"] and next(reported, None) is None, "wrong arm sequence")
    sent = [v for item in done.values() for v in item["sent"]]
    count = sum(len(load(p)["attempts"]) for p in root.glob("*/*/provider/receipt.json"))
    check(len(sent) + len(boundary["completed"]) + 1 == count == log["attempts"] <= plan["maximum"],
          "extra or missing receipts")
    return dict(plan=log["plan"], binary=plan["binary"], base=plan["base"], complete=False,
                finished_cases=list(done.values()), finished_totals=tokens(sent),
                skipped=skipped, interrupted=boundary, not_started=later)


if __name__ == "__main__":
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("first", type=Path)
    cli.add_argument("recheck", type=Path)
    cli.add_argument("matched", type=Path)
    cli.add_argument("--output", type=Path, required=True)
    args = cli.parse_args()
    check(not args.output.exists(), "destination exists")
    ids = set()
    first = verified(args.first, ids)
    recheck = partial(args.recheck, load(args.matched), ids)
    check(recheck["base"] == first["candidate"], "wrong comparison binary")
    write_json(args.output, dict(first=first, recheck=recheck, unique_free_responses=len(ids)))
    print("Verified", len(ids), "unique free responses and one separate unknown attempt")
