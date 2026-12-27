"""Equal-budget scripted decisions against agent-session. No external service."""

import argparse
import asyncio
from copy import deepcopy
import json
from pathlib import Path
import re

from continuation_behavior_trial import check, digest, write_json
from decision_paths_loopback import j, t
from selection_transfer_loopback import marked
from selection_outcomes import summarize


def seed(project):
    t.seed(project)
    (project / "many.py").write_bytes(b"# short\n" * 62)
    (project / "broad.py").write_bytes(b"# x\n" + b"#" + b"w" * 4020 + b"\n")


def timeout_shown(req):
    return any(re.search(r"^ *5 \| +timeout = [0-9]+$", msg.get("content") or "", re.MULTILINE)
               for msg in req["messages"] if msg["role"] == "tool")


def check_receipts(trace):
    first = next(i for i, v in enumerate(trace) if v["type"] == "context_consumed")
    check(summarize(trace[:first])["unconsumed_dispatches"] == 1, "send credited without receipt")
    forged = deepcopy(trace[:first + 1])
    forged[-1]["ack"]["model_round"] += 1
    for invalid in [forged, trace[:first + 1] + [trace[first]]]:
        try:
            summarize(invalid)
        except ValueError:
            continue
        raise AssertionError("accepted an altered or repeated receipt")


async def exercise(binary, root, base):
    lab = j.Lab(binary, root, seed)
    wide = ("fs_read", dict(path=t.PATHS[0], start_line=3, end_line=5))
    first = marked(0, "3-4")
    sequence = [first, t.READS[1], wide, t.READS[3]]
    rows = {}

    async def run(name, steps, **options):
        drafts = []

        def answer():
            # No earlier messages, handoff, hidden truth or instructions
            # may supply the absent line, even on the review request.
            present = timeout_shown(lab.latest)
            drafts.append(present)
            return t.current_answer(lab.latest) if present else "Insufficient source lines."

        r = await lab.run(name, steps, answer=answer, cap={"max_requests": 8}, **options)
        trace = list(t.events(lab.root / name))
        counts = summarize(trace)
        check(counts["parent_receipts"] == r["parent"] and not counts["unconsumed_dispatches"],
              "dispatch/receipt mismatch")
        check(counts["completed_turns"] == 1 and not r["writes"] and not r["approvals"], "unexpected effect")
        correct = r["answer"] == "Insufficient source lines." or json.loads(r["answer"]) == t.EXPECTED
        check(correct, "wrong extraction")
        packet_flags = [timeout_shown(q) for q in lab.packets]
        rows[name] = dict(counts, timeout_visible=packet_flags, drafts_supported=drafts,
                          extracted=r["answer"] != "Insufficient source lines.", bytes=r["request_bytes"],
                          tool_bytes=sum(s["tool_bytes"] for s in r["surface"]))
        if name == "fixed":
            check_receipts(trace)
        return rows[name]

    for key, follow in [("fixed", []), ("conditional", [lambda _: None if timeout_shown(lab.latest) else wide])]:
        row = await run(key, sequence + follow)
        extra = int(base and bool(follow))
        check(row["parent_receipts"] == 6 + extra and row["native_reads"] == 4 + extra, "read or decision drift")
        check(row["reviews"] == 1 and row["read_beyond_selection"] == 1 + extra
              and row["later_wider_opportunities"] == 2 and row["later_wider_visible"] == (0 if base else 2),
              "unexpected wider result lifetime")
        check(row["drafts_supported"] == [not base or bool(extra), not base]
              and row["extracted"] == (not base), "wrong draft / delivery basis")
    if not base:
        old = await run("legacy", sequence, mode="adaptive")
        check(old["later_wider_visible"] == 0, "new behavior leaked into another mode")
        expired = await run("expires", sequence + t.READS[2:])
        check(expired["timeout_visible"][3:] == [True, True, True, False, False], "unbounded promotion")
        same = ("fs_read", dict(wide[1], end_line=4))
        repeat = await run("visible", [first, t.READS[1], same, t.READS[3]])
        check(repeat["read_while_visible"] == 1 and not repeat["read_beyond_selection"], "wrong reread class")
        cited = await run("cited", [marked(0, "3-5"), j.close(lab)], additional={0: [marked(1, "4-5")]})
        check(cited["cited_selection_calls"] == 2 and not cited["reviews"], "selection vs accepted citations")
        batch = await run("batch", sequence, additional={2: [t.READS[2]]})
        check(batch["later_wider_visible"] == 0, "attributed an ambiguous batch to a gap")
        for name, path in [("bytes", "broad.py"), ("lines", "many.py")]:
            read = ("fs_read", dict(path=path))
            # Three lines in a sibling file make 61+3 fit but 62+3 fail.
            pick = ("fs_read", dict(path=path, keep_lines=["1" if name == "bytes" else "1-61"]))
            row = await run(name, [pick, t.READS[1], read, t.READS[3]], additional={0: [marked(0, "3-5")]})
            check(row["line_selections"] == 1 and row["wider_results_seen"] == 1
                  and not row["later_wider_visible"], "exceeded combined " + name)
        for name, pick in [("clear", ("fs_read", dict(path=t.PATHS[2], keep_lines=[]))),
                           ("replace", marked(1, "4-5"))]:
            row = await run(name, sequence[:3] + [pick, t.READS[3]])
            check(not row["later_wider_opportunities"] and row["line_selections"] + row["clears_or_switches"] == 2,
                  "followed a stale preference")
    return dict(sha256=digest(binary), cases=rows)


async def main(args):
    args.output.mkdir(parents=True)
    result = {}
    if args.base:
        result["base"] = await exercise(args.base, args.output / "base", True)
    result["binary"] = await exercise(args.binary, args.output / "binary", False)
    write_json(args.output / "CONTROL.json", result)
    print("Verified", {k: len(v["cases"]) for k, v in result.items()})


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", required=True, type=Path)
    parser.add_argument("--base", type=Path)
    parser.add_argument("--output", required=True, type=Path)
    asyncio.run(main(parser.parse_args()))
