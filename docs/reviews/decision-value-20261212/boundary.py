"""Stress previously read document identity and admission without provider traffic."""

import argparse
import asyncio
import json
from pathlib import Path

from experiment import chain, load, paired


async def probe(t, binary, root, mode):
    project = root / "project"
    project.mkdir(parents=True)
    old = "Both tokens were required.\n"
    path = "rules.txt"
    doc = "archive.md"
    stamp = "Signature field Q891."
    content = f"See {path} for criteria. {stamp}\n"
    if mode == "large":
        content += "metadata\n" * 160

    def read(p):
        return ("fs_read", {"path": p})

    (project / path).write_bytes(old.encode())
    (project / "different.txt").write_bytes(old.encode())
    day = [read(path), ("fs_write", {"path": doc, "content": content}), read(doc)]
    if mode == "evicted":
        for n in range(10):
            name = f"noise{n}.txt"
            (project / name).write_bytes(("data\n" * 120).encode())
            day.append(read(name))
    if mode == "many":
        for n in range(6):
            day.append(
                ("fs_write", {"path": f"later{n}.md", "content": f"other {n}\n"})
            )
    target = "different.txt" if mode == "different" else path
    source = read(target)
    if mode == "partial":
        source[1].update(start_line=1, end_line=1)
    plans = {"day": (day, "Prepared."), "next": ([source], "Reviewed the new rule.")}
    wire = []
    with t.local_model(
        plans, inspect_request=lambda phase, i, req: wire.append((phase, req))
    ) as (model, endpoint):
        profile = t.native_profile(
            root, project, endpoint, t.MODEL, extra_tools=t.TOOLS
        )
        t.configure(profile, 42)
        config = t.load(profile)
        config["environment"].update(chain.original.OPTIONS)
        config["environment"][paired.FLAG] = "0" if mode == "off" else "1"
        t.write_json(profile, config)
        task = None
        for phase in plans:
            stage = root / phase
            stage.mkdir()
            goal = "Prepare the record."
            if phase == "next":
                goal = "What is the current rule?"
                if mode == "many":
                    goal += " Include archive.md in the comparison."
                (project / target).write_bytes(
                    b"Refer to archive.md for the station.\nAnother condition applies.\n"
                )
            model.update(mode=phase, round=0)
            result = await t.native_turn(
                binary,
                stage,
                project,
                profile,
                "loopback",
                "check",
                goal,
                lambda n, a: t.allow(project, n, a),
                expected_task=task,
                timeout=95,
            )
            assert result["ready"]["resumed_from_checkpoint"] == (phase == "next")
            task = result["task_id"]
            t.checkpoint(stage, result["ready"], task)
            events = chain.original.journal(stage)
            assert all(
                e["output"]["ok"] for e in events if e["type"] == "tool_finished"
            )
    assert [
        e["output"]["tool_name"] for e in events if e["type"] == "tool_finished"
    ] == ["fs.read"]
    snapshot = chain.cp(root / "day")
    assert snapshot["document_origins"][0]["sources"][0]["path"] == path
    retained = any(
        r["window"]["path"] == doc for r in snapshot.get("carried_reads", [])
    )
    assert retained == (mode != "evicted")
    requests = [req for phase, req in wire if phase == "next"]
    assert len(requests) == 2

    def note(req):
        return next(
            (
                json.loads(m["content"])
                for m in req["messages"]
                if m.get("name") == "decision_sources"
            ),
            {},
        )

    seen = [
        any(
            stamp in (m.get("content") or "")
            and (m["content"] or "").startswith("RESTORED TURN BODIES")
            for m in req["messages"]
        )
        for req in requests
    ]
    assert any(
        "Refer to archive.md" in (m.get("content") or "") and m["role"] == "tool"
        for m in requests[1]["messages"]
    )
    ref = note(requests[1]).get("changed_source_reference")
    if mode == "many":
        assert note(requests[0])["written_in_this_task"][0]["path"] == doc
        assert (
            note(requests[0])["handoff"]["outputs"][0]["mentioned_in"] == "user_message"
        )
    elif mode == "positive":
        assert seen == [False, True] and ref["whole_body_in_request"]
    else:
        assert not any(seen) and not (ref or {}).get("whole_body_in_request"), (
            mode,
            seen,
            ref,
        )
    t.write_json(root / "wire.json", wire)
    return {
        "scenario": mode,
        "retained": retained,
        "restored_stamp": seen,
        "reference": ref,
        "wire_sha256": t.digest(root / "wire.json"),
    }


async def main(args):
    t, _ = load(args.frozen)
    args.work.mkdir(parents=True)
    results = []
    for mode in ("positive", "partial", "different", "off", "large", "evicted", "many"):
        results.append(await probe(t, args.binary, args.work / mode, mode))
        t.write_json(args.work / "summary.json", results)
        print(mode, results[-1]["restored_stamp"], flush=True)


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    for k in ("binary", "work", "frozen"):
        p.add_argument("--" + k, type=Path, required=True)
    asyncio.run(main(p.parse_args()))
