"""Replay frozen failed and successful declarations through agent-session, no supplier calls."""

import argparse
import asyncio
import sys
from pathlib import Path
from unittest.mock import patch

HERE = Path(__file__).resolve().parent
LAST = HERE.parent / "independent-judgment-20261213"
sys.path.insert(0, str(LAST))
from judgment import OUTPUT, QUESTION, digest, fixture, harness, load_json, write_json

ARCHIVE = harness.ARCHIVE
from decision_basis_native import get, put


async def replay(binary, root, name, before):
    data = load_json(LAST / "usage.json")["cases"][name]
    item = next(e for e in load_json(LAST / "masked.json") if e["id"] == data["id"])
    files, steps, _ = fixture(item["case"])
    if name == "status-solo":
        steps.append([get(ARCHIVE)])
    if data["edited"]:
        steps.append([put(OUTPUT, item["dispatch"])])
    original = harness.native.configure

    def configure(path, total):
        original(path, total)
        cfg = load_json(path)
        if not before:
            cfg["environment"]["FOCUS_AGENT_DELIVERY_RECEIPTS"] = "1"
        write_json(path, cfg)

    with patch.object(harness.native, "configure", configure):
        wire, result = await harness.exercise(
            binary,
            root,
            files,
            QUESTION,
            "solo",
            steps,
            lambda *_: harness.reply(item["answer"]),
            decisions=6,
        )
    assert (
        any(m.get("name") == "delivery_receipts" for m in wire[-1]["messages"])
        != before
    )
    out = (root / "project" / OUTPUT).read_bytes().decode()
    assert out == item["dispatch"]
    messages = [
        e["event"]["content"]
        for e in result["events"]
        if e["event"]["type"] == "assistant_message"
    ]
    failures = [
        e["event"]["message"]
        for e in result["events"]
        if e["event"]["type"] == "failure"
    ]
    outcome = {"delivered": bool(messages), "failures": failures, "requests": len(wire)}
    assert bool(messages) == (before or data["grade"] == 5), (name, outcome)
    assert messages == ([item["answer"]] if messages else [])
    if not messages:
        assert failures
    return outcome


async def main(args):
    root = args.work.resolve()
    root.mkdir()
    binary = args.binary.resolve(strict=True)
    result = {"binary": digest(binary), "cases": {}}
    for name in (
        "status-solo",
        "status-blind",
        "detail-blind",
        "detail-shared",
        "status-shared",
        "accurate-shared",
    ):
        row = await replay(binary, root / name, name, args.before)
        result["cases"][name] = row
        print(name, row, flush=True)
        write_json(root / "summary.json", result)


if __name__ == "__main__":
    p = argparse.ArgumentParser()
    p.add_argument("--binary", type=Path, required=True)
    p.add_argument("--work", type=Path, required=True)
    p.add_argument("--before", action="store_true")
    asyncio.run(main(p.parse_args()))
