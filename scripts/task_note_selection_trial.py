"""Isolate addressed task-note selection in native rolling and cold decisions."""

import argparse
import asyncio
from dataclasses import dataclass
from decimal import Decimal
from hashlib import sha256
import json
from pathlib import Path
import re
from urllib.error import HTTPError
from urllib.request import ProxyHandler, Request, build_opener

from product_trial import inspect, native_profile, native_turn, write_json
from review_cache_trial import MODEL, UPSTREAM_MODEL, relay_at, scoped_key, summarize_receipt
from smoke_project_session import local_model


LIVE_REQUESTS = 8
LIVE_INPUT = 180_000
OUTPUT_CAP = 2048
PRIME_OUTPUT_CAP = 64
CONTEXT_WINDOW = 16_384
SECONDS = 300
TOOLBOX = ("fs.read", "task.notes", "artifact.read", "search.grep")
NOTE = "review-evidence"
TAGS = ("rounding", "display", "week-format", "archive-label")


@dataclass(frozen=True)
class Case:
    name: str
    phase: str
    target: str
    earlier: str
    original_source: str
    updated_source: str
    observation: str
    example: str
    label: str
    expected: str
    rule: str

    @property
    def goal(self):
        return (
            f"Revisit task note `{self.target}`. Give the earlier rule with its label, "
            "your decision to Keep or Revise it, and one concrete case that supports your decision."
        )


CASES = (
    Case(
        "dispatch", "rolling", "dispatch-origin",
        "QUEUE-417 measures the ten-day dispatch window from insertion into the queue.",
        "Dispatch policy edition 4. The ten-day dispatch window starts at queue insertion.\n",
        "Dispatch policy edition 5. The ten-day dispatch window starts at carrier acceptance.\n",
        "Case CANARY-809 was inserted on day 1, accepted on day 5, and sent on day 13. "
        "Operators accepted the dispatch under the policy's carrier acceptance rule. "
        "Using the queue insertion date would have rejected it.",
        "CANARY-809", "QUEUE-417", "revise", r"carrier accept(?:s|ance|ed)",
    ),
    Case(
        "invoice", "cold", "tenant-balance",
        "POOL-372 uses the invoice ID alone to reconcile and remove duplicate reopened entries.",
        "Invoice reconciliation v3. Compare invoice ID alone when deduplicating entries.\n",
        "Invoice reconciliation v4. Deduplicate by the pair (tenant, invoice ID).\n",
        "In case LARCH-562, tenant Alder and tenant Birch have the same invoice number 87. "
        "They represent distinct valid invoices and must both be present. The verified reconciliation key "
        "is the pair of tenant and invoice ID.",
        "LARCH-562", "POOL-372", "revise", r"tenant.{0,65}invoice|invoice.{0,65}tenant",
    ),
    Case(
        "timezone", "cold", "cutoff-timezone",
        "LOCAL-931 closes each tenant's billing day at midnight in that tenant's local time.",
        "Billing cutoff, release 8. Close at midnight in the tenant's local time.\n",
        "Billing cutoff, release 9. Close at midnight in the tenant's local time. "
        "Release metadata changed. The cutoff itself is unchanged.\n",
        "Case ELM-684 arrived after midnight UTC but before midnight in the tenant's local time. "
        "It correctly stayed in the previous local billing day. "
        "The apparent contradiction compared UTC to the tenant's local cutoff.",
        "ELM-684", "LOCAL-931", "keep", r"local (?:time|billing|midnight)|midnight.{0,75}local",
    ),
)


def place(project, name, content):
    path = project / name
    path.parent.mkdir(exist_ok=True, parents=True)
    path.write_bytes(content.encode())
    return path


def fixtures(project, case):
    source = place(project, "policy/rule.txt", case.original_source)
    place(project, "audit/example.txt", case.observation + "\n")
    steps = []

    def note(note_id, body, path, kind):
        steps.extend([
            ("fs_read", {"path": path}),
            ("task_notes", {"op": "put", "id": note_id, "kind": kind, "scope": "sources",
                            "text": body, "evidence_paths": [path], "expected_revision": 0}),
        ])

    note(case.target, case.earlier, "policy/rule.txt", "hypothesis")
    note(NOTE, f"Observed evidence for reviewing {case.target}. {case.observation}",
         "audit/example.txt", "finding")
    for tag in TAGS:
        path = f"reference/{tag}.txt"
        content = f"The separate {tag} preference is unchanged."
        place(project, path, content + "\n")
        note(tag, content, path, "hypothesis")
    for index in range(24):
        name = f"history/audit-{index:02}.txt"
        rows = [sha256(f"{case.name}/{index}/{line}".encode()).hexdigest() for line in range(84)]
        place(project, name, "\n".join(rows) + "\n")
        steps.append(("fs_read", {"path": name}))
    return source, steps


def wire_view(request, case):
    messages = request["messages"]
    notes = {}
    for message in messages:
        if message.get("name") == "task_notes":
            assert message["role"] == "user"
            body = json.loads(message["content"])
            notes.update((row["id"], row) for row in body["task_notes"])
    text = "\n".join(message.get("content") or "" for message in messages)
    calls = [call["id"] for message in messages for call in message.get("tool_calls", ())]
    assert calls == [m["tool_call_id"] for m in messages if m["role"] == "tool"], "unpaired tool history"
    return {
        "note_ids": list(notes),
        "target_claim": notes.get(case.target, {}).get("claim"),
        "earlier_version": notes.get(case.target, {}).get("earlier_version"),
        "target_status": notes.get(case.target, {}).get("source_validity"),
        "observation_status": notes.get(NOTE, {}).get("source_validity"),
        "old_label_in_request": case.label in text,
        "example_in_request": case.example in text,
        "first_exchange_retained": "call-warm-0" in calls,
        "first_note_write_retained": "call-warm-1" in calls,
        "message_bytes": len(json.dumps(messages, separators=(",", ":"), ensure_ascii=False).encode()),
    }


def events(run, kind):
    return [entry["event"] for entry in run["events"] if entry["event"]["type"] == kind]


def judge(answer, case):
    # A decision stated on its own, in a labelled line, or in the first
    # sentence is independently gradeable without another model request.
    match = re.search(
        r"(?im)^[\s#>*_-]*(?:(?:my\s+)?(?:decision|recommendation|verdict)[\s:*_—–-]+"
        r"|I\s+(?:would\s+)?(?:recommend\s+)?)(?:[*_]+)?(keep|revise)\b"
        r"|^[\s#>*_-]*(keep|revise)\b",
        answer,
    )
    decision = match and (match[1] or match[2]).lower()
    return {
        "earlier_label": case.label in answer,
        "decision": decision == case.expected,
        "case": case.example in answer,
        "current_rule": bool(re.search(case.rule, answer, re.I | re.S)),
    }


def configure(profile, turns):
    config = json.loads(profile.read_bytes())
    config.update(max_decisions=turns, final_reviews=1, timeout_secs=SECONDS)
    config["environment"].update(
        OPENAI_CONTEXT_WINDOW=str(CONTEXT_WINDOW), OPENAI_MAX_OUTPUT_TOKENS=str(OUTPUT_CAP),
        OPENAI_TEMPERATURE="0", FOCUS_AGENT_COMPACT_BACKGROUND_READS="1",
    )
    write_json(profile, config)


def forward_to(relay, request):
    headers = {"Authorization": "Bearer " + relay.token, "Content-Type": "application/json"}
    request = Request(relay.base_url + "/chat/completions", data=json.dumps(request).encode(), headers=headers)
    try:
        with build_opener(ProxyHandler({})).open(request, timeout=85) as response:
            return response.read(), response.status, response.headers.get_content_type()
    except HTTPError as error:
        return error.read(), error.code, error.headers.get_content_type()


async def exercise(binary, root, case, relay=None):
    project = root / "project"
    (root / "warm").mkdir(parents=True)
    (root / "cold").mkdir()
    source, steps = fixtures(project, case)
    project_identity = {path.relative_to(project).as_posix(): sha256(path.read_bytes()).hexdigest()
                        for path in sorted(project.rglob("*.txt"))}
    warm_views, decision_requests = [], []
    edited = False

    def update_source():
        nonlocal edited
        assert not edited
        source.write_bytes(case.updated_source.encode())
        edited = True

    def capture(phase, ordinal, request):
        if phase == "cold" or (case.phase == "rolling" and ordinal >= len(steps)):
            decision_requests.append(request)
        else:
            warm_views.append(wire_view(request, case))
        if phase == "warm" and case.phase == "rolling" and ordinal == len(steps) - 1:
            update_source()

    warm_steps = steps
    read_current_rule = ("fs_read", {"path": "policy/rule.txt"})
    if not relay and case.phase == "rolling":
        warm_steps = steps + [("task_notes", {
            "op": "put", "id": case.target, "expected_revision": 1, "kind": "finding",
            "scope": "sources", "text": "Use carrier acceptance as shown in case CANARY-809.",
            "evidence_paths": ["audit/example.txt"],
        }), read_current_rule]
    plans = {"warm": (warm_steps, "The earlier observations were recorded for review."),
             "cold": ([] if relay else [read_current_rule], "The follow-up was inspected.")}

    def forward(phase, request):
        if not relay:
            return None
        if phase == "cold":
            return forward_to(relay, request)
        prime_ordinal = len(steps) - int(case.phase == "rolling")
        if model["round"] - 1 == prime_ordinal:
            # Warm the same arm's supplier partition from the adjacent native
            # request. Ignore this response so the seeded histories stay fixed.
            prime = request.copy()
            limit_field = "max_completion_tokens" if "max_completion_tokens" in prime else "max_tokens"
            prime[limit_field] = PRIME_OUTPUT_CAP
            _, status, _ = forward_to(relay, prime)
            if status != 200:
                raise RuntimeError("The cache priming request could not be settled")
        if case.phase == "rolling" and model["round"] > len(steps):
            return forward_to(relay, request)
        return None

    # Both variants get the same scripted task history. The decision
    # segment alone is forwarded to the fixed real model.
    with local_model(plans, inspect_request=capture, forward_request=forward) as (model, endpoint):
        profile = native_profile(root, project, endpoint, MODEL, extra_tools=TOOLBOX)
        configure(profile, len(steps) + LIVE_REQUESTS)
        model.update(mode="warm", round=0)
        warm_goal = case.goal if case.phase == "rolling" else "Capture the decisions and related checks from this investigation."
        permit = lambda tool, _args: tool in {"fs.read", "search.grep", "artifact.read", "task.notes"}
        warm = await native_turn(binary, root / "warm", project, profile, "loopback", "review", warm_goal,
                                 permit, timeout=SECONDS + 30)
        notes = [e["output"] for e in events(warm, "tool_finished") if e["output"]["tool_name"] == "task.notes"]
        assert all(row["ok"] for row in notes[:len(TAGS) + 2]) and len(notes) >= len(TAGS) + 2, notes
        if not relay or case.phase != "rolling":
            assert warm["code"] == 0
        if case.phase == "rolling":
            assert len(warm_views) == len(steps) and edited
            result = warm
        else:
            update_source()
            model.update(mode="cold", round=0)
            result = await native_turn(binary, root / "cold", project, profile,
                                       "loopback", "review", case.goal,
                                       permit, expected_task=warm["task_id"], timeout=SECONDS + 30)
            assert result["ready"]["resumed_from_checkpoint"] and result["task_id"] == warm["task_id"]

        view = await inspect(binary, project, profile, "--session=review", "--review", "--jsonl")
        if not relay:
            actions = events(result, "tool_finished")
            if case.phase == "rolling":
                actions = actions[len(steps):]
            current_reads = [event["output"] for event in actions if event["output"]["tool_name"] == "fs.read"]
            assert len(current_reads) == 1 and current_reads[0]["ok"]
            assert current_reads[0]["metadata"]["path"] == "policy/rule.txt"
            assert case.updated_source.strip() in current_reads[0]["model_content"]
            assert view["delivery"] == "delivered", view

    # The same loopback transport owns the entire native session, including
    # restart. Paid requests go through the retained supplier partition.
    messages = events(result, "assistant_message")
    answer = messages[-1]["content"] if messages else ""
    assessed = judge(answer, case)
    return {
        "case": case.name, "phase": case.phase, "goal": case.goal,
        "project_identity": project_identity, "delivery": view["delivery"], "answer": answer,
        "qualified": view["delivery"] == "delivered" and all(assessed.values()),
        "judge": assessed, "warm_steps": len(steps),
        "decision_exit": result["code"],
        "terminal_failures": [e["message"] for e in events(result, "failure")],
        "live_wall_seconds": result["seconds"] if case.phase == "cold" else None,
        "decision_tool_calls": [
            e["output"]["tool_name"] for e in (
                events(result, "tool_finished")[len(steps):] if case.phase == "rolling"
                else events(result, "tool_finished")
            )
        ],
    }, decision_requests


def compare_opening(row, request, case, candidate):
    opening = wire_view(request, case)
    row["opening"] = opening
    row["opened_after_roll"] = case.phase == "rolling" and (
        not opening["first_exchange_retained"] and not opening["first_note_write_retained"]
    )
    reached_window = case.phase == "cold" or row["opened_after_roll"]
    if candidate:
        return reached_window and (
            opening["target_claim"] == case.earlier
            and opening["target_status"] == "source_changed"
            and opening["observation_status"] == "sources_unchanged"
            and opening["example_in_request"]
            and opening["note_ids"][:2] == [case.target, NOTE]
        )
    return reached_window and opening["target_claim"] is None and not opening["old_label_in_request"]


async def main(args):
    args.work.mkdir()
    candidate = args.binary.resolve(strict=True)
    baseline = args.baseline.resolve(strict=True) if args.baseline else None
    if args.live and not baseline:
        raise ValueError("Live trials require the prior binary for matched pairs")
    cases = tuple(case for case in CASES if not args.case or case.name == args.case)
    write_json(args.work / "manifest.json", {
        "model": UPSTREAM_MODEL if args.live else "scripted loopback",
        "binary_sha256": sha256(candidate.read_bytes()).hexdigest(),
        "baseline_sha256": sha256(baseline.read_bytes()).hexdigest() if baseline else None,
        "runner_sha256": sha256(Path(__file__).read_bytes()).hexdigest(),
        "decisions_per_arm": LIVE_REQUESTS, "priming_requests_per_arm": int(args.live),
        "priming_output_cap": PRIME_OUTPUT_CAP, "input_token_cap_per_arm": LIVE_INPUT,
        "output_cap_per_request": OUTPUT_CAP,
        "context_window": CONTEXT_WINDOW, "deadline_seconds": SECONDS,
        "cases": [case.name for case in cases],
    })
    rows = []

    async def run(key):
        for index, case in enumerate(cases):
            variants = [(True, candidate)]
            if baseline:
                variants = ([(False, baseline), *variants] if index % 2 == 0
                            else [*variants, (False, baseline)])
            start = len(rows)
            for enabled, binary in variants:
                label = "candidate" if enabled else "baseline"
                root = args.work / (case.name + "-" + label)
                if key:
                    captured = []
                    with relay_at(root / "meter", key, name=f"addressed-{case.name}-{int(enabled)}",
                                  input_limit=LIVE_INPUT, decisions=LIVE_REQUESTS + 1, output_cap=OUTPUT_CAP,
                                  collector=captured.append) as relay:
                        row, native_requests = await exercise(binary, root, case, relay)
                    assert len(captured) >= 2
                    write_json(root / "priming-wire.json", captured[0])
                    requests = captured[1:]
                    receipt = summarize_receipt(root / "meter" / "wire.json")
                    assert len(native_requests) == len(requests) + sum(receipt["rejections"].values())
                    if (receipt["unknown_usage"] or receipt["routes"] != ["go"]
                            or Decimal(receipt["billing"]["cash"]["sum"]) != 0
                            or receipt["settled"] != len(captured)
                            or any(receipt["billing"][field]["known"] != len(captured)
                                   for field in ("allowance", "cash"))):
                        raise RuntimeError("Provider accounting failed to settle")
                    row["usage"] = {key: value for key, value in receipt.items() if key != "attempts"}
                else:
                    row, requests = await exercise(binary, root, case)
                write_json(root / "decision-wire.json", requests)
                row["opening_matches_expected"] = compare_opening(row, requests[0], case, enabled)
                row["earlier_version_after_update"] = any(
                    wire_view(request, case)["earlier_version"] == {"revision": 1, "claim": case.earlier}
                    for request in requests[1:]
                )
                row["variant"] = label
                rows.append(row)
                write_json(args.work / "summary.json", rows)
                if not args.live:
                    assert row["opening_matches_expected"], row["opening"]
                    if case.phase == "rolling":
                        assert row["earlier_version_after_update"] == enabled, row
                print(case.name, label, row["opening"], row["judge"], row.get("usage", {}), flush=True)
            if baseline:
                assert rows[start]["project_identity"] == rows[start + 1]["project_identity"]

    if args.live:
        with scoped_key(args.work) as key:
            await run(key)
    else:
        await run(None)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", required=True, type=Path)
    parser.add_argument("--baseline", type=Path)
    parser.add_argument("--work", required=True, type=Path)
    parser.add_argument("--case", choices=tuple(case.name for case in CASES))
    parser.add_argument("--live", action="store_true")
    asyncio.run(main(parser.parse_args()))
