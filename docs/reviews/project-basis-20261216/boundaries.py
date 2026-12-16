"""No provider. Negative controls on actual packed model requests."""

import argparse
import asyncio
from pathlib import Path
from recipient import CLAIMS, RULE, EXAMPLE, READS, TOOLS, basis, g, originals, p, revision


async def run(binary, root):
    root.mkdir()
    project = root / "project"
    policy, example = originals("conflict")
    source = g.notes.place(project, RULE, g.case.original_source)
    g.notes.place(project, EXAMPLE, example + "End of source.\n")
    save = ("task_notes", {**g.PUT[1], "expected_revision": 0, "text": g.case.earlier,
                          "evidence_paths": [RULE]})
    op, fields = revision()
    plans = {"owner": ([READS[0], save, g.SEED, *READS, (op, {**fields, "text": CLAIMS["conflict"]}),
                        ("project_memory", {"op": "search", "query": g.TARGET})], "Stored.")}
    packets = {}

    def capture(phase, i, q):
        if phase == "owner" and i == 3:
            source.write_bytes(policy.encode())
        if phase == "shift" and i == 6:
            source.write_bytes(b"Policy replaced.\n")
        packets.setdefault(phase, []).append(q)

    with p.local_model(plans, inspect_request=capture) as (local, url):
        profile = p.native_profile(root, project, url, g.notes.MODEL, memory=True, extra_tools=TOOLS)
        g.notes.configure(profile, 16)
        cfg = p.load_json(profile)
        cfg["environment"].update(FOCUS_AGENT_PROJECT_REVISION="1", FOCUS_AGENT_PROJECT_EVOLUTION="1",
                                  FOCUS_AGENT_PROJECT_BASIS="1")
        p.write_json(profile, cfg)

        async def turn(phase):
            local.update(mode=phase, round=0)
            (root / phase).mkdir()
            return await p.native_turn(binary, root / phase, project, profile, "loopback",
                                       phase, "Inspect records.", lambda name, args: name in TOOLS)

        ops = p.tools_done(await turn("owner"))
        assert len(ops) == 7 and all(x["ok"] for x in ops)
        assert all(basis(q) is None for q in packets["owner"])
        memory = ops[2]["metadata"]["memory_id"]
        lookup = g.search(memory)
        plans["shift"] = ([
            lookup,
            ("fs_read", {"path": EXAMPLE, "start_line": 1, "end_line": 1}),
            READS[0],
            ("project_memory", {**lookup[1], "view": "previous"}),
            ("project_memory", {**lookup[1], "view": "summary"}),
            lookup, lookup,
        ], "Inspected.")
        done = p.tools_done(await turn("shift"))
        assert len(done) == 7 and all(o["ok"] for o in done), [x["summary"] for x in done]
        assert done[1]["metadata"]["covers_file"] is False
        assert g.hits(done[3])[0]["status"] == "historical"
        assert g.hits(done[6])[0]["status"] == "source_changed"
        values = [basis(q) for q in packets["shift"][:8]]
        flags = [None if not v else [row["full_matching_body_in_request"] for row in v["sources"]]
                 for v in values]
        assert flags == [None, [False, False], [False, False], [True, False], None,
                         None, [True, False], None], flags
        checked = {"binary": p.digest(binary), "owner_suppressed": True,
                   "partial_was_full": False, "order": ["opening", "lookup", "partial",
                   "policy", "previous", "summary", "current", "changed"], "visible": flags}
        p.write_json(root / "checks.json", checked)
        print(checked)


if __name__ == "__main__":
    cli = argparse.ArgumentParser()
    cli.add_argument("--binary", type=Path, required=True)
    cli.add_argument("--work", type=Path, required=True)
    args = cli.parse_args()
    asyncio.run(run(args.binary.resolve(strict=True), args.work.resolve()))
