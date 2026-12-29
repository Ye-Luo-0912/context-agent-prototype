"""Measure transfer, full preparation and actual tool choices locally.

All output bytes are synthetic loopback requests. These fixed decisions
establish which paths are executable. They cannot estimate live adoption.
"""
import argparse
import asyncio
import json
from pathlib import Path

from continuation_behavior_trial import check, digest, write_json
from method_scope_loopback import (
    Cycle, EXPECTED, LIMITS, LOOK, NAME, back, change, from_originals, inspect, isolated,
    operator, original, p, pace, prompt, publish, read, report, rule, seed, signal, t,
)
from method_transfer_loopback import QUESTIONS

ARMS = ["report", "exact", "related"]
PROBES = [
    ("known", QUESTIONS[2]),
    ("known", QUESTIONS[3]),
    ("discover", QUESTIONS[6]),
    ("caller", "Trace the uses of the policy and confirm the actual special-day branch and cost."),
    ("known", QUESTIONS[4]),
    ("known", QUESTIONS[5]),
]


def total(rows):
    return dict(decisions=sum(len(r["packets"]) for r in rows), tools=sum(r["tools"] for r in rows),
                bytes=sum(sum(r["packets"]) for r in rows))


async def cohort(binary, helper, folder, arm):
    lab = Cycle(binary, folder, helper, seed)
    rows, measured = [], []
    scope = set()

    def log(label, row):
        check(row["delivered"] and row["child"] == 0, "no local parent delivery")
        rows.append(dict(label=label, tools=len(row["tools"]), packets=[s["bytes"] for s in row["surface"]]))

    with t.session.transport(folder, LIMITS) as ch:
        await publish(lab, ch)
        log("publish", lab.rows["publish"])
        author = await original(lab, ch)
        log("prior", author)
        if arm != "report":
            await change(lab, ch, "method", method=rule(related=arm == "related"))
            log("method", lab.rows["method"])
        for i, (q, search) in enumerate([(0, True), (0, False), (1, True), (1, False)]):
            label = f"control-{i}"
            row, info = await read(lab, ch, label, QUESTIONS[q], search=search, feedback="worked")
            log(label, row)
            scope.add((info["inputs"], info["evidence"]))
        for i, (kind, question) in enumerate(PROBES):
            await lab.switch(ch)
            label = f"new-{i}"
            # All paths on the known arm are explicitly present in the question.
            # The other two arms locate them by inspecting a real search result.
            if kind == "known":
                question += " Inspect " + " and ".join(t.PATHS[:2]) + "."
            search = kind != "known" or arm == "exact"

            def choose(notes):
                hint = notes.get("working_method") or {}
                check(bool(hint.get("related")) == (arm == "related"), "unexpected related offer")
                check((hint.get("check") == LOOK) == (arm != "report"), "wrong control condition")
                needs_search = kind != "known" or (hint.get("check") == LOOK and not hint.get("related"))
                check(needs_search == search, "scripted plan differs from the actual advice")
                if needs_search:
                    return "search_grep", {"pattern": NAME, "literal": True}
                return t.READS[0]

            def from_search(notes):
                choices = (notes.get("evidence_pace") or {}).get("choose", [])
                found = {v["path"] for v in choices}
                check(set(t.PATHS[:2]) <= found and "fs_read" in p.names(lab.latest),
                      "missing actual user-visible discovery")
                return t.READS[0]

            steps = [choose, from_search] if search else [choose]
            row = await lab.ask(ch, label, steps, question=prompt(question),
                                additional={int(search): [t.READS[1]]}, answer=lambda: from_originals(lab))
            isolated(lab)
            check(json.loads(row["answer"]) == EXPECTED and not row["approvals"], "wrong current result")
            sample = lab.sample(row)
            scope.add((sample["inputs"], sample["evidence"]))
            check(sample["grounding"]["together"] and sample["searches"] == int(search)
                  and sample["tools"] == 2 + int(search), "wrong acquisition")
            log(label, row)
            packet = lab.packets[0]
            entry = dict(rows[-1], kind=kind, outcome=sample["question"], search=search,
                         choice=pace(row).get("choice"),
                         related=(signal(row).get("related") or {}).get("stage"),
                         opening_tools=digest_bytes(t.session.encode(packet["tools"])))
            measured.append(entry)
            await operator(lab, ch, [report(row, 0, "worked")], [True])
        if arm != "report":
            await back(lab, ch, author["task"])
            review = await inspect(lab, ch, "review")
            log("review", lab.rows["review"])
            if arm == "related":
                check(review["related"]["worked"] == 4 and review["related"]["searched_worked"] == 2
                      and review["related"]["fewer_decisions"] == 4, "direct and searched results mixed")
        check(len(scope) == 1 and len({m["outcome"] for m in measured}) == len(PROBES),
              "unmatched scope or repeated question")
    wire = json.loads((folder / "wire.json").read_bytes())
    check(wire["relay_closed"] and not wire["budget_unknown"] and not wire["active_calls"]
          and not wire["rejections"] and all(a["usage"] and a["upstream_status_code"] == 200 for a in wire["attempts"])
          and [a["wire_prefix"]["wire_bytes"] for a in wire["attempts"]]
          == [s for r in rows for s in r["packets"]], "missing settlement")
    return dict(total=total(rows), reader=total(measured), turns=len(rows),
                maintenance=total([r for r in rows if r["label"] in ("method", "review")]),
                evidence=list(scope.pop()), readings=measured,
                preparation=[r for r in rows if not r["label"].startswith("new-")])


def digest_bytes(body):
    from hashlib import sha256
    return sha256(body).hexdigest()


async def main(args):
    args.output.mkdir(parents=True)
    order = list(reversed(ARMS)) if args.reverse else ARMS
    arms = {}
    for key in order:
        arms[key] = await cohort(args.binary, args.helper, args.output / key, key)
    check(len({tuple(a["evidence"]) for a in arms.values()}) == 1, "different original versions")
    for readers in zip(*(a["readings"] for a in arms.values()), strict=True):
        check(len({r["outcome"] for r in readers}) == 1, "question drift")
    summary = dict(order=order, arms=arms, binary=digest(args.binary), helper=digest(args.helper),
                   turns=sum(a["turns"] for a in arms.values()), simulated=True, external_requests=0,
                   scored_readers=len(PROBES) * len(arms), scripted_fields_per_reader=len(EXPECTED))
    write_json(args.output / "COST.json", summary)
    print("Measured scripted paths", [(k, a["reader"], a["total"]) for k, a in arms.items()])


if __name__ == "__main__":
    cli = argparse.ArgumentParser(description=__doc__)
    for name in ("binary", "helper", "output"):
        cli.add_argument("--" + name, type=Path, required=True)
    cli.add_argument("--reverse", action="store_true")
    asyncio.run(main(cli.parse_args()))
