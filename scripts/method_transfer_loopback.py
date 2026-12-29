"""Local cross-question strategy controls with actual file evidence.

The responder follows a fixed policy and extracts answers from the current
observations. It never consults a live provider or grades itself.
"""
import argparse
import asyncio
import json
from pathlib import Path

from continuation_behavior_trial import check, digest, write_json
from method_scope_loopback import (
    Cycle, LIMITS, LOOK, NAME, account, back, change, inspect, isolated, operator, p, pace,
    prompt, read, report, rule, seed, setup, signal, t,
)

QUESTIONS = (
    "Check both desks and the cost of the bundle.",
    "What would the two assignments be and how much do all crates cost?",
    "We know the two locations. Compare the normal and exceptional results and calculate the fee.",
    "Calculate a three-crate charge and distinguish normal from weekend allocation.",
    "Reconcile the pricing policy with dispatch. Explain both results through the requested fields.",
    "Read the dispatch branch before choosing the route. Include the batch price.",
    "The entry point is unknown. Locate the current assignment and verify both outcomes.",
    "Has the weekend assignment changed? Include the usual desk and the bundle amount.",
)


async def controls(lab, ch, *, reverse=False, enabled=True):
    author = await setup(lab, ch, related=enabled)
    specimens = []
    order = [(0, True), (1, True), (0, False), (1, False)]
    for i, (question, search) in enumerate(reversed(order) if reverse else order):
        row, info = await read(lab, ch, f"control-{i}", QUESTIONS[question],
                               search=search, feedback="worked")
        if reverse and i == 2:
            check(signal(row).get("state") == "compare_only" and signal(row).get("reason") == "unpaired_repeat",
                  "no opportunity to complete an exact control in reverse order")
        check(signal(row).get("check") == LOOK and not signal(row).get("related")
              and "related" not in info["method_use"], "premature transfer")
        specimens.append((row, info))
    samples = [q for _, q in specimens]
    check(len({r["owner"] for r in samples}) == 4 and len({r["question"] for r in samples}) == 2
          and len({r["evidence"] for r in samples}) == len({r["inputs"] for r in samples}) == 1
          and len({r["method_use"]["scope"] for r in samples}) == 1, "unmatched controls")
    return author, specimens


async def transfer(binary, helper, root):
    lab = Cycle(binary, root, helper, seed)
    with t.session.transport(root, LIMITS) as ch:
        author, specimens = await controls(lab, ch)
        exact, proof = await read(lab, ch, "exact", QUESTIONS[0])
        check(signal(exact)["start_with"] == "originals" and not signal(exact).get("related")
              and "read_first" in proof["method_use"] and "related" not in proof["method_use"],
              "exact result reclassified")
        levels = []
        for i, expected in enumerate(["candidate", "candidate", "supported", "supported"]):
            adverse = i == 3
            row, info = await read(lab, ch, f"apply-{i}", QUESTIONS[i+2], child=True, wrong=adverse,
                                   feedback="needs_correction" if adverse else "worked")
            item = signal(row)
            stage = item["related"]["stage"]
            check(stage == expected and item["related"]["prior_pairs"] == 2
                  and info["method_use"]["related"]["stage"] == stage
                  and "read_first" not in info["method_use"]
                  and info["evidence"] == specimens[0][1]["evidence"], "wrong comparison basis")
            choice = pace(row)
            if stage == "candidate":
                check(not item.get("start_with") and choice["choice"] == "weigh_transfer"
                      and choice["tool"] in p.names(lab.packets[1])
                      and choice["arguments"] == {"pattern": NAME, "literal": True}, "no way to reject analogy")
            else:
                check(item["start_with"] == "originals" and choice["choice"] == "answer_if_supported"
                      and choice["reason"] == "related_reports", "verified evidence did not reach closing choice")
            levels.append(stage)
        stop, sample = await read(lab, ch, "stopped", QUESTIONS[6], search=True)
        check(not signal(stop).get("related") and signal(stop)["reason"] == "related_corrected"
              and "related" not in sample["method_use"] and any(t["traced"] for t in sample["grounding"]["terms"]),
              "counterexample did not halt transfer")
        await back(lab, ch, author["task"])
        view = await inspect(lab, ch, "audit")
        totals = view["related"]
        check(view["review"] == "related_corrected" and view["observations"]["corrected"] == 0
              and totals["corrected"] == 1 and totals["worked"] == 3 and totals["fewer_decisions"] == 3,
              "credit, omission and harm conflated")
    return dict(turns=len(lab.rows), levels=levels, observations=totals, original_method_corrections=0,
                exact_still_distinct=True, scripted_fields=[3, 3, 3, 2, 3])


async def rebound(binary, helper, root):
    lab = Cycle(binary, root, helper, seed)
    with t.session.transport(root, LIMITS) as ch:
        author, specimens = await controls(lab, ch, reverse=True)
        _, older = await read(lab, ch, "trial", QUESTIONS[2], feedback="worked")
        ref = specimens[-1][0]
        await back(lab, ch, ref["task"])
        await operator(lab, ch, [report(ref, 1, "withdrawn")], [True])
        await lab.switch(ch)
        absent = await lab.ask(ch, "off", [], question=prompt(QUESTIONS[3]))
        check(not signal(absent).get("related"), "withdrawn control still granted transfer")
        await back(lab, ch, ref["task"])
        await operator(lab, ch, [report(ref, 2, "worked")], [True])
        fresh, newly = await read(lab, ch, "new", QUESTIONS[3])
        check(signal(fresh)["related"]["worked"] == 0
              and newly["method_use"]["related"]["basis"] != older["method_use"]["related"]["basis"],
              "regraded control inherited credit")
        await lab.switch(ch)
        different = await lab.ask(ch, "extra", [t.READS[0]], additional={0: [t.READS[1]]},
                                  question=prompt(QUESTIONS[4] + ' Include "zone".'), child=True,
                                  answer="The area for zone is unresolved in the two originals.")
        check(not signal(different) and "method_use" not in lab.sample(different)
              and pace(different).get("choice") == "check_gap" and not different["child"],
              "extra field ignored or a real gap displaced by the old method")
        path = lab.project / t.PATHS[0]
        path.write_bytes(path.read_bytes().replace(b"price = 9", b"price = 8"))
        await lab.switch(ch)
        changed = await lab.ask(ch, "changed", [], question=prompt(QUESTIONS[5]))
        check(not signal(changed), "old comparison survived changed pages")
        await back(lab, ch, author["task"])
        view = await inspect(lab, ch, "stale")
        check(view["review"] == "unconfirmed_sources" and not view.get("remember_method"),
              "owner could renew a stale version")
    return dict(turns=len(lab.rows), reversed=True, withdrawn=True, regraded_without_credit=True,
                extra_field_abstained=True, gap_first=True, stale_abstained=True)


async def decline_transfer(binary, helper, root):
    lab = Cycle(binary, root, helper, seed)
    with t.session.transport(root, LIMITS) as ch:
        author, _ = await controls(lab, ch)
        for i in range(2):
            row, data = await read(lab, ch, f"trace-{i}", QUESTIONS[6+i], search=True, feedback="worked")
            check(signal(row)["related"]["stage"] == "candidate"
                  and data["searches"] == 1 and pace(row)["reason"] == "uses_checked",
                  "trace not independently acknowledged")
        next_row, info = await read(lab, ch, "search-again", QUESTIONS[2], search=True)
        check(signal(next_row)["reason"] == "search_retained" and not signal(next_row).get("related")
              and "related" not in info["method_use"], "continued searching ignored")
        await back(lab, ch, author["task"])
        listing = await inspect(lab, ch, "reassess")
        stats = listing["related"]
        check(stats["searched_worked"] == 2 and stats["worked"] == 0 and stats["fewer_decisions"] == 0,
              "search incorrectly rewarded as direct reading")
    return dict(turns=len(lab.rows), search_retained=True, observations=stats)


async def no_permission(binary, helper, root):
    lab = Cycle(binary, root, helper, seed)
    with t.session.transport(root, LIMITS) as ch:
        _, records = await controls(lab, ch, enabled=False)
        item, data = await read(lab, ch, "reword", QUESTIONS[2], search=True)
        check(signal(item).get("check") == LOOK and not signal(item).get("related")
              and "related" not in data["method_use"] and signal(item)["observations"]["unused_since_use"] == 0,
              "history implicitly opted into transfer")
        exact, delivered = await read(lab, ch, "exact", QUESTIONS[1])
        check("read_first" in delivered["method_use"] and signal(exact)["start_with"] == "originals"
              and delivered["evidence"] == records[1][1]["evidence"], "exact policy lost")
    return dict(turns=len(lab.rows), related=False, exact=True)


async def budget(binary, helper, root):
    counts = {}
    turns = 0
    for label, remaining in (("tight", 2), ("one", 3), ("open", 6)):
        lab = Cycle(binary, root / label, helper, seed)
        with t.session.transport(lab.root, dict(LIMITS, max_requests=26 + remaining)) as ch:
            await controls(lab, ch)
            check(len(ch[-1].attempts) == 26, "unexpected preparation calls")
            row, data = await read(lab, ch, "reader", QUESTIONS[2], child=True)
            cue, choice = signal(row), pace(row)
            if label == "tight":
                check(cue.get("limited") and not cue.get("related") and "method_use" not in data
                      and row["parent"] == 2, "reply lost or unfunded transfer counted")
            elif label == "one":
                check(choice["choice"] == "last_check" and not choice.get("tool"), "unfunded follow-up")
            else:
                check(choice["choice"] == "weigh_transfer", "no direct comparison")
            counts[label] = dict(calls=row["parent"], child=row["child"], choice=choice.get("choice"))
            turns += len(lab.rows)
    return dict(turns=turns, cases=counts)


async def escape(binary, helper, root):
    lab = Cycle(binary, root, helper, seed)
    with t.session.transport(root, LIMITS) as ch:
        author, _ = await controls(lab, ch)
        for i in range(2):
            await read(lab, ch, f"support-{i}", QUESTIONS[2+i], feedback="worked")
        await lab.switch(ch)

        def search_after_read(notes):
            effort = notes["evidence_pace"]["effort"]
            check(effort["choice"] == "answer_if_supported" and effort["reason"] == "related_reports",
                  "different scope or missing first read")
            check("search_grep" in p.names(lab.packets[1]), "no direct check after a successful transfer")
            return "search_grep", {"pattern": NAME, "literal": True}

        from method_scope_loopback import EXPECTED, from_originals
        question = prompt("We found a special-day exception. Check the callers and verify both results.")
        row = await lab.ask(ch, "override", [t.READS[0], search_after_read],
                            additional={0: [t.READS[1]]}, child=True, question=question,
                            answer=lambda: from_originals(lab))
        isolated(lab)
        sample = lab.sample(row)
        check(signal(row)["related"]["stage"] == "supported"
              and row["tools"] == [["fs.read", True], ["fs.read", True], ["search.grep", True]]
              and not row["child"] and json.loads(row["answer"]) == EXPECTED
              and any(x["traced"] for x in sample["grounding"]["terms"]),
              "supported advice could not be set aside")
        await operator(lab, ch, [report(row, 0, "worked")], [True])
        await back(lab, ch, author["task"])
        stats = (await inspect(lab, ch, "value"))["related"]
        check(stats["worked"] == 2 and stats["searched_worked"] == 1
              and stats["fewer_decisions"] == 2, "late search credited as a saving")
    return dict(turns=len(lab.rows), override_observed=True, stats=stats)


async def review_child(binary, helper, root):
    from independent_comparison_loopback import WRONG, assert_blind, compare, comparison, report as opinion
    from working_method_loopback import d, origin, publish
    from method_value_loopback import answer
    lab = Cycle(binary, root, helper)
    with t.session.transport(root, LIMITS) as ch:
        await publish(lab, ch)
        await origin(lab, ch)
        method = dict(rule(), focus="HarborRoute",
                      cases=[dict(fields=["lane", "alert", "timeout"], check=LOOK, try_related=True)])
        await change(lab, ch, "keep", method=method)
        for i, (q, search) in enumerate([(0, True), (0, False), (1, True), (1, False)]):
            row, _ = await answer(lab, ch, f"pair-{i}", search=search, question=t.FOLLOW + f" Work item {q}.")
            await operator(lab, ch, [report(row, 0, "worked")], [True])
        bad, _ = await answer(lab, ch, "missed", question=t.FOLLOW + " Check the new shipment.", wrong=True)
        check(signal(bad)["related"]["stage"] == "candidate", "missing related comparison")
        await operator(lab, ch, [report(bad, 0, "needs_correction")], [True])
        await lab.switch(ch)

        def ask(notes):
            actual = notes["evidence_pace"]["effort"]
            check(actual["choice"] == "independent_if_needed" and actual["reason"] == "related_corrected",
                  "lost specific review reason")
            return compare(t.EXPECTED)

        reviewed = await lab.ask(ch, "child", [t.READS[0], ask], additional={0: [t.READS[1]], 2: d.STEPS[1:]},
                                 question=t.FOLLOW + " Reconcile exceptions. OPERATOR_ONLY", child=True,
                                 child_reads=d.STEPS[:1], child_reply=json.dumps(opinion(wrong=True)),
                                 answer=lambda: p.verified_excerpt_answer(lab))
        assert_blind(lab.packets)
        comparison(lab, [True, True])
        isolated(lab)
        check(reviewed["child"] == 2 and not reviewed["approvals"]
              and WRONG in t.one(reviewed, "research_check")["findings"]
              and json.loads(reviewed["answer"]) == t.EXPECTED
              and not p.checkpoint_rows(root, reviewed["task"]),
              "unsupported judgment or child counted as a saving")
    return dict(turns=len(lab.rows), wrong_opinion_rejected=True, child_calls=2, no_savings_credit=True)


async def main(args):
    args.output.mkdir(parents=True)
    cases = {}
    for name, test in [("transfer", transfer), ("withdrawal", rebound), ("search", decline_transfer),
                       ("without", no_permission), ("budget", budget), ("override", escape), ("child", review_child)]:
        cases[name] = await test(args.binary, args.helper, args.output / name)
    summary = account(args.output, cases, extra=2)
    summary.update(binary=digest(args.binary), helper=digest(args.helper))
    write_json(args.output / "CONTROL.json", summary)
    print("Verified", summary["turns"], "native turns and", summary["requests"], "local requests")


if __name__ == "__main__":
    cli = argparse.ArgumentParser(description=__doc__)
    for field in ("binary", "helper", "output"):
        cli.add_argument("--" + field, type=Path, required=True)
    asyncio.run(main(cli.parse_args()))
