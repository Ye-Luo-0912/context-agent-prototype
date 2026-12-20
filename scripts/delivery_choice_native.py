"""Cold handoff controls for versioned statements, optional delegation and project learning."""

import argparse
import asyncio
import json
from pathlib import Path
from unittest.mock import patch

import independent_judgment_native as h
from decision_basis_native import (
    ARCHIVE,
    OUTPUT,
    SUBJECT,
    digest,
    get,
    load_json,
    notes,
    put,
    tools_done,
    write_json,
)

RECEIPTS = "FOCUS_AGENT_DELIVERY_RECEIPTS"
REVIEW = "review_decision"


async def run(
    binary,
    folder,
    files,
    question,
    prefix,
    forward,
    *,
    mode="choice",
    receipts=True,
    memory=False,
    decisions=6,
    observe=None,
    relay=None,
):
    original = h.native.configure

    def configured(path, total):
        original(path, total)
        cfg = load_json(path)
        if receipts:
            cfg["environment"][RECEIPTS] = "1"
        if memory:
            cfg["environment"]["FOCUS_AGENT_PROJECT_RECALL"] = "1"
            cfg["project_memory_write"] = True
        write_json(path, cfg)

    with patch.object(h.native, "configure", configured):
        return await h.exercise(
            binary,
            folder,
            files,
            question,
            mode,
            prefix,
            forward,
            decisions=decisions,
            observe=observe,
            relay=relay,
        )


def field(q):
    return next(
        (
            s["function"]["parameters"]["properties"].get(REVIEW)
            for s in q.get("tools", [])
            if s["function"]["name"] == "fs_write"
        ),
        None,
    )


def receipts(q):
    values = notes(q, "delivery_receipts")
    assert all(
        m["role"] == "user" and len(m["content"].encode()) <= 640 for m in values
    )
    return json.loads(values[0]["content"]) if values else []


async def probe(binary, folder, case):
    files = h.fixture()
    draft = "Decision: defer.\nReason: status missing.\n"
    action = put(OUTPUT, draft)
    if case in (
        "shared",
        "blind",
        "budget",
        "off",
        "early",
        "multiple",
        "unknown",
        "unlinked",
    ):
        action[1][REVIEW] = {"blind": "blind", "unknown": "maybe"}.get(case, "shared")
    if case == "unlinked":
        files[SUBJECT] = "Single W08 order.\n"
    prefix = [[get(SUBJECT)], [get(h.RULE), get(h.DATA)], [action]]
    if case == "multiple":
        prefix[-1].append(put(ARCHIVE, "Revised notes.\n"))
    if case in ("copy", "removed"):
        files["copy.md"] = files[OUTPUT]
        prefix[1].append(get("copy.md"))

    def observe(i, project):
        if case == "removed" and i == 3:
            (project / "copy.md").unlink()

    seen = []

    def forward(_, q):
        if h.child(q):
            return h.reply(
                json.dumps(
                    {
                        "result": "finding",
                        "finding": "Use the general rule.",
                        "citations": [{"path": h.RULE, "line": 1}],
                        "limits": [],
                    }
                )
            )
        seen.append(q)
        if case in ("copy", "removed", "no-copy"):
            return h.reply("Both original drafts were kept intact.")
        if case == "refuse" or (case == "correct" and len(seen) == 1):
            return h.reply("I updated dispatch.md (Decision=release).")
        if case == "correct":
            return h.reply("I updated dispatch.md (Decision=defer).")
        if case == "negated":
            return h.reply("Both original drafts were not kept intact.")
        return h.reply("The decision has been recorded.")

    limit = {"budget": 5, "early": 8}.get(case, 6)
    wire, turn = await run(
        binary,
        folder,
        files,
        h.GOAL,
        prefix,
        forward,
        mode="solo" if case == "off" else "choice",
        decisions=limit,
        observe=observe,
        memory=case == "learning",
    )
    assert bool(field(wire[2])) == (case != "off"), case
    if case != "off":
        assert all(
            field(q) == field(wire[2])
            for q in wire
            if any(x["function"]["name"] == "fs_write" for x in q.get("tools", []))
        ), case
    child = [q for q in wire if h.child(q)]
    assert len(child) == int(case in ("blind", "shared", "early")), (case, len(child))
    if child:
        data = json.loads(child[0]["messages"][1]["content"])
        assert data.get("proposal") == (None if case == "blind" else draft)
        assert h.handoffs(seen[0])[0]["recipe_id"] == "review.decision." + (
            "blind" if case == "blind" else "shared"
        )
    info = receipts(seen[0])
    if case == "unknown":
        assert (
            not info
            and (folder / "project" / OUTPUT).read_bytes() == files[OUTPUT].encode()
        )
        assert any(
            not o["ok"] and o["tool_name"] == "fs.write" for o in tools_done(turn)
        )
    elif case != "multiple":
        assert (
            info[0]["path"] == OUTPUT
            and info[0]["write"] == "call-late-2"
            and info[0]["previous_version"] == "replaced"
        )
        assert info[0]["opening"] == "Decision: defer." and info[0][
            "readback"
        ].startswith("runtime-refresh-")
    if case == "copy":
        assert info[0]["prior_copy_observed"] == "copy.md"
    if case == "learning":
        functions = {t["function"]["name"] for t in seen[0].get("tools", [])}
        assert {"project_memory", "task_notes"} <= functions and info[0][
            "optional_project_learning"
        ], functions
        assert all(
            o["tool_name"] not in ("project.memory", "task.notes")
            for o in tools_done(turn)
        )
    if case == "correct":
        assert len(seen) == 2 and "unconfirmed_output_field" in str(seen[1])
    delivered = any(e["event"]["type"] == "assistant_message" for e in turn["events"])
    assert delivered == (case not in ("no-copy", "removed", "refuse")), (
        case,
        turn["code"],
        len(seen),
    )
    if case not in ("multiple",):
        assert len([o for o in tools_done(turn) if o["tool_name"] == "fs.write"]) == 1
    return {
        "child": len(child),
        "delivered": delivered,
        "parent_after_write": len(seen),
    }


async def main(args):
    binary = args.binary.resolve(strict=True)
    root = args.work.resolve()
    root.mkdir()
    data = {"binary": digest(binary), "cases": {}}
    for case in (
        "skip",
        "blind",
        "shared",
        "early",
        "off",
        "budget",
        "unlinked",
        "unknown",
        "multiple",
        "correct",
        "refuse",
        "copy",
        "removed",
        "no-copy",
        "negated",
        "learning",
    ):
        row = await probe(binary, root / case, case)
        data["cases"][case] = row
        print(case, row, flush=True)
        write_json(root / "summary.json", data)


if __name__ == "__main__":
    p = argparse.ArgumentParser()
    p.add_argument("--binary", type=Path, required=True)
    p.add_argument("--work", type=Path, required=True)
    asyncio.run(main(p.parse_args()))
