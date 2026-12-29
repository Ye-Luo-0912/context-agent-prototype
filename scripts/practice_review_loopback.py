"""Exercise method economics, explicit generalization and delayed review. Local transport only."""
import argparse
import asyncio
import json
from pathlib import Path

import method_scope_loopback as s
from continuation_behavior_trial import check, digest, write_json
from decision_adoption_trial import grade
from method_purpose_loopback import (
    KEEP, QUESTIONS, batch, check_attention, decide, notice, pairs, purpose,
)
from method_scope_loopback import (
    Cycle, EXPECTED, LIMITS, LIST, LOOK, NAME, actions, back, change, from_originals,
    isolated, offer, operator, p, pace, prompt, report, signal, snapshot, t,
)

GENERALIZE = "generalize_method"
WITHDRAW = "withdraw_strategy"
FIELDS = (("base", "weekend"), ("base", "total"))
CLAIM = dict(principle="Compare the depot default and the branch that consumes it. LOCAL_ONLY_142",
             counterexample="Another caller can rewrite the rate. LOCAL_ONLY_517", unless="caller_override")
PRIVATE = ("LOCAL_ONLY_142", "LOCAL_ONLY_517")


def proposal():
    return dict(s.rule(), cases=[dict(fields=list(keys), check=LOOK, purpose="behavior", try_related=True)
                                 for keys in FIELDS])


async def control(lab, ch, label, action, *, clause=None, delay=None, accepted=True, old=None, drift=False):
    got = {}
    restore = []
    def select(notes):
        tool, row, key = offer(notes)
        got.update(row)
        got["key"] = key
        if accepted:
            check(row.get(action) and action in actions(lab.latest), "control not on offer " + label)
        body = dict(op="manage_learning", action=action, candidate=old or key)
        if clause is not None:
            body["strategy"] = clause
        if delay is not None:
            body["review_after"] = delay
        if drift:
            path = lab.project / t.PATHS[0]
            original = path.read_bytes()
            path.write_bytes(original + b"# changed while deciding\n")
            restore.append(lambda: path.write_bytes(original))
        return tool, body

    def finish():
        if restore:
            check(not t.note_output(lab.root / label)[-1]["ok"], "mutation survived a changed source")
            restore.pop()()
        return "Checked the practice against the retained evidence."

    try:
        row = await lab.ask(ch, label, [LIST, select], question=prompt("Consider what was worth learning."),
                            answer=finish)
    finally:
        for undo in restore:
            undo()
    check(row["delivered"] and not row["approvals"] and not row["writes"], "unexpected publication or write")
    changes = [e for e in t.events(lab.root / label) if e["type"] == "guide_learning_changed"]
    reply = t.note_output(lab.root / label)[-1]
    check(reply["ok"] == accepted and len(changes) == int(accepted), "wrong mutation result " + label)
    if accepted:
        event, = changes
        result = json.loads(reply["model_content"])
        check(result["action"] == event["action"] == action and result["persistence"] == "checkpoint"
              and not result["publication_changed"] and not result["notes_changed"]
              and any(e["type"] == "checkpoint_durable" and e["sequence"] == result["checkpoint_sequence"]
                      for e in t.events(lab.root / label)), "no durable receipt")
        field = "method_review" if action == KEEP else "strategy"
        check(event[field]["revision"] == result[field]["revision"]
              and not result[field]["operator_feedback_changed"] and not result[field]["other_tasks_changed"]
              and all(x not in json.dumps(event) for x in PRIVATE), "unbounded, mismatched or cross-task event")
        if action == KEEP:
            check(result[field].get("review_after") == event[field].get("review_after") == delay,
                  "wrong review threshold")
        else:
            check(result[field]["withdrawn"] == (action == WITHDRAW), "wrong strategy status")
    return got


async def inspect_work(lab, ch, label):
    entry = await s.inspect(lab, ch, label)
    cost = entry["management"]
    check(cost["min_management_rounds"] == 2*cost["changes"]
          and cost["later_decisions_saved"] >= cost["later_tasks_faster"], "invalid management comparison")
    return entry


async def read_case(lab, ch, label, which, text, *, search=False, fit="apply", feedback="worked",
                    wrong=False, require_group=None, extra_private=()):
    await lab.switch(ch)
    first, second = batch(fit)
    steps = [first]
    if search:
        steps.insert(0, ("search_grep", dict(pattern=NAME, literal=True)))
    keys = FIELDS[which]
    row = await lab.ask(ch, label, steps, question=prompt(text, keys), additional={int(search): [second]},
                        answer=lambda: from_originals(lab, keys, wrong=wrong))
    isolated(lab, (*PRIVATE, *extra_private))
    item = signal(row)
    check(row["delivered"] and not row["approvals"] and not row["child"]
          and grade(row["answer"], {k: EXPECTED[k] for k in keys})["score"] == len(keys)-int(wrong),
          "bad scored delivery")
    sample = lab.sample(row)
    usage = sample["method_use"]
    check(usage["fit"] == fit and usage["purpose"] == "behavior" and sample["searches"] == int(search),
          "missing judgment or search evidence")
    if require_group is not None:
        check(("across_cases" in item) == require_group
              and ("generalized" in usage.get("related", {})) == require_group, "wrong trial " + label)
    if feedback:
        await operator(lab, ch, [report(row, 0, feedback)], [True])
    return row, sample


async def seed_pairs(lab, ch):
    await s.publish(lab, ch)
    author = await s.original(lab, ch)
    await change(lab, ch, "declare", method=proposal())
    rows = []
    for i, (which, search) in enumerate([(0, True), (1, True), (0, False), (1, False)]):
        row, proof = await read_case(lab, ch, "baseline-"+str(i), which,
                                     ["Resolve the two depot assignments.", "Find the desk and bill."][which],
                                     search=search, require_group=False)
        check(not signal(row).get("related"), "combined advice before the owner opted in")
        rows.append((row, proof))
    check(len({r["owner"] for _, r in rows}) == 4 and len({r["question"] for _, r in rows}) == 2
          and len({r["method_use"]["scope"] for _, r in rows}) == 2
          and len({r["evidence"] for _, r in rows}) == 1, "missing independent comparisons")
    await back(lab, ch, author["task"])
    return author, [row for row, _ in rows]


async def learn(binary, helper, root):
    lab = Cycle(binary, root, helper, s.seed)
    with t.session.transport(root, LIMITS) as ch:
        author, _ = await seed_pairs(lab, ch)
        issue = await control(lab, ch, "abstract", GENERALIZE, clause=CLAIM)
        check_attention(lab, lab.rows["abstract"], "combine_cases")
        check(issue[GENERALIZE]["cases"] == [0, 1] and issue[GENERALIZE]["independent_pairs"] == 2
              and not issue["management"]["later_decisions_saved"], "controls charged as realized savings")
        edit = snapshot(lab, author)["method"]["strategy"]["edit"]
        sequence = []
        for i, (which, state) in enumerate([(0, "candidate"), (0, "candidate"),
                                            (1, "candidate"), (1, "supported"), (0, "supported")]):
            bad = i == 4
            row, proof = await read_case(lab, ch, f"try-{i}", which, "Load order " + str(408+i) + ".",
                                         require_group=True, wrong=bad,
                                         feedback="needs_correction" if bad else "worked", extra_private=[edit["id"]])
            item = signal(row)
            proposal_info = proof["method_use"]["related"]
            check(item["across_cases"] == dict(unless=CLAIM["unless"], cases=2)
                  and item["related"]["stage"] == proposal_info["stage"] == state
                  and proposal_info["generalized"] == dict(id=edit["id"], unless=CLAIM["unless"]),
                  "unsupported activation")
            cues = [s["cards"]["investigation_status"] for s in row["surface"]
                    if "investigation_status" in s["cards"]]
            check([v["phase"] for v in cues] == ["start", "review"]
                  and all(v["unless"] == "caller_override" for v in cues)
                  and cues[-1]["file_reads"]["whole"] == 2, "lost the original exception at review")
            sequence.append(dict(case=which, stage=state, reason=pace(row).get("reason")))
        halted, _ = await read_case(lab, ch, "stop", 1, "Check the amount in the next dispatch.",
                                     search=True, require_group=False)
        check(not signal(halted).get("related"), "counterexample failed to reach the sibling")
        await back(lab, ch, author["task"])
        summary = await inspect_work(lab, ch, "result")
        check(summary["strategy_status"]["state"] == "counterexample" and summary[WITHDRAW]
              and summary["private_strategy"] == CLAIM and summary["management"]["later_tasks_faster"] == 4
              and summary["management"]["corrections"] == 1 and GENERALIZE not in summary,
              "strategy evidence lost, duplicated or misattributed")
        await control(lab, ch, "remove", WITHDRAW)
        held = await inspect_work(lab, ch, "withdrawn")
        check(held["strategy_status"]["state"] == "withdrawn" and "private_strategy" not in held
              and held["management"]["min_management_rounds"] == 6 and GENERALIZE not in held,
              "withdrawal changed the user's assessment")
    return dict(turns=len(lab.rows), sequence=sequence, after_error=summary["strategy_status"],
                expense=summary["management"], withdrawal=held["management"])


async def delayed(binary, helper, root):
    lab = Cycle(binary, root, helper, s.seed)
    with t.session.transport(root, LIMITS) as ch:
        author, _ = await pairs(lab, ch)
        await back(lab, ch, author["task"])
        before = await control(lab, ch, "wait", KEEP, delay=2)
        check_attention(lab, lab.rows["wait"], "repeated_support")
        ack = snapshot(lab, author)["method"]
        check(ack["reviewed"]["review_after"] == 2 and len(ack["watched"]) == 4
              and before[KEEP]["review_after"] == [2, 4], "unbounded reminder history")
        seen = []
        for i in range(2):
            await decide(lab, ch, f"new-{i}", QUESTIONS[2+i], "apply", feedback="worked")
            await back(lab, ch, author["task"])
            row = await lab.ask(ch, f"visit-{i}", [], question=prompt("What requires attention? Do not change anything."))
            cue = notice(row)
            check("review" not in signal(row), "duplicate prompt bypassed the review delay")
            check(row["delivered"] and not row["tools"] and bool(cue) == bool(i), "wrong reminder boundary")
            seen.append(bool(cue))
        check(cue["min_management_rounds"] == 4 and cue["later_decisions_saved"] == 2
              and cue["later_tasks_faster"] == 2, "pre-list accounting disagrees with work")
        entry = await inspect_work(lab, ch, "inspect")
        check(entry["management"]["later_decisions_saved"] == 2, "repeated control credited")
        await change(lab, ch, "pause", s.PAUSE)
        await change(lab, ch, "resume", s.RECHECK)
        updated = purpose()
        updated["cases"][1]["fields"] = ["base"]
        await change(lab, ch, "edit-sibling", method=updated)
        latest = await inspect_work(lab, ch, "again")
        check(latest["management"]["changes"] == 5 and latest["management"]["min_management_rounds"] == 10
              and latest["management"]["later_decisions_saved"] == 2
              and "watched" not in snapshot(lab, author)["method"], "change hid maintenance")
    return dict(turns=len(lab.rows), prompted=seen, initially=before["management"],
                before_revision=entry["management"], after_revision=latest["management"])


async def early_problem(binary, helper, root):
    lab = Cycle(binary, root, helper, s.seed)
    with t.session.transport(root, LIMITS) as ch:
        author, _ = await pairs(lab, ch)
        await back(lab, ch, author["task"])
        await control(lab, ch, "delay", KEEP, delay=4)
        await decide(lab, ch, "bad", QUESTIONS[4], "apply", wrong=True, feedback="needs_correction")
        await back(lab, ch, author["task"])
        entry = await inspect_work(lab, ch, "urgent")
        check_attention(lab, lab.rows["urgent"], "shortcut_corrected")
        check(entry["management"]["corrections"] == 1 and "review_after" not in entry[KEEP],
              "blocker was deferrable")
        await control(lab, ch, "forbidden", KEEP, delay=2, accepted=False)
        await control(lab, ch, "acknowledge", KEEP)
        check("watched" not in snapshot(lab, author)["method"], "alert failed to clear old schedule")
        await decide(lab, ch, "after", QUESTIONS[2], "apply", search=True)
        check(signal(lab.rows["after"])["reason"] == "related_corrected", "acknowledgment cleared the harm")
    return dict(turns=len(lab.rows), horizon=4, early_warning=True, delayed_ack_refused=True)


async def evidence_change(binary, helper, root):
    lab = Cycle(binary, root, helper, s.seed)
    with t.session.transport(root, LIMITS) as ch:
        owner, controls = await pairs(lab, ch)
        await back(lab, ch, owner["task"])
        await control(lab, ch, "delay", KEEP, delay=4)
        await back(lab, ch, controls[0]["task"])
        await operator(lab, ch, [report(controls[0], 1, "withdrawn")], [True])
        await back(lab, ch, owner["task"])
        current = await inspect_work(lab, ch, "changed")
        check_attention(lab, lab.rows["changed"], "support_changed")
        check(current["related"]["pairs"] == 1 and "review_after" not in current[KEEP],
              "withdrawal retained the favorable opportunity")
    return dict(turns=len(lab.rows), horizon=4, withdrawn_support_detected=True)


async def invalidation(binary, helper, root):
    lab = Cycle(binary, root, helper, s.seed)
    with t.session.transport(root, LIMITS) as ch:
        author, controls = await seed_pairs(lab, ch)
        old = await control(lab, ch, "between", GENERALIZE, clause=CLAIM, accepted=False, drift=True)
        check("strategy" not in snapshot(lab, author)["method"], "unexpected writing on drift")
        await control(lab, ch, "expired", GENERALIZE, clause=CLAIM, accepted=False, old=old["key"])
        await control(lab, ch, "first", GENERALIZE, clause=CLAIM)
        await control(lab, ch, "repeated", GENERALIZE, clause=CLAIM, accepted=False)
        prior = snapshot(lab, author)["method"]["strategy"]["edit"]
        await read_case(lab, ch, "trial", 0, "Inspect both assignments for depot 210.", require_group=True)
        await back(lab, ch, controls[1]["task"])
        await operator(lab, ch, [report(controls[1], 1, "withdrawn")], [True])
        await read_case(lab, ch, "blocked", 0, "Confirm both branches after a withdrawal.",
                        require_group=False, search=True, feedback=None)
        await back(lab, ch, controls[1]["task"])
        await operator(lab, ch, [report(controls[1], 2, "worked")], [True])
        await back(lab, ch, author["task"])
        stale = await inspect_work(lab, ch, "stale")
        check(stale["strategy_status"]["state"] == "evidence_changed" and GENERALIZE not in stale
              and stale["management"]["later_decisions_saved"] == 0, "old support returned")
        await control(lab, ch, "withdraw", WITHDRAW)
        await control(lab, ch, "new", GENERALIZE, clause=dict(CLAIM, unless="different_conditions"))
        revised, proof = await read_case(lab, ch, "revised", 1, "Check current pricing during a change of season.",
                                         require_group=True)
        active = proof["method_use"]["related"]
        check(active["generalized"]["id"] != prior["id"]
              and signal(revised)["across_cases"]["unless"] == "different_conditions"
              and signal(revised)["related"]["worked"] == 0, "new version inherited support")
    return dict(turns=len(lab.rows), stale_refusals=3, reset_after_regrade=True)


async def isolation(binary, helper, root):
    lab = Cycle(binary, root, helper, s.seed)
    with t.session.transport(root, LIMITS) as ch:
        author, _ = await seed_pairs(lab, ch)
        await control(lab, ch, "combine", GENERALIZE, clause=CLAIM)
        declined, _ = await read_case(lab, ch, "decline", 0, "We want the constants only.",
                                       fit="different", require_group=True)
        check(pace(declined)["reason"] == "different_purpose", "dissent ignored")
        for i in range(2):
            await read_case(lab, ch, f"search-{i}", i, f"Ordinary pickup {i+23}.",
                            require_group=True, search=True)
        before, _ = await read_case(lab, ch, "dormant", 1, "Load dock number seven.",
                                     require_group=False, search=True)
        check(not signal(before).get("related"), "two retained searches ignored")
        await back(lab, ch, author["task"])
        result = await inspect_work(lab, ch, "owner")
        status = result["strategy_status"]
        check(status["state"] == "search_retained" and status["worked"] == 0
              and result["management"]["later_decisions_saved"] == 0, "search or dissent counted as saved")
    return dict(turns=len(lab.rows), strategy=status, decline_separate=True)


async def upgrade(binary, helper, base, root):
    lab = Cycle(base, root, helper, s.seed)
    with t.session.transport(root, LIMITS) as ch:
        await seed_pairs(lab, ch)
        lab.binary = binary
        entry = await inspect_work(lab, ch, "restore")
        check(entry["strategy_status"]["state"] == "available" and not entry.get(WITHDRAW)
              and entry["management"]["later_tasks_faster"] == 0,
              "old pairs backfilled an active strategy")
        await control(lab, ch, "opt-in", GENERALIZE, clause=CLAIM)
        try:
            await t.session.inspect(base, lab.project, lab.profile, "--session=cycle", "--review", "--jsonl")
        except RuntimeError as exc:
            check("strategy" in str(exc), "unrelated compatibility error")
        else:
            raise RuntimeError("an unaware reader continued with an active strategy")
        row, _ = await read_case(lab, ch, "first", 0, "Apply to the next depot with a distinct schedule.",
                                 require_group=True)
        check(signal(row)["related"]["stage"] == "candidate", "old records promoted a new strategy")
    return dict(turns=len(lab.rows), prior_read=True, prior_reader_refused=True, historical_wins=0)


async def unrelated_page(binary, helper, root):
    lab = Cycle(binary, root, helper, s.seed)
    with t.session.transport(root, LIMITS) as ch:
        author, _ = await seed_pairs(lab, ch)
        await control(lab, ch, "combine", GENERALIZE, clause=CLAIM)
        await lab.switch(ch)
        keys = FIELDS[0]
        first, second = batch("apply")
        grep = ("search_grep", dict(literal=True, pattern=NAME, method_exception="check_exception"))
        row = await lab.ask(ch, "unrelated", [first, grep, t.READS[2]], additional={0: [second]},
                            question=prompt("Check for any other exceptions.", keys),
                            answer=lambda: from_originals(lab, keys))
        isolated(lab, PRIVATE)
        receipt = lab.sample(row)
        use = receipt["method_use"]
        check(receipt["grounding"]["files"] == 3 and not receipt["grounding"]["together"]
              and "fit" not in use and "expanded" not in use, "nonmatching third file weakened the method")
        await operator(lab, ch, [report(row, 0, "worked")], [True])
        await back(lab, ch, author["task"])
        item = await inspect_work(lab, ch, "read-back")
        check(item["strategy_status"]["state"] == "trial" and item["management"]["expanded_tasks"] == 0
              and item["management"]["later_decisions_saved"] == 0, "unrelated page influenced strategy")
    return dict(turns=len(lab.rows), extra_unrelated=True, no_credit=True)


async def before_writing(binary, helper, root):
    lab = Cycle(binary, root, helper, s.seed)
    with t.session.transport(root, LIMITS) as ch:
        await s.publish(lab, ch)
        author = await s.original(lab, ch)
        early = await lab.ask(ch, "first", [], question=prompt("Consider the cost of keeping a method."))
        check(signal(early)["min_new_management_rounds"] == 2
              and signal(early)["same_pages_and_names"]["others"] == 0
              and "without_method" not in signal(early) and not early["tools"], "invented initial reuse")
        decisions = 0
        for i in range(2):
            _, receipt = await s.read(lab, ch, f"simple-{i}", QUESTIONS[2+i], feedback="worked")
            check("method_use" not in receipt and receipt["batches"] == 1, "not a direct control")
            decisions += receipt["decisions"]
        await back(lab, ch, author["task"])
        row = await lab.ask(ch, "no-write", [], question=prompt("Is this a recurring problem?"))
        cost = signal(row)["without_method"]
        check(cost == dict(tasks=2, decisions=decisions, one_batch_worked=2, problems=0)
              and not row["tools"] and not row["writes"] and "method" not in snapshot(lab, author),
              "unnecessary action or inflated prior work")

        def skip(notes):
            name, item, token = offer(notes)
            check(item["value"]["without_method"] == cost and item["skip_method"],
                  "listed work differs from pre-list work")
            return name, dict(op="manage_learning", action="skip_method", candidate=token, skip_reason="costly")

        decision = await lab.ask(ch, "mute", [LIST, skip], question=prompt("Consider avoiding maintenance."))
        stamped = snapshot(lab, author)
        check(decision["delivered"] and stamped["method_decision"]["disposition"] == {"skipped": "costly"}
              and "method" not in stamped and stamped["feedback"]["result"] == "needs_correction",
              "declining erased the failure")
        quiet = await lab.ask(ch, "quiet", [], question=prompt("Check for a new reason."))
        check(not signal(quiet) and not notice(quiet), "decline repeatedly advertised")
    return dict(turns=len(lab.rows), measured=cost, no_action_needed=True, explicit_decline=True)


TESTS = [learn, delayed, early_problem, evidence_change, invalidation, isolation, unrelated_page, before_writing]


async def main(args):
    args.output.mkdir(parents=True)
    cases = {}
    for exercise in TESTS:
        label = exercise.__name__.replace("_", "-")
        cases[label] = await exercise(args.binary, args.helper, args.output / label)
    cases["upgrade"] = await upgrade(args.binary, args.helper, args.base, args.output / "upgrade")
    summary = s.account(args.output, cases)
    summary.update(base=digest(args.base), binary=digest(args.binary), helper=digest(args.helper))
    write_json(args.output / "CONTROL.json", summary)
    print("Checked", summary["turns"], "native turns with", summary["requests"], "scripted requests")


if __name__ == "__main__":
    cli = argparse.ArgumentParser(description=__doc__)
    for key in ("binary", "helper", "base", "output"):
        cli.add_argument("--" + key, type=Path, required=True)
    asyncio.run(main(cli.parse_args()))
