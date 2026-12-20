"""Local only. Reproduce delivered document bytes and the exact action batches up to readback."""

import argparse
import asyncio
import json
from pathlib import Path

from trial import (
    BRIEF,
    HERE,
    LIMIT,
    MODEL,
    OUT,
    QUESTION,
    SEED,
    configure,
    digest,
    is_child,
    local_model,
    native_profile,
    native_turn,
    read,
    records,
    tools_done,
    write_json,
    write_seed,
)


async def replay(binary, root, name, batches, output):
    case, arm = name.split("-")
    project = root / "project"
    fixture = records(case)
    write_seed(project, {k: v for k, v in fixture.items() if k not in (OUT, BRIEF)})
    for calls in batches:
        for tool, args in calls:
            if tool == "fs_write":
                args["content"] = output[{OUT: "dispatch", BRIEF: "desk"}[args["path"]]]
    early = [
        [("fs_write", {"path": p, "content": fixture[p]}) for p in [OUT, BRIEF]],
        [("fs_read", {"path": p}) for p in [OUT, BRIEF]],
    ]
    plans = {}
    wire = []
    pending = []
    index = 0

    def capture(phase, i, q):
        nonlocal index
        pending.clear()
        if phase == "early":
            pending.extend(early[i] if i < len(early) else [])
        else:
            wire.append(q)
            if is_child(q):
                # The live child stopped at the index. Keep this boundary,
                # without pretending to reproduce its generated prose.
                assert name == "C-team" and i == 1
                reply = {
                    "result": "inconclusive",
                    "finding": "Only an index is available.",
                    "citations": [
                        {"path": SEED, "quote": fixture[SEED].splitlines()[1]}
                    ],
                    "limits": ["The referenced rules have not been read."],
                }
                plans[phase] = ([None] * i, json.dumps(reply, ensure_ascii=False))
                return
            if index < len(batches):
                pending.extend(batches[index])
                index += 1
        plans[phase] = (
            [None] * i + pending[:1],
            "早班草稿已存。" if phase == "early" else "交接回放。",
        )

    def permit(name, args):
        return name in ("fs.read", "fs.list", "review.counterexample") or (
            name == "fs.write" and args["path"] in (OUT, BRIEF)
        )

    with local_model(
        plans,
        inspect_request=capture,
        additional_calls_for_request=lambda *_: pending[1:],
    ) as (session, url):
        p = native_profile(
            root, project, url, MODEL, extra_tools=("fs.read", "fs.write", "fs.list")
        )
        configure(p, LIMIT + 4)
        cfg = read(p)
        cfg["environment"].update(
            FOCUS_AGENT_HANDOFF_RESERVE="1",
            FOCUS_AGENT_INDEPENDENT_HANDOFF="1",
            FOCUS_AGENT_HANDOFF_CHOICE="0",
            FOCUS_AGENT_REPLY_SOURCE_REFRESH="1",
            FOCUS_AGENT_COUNTEREXAMPLE="explore" if arm == "team" else "0",
        )
        write_json(p, cfg)
        (root / "early").mkdir()
        session.update(mode="early", round=0)
        prior = await native_turn(
            binary,
            root / "early",
            project,
            p,
            "loopback",
            "shift",
            "留存早班的两份草稿，等晚班核对。",
            permit,
            timeout=90,
        )
        assert prior["code"] == 0 and session["round"] == 4
        session.update(mode="late", round=0)
        result = await native_turn(
            binary,
            root,
            project,
            p,
            "loopback",
            "shift",
            QUESTION,
            permit,
            expected_task=prior["task_id"],
            timeout=90,
        )
    write_json(root / "wire.json", wire)
    assert result["ready"]["resumed_from_checkpoint"] and index == len(batches)
    assert all(o["ok"] for o in tools_done(result))
    assert (project / OUT).read_bytes() == output["dispatch"].encode() and (
        project / BRIEF
    ).read_bytes() == output["desk"].encode()
    readbacks = [
        o for o in tools_done(result) if o["metadata"].get("runtime_source_refresh")
    ]
    expected = {OUT} if case == "B" else {OUT, BRIEF}
    assert {o["metadata"]["path"] for o in readbacks} == expected
    packets = []
    for i, q in enumerate(wire, 1):
        for m in q["messages"]:
            if m.get("name") != "decision_sources":
                continue
            info = json.loads(m["content"])
            if "delivery_comparison" not in info:
                continue
            assert m["role"] == "user" and len(m["content"].encode()) <= 1536
            rows = info["delivery_comparison"]
            assert {r["path"] for r in rows} == expected
            included = {}
            for row in rows:
                path = row["path"]
                actual = (project / path).read_text(encoding="utf8").splitlines()
                included[path] = []
                for data in row["lines"]:
                    if len(data) == 2:
                        assert actual[data[0] - 1].strip() == data[1]
                        included[path].append(data[0])
                assert 1 in included[path]
                if case == "B" and path == OUT:
                    assert any(actual[n - 1].startswith("依据") for n in included[path])
            packets.append(
                {
                    "decision": i,
                    "editable": any(
                        t["function"]["name"] == "fs_write" for t in q.get("tools", [])
                    ),
                    "label_bytes": len(m["content"].encode()),
                    "whole_lines": included,
                }
            )
    assert len(packets) <= 1
    return packets


async def main(args):
    binary = args.binary.resolve(strict=True)
    root = args.work.resolve()
    root.mkdir()
    grades = {r["id"]: r for r in read(HERE / "masked.json")}
    cases = read(HERE / "usage.json")["cases"]
    summary = {"binary": digest(binary), "cases": {}}
    for name, batches in read(HERE / "actions.json").items():
        output = grades[cases[name]["masked_id"]]
        entry = await replay(binary, root / name, name, batches, output)
        print(name, entry, flush=True)
        summary["cases"][name] = entry
        write_json(root / "summary.json", summary)
        assert bool(entry) != args.before
        if entry:
            assert entry[0]["decision"] == cases[name]["requests"][-1]["decision"]


if __name__ == "__main__":
    p = argparse.ArgumentParser()
    p.add_argument("--binary", type=Path, required=True)
    p.add_argument("--work", type=Path, required=True)
    p.add_argument("--before", action="store_true")
    asyncio.run(main(p.parse_args()))
