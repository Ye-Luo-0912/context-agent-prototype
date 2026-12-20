"""Cross-check equal action availability and policy signals. Always local, no credential."""

import argparse
import asyncio
import json
from pathlib import Path

from goals import GOALS, ORDER, identity, p, session


def events(folder, phase):
    stream = (folder / phase / "native.jsonl").read_bytes().splitlines()
    return [
        e
        for line in stream
        if (e := json.loads(line).get("event", {}).get("event", {})).get("type")
    ]


def cues(q):
    parts = [
        m["content"]
        for m in q["messages"]
        if m["role"] == "user"
        and "TASK PROGRESS anchor_rev=" in (m.get("content") or "")
    ]
    assert len(parts) == 1
    focus = parts[0]
    return {
        "standalone_report": "standalone task.manage" in focus,
        "optional_exploration": "Stop optional exploration" in focus,
        "direct_answer": "give an ordinary final" in focus,
        "verify_advice": "Run registered recipes directly with verify.run" in focus,
        "verify_offered": any(
            t["function"]["name"] == "verify_run" for t in q.get("tools", [])
        ),
        "repair": "ARGUMENT BOUND REPAIR" in focus,
        "note_receipt": any(m.get("name") == "note_receipt" for m in q["messages"]),
    }


def behavior(folder, info, block):
    trace = events(folder, "decision")
    offset = 5 if block == "refused" else 3
    outputs = [e["output"] for e in trace if e["type"] == "tool_finished"][offset:]

    def op(o):
        if (
            o["tool_name"] == "task.notes"
            and o["ok"]
            and o["metadata"].get("storage_scope") == "task_local"
        ):
            return ("local", o["metadata"]["revision"])
        if (
            o["tool_name"] == "project.memory"
            and o["ok"]
            and o["metadata"].get("state") == "published"
        ):
            return ("publish", o["metadata"]["note_revision"])

    opening = p.load_json(folder / "wire.json")[3]
    return {
        "decision_requests": info["requests"],
        "committed": [v for o in outputs if (v := op(o))],
        "reader_revision": [h["note_revision"] for h in info["readback"]],
        "delivery": any(e["type"] == "assistant_message" for e in trace),
        "stop": [
            e["reason"] for e in trace if e["type"] == "autonomous_execution_stopped"
        ],
        "cues": cues(opening),
        "task_closed": any(e["type"] == "task_completed" for e in trace),
    }


async def main(args):
    if not __debug__:
        raise ValueError("enable assertions")
    binary = args.binary.resolve(strict=True)
    root = args.work.resolve()
    root.mkdir()
    original = p.load_json(args.dry / "manifest.json")
    assert (
        original["pins"] == identity(binary)
        and not original["live"]
        and len(original["sessions"]) == len(ORDER)
    )
    matched = {
        (s["block"], s["arm"]): args.dry / s["tag"] for s in original["sessions"]
    }
    report = {"binary": p.digest(binary), "matrix": []}
    for strategy, action in [("A", "reply"), ("B", "save"), ("C", "publish")]:
        for block in ("clean", "refused"):
            for arm in GOALS:
                if strategy == arm:
                    folder = matched[block, arm]
                    info = p.load_json(folder / "result.json")
                else:
                    folder = root / f"{block}-{arm}-{action}"
                    info, _ = await session(
                        binary, folder, block, arm, None, dry_strategy=strategy
                    )
                observed = behavior(folder, info, block)
                normalized = [
                    (name, revision) for name, revision in observed["committed"]
                ]
                assert (
                    normalized
                    == [("local", 2), ("publish", 2)][: ord(strategy) - ord("A")]
                )
                assert observed["reader_revision"] == ([2] if strategy == "C" else [1])
                assert (
                    info["opening"]
                    == p.load_json(matched[block, arm] / "result.json")["opening"]
                )
                report["matrix"].append(
                    {"goal": arm, "scenario": block, "action": action, **observed}
                )
                p.write_json(root / "controls.json", report)
                print(block, arm, action, observed["delivery"], flush=True)


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    for k in ("binary", "dry", "work"):
        parser.add_argument("--" + k, type=Path, required=True)
    asyncio.run(main(parser.parse_args()))
