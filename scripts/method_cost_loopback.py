"""Cost of retaining and evaluating an optional search on one fixed question.

A local study with native session restores and independent action counters.
No external provider. Every reported answer is computed from the actual pages.
"""

import argparse
import asyncio
import json
from pathlib import Path

from continuation_behavior_trial import check, digest, write_json
from method_value_loopback import (Cycle, LIMITS, LOOK, PROMPT, answer, back, edit, operator,
                                   origin, publish, report, review, t)


REPEATS = 8
ARMS = ["report", "fixed", "adapt"]


def cost(rows):
    return dict(requests=sum(v["requests"] for v in rows), bytes=sum(sum(v["wire_bytes"]) for v in rows),
                tools=sum(v["tools"] for v in rows))


async def cohort(binary, helper, folder, arm):
    lab = Cycle(binary, folder, helper)
    record = []
    with t.session.transport(folder, LIMITS) as ch:
        def count(label, row):
            packets = [v["bytes"] for v in row["surface"]]
            check(row["child"] == 0 and len(packets) == row["parent"] and row["delivered"],
                  "unmatched local request or delegation")
            record.append(dict(label=label, requests=len(packets), wire_bytes=packets, tools=len(row["tools"])))

        await publish(lab, ch)
        count("publish", lab.rows["publish"])
        source = await origin(lab, ch)
        count("prior", source)
        if arm != "report":
            await edit(lab, ch, "method", LOOK)
            count("method", lab.rows["method"])
        evidence = set()
        for search in (True, False):
            label = "with-search" if search else "without-search"
            row, sample = await answer(lab, ch, label, search=search)
            evidence.add((sample["inputs"], sample["evidence"], sample["question"]))
            count(label, row)
            # Only the middle control lacks a second independent report.
            if search or arm != "fixed":
                await operator(lab, ch, [report(row, 0, "worked")], [True])
        for n in range(REPEATS):
            label = f"repeat-{n}"
            # Fixed policy for this experiment. Follow the search if it is
            # offered first, otherwise take the known complete direct reads.
            def first(notes):
                method = notes.get("working_method") or {}
                prefer = method.get("start_with")
                check((prefer == "originals") == (arm == "adapt")
                      and (method.get("check") == LOOK) == (arm != "report"), "incorrect current offer")
                if method.get("arguments"):
                    return method["tool"], method["arguments"]
                return t.READS[0]

            await lab.switch(ch)
            extra = arm == "fixed"
            steps = [first, t.READS[0]] if extra else [first]
            row = await lab.ask(ch, label, steps, additional={int(extra): [t.READS[1]]},
                                derive=True, question=PROMPT)
            sample = lab.sample(row)
            evidence.add((sample["inputs"], sample["evidence"], sample["question"]))
            count(label, row)
            check(json.loads(row["answer"]) == t.EXPECTED and sample["grounding"]["together"]
                  and sample["searches"] == int(extra) and not row["approvals"], "unequal evidence or score")
            await operator(lab, ch, [report(row, 0, "worked")], [True])
        if arm != "report":
            await back(lab, ch, source["task"])
            listing = await review(lab, ch, "value")
            count("review", lab.rows["value"])
            if arm == "adapt":
                check(listing["value"]["later_worked"] == REPEATS
                      and listing["value"]["later_decisions_avoided"] == REPEATS, "incorrect value receipt")
        check(len(evidence) == 1, "scope shifted")
    wire = json.loads((folder / "wire.json").read_bytes())
    check(wire["relay_closed"] and not wire["active_calls"] and not wire["budget_unknown"]
          and not wire["rejections"] and all(a["usage"] and a["upstream_status_code"] == 200 for a in wire["attempts"])
          and [a["wire_prefix"]["wire_bytes"] for a in wire["attempts"]]
          == [n for row in record for n in row["wire_bytes"]], "invalid relay ledger")
    edits = [r for r in record if r["label"] in ("method", "review")]
    repeats = [r for r in record if r["label"].startswith("repeat-")]
    return dict(arm=arm, evidence=list(evidence.pop()), turns=len(record), total=cost(record),
                management=cost(edits), repeat=cost(repeats), records=record)


async def main(args):
    args.output.mkdir(parents=True)
    results = {}
    for name in reversed(ARMS) if args.reverse else ARMS:
        results[name] = await cohort(args.binary, args.helper, args.output / name, name)
    report_only, fixed, adapted = [results[k] for k in ARMS]
    check(report_only["evidence"] == fixed["evidence"] == adapted["evidence"], "unmatched tasks")

    def cumulative(arm):
        rows = [r for r in arm["records"] if r["label"].startswith("repeat-")]
        return [cost(rows[:i+1]) for i in range(len(rows))]

    savings, breakeven = {}, {}
    for key in ("requests", "bytes", "tools"):
        savings[key] = [x[key] - y[key] for x, y in zip(cumulative(fixed), cumulative(adapted), strict=True)]
        breakeven[key] = next((i + 1 for i, v in enumerate(savings[key]) if v >= adapted["management"][key]), None)
    check(savings["requests"][-1] == REPEATS and adapted["total"]["bytes"] > report_only["total"]["bytes"],
          "no savings or missing cheaper control")
    result = dict(binary=digest(args.binary), helper=digest(args.helper), model_actions="scripted", forwards=0,
                  repeats=REPEATS, order=list(results), arms=results, cumulative_savings_vs_fixed=savings,
                  first_repeat_covering_edit_and_review_vs_fixed=breakeven)
    write_json(args.output / "COST.json", result)
    print("First cost crossover against fixed search", breakeven, [results[k]["total"] for k in ARMS])


if __name__ == "__main__":
    cli = argparse.ArgumentParser(description=__doc__)
    for arg in ("binary", "helper", "output"):
        cli.add_argument("--" + arg, type=Path, required=True)
    cli.add_argument("--reverse", action="store_true")
    asyncio.run(main(cli.parse_args()))
