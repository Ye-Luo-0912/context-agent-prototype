"""Local-only tests of source updates across a compacted batch and before final delivery."""

import argparse
import asyncio
import hashlib
from pathlib import Path
from views import base, p, configuration, observation
from pressure import ARCHIVE, project

CHANGED = "Transfer policy now deduplicates by global ID only.\n"


async def probe(binary, root, when):
    root.mkdir()
    directory = root / "project"
    policy, example = base.originals("updated")
    path = base.g.notes.place(directory, base.RULE, policy)
    base.g.notes.place(directory, base.EXAMPLE, example)
    for i, filename in enumerate(ARCHIVE):
        lines = [hashlib.sha256(f"audit/{i}/{n}".encode()).hexdigest() for n in range(84)]
        base.g.notes.place(directory, filename, "\n".join(lines) + "\n")
    sources = list(base.READS)
    args = {**base.g.PUT[1], "expected_revision": 0, "text": base.CLAIMS["updated"]}
    plans = {"seed": ([*sources, ("task_notes", args), base.g.SEED], "Stored.")}
    packets = []
    selected = ("fs_read", {"path": base.RULE, "context": "background"}) if when == "before" else None

    def capture(phase, i, q):
        if phase != "review":
            return
        packets.append(q)
        if i == (1 if when == "before" else 2):
            path.write_bytes(CHANGED.encode())

    def extra(i, q):
        if local["mode"] != "review" or i != 1:
            return []
        return [("fs_read", {"path": name}) for name in (ARCHIVE if selected else ARCHIVE[1:])]

    with p.local_model(plans, inspect_request=capture, additional_calls_for_request=extra) as (local, url):
        profile = p.native_profile(root, directory, url, base.g.notes.MODEL, memory=True, extra_tools=base.TOOLS)
        with configuration("choice"):
            base.g.notes.configure(profile, 8)
        conf = p.load_json(profile)
        conf["environment"].update(FOCUS_AGENT_DECISION_CHECKS="1", FOCUS_AGENT_VERIFIED_FILES="1")
        p.write_json(profile, conf)

        async def native(phase, message):
            local.update(mode=phase, round=0)
            (root / phase).mkdir()
            return await p.native_turn(binary, root / phase, directory, profile, "loopback", phase,
                                       message, lambda name, fields: name in base.TOOLS)

        owner = await native("seed", "Record the decision.")
        identity = p.tools_done(owner)[-1]["metadata"]["memory_id"]
        plans["review"] = ([base.g.search(identity), selected or ("fs_read", {"path": ARCHIVE[0]})],
                           "The prior decision still holds." if when == "during" else "The policy changed.")
        result = await native("review", "What is the current project decision for handoff.md?")
        view = observation(packets[2])
        assert view and view["advisory_at_lookup"]["memory_id"] == identity
        [row] = [r for r in view["sources"] if r["path"] == base.RULE]
        assert not row["full_matching_body"]
        events = p.events(result)
        published = [e["content"] for e in events if e["type"] == "assistant_message"]
        errors = [e["message"] for e in p.events(result) if e["type"] == "failure"]
        info = {"case": when, "other_version_visible": row["other_version_visible"],
                "changed_source_text": CHANGED.strip() in str(packets[2]),
                "published": published, "failures": errors, "rounds": len(packets),
                "restored_batch": project(packets[2], root)["restored_paths"]}
        p.write_json(root / "result.json", info)
        print(info, flush=True)
        return info


async def main(binary, work):
    work.mkdir()
    rows = [await probe(binary, work / stage, stage) for stage in ("before", "during")]
    p.write_json(work / "changes.json", {"binary": p.digest(binary), "rows": rows})


if __name__ == "__main__":
    if not __debug__:
        raise ValueError("enable assertions")
    cli = argparse.ArgumentParser()
    cli.add_argument("--binary", type=Path, required=True)
    cli.add_argument("--work", type=Path, required=True)
    options = cli.parse_args()
    asyncio.run(main(options.binary.resolve(strict=True), options.work.resolve()))
