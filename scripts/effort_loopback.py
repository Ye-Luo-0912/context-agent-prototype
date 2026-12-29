"""Offline CLI checks of reader forecasts, independent reports and budget hints.

The responder is scripted. Grade deliveries using a separate expected result,
then submit the assessment over the normal idle operator channel. No live
provider, inferred user preference or automatic task completion is involved.
"""

import argparse
import asyncio
import json
from pathlib import Path

import independent_comparison_loopback as child
import investigation_status_loopback as status
import method_purpose_cost_loopback as depot
import method_scope_loopback as s
import practice_value_loopback as invoice
from continuation_behavior_trial import check, digest, write_json
from decision_adoption_trial import grade
from guide_result_loopback import query
from method_purpose_loopback import batch
from method_scope_loopback import (
    Cycle, LIMITS, LIST, LOOK, NAME, PAIR, change, from_originals, isolated,
    operator, p, pace, prompt, report, signal, snapshot, t,
)

PREDICT = "read_expectation"
MODE = "adaptive"


def reads(expectation="originals", fit="apply", repeat=False, misplaced=False):
    a, b = batch(fit)
    if expectation is not None:
        (b if misplaced else a)[1][PREDICT] = expectation
        if repeat:
            b[1][PREDICT] = expectation
    return a, b


def receipt(lab, ch, label):
    row = lab.rows[label]
    packets = row["surface"]
    attempts = ch[-1].attempts[-len(packets):]
    check(row["parent"] + row["child"] == len(packets)
          and [a["input_bytes"] for a in attempts] == [q["bytes"] for q in packets], "wrong packet attribution")
    prefix = [a["wire_prefix"] for a in attempts[1:]]
    return dict(label=label, parent=row["parent"], child=row["child"], reviews=row["reviews"],
                tools=len(row["tools"]), delivered=row["delivered"], first_bytes=packets[0]["bytes"],
                packet_bytes=sum(a["input_bytes"] for a in attempts),
                child_bytes=sum(q["bytes"] for q in packets if q["child"]),
                changed_schemas=sum(bool(v.get("tools_changed")) for v in prefix),
                prefix_floor_bytes=[v.get("prefix_bytes_lower_bound") for v in prefix])


def totals(rows):
    return {k: sum(row[k] for row in rows)
            for k in ["parent", "child", "reviews", "tools", "first_bytes", "packet_bytes",
                      "child_bytes", "changed_schemas", "delivered"]}


def account(lab, ch, rows):
    measured = totals(rows)
    check(len(rows) == len(lab.rows) == measured["delivered"]
          and measured["parent"] + measured["child"] == len(ch[-1].attempts)
          and measured["packet_bytes"] == sum(a["input_bytes"] for a in ch[-1].attempts),
          "missing setup, maintenance, work or child traffic")
    return dict(total=measured, rows=rows)


def cue(row):
    return row["surface"][1]["cards"].get("evidence_pace", {})


def expect_schema(lab, offered):
    props, = [item["function"]["parameters"]["properties"] for item in lab.packets[0]["tools"]
              if item["function"]["name"] == "fs_read"]
    check(all(PREDICT not in json.dumps(p.get("tools", [])) for p in lab.packets[1:]),
          "stale forecast surface after acting")
    check((props.get(PREDICT, {}).get("enum") == ["originals", "check", "independent"]) == offered,
          "missing or unearned forecast schema")
    for req in lab.packets:
        if t.session.child_packet(req):
            wire = json.dumps(req)
            check(all(token not in wire for token in [PREDICT, "same_profile", "prior_gap",
                                                     "previous_parent_input", "method_fit", "working_method"]),
                  "parent forecast or assessment reached the child")


async def review(lab, ch, row, expected, observed, *, result=None):
    commands = [query(row)]
    if result:
        commands.append(report(row, 0, result))
    raw = await operator(lab, ch, commands, [True] * len(commands))
    view, = [v for v in raw[0]["replies"] if v["turn_id"] == row["turn"]]
    check(view["result"] is None and view["feedback_revision"] == 0, "forecast supplied a grade")
    proof = snapshot(lab, row)
    if not expected:
        check("effort" not in view and "forecast" not in proof.get("method_use", {}),
              "an unoffered or ambiguous prediction was accepted")
        return
    check(view["effort"] == dict(expected=expected, observed=observed, parent_decisions=row["parent"],
                                 child_decisions=row["child"]) and not view["used_guide"], "wrong observed work")
    f = proof if observed == "independent" else proof["method_use"]
    pred = f["forecast"]
    check(set(pred) == {"expected", "profile"} and pred["expected"] == expected and len(pred["profile"]) == 64
          and all(pred["profile"] not in json.dumps(req) for req in lab.packets), "unbounded profile binding")
    return pred["profile"]


def practice(kind=PAIR):
    return dict(s.rule(), check=kind, cases=[dict(fields=list(s.KEYS), check=kind, purpose="behavior")])


async def setup(lab, ch, method=None):
    await s.publish(lab, ch)
    authored = await s.original(lab, ch)
    await change(lab, ch, "save", method=method or practice())
    return authored


async def answer(lab, ch, label, *, prediction="originals", mode=MODE, suffix=None, fit="apply",
                 repeat=False, misplaced=False, wrong=False, search_first=False, **opts):
    await lab.switch(ch)
    a, b = reads(prediction, fit, repeat, misplaced)
    steps = [a]
    if search_first:
        steps.insert(0, ("search_grep", dict(literal=True, pattern=NAME)))
    row = await lab.ask(ch, label, steps, additional={len(steps) - 1: [b]},
                        question=prompt(suffix or "Confirm the invoice at " + label + " wharf."),
                        answer=lambda: from_originals(lab, wrong=wrong), effort_guidance=mode, **opts)
    isolated(lab)
    check(row["delivered"] and not row["child"] and not row["approvals"]
          and grade(row["answer"], s.EXPECTED)["score"] == 3-int(wrong), "bad original-derived answer")
    return row


async def history(binary, helper, root):
    lab = Cycle(binary, root, helper, s.seed)
    with t.session.transport(root, LIMITS, cached_input=384) as ch:
        await setup(lab, ch)
        rows = []

        async def take(label, **opts):
            item = await answer(lab, ch, label, **opts)
            hint = signal(item)
            rows.append(dict(receipt(lab, ch, label), state=hint["state"], size=len(t.session.encode(hint)),
                             earlier=hint.get("same_profile"), advice=pace(item).get("reason")))
            data = cue(item)
            check(data["space"]["previous_parent_input"] == dict(total=1100, cached=384)
                  and data["space"]["pack_tokens_left_est_before_hint"] > 0
                  and data["space"]["parent_reserve"] == 2, "missing meter or reply allowance")
            return item

        first = await take("pines")
        expect_schema(lab, True)
        check("same_profile" not in signal(first), "invented earlier experience")
        profile = await review(lab, ch, first, "originals", "originals")
        second = await take("garnet")
        check(signal(second)["same_profile"] == {"unrated": 1}, "unrated delivery counted as success")
        await operator(lab, ch, [report(first, 0, "worked")], [True])
        check(await review(lab, ch, second, "originals", "originals", result="worked") == profile,
              "unrelated model profile")
        seen = dict(originals_worked=2)
        full = await take("detailed", prediction=None, mode="detailed")
        check(signal(full)["same_profile"] == seen and "observations" in signal(full),
              "lost explicit presentation preference")
        await review(lab, ch, full, None, None)
        adverse = await take("ebb", wrong=True)
        check(signal(adverse)["same_profile"] == seen and "observations" not in signal(adverse)
              and rows[-1]["size"] < rows[-2]["size"], "repeat advice did not shrink")
        await review(lab, ch, adverse, "originals", "originals", result="needs_correction")
        stopped = await take("flood", prediction=None, fit=None)
        check(signal(stopped)["same_profile"] == dict(seen, originals_corrected=1)
              and "observations" in signal(stopped) and signal(stopped)["state"] == "counterexample"
              and pace(stopped)["reason"] == "method_counterexample", "correction hidden under praise")
        expect_schema(lab, False)
        await operator(lab, ch, [report(adverse, 0, "withdrawn"), report(adverse, 1, "withdrawn")], [False, True])
        again = await take("spring", prediction=None)
        check(signal(again)["same_profile"] == seen and "observations" not in signal(again),
              "withdrawn assessment still influenced this setup")
        return dict(probes=rows, scripted_cache_read=384, explicit_preference=True, profile_stable=True,
                    warnings_restored=True, total_turns=len(lab.rows), all_requests=len(ch[-1].attempts))


async def boundaries(binary, helper, root):
    lab = Cycle(binary, root, helper, s.seed)
    with t.session.transport(root, LIMITS) as ch:
        await setup(lab, ch)
        controls = [
            ("silent", dict(prediction=None)),
            ("duplicate", dict(repeat=True)),
            ("split", dict(misplaced=True)),
            ("rejected", dict(fit="different")),
            ("late", dict(search_first=True)),
            ("disabled", dict(mode=None, prediction=None)),
        ]
        for label, opts in controls:
            row = await answer(lab, ch, label, **opts)
            expect_schema(lab, label != "disabled")
            check("same_profile" not in signal(row) and "previous_parent_input" not in cue(row).get("space", {}),
                  "invented prior grade or missing cache counter became zero")
            await review(lab, ch, row, None, None, result="worked")
        return dict(uncredited=[k for k, _ in controls], total_turns=len(lab.rows),
                    all_requests=len(ch[-1].attempts))


async def freeze(binary, helper, root, base):
    # The same initial checkpoint lineage is readable by the new binary.
    lab = Cycle(base, root, helper, s.seed)
    with t.session.transport(root, LIMITS) as ch:
        await setup(lab, ch)
        before = await answer(lab, ch, "prior", mode=None, prediction=None)
        expect_schema(lab, False)
        await review(lab, ch, before, None, None, result="worked")
        lab.binary = binary
        resumed = await answer(lab, ch, "upgraded", prediction="check")
        check("same_profile" not in signal(resumed), "old grade backfilled a new forecast")
        expect_schema(lab, True)
        await review(lab, ch, resumed, "check", "originals", result="worked")
        next_use = await answer(lab, ch, "cautious", prediction=None)
        check(signal(next_use)["same_profile"] == dict(originals_worked=1, expected_more=1)
              and "observations" in signal(next_use), "predicted check treated as a confident success")
        return dict(total_turns=len(lab.rows), all_requests=len(ch[-1].attempts),
                    upgraded=True, no_forecast_backfill=True)


async def profiles(binary, helper, root):
    lab = Cycle(binary, root, helper, s.seed)
    with t.session.transport(root, LIMITS) as ch:
        await setup(lab, ch)
        a = await answer(lab, ch, "standard")
        before = await review(lab, ch, a, "originals", "originals", result="worked")
        # Allocate a NEW task under the changed profile. Rebinding an
        # existing task would require autonomous budget recovery.
        default = lab.profile
        settings = json.loads(default.read_bytes())
        settings["environment"]["OPENAI_TEMPERATURE"] = "0.3"
        lab.profile = root / "new-profile.json"
        write_json(lab.profile, settings)
        b = await answer(lab, ch, "pinned", profile_temperature=0.3, prediction="check")
        after = await review(lab, ch, b, "check", "originals", result="worked")
        check(after != before and "same_profile" not in signal(b)
              and signal(b)["observations"]["worked"] == 1, "cross-profile personal votes or hidden shared evidence")
        lab.profile = default
        c = await answer(lab, ch, "returned")
        check(signal(c)["same_profile"] == dict(originals_worked=1)
              and await review(lab, ch, c, "originals", "originals") == before, "profile not recovered")
        return dict(total_turns=len(lab.rows), all_requests=len(ch[-1].attempts),
                    separate_configurations=2, shared_evidence_preserved=True)

async def independent(binary, helper, root):
    from guide_stewardship_loopback import card, check_change, command
    from route_trial_loopback import back

    lab = Cycle(binary, root, helper, depot.seed)
    with t.session.transport(root, LIMITS) as ch:
        await depot.publish(lab, ch)
        failure = await lab.ask(ch, "failure", [p.lookup, t.READS[0]], additional={1: [t.READS[1]]},
                                question=t.FOLLOW + " Confirm the incoming shipment.",
                                answer=json.dumps(dict(depot.EXPECTED, timeout=5)))
        await operator(lab, ch, [report(failure, 0, "needs_correction")], [True])
        method = dict(s.rule(), focus=depot.ROUTE, cases=[
            dict(fields=["lane", "alert", "timeout"], check=LOOK, purpose="behavior", try_related=True)])
        await change(lab, ch, "save", method=method)
        seen = []
        rows = []

        async def investigate(label, *, probe=False, partial=False, wrong=False):
            await lab.switch(ch)
            first, second = reads("independent")
            steps = [first]
            extra = {0: [second]}
            if not probe:
                def challenge(_):
                    return child.compare(json.loads(t.current_answer(lab.latest)))
                steps.append(challenge)
                if not partial:
                    extra[2] = child.d.STEPS[1:]

            def reply():
                answer_now = json.loads(p.verified_excerpt_answer(lab))
                if wrong:
                    # Deliberately accept an unsupported conclusion despite correct quotations.
                    answer_now["alert"] = answer_now["lane"]
                return json.dumps(answer_now)
            row = await lab.ask(ch, label, steps, additional=extra,
                                question=t.FOLLOW + " Recheck the " + label + " exception. OPERATOR_ONLY",
                                child=True, child_reads=child.d.STEPS[:1], effort_guidance=MODE,
                                child_reply=json.dumps(child.report(wrong=not partial, missing=partial)),
                                answer=reply)
            expect_schema(lab, True)
            isolated(lab)
            check(row["delivered"] and not row["approvals"] and
                  grade(row["answer"], depot.EXPECTED)["score"] == 3-int(wrong), "wrong independent result")
            lead = p.lead(row)["reported_results"]
            check(lead["direct_tasks"] == [0, 0] and lead["guide_tasks"] == [0, 1], "child counted as direct")
            seen.append(signal(row).get("same_profile", {}))
            decision = pace(row)
            rows.append(dict(receipt(lab, ch, label), earlier=seen[-1], reason=decision["reason"],
                             score=3-int(wrong)))
            if probe:
                check(row["child"] == 0 and decision["reason"] == "review_needed_correction"
                      and "review" not in decision, "review was forced or trusted after contrary evidence")
                return row
            child.assert_blind(lab.packets)
            check(decision["reason"] == "review_forecast" and decision["review"] == {"intent": "independent"}
                  and row["child"] == 2 and not p.checkpoint_rows(lab.root, row["task"]),
                  "review decision not distinct from ordinary evidence")
            response = t.one(row, "research_check")
            check(response["report_complete"] == (not partial), "lost completeness boundary")
            if partial:
                listing, _ = await operator(lab, ch, [query(row), report(row, 0, "worked")], [True, False])
                check(not listing["replies"] and any(v.get("child_gap") for v in status.states(lab, row)),
                      "partial handoff became a vote")
            else:
                check(child.WRONG in response["findings"] and response["all_excerpts"],
                      "did not exercise a misleading interpretation with complete quotations")
                await review(lab, ch, row, "independent", "independent",
                             result="needs_correction" if wrong else "worked")
                record = snapshot(lab, row)
                check(set(record) == {"turn", "owner", "key", "case", "forecast", "question", "feedback",
                                      "parent_decisions", "child_decisions"} and
                      all(len(record[k]) == 64 for k in ("case", "question")), "raw child work retained")
            return row

        await investigate("incomplete", partial=True)
        good = await investigate("skeptical")
        bad = await investigate("uncritical", wrong=True)
        await investigate("after", probe=True)
        observed = {"independent_worked": 1, "child_rounds_min_max": [2, 2]}
        check(seen == [{}, {}, observed, dict(observed, independent_corrected=1)],
              "incorrect scope, observed cost or feedback")
        await back(lab, ch, bad["task"])
        for action in ("pause", "resume", "local", "forget"):
            await lab.ask(ch, action, [LIST, command(action)], question="Review only my own navigation history.")
            check_change(root / action, action)
            listing = card(lab.packets[1], "guide_learning")
            check(listing["independent_replies"]["rows"] == [[0, 1]]
                  and listing["rows"][0][4:6] == [0, 0] and "local_results" not in listing,
                  "independent history unmanageable or mixed into ordinary results")
            if action == "pause":
                await operator(lab, ch, [report(bad, 1, "worked"), report(bad, 1, "withdrawn")], [False, True])
            elif action == "resume":
                await operator(lab, ch, [report(bad, 1, "worked"), report(bad, 2, "needs_correction")],
                               [False, True])
        listing, _, retained = await operator(lab, ch, [query(bad), report(bad, 3, "withdrawn"), query(good)],
                                              [True, False, True])
        check(not listing["replies"] and retained["replies"][0]["result"] == "worked",
              "forget crossed owners or left the forgotten row active")
        return dict(probes=rows, untrusted_child_interpretation=True, partial_not_credited=True,
                    controls=["pause", "resume", "local", "forget"],
                    total_turns=len(lab.rows), all_requests=len(ch[-1].attempts))


async def late_change(binary, helper, root):
    """A verified third caller and the absence of one must stay distinguishable."""
    outcomes = {}
    for broader in (True, False):
        name = "additional" if broader else "two"
        path = root / name
        lab = Cycle(binary, path, helper, invoice.seed if broader else s.seed)
        normal = invoice.NORMAL if broader else s.EXPECTED
        with t.session.transport(path, LIMITS) as ch:
            await s.publish(lab, ch)
            origin = await lab.ask(ch, "origin", [p.lookup, t.READS[0]], additional={1: [t.READS[1]]},
                                   question=prompt("Compare the assignment with the invoice."),
                                   answer=lambda: from_originals(lab, wrong=True))
            check(grade(origin["answer"], normal)["score"] == 2, "missing initial error")
            await operator(lab, ch, [report(origin, 0, "needs_correction")], [True])
            await change(lab, ch, "method", method=practice(LOOK))
            await lab.switch(ch)
            first, second = reads()

            def reconsider(_):
                search, = [tool["function"] for tool in lab.latest["tools"]
                           if tool["function"]["name"] == "search_grep"]
                check("method_exception" in search["parameters"]["properties"], "missing late check")
                return "search_grep", dict(pattern=NAME, literal=True, method_exception="check_exception")

            def inspect(_):
                result = [m["content"] for m in lab.latest["messages"] if m.get("role") == "tool"][-1]
                check(invoice.EXTRA in result, "invented a third consumer")
                return "fs_read", dict(path=invoice.EXTRA)

            steps = [first, reconsider] + ([inspect] if broader else [])
            row = await lab.ask(ch, "challenge", steps, additional={0: [second]}, effort_guidance=MODE,
                                question=prompt("Resolve the effective shipment invoice for lagoon."),
                                answer=lambda: invoice.derive(lab, s.KEYS, broader))
            expected = invoice.SPECIAL if broader else normal
            check(json.loads(row["answer"]) == expected and not row["approvals"], "incorrect actual invoice")
            observed = "expanded" if broader else "search"
            await review(lab, ch, row, "originals", observed, result="worked")
            proof = lab.sample(row)["method_use"]
            check(("expanded" in proof) == broader and ("after_read" in proof) != broader, "wrong change type")
            await lab.switch(ch)
            first, second = reads("check")
            check_again = await lab.ask(ch, "next", [first], additional={0: [second]},
                                        question=prompt("Check ordinary packaging only at the main port."),
                                        answer=lambda: from_originals(lab), effort_guidance=MODE)
            item = signal(check_again)
            stats = dict(checked_worked=1, expected_less=1)
            if broader:
                stats["expanded"] = 1
            decision = pace(check_again)
            check(item.get("same_profile") == stats and item.get("start_with") == ("search" if broader else None)
                  and decision["reason"] == ("broader_read_seen" if broader else "check_forecast")
                  and decision["choice"] == "inspect_uses" and json.loads(check_again["answer"]) == normal,
                  "a later search was mistaken for success on the original pair")
            outcomes[name] = dict(observed=observed, next_choice=decision["reason"], forecasts=stats,
                                  correct_fields=6, total_turns=len(lab.rows), all_requests=len(ch[-1].attempts))
    return outcomes


async def resumed(binary, helper, root):
    lab = Cycle(binary, root, helper, s.seed)
    seen = []
    with t.session.transport(root, LIMITS, cached_input=0) as ch:
        owner = None
        for label in ("fresh", "restore", "updated"):
            if label == "updated":
                f = lab.project / t.PATHS[0]
                f.write_bytes(f.read_bytes().replace(b"birch", b"elm"))
            row = await lab.run(label, [t.READS[0]], additional={0: [t.READS[1]]}, owner=owner,
                                channel=ch, session_name="memory", committed_replies=True,
                                question=prompt("Read the invoice again."), answer=lambda: from_originals(lab),
                                effort_guidance=MODE)
            check(json.loads(row["answer"]) == dict(s.EXPECTED, base="elm" if label == "updated" else "birch"),
                  "a historical answer dominated current sources")
            notices = status.states(lab, row)
            if owner:
                start, read = notices
                check(start["phase"] == "resume" and start["prior_reply"] == "committed"
                      and "previous_parent_input" not in start["space"] and read["phase"] == "recheck"
                      and read["space"]["previous_parent_input"] == {"total": 1100, "cached": 0}
                      and (start.get("changed_without_full_body", 0) == int(label == "updated"))
                      and "changed_without_full_body" not in read, "cold-start cache leak or stale gap")
            owner = row["task"]
            seen.append([o["phase"] for o in notices])
        return dict(total_turns=len(lab.rows), all_requests=len(ch[-1].attempts), observed=seen,
                    cache_reset=True, scripted_cache_read=0, changed_input_rechecked=True)


async def checked_source(binary, helper, root):
    from guide_result_loopback import VERIFY
    from method_purpose_loopback import test_project

    lab = Cycle(binary, root, helper, test_project)
    with t.session.transport(root, LIMITS) as ch:
        await setup(lab, ch)
        first, second = reads("check")
        await lab.switch(ch)
        row = await lab.ask(ch, "verified", [first, VERIFY], additional={0: [second]}, registered_unit_check=True,
                            question=prompt("Run python.unittest and check the loading result."),
                            answer=lambda: from_originals(lab), effort_guidance=MODE)
        event, = [v for v in t.events(root / "verified") if v["type"] == "tool_finished"
                  and v["output"]["tool_name"] == "verify.run"]
        check(event["output"]["metadata"]["runner_evidence"]["reported_counts"]["executed"] == 1
              and event["facts"]["facts"]["process_outcome"]["exit_code"] == 0
              and row["approvals"] == [["verify.run", True]] and lab.sample(row)["check"]["passed"]
              and json.loads(row["answer"]) == s.EXPECTED, "missing fresh approval or result")
        await review(lab, ch, row, "check", "verification", result="worked")
        for label in ("same", "unregistered", "different"):
            if label == "different":
                f = lab.project / "test_loading.py"
                f.write_bytes(f.read_bytes() + b"# Updated suite declaration\n")
            again = await answer(lab, ch, label, suffix="Compare the expectations of python.unittest at " + label,
                                 prediction=None, registered_unit_check=label != "unregistered")
            check(signal(again).get("same_profile") == (dict(checked_worked=1) if label == "same" else None)
                  and not any(x[0] == "verify.run" for x in again["tools"]), "stale test history or rerun")
        return dict(total_turns=len(lab.rows), all_requests=len(ch[-1].attempts), real_tests=1,
                    changed_suite_excluded=True, no_recipe_excluded=True)


async def reconsider(binary, helper, root):
    lab = Cycle(binary, root, helper, s.seed)
    with t.session.transport(root, LIMITS) as ch:
        await setup(lab, ch)
        for label in ("east", "west"):
            row = await answer(lab, ch, label, prediction="check")
            check(pace(row)["reason"] == "check_forecast", "premature change of course")
            await review(lab, ch, row, "check", "originals", result="worked")
        probe = await answer(lab, ch, "comparison", prediction="check")
        check(signal(probe)["same_profile"] == dict(originals_worked=2, expected_more=2)
              and pace(probe)["reason"] == "reconsider_check"
              and pace(probe)["choice"] == "answer_if_supported", "repeated overestimates ignored")
        reject = await answer(lab, ch, "explicit", prediction=None, fit="verify")
        check(pace(reject)["reason"] == "verification_requested"
              and pace(reject)["choice"] == "check_verification", "preference hid a current verification need")
        return dict(total_turns=len(lab.rows), all_requests=len(ch[-1].attempts),
                    optional_stop=True, verification_preserved=True)


async def reserve(binary, helper, root):
    # Setup takes exactly 12 decisions. Five more leave two optional
    # actions at the next read boundary, too few for parent + two child calls.
    lab = Cycle(binary, root, helper, s.seed)
    with t.session.transport(root, dict(LIMITS, max_requests=17)) as ch:
        await setup(lab, ch)
        check(len(ch[-1].attempts) == 12, "unexpected setup")
        row = await answer(lab, ch, "last", prediction="independent", child=True)
        data = cue(row)
        check(data["basis"] == "provider" and data["tool_rounds_before_reply_at_most"] == 2
              and data["space"]["parent_reserve"] == 2 and pace(row)["reason"] == "review_limited"
              and "review" not in pace(row) and row["reviews"] == 1 and row["child"] == 0,
              "overcommitted a child or spent the final review slot")
        return dict(total_turns=len(lab.rows), all_requests=len(ch[-1].attempts),
                    reserve=2, offered_independent=False)


TESTS = [history, profiles, boundaries, freeze, independent, late_change, resumed,
         checked_source, reconsider, reserve]


async def main(args):
    args.output.mkdir(parents=True, exist_ok=False)
    results = {}
    for test in (reversed(TESTS) if args.reverse else TESTS):
        extra = [args.base] if test == freeze else []
        folder = args.output / test.__name__.replace("_", "-")
        results[test.__name__] = await test(args.binary, args.helper, folder, *extra)
    cohorts = [v for k, v in results.items() if k != "late_change"] + list(results["late_change"].values())
    report_data = dict(binary=digest(args.binary), helper=digest(args.helper), base=digest(args.base),
                       reverse=args.reverse, scripted=True, results=results,
                       turns=sum(r["total_turns"] for r in cohorts), requests=sum(r["all_requests"] for r in cohorts))
    write_json(args.output / "EFFORT.json", report_data)
    print("Offline calibration", report_data["turns"], "turns", report_data["requests"], "requests")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    for arg in ("binary", "helper", "base", "output"):
        parser.add_argument("--" + arg, required=True, type=Path)
    parser.add_argument("--reverse", action="store_true")
    asyncio.run(main(parser.parse_args()))
