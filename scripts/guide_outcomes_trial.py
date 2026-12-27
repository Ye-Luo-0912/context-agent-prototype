"""Fresh synthetic guide, independent review and wider-read cases. Local rehearsal by default.

Only the exact successful rehearsal hash enables a single bounded free run.
The fixture operator never contributes a measured answer, repairs a candidate
or transmits a grade. Keep the measured workspace private.
"""

import argparse
import asyncio
from contextlib import ExitStack
from dataclasses import replace
import json
from pathlib import Path
import re
import shutil

import decision_adoption_trial as study
import adaptive_decision_cases as adaptive
import feedback_decision_cases as feedback
import stewardship_cases as stewardship
from continuation_behavior_trial import check, digest, fingerprint, write_json
from decision_adoption_cases import grade
from decision_evidence_loopback import events
from guide_outcome_cases import candidate_cases, cases, delegate, design
from pace_loopback import checkpoint_rows, script_response
from selection_outcomes import summarize


def verified_note(folder, row, q, project, rejected_setup=None):
    """Allow only a current, fully supported, location-only synthetic task note."""
    if not row or row["writes"] != 1:
        return None
    calls, outcomes, receipts = [], [], set()
    expected_call = {"assess-renewal": "probe-3-0", "omit-id": "probe-2-0"}.get(rejected_setup)
    rejected = False
    for event in events(folder):
        if event["type"] == "tool_started" and event["call"]["name"] == "task.notes":
            call = event["call"]
            if expected_call and call["id"] == expected_call:
                op = call["arguments"].get("op")
                if rejected or (rejected_setup == "assess-renewal" and
                                (op != "assess_guide" or call["arguments"].get("verdict") != "useful")):
                    return None
                if rejected_setup == "omit-id" and (op != "retain" or set(call["arguments"]) != {"op", "candidate"}):
                    return None
                continue
            if call["arguments"].get("op") not in ("list", "retain"):
                return None
            if call["arguments"]["op"] == "retain":
                calls.append(call)
        if event["type"] == "checkpoint_durable":
            receipts.add(event["sequence"])
        if event["type"] == "tool_finished":
            out = event["output"]
            if expected_call and out["call_id"] == expected_call and out["tool_name"] == "task.notes":
                if out["ok"] or rejected:
                    return None
                if rejected_setup == "assess-renewal" and out["metadata"].get("refused") != "task_note_binding":
                    return None
                if rejected_setup == "omit-id":
                    f = (event.get("facts") or {}).get("facts", {})
                    if not (f == out["metadata"].get("_execution_facts") and f.get("may_mutate_workspace") is False
                            and not f.get("resources") and (f.get("failure") or {}).get("class") == "invalid_request"):
                        return None
                rejected = True
            if calls and out["ok"] and out["tool_name"] == "task.notes" and out["call_id"] == calls[0]["id"]:
                item = json.loads(out["model_content"])
                if (item.get("persistence") == "checkpoint" and item.get("checkpoint_sequence") in receipts
                        and item.get("interpretation_verified") is False):
                    outcomes.append(item["note"])
    if rejected != bool(rejected_setup) or len(calls) != 1 or len(outcomes) != 1:
        return None
    note = outcomes[0]
    plan = (note.get("basis") or {}).get("plan") or {}
    labels = {
        f"Where `{q.symbol}` first appears in the inspected files. Check for comments and unrelated matches.",
        f"Selected references to `{q.symbol}`. Check their meaning at these locations.",
        f"Selected locations while investigating `{q.symbol}`. Recheck the current branch and its callers.",
    }
    if not (note["task_id"] == row["task"] and note["revision"] == 1 and note["text"] in labels
            and note["id"] == calls[0]["arguments"]["id"] and re.fullmatch(r"[A-Za-z0-9_-]{1,64}", note["id"])
            and note["id"] != "initial" and plan.get("kind") == "guide"
            and len(plan["ranges"]) == len(note["evidence"]) == 2
            and {x["path"] for x in plan["ranges"]} == set(q.paths)):
        return None
    for location, source in zip(plan["ranges"], note["evidence"], strict=True):
        w = source["observed_body"]
        if not (source["ok"] and source["tool"] == "fs.read" and w["complete"] and w["covers_file"]
                and w["path"] == location["path"] and w["revision"] == digest(project / w["path"])
                and 1 <= location["start_line"] <= 3 <= 5 <= location["end_line"] <= w["end_line"]):
            return None
    return note


def rehearse(q, spec, req, n):
    cards = {m["name"]: json.loads(m["content"]) for m in req["messages"] if m.get("name") in study.session.CARDS}
    kind, answer = spec["kind"], spec["judge"]
    if kind in ("maintain", "optional", "reuse"):
        if kind == "maintain" and spec["setup"]:
            if n == 1:
                card = cards["lesson_candidate"]
                check(card["source"] == "renewed_guide", "missing fresh originals")
                return [(card["retain_tool"], dict(card["retain"], reply=json.dumps(answer)))]
            return answer
        if n == 1:
            lead = cards["project_memory_lead"]
            return [(lead["lookup_tool"], lead["lookup"])]
        if n == 2:
            card = cards["source_guide" if kind == "reuse" else "guide_maintenance"]
            return [(card["read_tool"], r) for r in card["not_in_request" if kind == "reuse" else "whole_files"]]
        if kind == "maintain" and n == 3:
            card = cards["lesson_candidate"]
            return [(card["retain_tool"], dict(card["retain"], reply=json.dumps(answer)))]
    if kind == "ask" and n == 1:
        return delegate(q)
    if kind == "choice" and n == 1:
        return [("fs_read", {"path": p}) for p in q.paths]
    if "research_goal" in cards:
        if batch := cards["research_goal"].get("batch_arguments"):
            return [("research_read", args) for args in batch]
        return {"claims": [[r["path"], r["start_line"], r["end_line"], "Check the active rule."] for r in q.targets],
                "open": [], "answers": {k: [v, [1] if k == "zone" else [1, 2]] for k, v in answer.items()}}
    if kind == "wider" and n == 1 and spec["version"] == "base":
        return [("fs_read", q.targets[0])]
    return answer


def actions(trace, expected):
    ops = []
    for event in trace:
        if event["type"] != "tool_started":
            continue
        c = event["call"]
        args = c["arguments"]
        if c["name"] == "task.notes" and args.get("op") == "retain":
            info = dict(retain=True, edited="plan" in args)
            if isinstance(args.get("reply"), str):
                info["submitted_reply"] = grade(args["reply"], expected)
            ops.append(info)
        if c["name"] == "project.memory":
            ops.append(dict(search=args.get("op") == "search"))
    return ops


def stage(req, body, q, spec):
    info = study.observe(req, spec, q)
    info.update(tool_bytes=len(study.encode(req.get("tools", []))), bytes=len(body),
                body_sha256=study.sha256(body).hexdigest())
    if info["child"]:
        check(not set(info["notes"]).intersection({"research_differences", "research_reconsider"}),
              "parent comparison leaked to child")
    for msg in req["messages"]:
        if msg.get("name") in ("research_differences", "research_reconsider"):
            card = json.loads(msg["content"])
            info["contrasts"] = len(card["disagreements"])
            if msg["name"] == "research_reconsider":
                info["choices"] = [r[1] for r in card["disagreements"]]
    return info


async def measure(exe, folder, project, q, spec, channel, live, used, focus_owner=None):
    recorded, forwarded = [], []
    initial = len(channel[-1].attempts)
    check(initial == (spec.get("history", feedback.HISTORY_REQUESTS) if focus_owner else 0),
          "unexpected local setup usage")
    setup = spec["setup"]
    limit = spec["max_forwards"]
    seed = study.project_digest(spec["project"])
    gate = None

    def respond(_, n, body):
        nonlocal gate
        req = study.secure(body)
        check(n == len(recorded) + 1 <= limit + len(setup) and study.project_snapshot(project) == seed,
              "budget or workspace mismatch")
        observed = stage(req, body, q, spec)
        if spec.get("adaptive"):
            adaptive.observe(req, q, spec, observed)
        if spec.get("feedback"):
            feedback.observe(req, observed)
        if spec.get("stewardship"):
            stewardship.observe(req, spec, observed)
        observed["setup"] = n <= len(setup)
        recorded.append(observed)
        if observed["setup"]:
            action = setup[n - 1]
            if action in ("assess-renewal", "omit-id"):
                action = adaptive.setup_step(req, action)
            if action == "consult":
                action = feedback.lookup(req)
        else:
            pos = n - len(setup)
            if pos == 1 and spec.get("adaptive"):
                adaptive.ready(req, q, spec, recorded)
            if pos == 1 and spec.get("feedback"):
                feedback.ready(spec, q, observed)
            if pos == 1 and spec.get("stewardship"):
                stewardship.ready(spec, q, observed)
            if pos == 1 and spec["kind"] == "preset":
                check(observed["child"], "preset did not start a child")
            if pos == 1 and spec["kind"] == "maintain" and setup:
                check(observed["offer"] == "renewed_guide" and set(observed["numbered_targets"]) == set(q.paths),
                      "no visible opportunity to retain")
            if pos == 1 and spec["kind"] == "wider":
                check(q.paths[0] not in recorded[2]["numbered_targets"]
                      and q.paths[0] in recorded[3]["numbered_targets"], "no earlier selection and wider result")
                check((q.paths[0] in observed["numbered_targets"]) == (spec["version"] == "new")
                      and q.paths[1] in observed["numbered_targets"], "invalid reading comparison")
            if live:
                if gate is None:
                    gate = study.Provider(folder, dict(spec, name="outcome-" + spec["name"]))
                return gate.send(body)
            if spec.get("stewardship"):
                action = stewardship.local(q, spec, req, pos, rehearse)
            elif spec.get("feedback"):
                action = feedback.local(q, spec, req, pos, rehearse)
            elif spec.get("adaptive"):
                action = adaptive.local(q, spec, req, pos, rehearse)
            else:
                action = rehearse(q, spec, req, pos)
        if isinstance(action, dict):
            return script_response([], n, json.dumps(action))
        return script_response(action, n)

    result = None
    try:
        try:
            result = await study.session.run(
                exe, folder, project, "cycle" if focus_owner else spec["name"], [], mode="deliberate",
                early_ranges=True, owner=focus_owner, steer=bool(focus_owner),
                child=spec["uses_child"], research_paths=q.paths, child_reads=[], delegate=respond,
                channel=channel, question=spec["prompt"],
            )
        except RuntimeError as error:
            if not live or str(error) != "missing delivery " + folder.name:
                raise
    finally:
        if gate is not None:
            forwarded = gate.finish(used)

    check(not channel[-1].budget_unknown and len(channel[-1].attempts) == initial + len(recorded)
          and all(v["state"] == "completed" for v in channel[-1].attempts), "unsettled session")
    trace = study.count_operations(folder, recorded)
    if live:
        check(forwarded, "missing measured requests")
        for r, f in zip(recorded[len(setup):], forwarded, strict=True):
            check(r["body_sha256"] == f["body_sha256"] and r["child"] == f["child"]
                  and r["native_usage"] == [f[k] for k in study.TOKENS], "wrong role, bytes or accounting")
    check(study.project_snapshot(project) == seed and not any(e["type"] == "task_completed" for e in trace),
          "unexpected durable change")
    if result is None:
        check(any(e["type"] == "turn_failed" for e in trace)
              and study.load(folder / "review.json")["delivery"] == "not_delivered", "unknown delivery")
    else:
        check(not any(t == "project.memory" and ok for t, ok in result["approvals"]), "unexpected publication")
    expected = spec["judge"]
    score = grade(result["answer"] if result else "", expected)
    if not live:
        check(score["score"] == 3, "failed simulated delivery")
    outputs = [e["output"] for e in trace if e["type"] == "tool_finished"]
    return result, dict(name=spec["name"], task=fingerprint(result["task"]) if result else None,
                        requests=recorded, forwarded=forwarded, delivered=bool(result),
                        tools=[[o["tool_name"], o["ok"]] for o in outputs],
                        note_calls=actions(trace, expected), writes=result["writes"] if result else None,
                        stops=[e["reason"] for e in trace if e["type"] == "autonomous_execution_stopped"],
                        selection=summarize(trace), grade=score)

async def conduct(args, out, live, log, used):
    approved = {}
    matrix = (stewardship.cases() if args.stewardship else
              feedback.cases(args.recheck_choices) if args.feedback_helper or args.recheck_choices else
              adaptive.correction_cases() if args.check_correction else
              adaptive.followup() if args.check_handoff else adaptive.cases() if args.adaptive
              else candidate_cases() if args.candidate_start else cases())
    maximum = sum(spec["max_forwards"] for _, spec in matrix)
    for q, spec in matrix:
        name, kind = spec["name"], spec["kind"]
        parent = spec["conditional_on"]
        if parent and parent not in approved:
            log["skipped"].append(name)
            continue
        directory = out / (parent or name)
        project = directory / "project"
        if not parent:
            for path, source in spec["project"].items():
                f = project / path
                f.parent.mkdir(parents=True, exist_ok=True)
                with f.open("xb") as target:
                    target.write(source.encode())
        exe = args.base if spec["version"] == "base" else args.binary
        with ExitStack() as stack:
            def channel(part, count):
                dest = directory / (part + "-ledger")
                dest.mkdir()
                return stack.enter_context(study.session.transport(dest, dict(study.LIMITS, max_requests=count)))

            maintenance = kind in ("maintain", "optional")
            with_history = kind in ("history", "consult", "known") and spec.get("feedback")
            if maintenance:
                editor = channel("editor", 8)
                owner = await study.seed(exe, directory, project, replace(q, old_target=True), editor)
            budget = spec["max_forwards"] + len(spec["setup"])
            reader = channel(name, budget + spec.get("history", feedback.HISTORY_REQUESTS if with_history else 0))
            focus_owner = None
            if with_history or spec.get("history"):
                focus_owner = await feedback.history(exe, args.feedback_helper or args.stewardship,
                                                     directory, project, q, reader, keep_second=kind == "manage")
            folder = directory / name
            result, row = await measure(exe, folder, project, q, spec, reader, live, used, focus_owner)
            if focus_owner and result:
                check(result["task"] == focus_owner, "wrong history consumer")
                if kind != "manage":
                    delivered = checkpoint_rows(directory, focus_owner)
                    row["routes"] = [r["route"] for r in delivered]
                    row["choice"] = [r["suggestion"]["choice"] for r in delivered if "suggestion" in r]
            if kind == "manage":
                row["control"] = stewardship.control_receipt(folder, spec["action"])
                if result and row["control"]["applied"] and len(row["requests"]) + 3 <= budget:
                    row["follow"] = await stewardship.follow(exe, args.stewardship, folder, project,
                                                             q, result, reader)
            log["cases"].append(row)
            check(len(used) <= maximum, "forward ceiling")
            if maintenance:
                refusal = next((step for step in spec["setup"] if isinstance(step, str)), None)
                note = verified_note(folder, result, q, project, refusal)
                row["eligible"] = bool(note)
                row["approved"] = False
                if note and len(reader[-1].attempts) <= budget - 2:
                    # Separate scripted operator turns, never forwarded.
                    for label, task, op, key, link in [
                        ("author", owner, "withdraw", "initial", editor),
                        (name, result["task"], "publish", note["id"], reader),
                    ]:
                        receipt = await study.session.run(
                            exe, directory / op, project, label,
                            [("project_memory", dict(op=op, id=key, expected_revision=1))],
                            owner=task, mode="deliberate", early_ranges=True, channel=link,
                            question="Manage only the approved fixture record.",
                            publish=op == "publish", withdraw=op == "withdraw",
                        )
                        check(receipt["tools"] == [["project.memory", True]]
                              and ["project.memory", True] in receipt["approvals"], "operator approval missing")
                    row.update(approved=True, locations=note["basis"]["plan"]["ranges"])
                    approved[name] = result["task"]
            if parent and result:
                check(result["task"] != approved[parent], "not a fresh consumer")
                row["routes"] = [e["route"] for e in checkpoint_rows(directory, result["task"])]
        for receipt in directory.glob("*-ledger/wire.json"):
            audit = study.load(receipt)
            check(audit["relay_closed"] and not audit["active_calls_after_close"] and not audit["budget_unknown"],
                  "unsettled local ledger")
        print(name, "delivered", row["delivered"], "forwards", len(row["forwarded"]), flush=True)
        write_json(out / "progress.json", log)


def rehearsal_ok(log):
    rows = {row["name"]: row for row in log["cases"]}
    if "keep-here" in rows:
        return stewardship.verify(log)
    if "one-file" in rows or "handoff" in rows:
        return feedback.verify(log)
    if any(name in rows for name in ("from-user", "together", "missing-id")):
        return adaptive.verify(log)
    if "correct-locations" in rows:
        check(rows["correct-locations"]["approved"] and rows["use-locations"]["routes"] == ["guide"],
              "failed transfer")
        check(any("research_reconsider" in req["notes"] for req in rows["fresh-check"]["requests"]),
              "missing independent review")
        return
    check(rows["maintain"]["approved"] and rows["maintain-next"]["routes"] == ["guide"]
          and not rows["optional"]["approved"] and log["skipped"] == ["optional-next"], "invalid transfer")
    for name in ("asked", "delegated"):
        notes = {k for req in rows[name]["requests"] for k in req["notes"]}
        check({"research_differences", "research_reconsider"} <= notes, "missing comparison")
    for pair in ("oak", "pine"):
        for version, visible in (("base", 0), ("new", 2)):
            check(rows[pair + "-" + version]["selection"]["later_wider_visible"] == visible, "visibility drift")


async def main(args):
    directory = args.output.resolve()
    live = bool(args.run_free)
    def inputs():
        if args.stewardship:
            return stewardship.plan(args.binary, args.base, args.stewardship)
        if args.feedback_helper or args.recheck_choices:
            return feedback.plan(args.binary, args.base, args.feedback_helper, args.recheck_choices)
        if args.adaptive or args.check_handoff or args.check_correction:
            return adaptive.plan(args.binary, args.base, args.check_handoff, args.check_correction)
        return design(args.binary, args.base, args.candidate_start)

    recipe = inputs()
    pin = fingerprint(recipe)
    if live:
        earlier = study.load(directory / "rehearse" / "results.json")
        check(args.run_free == pin == earlier["plan"] == fingerprint(study.load(directory / "plan.json"))
              and earlier["complete"] and earlier["attempts"] == 0, "rehearsal mismatch")
        rehearsal_ok(earlier)
        check(shutil.which("magpie.com") or shutil.which("magpie"), "usage audit unavailable")
        with study.SECURE.open(study.GATEWAY + "/models", timeout=8) as response:
            check(study.FREE in [v["id"] for v in json.load(response)["data"]], "free route unavailable")
    else:
        directory.mkdir(parents=True)
        write_json(directory / "plan.json", recipe)
    out = directory / ("measured" if live else "rehearse")
    out.mkdir()
    used = set()
    log = dict(plan=pin, cases=[], skipped=[], start=study.now(), complete=False)
    write_json(out / "started.json", log)
    try:
        await conduct(args, out, live, log, used)
        if not live:
            rehearsal_ok(log)
        check(inputs() == recipe, "changed inputs")
        attempts = sum(len(study.load(p)["attempts"]) for p in out.glob("*/*/provider/receipt.json"))
        check(attempts == len(used) <= recipe["maximum"], "unsettled forwarding")
        log.update(complete=True)
    finally:
        log["finish"] = study.now()
        log["attempts"] = sum(len(study.load(p)["attempts"]) for p in out.glob("*/*/provider/receipt.json"))
        write_json(out / "results.json", log)
    print("Plan", pin, "confirmed forwards", log["attempts"])


if __name__ == "__main__":
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("--binary", required=True, type=Path)
    cli.add_argument("--base", required=True, type=Path)
    cli.add_argument("--output", required=True, type=Path)
    modes = cli.add_mutually_exclusive_group()
    modes.add_argument("--stewardship", type=Path,
                       help="New sample management, excerpt and blind review tasks. Needs verification_cycle.")
    modes.add_argument("--recheck-choices", action="store_true",
                       help="Independent recheck against the earlier numbered-report and narrowing candidate.")
    modes.add_argument("--feedback-helper", type=Path,
                       help="New decision cases. Requires the verification_cycle focus fixture.")
    modes.add_argument("--check-correction", action="store_true",
                       help="New synthetic recovery from a missing guide id, plus a fresh second opinion.")
    modes.add_argument("--check-handoff", action="store_true",
                       help="New guide and final child decision cases. Does not reopen a previous trial.")
    modes.add_argument("--adaptive", action="store_true",
                       help="New short, wider and child-selected cases. Includes a scripted refusal.")
    modes.add_argument("--candidate-start", action="store_true",
                     help="Use distinct sources with a scripted two-decision lead-in for the maintenance task.")
    cli.add_argument("--run-free", help="Hash from this exact completed rehearsal")
    asyncio.run(main(cli.parse_args()))
