"""Synthetic checks for missed search, guide and independent review opportunities.

Use local responders only. The earlier binary is the one used for the
adoption trial. No original model response is replayed.
"""

import argparse
import asyncio
import json
from pathlib import Path

from continuation_behavior_trial import check, digest, write_json
from decision_paths_loopback import a, d, independent, j, mark, p, seed_crowded, summary, t
from discovery_recovery_loopback import partial_answer
from selection_transfer_loopback import marked


async def callers(exe, root, before):
    lab = j.Lab(exe, root)
    ask = marked(0, "3-5")
    picked = []

    def next_source(_driver, n, body):
        request = json.loads(body)
        hints = a.cards(request)
        calls = []
        if n == 1:
            calls = [ask]
        elif n == 2 and (lookup := hints.get("source_lookup")):
            check(lookup["find_source"] == {"pattern": a.SYMBOL, "literal": True}, "derived query")
            calls = [(lookup["tool"], lookup["find_source"])]
        elif n == 3 and (options := hints.get("evidence_pace", {}).get("choose")):
            gap = next(item for item in options if item["path"] == t.PATHS[1])
            calls = [(hints["evidence_pace"]["tool"], gap)]
            picked.append(gap["path"])
        elif n in (2, 3):
            calls = [("capability_manage", {"op": "search", "query": "harbor events"})] if n == 2 else [t.READS[0]]
        text = None if calls else (t.current_answer(request) if picked else partial_answer(request))
        return p.script_response(calls, n, text)

    row = await lab.run("follow", [], delegate=next_source, cap={"max_requests": 4})
    mark(row, dict(t.EXPECTED, alert=None) if before else t.EXPECTED)
    check(row["parent"] == 4 and not p.names(lab.packets[-1]), "lost reserved answer")
    check(("search_grep" in p.names(lab.packets[1])) != before, "wrong follow-up surface")
    if not before:
        for name, steps, extra in [
            ("one-slot", [ask], {"cap": {"max_requests": 3}}),
            ("old-mode", [ask], {"mode": "adaptive"}),
            ("disabled", [ask], {"no_grep": True}),
            ("ordinary", [t.READS[0]], {}),
            ("cleared", [("fs_read", {"path": t.PATHS[0], "keep_lines": []})], {}),
            ("no-name", [ask], {"question": "Read these event defaults. Inspect only."}),
            ("bad-range", [marked(0, "88")], {}),
            ("already-paired", [ask], {"additional": {0: [marked(1, "4-5")]}}),
        ]:
            await lab.run(name, steps, **extra)
            check("source_lookup" not in a.cards(lab.packets[1]), "spurious search offer: " + name)
    return {k: summary(v) for k, v in lab.rows.items()}


async def discovery(exe, root, before):
    lab = j.Lab(exe, root, seed_crowded)
    await d.seed(lab)
    ask = ("search_grep", {"pattern": a.SYMBOL, "limit": 100})
    current = await lab.run("current", [ask])
    check(bool(t.cards(current, "guide_choice")) != before, "plain identifier search ignored")
    (lab.project / t.PATHS[0]).write_bytes(t.FILES[t.PATHS[0]].replace("quartz", "copper").encode())

    def lookup(notes):
        card = notes.get("guide_refresh")
        if not card:
            return None
        check("guide_choice" not in notes and card["different_at_search"] == 1
              and card["matching_files"] == 8 and card["guide_files"] == 2, "current guide misreported")
        check(not any(term in json.dumps(card) for term in ["start_line", "end_line", "quartz", "copper"]),
              "looked up old content without a request")
        return card["lookup_tool"], card["lookup"]

    steps = [ask, lookup]
    added = {}
    if not before:
        steps += [marked(0, "3-5")]
        added[2] = [marked(1, "4-5")]
    row = await lab.run("stale", steps, additional=added, cap={"max_requests": 6})
    check(not t.cards(row, "source_guide") and not row["writes"], "implicitly saved or used stale data")
    check(bool(t.cards(row, "guide_refresh")) != before and row["maintenance"] == int(not before),
          "wrong stale discovery path")
    if not before:
        check(row["renewals"] == ["renewed_guide"], "fresh revision unavailable")
        for name, args, cap in [
            ("explicit-regex", dict(ask[1], literal=False), 6),
            ("truncated", dict(ask[1], limit=1), 6),
            ("scoped", dict(ask[1], path="harbor"), 6),
            ("too-late", ask[1], 4),
            ("wrong-symbol", dict(ask[1], pattern="Route"), 6),
        ]:
            r = await lab.run(name, [("search_grep", args)], cap={"max_requests": cap})
            check(not t.cards(r, "guide_refresh") and not t.cards(r, "guide_choice"), "wrong scope: " + name)
    return {k: summary(v) for k, v in lab.rows.items()}


def invalid():
    # Two independent defects: a four-line interval and gaps_only.
    return independent(
        gaps_only=True, parent_answer="PROVISIONAL_PARENT_ONLY",
        review={"intent": "independent", "targets": [
            {"path": source, "start_line": 1, "end_line": 4} for source in t.PATHS[:2]
        ]},
    )


async def corrected(exe, root, before):
    lab = j.Lab(exe, root)
    report = json.dumps({"claims": d.VALID["claims"], "open": []})
    seen = []

    def reply(_driver, n, body):
        req = json.loads(body)
        notes = a.cards(req)
        text = None
        calls = []
        if n == 1:
            calls = t.READS[:2]
        elif n == 2:
            calls = [invalid()]
        elif n == 3:
            scope = notes["research_scope"]
            repaired = "end_line <= start_line + 2" in scope.get("guidance", "")
            check(repaired != before and "PROVISIONAL_PARENT_ONLY" not in json.dumps(scope), "unsafe hint")
            if repaired:
                calls = [independent(parent_answer="REVISED_PROVISIONAL")]
            seen.append(repaired)
        elif "research_read" in p.names(req):
            check("PROVISIONAL" not in json.dumps(req), "earlier opinion escaped")
            if n == 4:
                calls = d.STEPS
            else:
                text = report
        if not calls and text is None:
            text = p.verified_excerpt_answer(lab)
        return p.script_response(calls, n, text)

    r = await lab.run("repair", [], child=True, child_reads=[], delegate=reply, cap={"max_requests": 7})
    mark(r)
    check(seen == [not before] and r["child"] == (0 if before else 2), "wrong child execution")
    check(not r["writes"] and not r["approvals"], "unexpected mutation")
    check(r["tools"][2] == ["research.request", False], "bad arguments executed")
    if not before:
        check(r["tools"][3] == ["research.request", True], "correction refused")
        check(t.one(r, "research_check")["all_excerpts"], "lost checked excerpts")
        check(len(t.cards(r, "research_comparison")) == 1, "missing single comparison")
    return summary(r)


async def skipped(exe, root, before, feedback=True):
    lab = j.Lab(exe, root)
    steps = []
    collect = d.request("collect", max_decisions=1, gaps=True)
    limitation = "No independent opinion was obtained. Only my own file reads are available."

    def respond(_driver, n, body):
        req = json.loads(body)
        status = a.cards(req).get("research_status", {})
        if n >= 5:
            check(status["reason"]["kind"] == "parent_pages_visible" and not status["findings_available"],
                  "a skipped collection became a check")
            if not before:
                check(status["child_decisions"] == 0, "phantom child debit")
        steps.append([n, len(p.names(req))])
        if n == 1:
            calls = t.READS[:2]
        elif n in (2, 3):
            calls = [invalid()]
        elif n == 4 or n == 6 or n == 7 and p.names(req) and feedback:
            calls = [collect]
        else:
            calls = []
        return p.script_response(calls, n, limitation if not calls else None)

    try:
        row = await lab.run("skip", [], child=True, child_reads=[], delegate=respond,
                            cap={"max_requests": 7}, feedback=feedback)
    except RuntimeError as error:
        if not before or str(error) != "missing delivery skip":
            raise
        row = None
    events = list(t.events(root / "skip"))
    stopped = [e for e in events if e["type"] == "research_stopped"]
    check(len(stopped) == 1 and stopped[0]["child_decisions"] == 0
          and stopped[0]["reason"]["kind"] == "parent_pages_visible", "expected no dispatch")
    check(len(steps) == 7 and bool(steps[-1][1]) == (before or not feedback), "unexpected final surface")
    check(not lab.messages("research_check") and not lab.messages("research_comparison"),
          "manufactured independent findings")
    if before:
        check(row is None and any(e["type"] == "turn_failed" and e["class"] == "run_budget" for e in events),
              "prior refusal was not budget exhaustion")
    else:
        check(row["answer"] == limitation and not row["child"] and not row["writes"], "lost limited reply")
    return dict(delivered=row is not None, surfaces=steps, child=0, feedback=feedback)


async def main(args):
    out = args.output.resolve()
    out.mkdir(parents=True)
    report = {}
    for name, exe in [("base", args.base), ("binary", args.binary)]:
        old = name == "base"
        cases = {}
        for key, test in [("callers", callers), ("discovery", discovery)]:
            cases.update({key + "/" + k: v for k, v in (await test(exe, out / name / key, old)).items()})
        cases["correction"] = await corrected(exe, out / name / "correction", old)
        cases["skipped"] = await skipped(exe, out / name / "skipped", old)
        if not old:
            cases["no-feedback"] = await skipped(exe, out / name / "no-feedback", old, False)
        report[name] = dict(sha256=digest(exe), cases=cases)
        write_json(out / "CONTROL.json", report)
    print("Verified", {k: len(v["cases"]) for k, v in report.items()})


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, required=True)
    parser.add_argument("--base", type=Path, required=True, help="Before the post-adoption repairs")
    parser.add_argument("--output", type=Path, required=True)
    asyncio.run(main(parser.parse_args()))
