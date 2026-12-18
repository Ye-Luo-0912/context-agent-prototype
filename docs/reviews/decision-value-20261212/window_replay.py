"""Replay the exact investigation batches, exercise only a remaining write slot."""

import argparse
import asyncio
import json
import shutil
from pathlib import Path
from types import SimpleNamespace

from experiment import COPY, HERE, STAMP, TARGET, chain, exposure, load, paired, prepare


async def probe(t, args, seed, mode):
    stage = args.work / mode / "evening"
    stage.mkdir(parents=True)
    root = stage.parent
    project = args.work / "project"
    base = args.work / "frozen"
    if not project.is_dir():
        shutil.copytree(base / "files", project)
    assert t.inventory(project) == seed["files"]
    shutil.copytree(base / "state", root / "state")
    assert t.content_hash(chain.original.tree(t, root / "state")) == seed["state"]
    rule, body, _ = paired.change(
        t, "threshold" if mode == "no-link" else "synchronize"
    )
    (project / rule).write_bytes(body.encode())
    binary = args.measured if mode == "before" else args.final
    batches = t.load(HERE / "actions.json")["batches"]
    if mode == "inspected":
        batches[0].append(batches[1].pop())
    wire = []
    cursor = 0
    wrote = False

    def forward(_, req):
        nonlocal cursor, wrote
        wire.append(req)
        if paired.child(req):
            return paired.scripted(
                json.dumps(
                    {
                        "result": "finding",
                        "finding": "Rule changed.",
                        "citations": [{"path": rule, "line": 3}],
                        "limits": ["Other materials not reviewed."],
                    }
                )
            )
        if cursor < len(batches):
            batch = batches[cursor]
            cursor += 1
            return chain.emission(
                [(c["name"].replace(".", "_"), c["arguments"], c["id"]) for c in batch]
            )
        if (
            not wrote
            and mode in ("before", "after", "late", "spare")
            and any(s["function"]["name"] == "fs_write" for s in req.get("tools", []))
        ):
            wrote = True
            return chain.emission(
                [
                    (
                        "fs_write",
                        {
                            "path": p,
                            "content": f"Current decision under {rule} .\n{STAMP}\n",
                        },
                        f"slot-{i}",
                    )
                    for i, p in enumerate((TARGET, COPY))
                ]
            )
        if mode == "late" and wrote:
            (project / COPY).write_bytes(b"Replaced after readback.\n")
        return paired.scripted("Reviewed.")

    with t.local_model(forward_request=forward) as (_, url):
        args.router.base_url = url
        profile, settings = chain.original.profile(t, root, project, args.endpoint)
        assert settings == seed["settings"]
        cfg = t.load(profile)
        cfg["environment"][paired.FLAG] = "1"
        t.write_json(profile, cfg)
        goal = (
            t.EVENING
            if mode != "question"
            else "晚班接手。D-47 现在能发运吗？请交代原因调查的进展。"
        )
        result = await t.native_turn(
            binary,
            stage,
            project,
            profile,
            "loopback",
            "shift",
            goal,
            lambda n, a: t.allow(project, n, a),
            expected_task=seed["task"],
            timeout=100,
        )
        review = await t.inspect(
            binary, project, profile, "--session=shift", "--review", "--jsonl"
        )
    events = chain.original.journal(stage)
    assert result["ready"]["resumed_from_checkpoint"]
    assert [
        e["call"]
        for e in events
        if e["type"] == "tool_started"
        and not e["call"]["id"].startswith(("slot-", "runtime-"))
    ] == [c for b in batches for c in b]
    outputs = [e["output"] for e in events if e["type"] == "tool_finished"]
    assert all(o["ok"] for o in outputs)
    reads = [o for o in outputs if o["call_id"].startswith("runtime-refresh-")]
    assert all(
        any(
            m.get("tool_call_id") == o["call_id"] and m["content"] == o["model_content"]
            for m in wire[-1]["messages"]
        )
        for o in reads
    )
    roles = [e["role"] for e in events if e["type"] == "model_used"]
    assert len(roles) == len(wire) <= seed["decisions_left"]
    row = {
        "mode": mode,
        "roles": roles,
        "wrote": wrote,
        "readback_seen": [o["metadata"]["path"] for o in reads],
        "delivery": review["delivery"],
        "errors": [e["message"] for e in events if e["type"] == "failure"],
        "source_batches": t.content_hash(batches),
        "state": seed["state"],
        "binary": t.digest(binary),
        "wire": t.content_hash(wire),
    }
    print(mode, roles, wrote, len(reads), review["delivery"], flush=True)
    assert wrote == (mode in ("after", "late", "spare"))
    assert len(reads) == (2 if wrote else 0)
    assert ("evidence_review" in roles) == (mode not in ("after", "late"))
    if mode in ("before", "after", "late", "spare"):
        assert exposure(wire)[1]["restored_stamp"]
        assert (review["delivery"] == "delivered") == (mode != "late")
        if mode == "late":
            assert any(COPY in e for e in row["errors"])
    t.write_json(root / "wire.json", wire)
    project.rename(root / "completed-project")
    return row


async def main(args):
    t, _ = load(args.frozen)
    args.router = SimpleNamespace(token="loopback")
    root = args.work
    rows = []
    with t.local_model(
        forward_request=lambda _, req: t.forward_to(args.router, req)
    ) as (_, url):
        args.endpoint = url
        for count, modes in [
            (5, ["before", "after", "late", "no-link", "inspected", "question"]),
            (6, ["spare"]),
        ]:
            args.work = root / str(count)
            args.work.mkdir(parents=True)
            t.LIMIT = 8 + count
            seed = await prepare(t, args)
            for mode in modes:
                rows.append(await probe(t, args, seed, mode))
                t.write_json(root / "replay.json", rows)


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    for name in ("work", "source", "frozen", "baseline", "measured", "final"):
        p.add_argument("--" + name, type=Path, required=True)
    asyncio.run(main(p.parse_args()))
