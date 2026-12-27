"""Read-only recovery from a bad path. Uses only native CLI and synthetic inputs."""

import argparse
import asyncio
import json
import os
from pathlib import Path

from continuation_behavior_trial import check, digest, write_json
from decision_adoption_trial import encode, secure
from decision_paths_loopback import a, d, j, mark, p, summary, t
from selection_transfer_loopback import marked

MARKER = "REFUSED_PATH_88209"
ABSOLUTE = f"/home/{MARKER}/missing"
BAD = ("search_grep", {"pattern": a.SYMBOL, "path": ABSOLUTE, "limit": 20})
LIST = ("task_notes", {"op": "list", "limit": 4})


def verify_paths(lab, tag, before):
    original = list(t.events(lab.root / tag))
    rejected = [e["call"] for e in original if e["type"] == "tool_started"
                and MARKER in e["call"]["arguments"].get("path", "")]
    check(len(rejected) == 1, "missing original call in the native audit")
    candidate = rejected[0]
    (out,) = [e["output"] for e in original if e["type"] == "tool_finished"
              and e["output"]["call_id"] == candidate["id"]]
    check(not out["ok"] and out["metadata"]["_runtime"]["failure_class"] == "invalid_request",
          "expected an invalid read-only request")
    if before:
        check(MARKER in out["model_content"] and any(MARKER in json.dumps(r) for r in lab.packets[1:]),
              "old behavior was not reproduced")
        return
    check(MARKER not in out["model_content"], "rejected destination in error text")
    for req in lab.packets:
        check(MARKER not in json.dumps(req), "guessed destination on a later request")
        secure(encode(req))
    replay = [c for m in lab.packets[1]["messages"] for c in m.get("tool_calls", [])
              if c["id"] == candidate["id"]]
    replies = [m for m in lab.packets[1]["messages"] if m.get("tool_call_id") == candidate["id"]]
    check(len(replay) == len(replies) == 1 and json.loads(replay[0]["function"]["arguments"]) == {},
          "broken call/result pair")
    check("workspace-relative" in replies[0]["content"], "no actionable path correction")


async def recovery(exe, root, before):
    lab = j.Lab(exe, root)
    await d.seed(lab)
    run = await lab.run("paired", [BAD], additional={0: [LIST]}, cap={"max_requests": 6})
    verify_paths(lab, "paired", before)
    check(run["tools"] == [["search.grep", False], ["task.notes", False]], "mixed status changed")
    if before:
        check(not t.cards(run, "guide_choice"), "old route unexpectedly available")
        return {"paired": summary(run)}
    guide = t.one(run, "guide_choice")
    check(guide["basis"] == "rejected_lookup" and guide["lookup"] == p.lead(run)["lookup"],
          "recovery derived a new publication from failed arguments")
    check(a.cards(lab.packets[1])["source_lookup"]["find_source"] == {"pattern": a.SYMBOL, "literal": True},
          "recovered search trusted the rejected path")

    reads = []

    def query(notes):
        ref = notes["guide_choice"]
        return ref["lookup_tool"], ref["lookup"]

    def use(notes):
        page = notes["source_guide"]
        paths = [(page["read_tool"], w) for w in page["not_in_request"]]
        check(len(paths) == 2, "wrong recheck set")
        reads.extend(paths[1:])
        return paths[0]

    result = await lab.run(
        "reverse", [LIST, query, use], additional={0: [BAD], 2: reads}, derive=True, cap={"max_requests": 6},
    )
    mark(result)
    verify_paths(lab, "reverse", False)
    check(len(result["hits"]) == 1 and not result["writes"], "lookup became a write")
    for label, action, extra in [
        ("read", ("fs_read", {"path": ABSOLUTE}), {}),
        ("directory", ("fs_list", {"path": ABSOLUTE}), {"question": p.QUESTION}),
        ("parent", ("search_grep", {"pattern": a.SYMBOL, "path": f"../{MARKER}"}), {}),
        ("limited", BAD, {"cap": {"max_requests": 3}}),
        ("one-success", BAD, {"additional": {0: [t.READS[0]]}}),
    ]:
        row = await lab.run(label, [action], **extra)
        verify_paths(lab, label, False)
        check(bool(t.cards(row, "guide_choice")) == (label == "parent"), "unexpected guide: " + label)
        if label == "one-success":
            check("quartz" in json.dumps(lab.packets[1]), "removed a successful sibling")
    if os.name == "nt":
        drive = ("search_grep", {"pattern": a.SYMBOL, "path": f"Q:\\Users\\{MARKER}"})
        await lab.run("drive", [drive])
        verify_paths(lab, "drive", False)
    return {k: summary(v) for k, v in lab.rows.items()}


async def stale(exe, root):
    lab = j.Lab(exe, root)
    path = lab.project / t.PATHS[0]
    body = path.read_bytes()

    def mutate(_):
        path.write_bytes(body.replace(b"quartz", b"copper"))
        return t.READS[2]

    def restore(_):
        path.write_bytes(body)
        return t.READS[0]

    try:
        result = await lab.run(
            "changed", [marked(0, "3-5"), mutate, marked(1, "4-5", True), restore],
            cap={"max_requests": 7},
        )
    finally:
        path.write_bytes(body)
    statuses = lab.statuses("changed")
    check(statuses[0]["applied"] and statuses[2].get("view_unchanged") and not result["writes"],
          "a changed original was silently carried")
    return summary(result)


async def main(args):
    out = args.output.resolve()
    out.mkdir(parents=True)
    data = {}
    if args.base:
        prior = await recovery(args.base, out / "base", True)
        data["base"] = {"sha256": digest(args.base), "cases": prior}
    current = await recovery(args.binary, out / "binary", False)
    current["change"] = await stale(args.binary, out / "change")
    data["binary"] = {"sha256": digest(args.binary), "cases": current}
    write_json(out / "CONTROL.json", data)
    print("Verified", {k: len(v["cases"]) for k, v in data.items()})


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, required=True)
    parser.add_argument("--base", type=Path)
    parser.add_argument("--output", type=Path, required=True)
    asyncio.run(main(parser.parse_args()))
