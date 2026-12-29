"""Local controls for grounded practices, ownership and evidence-aware effort.

The responder is scripted. Python verification uses real approved processes.
No provider, previous experiment or existing user workspace is needed.
"""

import argparse
import asyncio
import json
from hashlib import sha256
from pathlib import Path

from continuation_behavior_trial import check, digest, write_json
from decision_paths_loopback import d, p, t
from guide_result_loopback import Cycle, operator, report, seed_test, VERIFY
from guide_stewardship_loopback import LIST, LIMITS, card, check_change, command, publish
from independent_comparison_loopback import WRONG, assert_blind, compare, comparison, report as opinion
from decision_adoption_trial import grade
from route_trial_loopback import actions, back, direct, pace, snapshot

SAVE = "remember_method"
RETIRE = "retire_method"
LOOK = "trace_uses"
PAIR = "read_together"
SUITE = "recheck_suite"
PRIVATE = "LOCAL_METHOD_REASON_582"
OPPOSITE = "LOCAL_METHOD_EXCEPTION_428"
ASK = "Review past investigations of `HarborRoute` and the quoted fields \"lane\" and \"timeout\"."
SUITE_ASK = "Check the registered python.unittest suite on these sources."


def claim(kind, name="HarborRoute"):
    return dict(focus=name, check=kind,
                principle="Compare the rule and its consumer before deciding. " + PRIVATE,
                counterexample="The dispatcher may override the ordinary path. " + OPPOSITE)


def offer(notes):
    methods = notes["method_review"]
    (item,) = methods["rows"]
    listing = notes["guide_learning"]
    token = listing["rows"][item["row_index"]][-1]
    check(methods["op"] == listing["op"] == "manage_learning", "not the current management surface")
    return listing["tool"], item, token


def signal(row):
    return row["surface"][0]["cards"].get("working_method", {})


def private(lab, extra=()):
    for packet in lab.packets:
        raw = json.dumps(packet)
        check(not any(value in raw for value in (PRIVATE, OPPOSITE, *extra)), "old private method escaped")
        for name in ("working_method", "method_review"):
            if card(packet, name):
                check(not t.session.child_packet(packet), "parent practice reached child")
                if name == "working_method":
                    check(len(t.session.encode(card(packet, name))) <= 768, "oversized working practice")


async def origin(lab, ch, label="first", *, wrong=True, **opts):
    answer = json.dumps(dict(t.EXPECTED, timeout=5)) if wrong else json.dumps(t.EXPECTED)
    row = await lab.ask(ch, label, [p.lookup, t.READS[0]], additional={1: [t.READS[1]]},
                        extra="Review the current " + label + " branch.", answer=answer, **opts)
    data = lab.sample(row)
    symbols = {term["digest"]: term["occurrences_in_files"] for term in data["grounding"]["terms"]}
    check(symbols[sha256(b"HarborRoute").hexdigest()] == 2 and data["grounding"]["together"]
          and "method" not in data and "feedback" not in data, "no real cross-file observation")
    await operator(lab, ch, [report(row, 0, "needs_correction")], [True])
    return row


async def edit(lab, ch, name, goal, *, field="HarborRoute", accepted=True, mutate=None,
               replay=None, captured=None, question=ASK, **opts):
    action = SAVE if goal else RETIRE
    before = {}

    def select(notes):
        tool, item, token = offer(notes)
        before.update(item)
        if captured is not None:
            captured.append(token)
        args = dict(op="manage_learning", action=action, candidate=replay or token)
        if goal:
            args["method"] = claim(goal, field)
        if mutate:
            before["restore"] = mutate()
        return tool, args

    def answer():
        if restore := before.pop("restore", None):
            check(not t.note_output(lab.root / name)[-1]["ok"], "changed inputs admitted")
            restore()
        return "Practice reviewed."

    row = await lab.ask(ch, name, [LIST, select], question=question, answer=answer, **opts)
    trace = list(t.events(lab.root / name))
    check(action not in actions(lab.packets[0]) and action in actions(lab.packets[1])
          and all(action not in actions(q) for q in lab.packets[2:]), "stale or missing action schema")
    result = t.note_output(lab.root / name)[-1]
    writes = [e for e in trace if e["type"] == "guide_learning_changed"]
    check(result["ok"] == accepted and len(writes) == int(accepted) and not row["approvals"], "wrong method admission")
    if accepted:
        data = json.loads(result["model_content"])
        (event,) = writes
        check(event["action"] == data["action"] == action and data["persistence"] == "checkpoint"
              and event["method"]["edit"]["revision"] == data["method"]["revision"]
              and data["method"]["retired"] == (goal is None) and data["method"]["private_claim"]
              and not data["notes_changed"] and not data["publication_changed"]
              and any(e["type"] == "checkpoint_durable" and e["sequence"] == data["checkpoint_sequence"]
                      for e in trace), "bad mutation receipt")
        check(not any(s in json.dumps(event) for s in (PRIVATE, OPPOSITE)), "private claim in learning event")
    return before


async def trace(lab, ch, name, term="HarborRoute", **options):
    steps = [("search_grep", {"pattern": term, "literal": True}), t.READS[0]]
    return await lab.ask(ch, name, steps, additional={1: [t.READS[1]]}, derive=True,
                         extra="Confirm the " + name + " paths.", **options)


async def lifecycle(binary, helper, root):
    lab = Cycle(binary, root, helper)
    states = []
    with t.session.transport(root, LIMITS) as ch:
        await publish(lab, ch)
        first = await origin(lab, ch)
        offered = await edit(lab, ch, "save", LOOK)
        check("remember_method" in offered and LOOK in offered["checks"], "cannot learn from correction")
        source = snapshot(lab, first)
        stamp = source["method"]["stamp"]["edit"]
        check(stamp["revision"] == 1 and stamp["basis_turn"] == first["turn"], "unbound practice")
        for name, expected in [("check-a", "proposed"), ("check-b", "observed"), ("check-c", "supported")]:
            await lab.switch(ch)
            row = await trace(lab, ch, name, child=True)
            current = signal(row)
            states.append(current["state"])
            private(lab, [stamp["id"], first["turn"], first["task"]])
            actual = lab.sample(row)
            check(current["state"] == expected and current["check"] == LOOK
                  and actual["method_use"]["ids"] == [stamp["id"]]
                  and any(t["traced"] for t in actual["grounding"]["terms"]),
                  "unconfirmed acquisition")
            if expected == "supported":
                check(pace(row).get("reason") == "reported_method_evidence"
                      and pace(row)["choice"] == "answer_if_supported", "no evidence-based closeout")
            await operator(lab, ch, [report(row, 0, "worked" if name != "check-c" else "needs_correction")], [True])
        await lab.switch(ch)
        adverse = await direct(lab, ch, "adverse")
        private(lab)
        stop = signal(adverse)
        check(stop.get("state") == "counterexample" and not stop.get("check")
              and stop["observations"]["worked"] == 2 and stop["observations"]["corrected"] == 1
              and "method_use" not in lab.sample(adverse), "negative evidence did not suspend method")
        await back(lab, ch, first["task"])
        seen = await edit(lab, ch, "revise", PAIR)
        replacement = snapshot(lab, first)["method"]["stamp"]["edit"]
        check(seen["state"] == "counterexample" and seen["private_claim"] == claim(LOOK)
              and replacement["revision"] == 2 and replacement["replaces"] == stamp["id"],
              "lost owner reasoning or revision link")
        await lab.switch(ch)
        again = await direct(lab, ch, "revised")
        private(lab)
        check(signal(again)["state"] == "proposed"
              and lab.sample(again)["method_use"]["ids"] == [replacement["id"]], "new method inherited credit")
        await back(lab, ch, first["task"])
        await edit(lab, ch, "retire", None)
        check("method" not in snapshot(lab, first), "retired method still present")
        await lab.switch(ch)
        clean = await direct(lab, ch, "fresh")
        check(not signal(clean) and p.lead(clean).get("reported_results"), "retirement erased operator history")
    return dict(turns=len(lab.rows), states=states, revised=True, retired=True)


async def governance(binary, helper, root):
    lab = Cycle(binary, root, helper)
    with t.session.transport(root, LIMITS) as ch:
        await publish(lab, ch)
        first = await origin(lab, ch)
        tokens = []
        await edit(lab, ch, "keep", PAIR, captured=tokens)
        await edit(lab, ch, "stale-token", LOOK, replay=tokens[0], accepted=False)
        await edit(lab, ch, "duplicate", PAIR, accepted=False)
        await edit(lab, ch, "not-mentioned", PAIR, field="AbsentIdentifier", accepted=False)
        await edit(lab, ch, "only-one", LOOK, field="timeout", accepted=False)

        def drift():
            f = lab.project / t.PATHS[0]
            before = f.read_bytes()
            f.write_bytes(before.replace(b"quartz", b"copper"))
            return lambda: f.write_bytes(before)

        await edit(lab, ch, "changed-while-saving", LOOK, accepted=False, mutate=drift)
        check(snapshot(lab, first)["method"]["stamp"]["edit"]["revision"] == 1, "rejected proposal changed history")
        await lab.switch(ch)
        restore = drift()
        stale = await lab.ask(ch, "changed", [], extra="Inspect after a source change.")
        check(not signal(stale), "stale practice entered current input")
        restore()
        await back(lab, ch, first["task"])
        await operator(lab, ch, [report(first, 1, "withdrawn")], [True])
        await lab.ask(ch, "removed", [LIST], question=ASK)
        (_, review, _) = offer(lab.rows["removed"]["surface"][1]["cards"])
        check(review["state"] == "source_withdrawn" and "remember_method" not in review,
              "withdrawn correction still supplied a premise")
        await lab.switch(ch)
        row = await direct(lab, ch, "withdrawn")
        check(not signal(row), "old opinion survived source withdrawal")
        await operator(lab, ch, [report(first, 2, "needs_correction")], [True])
        await lab.switch(ch)
        newer = await direct(lab, ch, "newer")
        check(not signal(newer) and p.lead(newer)["reported_results"]["strategy"] == "recheck_guide",
              "new judgment inherited a practice from the previous revision")
        await back(lab, ch, first["task"])
        await edit(lab, ch, "new-basis", PAIR)
        check(snapshot(lab, first)["method"]["stamp"]["basis"]["correction"]["feedback_revision"] == 3,
              "wrong source after deliberate rebinding")
    return dict(turns=len(lab.rows), refused=5, grade_rebound=True)


async def privacy(binary, helper, root):
    lab = Cycle(binary, root, helper)
    with t.session.transport(root, LIMITS) as ch:
        await publish(lab, ch)
        first = await origin(lab, ch)
        await edit(lab, ch, "learn", PAIR)
        for label, action, exposed in [("local", "local", False), ("resume", "resume", True),
                                       ("pause", "pause", False), ("resume-again", "resume", True),
                                       ("drop", "forget", False)]:
            await lab.ask(ch, label, [LIST, command(action)], question="Manage my local contribution.")
            check_change(root / label, action)
            if action == "pause":
                await lab.ask(ch, "hidden", [LIST], question=ASK)
                item = card(lab.packets[1], "method_review")["rows"][0]
                check(set(item) == {"row_index", "retire_method", "revision"}, "pause exposed a claim")
            await lab.switch(ch)
            other = await direct(lab, ch, "after-" + label)
            private(lab)
            check(bool(signal(other)) == exposed, "wrong contribution scope " + action)
            await back(lab, ch, first["task"])
        last = await lab.ask(ch, "forgotten", [LIST], question=ASK)
        check(not t.cards(last, "method_review") and SAVE not in actions(lab.packets[1]), "forgotten claim returned")
    return dict(turns=len(lab.rows), local_pause_forget=True)


async def disuse(binary, helper, root):
    lab = Cycle(binary, root, helper)
    with t.session.transport(root, LIMITS) as ch:
        await publish(lab, ch)
        source = await origin(lab, ch)
        await edit(lab, ch, "capture", LOOK, field="lane")
        await lab.switch(ch)
        other = await lab.ask(ch, "different-field", [], question=t.FOLLOW.replace('"lane"', '"cost"'))
        check(not signal(other), "a shared version alone matched a different question")
        for label in ("left", "right"):
            await lab.switch(ch)
            row = await direct(lab, ch, label)
            private(lab)
            check(signal(row)["check"] == LOOK and signal(row)["focus"] == "lane", "missing scoped practice")
            check(pace(row)["reason"] in ("missing_use_check", "reply_corrected"),
                  "unobserved search was treated as supported")
        await lab.switch(ch)
        unneeded = await direct(lab, ch, "dormant", child=True)
        cue = signal(unneeded)
        check(cue.get("state") == "unused" and cue["observations"]["unused"] == 2
              and cue["observations"]["observed"] == 0 and not cue.get("check")
              and not unneeded["child"] and pace(unneeded)["choice"] == "compare_sources",
              "disuse escalated into a mandate")
        await back(lab, ch, source["task"])
        prior = await edit(lab, ch, "retire", None)
        check(prior["state"] == "unused" and prior["review"] == "repeated_disuse", "owner did not see disuse")
    return dict(turns=len(lab.rows), opportunities=2, retired=True, unrelated_hidden=True)


async def later_disuse(binary, helper, root):
    lab = Cycle(binary, root, helper)
    with t.session.transport(root, LIMITS) as ch:
        await publish(lab, ch)
        first = await origin(lab, ch)
        await edit(lab, ch, "capture", LOOK)
        await lab.switch(ch)
        await direct(lab, ch, "earlier-miss")
        await lab.switch(ch)
        seen = await trace(lab, ch, "used")
        await operator(lab, ch, [report(seen, 0, "worked")], [True])
        for label in ("new-a", "new-b"):
            await lab.switch(ch)
            row = await direct(lab, ch, label)
            check(signal(row)["state"] == "observed" and signal(row)["check"] == LOOK,
                  "a miss before adoption polluted the new window")
            private(lab, [first["task"], seen["turn"]])
        await lab.switch(ch)
        last = await direct(lab, ch, "review")
        totals = signal(last)["observations"]
        check(signal(last)["state"] == "unused" and not signal(last).get("check")
              and totals["worked"] == 1 and totals["unused"] == 3 and totals["unused_since_use"] == 2,
              "old success prevented review after repeated disuse")
        await back(lab, ch, first["task"])
        prior = await edit(lab, ch, "revise", PAIR)
        check(prior["review"] == "repeated_disuse", "missing owner's reason")
    return dict(turns=len(lab.rows), prior_use=True, observed=totals, revised=True)


async def peers(binary, helper, root):
    lab = Cycle(binary, root, helper)
    with t.session.transport(root, LIMITS) as ch:
        await publish(lab, ch)
        a = await origin(lab, ch)
        await lab.switch(ch)
        b = await origin(lab, ch, "other")
        await edit(lab, ch, "learn-b", PAIR)
        await back(lab, ch, a["task"])
        await edit(lab, ch, "learn-a", PAIR)
        await lab.switch(ch)
        joint = await direct(lab, ch, "joint")
        private(lab)
        check(signal(joint)["sources"] == 2 and len(lab.sample(joint)["method_use"]["ids"]) == 2,
              "equivalent practices did not coalesce")
        await lab.switch(ch)
        once = await lab.ask(ch, "once", [], extra="Review the result.")
        check(signal(once)["observations"]["observed"] == 1, "counted one exposure twice")
        await back(lab, ch, b["task"])
        old = await edit(lab, ch, "revise", LOOK)
        check(old["review"] == "duplicate" and old["peers"] == dict(equivalent=1, different=0), "no overlap notice for the author")
        await lab.switch(ch)

        def ask_child(notes):
            choice = notes["evidence_pace"]["effort"]
            check(choice["choice"] == "independent_if_needed" and choice["reason"] == "different_methods",
                  "conflicting checks did not reach a decision")
            return compare(t.EXPECTED)

        row = await lab.ask(ch, "clash", [t.READS[0], ask_child], additional={0: [t.READS[1]], 2: d.STEPS[1:]},
                            child=True, child_reads=d.STEPS[:1], child_reply=json.dumps(opinion(wrong=True)),
                            extra="Check the routing. OPERATOR_ONLY", answer=lambda: p.verified_excerpt_answer(lab))
        private(lab)
        assert_blind(lab.packets)
        comparison(lab, [True, True])
        check(WRONG in t.one(row, "research_check")["findings"], "missing dissenting claim")
        check(signal(row)["state"] == "different_priorities" and not signal(row).get("check")
              and row["child"] == 2 and json.loads(row["answer"]) == t.EXPECTED and not row["approvals"]
              and not p.checkpoint_rows(root, row["task"]), "unsupported conclusion from disagreement")
        await back(lab, ch, b["task"])
        review = await edit(lab, ch, "retire-one", None)
        check(review["review"] == "different_priorities" and review["peers"]["different"] == 1 and "method" not in snapshot(lab, b), "lost peer conflict")
        await lab.switch(ch)
        left = await direct(lab, ch, "remaining")
        check(signal(left)["sources"] == 1 and signal(left)["check"] == PAIR
              and snapshot(lab, a)["method"]["stamp"]["edit"]["revision"] == 1,
              "one author changed the other's method")
    return dict(turns=len(lab.rows), merged=2, counted_once=True, child_requests=2,
                parent_fields=3, wrong_claim_rejected=True, peer_retained=True)


async def real_check(binary, helper, root):
    lab = Cycle(binary, root, helper, lambda project: seed_test(project, "fail"))
    cfg = dict(registered_unit_check=True)
    exits = []

    def native(label, row):
        check(row["approvals"] == [["verify.run", True]] and row["tools"][-1] == ["verify.run", False],
              "expected exactly one separately approved check")
        (e,) = [e for e in t.events(root / label) if e["type"] == "tool_finished"
                and e["output"]["tool_name"] == "verify.run"]
        code = e["facts"]["facts"]["process_outcome"]["exit_code"]
        check(code == 1 and e["output"]["metadata"]["runner_evidence"]["reported_counts"]["executed"] == 1,
              "need a failed, nonempty real verification")
        exits.append(code)

    def drift():
        path = lab.project / "test_current.py"
        before = path.read_bytes()
        path.write_bytes(before + b"\n# changed test inputs\n")
        return lambda: path.write_bytes(before)

    with t.session.transport(root, LIMITS) as ch:
        await publish(lab, ch)
        seed = await lab.ask(ch, "failure", [p.lookup, t.READS[0], VERIFY], additional={1: [t.READS[1]]},
                             extra=SUITE_ASK, **cfg)
        native("failure", seed)
        check(not lab.sample(seed)["check"]["passed"] and "feedback" not in lab.sample(seed),
              "failed suite promoted to a grade")
        await edit(lab, ch, "changed-at-save", SUITE, field="timeout", mutate=drift, accepted=False, **cfg)
        saved = await edit(lab, ch, "remember", SUITE, field="timeout", **cfg)
        check(saved["remember_method"] == "failed_check" and SUITE in saved["checks"], "wrong premise")
        await lab.switch(ch)
        unnamed = await lab.ask(ch, "unnamed", [], extra="Review without running checks.", **cfg)
        check(not signal(unnamed) and not unnamed["tools"], "unrequested recipe")
        await lab.switch(ch)
        second = await lab.ask(ch, "recheck", [t.READS[0], VERIFY], additional={0: [t.READS[1]]},
                               extra=SUITE_ASK, **cfg)
        native("recheck", second)
        private(lab)
        check(signal(second)["check"] == SUITE and pace(second)["choice"] == "consider_named_check"
              and lab.sample(second)["check"] == lab.sample(seed)["check"], "check not tied to the same inputs")
        await lab.switch(ch)
        after = await lab.ask(ch, "after", [], extra=SUITE_ASK, **cfg)
        cue = signal(after)
        check(cue["state"] == "counterexample" and cue["observations"]["failed"] == 1 and "check" not in cue
              and not after["approvals"] and not after["tools"]
              and p.lead(after)["prior_check"]["strategy"] == "inspect_failure",
              "repeated failure did not stop reuse")
        await lab.switch(ch)
        drift()
        changed = await lab.ask(ch, "different-tests", [], extra=SUITE_ASK, **cfg)
        check(not signal(changed) and not p.lead(changed).get("prior_check"), "test version did not invalidate")
    return dict(turns=len(lab.rows), native_exits=exits, unsolicited_checks=0, version_bound=True)


async def resources(binary, helper, root):
    calls, cases = 0, {}
    for label, cap in [("tight", 14), ("one-more", 15), ("open", 32)]:
        lab = Cycle(binary, root / label, helper)
        with t.session.transport(lab.root, dict(LIMITS, max_requests=cap)) as ch:
            await publish(lab, ch)
            await origin(lab, ch)
            await edit(lab, ch, "test", LOOK)
            check(len(ch[-1].attempts) == 12, "unexpected fixture cost")
            await lab.switch(ch)
            row = await direct(lab, ch, "reader", child=True)
            cue, next_step = signal(row), pace(row)
            sample = lab.sample(row)
            check(row["delivered"] and not row["child"] and not row["approvals"], "automatic work or no reply")
            if label == "tight":
                check(cue.get("limited") and "check" not in cue and "method_use" not in sample,
                      "lost reply or credited an unavailable action")
            else:
                check(cue.get("check") == LOOK and "method_use" in sample,
                      "missing method opportunity")
                if label == "one-more":
                    check(next_step.get("choice") == "last_check", "lost last direct check")
                else:
                    check(next_step.get("choice") == "inspect_uses" and "search_grep" in p.names(lab.packets[1]),
                          "missing direct search before considering delegation")
            cases[label] = dict(decisions=row["parent"], child=row["child"], offered="check" in cue,
                                next=next_step.get("choice"))
            calls += len(lab.rows)
    return dict(turns=calls, cases=cases)


async def opt_in(binary, helper, root):
    lab = Cycle(binary, root, helper)
    with t.session.transport(root, LIMITS) as ch:
        await publish(lab, ch)
        basis = await origin(lab, ch)
        await edit(lab, ch, "kept", LOOK)
        for label, options in [("autonomy-off", dict(autonomy=False)), ("other-mode", dict(mode="adaptive"))]:
            own = await lab.ask(ch, label, [LIST], question=ASK, **options)
            check(not t.cards(own, "method_review") and not signal(own), "method surfaced outside the profile")
            for q in lab.packets:
                check(SAVE not in json.dumps(q) and RETIRE not in json.dumps(q), "method control outside profile")
            await lab.switch(ch)
            other = await direct(lab, ch, label + "-reader", **options)
            check(not signal(other), "disabled cross-task practice")
            private(lab)
            await back(lab, ch, basis["task"])
        await lab.switch(ch)
        on = await direct(lab, ch, "available-again")
        check(signal(on)["check"] == LOOK and signal(on)["state"] == "proposed",
              "disabled opportunities affected subsequent advice")
    return dict(turns=len(lab.rows), disabled_silent=True, restored_without_credit=True)


async def read_first(binary, helper, root):
    lab = Cycle(binary, root, helper)
    with t.session.transport(root, LIMITS) as ch:
        await publish(lab, ch)
        await origin(lab, ch)
        await edit(lab, ch, "capture", LOOK)
        await lab.switch(ch)

        def lookup(notes):
            effort = notes["evidence_pace"]["effort"]
            check(effort["choice"] == "inspect_uses" and effort["tool"] == "search_grep"
                  and effort["arguments"] == {"pattern": "HarborRoute", "literal": True}
                  and "review" not in effort, "no usable direct check after reading")
            return effort["tool"], effort["arguments"]

        row = await lab.ask(ch, "after-read", [t.READS[0], lookup], additional={0: [t.READS[1]]},
                            child=True, derive=True, extra="Reconsider both defaults.")
        check(signal(row)["check"] == LOOK and row["child"] == 0 and row["delivered"]
              and row["tools"] == [["fs.read", True], ["fs.read", True], ["search.grep", True]]
              and any(k["traced"] for k in lab.sample(row)["grounding"]["terms"]),
              "late search did not reach the model or gain evidence")
        check("search_grep" in p.names(lab.packets[1])
              and all((card(q, "evidence_pace") or {}).get("effort", {}).get("choice") != "inspect_uses"
                      for q in lab.packets[2:]), "missing or repeated direct option")
        await lab.switch(ch)
        disabled = await direct(lab, ch, "disabled", no_grep=True)
        check(not signal(disabled).get("check") and "method_use" not in lab.sample(disabled)
              and all("search_grep" not in p.names(q) for q in lab.packets), "disabled tool resurfaced")
        await lab.switch(ch)
        next_row = await direct(lab, ch, "observed")
        totals = signal(next_row)["observations"]
        check(totals["observed"] == 1 and totals["unused"] == 0, "wrong follow-up counts")
    return dict(turns=len(lab.rows), observed_once=True, disabled_respected=True,
                child_requests=row["child"], first_tools=[k[0] for k in row["tools"]])


async def negatives(binary, helper, root):
    lab = Cycle(binary, root, helper)
    with t.session.transport(root, LIMITS) as ch:
        await publish(lab, ch)
        seed = await origin(lab, ch, wrong=False)
        await edit(lab, ch, "save", LOOK)
        await lab.switch(ch)
        wrong = await trace(lab, ch, "wrong-name", "lane")
        viewed = lab.sample(wrong)
        check(signal(wrong)["check"] == LOOK and not any(t["traced"] for t in viewed["grounding"]["terms"]),
              "different search got credit")
        await lab.switch(ch)
        partial = await lab.ask(ch, "partial", [("fs_read", t.RANGES[0])],
                                additional={0: [("fs_read", t.RANGES[1])]}, derive=True, extra="Show both values.")
        check("grounding" not in lab.sample(partial), "partial pages were treated as complete")
        await lab.switch(ch)
        inspect = await lab.ask(ch, "count", [], extra="Re-evaluate the previous suggestions.")
        totals = signal(inspect)["observations"]
        check(totals["unused"] == 1 and totals["observed"] == 0, "incomplete pages counted as disuse")
        await back(lab, ch, seed["task"])
        await edit(lab, ch, "replace", PAIR)
        await lab.switch(ch)
        split = await lab.ask(ch, "split", [*t.READS[:2]], derive=True, extra="Review in two batches.")
        check(not lab.sample(split)["grounding"]["together"], "different decisions appeared simultaneous")
        await lab.switch(ch)
        confirm = await lab.ask(ch, "count-split", [], extra="Check both once more.")
        check(signal(confirm)["observations"]["unused"] == 1
              and signal(confirm)["observations"]["observed"] == 0, "split or old revision counted")
    return dict(turns=len(lab.rows), false_negative_preserved_evidence=True, wrong_name=True, partial=True, split=True)


async def cheap_wrong(binary, helper, root):
    from route_trial_loopback import baseline, change, trial, DIRECT

    lab = Cycle(binary, root, helper)
    with t.session.transport(root, LIMITS) as ch:
        await publish(lab, ch)
        original = await baseline(lab, ch)
        initial = lab.sample(original)
        await change(lab, ch, "cost-test", DIRECT)
        await lab.switch(ch)
        mistaken = await lab.ask(ch, "faster", [t.READS[0]], additional={0: [t.READS[1]]},
                                 extra="Inspect a related case.", answer=json.dumps(dict(t.EXPECTED, timeout=2)))
        fewer = lab.sample(mistaken)
        check(trial(mistaken)["try"] == "direct" and fewer["evidence"] == initial["evidence"]
              and fewer["batches"] < initial["batches"] and fewer["decisions"] < initial["decisions"]
              and json.loads(mistaken["answer"]) != t.EXPECTED, "need a genuinely cheaper incorrect answer")
        await operator(lab, ch, [report(mistaken, 0, "needs_correction")], [True])
        await edit(lab, ch, "respond", LOOK)
        await lab.switch(ch)
        result = await trace(lab, ch, "investigate")
        private(lab)
        check(not trial(result) and p.lead(result)["reported_results"]["strategy"] == "recheck_direct"
              and signal(result)["check"] == LOOK and json.loads(result["answer"]) == t.EXPECTED,
              "cost overruled reported quality")
        await back(lab, ch, original["task"])
        inspect = await lab.ask(ch, "assessment", [LIST], question="Evaluate this task's prediction.")
        cost = card(lab.packets[1], "guide_learning")["route_trials"]["options"][0]
        check(cost["state"] == "counterexample" and cost["observations"]["corrected"] == 1
              and not t.cards(inspect, "method_review"), "wrong author or unsupported credit")
    scores = [grade(r["answer"], t.EXPECTED)["score"] for r in (mistaken, result)]
    check(scores == [2, 3], "expected the timeout mistake followed by a complete answer")
    return dict(turns=len(lab.rows), same_pages=True, batches=[initial["batches"], fewer["batches"]],
                decisions=[initial["decisions"], fewer["decisions"]], actual_fields=scores)


async def changed_source(binary, helper, root):
    lab = Cycle(binary, root, helper)
    with t.session.transport(root, LIMITS) as ch:
        await publish(lab, ch)
        owner = await origin(lab, ch)
        await edit(lab, ch, "original", PAIR)
        path = lab.project / t.PATHS[0]
        path.write_bytes(path.read_bytes().replace(b"quartz", b"copper"))
        denied = await edit(lab, ch, "blocked", LOOK, accepted=False)
        check(denied["review"] == "unconfirmed_sources" and "remember_method" not in denied
              and denied["retire_method"], "unconfirmed original still grants a write")
        await edit(lab, ch, "retire-stale", None)
        check("method" not in snapshot(lab, owner), "stale owner could not retire")
    return dict(turns=len(lab.rows), stale_refused=True, cleanup=True)


async def compatibility(binary, base, root):
    lab = Cycle(base, root, None)
    with t.session.transport(root, LIMITS) as ch:
        await publish(lab, ch)
        first = await lab.ask(ch, "old", [p.lookup, t.READS[0]], additional={1: [t.READS[1]]}, derive=True)
        check("grounding" not in lab.sample(first), "wrong compatibility baseline")
        lab.binary = binary
        await operator(lab, ch, [report(first, 0, "needs_correction")], [True])
        old = await lab.ask(ch, "list", [LIST], question=ASK)
        check(not t.cards(old, "method_review") and SAVE not in actions(lab.packets[1]),
              "inferred historical name evidence from a legacy row")
        await origin(lab, ch, "later")
        await edit(lab, ch, "new", LOOK)
        try:
            await t.session.inspect(base, lab.project, lab.profile, "--session=cycle", "--review", "--jsonl")
        except RuntimeError as err:
            check("grounding" in str(err) or "method" in str(err), "unexpected older-reader rejection")
        else:
            raise RuntimeError("old reader ignored method state")
        await lab.ask(ch, "again", [LIST], question=ASK)
        check(card(lab.packets[1], "method_review")["rows"][0]["private_claim"] == claim(LOOK),
              "downgrade damaged the current private record")
    return dict(turns=len(lab.rows), previous_reader_refused=True, no_retroactive_learning=True)


async def main(args):
    args.output.mkdir(parents=True)
    cases = {}
    for name, run in [
        ("lifecycle", lifecycle), ("governance", governance), ("privacy", privacy), ("disuse", disuse),
        ("peers", peers), ("checks", real_check), ("budget", resources), ("negatives", negatives),
        ("quality", cheap_wrong), ("changed", changed_source), ("later-disuse", later_disuse),
        ("read-first", read_first), ("opt-in", opt_in),
    ]:
        cases[name] = await run(args.binary, args.helper, args.output / name)
    if args.base:
        cases["upgrade"] = await compatibility(args.binary, args.base, args.output / "upgrade")
    traces = [json.loads(f.read_bytes()) for f in args.output.rglob("trace.json")]
    receipts = [json.loads(f.read_bytes()) for f in args.output.rglob("wire.json")]
    check(len(traces) == sum(case["turns"] for case in cases.values()) and len(receipts) == len(cases) + 2,
          "wrong session count")
    requests = sum(r["parent"] + r["child"] for r in traces)
    check(all(r["relay_closed"] and not r["active_calls"] and not r["budget_unknown"] and not r["rejections"]
              and not r["input_tokens_reserved"] and not r["output_tokens_reserved"]
              and all(a["upstream_status_code"] == 200 and a["usage"] for a in r["attempts"])
              for r in receipts) and requests == sum(len(r["attempts"]) for r in receipts), "unsettled requests")
    write_json(args.output / "CONTROL.json", dict(
        binary=digest(args.binary), helper=digest(args.helper), base=digest(args.base) if args.base else None,
        cases=cases, turns=len(traces), requests=requests, child_requests=sum(r["child"] for r in traces),
        simulated_decisions=True, provider_forwards=0,
    ))
    print("Verified", len(traces), "local turns and", requests, "requests")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, required=True)
    parser.add_argument("--helper", type=Path, required=True)
    parser.add_argument("--base", type=Path)
    parser.add_argument("--output", type=Path, required=True)
    asyncio.run(main(parser.parse_args()))
