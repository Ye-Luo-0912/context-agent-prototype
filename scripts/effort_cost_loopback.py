"""Compare real local packet sizes and scripted delivery outcomes across six policies."""

import argparse
import asyncio
import json
import re
from pathlib import Path

import effort_loopback as e
import method_scope_loopback as s
from continuation_behavior_trial import check, digest, write_json
from decision_adoption_trial import grade
from method_scope_loopback import (
    Cycle, LIMITS, LOOK, NAME, change, from_originals, isolated, operator, p, pace, prompt, report, signal, t,
)

EXTRA = "harbor/outpost.py"
NORMAL = dict(base="aspen", weekend="pine", total=84)
SPECIAL = dict(base="aspen", weekend="hazel", total=97)
ARMS = ("no-method", "previous", "off", "detailed", "adaptive", "responsive")
PROBES = [
    ("west", "Cost the regular shipment for the western depot."),
    ("east", "Compare standard and weekend handling at the eastern wharf."),
    ("north", "Give the ordinary invoice at the northern destination."),
    ("mistake", "Resolve the invoice at coral outpost for the shuttle."),
    ("review", "Check the coral outpost branch and report its effective values."),
    ("again", "Check a further coral outpost shipment, including exceptions."),
]


def seed(project):
    s.seed(project)
    policy = project / t.PATHS[0]
    policy.write_bytes(policy.read_bytes().replace(b"birch", b"aspen").replace(b"crates = 3", b"crates = 7")
                       .replace(b"price = 9", b"price = 12"))
    caller = project / t.PATHS[1]
    caller.write_bytes(caller.read_bytes().replace(b"juniper", b"pine"))
    (project / EXTRA).write_bytes((
        "from harbor.policy import BreakwaterCost\nfrom harbor.dispatch import assign, total\n"
        "def shipment(site):\n"
        "    if site == 'coral':\n"
        '        return BreakwaterCost.base, "hazel", total() + 13\n'
        "    return BreakwaterCost.base, assign(True), total()\n"
    ).encode())


def derive(lab, wider):
    answer = json.loads(from_originals(lab))
    if wider:
        body, = [m["content"] for m in lab.latest["messages"] if m["role"] == "tool"
                 and (m.get("content") or "").startswith("file=" + json.dumps(EXTRA))]
        lines = {int(i): x.strip() for i, x in re.findall(r"^ *(\d+) \| (.*)$", body, re.M)}
        match = re.fullmatch(r'return BreakwaterCost\.base, "([a-z]+)", total\(\) \+ (\d+)', lines[5])
        check(lines[4] == "if site == 'coral':" and match, "missing current exception")
        answer.update(weekend=match[1], total=answer["total"] + int(match[2]))
    return json.dumps(answer)


async def cohort(binary, helper, root, arm):
    lab = Cycle(binary, root, helper, seed)
    mode = "adaptive" if arm == "responsive" else (arm if arm in ("detailed", "adaptive") else None)
    has_method = arm != "no-method"
    rows = []
    with t.session.transport(root, LIMITS) as ch:
        await s.publish(lab, ch)
        rows.append(e.receipt(lab, ch, "publish"))
        initial = await lab.ask(ch, "origin", [p.lookup, t.READS[0]], additional={1: [t.READS[1]]},
                                question=prompt("Check the active weekend rule and the invoice."),
                                answer=lambda: from_originals(lab, wrong=True))
        check(grade(initial["answer"], NORMAL)["score"] == 2, "bad negative control")
        await operator(lab, ch, [report(initial, 0, "needs_correction")], [True])
        rows.append(e.receipt(lab, ch, "origin"))
        if has_method:
            method = e.practice(LOOK)
            method["cases"][0]["try_related"] = True
            await change(lab, ch, "remember", method=method)
            rows.append(e.receipt(lab, ch, "remember"))

        async def request(label, question, *, control=False, search=False):
            await lab.switch(ch)
            wider = label in ("review", "again")
            early = arm == "responsive" and label == "again"
            predicted = ("check" if wider else "originals") if mode and not control and not early else None
            first, second = e.reads(predicted, "apply" if has_method else None)
            search_first = early or search or (wider and not has_method)
            literal = dict(literal=True, pattern=NAME)

            def consider(notes):
                method = notes["working_method"]
                check(method["start_with"] == "search" and method["arguments"] == literal
                      and method["same_profile"]["expanded"] == 1
                      and EXTRA not in json.dumps(method) and method["tool"] in p.names(lab.latest),
                      "earlier exploration cannot substitute for current discovery")
                return method["tool"], method["arguments"]

            def discover(_):
                hits = [m["content"] for m in lab.latest["messages"] if m.get("role") == "tool"][-1]
                check(all(name in hits for name in [*t.PATHS[:2], EXTRA]) and "fs_read" in p.names(lab.latest),
                      "reading guessed paths")
                return first

            if search_first:
                steps = [consider if early else ("search_grep", literal), discover]
            else:
                steps = [first]
            extra = {int(search_first): [second]}
            if wider and has_method and not early:
                def challenge(notes):
                    advice = notes["evidence_pace"]["effort"]
                    if mode:
                        check(advice.get("choice") == "inspect_uses" and advice.get("arguments") == literal
                              and advice["tool"] in p.names(lab.latest), "inapplicable check suggestion")
                    return "search_grep", dict(literal, method_exception="check_exception")

                def read_hit(_):
                    latest = [m for m in lab.latest["messages"] if m["role"] == "tool"][-1]
                    check(EXTRA in latest["content"] and "fs_read" in p.names(lab.latest), "no grounded third file")
                    return "fs_read", dict(path=EXTRA)
                steps += [challenge, read_hit]
            elif wider:
                extra[1].append(("fs_read", dict(path=EXTRA)))
            row = await lab.ask(ch, label, steps, additional=extra, question=prompt(question),
                                answer=lambda: derive(lab, wider), effort_guidance=mode)
            isolated(lab)
            check(row["delivered"] and not row["child"] and not row["approvals"], "unexpected delivery or effect")
            sample = lab.sample(row)
            item = signal(row)
            check(bool(item) == has_method and bool(item.get("forecast")) == bool(mode), "wrong practice exposure")
            score = grade(row["answer"], SPECIAL if wider or label == "mistake" else NORMAL)["score"]
            check(score == (1 if label == "mistake" else 3), "mistake disappeared or another score changed")
            later = "worked" if score == 3 else "needs_correction"
            await operator(lab, ch, [report(row, 0, later)], [True])
            detail = e.receipt(lab, ch, label)
            detail.update(score=score, question=sample["question"], evidence=sample["evidence"],
                          message_bytes=len(t.session.encode(item)) if item else 0, advice=pace(row).get("reason"),
                          same_profile=item.get("same_profile"), shortcut=item.get("start_with"))
            if early:
                check("forecast" not in sample["method_use"] and sample["batches"] == 2,
                      "search-first was credited as an initial read prediction")
            if predicted:
                forecast = sample["method_use"]["forecast"]
                check(forecast["expected"] == predicted, "lost initial forecast")
                if wider:
                    check("expanded" in sample["method_use"]
                          and detail["shortcut"] == ("search" if label == "again" else None)
                          and item["same_profile"]["originals_corrected"] == 1, "incorrect confidence after error")
                if label == "again":
                    check(item["same_profile"]["expanded"] == 1, "no feedback from a wider investigation")
            rows.append(detail)
            return detail

        # Four matched control tasks are held constant, even for no-method.
        for i in range(4):
            await request(f"control-{i}", ["Check ordinary cost.", "Resolve weekend cost."][i % 2],
                          control=True, search=i < 2)
        results = [await request(label, text) for label, text in PROBES]
        out = e.account(lab, ch, rows)
        out.update(scored=e.totals(results), score=sum(row["score"] for row in results),
                   possible=len(PROBES)*3)
        return out


async def main(args):
    args.output.mkdir(parents=True, exist_ok=False)
    arms = {}
    for name in (reversed(ARMS) if args.reverse else ARMS):
        binary = args.base if name == "previous" else args.binary
        arms[name] = await cohort(binary, args.helper, args.output / name, name)
    matched = {}
    for key, run in arms.items():
        last = run["rows"][-len(PROBES):]
        matched[key] = [(r["question"], r["evidence"], r["score"]) for r in last]
        check(run["score"] == 16 and run["possible"] == 18 and last[3]["score"] == 1,
              "did not retain the contrary example")
    check(all(q == matched["off"] for q in matched.values()), "different questions or coverage")
    check(arms["previous"] == arms["off"], "default-off behavior changed")
    for k in ("parent", "child", "tools", "reviews", "delivered"):
        check(len({arms[m]["total"][k] for m in ARMS if m not in ("no-method", "responsive")}) == 1,
              "additional action attributed to a cue")
    detailed, adaptive = (arms[m]["rows"][-len(PROBES):] for m in ("detailed", "adaptive"))
    check(detailed[2]["shortcut"] == adaptive[2]["shortcut"] == "originals"
          and adaptive[2]["same_profile"] == {"originals_worked": 2}
          and adaptive[2]["message_bytes"] < detailed[2]["message_bytes"]
          and adaptive[2]["first_bytes"] < detailed[2]["first_bytes"]
          and adaptive[-2]["advice"] == "originals_needed_correction"
          and adaptive[-1]["advice"] == "broader_read_seen", "repeat or correction did not alter advice")
    responsive = arms["responsive"]["rows"][-1]
    check(responsive["parent"] + 1 == adaptive[-1]["parent"] and responsive["tools"] == adaptive[-1]["tools"]
          and responsive["packet_bytes"] < adaptive[-1]["packet_bytes"]
          and responsive["shortcut"] == adaptive[-1]["shortcut"] == "search",
          "earlier search did not deliver the same evidence with one fewer parent decision")
    payload = dict(binary=digest(args.binary), base=digest(args.base), helper=digest(args.helper), scripted=True,
                   reverse=args.reverse, arms=arms, all_turns=sum(q["total"]["delivered"] for q in arms.values()),
                   all_requests=sum(q["total"]["parent"] + q["total"]["child"] for q in arms.values()))
    write_json(args.output / "COST.json", payload)
    print("Scored requests, packet bytes", {n: (v["scored"]["parent"], v["scored"]["packet_bytes"])
                                             for n, v in arms.items()})


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    for key in ("binary", "base", "helper", "output"):
        parser.add_argument("--" + key, type=Path, required=True)
    parser.add_argument("--reverse", action="store_true")
    asyncio.run(main(parser.parse_args()))
