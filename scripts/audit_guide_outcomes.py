"""Offline audit of completed guide_outcomes_trial runs. No credential or network access."""

import argparse
from copy import deepcopy
import json
from pathlib import Path

from audit_continuation_behavior import TOKENS, gateway_match
from continuation_behavior_trial import check, fingerprint, write_json
from decision_adoption_cases import grade
from decision_adoption_trial import FREE, count_operations, load
from guide_outcomes_trial import actions
from selection_outcomes import summarize


def tokens(requests):
    total, cached, output = (sum(r[k] for r in requests) for k in ("input", "cached", "output"))
    return dict(count=len(requests), input=total, cached=cached, uncached=total - cached, output=output,
                request_bytes=sum(r["bytes"] for r in requests),
                tool_bytes=sum(r["tool_bytes"] for r in requests))


def role_summary(requests):
    first = [i for i in range(len(requests)) if requests[i]["role"] == "parent"][:1]
    return dict(all=tokens(requests), opening=tokens(requests[:1]), after_opening=tokens(requests[1:]),
                first_parent=tokens([requests[i] for i in first]),
                child=tokens([r for r in requests if r["role"] == "child"]))


def audit_case(folder, case, row, used):
    check(case["name"] == row["name"], "case out of order")
    recorded = row["requests"]
    actual = deepcopy(recorded)
    trace = count_operations(folder, actual)
    check(recorded == actual and row["selection"] == summarize(trace), "native evidence drift")
    observed = [e["output"] for e in trace if e["type"] == "tool_finished"]
    check([[v["tool_name"], v["ok"]] for v in observed] == row["tools"], "tool outcomes differ")
    check(actions(trace, case["judge"]) == row["note_calls"], "different guide decisions")
    review = load(folder / "review.json")
    delivered = review.get("delivery") == "delivered"
    check(delivered == row["delivered"] and (delivered or review.get("delivery") == "not_delivered"),
          "unconfirmed delivery")
    check(grade(review["answer"]["text"] if delivered else "", case["judge"]) == row["grade"], "wrong grade")
    offset = len(case["setup"])
    check([r["setup"] for r in recorded] == [i < offset for i in range(len(recorded))], "setup drift")
    relay = folder / "provider"
    receipt = load(relay / "receipt.json")
    matched = load(relay / "matched.json")
    recorded_answers = load(relay / "decisions.json")
    check(receipt["relay_closed"] and not receipt["active_calls_after_close"] and not receipt["budget_unknown"]
          and not receipt["ledger_write_failed"] and 0 < len(matched) <= case["max_forwards"] == receipt["max_requests"],
          "unsettled route or budget")
    requests = []
    for r, f, att, match, decision in zip(recorded[offset:], row["forwarded"], receipt["attempts"],
                                           matched, recorded_answers, strict=True):
        check(r["child"] == f["child"] and r["bytes"] == att["input_bytes"]
              and r["body_sha256"] == f["body_sha256"] == att["request_sha256"]
              and att["response_id_sha256"] == match["response_id_sha256"] == f["receipt"]
              and r["native_usage"] == [f[k] for k in TOKENS] == [att[k] for k in TOKENS]
              and att["state"] == "completed" and all(f[k] == v for k, v in decision.items()),
              "request, native usage or response mismatch")
        check(gateway_match(att, match, used) == "response_id_sha256", "non-unique or unpriced response")
        check(0 <= f["cached_input_tokens"] <= f["input_tokens"], "invalid cache counter")
        requests.append(dict(role="child" if r["child"] else "parent", bytes=r["bytes"],
                             tool_bytes=r["tool_bytes"], input=f["input_tokens"],
                             cached=f["cached_input_tokens"], output=f["output_tokens"]))
    drafts = [r["draft"]["score"] for r in row["forwarded"] if "draft" in r]
    return dict(name=case["name"], version=case["version"], local_setup=offset, delivered=delivered,
                submitted_scores=drafts, grade=row["grade"], selection=row["selection"],
                notes=row["note_calls"], writes=row["writes"], approved=row.get("approved", False),
                consumed=row.get("routes", []), stops=row["stops"],
                paid_route=False, counters=role_summary(requests),
                research=dict(requested=sum("research_request" in item["tools"] for item in row["forwarded"]),
                              accepted=sum(item == ["research.request", True] for item in row["tools"]),
                              checked=max((len(item["checked_excerpts"]) for item in recorded), default=0),
                              cited=max((item["findings"] for item in recorded), default=0)),
                sent=[dict(r, tools=f["tools"], notes=facts["notes"])
                      for r, facts, f in zip(requests, recorded[offset:], row["forwarded"], strict=True)])


def audit(directory, used):
    plan = load(directory / "plan.json")
    root = directory / "measured"
    run = load(root / "results.json")
    dry = load(directory / "rehearse" / "results.json")
    check(plan["model"] == FREE and run["complete"] and dry["complete"] and dry["attempts"] == 0
          and fingerprint(plan) == dry["plan"] == run["plan"], "not an exact completed rehearsal")
    executed = {}
    skipped = []
    remaining = iter(run["cases"])
    for spec in plan["cases"]:
        name = spec["name"]
        parent = spec["conditional_on"]
        if parent and not executed[parent]["approved"]:
            skipped.append(name)
            continue
        folder = root / (parent or name) / name
        executed[name] = audit_case(folder, spec, next(remaining), used)
    check(next(remaining, None) is None and skipped == run["skipped"], "different case set")
    sent = [r for row in executed.values() for r in row["sent"]]
    attempts = sum(len(load(p)["attempts"]) for p in root.glob("*/*/provider/receipt.json"))
    check(len(sent) == attempts == run["attempts"] <= plan["maximum"], "uncounted forwards")
    return dict(plan=run["plan"], candidate=plan["binary"], base=plan["base"], model=FREE, skipped=skipped,
                cases=list(executed.values()), total=tokens(sent), delivered=sum(r["delivered"] for r in executed.values()),
                score=sum(r["grade"]["score"] for r in executed.values()),
                possible=sum(len(spec["judge"]) for spec in plan["cases"] if spec["name"] in executed))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directory", nargs="+", type=Path)
    parser.add_argument("--output", required=True, type=Path)
    args = parser.parse_args()
    used = set()
    reports = [audit(directory, used) for directory in args.directory]
    check(not args.output.exists(), "destination exists")
    write_json(args.output, {"unique_free_responses": len(used), "runs": reports})
    print(json.dumps([r["total"] for r in reports]))
