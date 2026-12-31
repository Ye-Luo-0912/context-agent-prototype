"""Native checkpoint pressure and model-initiated batch trials against local scripted HTTP.

Read only the final original file messages for the fixture answer. All operator
reports, including withdrawals, go through a separately restored idle process.
"""
import argparse
import asyncio
import json
from pathlib import Path

import effort_loopback as effort
import method_lifecycle_loopback as life
import method_scope_loopback as source
import route_trial_loopback as route
from continuation_behavior_trial import check, digest, write_json
from decision_adoption_trial import grade
from guide_result_loopback import VERIFY, query
from method_scope_loopback import (
    Cycle, LIMITS, LIST, back, from_originals, isolated, operator, prompt, snapshot, t,
)
from route_capacity_loopback import active_rows

BATCH = "test_batch_related"
SKIP = "skip_batch"
SEED = prompt("Show the original setting and any assignment exception.")


def measured(lab, ch, **facts):
    return life.measured(lab, ch, tools=sum(len(row["tools"]) for row in lab.rows.values()),
                         reviews=sum(row["reviews"] for row in lab.rows.values()), **facts)


async def read(lab, ch, label, *, apart=False, wrong=False, question=None, mode="adaptive"):
    row = await lab.ask(ch, label, t.READS[:2] if apart else t.READS[:1],
                        additional={} if apart else {0: [t.READS[1]]},
                        question=question or prompt("Resolve the exception on " + label + "."),
                        effort_guidance=mode, answer=lambda: from_originals(lab, wrong=wrong))
    check(grade(row["answer"], source.EXPECTED)["score"] == 3 - int(wrong)
          and not row["writes"] and not row["approvals"] and not row["child"], "wrong fixture or effects")
    return row


async def capacity(binary, helper, root, *, legacy=False):
    lab = Cycle(binary, root, helper, source.seed)
    with t.session.transport(root, LIMITS) as ch:
        author = await effort.setup(lab, ch)
        original = snapshot(lab, author)
        await life.manage(lab, ch, "park", life.SHELF)
        kept = 0
        for i in range(8):
            row = await read(lab, ch, f"later-{i}", wrong=True)
            stored = any(r["turn"] == row["turn"] for r in active_rows(lab))
            check(stored == (not legacy or i < 7), "unexpected slot loss")
            if stored:
                await life.rate(lab, ch, row, "needs_correction")
                kept += 1
        view, = await operator(lab, ch, [query(author)], [True])
        replies = view["replies"]
        spare = [v["turn_id"] for v in replies if v.get("in_method_reserve")]
        check(len(replies) == kept + 1 and spare == ([] if legacy else [author["turn"]])
              and all(v["result"] == "needs_correction" for v in replies), "lost operator veto")
        menu = (await life.manage(lab, ch, "review"))["row"]
        check(menu["private_claim"] == original["method"]["claim"], "lost original method")
        if not legacy:
            check(menu["in_method_reserve"] and menu["recheck_blocked"] == "active_history_full"
                  and life.RESTORE not in menu, "promised an impossible restore")
            before = active_rows(lab)
            await life.manage(lab, ch, "blocked", life.RESTORE, accepted=False)
            check(active_rows(lab) == before, "unoffered restore evicted a report")
            await life.manage(lab, ch, "retire", source.RETIRE)
            check("method" not in snapshot(lab, author) and len(active_rows(lab)) == 9,
                  "retirement dropped counterevidence")
            v = await life.rate(lab, ch, author, "withdrawn", revision=1)
            check(v.get("in_method_reserve") and len(active_rows(lab)) == 9, "withdrawal failed after retirement")
        return measured(lab, ch, original=1, later_kept=kept, protected=len(replies), reserve=len(spare))


async def decision(lab, ch, label, action=None, *, enabled=True, accept=True, drift=False, stale=None):
    observed = {}
    path = lab.project / t.PATHS[0]
    saved = path.read_bytes()

    def choose(cards):
        listing, item, token = route.option(cards)
        check(action in item["actions"], "not offered")
        if drift:
            path.write_bytes(saved + b"# different policy\n")
        return listing["tool"], dict(op="manage_learning", candidate=stale or token, action=action)

    def finish():
        if drift:
            check(not t.note_output(lab.root / label)[-1]["ok"], "accepted changed inputs")
            path.write_bytes(saved)
        return "Reviewed the investigation."

    try:
        row = await lab.ask(ch, label, [LIST, choose] if action else [LIST],
                            question=prompt("Review the earlier navigation choice at " + label + "."),
                            effort_guidance="adaptive" if enabled else None,
                            answer=finish)
    finally:
        if drift and path.read_bytes() != saved:
            path.write_bytes(saved)
    listing, item, token = route.option(row["surface"][1]["cards"])
    check(len(t.session.encode(listing)) <= 3072 and not row["approvals"] and not row["writes"], "bad listing")
    for i, packet in enumerate(lab.packets):
        for op in [BATCH, SKIP]:
            check((op in route.actions(packet)) == (i == 1 and op in item["actions"]), "stale batch schema")
    events = list(t.events(lab.root / label))
    edits = [e for e in events if e["type"] == "guide_learning_changed"]
    check(len(edits) == int(bool(action) and accept), "wrong edit count")
    if action:
        result = t.note_output(lab.root / label)[-1]
        check(result["ok"] == accept, "admission mismatch")
        if accept:
            data = json.loads(result["model_content"])
            check(data["action"] == action == edits[0]["action"]
                  and data["trial"]["prediction_only"] == (action != SKIP)
                  and bool(data["trial"].get("skipped")) == (action == SKIP)
                  and data["trial"]["withdrawn"] == (action == route.RETRACT)
                  and not data["publication_changed"] and not data["notes_changed"]
                  and data["persistence"] == "checkpoint"
                  and any(e["type"] == "checkpoint_durable" and e["sequence"] == data["checkpoint_sequence"]
                          for e in events), "bad receipt or publication")
    observed.update(option=item, token=token, prompt=route.p.lead(row).get("review_route"))
    return observed


async def start(lab, ch, *, legacy=False, mode="adaptive"):
    await source.publish(lab, ch)
    row = await read(lab, ch, "source", question=SEED, apart=True, mode=mode)
    sample = lab.sample(row)
    check(sample["batches"] == sample["tools"] == 2 and not sample["grounding"]["together"]
          and ("split" in sample["grounding"]) == (not legacy and bool(mode))
          and not any(k in sample for k in ["feedback", "strategy", "check", "proposal"]), "bad starting facts")
    return row


async def learn(binary, helper, root):
    lab = Cycle(binary, root, helper, source.seed)
    with t.session.transport(root, LIMITS) as ch:
        src = await start(lab, ch)
        costs = [effort.receipt(lab, ch, "source")]
        offered = await decision(lab, ch, "propose", BATCH)
        check(offered["prompt"] and offered["option"]["baseline"]["whole_files_read_apart"] == 2
              and "hypothesis" in offered["option"], "could not discover the hypothesis")
        anchor = snapshot(lab, src)
        stamped = anchor["proposal"]["edit"]
        check(stamped["basis_turn"] == src["turn"] and stamped["revision"] == 1, "unbound prediction")
        observed = []
        for label, state in [("first", "proposed"), ("second", "observed"), ("split-again", "supported"),
                             ("stopped", "counterexample")]:
            await lab.switch(ch)
            row = await read(lab, ch, label, apart=label == "split-again")
            costs.append(effort.receipt(lab, ch, label))
            isolated(lab, (stamped["id"], anchor["grounding"]["split"]["profile"], SEED))
            cue = route.trial(row)
            sample = lab.sample(row)
            checking = state != "counterexample"
            check(cue["state"] == state and cue["cost_only"] and cue["on"] == "batch_related"
                  and (cue.get("one_read_batch") == 2) == checking
                  and sample.get("trials", []) == ([stamped["id"]] if checking else [])
                  and "feedback" not in sample and sample["evidence"] == anchor["evidence"], "false credit")
            observed.append([state, cue["observations"]["saved"], cue["observations"]["no_gain"],
                             sample["batches"], sample["decisions"]])
        check(observed[-1][1:3] == [2, 1], "no benefit or counterexample missing")
        await back(lab, ch, src["task"])
        inactive = await decision(lab, ch, "quiet-off", enabled=False)
        check(not inactive["prompt"] and route.RETRACT in inactive["option"]["actions"],
              "disabled profile prompted or lost the owner's withdrawal")
        final = await decision(lab, ch, "withdraw", route.RETRACT)
        check(final["option"]["state"] == "counterexample" and final["prompt"], "owner missed new evidence")
        accounting = final["option"]["batch_effort"]
        check(accounting == dict(comparable_attempts=3, fewer_decisions=2, extra_decisions=0,
                                 excluded_attempts=0, proposal_tool_calls_at_least=2),
              "batch claims omitted proposal work or counted incompatible replies")
        check("proposal" not in snapshot(lab, src), "not withdrawn")
        follow = await decision(lab, ch, "after")
        check(not follow["prompt"] and BATCH not in follow["option"]["actions"], "prompt restarted")
        await lab.switch(ch)
        clear = await read(lab, ch, "clear")
        check(not route.trial(clear), "withdrawal left advice")
        return measured(lab, ch, observations=observed, reads=costs, accounting=accounting, withdrawn=True, graded_fields=3)


async def boundaries(binary, helper, root):
    lab = Cycle(binary, root, helper, source.seed)
    with t.session.transport(root, LIMITS) as ch:
        src = await start(lab, ch)
        old = snapshot(lab, src)
        first = await decision(lab, ch, "available")
        disabled = await decision(lab, ch, "off", enabled=False)
        check(not disabled["prompt"] and BATCH not in disabled["option"]["actions"], "unrequested trial")
        await decision(lab, ch, "stale", BATCH, accept=False, stale=first["token"])
        await decision(lab, ch, "drift", BATCH, accept=False, drift=True)
        check(snapshot(lab, src) == old, "rejected mutation changed basis")
        await decision(lab, ch, "decline", SKIP)
        declined = await decision(lab, ch, "quiet")
        check(not declined["prompt"] and BATCH not in declined["option"]["actions"]
              and route.DIRECT in declined["option"]["actions"], "dismissal escaped its scope")
        now = snapshot(lab, src)
        check("dismissed" in now["grounding"]["split"] and "proposal" not in now and "feedback" not in now,
              "skip installed a trial or grade")
        await lab.switch(ch)
        probe = await read(lab, ch, "unaffected")
        check(not route.trial(probe), "declined trial reached a reader")
        return measured(lab, ch, stale_rejected=True, source_rechecked=True, skip_persisted=True)


async def scope(binary, helper, root):
    lab = Cycle(binary, root, helper, source.seed)
    with t.session.transport(root, LIMITS) as ch:
        src = await start(lab, ch)
        await decision(lab, ch, "offer", BATCH)
        owner = await read(lab, ch, "same-owner")
        check(not route.trial(owner), "author tested own measurement")
        for label, args in [
            ("same-question", dict(question=SEED)),
            ("other-fields", dict(question=prompt("Look at the package.", ("base", "total")))),
            ("disabled", dict(mode=None)),
        ]:
            await lab.switch(ch)
            row = await read(lab, ch, label, **args)
            check(not route.trial(row) and "trials" not in lab.sample(row), "cross-scope credit")
        await lab.switch(ch)
        actual = await read(lab, ch, "reader", wrong=True)
        check(route.trial(actual)["state"] == "proposed", "outside case changed trial")
        await life.rate(lab, ch, actual, "needs_correction")
        await back(lab, ch, src["task"])
        contrary = await decision(lab, ch, "investigate")
        check(contrary["option"]["state"] == "counterexample"
              and contrary["option"]["observations"]["corrected"] == 1, "ignored external correction")
        await life.rate(lab, ch, actual, "withdrawn", revision=1)
        revision = await decision(lab, ch, "retract", route.RETRACT)
        check(revision["option"]["observations"]["corrected"] == 0, "stale correction")
        return measured(lab, ch, rejected_scopes=4, correction_reversible=True)


async def reopened(binary, helper, root):
    lab = Cycle(binary, root, helper, source.seed)
    with t.session.transport(root, LIMITS) as ch:
        src = await start(lab, ch)
        await decision(lab, ch, "propose", BATCH)
        await lab.switch(ch)
        row = await lab.ask(ch, "reopened", [t.READS[0], t.READS[1]], additional={0: [t.READS[1]]},
                            question=prompt("Compare the prices in both conditions."), effort_guidance="adaptive",
                            answer=lambda: from_originals(lab))
        sample = snapshot(lab, row)
        check(row["tools"] == [["fs.read", True]] * 3 and sample["batches"] == 2
              and "grounding" not in sample and sample["evidence"] == snapshot(lab, src)["evidence"]
              and grade(row["answer"], source.EXPECTED)["score"] == 3, "wrong reopened specimen")
        await back(lab, ch, src["task"])
        review = (await decision(lab, ch, "withdraw", route.RETRACT))["option"]
        stats = review["observations"]
        check(review["state"] == "counterexample" and stats["no_gain"] == 1
              and stats["saved"] == stats["other_pages"] == stats["corrected"] == 0,
              "an identical re-read escaped the comparison")
        return measured(lab, ch, repeated_reads=1, graded_fields=3, same_pages=True, no_gain=1)


async def failed_check(binary, helper, root):
    def seed(project):
        source.seed(project)
        body = ("import unittest\nfrom harbor.policy import BreakwaterCost\n"
                "class Current(unittest.TestCase):\n"
                "    def test_price(self):\n"
                "        self.assertEqual(BreakwaterCost.price, 11)\n")
        (project / "test_current.py").write_bytes(body.encode())

    lab = Cycle(binary, root, helper, seed)
    with t.session.transport(root, LIMITS) as ch:
        src = await start(lab, ch)
        await decision(lab, ch, "propose", BATCH)
        await lab.switch(ch)
        row = await lab.ask(ch, "verify", [t.READS[0], VERIFY], additional={0: [t.READS[1]]},
                            question=prompt("Check the registered python.unittest suite on these sources."),
                            effort_guidance="adaptive", registered_unit_check=True, answer="The price check failed.")
        check(row["approvals"] == [["verify.run", True]] and row["tools"][-1] == ["verify.run", False],
              "verification was not separately approved")
        event, = [v for v in t.events(root / "verify") if v["type"] == "tool_finished"
                  and v["output"]["tool_name"] == "verify.run"]
        counts = event["output"]["metadata"]["runner_evidence"]["reported_counts"]
        code = event["facts"]["facts"]["process_outcome"]["exit_code"]
        proof = lab.sample(row)
        check(code == counts["executed"] == 1 and not proof["check"]["passed"] and "feedback" not in proof
              and route.trial(row).get("one_read_batch") == 2, "expected a real, ungraded check failure")
        await lab.switch(ch)
        suspended = await read(lab, ch, "new-question")
        cue = route.trial(suspended)
        check(cue["state"] == "counterexample" and cue["observations"]["check_failed"] == 1
              and "try" not in cue and "trials" not in lab.sample(suspended), "failure still encouraged batching")
        await back(lab, ch, src["task"])
        result = await decision(lab, ch, "close", route.RETRACT)
        facts = result["option"]["observations"]
        check(result["option"]["batch_effort"]["excluded_attempts"] == 1, "priced check as ordinary work")
        check(facts["check_failed"] == 1 and facts["saved"] == facts["corrected"] == 0, "invented a grade")
        return measured(lab, ch, executed=1, exit=code, operator_reports=0, suspended=True)


async def compatibility(binary, helper, root, base):
    lab = Cycle(base, root, helper, source.seed)
    with t.session.transport(root, LIMITS) as ch:
        src = await start(lab, ch, legacy=True)
        old = snapshot(lab, src)
        before = await decision(lab, ch, "old")
        lab.binary = binary
        now = await decision(lab, ch, "new")
        check(before["option"] == now["option"] and BATCH not in now["option"]["actions"]
              and not before["prompt"] and not now["prompt"] and snapshot(lab, src) == old, "backfilled history")
        return measured(lab, ch, no_inference=True)


async def main(args):
    tests = [("previous", capacity, args.base), ("reserve", capacity, args.binary), ("initiative", learn, args.binary),
             ("admission", boundaries, args.binary), ("coverage", scope, args.binary),
             ("repeated", reopened, args.binary), ("process", failed_check, args.binary),
             ("restore", compatibility, args.binary)]
    runs = {}
    for label, test, binary in reversed(tests) if args.reverse else tests:
        kwargs = {"legacy": True} if label == "previous" else {"base": args.base} if label == "restore" else {}
        runs[label] = await test(binary, args.helper, args.output / label, **kwargs)
        print(label, runs[label], flush=True)
    totals = {k: sum(x[k] for x in runs.values()) for k in ("turns", "requests", "children", "bytes", "tools", "reviews")}
    write_json(args.output / "INITIATIVE.json", dict(binary=digest(args.binary), base=digest(args.base),
               helper=digest(args.helper), scripted=True, reverse=args.reverse, cases=runs, **totals))
    print("Memory initiative", totals)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    for key in ("binary", "base", "helper", "output"):
        parser.add_argument("--" + key, type=Path, required=True)
    parser.add_argument("--reverse", action="store_true")
    asyncio.run(main(parser.parse_args()))
