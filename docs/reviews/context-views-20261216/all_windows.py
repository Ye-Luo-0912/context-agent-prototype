"""All eight bodies are necessary. Test recoverability without provider requests."""

import argparse
import asyncio
import hashlib
import json
from pathlib import Path

from pressure import ARCHIVE, body_paths
from views import base, configuration, p


async def probe(binary, root, limit):
    root.mkdir()
    project = root / "project"
    for i, filename in enumerate(ARCHIVE):
        lines = [hashlib.sha256(f"required/{i}/{n}".encode()).hexdigest() for n in range(84)]
        base.g.notes.place(project, filename, "\n".join(lines) + "\n")
    packets, recovered = [], set()
    reads = [("fs_read", {"path": a}) for a in ARCHIVE]
    pending = [reads[0]]
    plan = {"review": (pending, "Inspection recorded.")}
    exposures = []

    def capture(phase, index, q):
        packets.append(q)
        if index == 0:
            return
        visible = set(body_paths(q, root))
        recovered.update(visible)
        refs = [r["path"] for m in q["messages"] if m.get("name") == "read_window_index"
                for r in json.loads(m["content"])["earlier_reads_outside_protocol"]]
        exposures.append({"visible": sorted(visible), "references": refs})
        if len(recovered) < len(ARCHIVE) and index < 10:
            next_path = next(name for name in ARCHIVE if name not in recovered)
            pending.append(("fs_read", {"path": next_path, "context": "focus"}))

    def extras(index, _):
        return reads[1:] if index == 0 else []

    with p.local_model(plan, inspect_request=capture, additional_calls_for_request=extras) as (local, url):
        local.update(mode="review", round=0)
        profile = p.native_profile(root, project, url, base.g.notes.MODEL, memory=True, extra_tools=base.TOOLS)
        with configuration("choice"):
            base.g.notes.configure(profile, 13)
        cfg = p.load_json(profile)
        cfg["environment"]["OPENAI_CONTEXT_WINDOW"] = str(limit)
        p.write_json(profile, cfg)
        goal = "Compare every line in all eight files. " + " ".join(ARCHIVE)
        result = await p.native_turn(binary, root, project, profile, "loopback",
                                     "review", goal, lambda name, args: name == "fs.read")
        calls = p.tools_done(result)
        assert all(x["ok"] for x in calls)
        assert all(any(m.get("content") == goal for m in q["messages"]) for q in packets)
        assert sorted(recovered) == ARCHIVE, (limit, exposures)
        first = exposures[0]
        assert set(first["visible"]) | set(first["references"]) == set(ARCHIVE)
        return {"window": limit, "reads": len(calls), "first": first,
                "eventually_visible": sorted(recovered), "requests": len(packets)}


async def main(binary, root):
    root.mkdir()
    rows = [await probe(binary, root / str(limit), limit) for limit in (16384, 65536)]
    p.write_json(root / "all.json", {"binary": p.digest(binary), "rows": rows})
    print(rows)


if __name__ == "__main__":
    if not __debug__:
        raise ValueError("enable assertions")
    cli = argparse.ArgumentParser()
    cli.add_argument("--binary", type=Path, required=True)
    cli.add_argument("--work", type=Path, required=True)
    args = cli.parse_args()
    asyncio.run(main(args.binary.resolve(strict=True), args.work.resolve()))
