"""Native named sessions, separated synthetic evaluations and local HTTP only.

The scripted model may control its own working practices. Only the operator
channel supplies outcomes. Check the retained state and the next actual
packet after reopening, including refusals, reversals and manual pauses.
"""
import argparse
import asyncio
import json
from pathlib import Path

import case_decisions_loopback as cases
import effort_loopback as e
import method_purpose_cost_loopback as depot
import method_scope_loopback as s
from continuation_behavior_trial import check, digest, write_json
from decision_adoption_trial import grade
from guide_result_loopback import query
from method_scope_loopback import (
    Cycle, LIMITS, LIST, LOOK, actions, back, from_originals, isolated, offer, operator, pace,
    prompt, report, signal, snapshot, t,
)

SHELF = "shelve_method"
KEEP = "keep_method"
RESTORE = "recheck_method"
MISSED = "missed_condition"
EARLY = "premature_answer"
SEARCH = "unproductive_search"
REVIEW = "redundant_review"


def measured(lab, ch, **facts):
    result = cases.record(lab, ch)
    attempts = ch[-1].attempts
    check([q["bytes"] for r in lab.rows.values() for q in r["surface"]]
          == [a["input_bytes"] for a in attempts], "lost request or wrong cost")
    return dict(**result, bytes=sum(q["input_bytes"] for q in attempts), **facts)


async def rate(lab, ch, row, result, reason=None, *, revision=0, accepted=True):
    args = report(row, revision, result)
    if reason:
        args["reason"] = reason
    before = snapshot(lab, row)
    _, latest = await operator(lab, ch, [args, query(row)], [accepted, True])
    view, = [v for v in latest["replies"] if v["turn_id"] == row["turn"]]
    if accepted:
        check(view.get("reason") == reason and view["result"] == result
              and view["feedback_revision"] == revision+1, "operator judgment did not round-trip")
    else:
        check(snapshot(lab, row) == before, "rejected report changed the record")
    return view


async def manage(lab, ch, label, action=None, *, old=None, drift=False, accepted=True, mode="adaptive"):
    undo = []

    def decide(notes):
        tool, item, token = offer(notes)
        if accepted:
            check(item.get(action) and action in actions(lab.latest), "action not offered")
            if action == SHELF:
                check(item["private_claim"]["focus"] == s.NAME, "incomplete private claim")
        if drift:
            source = lab.project / t.PATHS[0]
            data = source.read_bytes()
            source.write_bytes(data + b"# another revision\n")
            undo.append(lambda: source.write_bytes(data))
        return tool, dict(op="manage_learning", candidate=old or token, action=action)

    def finish():
        if undo:
            undo.pop()()
        return "I inspected these observations."

    row = await lab.ask(ch, label, [LIST, decide] if action else [LIST],
                        question=prompt("Review the local practice on " + label + "."),
                        effort_guidance=mode, answer=finish)
    check(row["delivered"] and not row["approvals"] and not row["writes"], "unexpected authority")
    _, item, token = offer(row["surface"][1]["cards"])
    events = [v for v in t.events(lab.root / label) if v["type"] == "guide_learning_changed"]
    check(len(events) == int(bool(action) and accepted), "unexpected edit")
    for i, packet in enumerate(lab.packets):
        if i != 1:
            check(SHELF not in actions(packet), "out-of-turn shelving")
    if action:
        out = t.note_output(lab.root / label)[-1]
        check(out["ok"] == accepted, "incorrect admission")
        if accepted:
            data = json.loads(out["model_content"])
            check(data["action"] == events[0]["action"] == action and data["persistence"] == "checkpoint"
                  and not data["notes_changed"] and not data["publication_changed"], "uncommitted control")
            if action == SHELF:
                check(out["metadata"]["method_control"]["shelved"] and not data["session_eligible"],
                      "a shelf must suppress active use")
    return dict(row=item, token=token, prompt=row["surface"][0]["cards"].get("method_attention"))


async def independent_read(lab, ch, label, *, question=None, wrong=False, mode="adaptive", expect_watch=True):
    await lab.switch(ch)
    row = await lab.ask(ch, label, t.READS[:1], additional={0: [t.READS[1]]}, effort_guidance=mode,
                        question=question or prompt("Inspect the current assignment at " + label + "."),
                        answer=lambda: from_originals(lab, wrong=wrong))
    isolated(lab)
    proof = snapshot(lab, row)
    stamp = proof["grounding"].get("shelf")
    check("method_use" not in proof and not signal(row)
          and not any("method_fit" in json.dumps(q["tools"]) for q in lab.packets if q.get("tools")),
          "a parked method reached another task")
    check(bool(stamp) == expect_watch, "wrong observation period")
    if stamp:
        check(len(stamp) == 64 and all(stamp not in json.dumps(q) for q in lab.packets), "exposed shelf binding")
    check(grade(row["answer"], s.EXPECTED)["score"] == 3-int(wrong), "bad scripted outcome")
    return row


async def shelf(binary, helper, root):
    lab = Cycle(binary, root, helper, s.seed)
    with t.session.transport(root, LIMITS) as ch:
        author = await e.setup(lab, ch)
        owner = author["task"]
        before = snapshot(lab, author)
        old = await e.answer(lab, ch, "active")
        await rate(lab, ch, old, "worked")
        await back(lab, ch, owner)
        disabled = await manage(lab, ch, "off", mode=None)
        check(SHELF not in disabled["row"], "unrequested maintenance control")
        seen = await manage(lab, ch, "available")
        check(seen["row"][SHELF], "no shelf option")
        await manage(lab, ch, "stale", SHELF, old=seen["token"], accepted=False)
        await manage(lab, ch, "drift", SHELF, drift=True, accepted=False)
        check(snapshot(lab, author) == before, "invalid control changed method")
        await manage(lab, ch, "park", SHELF)
        parked = snapshot(lab, author)["method"]
        check(parked["control"]["state"] == "shelved" and parked["claim"] == before["method"]["claim"],
              "lost private practice")
        await independent_read(lab, ch, "disabled-reader", mode=None, expect_watch=False)
        first = await independent_read(lab, ch, "first")
        await back(lab, ch, owner)
        ungraded = await manage(lab, ch, "unrated")
        check(not ungraded["prompt"] and "shelved_demand" not in ungraded["row"], "unrated vote")
        await rate(lab, ch, first, "worked")
        second = await independent_read(lab, ch, "second", question=prompt("Inspect the current assignment at first."))
        await rate(lab, ch, second, "worked")
        await back(lab, ch, owner)
        repeated = await manage(lab, ch, "same-question")
        check(not repeated["prompt"] and repeated["row"]["shelved_demand"] == [
            dict(index=0, tasks=2, questions=1, corrected=0)], "duplicate question woke the author")
        bad = await independent_read(lab, ch, "new-condition", wrong=True)
        await rate(lab, ch, bad, "needs_correction", MISSED)
        await back(lab, ch, owner)
        acknowledged = await manage(lab, ch, "leave-cold", KEEP)
        alert = acknowledged["prompt"]
        check(alert["reason"] == "shelved_correction" and alert["counts"]["missed_condition"] == 1
              and alert["counts"]["corrected"] == 1 and alert["case_index"] == 0
              and acknowledged["row"][KEEP]["reason"] == alert["reason"], "lost correction")
        quiet = await manage(lab, ch, "acknowledged")
        check(not quiet["prompt"] and KEEP not in quiet["row"]
              and snapshot(lab, author)["method"]["control"] == parked["control"], "acknowledgment revived practice")
        await rate(lab, ch, bad, "withdrawn", revision=1)
        clean = await manage(lab, ch, "withdrawn")
        check(not clean["prompt"] and clean["row"]["shelved_demand"] == repeated["row"]["shelved_demand"],
              "withdrawn alert remained")
        later = await independent_read(lab, ch, "again")
        await rate(lab, ch, later, "worked")
        await back(lab, ch, owner)
        changed = await manage(lab, ch, "recheck-changed", RESTORE, drift=True, accepted=False)
        check(changed["prompt"]["reason"] == "shelved_demand"
              and snapshot(lab, author)["method"]["control"] == parked["control"], "unsafe reactivation")
        reopened = await manage(lab, ch, "restore", RESTORE)
        restored = snapshot(lab, author)["method"]
        check(restored["control"]["state"] == "active"
              and restored["control"]["replaces"] == parked["control"]["id"]
              and restored["bindings"] == parked["bindings"], "lost binding")
        probe = await e.answer(lab, ch, "restored-reader")
        check(signal(probe)["same_profile"] == {"originals_worked": 1}
              and "shelf" not in snapshot(lab, probe)["grounding"], "credited the method for unseen work")
        await back(lab, ch, owner)
        await manage(lab, ch, "again-cold", SHELF)
        fresh = await manage(lab, ch, "new-period")
        check(not fresh["prompt"] and "shelved_demand" not in fresh["row"], "old observation entered a new period")
        events = list(t.events(lab.root / "again-cold"))
        before_list, while_list, after_list = [v["selected"] for v in events if v["type"] == "context_prepared"]
        def ids(records):
            return {v["item_id"] for v in records}
        removed = ids(before_list) - ids(while_list)
        check(removed and removed <= ids(after_list)
              and all(v["kind"] == "AssistantMessage" for v in before_list if v["item_id"] in removed),
              "wanted optional assistant history to return after the listing")
        report = [v["report"] for v in events if v["type"] == "tool_surface_planned"][1]
        check(report["estimated_input_tokens"] <= report["input_budget_tokens"], "list exceeded budget")
        active_bytes = lab.rows["park"]["surface"][1]["tool_bytes"]
        shelved_bytes = lab.rows["acknowledged"]["surface"][1]["tool_bytes"]
        check(active_bytes > shelved_bytes, "unused authoring schema remained on a shelf")
        return measured(lab, ch, correction=alert["counts"], recurrence=reopened["prompt"]["counts"],
                        active_tool_bytes=active_bytes, shelved_tool_bytes=shelved_bytes,
                        temporary_omissions=len(removed), recovered=len(removed & ids(after_list)),
                        list_input=report["estimated_input_tokens"], list_budget=report["input_budget_tokens"],
                        refused=3, old_votes=1, acknowledgment_preserved=True, new_period=True)


async def pause_control(binary, helper, root):
    lab = Cycle(binary, root, helper, s.seed)
    with t.session.transport(root, LIMITS) as ch:
        author = await e.setup(lab, ch)
        prior = snapshot(lab, author)
        def forged(notes):
            tool, item, token = offer(notes)
            check(SHELF in item, "missing real candidate for negative control")
            return tool, dict(op="manage_learning", action=SHELF, candidate=token, reason=MISSED)

        await lab.ask(ch, "forged", [LIST, forged], question=prompt("Inspect the practice before pausing."),
                      effort_guidance="adaptive")
        check(not t.note_output(root / "forged")[-1]["ok"] and snapshot(lab, author) == prior
              and not any(v["type"] in {"guide_learning_changed", "guide_reply_reported"}
                          for v in t.events(root / "forged")), "a model could grade its practice")
        await manage(lab, ch, "pause", s.PAUSE)
        reader = await independent_read(lab, ch, "paused-reader", wrong=True, expect_watch=False)
        await rate(lab, ch, reader, "needs_correction", EARLY)
        await back(lab, ch, author["task"])
        before = await manage(lab, ch, "no-nudge")
        check(not before["prompt"] and "shelved_demand" not in before["row"], "pause became a watch")
        await manage(lab, ch, "resume", RESTORE)
        await manage(lab, ch, "cold", SHELF)
        resumed = await manage(lab, ch, "restore-disabled", RESTORE, mode=None)
        check(not resumed["prompt"] and resumed["row"][RESTORE], "no way to leave a shelf with forecasts off")
        check(signal(await e.answer(lab, ch, "visible"))["focus"] == s.NAME, "practice unavailable after recheck")
        return measured(lab, ch, manual_pause=True, disabled_recheck=True, model_grading_rejected=True)


def reports(row):
    return signal(row).get("same_profile", {}).get("reported_reasons", {})


async def mistakes(binary, helper, root, why=MISSED):
    lab = Cycle(binary, root, helper, s.seed)
    with t.session.transport(root, LIMITS) as ch:
        await e.setup(lab, ch, e.practice(LOOK))
        bad = await e.answer(lab, ch, "fault", wrong=True)
        for outcome, rejected in [("worked", why), ("worked", SEARCH), ("worked", REVIEW),
                                  ("needs_correction", REVIEW)]:
            await rate(lab, ch, bad, outcome, rejected, accepted=False)
        await rate(lab, ch, bad, "needs_correction", why)
        await rate(lab, ch, bad, "worked", revision=0, accepted=False)
        await rate(lab, ch, bad, "withdrawn", why, revision=1, accepted=False)
        listing = await manage(lab, ch, "ownership")
        check(listing["row"]["reported_reason"] == why, "author lacked the reported explanation")
        inspected = await e.answer(lab, ch, "next")
        cue = pace(inspected)
        check(reports(inspected) == {why: 1} and cue["reason"] == why
              and cue["choice"] == ("inspect_uses" if why == MISSED else "compare_sources"),
              "different corrections got the same advice")
        for q in lab.packets:
            for tool in q.get("tools", []):
                check("report_guide_result" not in str(tool), "model could report its own grade")
        await rate(lab, ch, bad, "withdrawn", revision=1)
        await lab.switch(ch)
        silent = await lab.ask(ch, "removed", [], question=prompt("Recheck without the withdrawn report."),
                               effort_guidance="adaptive")
        check(not reports(silent) and why not in json.dumps(signal(silent)), "withdrawn reason influenced advice")
        return measured(lab, ch, cause=why, initial_score=2, choice=cue["choice"], refusals=6,
                        revised=True, withdrawn=True)


async def searched(lab, ch, label):
    await lab.switch(ch)
    first, other = e.reads("check")
    scan = ("search_grep", dict(pattern=s.NAME, literal=True))
    row = await lab.ask(ch, label, [first, scan], additional={0: [other]},
                        question=prompt("Check the branch for parcel " + label + "."),
                        answer=lambda: from_originals(lab), effort_guidance="adaptive")
    isolated(lab)
    check(grade(row["answer"], s.EXPECTED)["score"] == 3, "answer not derived from original pages")
    await e.review(lab, ch, row, "check", "search")
    return row


async def search_cost(binary, helper, root):
    lab = Cycle(binary, root, helper, s.seed)
    with t.session.transport(root, LIMITS) as ch:
        await e.setup(lab, ch, e.practice(LOOK))
        first = await searched(lab, ch, "alpha")
        await rate(lab, ch, first, "worked", REVIEW, accepted=False)
        await rate(lab, ch, first, "worked", SEARCH)
        second = await searched(lab, ch, "beta")
        check(reports(second) == {SEARCH: 1} and pace(second)["reason"] != "search_cost_reported",
              "one report displaced a check")
        await rate(lab, ch, second, "worked", SEARCH)
        short = await e.answer(lab, ch, "less", prediction="check")
        check(reports(short) == {SEARCH: 2} and pace(short)["reason"] == "search_cost_reported"
              and pace(short)["choice"] == "compare_sources", "missed recurring search cost")
        required = await e.answer(lab, ch, "required", prediction=None, fit="verify")
        check(pace(required)["reason"] == "verification_requested", "cost hint superseded a verification decision")
        await rate(lab, ch, second, "withdrawn", revision=1)
        again = await e.answer(lab, ch, "ordinary", prediction="check")
        check(reports(again) == {SEARCH: 1} and pace(again)["reason"] != "search_cost_reported",
              "old expense persisted")
        return measured(lab, ch, early=pace(second)["reason"], after=pace(short)["reason"],
                        after_withdraw=pace(again)["reason"], verification=pace(required)["reason"])


async def review_cost(binary, helper, root):
    lab = Cycle(binary, root, helper, depot.seed)
    with t.session.transport(root, LIMITS) as ch:
        await cases.origin(lab, ch)
        for label in ("wharf", "dock"):
            row = await cases.decide(lab, ch, label, independent=True, assess=False,
                                     question=t.FOLLOW + f" Check the next {label} dispatch. OPERATOR_ONLY")
            await rate(lab, ch, row, "worked", SEARCH, accepted=False)
            await rate(lab, ch, row, "worked", REVIEW)
            e.expect_schema(lab, True)
        reconsidered = await cases.decide(lab, ch, "later", independent=False, assess=False,
                                          question=t.FOLLOW + " Inspect the manifest.")
        check(reports(reconsidered) == {REVIEW: 2} and pace(reconsidered)["reason"] == "review_cost_reported"
              and not reconsidered["child"], "review feedback did not change the choice")
        await rate(lab, ch, row, "needs_correction", MISSED, revision=1)
        caution = await cases.decide(lab, ch, "revised", independent=False, assess=False,
                                     question=t.FOLLOW + " Consider another route.")
        check(reports(caution) == {REVIEW: 1, MISSED: 1}
              and pace(caution)["reason"] == "review_needed_correction", "cost displaced contrary evidence")
        return measured(lab, ch, before=pace(row)["reason"], after=pace(reconsidered)["reason"],
                        after_correction=pace(caution)["reason"])


async def compatibility(binary, helper, root, base):
    lab = Cycle(base, root, helper, s.seed)
    with t.session.transport(root, LIMITS) as ch:
        source = await e.setup(lab, ch)
        old = await e.answer(lab, ch, "old")
        await rate(lab, ch, old, "worked")
        legacy = snapshot(lab, old)
        lab.binary = binary
        probe = await e.answer(lab, ch, "same")
        check(not reports(probe) and snapshot(lab, old) == legacy
              and signal(probe)["same_profile"]["originals_worked"] == 1, "backfilled earlier reports")
        await back(lab, ch, source["task"])
        await manage(lab, ch, "archive", SHELF)
        check(snapshot(lab, source)["method"]["control"]["state"] == "shelved", "migration failed")
        return measured(lab, ch, previous_grade_preserved=True)


async def main(args):
    runs = {}
    tests = [("compatibility", compatibility, [args.base]), ("shelf", shelf, []),
             ("manual", pause_control, []), ("condition", mistakes, [MISSED]),
             ("premature", mistakes, [EARLY]), ("search", search_cost, []), ("review", review_cost, [])]
    for label, run, options in reversed(tests) if args.reverse else tests:
        runs[label] = await run(args.binary, args.helper, args.output / label, *options)
        print(label, runs[label], flush=True)
    totals = {k: sum(x[k] for x in runs.values()) for k in ("turns", "requests", "children", "bytes")}
    write_json(args.output / "LIFECYCLE.json", dict(binary=digest(args.binary), helper=digest(args.helper),
               base=digest(args.base), reverse=args.reverse, scripted=True, cases=runs, **totals))
    print("Learning lifecycle", totals)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    for key in ("binary", "base", "helper", "output"):
        parser.add_argument("--" + key, type=Path, required=True)
    parser.add_argument("--reverse", action="store_true")
    asyncio.run(main(parser.parse_args()))
