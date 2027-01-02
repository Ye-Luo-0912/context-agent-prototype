"""Local trials with isolated edit costs and separately observed answers.

The HTTP responder chooses each action. A fresh native process uses the
shared checkpoint for every turn. No provider, bill or automatic grading
of learning proposals is involved.
"""
import argparse
import asyncio
import json
from pathlib import Path

import method_initiative_loopback as m
import method_scope_loopback as s
import named_source_trial_loopback as n
import route_trial_loopback as route
from continuation_behavior_trial import check, digest, write_json
from method_scope_loopback import Cycle, LIMITS, LIST, back, snapshot, t

DRAFT = "I recorded the requested local change. marker-2781"
SEPARATE = "I reviewed the results separately."


class Lab(Cycle):
    def __init__(self, binary, root, helper, enabled=True):
        super().__init__(binary, root, helper, s.seed)
        self.enabled = enabled

    async def run(self, name, steps, **options):
        options.setdefault("learning_review", self.enabled)
        return await super().run(name, steps, **options)


def cost(row):
    return dict(decisions=row["parent"], tools=len(row["tools"]), reviews=row["reviews"],
                bytes=sum(item["bytes"] for item in row["surface"]))


async def edit(lab, ch, label, action=None, *, paired=False, reject=False,
               stale=None, drift=False, mode="adaptive", intervening=False):
    other = lab.project / t.PATHS[2]
    intact = other.read_bytes()

    def choose(cards):
        listing, item, token = route.option(cards)
        if paired and not reject:
            check(item.get("reply_with") == action, "draft absent from displayed row")
        args = dict(op="manage_learning", action=action, candidate=stale or token)
        if paired:
            args["reply"] = DRAFT
        if drift:
            other.write_bytes(intact + b"\nfrom harbor.policy import BreakwaterCost\n")
        return listing["tool"], args

    def answer():
        if drift:
            check(not t.note_output(lab.root / label)[-1]["ok"], "changed file ignored")
            other.write_bytes(intact)
        return SEPARATE

    actions = [LIST, choose] if action else [LIST]
    if intervening:
        actions.insert(0, t.READS[0])
    try:
        row = await lab.ask(ch, label, actions, question=n.question(label),
                            effort_guidance=mode, answer=answer)
    finally:
        if drift and other.read_bytes() != intact:
            other.write_bytes(intact)
    listing, item, token = route.option(row["surface"][1 + int(intervening)]["cards"])
    check(len(t.session.encode(listing)) <= 3072 and not row["approvals"]
          and not row["child"] and not row["writes"], "unsafe management turn")
    history = list(t.events(lab.root / label))
    events = [v["type"] for v in history]
    changed = action is not None and not reject
    check(events.count("guide_learning_changed") == int(changed)
          and "task_completed" not in events, "wrong change or closure")
    check(row["answer"] == (DRAFT if changed and paired else SEPARATE),
          "unexpected reply after " + label)
    if changed:
        start = events.index("guide_learning_changed")
        checkpoint = events.index("checkpoint_durable", start)
        done = events.index("tool_finished", start)
        saved = json.loads(history[done]["output"]["model_content"])
        check(start < checkpoint < done < events.index("assistant_message")
              and saved["checkpoint_sequence"] == history[checkpoint]["sequence"]
              and saved["action"] == action and not saved["notes_changed"]
              and not saved["publication_changed"] and DRAFT not in json.dumps(saved),
              "missing durable receipt before answer")
        check(row["parent"] == (2 if paired else 3), "unexpected isolated edit cost")
    if not lab.enabled:
        check("decision_balance" not in item and "reply_with" not in item, "optional field leaked")
    return item, token, cost(row)


async def run_trial(binary, helper, root, *, enabled=True, paired=True, named=True):
    lab = Lab(binary, root, helper, enabled)
    with t.session.transport(root, LIMITS) as ch:
        if named:
            src = await n.start(lab, ch)
        else:
            await s.publish(lab, ch)
            src = await m.read(lab, ch, "source", apart=True)
        action = n.TEST if named else m.BATCH
        initial, _, propose = await edit(lab, ch, "propose", action, paired=paired)
        original = snapshot(lab, src)
        check("decision_balance" not in initial and DRAFT not in json.dumps(original),
              "earlier receipt or private text in evidence")
        uses = []
        for label in ("one", "two", "three", "repeat"):
            await lab.switch(ch)
            retry = label == "repeat"
            row = (await n.inspect(lab, ch, label, search=retry) if named
                   else await m.read(lab, ch, label, apart=retry))
            check(route.trial(row)["state"] == ("proposed" if not uses else
                  "observed" if len(uses) == 1 else "supported"), "changed independence")
            check("decision_balance" not in json.dumps(lab.packets) and
                  DRAFT not in json.dumps(lab.packets), "private accounting escaped")
            uses.append(cost(row))
        await back(lab, ch, src["task"])
        view, _, withdrawal = await edit(lab, ch, "stop", route.RETRACT, paired=paired)
        after, _, readback = await edit(lab, ch, "readback")
        check(view["state"] == "counterexample" and "current" not in after
              and n.TEST not in after["actions"] and m.BATCH not in after["actions"],
              "withdrawn trial returned")
        if enabled:
            opening = lab.rows["stop"]["surface"][0]["cards"]["project_memory_lead"]["review_route"]
            check(opening["read_trial"] == "counterexample"
                  and opening["decisions_saved_after_edits"] == 3 - propose["decisions"],
                  "opening did not reflect the counterexample and actual proposal cost")
            active = view["decision_balance"]
            retired = after["decision_balance"]
            check(active["withdrawn"] is False and active["comparable"] == 4
                  and active["saved"] == 3 and active["extra"] == 0
                  and active["proposal_decisions"] == propose["decisions"]
                  and active["saved_after_edits"] == 3 - propose["decisions"], "wrong comparison")
            check(retired["withdrawn"] and retired["withdrawal_decisions"] == withdrawal["decisions"]
                  and retired["management_tools"] == 4
                  and retired["saved_after_edits"] == 3 - propose["decisions"] - withdrawal["decisions"],
                  "wrong withdrawal charge")
        return m.measured(lab, ch, source=cost(src), proposal=propose, uses=uses,
                          stop=withdrawal, inspection=readback, active=view.get("decision_balance"),
                          retired=after.get("decision_balance"))


async def main(args):
    cases = [
        ("paired", args.binary, {}),
        ("separate", args.binary, dict(paired=False)),
        ("previous", args.base, dict(enabled=False, paired=False)),
        ("off", args.binary, dict(enabled=False, paired=False)),
        ("batch", args.binary, dict(named=False)),
    ]
    results = {}
    for label, binary, options in reversed(cases) if args.reverse else cases:
        trial = await run_trial(binary, args.helper, args.output / label, **options)
        results[label] = trial
        print(label, trial["turns"], trial["requests"], trial["bytes"], flush=True)
    check(results["off"] == results["previous"], "default comparison changed")
    check(results["paired"]["requests"] == results["separate"]["requests"] - 2
          and results["paired"]["bytes"] < results["separate"]["bytes"], "no reduction")
    total = {k: sum(v[k] for v in results.values())
             for k in ("turns", "requests", "children", "tools", "reviews", "bytes")}
    write_json(args.output / "EDITS.json", dict(binary=digest(args.binary), base=digest(args.base),
               helper=digest(args.helper), scripted=True, reverse=args.reverse, cases=results, **total))
    print("Learning edits", total)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    for key in ("binary", "base", "helper", "output"):
        parser.add_argument("--" + key, type=Path, required=True)
    parser.add_argument("--reverse", action="store_true")
    asyncio.run(main(parser.parse_args()))
