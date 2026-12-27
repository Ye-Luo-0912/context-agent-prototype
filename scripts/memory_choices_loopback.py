"""Reopened task choices and ambiguous search controls using a local responder."""

import argparse
import asyncio
import json
from pathlib import Path

from continuation_behavior_trial import check, digest, write_json
from decision_paths_loopback import j, p, t, d, seed_crowded
from guide_learning_loopback import outcomes
from selection_transfer_loopback import marked
from verification_cycle_loopback import focus


def advice(req, name):
    matches = [m for m in req["messages"] if m.get("name") == name]
    ceiling = 1536 if name == "lesson_candidate" else 768
    check(len(matches) <= 1 and all(m["role"] == "user" and len(m["content"].encode()) <= ceiling
                                   for m in matches), "misplaced or excessive guidance")
    return json.loads(matches[0]["content"]) if matches else None


async def choices(exe, helper, root, baseline):
    lab = j.Lab(exe, root)
    limits = dict(t.session.LIMITS, max_requests=70, max_input_tokens_total=600000, max_output_tokens_total=100000)
    sequence = []
    with t.session.transport(root, limits) as ch:
        published = await lab.run("publish", [marked(0, "3-4"), t.retain("routing"), t.PUBLISH],
                                  additional={0: [marked(1, "4-5")]}, publish=True, channel=ch)
        check(published["writes"] == 1 and ["project.memory", True] in published["approvals"], "missing fixture")
        owner = last = None
        seen = set()
        suggested = t.RANGES[0]
        original = dict(suggested, end_line=4)
        other = dict(suggested, start_line=2)
        offered = dict(index=0, before=0, after=1, prompted=False)
        for i, (args, topic) in enumerate([
            (suggested, "Consider the first request."),
            (suggested, "Inspect the second attempt."),
            (suggested, "Check the dispatch result."),
            (other, "Review surrounding context."),
            (original, "Inspect only the lane setting."),
            (suggested, "Confirm the current delivery policy."),
        ]):
            if owner:
                owner = await focus(helper, root / last / "profile.json", lab.project, owner, {},
                                    ch[-1].token, task_count=i)
            last = f"use-{i}"
            row = await lab.run(last, [p.lookup, ("fs_read", args)], additional={1: [("fs_read", t.RANGES[1])]},
                                derive=args != original, answer="Only the lane was checked." if args == original
                                else lambda: t.current_answer(lab.latest), channel=ch, owner=owner, steer=bool(i),
                                question=t.FOLLOW + " " + topic, session_name="cycle")
            owner = row["task"]
            check(owner not in seen and not row["approvals"] and not row["writes"], "effect or reused task")
            seen.add(owner)
            check(t.one(row, "source_guide")["not_in_request"] == [original, t.RANGES[1]], "changed publication")
            cards = [c for req in lab.packets if (c := advice(req, "guide_alternative"))]
            offered_here = (2 <= i <= 4) or (baseline and i == 5)
            check(len(cards) == int(offered_here), "unexpected suggestion " + last)
            prior = None
            if cards:
                (card,) = cards
                prior = card.get("previous_choices")
                total = 2 + int((baseline and i == 5) or (not baseline and i == 4))
                check(card["read"] == suggested and card["matching_tasks"] == 2 and card["eligible_tasks"] == total,
                      "outcome trained itself or changed direction")
                expected = None if baseline or i == 2 else dict(suggested=1, original=0, other=int(i == 4))
                check(prior == expected, "wrong version or proposal attribution")
            (saved,) = outcomes(root, owner)
            choice = {2: "suggested", 3: "other", 4: "original"}.get(i) if not baseline else None
            check(saved["route"] == "guide"
                  and saved.get("suggestion") == (dict(offered=offered, choice=choice) if choice else None),
                  "choice lacks exact proposal")
            extension = saved.get("extension")
            if args == original:
                check(not extension, "invented extension")
            else:
                check(extension == dict(offered, before=int(args == other), prompted=offered_here),
                      "lost exposure or wrong range")
            sequence.append(dict(offer=bool(cards), previous=prior, recorded=choice, requests=row["parent"],
                                 observed=extension, bytes=row["request_bytes"]))
        await lab.run("separate", [p.lookup], channel=ch)
        check(not any(advice(q, "guide_alternative") for q in lab.packets), "private choices escaped")
        source = lab.project / t.PATHS[0]
        source.write_bytes(source.read_bytes().replace(b"quartz", b"copper"))
        stale = await lab.run("changed", [t.SEARCH, *t.READS[:2]], session_name="cycle", owner=owner,
                              steer=True, channel=ch, question=t.FOLLOW + " Recheck after the edit.")
        check(stale["maintenance"] == 1 and not any(advice(q, "guide_alternative") for q in lab.packets),
              "history applied to new bytes")
    return dict(tasks=len(lab.rows), sequence=sequence, separate=True, changed=True)


async def mixed(exe, root, baseline):
    lab = j.Lab(exe, root, seed_crowded)
    limits = dict(t.session.LIMITS, max_requests=90, max_input_tokens_total=700000, max_output_tokens_total=95000)
    results = {}
    with t.session.transport(root, limits) as ch:
        await d.seed(lab, channel=ch, session_name="editor")
        grep = ("search_grep", dict(pattern="HarborRoute", limit=50))
        list_op = ("project_memory", dict(op="list", limit=4))
        search = ("capability_manage", dict(op="search", query="HarborRoute"))
        catalog = ("capability_manage", dict(op="search", query="HarborRoute delivery", limit=6))
        bad_list = ("task_notes", dict(op="list", kind="finding", evidence_call_ids=["unsupported"]))
        unrelated = ("capability_manage", dict(op="search", query="OtherRule"))
        cut = ("search_grep", dict(grep[1], limit=1))

        def choose(notes):
            card = notes["guide_choice"]
            return card["lookup_tool"], card["lookup"]

        for name, calls, options in [
            ("plain", [grep], {}),
            ("rejected", [grep, list_op], {}),
            ("catalog", [grep, search], {}),
            ("catalog-limit", [grep, catalog], {}),
            ("catalog-empty", [catalog], {}),
            ("catalog-and-list", [catalog, bad_list], {}),
            ("catalog-after-list", [bad_list, catalog], {}),
            ("catalog-unrelated", [unrelated, bad_list], {}),
            ("catalog-only-list", [bad_list], {}),
            ("catalog-duplicate", [catalog, catalog], {}),
            ("list-first", [list_op, grep], {}),
            ("catalog-first", [search, grep], {}),
            ("unrelated", [grep, unrelated], {}),
            ("duplicate", [grep, grep], {}),
            ("different", [grep, t.READS[0]], {}),
            ("cut", [cut, search], {}),
            ("tight", [grep, search], {"local_decision_limit": 3, "feedback": False}),
            ("older", [grep, search], {"mode": "adaptive"}),
            ("changed", [grep, search], {}),
        ]:
            if name == "changed":
                f = lab.project / t.PATHS[0]
                f.write_bytes(f.read_bytes().replace(b"quartz", b"copper"))
            empty = name in ("catalog-empty", "catalog-and-list", "catalog-after-list")
            suggestion = name == "plain" or (not baseline and (empty or name in (
                "catalog", "catalog-limit", "rejected", "list-first", "catalog-first")))
            follow = suggestion and name in ("plain", "catalog", "rejected", "catalog-and-list")
            actions = [calls[0]]
            extra = {0: calls[1:]}
            if follow:
                actions.extend([choose, ("fs_read", t.RANGES[0])])
                extra[2] = [("fs_read", t.RANGES[1])]
            row = await lab.run(name, actions, additional=extra, channel=ch, derive=follow, **options)
            req = lab.packets[1]
            card = advice(req, "guide_choice")
            refresh = advice(req, "guide_refresh")
            check(bool(card) == suggestion and bool(refresh) == (not baseline and name == "changed"),
                  "wrong guide disclosure " + name)
            if card or refresh:
                c = card or refresh
                original = p.lead(row)
                check(c["lookup"] == original["lookup"] and c["lookup_tool"] == original["lookup_tool"]
                      and c["lookup_tool"] in p.names(req),
                      "unoffered or substituted lookup")
                if empty:
                    check(c["basis"] == "empty_tool_catalog" and "matching_files" not in c
                          and c["lookup_tool"] in c["guidance"], "confused catalog and source search")
                else:
                    check(c["matching_files"] > c["guide_files"] == 2, "wrong guide size")
            if refresh:
                check(refresh["different_at_search"] == 1, "changed source treated as current")
            if follow:
                check(row["tools"][-3:] == [["project.memory", True], ["fs.read", True], ["fs.read", True]]
                      and json.loads(row["answer"]) == t.EXPECTED and t.cards(row, "source_guide"),
                      "failed to consult current sources")
            check(not row["writes"] and not row["approvals"], "implicit mutation")
            results[name] = dict(choice=bool(card), changed=bool(refresh), followed=follow, packets=row["parent"],
                                 reads=len(row["direct_reads"]), bytes=row["request_bytes"])
    return dict(tasks=len(lab.rows), cases=results)


async def main(args):
    args.output.mkdir(parents=True)
    result = {}
    for label, exe in (("base", args.base), ("binary", args.binary)):
        if not exe:
            continue
        result[label] = dict(sha256=digest(exe), helper=digest(args.helper),
                             choices=await choices(exe, args.helper, args.output / label / "choices", label == "base"),
                             mixed=await mixed(exe, args.output / label / "mixed", label == "base"))
    write_json(args.output / "CONTROL.json", result)
    print("Verified", {k: v["choices"]["tasks"] + v["mixed"]["tasks"] for k, v in result.items()})


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", required=True, type=Path)
    parser.add_argument("--base", type=Path)
    parser.add_argument("--helper", required=True, type=Path)
    parser.add_argument("--output", required=True, type=Path)
    asyncio.run(main(parser.parse_args()))
