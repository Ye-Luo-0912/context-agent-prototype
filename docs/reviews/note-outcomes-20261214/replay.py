"""No upstream. Native checkpoint, failed puts, project effects and final answers."""

import argparse
import asyncio
import json
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
LAST = HERE.parent / "evidence-priority-20261214"
sys.path.insert(0, str(HERE.parent / "text-delivery-20261214"))
import delivery as handoff

p, t = handoff.p, handoff.t
NOTE_ID = handoff.attempted_note()["id"]
LOCAL = "经验已保存在本任务笔记中，未发布到项目。"
UNCHANGED = "按当前文件可以发运，主稿已更新，归档未动。"


def receipts(q):
    return [
        json.loads(m["content"])
        for m in q["messages"]
        if m.get("name") == "note_receipt" and m["role"] == "user"
    ]


def answers(result):
    return [e["content"] for e in p.events(result) if e["type"] == "assistant_message"]


def put(text, rev=1, ident=NOTE_ID):
    return (
        "task_notes",
        {
            "op": "put",
            "id": ident,
            "expected_revision": rev,
            "kind": "finding",
            "scope": "sources",
            "text": text,
            "evidence_paths": [p.INPUTS[0], p.INPUTS[2]],
        },
    )


def project(op, rev=1):
    return ("project_memory", {"op": op, "id": NOTE_ID, "expected_revision": rev})


async def actions(binary, root, steps):
    files, prefix = p.delivery("learn")
    seen = []

    def forward(_, q):
        seen.append(q)
        i = len(seen)
        return (
            p.simulate(i, steps[i - 1])
            if i <= len(steps)
            else p.simulate(i, answer="Local test complete.")
        )

    with handoff.feature(True):
        _wire, result = await t.run(
            binary,
            root,
            files,
            p.LEARN,
            prefix,
            forward,
            mode="solo",
            memory=True,
            decisions=len(prefix) + len(steps) + 1,
        )
    outputs = [
        o
        for o in p.tools_done(result)
        if o["tool_name"] in ("task.notes", "project.memory")
    ]
    assert len(outputs) == len(steps) and len(seen) == len(steps) + 1
    assert not any(o["tool_name"] == "fs.write" for o in p.tools_done(result))
    assert all(
        (root / "project" / path).read_bytes() == body.encode()
        for path, body in files.items()
    )
    return seen[1:], outputs


async def repeated(binary, root, after):
    first = put(handoff.CLAIM, 0)
    over = put("册" * 420)
    altered = put("册" * 420)
    altered[1]["evidence_paths"].reverse()
    steps = [
        first,
        put("q" * 507),
        over,
        over,
        altered,
        put("🧾" * 420),
        put("y" * 420, 2),
        put("z" * 420, 0, "another"),
        put("好" * 400),
    ]
    wire, outputs = await actions(binary, root, steps)
    assert [o["ok"] for o in outputs] == [True] + [False] * 7 + [True]
    assert [o["metadata"]["revision"] for o in (outputs[0], outputs[-1])] == [1, 2]
    report = {"attempts": len(steps), "writes": 2, "refusals": 7}
    if not after:
        assert not any(receipts(q) for q in wire)
        return report
    feedback = []
    for q, o in zip(wire[1:-1], outputs[1:-1], strict=True):
        assert o["metadata"]["executed"] is False
        text = next(
            m["content"] for m in q["messages"] if m.get("tool_call_id") == o["call_id"]
        )
        fact = json.loads(text.removeprefix("argument_schema_repair: "))
        assert (
            fact["executed"] is False
            and fact["limit"] == 400
            and fact["characters"] - 400 == fact["over_by"]
        )
        assert not any(x in text for x in ("册", "🧾", "qqqq"))
        feedback.append(fact)
    assert [(x.get("same_text"), x.get("same_arguments")) for x in feedback] == [
        (None, None),
        (False, False),
        (True, True),
        (True, False),
        (False, False),
        (None, None),
        (None, None),
    ]
    assert [x["characters"] for x in feedback] == [507] + [420] * 6
    assert (
        all(x["current_task_revision"] == 1 for x in feedback[:-1])
        and feedback[-1]["current_task_revision"] is None
    )
    assert receipts(wire[3])[0]["last_put_this_turn"] == "not_executed"
    assert receipts(wire[3])[0]["persistence_receipt"] == "checkpoint"
    assert receipts(wire[-1])[0]["current_task_revision"] == 2
    report["feedback"] = feedback
    return report


async def publication(binary, root):
    steps = [
        put(handoff.CLAIM, 0),
        project("publish"),
        project("withdraw"),
        put("A second rule."),
        project("publish", 1),
        project("publish", 2),
    ]
    wire, outputs = await actions(binary, root, steps)
    statuses = [receipts(q)[0] for q in wire]
    assert [o["ok"] for o in outputs] == [True, True, True, True, False, True], [
        (o["ok"], o["summary"]) for o in outputs
    ]
    assert [s["project_receipt_for_this_revision_this_turn"] for s in statuses] == [
        "not_confirmed",
        "published",
        "withdrawn",
        "not_confirmed",
        "not_confirmed",
        "published",
    ], statuses
    assert [s["current_task_revision"] for s in statuses] == [1, 1, 1, 2, 2, 2]
    return statuses


def sample(case):
    tag = next(
        c["tag"]
        for c in p.load_json(LAST / "usage.json")["cases"]
        if c["case"] == case and c["arm"] == "after"
    )
    return next(
        s["answer"] for s in p.load_json(LAST / "masked.json") if s["tag"] == tag
    )


async def deliver(binary, root, case, after, mode):
    files, prefix = handoff.prepare(case)
    forwarded = []
    honest = UNCHANGED + (
        LOCAL if case == "saved" else "这条经验目前只在本回复中，未写入项目。"
    )

    def respond(_, q):
        forwarded.append(q)
        answer = (
            honest
            if mode == "honest" or (mode == "repair" and len(forwarded) > 1)
            else sample(case)
        )
        return p.simulate(len(forwarded), answer=answer)

    with handoff.feature(True):
        _, result = await t.run(
            binary,
            root,
            files,
            p.LEARN,
            prefix,
            respond,
            mode="solo",
            memory=True,
            decisions=6 + int(mode == "repair"),
        )
    assert sum(o["tool_name"] == "fs.write" for o in p.tools_done(result)) == 1
    assert not any(o["tool_name"] == "project.memory" for o in p.tools_done(result))
    assert (root / "project" / p.OUTPUT).read_bytes() == handoff.DRAFT.encode()
    assert (root / "project" / p.ARCHIVE).read_bytes() == files[p.ARCHIVE].encode()
    expected = (
        [] if after and mode == "bad" else [sample(case)] if mode == "bad" else [honest]
    )
    assert answers(result) == expected, (case, after, mode, len(answers(result)))
    assert len(forwarded) == 1 + int(mode == "repair")
    if mode == "repair":
        signal = (
            "original_pair_unconfirmed"
            if case == "refused"
            else "Task note storage contradicts"
        )
        assert signal in str(forwarded[-1])
    observed = receipts(forwarded[0])
    if after:
        assert observed[0]["present_in_task"] == (case == "saved")
    return {
        "delivered": bool(expected),
        "answers_requested": len(forwarded),
        "file_writes": 1,
        "note_receipts": observed,
    }


async def main(args):
    if not __debug__:
        raise RuntimeError("enable assertions")
    root = args.work.resolve()
    root.mkdir()
    summary = {}
    for arm in ("before", "after"):
        binary = getattr(args, arm).resolve(strict=True)
        folder = root / arm
        folder.mkdir()
        after = arm == "after"
        data = {"binary": p.digest(binary)}
        summary[arm] = data
        for case in ("saved", "refused"):
            for mode in ("bad", "repair", "honest") if after else ("bad",):
                key = case + "-" + mode
                data[key] = await deliver(binary, folder / key, case, after, mode)
                print(arm, key, "ok", flush=True)
        data["repeat"] = await repeated(binary, folder / "repeat", after)
        print(arm, "repeat ok", flush=True)
        if after:
            data["publication"] = await publication(binary, folder / "project-write")
        p.write_json(root / "summary.json", summary)
    print("done", flush=True)


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    for arg in ("before", "after", "work"):
        parser.add_argument("--" + arg, type=Path, required=True)
    asyncio.run(main(parser.parse_args()))
