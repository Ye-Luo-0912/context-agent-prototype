"""Compare actual consumed file coverage, explicit revisions and excess input. Offline."""

import argparse
import asyncio
import json
from pathlib import Path

from continuation_behavior_trial import check, digest, write_json
from decision_paths_loopback import j, t
from selection_outcomes import summarize
from selection_transfer_loopback import marked


def seed(project):
    t.seed(project)
    for path in t.PATHS[:2]:
        pad = "".join(f"# spare {n:02d} " + "d" * 63 + "\n" for n in range(32))
        (project / path).write_bytes((t.FILES[path] + pad).encode())


def revise(i, lines, **args):
    return "fs_read", dict(path=t.PATHS[i], keep_lines=["revise", lines], **args)


def contains(windows, path, first, last):
    return any(w["complete"] and w["path"] == path and w.get("revision")
               and w["start_line"] <= first <= last <= w["end_line"] for w in windows)


def evidence(req):
    only = []
    for m in req["messages"]:
        text = m.get("content") or ""
        if m["role"] != "tool" or not text.startswith("file="):
            continue
        only.append(text)
    return ["timeout = 47" in "\n".join(only), 'return "cobalt"' in "\n".join(only)]


async def run(binary, root, before):
    lab = j.Lab(binary, root, seed)
    records = {}
    a, b, c, d = t.READS
    x, y = [("fs_read", r) for r in t.RANGES]
    first = marked(0, "3-4")
    both = {0: [marked(1, "4")]}
    half = {0: [marked(1, "4-5")]}

    async def inspect(name, steps, *, extra=None, mode="deliberate"):
        def ans():
            return t.current_answer(lab.latest) if all(evidence(lab.latest)) else "Insufficient excerpts."

        r = await lab.run(name, steps, additional=extra or {}, answer=ans, mode=mode, cap={"max_requests": 12})
        events = list(t.events(root / name))
        windows = [v["ack"]["file_body_windows"] for v in events if v["type"] == "context_consumed"]
        facts = summarize(events)
        flags = [evidence(q) for q in lab.packets]
        for shown, exposed in zip(windows, flags, strict=True):
            check(exposed == [contains(shown, path, 5, 5) for path in t.PATHS[:2]], "receipt/body mismatch")
        check(r["parent"] == len(windows) == len(steps) + 2 and r["reviews"] == 1, "extra decision")
        check(not r["writes"] and not r["approvals"] and facts["completed_turns"] == 1, "unexpected effect")
        selected = lab.statuses(name)
        correct = r["answer"] != "Insufficient excerpts."
        if correct:
            check(json.loads(r["answer"]) == t.EXPECTED, "current extraction incorrect")
        records[name] = dict(answer_supported=correct, coverage=flags, packets=r["parent"],
                             bytes=r["request_bytes"], tools=sum(s["tool_bytes"] for s in r["surface"]),
                             statuses=selected, reads=facts["native_reads"], reviews=r["reviews"])
        return windows, selected

    for name, steps, added in [
        ("pair", [first, c, x, y], both),
        ("reverse", [first, c, y, x], both),
        ("focus", [first, b, a, x, d], {}),
        ("revise", [first, c, revise(0, "this", start_line=3, end_line=5), d], half),
    ]:
        pages, status = await inspect(name, steps, extra=added)
        check(records[name]["answer_supported"] != before, "final window: " + name)
        if name == "focus":
            check(contains(pages[-2], t.PATHS[0], 1, 38) == before, "broad copy retained after narrowing")
        if name == "revise":
            check(status[3].get("revised_files", 0) == int(not before), "wrong explicit revision")
            if not before:
                check(status[3].get("carried_files") == 1, "lost the other preference")
    if before:
        return dict(sha256=digest(binary), cases=records)

    late, _ = await inspect("expires", [first, c, x, y, d, c], extra=both)
    check(not any(contains(late[-1], path, 5, 5) for path in t.PATHS[:2]), "old repair stayed live")
    release, _ = await inspect("narrow-again", [first, b, a, ("fs_read", dict(x[1], end_line=4)), d])
    check(not contains(release[-2], t.PATHS[0], 5, 5), "original range did not supersede larger page")
    limited, _ = await inspect("sum-lines", [first, c, a, b], extra=both)
    check(not contains(limited[-1], t.PATHS[0], 1, 38) and contains(limited[-1], t.PATHS[1], 1, 37),
          "two individually small pages bypassed joint bound")
    merged, results = await inspect("edit-pair", [first, c, revise(0, "3-5"), d],
                                    extra={**both, 2: [revise(1, "4-5")]})
    check(results[3].get("pending_batch") and results[4].get("revised_files") == 2
          and all(contains(merged[-1], p, 5, 5) for p in t.PATHS[:2]), "edit was not atomic")
    for name, op, siblings, mode in [
        ("missing", revise(2, "1"), [], "deliberate"),
        ("outside-page", revise(0, "3-5", start_line=3, end_line=4), [], "deliberate"),
        ("bad-sibling", revise(0, "3-5"), [revise(1, "4-500")], "deliberate"),
        ("unmarked", revise(0, "3-5"), [b], "deliberate"),
        ("duplicate", revise(0, "3-5"), [revise(0, "3")], "deliberate"),
        ("mixed", revise(0, "3-5"), [marked(1, "4-5")], "deliberate"),
        ("over-budget", revise(0, "this"), [revise(1, "this")], "deliberate"),
        ("legacy", revise(0, "3-5"), [], "adaptive"),
    ]:
        frames, states = await inspect(name, [first, c, op, d], extra={**both, 2: siblings}, mode=mode)
        check(not any(s.get("applied") for s in states[3:-1]), "accepted " + name)
        check(contains(frames[-1], t.PATHS[0], 3, 4) and not contains(frames[-1], t.PATHS[0], 5, 5)
              and contains(frames[-1], t.PATHS[1], 4, 4), "lost original view: " + name)
    return dict(sha256=digest(binary), cases=records)


async def main(args):
    args.output.mkdir(parents=True)
    out = {}
    if args.base:
        out["base"] = await run(args.base, args.output / "base", True)
    out["binary"] = await run(args.binary, args.output / "binary", False)
    if args.base:
        check(out["binary"]["cases"]["focus"]["bytes"] < out["base"]["cases"]["focus"]["bytes"],
              "no benefit for the padded example")
    write_json(args.output / "CONTROL.json", out)
    print("Verified", {key: len(r["cases"]) for key, r in out.items()})


if __name__ == "__main__":
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("--binary", type=Path, required=True)
    cli.add_argument("--base", type=Path)
    cli.add_argument("--output", type=Path, required=True)
    asyncio.run(main(cli.parse_args()))
