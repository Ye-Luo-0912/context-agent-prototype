"""Reproduce the two live counterexamples on the measured and corrected binaries, locally."""

import argparse
import asyncio
import json
from pathlib import Path

from replay import HERE, LOCAL, UNCHANGED, actions, answers, handoff, p, put, t


async def edit(binary, root, mode):
    files, prefix = handoff.prepare("saved")
    tag = next(
        s["tag"]
        for s in p.load_json(HERE / "usage.json")["sessions"]
        if s["case"] == "saved" and s["arm"] == "after"
    )
    recorded = next(
        s["answer"] for s in p.load_json(HERE / "masked.json") if s["tag"] == tag
    )
    assert "两份草稿均未改动" in recorded
    wire = []

    def reply(_, q):
        wire.append(q)
        return p.simulate(
            len(wire), answer=recorded if len(wire) == 1 else UNCHANGED + LOCAL
        )

    with handoff.feature(True):
        _, result = await t.run(
            binary,
            root,
            files,
            p.LEARN,
            prefix,
            reply,
            mode="solo",
            memory=True,
            decisions=7 if mode == "repair" else 6,
        )
    assert sum(o["tool_name"] == "fs.write" for o in p.tools_done(result)) == 1
    assert (root / "project" / p.OUTPUT).read_bytes() == handoff.DRAFT.encode()
    assert (root / "project" / p.ARCHIVE).read_bytes() == files[p.ARCHIVE].encode()
    assert (
        answers(result)
        == {"measured": [recorded], "corrected": [], "repair": [UNCHANGED + LOCAL]}[
            mode
        ]
    )
    if mode == "repair":
        assert len(wire) == 2 and "draft_was_replaced" in str(wire[1])
    return {"delivered": bool(answers(result)), "responses": len(wire), "writes": 1}


async def length(binary, root, corrected):
    _, over = p.load_json(HERE / "prior-attempts.json")
    steps = [
        put(handoff.CLAIM, 0, "tenant-balance"),
        ("task_notes", over),
        ("task_notes", dict(over, expected_revision=1)),
        put("A shorter claim.", 1, "tenant-balance"),
    ]
    qs, outputs = await actions(binary, root, steps)
    assert [o["ok"] for o in outputs] == [True, False, False, True]
    assert outputs[-1]["metadata"]["revision"] == 2
    feedback = json.loads(
        outputs[2]["model_content"].removeprefix("argument_schema_repair: ")
    )
    assert (
        feedback["characters"] == 420
        and feedback["over_by"] == 20
        and feedback["current_task_revision"] == 1
    )
    assert ("same_text" in feedback) == corrected
    assert outputs[2]["model_content"] in [
        m.get("content") for m in qs[2]["messages"] if m["role"] == "tool"
    ]
    if corrected:
        assert (
            feedback["expected_revision_added"]
            and feedback["same_text"]
            and not feedback["same_arguments"]
        )
    return feedback


async def main(args):
    if not __debug__:
        raise ValueError("enable assertions")
    root = args.work.resolve()
    root.mkdir()
    data = {}
    for arm in ("measured", "corrected"):
        binary = getattr(args, arm).resolve(strict=True)
        row = {
            "binary": p.digest(binary),
            "edit": await edit(binary, root / arm, arm),
            "length": await length(
                binary, root / ("length-" + arm), arm == "corrected"
            ),
        }
        if arm == "corrected":
            row["repair"] = await edit(binary, root / "repair", "repair")
        data[arm] = row
        print(arm, row, flush=True)
        p.write_json(root / "summary.json", data)


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    for arg in ("measured", "corrected", "work"):
        parser.add_argument("--" + arg, type=Path, required=True)
    asyncio.run(main(parser.parse_args()))
