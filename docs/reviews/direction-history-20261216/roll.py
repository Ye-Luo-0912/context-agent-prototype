"""Offline only. Hold the first question fixed and vary just the next read batch."""

import argparse
import asyncio
from pathlib import Path
from unittest.mock import patch

from directions import base, p, previous_audit, run_one


async def probe(binary, folder, mode, batch):
    original = p.local_model
    actions = [("fs_read", {"path": f"archive/log-{i}.txt"}) for i in range(8)]
    if batch == "one_file":
        actions = actions[:1]
    if batch == "eight_headers":
        for _, fields in actions:
            fields.update(start_line=1, end_line=1)

    def responses(plans, **kwargs):
        forward = kwargs["forward_request"]
        extra = kwargs["additional_calls_for_request"]
        rounds = []

        def control(phase, q):
            if phase == "decision":
                rounds.append(q)
                if len(rounds) == 2:
                    plans["decision"][0].append(actions[0])
                    return None
            return forward(phase, q)

        def more(i, q):
            if i == 1 and len(rounds) == 2:
                return actions[1:]
            return extra(i, q)

        kwargs.update(forward_request=control, additional_calls_for_request=more)
        return original(plans, **kwargs)

    with patch.object(p, "local_model", responses):
        await run_one(binary, folder, "lookup", "reviewed", mode)
    _, events = previous_audit.load_native(folder, "decision")
    decisions = [e["turn_checkpoint"] for e in events if e["type"] == "model_started"]
    batch_outputs = previous_audit.tools(events)[1:-1]
    assert len(batch_outputs) == len(actions)
    for output, (_, args) in zip(batch_outputs, actions, strict=True):
        assert output["ok"] and output["metadata"]["path"] == args["path"]
        assert output["metadata"]["covers_file"] == (batch != "eight_headers")
    packets = p.load_json(folder / "requests.json")
    assert len(packets) == len(decisions) == 4
    q = packets[2]
    texts = [m.get("content") or "" for m in q["messages"]]
    return {"mode": mode, "batch": batch, "reads": len(actions),
            "shared_claim": any(base.CLAIMS["updated"] in t for t in texts),
            "compacted_exchanges": decisions[2]["compacted_exchanges"],
            "restored_chars": sum(len(t) for t in texts if t.startswith("RESTORED TURN BODIES")),
            "message_chars": sum(map(len, texts))}


async def main(binary, root):
    root.mkdir()
    rows = []
    for mode in ("plain", "history"):
        for batch in ("one_file", "eight_headers", "eight_files"):
            row = await probe(binary, root / f"{mode}-{batch}", mode, batch)
            rows.append(row)
            p.write_json(root / "roll.json", {"binary": p.digest(binary), "rows": rows})
            print(row, flush=True)


if __name__ == "__main__":
    if not __debug__:
        raise ValueError("enable assertions")
    cli = argparse.ArgumentParser()
    cli.add_argument("--binary", type=Path, required=True)
    cli.add_argument("--work", type=Path, required=True)
    args = cli.parse_args()
    asyncio.run(main(args.binary.resolve(strict=True), args.work.resolve()))
