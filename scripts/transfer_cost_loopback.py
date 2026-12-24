"""Compare a new investigation with three later read-only tasks offline.

The local actor operates on the actual workspace, note store and checkpoints.
Only the tool choices and extraction of answers are scripted.
"""

import argparse
import asyncio
import json
import re
from pathlib import Path

from continuation_behavior_trial import check, digest, write_json
from learning_loopback import cards, local_note, retain
from transfer_loopback import (
    EXPECTED,
    PATHS,
    PUBLISH,
    READS,
    SELECT,
    Lab,
    current_answer,
    next_read,
)

FOLLOW_UPS = [
    ("What are the normal event lane and the timeout in seconds?", ["lane", "timeout"]),
    ("Which lane receives an alert and which one receives a normal event?", ["alert", "lane"]),
    ("What are the alert lane and configured timeout in seconds?", ["alert", "timeout"]),
]


def from_search(lab, index, select=False, *, narrow=False):
    def read(_):
        matches = {}
        for msg in lab.latest["messages"]:
            body = msg.get("content") or ""
            if msg["role"] != "tool" or body.startswith("file="):
                continue
            for path, number in re.findall(
                r"^(harbor/[a-z_]+\.py):([0-9]+): .*\bHarborRoute\b", body, re.MULTILINE
            ):
                matches.setdefault(path, []).append(int(number))
        check(len(matches) == 2, "two actual source matches needed")
        path = list(matches)[index]
        args = {"path": path}
        if narrow:
            # Fixed search-only baseline. No access to a guide or its spans.
            hits = matches[path]
            args.update(start_line=min(hits), end_line=max(hits) + 2)
        if select:
            args["keep_lines"] = SELECT
        return "fs_read", args

    return read


def locations(lab):
    rows = {}
    for msg in lab.latest["messages"]:
        text = msg.get("content") or ""
        if msg["role"] != "tool" or not text.startswith("file="):
            continue
        file = json.JSONDecoder().raw_decode(text[5:])[0]
        if "class HarborRoute:" in text:
            rows["policy"] = file
        if "else HarborRoute.lane" in text:
            rows["consumer"] = file
    check(len(rows) == 2, "loss of the origin observations")
    return json.dumps(rows)


def summarize(case):
    return {
        "answer": json.loads(case["answer"]),
        "requests": case["parent"],
        "reads": len(case["direct_reads"]),
        "lines": case["numbered_lines"],
        "body_bytes": case["request_bytes"],
        "tools": [name for name, _ in case["tools"]],
        "project_memory_calls": sum(name == "project.memory" for name, _ in case["tools"]),
        "writes": case["writes"],
    }


async def arm(binary, folder, strategy, *, batch=False, extra_lines=0):
    lab = Lab(binary, folder)
    if extra_lines:
        for path in PATHS:
            with (lab.project / path).open("ab") as output:
                for i in range(extra_lines):
                    output.write(f'auxiliary_{i:03} = "sensor-{i:04}-audit"\n'.encode())

    def locate(notes):
        return "search_grep", notes["source_lookup"]["find_source"]

    discovery = [locate, from_search(lab, 0), from_search(lab, 1, select=True)]
    save = strategy == "guide"
    first = await lab.run(
        "origin",
        [*discovery, retain("routing"), PUBLISH] if save else discovery,
        question="Locate the policy and consumer of `HarborRoute` in harbor. Return the two paths in JSON under policy and consumer. Inspect only.",
        answer=lambda: locations(lab),
        publish=save,
    )
    check(
        cards(first, "lesson_candidate") and first["writes"] == int(save), "search prevented a valid choice"
    )
    check(json.loads(first["answer"]) == {"policy": PATHS[0], "consumer": PATHS[1]}, "invalid origin answer")
    if save:
        note = local_note(folder / "origin")
        check(
            [e["tool"] for e in note["evidence"]] == ["fs.read", "fs.read"]
            and first["tools"][-1] == ["project.memory", True]
            and ["project.memory", True] in first["approvals"]
            and all(key not in note["text"] for key in ("quartz", "cobalt", "47")),
            "search or earlier answers leaked into a guide",
        )

    # Keep the common first investigation fixed. Later tasks can issue
    # all reads together once their paths are known. Resolve them from
    # actual tool observations, including the later call in each batch.
    parallel = {1: []}

    def paired(notes):
        if strategy == "guide":
            wanted = notes["source_guide"]["not_in_request"]
            check(len(wanted) == 2, "guide must expose both actual ranges")
            requests = [("fs_read", r) for r in wanted]
        else:
            requests = [from_search(lab, i, narrow=strategy == "nearby")(notes) for i in range(2)]
        parallel[1] = requests[1:]
        return requests[0]

    if batch and strategy in ("search", "nearby", "guide"):
        steps = ["lookup" if save else locate, paired]
    elif strategy == "guide":
        steps = ["lookup", next_read, next_read]
    elif strategy in ("search", "nearby"):
        steps = [locate, *(from_search(lab, i, narrow=strategy == "nearby") for i in range(2))]
    elif strategy == "known":
        steps = READS[:2]
    else:
        steps = READS
    if batch and strategy in ("scan", "known"):
        parallel = {0: steps[1:]}
        steps = steps[:1]

    results = [summarize(first)]
    owners = {first["task"]}
    for n, (question, fields) in enumerate(FOLLOW_UPS, 1):

        def answer(keys=fields):
            observed = json.loads(current_answer(lab.latest))
            return json.dumps({k: observed[k] for k in keys})

        row = await lab.run(
            f"next-{n}",
            steps,
            answer=answer,
            additional=parallel if batch else None,
            question=f"Review the current harbor `HarborRoute` implementation. {question} Return JSON with {', '.join(fields)}. Inspect only.",
        )
        check(row["task"] not in owners and row["writes"] == 0, "expected independent read-only task")
        owners.add(row["task"])
        observed = summarize(row)
        check(observed["answer"] == {k: EXPECTED[k] for k in fields}, "incorrect answer")
        check(bool(cards(row, "source_guide")) == save, "unexpected guide exposure")
        check(len(row["direct_reads"]) == (4 if strategy == "scan" else 2), "unexpected file count")
        if save:
            check(not cards(row, "source_guide")[-1]["not_in_request"], "paired reads lost coverage")
        results.append(observed)
    totals = {k: sum(r[k] for r in results) for k in ("requests", "reads", "lines", "body_bytes", "writes")}
    return {"turns": results, "totals": totals, "sources": {p: digest(lab.project / p) for p in PATHS}}


async def main(args):
    program = args.binary.resolve(strict=True)
    root = args.output.resolve()
    root.mkdir(parents=True)
    data = {"binary": digest(program), "batch": args.batch, "extra_lines": args.extra_lines, "strategies": {}}
    for name in ("scan", "search", "nearby", "known", "guide"):
        grouped = await arm(program, root / name, name, batch=args.batch, extra_lines=args.extra_lines)
        if data["strategies"]:
            check(grouped["sources"] == data["strategies"]["scan"]["sources"], "strategy source drift")
        data["strategies"][name] = grouped
        print(name, grouped["totals"], flush=True)
        write_json(root / "COST.json", data)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--batch", action="store_true", help="Batch later reads in every strategy")
    parser.add_argument(
        "--extra-lines",
        type=int,
        choices=(0, 32),
        default=0,
        help="Append unrelated constants after the original lines in every file",
    )
    for flag in ("binary", "output"):
        parser.add_argument("--" + flag, required=True, type=Path)
    asyncio.run(main(parser.parse_args()))
