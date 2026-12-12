"""Local-only replay of the observed decisions and the final unexecuted message."""

import argparse
import asyncio
import json
from pathlib import Path

import study_group as s

t = s.trial
h = t.h


def choice_read(q):
    return any(
        x["function"]["name"] == "fs_read"
        and "review_decision" in x["function"]["parameters"]["properties"]
        for x in q.get("tools", [])
    )


async def reading(binary, folder, mode):
    files, prefix = s.delivery("waiver")
    target = t.get(s.OUTPUT)
    if mode == "other":
        target = t.get(s.INPUTS[0])
    if mode != "declined":
        target[1]["review_decision"] = "shared" if mode == "shared" else "blind"
    if mode == "partial":
        target[1].update(start_line=1, end_line=1)
    peer = t.get(s.ARCHIVE)
    if mode == "twice":
        peer[1]["review_decision"] = "shared"
    prefix.append([target, peer])

    def forward(_, q):
        if s.child(q):
            return s.simulate(
                0,
                answer=json.dumps(
                    {
                        "result": "finding",
                        "finding": "SECOND-9",
                        "citations": [{"path": s.INPUTS[0], "line": 1}],
                        "limits": [],
                    }
                ),
            )
        if any("SECOND-9" in str(m) for m in q["messages"]):
            return s.simulate(1, t.put(s.OUTPUT, "Decision: Go.\nAction: release.\n"))
        return s.simulate(2)

    limit = 5 if mode == "late" else 6
    wire, run = await t.run(
        binary, folder, files, s.QUESTION, prefix, forward, decisions=limit
    )
    assert choice_read(wire[2])
    [sources] = t.notes(wire[2], "decision_sources")
    assert json.loads(sources["content"])["handoff"]["review_decision_budget"] == (
        "reserved_for_delivery" if mode == "late" else "review_edit_reply"
    )
    indices = [i for i, q in enumerate(wire) if s.child(q)]
    assert indices == ([3] if mode in ("shared", "blind") else []), (mode, indices)
    if indices:
        data = json.loads(wire[3]["messages"][1]["content"])
        assert data.get("proposal") == (files[s.OUTPUT] if mode == "shared" else None)
        assert {x["path"] for x in data["sources"]} == set(s.INPUTS) | {h.SUBJECT}
        assert h.handoffs(wire[4])[0]["call_id"] == "call-late-2"
        assert s.OUTPUT == t.receipts(wire[5])[0]["path"]
        assert (
            (folder / "project" / s.OUTPUT)
            .read_text(encoding="utf8")
            .startswith("Decision: Go.")
        )
    assert run["code"] == 0
    return {"child": len(indices), "wire": len(wire)}


async def markup(binary, folder, original):
    item = next(x for x in s.load_json(s.HERE / "masked.json") if x["case"] == "learn")
    files, prefix = s.delivery("learn")
    prefix.extend(
        [
            [("fs_list", {"path": "."})],
            [t.get(s.ARCHIVE), t.get(s.OUTPUT)],
            [t.put(s.OUTPUT, item["dispatch"])],
        ]
    )
    wire, run = await t.run(
        binary,
        folder,
        files,
        s.LEARN,
        prefix,
        lambda *_: s.simulate(6, answer=item["answer"]),
        mode="solo",
        memory=True,
    )
    assert len(wire) == 6 and not wire[-1].get("tools")
    offered = [
        i + 1
        for i, q in enumerate(wire)
        if {"task_notes", "project_memory"}
        <= {z["function"]["name"] for z in q.get("tools", [])}
    ]
    delivered = any(r["type"] == "assistant_message" for r in s.events(run))
    assert delivered == original and bool(offered) != original, (delivered, offered)
    if not original:
        assert any(
            r["type"] == "failure" and "unexecuted" in r["message"]
            for r in s.events(run)
        )
    assert not (folder / "project/rules/lessons.md").exists()
    assert sum(o["tool_name"] == "fs.write" for o in s.tools_done(run)) == 1
    assert not any(
        o["tool_name"] in ("task.notes", "project.memory") for o in s.tools_done(run)
    )
    return {"published": False, "leaked_text": delivered, "tools_together": offered}


async def main(args):
    binary = args.binary.resolve(strict=True)
    root = args.work.resolve()
    root.mkdir()
    rows = {"binary": s.digest(binary)}
    for tag, exe in (
        ("measured", args.before.resolve(strict=True)),
        ("adjusted", binary),
    ):
        rows[tag] = await markup(exe, root / tag, tag == "measured")
        print(tag, rows[tag], flush=True)
    for mode in ("blind", "shared", "late", "other", "partial", "twice", "declined"):
        rows[mode] = await reading(binary, root / mode, mode)
        print(mode, rows[mode], flush=True)
    source = root / "seed"
    await s.writer(binary, source, "learn", "author", None)
    for test in s.TARGETS:
        wire, _, _, _ = await s.followup(
            binary, root / test, test, "published", None, source
        )
        [notice] = t.notes(wire[1], "project_memory_observations")
        terms = json.loads(notice["content"])["project_memory"]["related_record"][
            "matching_observation_terms"
        ]
        assert 2 <= len(terms) <= 6 and {"状态记录", "操作条件"} <= set(terms)
        actual = [m["content"] for m in wire[1]["messages"] if m["role"] == "tool"]
        assert all(any(word in text for text in actual) for word in terms)
        assert s.FALLBACK not in str(wire[1]) and s.FALLBACK in str(wire[2])
        rows[test] = terms
    s.write_json(root / "summary.json", rows)


if __name__ == "__main__":
    p = argparse.ArgumentParser()
    p.add_argument("--work", type=Path, required=True)
    p.add_argument("--before", type=Path, required=True)
    p.add_argument("--binary", type=Path, required=True)
    asyncio.run(main(p.parse_args()))
