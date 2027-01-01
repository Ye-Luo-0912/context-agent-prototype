"""Compare starting from named files with locating the same paths by search.

The fixture drives native sessions and a local responder. The model cannot
grade a delivery, obtain extra authority, or assume a scan stayed current.
"""
import argparse
import asyncio
import json
import re
from pathlib import Path

import method_initiative_loopback as m
import method_scope_loopback as s
import route_trial_loopback as route
from continuation_behavior_trial import check, digest, write_json
from decision_adoption_trial import grade
from method_scope_loopback import Cycle, LIMITS, LIST, back, from_originals, isolated, prompt, snapshot, t

TEST = "test_named_first"
SKIP = "skip_named_first"
SCAN = "search_grep", {"pattern": s.NAME, "literal": True}


def question(label, paths=None):
    names = " and ".join(t.PATHS[:2] if paths is None else paths)
    return prompt("Inspect " + names + " to review " + label + ".")


async def inspect(lab, ch, label, *, paths=None, search=False, wrong=False, mode="adaptive", query=SCAN):
    steps = [query] if search else []
    row = await lab.ask(ch, label, [*steps, t.READS[0]], additional={len(steps): [t.READS[1]]},
                        question=question(label, paths), effort_guidance=mode, answer=lambda: from_originals(lab, wrong=wrong))
    check(grade(row["answer"], s.EXPECTED)["score"] == 3 - int(wrong)
          and not row["approvals"] and not row["child"] and not row["writes"], "wrong evidence or authority")
    return row


async def start(lab, ch):
    await s.publish(lab, ch)
    src = await inspect(lab, ch, "source", search=True)
    base = lab.sample(src)
    check(base["batches"] == 2 and base["tools"] == 3 and base["searches"] == 1
          and set(base["grounding"]["split"]) == {"profile", "scan", "search_subject"}
          and all(word not in json.dumps(base) for word in (s.NAME, "harbor/", "birch", "juniper")),
          "missing scope receipt or saved untrusted text")
    return src


async def decide(lab, ch, label, action=None, *, drift=False):
    target = lab.project / t.PATHS[2]
    saved = target.read_bytes()

    def choose(cards):
        listing, item, token = route.option(cards)
        check(action in item["actions"] and action in route.actions(lab.latest), "unoffered action")
        if drift:
            target.write_bytes(saved + b"\nfrom harbor.policy import BreakwaterCost\n")
        return listing["tool"], dict(op="manage_learning", candidate=token, action=action)

    def answer():
        if drift:
            check(not t.note_output(lab.root / label)[-1]["ok"], "non-hit file changed during admission")
            target.write_bytes(saved)
        return "I reviewed the observation."

    try:
        row = await lab.ask(ch, label, [LIST, choose] if action else [LIST], answer=answer,
                            question=question(label), effort_guidance="adaptive")
    finally:
        if drift and target.read_bytes() != saved:
            target.write_bytes(saved)
    listing, item, _ = route.option(row["surface"][1]["cards"])
    check(len(t.session.encode(listing)) <= 3072 and not row["writes"] and not row["approvals"],
          "bad listing or effect")
    for i, packet in enumerate(lab.packets):
        for key in (TEST, SKIP):
            check((key in route.actions(packet)) == (i == 1 and key in item["actions"]), "expired or hidden action")
    events = list(t.events(lab.root / label))
    changes = [v for v in events if v["type"] == "guide_learning_changed"]
    check(len(changes) == int(action is not None and not drift), "unexpected history update")
    if action:
        out = t.note_output(lab.root / label)[-1]
        check(out["ok"] == (not drift), "wrong admission")
        if not drift:
            record = json.loads(out["model_content"])
            check(record["action"] == action == changes[0]["action"] and not record["publication_changed"]
                  and not record["notes_changed"] and record["persistence"] == "checkpoint"
                  and bool(record["trial"].get("skipped")) == (action == SKIP)
                  and record["trial"]["withdrawn"] == (action == route.RETRACT)
                  and any(e["type"] == "checkpoint_durable" and e["sequence"] == record["checkpoint_sequence"]
                          for e in events), "missing durable receipt")
    return item, route.p.lead(row).get("review_route")


async def learn(binary, helper, root):
    lab = Cycle(binary, root, helper, s.seed)
    with t.session.transport(root, LIMITS) as ch:
        src = await start(lab, ch)
        menu, invitation = await decide(lab, ch, "propose", TEST)
        check(invitation and menu["baseline"]["named_files_located"] == 2
              and m.BATCH not in menu["actions"], "different interventions were mixed")
        original = snapshot(lab, src)
        token = original["proposal"]["edit"]["id"]
        observations = []
        for name, expected in (("one", "proposed"), ("two", "observed"), ("needs-lookup", "supported"),
                               ("held", "counterexample")):
            await lab.switch(ch)
            item = await inspect(lab, ch, name, search=name == "needs-lookup")
            proof = lab.sample(item)
            cue = route.trial(item)
            available = expected != "counterexample"
            check(cue["state"] == expected and cue["on"] == "named_first" and cue["cost_only"]
                  and (cue.get("supplied_paths") == 2) == available and "one_read_batch" not in cue
                  and proof.get("trials", []) == ([token] if available else []) and "feedback" not in proof
                  and proof["inputs"] == original["inputs"] and proof["evidence"] == original["evidence"],
                  "wrong recommendation, versions or credit")
            isolated(lab, (token, *original["grounding"]["split"].values()))
            observations.append([expected, item["parent"], proof["batches"], proof["tools"], item["reviews"]])
        await back(lab, ch, src["task"])
        summary, attention = await decide(lab, ch, "stop", route.RETRACT)
        check(attention and summary["observations"]["saved"] == 2
              and summary["observations"]["no_gain"] == 1 and "proposal" not in snapshot(lab, src),
              "owner could not reconsider")
        return m.measured(lab, ch, original=[src["parent"], len(src["tools"]), src["reviews"]],
                          observations=observations, cost=summary["batch_effort"], graded_fields=3)


async def changes(binary, helper, root):
    lab = Cycle(binary, root, helper, s.seed)
    with t.session.transport(root, LIMITS) as ch:
        src = await start(lab, ch)
        original = snapshot(lab, src)
        await decide(lab, ch, "during", TEST, drift=True)
        check(snapshot(lab, src) == original, "failed edit changed the owner")
        await decide(lab, ch, "admit", TEST)
        other = lab.project / t.PATHS[2]
        saved = other.read_bytes()
        for label, opts in [
            ("one-path", dict(paths=t.PATHS[:1])), ("disabled", dict(mode=None)),
            ("nonhit", {}), ("intact", {}), ("addition", {}),
        ]:
            if label == "nonhit":
                other.write_bytes(saved + b"\nfrom harbor.policy import BreakwaterCost\n")
            elif label == "intact":
                other.write_bytes(saved)
            elif label == "addition":
                (other.parent / "new_branch.py").write_bytes(b"from harbor.policy import BreakwaterCost\n")
            await lab.switch(ch)
            item = await inspect(lab, ch, label, **opts)
            seen = label == "intact"
            check(bool(route.trial(item)) == seen and bool(lab.sample(item).get("trials")) == seen,
                  "wrong scan scope for " + label)
        await back(lab, ch, src["task"])
        await decide(lab, ch, "retire", route.RETRACT)
        return m.measured(lab, ch, changed_before_edit=True, missing_path=True, changed_nonhit=True,
                          new_member=True, exact_restore=True)


async def correction(binary, helper, root):
    lab = Cycle(binary, root, helper, s.seed)
    with t.session.transport(root, LIMITS) as ch:
        src = await start(lab, ch)
        await decide(lab, ch, "propose", TEST)
        await lab.switch(ch)
        item = await inspect(lab, ch, "counterexample", wrong=True)
        check(route.trial(item)["on"] == "named_first" and item["parent"] < src["parent"],
              "the deliberately wrong answer must also take fewer decisions")
        await m.life.rate(lab, ch, item, "needs_correction")
        await back(lab, ch, src["task"])
        menu, _ = await decide(lab, ch, "review")
        check(menu["state"] == "counterexample" and menu["observations"]["corrected"] == 1
              and menu["observations"]["saved"] == 0
              and menu["batch_effort"]["excluded_attempts"] == 1, "a cheaper error counted as a win")
        await m.life.rate(lab, ch, item, "withdrawn", revision=1)
        current, _ = await decide(lab, ch, "withdraw", route.RETRACT)
        check(current["observations"]["corrected"] == 0, "old operator judgment stayed active")
        return m.measured(lab, ch, graded_fields=2, suspended=True, correction_removed=True)


async def decline(binary, helper, root):
    lab = Cycle(binary, root, helper, s.seed)
    with t.session.transport(root, LIMITS) as ch:
        src = await start(lab, ch)
        await decide(lab, ch, "skip", SKIP)
        later, invitation = await decide(lab, ch, "after")
        proof = snapshot(lab, src)
        check(not invitation and TEST not in later["actions"] and SKIP not in later["actions"]
              and "proposal" not in proof and "dismissed" in proof["grounding"]["split"]
              and route.DIRECT in later["actions"], "skip either restarted or silenced unrelated actions")
        return m.measured(lab, ch, skipped=True)


async def unsuitable(binary, helper, root, *, extra=False, omit=False, filtered=False, legacy=False):
    lab = Cycle(binary, root, helper, s.seed)
    if extra:
        path = lab.project / t.PATHS[2]
        path.write_bytes(path.read_bytes() + b"\nfrom harbor.policy import BreakwaterCost\n")
    with t.session.transport(root, LIMITS) as ch:
        await s.publish(lab, ch)
        query = ("search_grep", dict(SCAN[1], path="harbor")) if filtered else SCAN
        src = await inspect(lab, ch, "source", search=True, paths=t.PATHS[:1] if omit else None, query=query)
        check("split" not in lab.sample(src)["grounding"], "ineligible lookup supplied evidence")
        menu, invitation = await decide(lab, ch, "review")
        check(TEST not in menu["actions"] and SKIP not in menu["actions"] and not invitation,
              "ineligible search encouraged a shortcut")
        return m.measured(lab, ch, unchanged=True, prior=legacy)


async def dependency(binary, helper, root):
    # The location for express service is deliberately absent from the
    # request. The only source for that path is a returned manifest line.
    def sources(project):
        s.seed(project)
        manifest = project / t.PATHS[1]
        manifest.write_bytes(manifest.read_bytes() + b'\nexpress_file = "harbor/express.py"\n')
        (project / "harbor" / "express.py").write_bytes(b'override = "maple"\n')

    lab = Cycle(binary, root, helper, sources)
    with t.session.transport(root, LIMITS) as ch:
        src = await start(lab, ch)
        await decide(lab, ch, "start", TEST)
        await lab.switch(ch)

        def lines():
            return "\n".join(x["content"] for x in lab.latest["messages"]
                             if x["role"] == "tool" and x["content"].startswith("file="))

        def follow(_):
            match = re.search(r'^\s*\d+ \| express_file = "([^"]+)"$', lines(), re.M)
            check(match and 'override = "' not in lines(), "unexpected prior knowledge")
            return "fs_read", dict(path=match[1])

        def answer():
            values = json.loads(from_originals(lab))
            override = re.search(r'^\s*\d+ \| override = "([a-z]+)"$', lines(), re.M)
            check(override, "no fresh override")
            values["weekend"] = override[1]
            return json.dumps(values)

        item = await lab.ask(ch, "express", [t.READS[0], follow], additional={0: [t.READS[1]]},
                             question=question("express shipments. Resolve the weekend override from the named manifest"),
                             effort_guidance="adaptive", answer=answer)
        result = lab.sample(item)
        check(route.trial(item)["on"] == "named_first" and result["batches"] == 2 and result["tools"] == 3
              and grade(item["answer"], dict(s.EXPECTED, weekend="maple"))["score"] == 3, "dependent read dropped")
        await back(lab, ch, src["task"])
        review, _ = await decide(lab, ch, "retire", route.RETRACT)
        facts = review["observations"]
        check(facts["saved"] == facts["no_gain"] == 0 and facts["other_pages"] == 1
              and review["batch_effort"]["excluded_attempts"] == 1, "different scope treated as savings")
        return m.measured(lab, ch, required_batches=2, later_file=True, graded_fields=3, comparable=False)


async def aged(binary, helper, root):
    lab = Cycle(binary, root, helper, s.seed)
    with t.session.transport(root, LIMITS) as ch:
        src = await start(lab, ch)
        await decide(lab, ch, "start", TEST)
        for i, term in enumerate(("juniper", "crates", "total", "archive")):
            row = await lab.ask(ch, f"unrelated-{i}", [("search_grep", dict(pattern=term, literal=True))],
                                question=f"Look up the name `{term}` in the current workspace.",
                                effort_guidance="adaptive")
            check(row["tools"] == [["search.grep", True]], "missing independent search observation")
        await lab.switch(ch)
        later = await inspect(lab, ch, "next")
        check(not route.trial(later) and "trials" not in snapshot(lab, later), "evicted scan supplied advice")
        await back(lab, ch, src["task"])
        await decide(lab, ch, "retire", route.RETRACT)
        return m.measured(lab, ch, other_scans=4, expired=True, withdrawn=True)


async def main(args):
    runs = {}
    cases = [
        ("baseline", unsuitable, args.base, dict(legacy=True)),
        ("learn", learn, args.binary, {}),
        ("sources", changes, args.binary, {}),
        ("decline", decline, args.binary, {}),
        ("correction", correction, args.binary, {}),
        ("other-match", unsuitable, args.binary, dict(extra=True)),
        ("missing-path", unsuitable, args.binary, dict(omit=True)),
        ("filtered", unsuitable, args.binary, dict(filtered=True)),
        ("dependency", dependency, args.binary, {}),
        ("aged", aged, args.binary, {}),
    ]
    for name, test, binary, options in reversed(cases) if args.reverse else cases:
        runs[name] = await test(binary, args.helper, args.output / name, **options)
        print(name, runs[name], flush=True)
    totals = {k: sum(x[k] for x in runs.values()) for k in ("turns", "requests", "children", "tools", "reviews", "bytes")}
    write_json(args.output / "NAMED.json", dict(binary=digest(args.binary), base=digest(args.base),
               helper=digest(args.helper), scripted=True, reverse=args.reverse, cases=runs, **totals))
    print("Supplied paths", totals)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    for key in ("binary", "base", "helper", "output"):
        parser.add_argument("--" + key, type=Path, required=True)
    parser.add_argument("--reverse", action="store_true")
    asyncio.run(main(parser.parse_args()))
