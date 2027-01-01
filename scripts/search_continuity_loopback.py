"""Matched native sessions assessing bounded post-read symbol search.

Only the local HTTP responder decides whether another search is needed.
The wire ledger measures whole bodies and prefix bounds, never cache hits.
"""
import argparse
import asyncio
import json
from pathlib import Path

import method_initiative_loopback as history
import method_scope_loopback as task
from continuation_behavior_trial import check, digest, write_json
from decision_adoption_trial import grade
from method_scope_loopback import Cycle, LIMITS, from_originals, prompt, t
from named_source_trial_loopback import SCAN


def tools(packet):
    return {x["function"]["name"]: x["function"]["parameters"]["properties"]
            for x in packet.get("tools", [])}


async def session(binary, helper, root, *, mode=False, marks=0, need=False, partial=False, views=False,
                  disabled=False, off=False, tight=False):
    lab = Cycle(binary, root, helper, task.seed)
    budget = dict(LIMITS, max_input_tokens_total=42000) if tight else LIMITS
    with t.session.transport(root, budget) as ch:
        await task.publish(lab, ch)
        first, second = [(k, dict(v, keep_search=True) if i < marks else v)
                         for i, (k, v) in enumerate(t.READS[:2])]
        if partial:
            first = first[0], dict(first[1], start_line=3, end_line=6)
        offered = []

        def locate(_):
            ready = "search_grep" in tools(lab.latest)
            offered.append(ready)
            return SCAN if ready else ("capability_manage", dict(op="find_load", query="search.grep"))

        def perform(_):
            return None if offered[0] else SCAN

        steps = [first, locate, perform] if need else [first]
        query = "Search for the callers and condition checks before answering." if need else "Check the shipment logic."
        row = await lab.ask(ch, "pair", steps, additional={0: [second]}, question=prompt(query),
                            answer=lambda: from_originals(lab), effort_guidance=None if off else "adaptive",
                            search_continuity=mode, no_grep=disabled, views=views, named_evidence=views,
                            context_choices=views)
        turns = lab.packets
        availability = ["search_grep" in tools(packet) for packet in turns]
        keep = mode == "automatic" or mode == "requested" and marks == 1
        expected = keep and not any((views, disabled, partial, off, tight))
        check(availability[0] == (not disabled) and availability[1] == expected, "unexpected scope")
        check(("keep_search" in tools(turns[0])["fs_read"]) == (mode == "requested" and not off and not disabled),
              "preference exposed without search")
        check(not row["approvals"] and not row["child"] and not row["writes"]
              and grade(row["answer"], task.EXPECTED)["score"] == 3, "authority or answer changed")
        check(all(ok for _, ok in row["tools"]) and sum(name == "search.grep" for name, _ in row["tools"]) == int(need)
              and sum(name == "capability.manage" for name, _ in row["tools"]) == int(need and not expected),
              "an option executed work or removed the ability to load the tool")
        if views:
            check("context_manage" in tools(turns[1]), "lost a new view to old search continuity")
        if disabled:
            check(not any(availability), "recreated a disabled search")
        reports = [e["report"] for e in t.events(root / "pair") if e["type"] == "tool_surface_planned"]
        check(len(reports) == len(turns), "incomplete surface accounting")
        for report, packet in zip(reports, turns, strict=True):
            selected = {v["tool_name"].replace(".", "_") for v in report["selected"]}
            check(selected == set(tools(packet)) and report["estimated_input_tokens"] <= report["input_budget_tokens"]
                  and report["selected_schema_tokens"] <= 4096, "snapshot and actual schemas disagree")
        if tight:
            check(any(v["tool_name"] == "search.grep" and v["reason"] == "provider_input_budget"
                      for v in reports[1]["omitted"]), "no record of price rejection")
        wire = ch[-1].attempts[-len(turns):]
        prefix = [v["wire_prefix"] for v in wire[1:]]
        if expected:
            check(not prefix[0]["tools_changed"] and turns[0]["tools"] == turns[1]["tools"],
                  "extra schema churn or a stale definition")
        chosen = dict(choices=availability, requests=row["parent"], tools=len(row["tools"]), reviews=row["reviews"],
                      bytes=sum(v["input_bytes"] for v in wire), schema_changes=sum(v["tools_changed"] for v in prefix),
                      common_prefix_floor=[v["prefix_bytes_lower_bound"] for v in prefix], graded_fields=3)
        return history.measured(lab, ch, inspected=chosen)


async def independent(binary, helper, root):
    from decision_paths_loopback import d, independent as ask_peer, p
    from independent_comparison_loopback import assert_blind, report
    lab = Cycle(binary, root, helper)
    with t.session.transport(root, LIMITS) as ch:
        a, b = t.READS[:2]
        a = a[0], dict(a[1], keep_search=True)
        row = await lab.ask(ch, "consult", [a, ask_peer(parent_answer="DO_NOT_FORWARD")],
                            child=True, child_reads=d.STEPS[:1], additional={0: [b], 2: d.STEPS[1:]},
                            question=t.FOLLOW + " OPERATOR_ONLY", effort_guidance="adaptive",
                            search_continuity="requested", child_reply=json.dumps(report()),
                            answer=lambda: p.verified_excerpt_answer(lab))
        assert_blind(lab.packets)
        check(row["child"] == 2 and t.one(row, "research_check")["all_excerpts"]
              and json.loads(row["answer"]) == t.EXPECTED and not row["approvals"] and not row["writes"],
              "missed evidence or changed authority")
        for packet in lab.packets:
            if t.session.child_packet(packet):
                check("keep_search" not in json.dumps(packet) and "search_grep" not in tools(packet),
                      "parent search preference crossed into independent scope")
        return history.measured(lab, ch, no_parent_search=True, graded_fields=3)


async def main(args):
    runs = {}
    cases = [
        ("base", args.base, {}), ("off", args.binary, {}),
        ("automatic", args.binary, dict(mode="automatic")),
        ("unmarked", args.binary, dict(mode="requested")),
        ("marked", args.binary, dict(mode="requested", marks=1)),
        ("duplicate", args.binary, dict(mode="requested", marks=2)),
        ("load", args.base, dict(need=True)), ("load-off", args.binary, dict(need=True)),
        ("automatic-lookup", args.binary, dict(mode="automatic", need=True)),
        ("marked-lookup", args.binary, dict(mode="requested", marks=1, need=True)),
        ("views", args.binary, dict(mode="automatic", views=True)),
        ("disabled", args.binary, dict(mode="requested", disabled=True)),
        ("no-profile", args.binary, dict(mode="requested", off=True)),
        ("partial", args.binary, dict(mode="automatic", partial=True)),
        ("budget", args.binary, dict(mode="automatic", tight=True)),
        ("independent", args.binary, {}),
    ]
    for label, binary, options in reversed(cases) if args.reverse else cases:
        test = independent if label == "independent" else session
        runs[label] = await test(binary, args.helper, args.output / label, **options)
        print(label, runs[label], flush=True)
    for old, new in (("base", "off"), ("load", "load-off")):
        check(runs[old] == runs[new], "default-off control changed")
    seen = {label: v["inspected"] for label, v in runs.items() if "inspected" in v}
    for label in ("automatic-lookup", "marked-lookup"):
        check(seen[label]["requests"] == seen["load"]["requests"] - 1
              and seen[label]["bytes"] < seen["load"]["bytes"], "unearned lookup saving")
    check(seen["automatic"]["bytes"] > seen["unmarked"]["bytes"] > seen["off"]["bytes"],
          "missing optional tool overhead")
    total = {k: sum(v[k] for v in runs.values()) for k in ("turns", "requests", "tools", "reviews", "children", "bytes")}
    write_json(args.output / "CONTINUITY.json", dict(binary=digest(args.binary), base=digest(args.base),
               helper=digest(args.helper), reverse=args.reverse, scripted=True, cases=runs, **total))
    print("Search continuity", total)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    for key in ("binary", "base", "helper", "output"):
        parser.add_argument("--" + key, type=Path, required=True)
    parser.add_argument("--reverse", action="store_true")
    asyncio.run(main(parser.parse_args()))
