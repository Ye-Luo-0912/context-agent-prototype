"""Offline acceptance of method decisions, exact comparisons and later reversals.

Every turn uses a native process and a fresh named-session restore. Replies
and operator grades are scripted. All inputs stay on a local loopback.
"""

import argparse
import asyncio
import json
from hashlib import sha256
from pathlib import Path

from continuation_behavior_trial import check, digest, write_json
from decision_adoption_trial import grade
from working_method_loopback import (
    ASK, LIMITS, LIST, LOOK, PAIR, Cycle, actions, back, card, claim, command,
    direct, edit, offer, operator, origin, p, pace, private, publish, report, signal, snapshot, t,
)

SKIP = "skip_method"
PROMPT = t.FOLLOW + " Confirm the delivery behavior."
ROUTE = "HarborRoute"


async def review(lab, ch, label):
    row = await lab.ask(ch, label, [LIST], question=ASK)
    notes = row["surface"][1]["cards"]
    check(len(t.session.encode(notes["method_review"])) <= 3072, "oversized decision surface")
    return offer(notes)[1]


async def manage(lab, ch, label, *, reason=None, condition=None, accepted=True, old=None, mutate=None):
    before = {}
    action = SKIP if reason is not None else "remember_method"

    def choose(notes):
        tool, row, token = offer(notes)
        before.update(row)
        before["token"] = token
        args = dict(op="manage_learning", action=action, candidate=old or token)
        if reason is not None:
            args["skip_reason"] = reason
            if accepted:
                check(row.get(SKIP), "missing optional refusal")
        else:
            args["method"] = dict(claim(LOOK), when_quoted=condition)
        if mutate:
            before["undo"] = mutate()
        return tool, args

    def finish():
        if undo := before.pop("undo", None):
            check(not t.note_output(lab.root / label)[-1]["ok"], "save committed after source change")
            undo()
        return "Decision reviewed."

    row = await lab.ask(ch, label, [LIST, choose], question=ASK, answer=finish)
    check(not row["approvals"] and not row["writes"] and row["delivered"], "unexpected effect")
    check(all((SKIP in actions(q)) == (i == 1) for i, q in enumerate(lab.packets)),
          "stale or initially granted mutation surface")
    trace = list(t.events(lab.root / label))
    edits = [e for e in trace if e["type"] == "guide_learning_changed"]
    receipt = t.note_output(lab.root / label)[-1]
    check(receipt["ok"] == accepted and len(edits) == int(accepted), "wrong disposition")
    if not accepted:
        return before
    content = json.loads(receipt["model_content"])
    check(content["action"] == edits[0]["action"] == action and content["persistence"] == "checkpoint"
          and not content["notes_changed"] and not content["publication_changed"]
          and any(e["type"] == "checkpoint_durable" and e["sequence"] == content["checkpoint_sequence"]
                  for e in trace), "missing durable decision")
    if reason is not None:
        decision = content["method_decision"]
        check("method" not in content and "method" not in edits[0]
              and not decision["method_saved"] and not decision["operator_feedback_changed"]
              and decision["disposition"] == edits[0]["method_decision"]["disposition"] == dict(skipped=reason),
              "a refusal is not a grade or an active method")
    else:
        check(edits[0]["method"]["when_quoted"] == sha256(condition.encode()).hexdigest()
              and ROUTE not in json.dumps(edits[0]), "raw condition or missing binding")
    return before


async def decline(binary, _, helper, root):
    lab = Cycle(binary, root, helper)
    with t.session.transport(root, LIMITS) as ch:
        await publish(lab, ch)
        first = await origin(lab, ch, wrong=False)  # Deliberately misleading feedback.
        original = snapshot(lab, first)["feedback"]
        later = await lab.ask(ch, "no-choice", [], question=ASK)
        check("method_decision" not in snapshot(lab, first) and signal(later).get("review"),
              "non-action counted as refusal")
        check(signal(later).get("same_pages_and_names") == dict(others=0, worked=0, problems=0)
              and not later["tools"] and later["parent"] == 1, "must see recurrence before paying for a list")
        listed = await review(lab, ch, "inspect")
        check(listed["value"]["other_tasks_same_pages_and_names"] == 0 and listed[SKIP],
              "fabricated recurrence")

        def drift():
            path = lab.project / t.PATHS[0]
            old = path.read_bytes()
            path.write_bytes(old + b"# newer version\n")
            return lambda: path.write_bytes(old)

        missed = await manage(lab, ch, "raced", reason="one_off", mutate=drift, accepted=False)
        await manage(lab, ch, "replay", reason="one_off", old=missed["token"], accepted=False)
        await manage(lab, ch, "decline", reason="uncertain")
        state = snapshot(lab, first)
        decision = state["method_decision"]
        check(decision["basis_turn"] == first["turn"] and decision["basis"]["correction"]["feedback_revision"] == 1
              and "method" not in state and state["feedback"] == original, "lost the source of a local decision")
        muted = await lab.ask(ch, "muted", [], question=ASK)
        check(not signal(muted) and p.lead(muted)["reported_results"]["strategy"] == "recheck_guide",
              "decline suppressed a genuine operator report or failed to mute the prompt")
        repeated = await manage(lab, ch, "repeat", reason="costly", accepted=False)
        check(repeated["previous_decision"] == dict(skipped="uncertain") and not repeated.get(SKIP),
              "repeated refusal offered")
        await lab.switch(ch)
        reader = await direct(lab, ch, "other")
        private(lab, ['"skipped": "uncertain"', decision["id"]])
        check(not signal(reader) and "method_use" not in lab.sample(reader), "decline crossed tasks")
        await back(lab, ch, first["task"])
        await operator(lab, ch, [report(first, 1, "withdrawn")], [True])
        quiet = await lab.ask(ch, "withdraw", [LIST], question=ASK)
        check(not t.cards(quiet, "method_review"), "withdrawn basis still offered")
        await operator(lab, ch, [report(first, 2, "needs_correction")], [True])
        reopened = await manage(lab, ch, "new-grade", reason="costly")
        check(signal(lab.rows["new-grade"])["same_pages_and_names"] == dict(others=1, worked=0, problems=0),
              "different initiation and listing counts")
        check("previous_decision" not in reopened and reopened["value"]["other_tasks_same_pages_and_names"] == 1,
              "old refusal muted a new grade")
        seen = await edit(lab, ch, "reconsider", LOOK)
        check(seen["previous_decision"] == dict(skipped="costly") and "method_decision" not in snapshot(lab, first),
              "explicit reconsideration failed")
        await manage(lab, ch, "not-retire", reason="one_off", accepted=False)
        check("method" in snapshot(lab, first), "skip unexpectedly retired an active practice")
        await edit(lab, ch, "retire", None)
        retired = await lab.ask(ch, "retired", [], question=ASK)
        check(not signal(retired) and snapshot(lab, first)["method_decision"]["disposition"] == "retired",
              "automatic invitation returned after retirement")
        await lab.ask(ch, "forget", [LIST, command("forget")], question=ASK)
        quiet = await lab.ask(ch, "clear", [LIST], question=ASK)
        check(not t.cards(quiet, "method_review"), "forgotten refusal resurfaced")
    return dict(turns=len(lab.rows), refused=4, early_cost_visible=True, revision_reopened=True, reactivated=True, report_preserved=True)


async def scoped(binary, _, helper, root):
    lab = Cycle(binary, root, helper)
    with t.session.transport(root, LIMITS) as ch:
        await publish(lab, ch)
        first = await origin(lab, ch)
        await manage(lab, ch, "missing", condition="notSeen", accepted=False)
        await manage(lab, ch, "save", condition="timeout")
        before = snapshot(lab, first)["method"]["stamp"]
        await lab.switch(ch)
        different = await direct(lab, ch, "other-use", question=PROMPT.replace('"timeout"', "timeout"))
        check(not signal(different) and "method_use" not in lab.sample(different),
              "sharing one identifier was sufficient")
        await lab.switch(ch)
        current = await direct(lab, ch, "applies", question=PROMPT)
        private(lab)
        check(signal(current)["when_quoted"] == "timeout"
              and lab.sample(current)["method_use"]["when_quoted"] == before["when_quoted"],
              "matching condition not on current question")
        await back(lab, ch, first["task"])
        prior = await manage(lab, ch, "refine", condition="lane")
        after = snapshot(lab, first)["method"]["stamp"]
        check(prior["observations"]["unused"] == 1 and after["edit"]["revision"] == 2
              and after["edit"]["replaces"] == before["edit"]["id"], "scope revision missing")
        await lab.switch(ch)
        revised = await direct(lab, ch, "changed", question=PROMPT.replace('"timeout"', "timeout"))
        check(signal(revised)["when_quoted"] == "lane" and signal(revised)["observations"]["unused"] == 0,
              "revised scope inherited earlier votes")
    return dict(turns=len(lab.rows), unrelated_omitted=True, scoped=True, narrowed=True)


async def answer(lab, ch, label, *, search=False, question=PROMPT, wrong=False, **opts):
    await lab.switch(ch)
    steps = [t.READS[0]]
    if search:
        steps.insert(0, ("search_grep", {"pattern": ROUTE, "literal": True}))
    response = dict(answer=json.dumps(dict(t.EXPECTED, timeout=1))) if wrong else dict(derive=True)
    row = await lab.ask(ch, label, steps, additional={len(steps) - 1: [t.READS[1]]},
                        question=question, **response, **opts)
    private(lab)
    check(grade(row["answer"], t.EXPECTED)["score"] == (2 if wrong else 3), "wrong fixed-action score")
    return row, lab.sample(row)


async def comparison(lab, ch, *, reverse=False):
    await publish(lab, ch)
    author = await origin(lab, ch)
    await edit(lab, ch, "save", LOOK)
    arms = {}
    for search in (not reverse, reverse):
        arm = "searched" if search else "read"
        row, data = await answer(lab, ch, arm, search=search)
        check(not signal(row).get("start_with") and "read_first" not in data["method_use"],
              "one task was sufficient to infer savings")
        await operator(lab, ch, [report(row, 0, "worked")], [True])
        arms[arm] = (row, data)
    first, second = arms["searched"][1], arms["read"][1]
    check(first["evidence"] == second["evidence"] and first["inputs"] == second["inputs"]
          and first["question"] == second["question"] and first["owner"] != second["owner"]
          and first["decisions"] == second["decisions"] + 1 and first["tools"] == second["tools"] + 1
          and first["batches"] == second["batches"] + 1, "unmatched controls")
    return author, arms


async def paired(binary, _, helper, root):
    lab = Cycle(binary, root, helper)
    later = []
    with t.session.transport(root, LIMITS) as ch:
        author, controls = await comparison(lab, ch)
        other = await lab.ask(ch, "other", [], question=PROMPT + " Different question.")
        check(not signal(other).get("start_with"), "advice transferred to a different question")
        for name in ("repeat-a", "repeat-b"):
            row, data = await answer(lab, ch, name, child=True)
            cue = signal(row)
            check(cue["start_with"] == "originals" and not cue.get("arguments")
                  and data["method_use"]["read_first"]["evidence"] == data["evidence"]
                  and pace(row)["choice"] == "answer_if_supported"
                  and pace(row)["reason"] == "same_question_fewer_calls" and row["child"] == 0
                  and "search_grep" not in p.names(lab.packets[1])
                  and cue["observations"]["unused"] == 1, "read-first decision missing or counted as disuse")
            later.append(data["decisions"])
            await operator(lab, ch, [report(row, 0, "worked")], [True])
        await back(lab, ch, author["task"])
        plain = await review(lab, ch, "value")
        totals = plain["value"]
        check(plain["review"] == "same_result_fewer_calls" and totals["both_worked"] == 1
              and totals["later_worked"] == 2 and totals["later_decisions_avoided"] == 2
              and totals["list_and_edit_calls_at_least"] == 2, "unearned management payback")
        adverse, data = await answer(lab, ch, "wrong", wrong=True)
        check(data["method_use"].get("read_first"), "missing observed shortcut")
        await operator(lab, ch, [report(adverse, 0, "needs_correction")], [True])
        checked, data = await answer(lab, ch, "recover", search=True)
        check(not signal(checked).get("start_with") and signal(checked)["check"] == LOOK
              and signal(checked)["reason"] == "corrected_without_search"
              and "read_first" not in data["method_use"] and any(t["traced"] for t in data["grounding"]["terms"]),
              "failed faster reply renewed the shortcut")
        await back(lab, ch, author["task"])
        item = await manage(lab, ch, "revise", condition="lane")
        check(item["review"] == "read_first_corrected" and item["value"]["later_corrected"] == 1
              and item["observations"]["corrected"] == 0, "incorrect blame for skipped check")
        final, sample = await answer(lab, ch, "after")
        check(signal(final)["when_quoted"] == "lane" and "read_first" not in sample["method_use"],
              "a fresh practice inherited prior credits")
    return dict(turns=len(lab.rows), initial_decisions={k: d["decisions"] for k, (_, d) in controls.items()},
                later_decisions=later, review=totals, later_error_stopped_preference=True,
                corrected_without_search=1, active_method_revised=True)


async def withdrawal(binary, _, helper, root):
    lab = Cycle(binary, root, helper)
    with t.session.transport(root, LIMITS) as ch:
        author, controls = await comparison(lab, ch, reverse=True)
        row, delivered = await answer(lab, ch, "fast")
        await operator(lab, ch, [report(row, 0, "worked")], [True])
        source = controls["searched"][0]
        await back(lab, ch, source["task"])
        await operator(lab, ch, [report(source, 1, "withdrawn")], [True])
        await lab.switch(ch)
        declined = await lab.ask(ch, "off", [], question=PROMPT)
        check(not signal(declined).get("start_with"), "withdrawal did not stop the preference")
        await back(lab, ch, source["task"])
        await operator(lab, ch, [report(source, 2, "worked")], [True])
        rebound, sample = await answer(lab, ch, "rebound")
        check(signal(rebound)["start_with"] == "originals"
              and sample["method_use"]["read_first"]["reports"] != delivered["method_use"]["read_first"]["reports"],
              "changed feedback has the same comparison identity")
        await back(lab, ch, author["task"])
        item = await review(lab, ch, "review")
        check(item["value"]["later_worked"] == 0 and item["value"]["later_unrated"] == 1,
              "new pair inherited stale success")
    return dict(turns=len(lab.rows), reversed=True, withdrawn=True, rebound_without_credit=True)


async def upgrade(binary, base, helper, root):
    lab = Cycle(base, root, helper)
    with t.session.transport(root, LIMITS) as ch:
        await publish(lab, ch)
        first = await origin(lab, ch)
        await edit(lab, ch, "old", LOOK)
        lab.binary = binary
        old = await review(lab, ch, "old-list")
        check(old["private_claim"] == claim(LOOK), "lost old unconditional practice")
        await manage(lab, ch, "new", condition="timeout")
        check(snapshot(lab, first)["method"]["stamp"]["edit"]["revision"] == 2, "missing revision")
        try:
            await t.session.inspect(base, lab.project, lab.profile, "--session=cycle", "--review", "--jsonl")
        except RuntimeError as err:
            check("when_quoted" in str(err), "old client failed for an unrelated reason")
        else:
            raise RuntimeError("older client silently dropped conditionality")
        await lab.switch(ch)
        data = await direct(lab, ch, "again", question=PROMPT)
        check(signal(data)["when_quoted"] == "timeout", "condition did not survive reopen")
    return dict(turns=len(lab.rows), old_method_preserved=True, older_reader_refused=True)


async def main(args):
    args.output.mkdir(parents=True)
    tests = [decline, scoped, paired, withdrawal, upgrade]
    cases = {test.__name__: await test(args.binary, args.base, args.helper,
                                       args.output / test.__name__) for test in tests}
    traces = [json.loads(f.read_bytes()) for f in args.output.rglob("trace.json")]
    receipts = [json.loads(f.read_bytes()) for f in args.output.rglob("wire.json")]
    count = sum(r["parent"] + r["child"] for r in traces)
    check(len(traces) == sum(v["turns"] for v in cases.values()) and len(receipts) == len(cases)
          and count == sum(len(r["attempts"]) for r in receipts)
          and all(r["relay_closed"] and not r["active_calls"] and not r["budget_unknown"] and not r["rejections"]
                  and not r["input_tokens_reserved"] and not r["output_tokens_reserved"]
                  and all(a["upstream_status_code"] == 200 and a["usage"] for a in r["attempts"])
                  for r in receipts), "unsettled local decisions")
    write_json(args.output / "CONTROL.json", dict(
        binary=digest(args.binary), helper=digest(args.helper), base=digest(args.base),
        cases=cases, turns=len(traces), requests=count,
        simulated_decisions=True, provider_forwards=0,
    ))
    print("Verified", len(traces), "native turns and", count, "local requests")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("binary", "helper", "base", "output"):
        parser.add_argument("--" + name, type=Path, required=True)
    asyncio.run(main(parser.parse_args()))
