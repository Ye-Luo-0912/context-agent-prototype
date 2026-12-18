"""Exercise the original adversarial cases with space for independent review."""

import argparse
import asyncio
import json
from pathlib import Path
from types import SimpleNamespace

from study import load, original, paired, view


async def check(args):
    t, driver = load(args.frozen)
    t.LIMIT = 13
    args.work = args.work.resolve()
    args.work.mkdir(parents=True)
    args.router = SimpleNamespace(token="loopback")
    results = []
    with t.local_model(
        forward_request=lambda _, req: t.forward_to(args.router, req)
    ) as (_, endpoint):
        args.endpoint = endpoint
        seed = await original.seed(t, args)
        for mode in ("normal", "stable", "partial", "bad", "changed", "late", "budget"):
            slot = {
                "slot": mode,
                "case": "unchanged" if mode == "stable" else "diagnosis",
                "arm": "review",
                "mode": mode,
            }
            row = await paired.run_arm(t, driver, args, seed, slot, None)
            root = args.work / mode
            wire = t.load(root / "wire.json")
            progress = view(wire)
            snapshot = json.loads(
                (root / "evening/checkpoint-envelope").read_bytes().split(b"\n", 1)[1]
            )
            history = [
                h
                for a in snapshot["tasks"]["tasks"]
                for h in a["resume"].get("historical_evidence_reviews", [])
                if h["recipe_id"] == "review.handoff"
            ]
            assert bool(history) == (mode in ("normal", "late"))
            if mode == "partial":
                assert not row["evening"]["delivered"]
                assert all(
                    not v["progress"]
                    or v["progress"]["current_whole_files_in_request"] < 3
                    for v in progress
                )
            if mode in ("changed", "late"):
                assert not row["evening"]["delivered"]
            if mode == "normal":
                assert row["evening"]["delivered"]
                assert progress[0]["progress"]["current_whole_files_in_request"] == 2
                assert progress[1]["progress"]["current_whole_files_in_request"] == 3
            if mode == "bad":
                assert "citation text mismatch" in str(row["parent_handoffs"])
            item = {
                "mode": mode,
                "delivery": row["evening"]["delivered"],
                "child": row["child_indices"],
                "retained": bool(history),
                "wire": row["wire_sha256"],
                "visible_counts": [
                    (p["progress"] or {}).get("current_whole_files_in_request")
                    for p in progress
                ],
            }
            print(item, flush=True)
            results.append(item)
            t.write_json(args.work / "controls.json", results)


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    for k in ("work", "source", "frozen", "previous"):
        p.add_argument("--" + k, type=Path, required=True)
    asyncio.run(check(p.parse_args()))
