"""Scripted parent decisions in isolated native sessions. No external inference."""

import argparse
import asyncio
import json
from pathlib import Path

import effort_loopback as e
import independent_comparison_loopback as child
import method_scope_loopback as s
import method_purpose_cost_loopback as depot
from continuation_behavior_trial import check, digest, write_json
from decision_adoption_trial import grade
from method_scope_loopback import (
    Cycle, LIMITS, LIST, LOOK, PAIR, actions, back, from_originals, isolated, offer, operator,
    p, pace, prompt, report, signal, snapshot, t,
)


def record(lab, ch, **summary):
    check(len(lab.rows) == len(list(lab.root.rglob("trace.json"))), "lost a turn")
    requests = sum(row["parent"] + row["child"] for row in lab.rows.values())
    check(all(row["delivered"] for row in lab.rows.values()) and len(ch[-1].attempts) == requests,
          "unmatched receipt or failed delivery")
    return dict(turns=len(lab.rows), requests=requests, children=sum(r["child"] for r in lab.rows.values()),
                **summary)


async def origin(lab, ch):
    await depot.publish(lab, ch)
    author = await lab.ask(ch, "failure", [p.lookup, t.READS[0]], additional={1: [t.READS[1]]},
                           question=t.FOLLOW + " Confirm the ordinary package.",
                           answer=json.dumps(dict(depot.EXPECTED, timeout=5)))
    await operator(lab, ch, [report(author, 0, "needs_correction")], [True])
    method = dict(s.rule(), focus=depot.ROUTE, cases=[
        dict(fields=["lane", "alert", "timeout"], check=LOOK, purpose="behavior"),
        dict(fields=["lane", "timeout"], check=LOOK, purpose="behavior")])
    await s.change(lab, ch, "save", method=method)
    return author


async def decide(lab, ch, label, *, independent=False, wrong=False, assess=True,
                 question=None, prediction="independent"):
    await lab.switch(ch)
    first, second = e.reads(prediction)
    steps = [first]
    extra = {0: [second]}
    if independent:
        def challenge(_):
            return child.compare(json.loads(t.current_answer(lab.latest)))
        steps.append(challenge)
        extra[2] = child.d.STEPS[1:]

    def respond():
        answer = json.loads(p.verified_excerpt_answer(lab))
        if wrong:
            answer["alert"] = answer["lane"]
        return json.dumps(answer)

    reply = await lab.ask(ch, label, steps, additional=extra,
                          question=question or (t.FOLLOW + " Compare the live route for wharf 71. OPERATOR_ONLY"),
                          child=True, child_reads=child.d.STEPS[:1], child_reply=json.dumps(child.report(wrong=True)),
                          answer=respond, effort_guidance=e.MODE)
    isolated(lab)
    if independent:
        child.assert_blind(lab.packets)
    score = grade(reply["answer"], depot.EXPECTED)["score"]
    check(score == 3-int(wrong) and reply["delivered"] and not reply["approvals"]
          and reply["child"] == (2 if independent else 0), "unexpected parent or child action")
    if assess:
        await e.review(lab, ch, reply, prediction, "independent" if independent else "originals",
                       result="worked" if score == 3 else "needs_correction")
    return reply


async def paired(binary, helper, root):
    probes = {}
    for label, parent_bad, review_bad, forecast in [
        ("dispute", True, False, "independent"),
        ("agreement", False, False, "independent"),
        ("contrary", False, True, "independent"),
        ("different", False, False, "originals"),
    ]:
        lab = Cycle(binary, root / label, helper, depot.seed)
        with t.session.transport(lab.root, LIMITS) as ch:
            await origin(lab, ch)
            assisted = await decide(lab, ch, "checked", independent=True, wrong=review_bad)
            direct = await decide(lab, ch, "unassisted", wrong=parent_bad, prediction=forecast)
            probe = await decide(lab, ch, "probe", assess=False)
            check(snapshot(lab, assisted)["question"] == snapshot(lab, direct)["question"], "different question")
            summary = signal(probe).get("same_profile", {})
            comparison = summary.get("same_question")
            cue = pace(probe)
            print("pair", label, summary, cue, flush=True)
            if label == "different":
                check(comparison is None, "different forecasts treated as a pair")
            else:
                check(comparison == dict(originals="needs_correction" if parent_bad else "worked",
                                         reviewed="needs_correction" if review_bad else "worked",
                                         originals_rounds=direct["parent"],
                                         reviewed_rounds=assisted["parent"] + assisted["child"]),
                      "lost outcome or child cost")
                check(cue["reason"] == {"dispute": "review_comparison", "agreement": "review_extra_work",
                                        "contrary": "review_needed_correction"}[label], "wrong review decision")
            probes[label] = record(lab, ch, comparison=comparison, reason=cue["reason"])
    return probes


async def manage(lab, ch, label, action, index=0, *, old=None, drift=False, accepted=True, question=None):
    state = {}
    undo = []

    def choose(notes):
        tool, item, token = offer(notes)
        state.update(row=item, token=token)
        if accepted:
            check(action in actions(lab.latest) and index in item["case_controls"][action]
                  and "private_claim" in item, "action missing from visible case")
        if drift:
            f = lab.project / t.PATHS[0]
            previous = f.read_bytes()
            f.write_bytes(previous + b"# change during review\n")
            undo.append(lambda: f.write_bytes(previous))
        return tool, dict(op="manage_learning", action=action, candidate=old or token, case_index=index)

    def finish():
        if undo:
            check(not t.note_output(lab.root / label)[-1]["ok"], "admitted stale recheck")
            undo.pop()()
        return "Checked the scope of my earlier investigation."

    try:
        row = await lab.ask(ch, label, [LIST, choose], question=question or prompt("Review my earlier work."),
                            answer=finish, effort_guidance=e.MODE)
    finally:
        for restore in undo:
            restore()
    edits = [event for event in t.events(lab.root / label) if event["type"] == "guide_learning_changed"]
    reply = t.note_output(lab.root / label)[-1]
    check(reply["ok"] == accepted and len(edits) == int(accepted) and not row["writes"] and not row["approvals"],
          "incorrect control admission " + label)
    if accepted:
        event, = edits
        receipt = json.loads(reply["model_content"])
        control = receipt["method_control"]
        check(control["case_only"] and control["sibling_history_preserved"] and control["history_preserved"]
              and not control["other_tasks_changed"] and control["active"] == (action == "recheck_case")
              and not receipt["notes_changed"] and not receipt["publication_changed"]
              and receipt["persistence"] == "checkpoint" and event["action"] == action
              and event["method_control"]["revision"] == control["revision"]
              and len(event["method_control"]["case_scope"]) == 64, "wrong control receipt")
    state["attention"] = row["surface"][0]["cards"].get("method_attention")
    return state


def paired_rules():
    return dict(s.rule(), check=PAIR, cases=[
        dict(fields=["base", "weekend"], check=PAIR, purpose="behavior"),
        dict(fields=["base", "total"], check=PAIR, purpose="behavior"),
        dict(fields=["total"], check=PAIR, purpose="definition")])


async def field(lab, ch, label, index, *, wrong=False, assess=True, disabled=False, expected="originals"):
    await lab.switch(ch)
    keys = paired_rules()["cases"][index]["fields"]
    a, b = e.reads(None if disabled else expected, None if disabled else "apply")
    row = await lab.ask(ch, label, [a], additional={0:[b]}, question=prompt("Compare station " + label + ".", keys),
                        answer=lambda: from_originals(lab, keys, wrong), effort_guidance=e.MODE)
    isolated(lab)
    score = grade(row["answer"], {k:s.EXPECTED[k] for k in keys})["score"]
    check(score == len(keys)-int(wrong) and not row["approvals"], "bad field answer")
    if disabled:
        check(not signal(row) and "method_use" not in lab.sample(row), "held method surfaced")
        e.expect_schema(lab, False)
    elif assess:
        await e.review(lab, ch, row, expected, "originals",
                       result="worked" if score == len(keys) else "needs_correction")
    return row


async def narrow(binary, helper, root):
    lab = Cycle(binary, root, helper, s.seed)
    with t.session.transport(lab.root, LIMITS) as ch:
        original = await e.setup(lab, ch, paired_rules())
        initial = snapshot(lab, original)["method"]["bindings"]
        first = await field(lab, ch, "ordinary", 0)
        await field(lab, ch, "neighbor", 1)
        await field(lab, ch, "second", 0)
        other = await field(lab, ch, "estuary", 1, assess=False)
        similar = signal(other)["same_profile"]
        check(similar["originals_worked"] == 1 and similar["other_fields"]["tasks"] == 2
              and "observations" in signal(other), "borrowed support shortened a different case")
        separate = await field(lab, ch, "different-purpose", 2, assess=False)
        check("same_profile" not in signal(separate), "different purposes were pooled")
        await back(lab, ch, original["task"])
        paused = await manage(lab, ch, "hold", "pause_case")
        before = snapshot(lab, original)["method"]["bindings"]
        check(before[1:] == initial[1:] and before[0]["control"]["case_scope"] == initial[0]["scope"]
              and before[0]["control"]["state"] == "paused", "sibling was rewritten")
        await manage(lab, ch, "stale", "recheck_case", old=paused["token"], accepted=False)
        await manage(lab, ch, "wrong", "recheck_case", 1, accepted=False)
        await manage(lab, ch, "changed", "recheck_case", drift=True, accepted=False)
        check(snapshot(lab, original)["method"]["bindings"] == before, "failed action changed cases")
        await field(lab, ch, "held", 0, disabled=True)
        remaining = await field(lab, ch, "other", 1, assess=False)
        check(signal(remaining)["same_profile"].get("originals_worked") == 1
              and "other_fields" not in signal(remaining)["same_profile"], "inactive work crossed cases")
        await back(lab, ch, original["task"])
        await manage(lab, ch, "restore", "recheck_case")
        current = snapshot(lab, original)["method"]["bindings"]
        check(current[0]["control"]["replaces"] == before[0]["control"]["id"]
              and current[0]["born"] == initial[0]["born"] and current[1:] == initial[1:], "lost lineage")
        restored = await field(lab, ch, "restored", 0, assess=False)
        check(signal(restored)["same_profile"]["originals_worked"] == 2, "lost prior reports")
        await operator(lab, ch, [report(first, 1, "withdrawn")], [True])
        fewer = await field(lab, ch, "retracted", 1, assess=False)
        check("other_fields" not in signal(fewer)["same_profile"], "withdrawn cross-case vote")
        return record(lab, ch, same_purpose=similar["other_fields"], kept=2, refused=3,
                      sibling_preserved=True, no_grade_transfer=True, withdrawal_applied=True)


async def adverse_review(binary, helper, root):
    lab = Cycle(binary, root, helper, depot.seed)
    with t.session.transport(root, LIMITS) as ch:
        original = await origin(lab, ch)
        bad = await decide(lab, ch, "incorrect", independent=True, wrong=True)
        await back(lab, ch, original["task"])
        state = await manage(lab, ch, "pause", "pause_case", question=t.FOLLOW + " Review my earlier decision.")
        cue = state["attention"]
        check(cue["reason"] == "independent_correction" and cue["case_index"] == 0
              and cue["counts"] == {"independent_corrected":1}
              and state["row"]["keep_method"]["reason"] == cue["reason"], "owner missed the reviewed error")
        reread = await lab.ask(ch, "quiet", [LIST], question=t.FOLLOW, effort_guidance=e.MODE)
        check("method_attention" not in reread["surface"][0]["cards"], "held alert kept firing")
        item = offer(reread["surface"][1]["cards"])[1]
        check(item["cases"][0]["paused"] and item["cases"][0]["independent_corrected"] == 1
              and item["cases"][0]["corrected"] == 0
              and "independent_corrected" not in item["cases"][1], "held correction was lost or misattributed")
        await manage(lab, ch, "resume", "recheck_case", question=t.FOLLOW + " Reassess my earlier decision.")
        reopened = await lab.ask(ch, "wake", [LIST], question=t.FOLLOW, effort_guidance=e.MODE)
        check(reopened["surface"][0]["cards"]["method_attention"]["reason"] == cue["reason"],
              "recheck erased the adverse outcome")
        await operator(lab, ch, [report(bad, 1, "withdrawn")], [True])
        clean = await lab.ask(ch, "withdraw", [LIST], question=t.FOLLOW, effort_guidance=e.MODE)
        check("method_attention" not in clean["surface"][0]["cards"], "withdrawal left a false alarm")
        return record(lab, ch, owner_alert=cue["reason"], paused=True, recheck_preserved_error=True,
                      withdrawn=True)


async def revised_risk(binary, helper, root):
    lab = Cycle(binary, root, helper, s.seed)
    with t.session.transport(root, LIMITS) as ch:
        await e.setup(lab, ch, paired_rules())
        first = await field(lab, ch, "dawn", 0, wrong=True, assess=False)
        second = await field(lab, ch, "dusk", 0, wrong=True, assess=False)
        await operator(lab, ch, [report(x, 0, "needs_correction") for x in (first, second)], [True, True])
        probe = await field(lab, ch, "different", 1, assess=False)
        alert = signal(probe)
        check(alert["same_profile"]["other_fields"]["corrected"] == 2
              and "originals_corrected" not in alert["same_profile"]
              and alert["observations"]["corrected"] == 0 and pace(probe)["reason"] == "other_fields_corrected",
              "cross-case warning became a local failure or did not reach the reader")
        await operator(lab, ch, [report(first, 1, "withdrawn")], [True])
        after = await field(lab, ch, "after", 1, assess=False)
        check("other_fields" not in signal(after).get("same_profile", {})
              and pace(after)["reason"] != "other_fields_corrected", "stale cross-case risk")
        return record(lab, ch, warning=True, local_corrections=0, warning_withdrawn=True)


async def strategy(binary, helper, root):
    import practice_review_loopback as trial
    lab = Cycle(binary, root, helper, s.seed)
    with t.session.transport(root, LIMITS) as ch:
        author, _ = await trial.seed_pairs(lab, ch)
        await trial.control(lab, ch, "combine", trial.GENERALIZE, clause=trial.CLAIM)
        prior = snapshot(lab, author)["method"]["strategy"]
        await manage(lab, ch, "hold", "pause_case")
        await trial.read_case(lab, ch, "other-check", 1, "Estimate the invoice at tide seven.",
                              feedback=None, require_group=False)
        await back(lab, ch, author["task"])
        held = await manage(lab, ch, "restore", "recheck_case")
        check(not held["attention"] and held["row"]["strategy_status"]["state"] == "case_paused",
              "deliberate narrowing became a repeated false alarm")
        check(snapshot(lab, author)["method"]["strategy"] == prior, "case review replaced the claim")
        await trial.read_case(lab, ch, "tested", 1, "Assess the tide eight invoice.",
                              feedback=None, require_group=True)
        return record(lab, ch, inactive_during_hold=True, restored_from_controls=True)


async def discovery(binary, helper, root):
    lab = Cycle(binary, root, helper, s.seed)
    during = []
    timings = {}
    with t.session.transport(root, LIMITS) as ch:
        await s.publish(lab, ch)
        await s.original(lab, ch)
        await lab.switch(ch)
        # A reader knows the requested symbol and can explicitly look for it
        # even when the directive itself supplies no discovery terms.
        await lab.ask(ch, "manual", [("project_memory", dict(op="search", query=s.NAME, limit=1))],
                      question="Review the published notes about the counter.", effort_guidance=e.MODE)
        for label, index, placement in [("publish", "no_catalog", "not_proposed"),
                                        ("original", "match", "included"),
                                        ("manual", "no_match", "not_proposed")]:
            events = list(t.events(lab.root / label))
            plans = [v["report"] for v in events if v["type"] == "tool_surface_planned"]
            first = plans[0]
            started = next(v for v in events if v["type"] == "model_started")
            ack = next(v["ack"] for v in events if v["type"] == "context_consumed")
            check(first["turn_id"] == started["turn_id"] == ack["turn_id"]
                  and first["surface_revision"] == started["surface_revision"]
                  and ack["operation_id"] == started["operation_id"], "trial planning counted as delivery")
            check(all("memory_discovery" not in plan for plan in plans[1:]), "stale probe repeated")
            probe = dict(first["memory_discovery"])
            duration = timings[label] = probe.pop("lookup_micros")
            check(type(duration) is int and duration >= 0, "no measured lookup")
            check(probe == dict(index=index, lead=placement, search_on_surface=True, deadline_ms=35,
                                alternate_matched=False), "incorrect catalog or pack state")
            tags = lab.rows[label]["surface"][0]["cards"]
            check(("project_memory_lead" in tags) == (placement == "included"), "delivery marker disagreed")
            during.append(probe)
        output, = [v["output"] for v in t.events(root / "manual") if v["type"] == "tool_finished"]
        check(output["tool_name"] == "project.memory" and output["ok"]
              and json.loads(output["model_content"])["page"]["usable"] == 1, "no explicit search path")
        return record(lab, ch, stages=during, lookup_micros=timings, explicit_search_usable=True)


async def compatibility(binary, helper, root, base):
    lab = Cycle(base, root, helper, s.seed)
    with t.session.transport(root, LIMITS) as ch:
        author = await e.setup(lab, ch, paired_rules())
        original = snapshot(lab, author)["method"]
        lab.binary = binary
        unchanged = await lab.ask(ch, "existing", [LIST], question=prompt("Inspect my practice."))
        _, item, _ = offer(unchanged["surface"][1]["cards"])
        check("case_controls" not in item and snapshot(lab, author)["method"] == original,
              "new controls appeared by default or old method changed")
        await manage(lab, ch, "opt-in", "pause_case", 1)
        paused = await lab.ask(ch, "disabled", [LIST], question=prompt("Check stored scope."))
        _, visible, _ = offer(paused["surface"][1]["cards"])
        check(visible["case_controls"] == {"recheck_case": [1]}
              and snapshot(lab, author)["method"]["bindings"][1]["control"]["state"] == "paused",
              "a preference change undid the hold or stranded its recovery")
        return record(lab, ch, old_history=True, opt_in_only=True, recheck_available=True)


TESTS = [paired, narrow, adverse_review, revised_risk, strategy, discovery, compatibility]


async def main(args):
    args.output.mkdir(parents=True, exist_ok=False)
    results = {}
    for test in (reversed(TESTS) if args.reverse else TESTS):
        folder = args.output / test.__name__.replace("_", "-")
        extra = [args.base] if test == compatibility else []
        results[test.__name__] = await test(args.binary, args.helper, folder, *extra)
    timings = results["discovery"].pop("lookup_micros")
    groups = list(results["paired"].values()) + [v for k, v in results.items() if k != "paired"]
    totals = {key: sum(group[key] for group in groups) for key in ["turns", "requests", "children"]}
    write_json(args.output / "DECISIONS.json",
               dict(results=results, totals=totals, lookup_micros=timings, reverse=args.reverse,
                    binary=digest(args.binary), helper=digest(args.helper), base=digest(args.base), scripted=True))
    print("Local case decisions", totals)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    for field_name in ("binary", "helper", "base", "output"):
        parser.add_argument("--" + field_name, type=Path, required=True)
    parser.add_argument("--reverse", action="store_true")
    asyncio.run(main(parser.parse_args()))
