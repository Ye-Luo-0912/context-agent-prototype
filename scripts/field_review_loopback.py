"""Compare independent answers using visible, cited sources and the existing review only."""

import argparse
import asyncio
import json
from pathlib import Path

from continuation_behavior_trial import check, digest, write_json
from decision_paths_loopback import d, independent, j, p, t
from independent_comparison_loopback import PRIOR, assert_blind, proposed, report, retained

ASK = "Check the lane, alert and timeout values of the live event policy. Identify any missing source."
SENTINEL = "not-a-grounded-claim"
NAMES = ("research_differences", "research_reconsider")


def inspect(req):
    msgs = {m["name"]: m for m in req["messages"] if m.get("name")}
    result = {}
    for name in NAMES:
        if name not in msgs:
            continue
        msg = msgs[name]
        check(msg["role"] == "user" and len(msg["content"].encode()) <= 896, "wrong role or size")
        check("research_check" in msgs and "research_read" not in p.names(req), "parent needs quotes")
        check((name == NAMES[0]) == ("research_comparison" in msgs), "call comparison lost or repeated")
        data = result[name] = json.loads(msg["content"])
        targets = json.loads(msgs["research_check"]["content"])["targets"]
        relevant = set()
        for row in data["disagreements"]:
            for n in row[-1]:
                target = targets[n - 1]
                check(target[3:5] == ["read", True] and target[5], "unbound comparison")
                relevant.add(n)
        if optional := data.get("if_needed"):
            check(optional["tool"] in p.names(req)
                  and optional["read"] == [d.RANGES[i - 1] for i in sorted(relevant)], "wrong reread")
    return result


async def exercise(binary, root):
    cases, blind = {}, []

    async def run(key, *, prior=PRIOR, value="cobalt", refs=(1, 2), wrong=False, omit=False,
                  draft=None, gap=False, recheck=False, duplicate=False, expect=None, status=None,
                  extra=None, restore=False):
        lab = j.Lab(binary, root / key)
        problem = report(wrong=wrong, missing=omit)
        problem["answers"] = dict(alert=[value, refs], timeout=[47, [1]], lane=["quartz", [1]],
                                  extraneous=[SENTINEL, [1]], **(extra or {}))
        raw = json.dumps(problem)
        if duplicate:
            raw = raw.replace('"answers":', '"answers": {}, "answers":', 1)
        primary = independent() if prior is None else independent(
            parent_answer=prior if isinstance(prior, str) else proposed(prior)
        )
        primary[1]["question"] = ASK
        actions = [primary]
        added = {1: d.STEPS[1:]} if not gap else {}
        if gap:
            def fill(notes):
                item = notes["evidence_pace"]
                check(item["uncovered_targets"] == [d.RANGES[1]], "failed to isolate gap")
                return item["tool"], d.RANGES[1]
            actions.append(fill)
        if recheck:
            def check_one(notes):
                opt = notes[NAMES[0]]["if_needed"]
                return opt["tool"], opt["read"][-1]
            actions.append(check_one)
        answers = []

        def answer():
            text = proposed(draft) if draft is not None and not answers else p.verified_excerpt_answer(lab)
            answers.append(json.loads(text))
            return text

        with t.session.transport(lab.root, dict(t.session.LIMITS, max_requests=20)) as ch:
            common = dict(child=True, session_name="independent", channel=ch)
            row = await lab.run("case", actions, child_reads=d.STEPS[:1], additional=added, child_reply=raw,
                                question=t.FOLLOW + " OPERATOR_ONLY", answer=answer, **common)
            assert_blind(lab.packets)
            pair = [q for q in lab.packets if "research_read" in p.names(q)]
            if not gap:
                if not blind:
                    blind.extend(pair)
                check(blind == pair, "parent prediction or choice influenced child packets")
            check(all(SENTINEL not in json.dumps(q) for q in lab.packets), "unmatched value escaped")
            checks = [inspect(q) for q in lab.packets]
            diff, review = [[r[name] for r in checks if name in r] for name in NAMES]
            check(row["reviews"] == 1 and row["child"] == 2 and row["parent"] == len(actions) + 2,
                  "extra decision or review")
            check(len(diff) == int(expect is not None) and len(review) == int(status is not None),
                  "unexpected comparison or review: " + key)
            if diff:
                check(diff[0]["disagreements"] == [["alert", *expect, list(refs)]]
                      and diff[0]["uncompared"] == 0 and diff[0]["equal"] == 2,
                      "wrong fields or targets")
            if review:
                check(review[0]["disagreements"] == [["alert", status, list(refs)]], "draft wrongly classified")
            check(json.loads(row["answer"]) == t.EXPECTED and not row["writes"] and not row["approvals"],
                  "model interpretation became authority")
            cases[key] = dict(parent=row["parent"], child=row["child"], reviews=row["reviews"],
                              direct_reads=len(row["direct_reads"]), request_bytes=row["request_bytes"],
                              draft=answers[0], from_lines=answers[-1], difference=bool(diff), choice=status,
                              comparison_bytes=sum(len(m["content"].encode()) for q in lab.packets
                                                   for m in q["messages"] if m.get("name") in NAMES))
            if restore:
                retained(lab.root, row["task"])
                again = await lab.run("restore", [], owner=row["task"], answer=answer, **common)
                check(not any(inspect(q) for q in lab.packets) and not lab.messages("research_comparison")
                      and not again["child"] and again["child_meter"] == [None]
                      and json.loads(again["answer"]) == t.EXPECTED, "reused a comparison or child charge")
                cases[key]["restored_without_replay"] = True

    differs = ["quartz", "cobalt"]
    await run("correct", expect=differs, status="matches_child", restore=True)
    await run("contrary", prior=t.EXPECTED, value="quartz", wrong=True,
              expect=["cobalt", "quartz"], status="kept_parent")
    await run("undecided", draft=dict(t.EXPECTED, alert=None), expect=differs, status="not_comparable")
    await run("third", draft=dict(t.EXPECTED, alert="amber"), expect=differs, status="other_value")
    await run("typed", value=True, expect=["quartz", True], status="other_value", refs=(2,))
    await run("recheck", expect=differs, recheck=True)
    await run("blind", prior=None)
    await run("equal", prior=t.EXPECTED)
    await run("prose", prior="a tentative interpretation")
    await run("no-citation", omit=True)
    await run("unread", gap=True)
    await run("bad-index", refs=(0,))
    await run("repeat-index", refs=(1, 1))
    await run("duplicate-key", duplicate=True)
    await run("too-many", extra={str(i): [i, [2]] for i in range(5)})
    await run("duplicate-parent", prior='{"alert":"quartz","alert":"cobalt"}')
    return cases


async def main(args):
    args.output.mkdir(parents=True)
    rows = await exercise(args.binary, args.output)
    write_json(args.output / "CONTROL.json", dict(sha256=digest(args.binary), cases=rows))
    print("Verified", len(rows))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", required=True, type=Path)
    parser.add_argument("--output", required=True, type=Path)
    asyncio.run(main(parser.parse_args()))
