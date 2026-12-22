"""Replay a recorded six-file batch and draft through a local agent-session. CLI is offline."""
import argparse
import asyncio
from hashlib import sha256
import json
from pathlib import Path

from audit_continuation_behavior import TOKENS, covered, missing_rules, read
from continuation_behavior_trial import (
    LIMITS, MODEL, ROLE_MARKERS, cases, check, configure, delivery, fingerprint, instruction,
)
from product_strategy_trials import audited_usage
from product_trial import _supplier_attempt_windows, digest, inspect, native_profile, native_turn, write_json
from read_range_view_loopback import SOURCE, TARGETS, TOGETHER, has_lines
from smoke_project_session import local_model
from subagent_research_trial import judge, project_snapshot, role_attribution
from terminal_bench_pilot.credential_relay import CredentialRelay

HISTORY = SOURCE.parent / "read-together-20261223" / "LIVE.json"
FLAGS = {
    "off": {},
    "gaps": {"FOCUS_AGENT_BATCH_GAPS": "1"},
    "review": {"FOCUS_AGENT_ANSWER_REVIEW": "1"},
}
FLAGS["both"] = {**FLAGS["gaps"], **FLAGS["review"]}
FLAGS["independent"] = {"FOCUS_AGENT_ANSWER_REVIEW": "independent"}
NOTES = ("read_batch", "source_review")
MARKERS = dict(ROLE_MARKERS, **{name: f'"name":"{name}"' for name in NOTES},
               index='"name":"read_window_index"', keep='"keep_lines":{')


def encode(value):
    return json.dumps(value, ensure_ascii=False, separators=(",", ":")).encode()


def fixture(narrow):
    case = cases()[0]
    spec = read(SOURCE / "PLAN.json")["phases"]["initial"]
    sample = read(HISTORY)["arms"]["inline"]
    check(spec["instruction"] == instruction(case, "initial")
          and spec["oracle_sha256"] == fingerprint(case.expected), "task or oracle drift")
    batch = []
    for call in sample["requests"][0]["calls"]:
        args = dict(call["args"])
        check(call["ok"] and call["name"] == "fs.read" and set(args) == {"path"} and args["path"] in case.files,
              "invalid recorded action")
        if narrow and args["path"] in TARGETS:
            lo, hi = TARGETS[args["path"]]
            args.update(start_line=lo, end_line=hi)
        batch.append(("fs_read", args))
    draft = encode(dict(cases=sample["answers"])).decode()
    check(judge(case, draft) == sample["grade"] and not sample["grade"]["passed"], "expected the recorded wrong draft")
    return case, spec, sample, batch, draft


def observe(request, draft, first_pages, case):
    messages = request["messages"]
    notes = {}
    for m in messages:
        name = m.get("name")
        if name in NOTES:
            check(m["role"] == "user" and name not in notes and len(m["content"].encode()) <= 1152, "bad review card")
            notes[name] = dict(content=json.loads(m["content"]), bytes=len(encode(m)))
    text = "\n".join(m["content"] for m in messages if m["role"] in {"user", "tool"} and m.get("content"))
    present = [p for p, bounds in first_pages.items() if has_lines(case, p, text, bounds)]
    return dict(notes=notes, literal=present, original_draft=any(
        m["role"] == "assistant" and m.get("content") == draft for m in messages),
        tool_bytes=len(encode(request.get("tools", []))), tool_hash=fingerprint(request.get("tools", [])))


def verify_note(rows, request, pages, windows, revisions):
    """Check the direct intervals in the fixed batch and review. No names inferred from the draft."""
    visible = {p for p, (lo, hi) in pages.items() if covered(windows, p, revisions[p], range(lo, hi+1))}
    check(visible <= set(request["literal"]), "receipt lacks the source lines on the wire")
    for name, item in request["notes"].items():
        note = item["content"]
        check("present_count" not in note and "other_pages_omitted" not in note, "expected full map")
        by_status = {k: note.get(k, []) for k in ("present", "back_for_review", "outside", "partial",
                                                  "version_unconfirmed")}
        entries = [tuple(row) for group in by_status.values() for row in group]
        check(sorted(entries) == sorted((p, *bounds) for p, bounds in pages.items()), "page inventory drift")
        direct = {p for p, _, _ in by_status["present"] + by_status["back_for_review"]}
        check(visible == direct and not by_status["version_unconfirmed"], "coverage disagreement")
        if name == "source_review":
            if note.get("draft_withheld"):
                check(not request["original_draft"] and not note["draft_in_request"] and len(visible) == len(pages),
                      "invalid independent review")
            else:
                check(request["original_draft"] and note["draft_in_request"], "review not linked to retained draft")
            check({p for p, _, _ in by_status["back_for_review"]} == visible - set(rows[-1]["direct"]),
                  "changed visibility mismatch")
            check(set(note.get("draft_mentions_gaps", [])) == pages.keys() - visible, "incorrect cited gaps")
    return sorted(visible)


async def run(binary, folder, mode, narrow, delegate=None):
    """An optional in-process evaluator may provide decisions after the fixed prefix."""
    case, spec, sample, batch, draft = fixture(narrow)
    project = folder / "project"
    project.mkdir(parents=True)
    case.seed(project)
    check(project_snapshot(project) == spec["sources"], "seed drift")
    pages = {a["path"]: [a.get("start_line", 1), a.get("end_line", len(case.files[a["path"]].splitlines()))]
             for _, a in batch}
    captured = []

    def record(_, i, request):
        check(i == len(captured), "nonsequential turn")
        captured.append(observe(request, draft, pages, case))

    def counters(i, _):
        prompt, _, output = sample["requests"][i]["usage"]
        return dict(prompt_tokens=prompt, completion_tokens=output, total_tokens=prompt+output)

    def forward(_, request):
        if delegate is None or len(captured) <= (2 if narrow else 1):
            return None
        response = delegate(relay, len(captured), encode(request))
        check(response is not None, "missing evaluator decision")
        return response

    plans = {"repair": ([batch[0]], draft)}
    with local_model(plans, inspect_request=record, additional_calls_for_request=lambda i, _: batch[1:],
                     tool_call_id=lambda i, k: "call_"+str(k).zfill(24), usage_for_request=counters,
                     forward_request=forward) as (_, endpoint):
        relay = CredentialRelay(upstream=endpoint, credential="scripted", model=MODEL,
                                attempt_ledger_path=folder / "attempts.jsonl", ledger_identity=folder.name,
                                request_context_markers=MARKERS, trace_wire_prefix=True, **LIMITS)
        try:
            profile = native_profile(folder, project, relay.base_url, MODEL, memory=True,
                                     extra_tools=("fs.read", "task.notes", "project.memory"))
            configure(profile, "choice")
            settings = read(profile)
            settings["environment"].update(TOGETHER, **FLAGS[mode])
            write_json(profile, settings)
            outcome = await native_turn(binary, folder, project, profile, relay.token, "audit", spec["instruction"],
                                        lambda n, _: n in {"fs.read", "task.manage", "task.notes", "project.memory",
                                                            "context.manage", "capability.manage", "research.request",
                                                            "research.read"}, timeout=735)
            review = await inspect(binary, project, profile, "--session=audit", "--review", "--jsonl")
            write_json(folder / "review.json", review)
            delivered = delivery(folder, outcome, review, "initial")
            write_json(folder / "outcome.json", dict(delivered=delivered, code=outcome["code"],
                                                      task_id=outcome["task_id"], seconds=outcome["seconds"]))
        finally:
            relay.close()
            relay.save_receipt(folder / "wire.json")
    usage = audited_usage(folder, request_budget=LIMITS["max_requests"])
    attempts = relay.attempts
    check(usage["usage_complete"] and not usage["unresolved_usage"] and len(captured) == len(attempts),
          "unsettled attempt or capture mismatch")
    check(project_snapshot(project) == spec["sources"], "project changed")
    env = outcome["events"]
    ev = [e["event"] for e in env]
    applied = [e["digest"] for e in ev if e["type"] == "user_message_accepted" and e["lifecycle"] == "applied"]
    check(applied == [sha256(spec["instruction"].encode()).hexdigest()], "different user task")
    contexts = [e["context"] for e in ev if e["type"] == "model_dispatch_recorded_v1"]
    check(contexts == [e["ack"] for e in ev if e["type"] == "context_consumed"], "unconfirmed exposure")
    windows = {c["operation_id"]: c["file_body_windows"] for c in contexts}
    costs = [e for e in ev if e["type"] == "model_used"]
    roles = role_attribution(env, dict(attempts=[dict(a, context_marker_presence={
        k: a["context_marker_presence"][k] for k in ROLE_MARKERS}) for a in attempts]))
    times = _supplier_attempt_windows(env, attempts)
    check(times is not None and not roles["counts"]["unknown"], "request attribution mismatch")
    calls = [e["call"] for e in ev if e["type"] == "tool_started"]
    check([(c["name"].replace(".", "_"), c["arguments"]) for c in calls[:len(batch)]] == batch, "read sequence drift")
    rows = []
    for r, a, u, role, timing in zip(captured, attempts, costs, roles["attempts"], times, strict=True):
        op = role["native_operation_id"]
        check(env[timing[0]]["event"]["attempt"]["operation_id"] == op == u["usage"]["attempt_accounting"]["operation_id"]
              and u["attempts"] == 1 and u["retries"] == 0 and all(u[k] == a[k] for k in TOKENS), "usage mismatch")
        direct = windows.get(op, [])
        if delegate is None:
            r["direct"] = verify_note(rows, r, pages, direct, spec["sources"])
        r.update(n=a["attempt"], role=role["role"], request_bytes=a["input_bytes"],
                 missing_rules=missing_rules(direct, case, spec["sources"]) if op in windows else None)
        rows.append(r)
    result = dict(delivered=delivered, requests=rows, tool_calls=len(calls),
                  reviews=sum(e["type"] == "autonomous_execution_reviewed" for e in ev))
    if delegate is None:
        check(delivered and result["reviews"] == 1 and len(rows) == 3 and len(calls) == len(batch),
              "changed review budget or extra work")
        withheld = narrow and mode == "independent"
        check(not rows[1]["original_draft"] and rows[2]["original_draft"] != withheld, "draft placement changed")
        if withheld:
            check(rows[2]["notes"]["source_review"]["content"]["draft_withheld"], "independent check missing")
        for i, name in ((1, "read_batch"), (2, "source_review")):
            expected = FLAGS[mode].get("FOCUS_AGENT_BATCH_GAPS") if i == 1 and not narrow else (
                FLAGS[mode].get("FOCUS_AGENT_ANSWER_REVIEW") if i == 2 else None)
            check([j for j, row in enumerate(rows) if name in row["notes"]] == ([i] if expected else []),
                  f"wrong exposure of {name}")
    else:
        answer = (review.get("answer") or {}).get("text", "")
        write_json(folder / "judge.json", judge(case, answer) if delivered else {})
    write_json(folder / "metrics.json", result)
    return result


async def main(args):
    binary, baseline = (p.resolve(strict=True) for p in (args.binary, args.baseline))
    out = args.output.resolve()
    out.mkdir(parents=True, exist_ok=False)
    result = dict(binary=digest(binary), baseline=digest(baseline), sample=digest(HISTORY))
    for label, narrow in (("batch", False), ("complete", True)):
        arms = result[label] = {}
        for mode in ("baseline", *FLAGS):
            row = await run(baseline if mode == "baseline" else binary, out / f"{label}-{mode}",
                            "off" if mode == "baseline" else mode, narrow)
            arms[mode] = row
            print(label, mode, [len(r["direct"]) for r in row["requests"]],
                  [r["request_bytes"] for r in row["requests"]], flush=True)
        for mode in arms:
            for a, b in zip(arms["baseline"]["requests"], arms[mode]["requests"], strict=True):
                check(a["tool_hash"] == b["tool_hash"], "tool definition changed")
        check(arms["baseline"] == arms["off"], "disabled path drift")
        check(arms["review"]["requests"][:2] == arms["off"]["requests"][:2], "early review")
        check(arms["independent"]["requests"][:2] == arms["off"]["requests"][:2], "early recalculation")
        if narrow:
            check(arms["both"] == arms["review"] and not arms["off"]["requests"][-1]["missing_rules"],
                  "full-evidence control drift")
        else:
            check(arms["independent"] == arms["review"], "missing evidence did not retain draft")
            check(len(arms["off"]["requests"][1]["direct"]) == 3
                  and len(arms["both"]["requests"][-1]["direct"]) > 3, "missing reproduction")
    write_json(out / "CONTROL.json", result)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    for flag in ("--baseline", "--binary", "--output"):
        parser.add_argument(flag, type=Path, required=True)
    asyncio.run(main(parser.parse_args()))
