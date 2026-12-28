"""Local model trials against real sessions, operator receipts and typed evidence.

There is no model provider here. The responder picks only offered actions.
"""

import argparse
import asyncio
import json
from pathlib import Path

from continuation_behavior_trial import check, digest, write_json
from decision_paths_loopback import d, independent, p, t
from guide_result_loopback import Cycle, SECOND, latest, operator, report
from guide_stewardship_loopback import LIST, LIMITS, card, check_change, command, publish
from independent_comparison_loopback import assert_blind, report as opinion
from product_trial import clean_env

DIRECT = "test_direct_related"
GUIDE = "test_guide_related"
SAME = "test_direct_same"
RETRACT = "withdraw_trial"
SEED = t.FOLLOW + " Check both current sources."


async def back(lab, ch, task):
    proc = await asyncio.create_subprocess_exec(
        str(lab.binary_helper), str(lab.profile), lab.owner, str(lab.tasks), "--return-to=" + task,
        cwd=lab.project, env={**clean_env(), "OPENAI_API_KEY": ch[-1].token},
        stdout=asyncio.subprocess.PIPE, stderr=asyncio.subprocess.PIPE,
    )
    out, _ = await asyncio.wait_for(proc.communicate(), 60)
    check(proc.returncode == 0 and out.decode().strip() == task and task != lab.owner, "failed to reactivate owner")
    lab.owner = task


def snapshot(lab, row):
    return latest(lab.root, dict(task_id=row["task"], turn_id=row["turn"]))


def actions(packet):
    return next((s["function"]["parameters"]["properties"].get("action", {}).get("enum", [])
                 for s in packet.get("tools", []) if s["function"]["name"] == "task_notes"), [])


def option(notes):
    listing = notes["guide_learning"]
    (item,) = listing["route_trials"]["options"]
    token = listing["rows"][item["row_index"]][-1]
    check(len(token) == 32, "missing listing token")
    return listing, item, token


async def change(lab, ch, name, action, *, accept=True, before=None):
    observed = {}

    def select(notes):
        listing, item, token = option(notes)
        check(action in item["actions"], f"unavailable trial action {action} on {name}")
        observed.update(item)
        if before:
            observed["after"] = before()
        return listing["tool"], {"op": listing["op"], "candidate": token, "action": action}

    def answer():
        if restore := observed.pop("after", None):
            check(not t.note_output(lab.root / name)[-1]["ok"], "accepted stale inputs")
            restore()
        return "Inspection recorded."

    row = await lab.ask(ch, name, [LIST, select], question="Review this task's past navigation choices.",
                        answer=answer)
    check(action not in actions(lab.packets[0]) and action in actions(lab.packets[1])
          and all(action not in actions(q) for q in lab.packets[2:]), "trial surface outlived the list")
    events = list(t.events(lab.root / name))
    writes = [e for e in events if e["type"] == "guide_learning_changed"]
    result = t.note_output(lab.root / name)[-1]
    check(result["ok"] == accept and len(writes) == int(accept) and not row["approvals"], "trial persistence drift")
    if accept:
        receipt = json.loads(result["model_content"])
        check(writes[0]["action"] == receipt["action"] == action
              and writes[0]["trial"]["revision"] == receipt["trial"]["revision"]
              and receipt["trial"]["withdrawn"] == (action == RETRACT)
              and receipt["trial"]["prediction_only"] and not receipt["publication_changed"]
              and not receipt["notes_changed"] and receipt["persistence"] == "checkpoint"
              and any(e["type"] == "checkpoint_durable" and e["sequence"] == receipt["checkpoint_sequence"]
                      for e in events), "trial changed something outside its scope or lacks receipt")
    return observed


async def baseline(lab, ch, name="baseline", question=SEED, **opts):
    row = await lab.ask(ch, name, [p.lookup, *t.READS[:2]], question=question, derive=True, **opts)
    sample = lab.sample(row)
    check(sample["batches"] == 3 and sample["tools"] == 3 and "strategy" not in sample,
          "baseline must be an unassisted three-batch inspection")
    return row


def trial(row):
    return p.lead(row).get("route_trial", {})


def pace(row):
    return next((item["effort"] for item in t.cards(row, "evidence_pace") if "effort" in item), {})


async def direct(lab, ch, name, question=None, **opts):
    return await lab.ask(ch, name, [t.READS[0]], additional={0: [t.READS[1]]}, derive=True,
                         question=question or (t.FOLLOW + " Inspect the " + name + " path."), **opts)


async def evolution(exe, helper, root):
    lab = Cycle(exe, root, helper)
    log = []
    with t.session.transport(root, LIMITS) as ch:
        await publish(lab, ch)
        source = await baseline(lab, ch)
        cost = lab.sample(source)
        old = await change(lab, ch, "propose", DIRECT)
        anchor = snapshot(lab, source)["proposal"]["edit"]
        check(old["baseline"]["batches"] == 3 and anchor["basis_turn"] == source["turn"]
              and anchor["revision"] == 1, "wrong initial basis")
        for label, expected in [("one", "proposed"), ("two", "observed"), ("slow", "supported"),
                                ("again", "counterexample")]:
            await lab.switch(ch)
            if label == "slow":
                row = await lab.ask(ch, label, [("search_grep", dict(literal=True, pattern="HarborRoute")),
                                                *t.READS[:2]], extra="Double check both paths.", derive=True)
            else:
                row = await direct(lab, ch, label)
            cue, actual = trial(row), lab.sample(row)
            check(cue["state"] == expected and actual["evidence"] == cost["evidence"], "unmatched comparison")
            check((cue.get("try") == "direct") == (expected != "counterexample")
                  and actual.get("trials", []) == ([] if expected == "counterexample" else [anchor["id"]]),
                  "wrong adoption or continued advice after failure")
            check("feedback" not in actual, "self grading")
            log.append([expected, cue["observations"]["saved"], cue["observations"]["no_gain"],
                        actual["batches"], actual["decisions"]])
            if label == "one":
                check(pace(row).get("choice") == "answer_if_supported", "no optional reply opportunity")
            if label == "again":
                check(pace(row).get("reason") == "counterexample", "ignored conflict after reading")
        check(log[-1][1:3] == [2, 1], "contrary evidence disappeared")
        await back(lab, ch, source["task"])
        review = await change(lab, ch, "revise", SAME)
        revised = snapshot(lab, source)["proposal"]["edit"]
        check(review["state"] == "counterexample" and review["observations"]["no_gain"] == 1
              and revised["revision"] == 2 and revised["replaces"] == anchor["id"], "lost revision trail")
        await lab.switch(ch)
        outside = await lab.ask(ch, "outside", [], extra="A related but different question.")
        check(not trial(outside), "repeat-only trial applied to a different question")
        same = await direct(lab, ch, "same", SEED)
        check(trial(same)["state"] == "proposed" and lab.sample(same)["trials"] == [revised["id"]]
              and trial(same)["observations"]["saved"] == 0, "new revision inherited old exposure")
        await back(lab, ch, source["task"])
        await change(lab, ch, "withdraw", RETRACT)
        check("proposal" not in snapshot(lab, source), "trial remained active")
        await lab.switch(ch)
        closed = await direct(lab, ch, "closed", SEED)
        check(not trial(closed), "withdrawn trial reappeared")
    return dict(count=len(lab.rows), observations=log, revision=2, withdrawn=True)


async def joint(exe, helper, root):
    lab = Cycle(exe, root, helper)
    with t.session.transport(root, LIMITS) as ch:
        await publish(lab, ch)
        a = await baseline(lab, ch)
        await lab.switch(ch)
        b = await baseline(lab, ch, "second", t.FOLLOW + " Inspect normal routing.")
        await change(lab, ch, "second-trial", DIRECT)
        bid = snapshot(lab, b)["proposal"]["edit"]["id"]
        await back(lab, ch, a["task"])
        await change(lab, ch, "first-trial", DIRECT)
        aid = snapshot(lab, a)["proposal"]["edit"]["id"]
        await lab.switch(ch)
        merged = await direct(lab, ch, "combined")
        check(trial(merged)["proposals"] == 2 and set(lab.sample(merged)["trials"]) == {aid, bid},
              "lost contributor or multiple conflicting prompts")
        await lab.switch(ch)
        after = await lab.ask(ch, "once", [], extra="Check the joint result.")
        check(trial(after)["observations"]["saved"] == 1, "one shared follow-up counted twice")
        await back(lab, ch, a["task"])
        options = await change(lab, ch, "opposite", GUIDE)
        check(options["overlap"] == {"compatible": 1, "conflicting": 0}, "compatible peer not visible")
        await lab.switch(ch)

        def review(notes):
            choice = notes["evidence_pace"]["effort"]
            check(choice["choice"] == "independent_if_needed" and choice["review"] == {"intent": "independent"},
                  "missing independent option")
            return independent()

        clash = await lab.ask(ch, "disagree", [t.READS[0], review], additional={0: [t.READS[1]], 2: d.STEPS[1:]},
                              child=True, child_reads=d.STEPS[:1], child_reply=json.dumps(opinion()),
                              extra="Check both facts. OPERATOR_ONLY", answer=lambda: p.verified_excerpt_answer(lab))
        check(trial(clash)["state"] == "conflict" and "try" not in trial(clash)
              and pace(clash)["reason"] == "conflicting_trials" and json.loads(clash["answer"]) == t.EXPECTED
              and not clash["approvals"] and not p.checkpoint_rows(root, clash["task"]),
              "dispute became a vote or the child replaced parent evidence")
        assert_blind(lab.packets)
        for req in lab.packets:
            if t.session.child_packet(req):
                check(not any(s in json.dumps(req) for s in (aid, bid, "route_trial", "conflicting_trials",
                                                             "OPERATOR_ONLY", "test_direct_related")),
                      "primed the independent reader")
        await back(lab, ch, a["task"])
        review = await change(lab, ch, "remove-one", RETRACT)
        check(review["overlap"] == {"compatible": 0, "conflicting": 1}, "peer conflict not visible")
        await lab.switch(ch)
        left = await direct(lab, ch, "remaining")
        check(trial(left)["proposals"] == 1 and trial(left)["observations"]["saved"] == 1
              and lab.sample(left)["trials"] == [bid], "withdrawal affected a different owner")
    return dict(count=len(lab.rows), joint_owners=2, shared_votes=1, conflict="independent", child=clash["child"])


async def privacy(exe, helper, root):
    lab = Cycle(exe, root, helper)
    with t.session.transport(root, LIMITS) as ch:
        await publish(lab, ch)
        owner = await baseline(lab, ch)
        await change(lab, ch, "test", DIRECT)
        for label, action, offered in [("local", "local", False), ("share", "resume", True),
                                       ("stop", "pause", False), ("restore", "resume", True),
                                       ("drop", "forget", False), ("restart", "resume", False)]:
            if lab.owner != owner["task"]:
                await back(lab, ch, owner["task"])
            await lab.ask(ch, label, [LIST, command(action)], question="Manage only this task's statistics.")
            check_change(root / label, action)
            if action == "local":
                local = await lab.ask(ch, "author", [], extra="Check the owner's own use.")
                check(trial(local)["try"] == "direct", "local trial lost to its owner")
            elif action == "pause":
                await lab.ask(ch, "held", [LIST], question="Review held samples.")
                (entry,) = card(lab.packets[1], "guide_learning")["route_trials"]["options"]
                check("observations" not in entry and entry["actions"] == [RETRACT], "pause leaked history")
            await lab.switch(ch)
            other = await lab.ask(ch, "other-" + label, [], extra="Check a related dispatch.")
            check(bool(trial(other)) == offered, "wrong projection after " + label)
    return dict(count=len(lab.rows), private=True, withdrawn_without_resurrection=True)


async def stale(exe, helper, root):
    lab = Cycle(exe, root, helper)
    with t.session.transport(root, LIMITS) as ch:
        await publish(lab, ch)
        seed = await baseline(lab, ch)
        saved = []

        def save_token(notes):
            _, item, token = option(notes)
            check(DIRECT in item["actions"], "no original opportunity")
            saved.append(token)
            return None

        await lab.ask(ch, "list", [LIST, save_token], question="Inspect this history.")
        op = ("task_notes", dict(op="manage_learning", action=DIRECT, candidate=saved[0]))
        old = await lab.ask(ch, "stale", [LIST, op], question="Try an expired identifier.")
        check(old["tools"][-1] == ["task.notes", False], "replayed a stale candidate")
        check_change(root / "stale")
        path = lab.project / t.PATHS[0]
        original = path.read_bytes()
        altered = original.replace(b"quartz", b"copper")

        def modify():
            path.write_bytes(altered)
            return lambda: path.write_bytes(original)

        await change(lab, ch, "update-at-save", DIRECT, accept=False, before=modify)
        check("proposal" not in snapshot(lab, seed), "changed original admitted")
        path.write_bytes(original)
        await change(lab, ch, "live", DIRECT)
        await lab.switch(ch)
        modify()
        stale = await lab.ask(ch, "changed", [], extra="Look after the edit.")
        check(not trial(stale), "trial followed a different file version")
        await back(lab, ch, seed["task"])
        await change(lab, ch, "withdraw-stale", RETRACT)
        check("proposal" not in snapshot(lab, seed), "stale prediction could not be withdrawn")
    return dict(count=len(lab.rows), stale_candidate=True, changed_at_save=True, changed_at_use=True)


async def operator_override(exe, helper, root):
    lab = Cycle(exe, root, helper)
    with t.session.transport(root, LIMITS) as ch:
        await publish(lab, ch)
        source = await baseline(lab, ch)
        await change(lab, ch, "trial", DIRECT)
        await lab.switch(ch)
        accepted = await direct(lab, ch, "correct")
        check(json.loads(accepted["answer"]) == t.EXPECTED, "control needs an independently checked answer")
        # Deliberately give a false negative on a correct answer. It should
        # trigger investigation, without changing a source, answer or status.
        await operator(lab, ch, [report(accepted, 0, "needs_correction")], [True])
        await lab.switch(ch)
        careful = await direct(lab, ch, "review")
        check(not trial(careful) and p.lead(careful)["reported_results"]["strategy"] == "recheck_direct"
              and pace(careful)["reason"] == "reply_corrected" and not careful["approvals"]
              and json.loads(careful["answer"]) == t.EXPECTED, "operator report changed evidence or lost priority")
        await back(lab, ch, source["task"])
        await lab.ask(ch, "owner", [LIST], question="Review the experiment.")
        (plan,) = card(lab.packets[1], "guide_learning")["route_trials"]["options"]
        check(plan["state"] == "counterexample" and plan["observations"]["corrected"] == 1,
              "owner lost the counterexample")
        await operator(lab, ch, [report(accepted, 1, "withdrawn")], [True])
        await lab.switch(ch)
        recovered = await direct(lab, ch, "restored")
        check(trial(recovered)["observations"]["saved"] == 1 and trial(recovered)["state"] == "observed"
              and "reported_results" not in p.lead(recovered), "withdrawn judgment still applied")
    return dict(count=len(lab.rows), false_negative_reviewed=True, original_fields=3, after_withdrawal=1)


async def budget(exe, helper, root):
    results = {}
    calls = 0
    for label, max_requests, child in [("one", 13, False), ("plenty", 24, True), ("local", 24, False)]:
        lab = Cycle(exe, root / label, helper)
        with t.session.transport(lab.root, dict(LIMITS, max_requests=max_requests)) as ch:
            await publish(lab, ch)
            source = await baseline(lab, ch)
            await operator(lab, ch, [report(source, 0, "needs_correction")], [True])
            await lab.switch(ch)
            check(len(ch[-1].attempts) == 10, "unexpected local setup cost")
            current = await direct(lab, ch, "choice", child=child)
            signal = pace(current)
            expected = {"one": "last_check", "plenty": "independent_if_needed", "local": "compare_sources"}
            check(signal.get("choice") == expected[label] and current["child"] == 0,
                  "wrong effort advice or automatic delegation")
            check(current["delivered"] and current["parent"] <= 3 and not current["approvals"],
                  "lost parent delivery")
            results[label] = dict(choice=signal["choice"], parent=current["parent"], child=0)
            calls += len(lab.rows)
    return dict(count=calls, choices=results)


async def coverage(exe, helper, root):
    lab = Cycle(exe, root, helper)
    with t.session.transport(root, LIMITS) as ch:
        await publish(lab, ch)
        source = await baseline(lab, ch)
        await change(lab, ch, "trial", DIRECT)
        await lab.switch(ch)
        partial = await lab.ask(ch, "partial", [("fs_read", t.RANGES[0])],
                                additional={0: [SECOND]}, derive=True, extra="Inspect current values.")
        check(lab.sample(partial)["evidence"] != lab.sample(source)["evidence"]
              and not pace(partial), "partial pages claimed full comparison")
        await lab.switch(ch)
        other = await lab.ask(ch, "other-route", [p.lookup, t.READS[0]], additional={1: [t.READS[1]]},
                              derive=True, extra="Check both today.")
        check(trial(other)["observations"]["other_pages"] == 1, "cheap partial became evidence")
        await lab.switch(ch)
        summary = await lab.ask(ch, "review", [], extra="Check the observations.")
        observed = trial(summary)["observations"]
        check(observed["other_route"] == observed["other_pages"] == 1 and not observed["saved"]
              and not observed["no_gain"], "unrelated or declined comparison was graded")
    return dict(count=len(lab.rows), unknown_pages=1, other_route=1, savings=0)


async def limits(exe, helper, root):
    lab = Cycle(exe, root, helper)
    with t.session.transport(root, dict(LIMITS, max_requests=15)) as ch:
        await publish(lab, ch)
        await baseline(lab, ch)
        await change(lab, ch, "proposal", GUIDE)
        check(len(ch[-1].attempts) == 13, "unstable setup for final-slot control")
        await lab.switch(ch)
        row = await lab.ask(ch, "last", [], extra="Assess whether another lookup is worthwhile.")
        cue = trial(row)
        check(cue["insufficient_rounds"] and "try" not in cue and cue["tool_rounds_at_most"] == 1
              and cue["budget_basis"] == "provider" and not row["tools"] and row["delivered"],
              "suggested an unaffordable route")
    return dict(count=len(lab.rows), kept_reply=True)


async def ownership(exe, helper, root):
    lab = Cycle(exe, root, helper)
    with t.session.transport(root, LIMITS) as ch:
        await publish(lab, ch)
        owner = await baseline(lab, ch)
        notice = await lab.ask(ch, "consider", [], extra="Review the inspection.")
        invitation = p.lead(notice)["review_route"]
        check(invitation["op"] == "list" and invitation["tool"] == "task_notes"
              and not notice["tools"] and DIRECT not in actions(lab.packets[0]),
              "missing invitation or unrequested action")
        await change(lab, ch, "test", DIRECT)
        await lab.switch(ch)
        witness = await direct(lab, ch, "witness")
        await operator(lab, ch, [report(witness, 0, "worked")], [True])
        for i, action in enumerate(["local", "resume", "forget"]):
            if lab.owner != witness["task"]:
                await back(lab, ch, witness["task"])
            await lab.ask(ch, action, [LIST, command(action)], question="Manage only my contribution.")
            check_change(root / action, action)
            await back(lab, ch, owner["task"])
            inspection = await lab.ask(ch, "summary-" + str(i), [], extra="Reconsider this approach.")
            results = trial(inspection)["observations"]
            check(results["saved"] == results.get("reported_worked", 0) == int(action == "resume"),
                  "private or forgotten evidence still affected the owner's prediction")
    return dict(count=len(lab.rows), contributor_visibility=[0, 1, 0], review_can_be_skipped=True)


async def main(args):
    args.output.mkdir(parents=True)
    cases = {}
    for name, run in [("evolution", evolution), ("joint", joint), ("privacy", privacy), ("stale", stale),
                      ("results", operator_override), ("budget", budget), ("coverage", coverage),
                      ("limits", limits), ("ownership", ownership)]:
        cases[name] = await run(args.binary, args.helper, args.output / name)
    receipts = [json.loads(f.read_bytes()) for f in args.output.rglob("wire.json")]
    check(len(receipts) == len(cases) + 2 and all(
        r["relay_closed"] and not r["active_calls"] and not r["budget_unknown"] and not r["rejections"]
        and not r["input_tokens_reserved"] and not r["output_tokens_reserved"]
        and all(a["upstream_status_code"] == 200 and a["usage"] for a in r["attempts"])
        for r in receipts
    ), "missing or unsettled loopback receipt")
    rows = [json.loads(f.read_bytes()) for f in args.output.rglob("trace.json")]
    count = sum(v["count"] for v in cases.values())
    requests = sum(len(r["attempts"]) for r in receipts)
    check(count == len(rows) and requests == sum(row["parent"] + row["child"] for row in rows), "wrong totals")
    write_json(args.output / "CONTROL.json", dict(
        binary=digest(args.binary), helper=digest(args.helper), cases=cases, turns=count, requests=requests,
        child_requests=sum(row["child"] for row in rows), model="scripted", provider_calls=0,
    ))
    print("Verified", count, "session turns and", requests, "local requests")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, required=True)
    parser.add_argument("--helper", type=Path, required=True)
    parser.add_argument("--output", type=Path, required=True)
    asyncio.run(main(parser.parse_args()))
