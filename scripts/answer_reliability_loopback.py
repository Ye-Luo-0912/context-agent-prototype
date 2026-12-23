"""Offline read-only answer review controls. No external calls from the CLI."""
import argparse
import asyncio
from hashlib import sha256
from itertools import permutations
import json
from pathlib import Path
import subprocess
import sys
from tempfile import TemporaryDirectory

from audit_continuation_behavior import TOKENS, read
from batch_review_loopback import encode, fixture
from continuation_behavior_trial import (
    LIMITS, MODEL, check, configure, delivery, digest, fingerprint, inspect, native_profile, native_turn, write_json,
)
from product_strategy_trials import audited_usage
from product_trial import _supplier_attempt_windows
from read_range_view_loopback import TOGETHER
from smoke_project_session import local_model
from subagent_research_cases import Case
from subagent_research_trial import judge, project_snapshot
from terminal_bench_pilot.credential_relay import CredentialRelay

MODES = {"guided": "1", "independent": "independent", "peer": "peer"}
MARKERS = {s: f'"name":"{s}"' for s in ("source_page", "peer_comparison", "source_review")}
PATHS = ("render/entry.py", "render/chunks.py", "render/rates.py")
RENDER = Case(
    "render", "render/entry.py: schedule",
    {
        PATHS[0]: """from render.chunks import work
from render.rates import price

def schedule(frames, workers, stereo):
    chunks, waves = work(frames, workers)
    elapsed = waves * (7 if stereo else 4) + (waves // 3) * 2
    return dict(chunks=chunks, waves=waves, seconds=elapsed, credits=price(chunks, waves))
""",
        PATHS[1]: """def work(frames, workers):
    chunks = (frames + 11) // 12
    return chunks, (chunks + workers - 1) // workers
""",
        PATHS[2]: """def price(chunks, waves):
    return 9 * chunks + 3 * waves - (4 if chunks >= 8 else 0)
""",
    },
    {"first": (12, 3, False), "second": (49, 2, True), "third": (96, 3, False), "fourth": (121, 2, True)},
    {key: (dict(chunks=c, waves=w, seconds=s, credits=p), PATHS) for key, c, w, s, p in [
        ("first", 1, 1, 4, 12), ("second", 5, 3, 23, 54), ("third", 8, 3, 14, 77), ("fourth", 11, 6, 46, 113)]},
)


def task(name):
    if name == "checkout":
        case, spec, _, batch, _ = fixture(True)
        return case, spec["instruction"], batch
    check(name == "render", "unknown task")
    return RENDER, RENDER.instruction, [("fs_read", {"path": p}) for p in PATHS]


def draft_for(name, quality):
    case, _, _ = task(name)
    packet = json.loads(case.sample_answer())
    if quality == "wrong" and name == "checkout":
        return fixture(True)[4]
    if quality == "partial":
        packet["cases"][-1]["result"]["total" if name == "checkout" else "credits"] += 1
    elif quality == "wrong":
        for row in packet["cases"]:
            row["result"]["seconds"] += 2
            row["result"]["credits"] += 4
    else:
        check(quality == "correct", "unknown quality")
    return encode(packet).decode()


def exact(case, answer):
    grade = judge(case, answer)
    return sorted(k for k, v in grade["scenarios"].items() if v["result_exact"]
                  and not v["unrecognized_sources"] and not v["missing_sources"])


def schedule():
    # Each mode occupies each position twice. The three drafts for a task
    # differ in their numeric content, never in the supplied source pages.
    groups = [(n, q) for q in ("correct", "partial", "wrong") for n in ("checkout", "render")]
    return [(name, quality, m) for (name, quality), order in zip(groups, permutations(MODES), strict=True)
            for m in order]


def validate_fixtures():
    for name in ("render", "checkout"):
        case, _, _ = task(name)
        with TemporaryDirectory() as td:
            case.seed(Path(td))
            module, func = case.entry.split(": ")
            verify = ("import json,sys; from " + module[:-3].replace("/", ".") + " import " + func
                      + "; print(json.dumps({k:" + func + "(*v) for k,v in json.load(sys.stdin).items()}))")
            result = subprocess.check_output([sys.executable, "-B", "-S", "-c", verify], text=True,
                                             cwd=td, input=json.dumps(case.scenarios))
            check(json.loads(result) == {k: v for k, (v, _) in case.expected.items()}, "incorrect oracle")
        for q, count in (("correct", 4), ("partial", 3), ("wrong", int(name == "checkout"))):
            check(len(exact(case, draft_for(name, q))) == count, "wrong starting score")


async def run(binary, folder, name, quality, mode, delegate=None, caps=None, *, decision_notes=False,
              follow=False, choices=False, changed_fixture=None):
    case, instruction, batch = task(name)
    draft = draft_for(name, quality)
    project = folder / "project"
    project.mkdir(parents=True)
    case.seed(project)
    revisions = project_snapshot(project)
    captured = []
    limits = dict(LIMITS, **(caps or {}))
    markers = (dict(MARKERS, calculation_source='"name":"calculation_source"')
               if mode in {"derive", "grounded", "challenge", "reconcile"} else MARKERS)

    def record(_, i, request):
        messages = request["messages"]
        child = any(m.get("name") == "source_page" for m in messages)
        derived = any(m.get("name") == "calculation_source" for m in messages)
        draft_seen = any(m["role"] == "assistant" and m.get("content") == draft for m in messages)
        if child or derived:
            check(not request.get("tools") and len(messages) == len(batch)+2+2*int(derived)
                  and messages[0]["role"] == "system" and not draft_seen, "invalid child surface")
            check(all(m["role"] == "user" and not m.get("tool_calls") and not m.get("tool_call_id")
                      for m in messages[1:]), "parent context leaked")
            if derived:
                expected = "Independently reconstruct disputed fields" if mode == "grounded" else "Return only compact JSON"
                if mode in {"challenge", "reconcile"}:
                    expected = "Try to falsify"
                check(messages[1].get("name") == "original_question" and
                      messages[-1]["content"].startswith(expected), "mixed reviewer contract")
            evidence = messages[1:-1] if derived else messages[1:]
            check([m["content"] for m in evidence if m.get("name") not in
                   {"source_page", "calculation_source", "calculation_targets"}] == [instruction],
                  "wrong independent task")
        notes = {m["name"]: json.loads(m["content"]) for m in messages
                 if m.get("name") in {"source_review", "peer_comparison", "decision_note", "calculation_targets",
                                      "calculation_review", "decision_candidate", "challenge_review", "evidence_links",
                                      "review_focus"}
                 and m["role"] == "user"}
        check(i == len(captured), "unexpected request ordering")
        captured.append(dict(child=child, draft=draft_seen, notes=notes,
                             raw_pages=[m["content"] for m in messages
                                        if m.get("name") in {"source_page", "calculation_source"}]))
        if derived:
            check(list(notes) == ["calculation_targets"] and not child, "other candidate data crossed")
            captured[-1]["derived"] = True

    def forward(_, request):
        if len(captured) <= 2 or delegate is None:
            return None
        data = delegate(relay, len(captured), encode(request))
        check(data is not None, "missing evaluator response")
        return data

    def respond(phase, index, request):
        record(phase, index, request)
        # A deliberately imperfect second opinion exercises disagreement
        # even when the proposed answer is already correct.
        answer = draft if index < 2 else (draft_for(name, "partial") if captured[-1]["child"] else case.sample_answer())
        plans[phase] = ([batch[0]], answer)

    plans = {}
    with local_model(plans, inspect_request=respond, additional_calls_for_request=lambda i, _: batch[1:],
                     tool_call_id=lambda i, j: "call_"+str(j).zfill(24), forward_request=forward,
                     usage_for_request=lambda i, _: dict(prompt_tokens=1200, completion_tokens=300,
                                                         total_tokens=1500)) as (_, endpoint):
        relay = CredentialRelay(upstream=endpoint, credential="scripted", model=MODEL,
                                attempt_ledger_path=folder/"attempts.jsonl", ledger_identity=folder.name,
                                request_context_markers=markers, trace_wire_prefix=True, **limits)
        try:
            profile = native_profile(folder, project, relay.base_url, MODEL, memory=True,
                                     extra_tools=("fs.read", "task.notes", "project.memory"))
            configure(profile, "choice")
            settings = read(profile)
            settings["environment"].update(TOGETHER, FOCUS_AGENT_ANSWER_REVIEW=(
                mode if mode in {"resolve", "derive", "grounded", "linked", "challenge", "reconcile"} else MODES[mode]))
            if follow:
                check(mode == "reconcile", "follow requires a replayable comparison")
                settings["environment"]["FOCUS_AGENT_ANSWER_REVIEW"] = "follow"
            if choices:
                settings["environment"]["FOCUS_AGENT_CONTEXT_CHOICES"] = "1"
            if decision_notes:
                settings["environment"]["FOCUS_AGENT_DECISION_NOTES"] = (
                    "candidate" if decision_notes == "candidate" else "1")
            settings["max_decisions"] = limits["max_requests"]
            write_json(profile, settings)
            outcome = await native_turn(binary, folder, project, profile, relay.token, "audit", instruction,
                                        lambda n, _: n in {"fs.read", "context.manage", "task.notes", "task.manage",
                                                            "capability.manage", "project.memory"}, timeout=300)
            review = await inspect(binary, project, profile, "--session=audit", "--review", "--jsonl")
            delivered = delivery(folder, outcome, review, "initial")
            write_json(folder/"review.json", review)
            write_json(folder/"outcome.json", dict(delivered=delivered, code=outcome["code"], task_id=outcome["task_id"]))
        finally:
            relay.close()
            relay.save_receipt(folder/"wire.json")
    account = audited_usage(folder, request_budget=limits["max_requests"])
    expected = revisions.copy()
    if changed_fixture is not None:
        path, content = changed_fixture
        check(path in revisions and follow, "unknown mutation fixture")
        expected[path] = sha256(content).hexdigest()
    check(account["usage_complete"] and not account["unresolved_usage"] and project_snapshot(project) == expected,
          "unsettled accounting or source mismatch")
    env = outcome["events"]
    ev = [e["event"] for e in env]
    contexts = [e["context"] for e in ev if e["type"] == "model_dispatch_recorded_v1"]
    check(contexts == [e["ack"] for e in ev if e["type"] == "context_consumed"], "dispatch mismatch")
    reads = [e["output"] for e in ev if e["type"] == "tool_finished" and e["output"]["tool_name"] == "fs.read"]
    check(len(reads) >= len(batch) and all(o["ok"] and o["metadata"]["revision"] == revisions[a["path"]]
          and o["metadata"]["path"] == a["path"] for o, (_, a) in zip(reads, batch)), "source receipt mismatch")
    times = _supplier_attempt_windows(env, relay.attempts)
    check(times is not None, "unaccounted requests")
    for req, a, u, timing in zip(captured, relay.attempts, (e for e in ev if e["type"] == "model_used"), times, strict=True):
        check(env[timing[0]]["event"]["attempt"]["operation_id"] == u["usage"]["attempt_accounting"]["operation_id"]
              and all(u[k] == a[k] for k in TOKENS) and u["retries"] == 0 and u["attempts"] == 1,
              "usage does not match operation")
        pages = req.pop("raw_pages")
        derived = req.get("derived", False)
        check(req["child"] == a["context_marker_presence"]["source_page"]
              and derived == a["context_marker_presence"].get("calculation_source", False)
              and (req["child"] or derived) == (u["role"] == "evidence_review"),
              "child attribution mismatch")
        if req["child"] or derived:
            check(pages == [o["model_content"] for o in reads[:len(batch)]], "reviewer saw other pages")
        req.update(n=a["attempt"], bytes=a["input_bytes"], digest=a["request_sha256"])
    answer = (review.get("answer") or {}).get("text", "") if delivered else ""
    before, after = exact(case, draft), exact(case, answer)
    summary = dict(delivered=delivered, before=before, after=after, fixed=sorted(set(after)-set(before)),
                   lost=sorted(set(before)-set(after)), passed=judge(case, answer)["passed"],
                   reviews=sum(e["type"]=="autonomous_execution_reviewed" for e in ev), requests=captured)
    write_json(folder/"result.json", summary)
    return summary


async def main(args):
    validate_fixtures()
    binary = args.binary.resolve(strict=True)
    root = args.output.resolve()
    root.mkdir(parents=True, exist_ok=False)
    children, result, guards = {}, {}, {}
    for name, q, mode in schedule():
        key = "-".join((name, q, mode))
        r = await run(binary, root/key, name, q, mode)
        check(r["delivered"] and r["reviews"] == 1, "scripted delivery failed")
        req = r["requests"]
        check(len(req) == 3 + (mode == "peer") and req[-1]["draft"] == (mode != "independent"),
              "unexpected review path")
        if mode == "peer":
            check(req[2]["child"] and "peer_comparison" in req[-1]["notes"], "missing peer handoff")
            check(children.setdefault(name, req[2]["digest"]) == req[2]["digest"], "draft affected child input")
        result[key] = r
        print(key, len(req), flush=True)
    for key, caps, reason in [
        ("decisions", dict(max_requests=3), "parent_decision_reserved"),
        ("input", dict(max_input_tokens_total=27000), "parent_input_reserved"),
    ]:
        folder = root / key
        r = await run(binary, folder, "render", "wrong", "peer", caps=caps)
        events = (json.loads(line) for line in (folder/"native.jsonl").read_bytes().splitlines())
        warnings = [row["event"]["event"]["message"] for row in events if row["kind"] == "event"
                    and row["event"]["event"]["type"] == "warning"]
        check(any(reason in w for w in warnings) and r["delivered"] and len(r["requests"]) == 3
              and not any(p["child"] for p in r["requests"]), "parent reservation lost")
        guards[key] = dict(caps=caps, reason=reason, delivered=r["delivered"], requests=len(r["requests"]))
    write_json(root/"REHEARSAL.json", dict(binary=digest(binary), source=digest(Path(__file__)),
                                          groups=result, guards=guards))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    for flag in ("--binary", "--output"):
        parser.add_argument(flag, type=Path, required=True)
    asyncio.run(main(parser.parse_args()))
