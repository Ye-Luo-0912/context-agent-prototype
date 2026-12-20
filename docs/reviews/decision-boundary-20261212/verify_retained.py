"""Offline comparison against the original version, with a shared frozen day."""

import argparse
import asyncio
from pathlib import Path
from types import SimpleNamespace

from compare import evening, load_driver, seed


def context(t, slot):
    views = []
    for request in t.load(slot / "wire.json"):
        views.append(
            [
                (m["role"], m["content"])
                for m in request["messages"]
                if m.get("name") == "decision_sources"
                or (m.get("content") or "").startswith("RESTORED TURN BODIES")
            ]
        )
    return t.content_hash(views)


async def main(args):
    t, audit = load_driver(args.frozen)
    args.work = args.work.resolve()
    args.work.mkdir(parents=True)
    baseline = args.previous
    args.router = SimpleNamespace(token="loopback")
    results = []
    with t.local_model(
        forward_request=lambda _, req: t.forward_to(args.router, req)
    ) as (_, endpoint):
        args.endpoint = endpoint
        base = await seed(t, args)
        for case in t.CHANGES:
            pair = []
            for tag, binary in [("previous", baseline), ("retained", args.retained)]:
                args.previous = binary
                slot = case[:1] + tag[:1]
                row = await evening(
                    t,
                    audit,
                    args,
                    base,
                    {"case": case, "arm": "previous", "slot": slot},
                    None,
                )
                assert row["evening"]["delivered"] and row["changed_evidence"]
                pair.append(
                    {
                        "build": tag,
                        "wire_sha256": row["wire_sha256"],
                        "views": context(t, args.work / slot),
                        "changed_evidence": row["changed_evidence"],
                        "delivery": row["evening"]["delivered"],
                    }
                )
            assert pair[0]["views"] == pair[1]["views"]
            results.append({"case": case, "runs": pair})
    t.write_json(
        args.work / "verification.json",
        {
            "previous": t.digest(baseline),
            "retained": t.digest(args.retained),
            "seed": base,
            "pairs": results,
        },
    )
    print(
        "Both pairs matched the original decision source messages and restored bodies."
    )


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    for name in ("previous", "retained", "frozen", "source", "work"):
        p.add_argument("--" + name, type=Path, required=True)
    asyncio.run(main(p.parse_args()))
