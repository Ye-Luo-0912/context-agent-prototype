"""Offline matched-byte, different-path, eviction and history controls."""

import argparse
import asyncio
from hashlib import sha256
from pathlib import Path

from chain import cp, load, original, origins, paired


async def run(args):
    t, _ = load(args.frozen)
    root = args.work.resolve()
    project = root / "project"
    contents = "ORBIT-22: both receipts are required.\n"
    files = ["before/a.txt", "other/a.txt"]
    docs = ["one.md", "two.md"]
    for p in files:
        (project / p).parent.mkdir(parents=True)
        (project / p).write_bytes(contents.encode())
    actions = []

    def read(p):
        return ("fs_read", {"path": p})

    for i, path in enumerate(files):
        idx = len(actions)
        actions.extend(
            [
                read(path),
                (
                    "task_notes",
                    {
                        "op": "put",
                        "id": f"rule-{i}",
                        "expected_revision": 0,
                        "kind": "finding",
                        "scope": "sources",
                        "text": "ORBIT-22: both receipts are required.",
                        "evidence_call_ids": [f"call-day-{idx}"],
                    },
                ),
                (
                    "fs_write",
                    {
                        "path": docs[i],
                        "content": f"See {path}. Both receipts required.\n",
                    },
                ),
                read(docs[i]),
            ]
        )
    for i in range(11):
        name = f"noise-{i}.txt"
        (project / name).write_bytes(
            (sha256(name.encode()).hexdigest() * 28 + "\n").encode()
        )
        actions.append(read(name))
    # Same text without an exact path must not acquire a link by similarity.
    actions.append(("fs_write", {"path": "unrelated.md", "content": contents}))
    plans = {
        "day": (actions, "Recorded."),
        "stable": ([], "Reviewed the earlier observations."),
        "changed": ([read(files[0])], "The rule now requires only one receipt."),
    }
    wires = {phase: [] for phase in plans}

    def capture(phase, _, req):
        wires[phase].append(req)

    with t.local_model(plans, inspect_request=capture) as (model, url):
        profile = t.native_profile(root, project, url, t.MODEL, extra_tools=t.TOOLS)
        t.configure(profile, 48)
        cfg = t.load(profile)
        cfg["environment"].update(original.OPTIONS)
        cfg["environment"][paired.FLAG] = "1"
        t.write_json(profile, cfg)
        task = None
        for phase in plans:
            stage = root / phase
            stage.mkdir()
            if phase == "changed":
                (project / files[0]).write_bytes(b"ORBIT-22: one receipt suffices.\n")
            model.update(mode=phase, round=0)
            turn = await t.native_turn(
                args.binary,
                stage,
                project,
                profile,
                "loopback",
                "origin",
                "Investigate ORBIT-22."
                if phase == "day"
                else "What rule applies to ORBIT-22 now?",
                lambda n, a: t.allow(project, n, a),
                expected_task=task,
                timeout=120,
            )
            assert turn["ready"]["resumed_from_checkpoint"] == (phase != "day")
            task = turn["task_id"]
            t.checkpoint(stage, turn["ready"], task)
            assert all(
                e["output"]["ok"]
                for e in original.journal(stage)
                if e["type"] == "tool_finished"
            )
            t.write_json(root / "wire.json", wires)
            review = await t.inspect(
                args.binary, project, profile, "--session=origin", "--review", "--jsonl"
            )
            assert review["delivery"] == "delivered", (phase, review["delivery"])
    day = cp(root / "day")
    assert all(r["window"]["path"] not in files + docs for r in day["carried_reads"])
    links = {
        row["document"]["path"]: [k["path"] for k in row["sources"]]
        for row in day["document_origins"]
    }
    assert links == dict(zip(docs, [[p] for p in files], strict=True)), links
    stable = origins(wires["stable"])[0]["links"]
    assert len(stable) == 2 and len({r["revision"] for r in stable}) == 1, stable
    for i, p in enumerate(files):
        row = next(r for r in stable if r["path"] == p)
        assert (
            set(row["via"]) == {f"file/{docs[i]}", f"note/rule-{i}@1"}
            and row["status"] == "same"
        ), row
    changes = origins(wires["changed"])
    assert [x["links"][0]["status"] for x in changes[:2]] == [
        "changed",
        "changed_body_visible",
    ], changes
    assert all(x["links"][0]["path"] == files[0] for x in changes)
    t.write_json(
        root / "summary.json",
        {
            "binary": t.digest(args.binary),
            "origins": links,
            "stable": stable,
            "changed": changes,
            "wire_sha256": t.digest(root / "wire.json"),
            "evicted": files + docs,
        },
    )
    print(
        "Separate identical inputs, no path, rolled bodies, fresh and changed restored roots passed."
    )


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("frozen", "work", "binary"):
        parser.add_argument("--" + name, type=Path, required=True)
    asyncio.run(run(parser.parse_args()))
