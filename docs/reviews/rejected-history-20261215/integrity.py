"""Local exercise of retained calls, a successful correction, and a new rejection."""

import argparse
import asyncio
import copy
import json
from importlib import import_module
from itertools import pairwise, takewhile
from pathlib import Path
from unittest.mock import patch

from compare import FLAG, MODES, base, p
from compare import check_packet as original_check

replay = import_module("replay")


def check_packet(q, ev, mode):
    # Resolve ordered references on an audit copy only. Check all other
    # fields against the unmodified native journal with the original verifier.
    if mode != "C":
        return original_check(q, ev, mode)
    audit = copy.deepcopy(q)
    target = None
    extra = 0
    stable = 0
    for message in reversed(audit["messages"]):
        if message["role"] != "assistant":
            continue
        calls = message.get("tool_calls", [])
        if len(calls) != 1 or calls[0]["function"]["name"] != "task_notes":
            target = None
            continue
        c = calls[0]
        value = json.loads(c["function"]["arguments"])
        text = value.get("text")
        if isinstance(text, str) and len(text) > 400:
            target = c["id"]
        elif isinstance(text, dict) and (
            text.get("same_as_next_full_rejected_text")
            or text.get("from_next_full_rejected_text")
        ):
            assert target
            stable += 1
            before = size(text)
            if text.pop("same_as_next_full_rejected_text", False):
                text["same_rejected_text_as_call"] = target
            else:
                assert text.pop("from_next_full_rejected_text") is True
                text["rejected_text_from_call"] = target
            extra += size(text) - before
            c["function"]["arguments"] = json.dumps(value)
        else:
            target = None
    summary = original_check(audit, ev, mode)
    summary["ordered_refs"] = stable
    summary["field_bytes_saved"] += extra
    return summary


def size(value):
    return len(json.dumps(value, separators=(",", ":"), ensure_ascii=False).encode())


async def run(binary, root, mode):
    configure = replay.t.h.native.configure

    def profile(path, limit):
        configure(path, limit)
        config = p.load_json(path)
        if mode != "default":
            config["environment"][FLAG] = MODES[mode]
        p.write_json(path, config)

    first, second = base.ATTEMPTS
    steps = [
        replay.put(replay.handoff.CLAIM, 0),
        replay.put(first["text"]),
        replay.put(second["text"]),
        replay.put(second["text"]),
        replay.put(second["text"]),
        replay.put("Keep scope separate from the observed status."),
        replay.put(second["text"], 2),
    ]
    with patch.object(replay.t.h.native, "configure", profile):
        wire, outputs = await replay.actions(binary, root, steps)
    assert [o["ok"] for o in outputs] == [True, False, False, False, False, True, False]
    assert (
        outputs[0]["metadata"]["revision"] == 1
        and outputs[5]["metadata"]["revision"] == 2
    )
    ev = [
        json.loads(l).get("event", {}).get("event", {})
        for l in (root / "native.jsonl").read_bytes().splitlines()
    ]
    ev = [e for e in ev if "type" in e]
    stats = [check_packet(q, ev, mode if mode != "default" else "A") for q in wire]
    assert [s["full"] for s in stats[2:5]] == {
        "default": [2, 3, 4],
        "A": [2, 3, 4],
        "B": [2, 2, 2],
        "C": [1, 1, 1],
    }[mode]
    assert stats[-1]["full"] == stats[-2]["full"] + 1
    last = replay.receipts(wire[-1])[0]
    assert (
        last["current_task_revision"] == 2
        and last["last_put_this_turn"] == "not_executed"
    )
    common = [
        len(
            list(
                takewhile(
                    lambda pair: pair[0] == pair[1], zip(a["messages"], b["messages"])
                )
            )
        )
        for a, b in pairwise(wire[2:5])
    ]
    return {
        "packets": stats,
        "repeat_prefix_items": common,
        "revision": 2,
        "refused": 5,
        "writes": 2,
    }


async def main(args):
    if not __debug__:
        raise ValueError("enable assertions")
    root = args.work.resolve()
    root.mkdir()
    binary = args.binary.resolve(strict=True)
    rows = {}
    for mode in ("default", "A", "B", "C"):
        rows[mode] = await run(binary, root / mode, mode)
        print(mode, [s["full"] for s in rows[mode]["packets"]], flush=True)
    assert rows["default"] == rows["A"]
    p.write_json(root / "summary.json", {"binary": p.digest(binary), "modes": rows})


if __name__ == "__main__":
    cli = argparse.ArgumentParser()
    cli.add_argument("--binary", type=Path, required=True)
    cli.add_argument("--work", type=Path, required=True)
    asyncio.run(main(cli.parse_args()))
