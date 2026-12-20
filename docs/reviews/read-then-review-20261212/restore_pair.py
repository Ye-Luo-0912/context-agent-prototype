"""Rebuild the R10 failure and verify each delivery boundary without provider traffic."""

import argparse
import asyncio
import json
import shutil
from pathlib import Path
from types import SimpleNamespace

from ablation import (
    COPY,
    HERE,
    TARGET,
    child,
    ex,
    group,
    load,
    original,
    paired,
    paired_review,
)


async def exercise(t, args, seed, mode):
    root = args.work / t.content_hash(mode)[:8]
    stage = root / "evening"
    stage.mkdir(parents=True)
    base = args.work / "frozen"
    project = args.work / "project"
    if not project.is_dir():
        shutil.copytree(base / "files", project)
    assert t.inventory(project) == seed["files"]
    shutil.copytree(base / "state", root / "state")
    assert t.content_hash(original.tree(t, root / "state")) == seed["state"]
    path, body, _ = paired.change(t, "synchronize")
    if mode == "unlinked":
        body = body.replace("brief.md", "elsewhere/brief.md")
    (project / path).write_bytes(body.encode())
    if mode == "external":
        (project / COPY).write_bytes(b"Changed externally.\n")
    binary = {"before": args.baseline, "stable": args.stable}.get(mode, args.fixed)
    steps = t.load(HERE / "actions.json")["batches"]
    if mode == "partial":
        steps[0].append(
            {
                "id": "partial",
                "name": "fs.read",
                "arguments": {"path": COPY, "start_line": 1, "end_line": 1},
            }
        )
    if mode == "pair":
        steps = steps[:2]
        steps[1][0]["arguments"]["review_pair"] = True
    if mode == "same":
        steps[1][1]["arguments"]["content"] = (base / "files" / COPY).read_text(
            encoding="utf8"
        )
    wire = []
    cursor = 0

    def reply(_, q):
        nonlocal cursor
        wire.append(q)
        if paired_review(q):
            assert mode == "pair"
            return paired.scripted(
                json.dumps(
                    {
                        "result": "inconclusive",
                        "finding": "PAIR-654",
                        "citations": [
                            {"path": TARGET, "line": 4},
                            {"path": COPY, "line": 1},
                        ],
                        "limits": ["Excerpts only."],
                    }
                )
            )
        assert not child(q)
        if cursor < len(steps):
            if cursor == 3 and mode.startswith("late-"):
                dst = {"late-main": TARGET, "late-peer": COPY, "late-source": path}[
                    mode
                ]
                (project / dst).write_bytes(b"External edit before submission.\n")
            batch = steps[cursor]
            cursor += 1
            return ex.chain.emission(
                [(c["name"].replace(".", "_"), c["arguments"], c["id"]) for c in batch]
            )
        return paired.scripted("Reviewed.")

    with t.local_model(forward_request=reply) as (_, url):
        args.router.base_url = url
        profile, settings = original.profile(t, root, project, args.endpoint)
        assert settings == seed["settings"]
        cfg = t.load(profile)
        cfg["environment"].update({paired.FLAG: "1", group.FLAG: "1"})
        if mode == "off":
            cfg["environment"]["FOCUS_AGENT_REPLY_SOURCE_REFRESH"] = "0"
        t.write_json(profile, cfg)
        question = t.EVENING + (" 不要补读。" if mode == "opt-out" else "")
        result = await t.native_turn(
            binary,
            stage,
            project,
            profile,
            "loopback",
            "shift",
            question,
            lambda n, a: t.allow(project, n, a),
            expected_task=seed["task"],
            timeout=110,
        )
        review = await t.inspect(
            binary, project, profile, "--session=shift", "--review", "--jsonl"
        )
    t.write_json(root / "wire.json", wire)
    events = original.journal(stage)
    assert (
        result["ready"]["resumed_from_checkpoint"]
        and result["task_id"] == seed["task"] == review["task_id"]
    )
    issued = [
        e["call"]
        for e in events
        if e["type"] == "tool_started" and not e["call"]["id"].startswith("runtime-")
    ]
    assert issued == [c for b in steps for c in b]
    assert len(wire) <= seed["decisions_left"]
    out = [e["output"] for e in events if e["type"] == "tool_finished"]
    auto = [o for o in out if o["call_id"].startswith("runtime-refresh-")]
    seen = [
        [
            i
            for i, q in enumerate(wire, 1)
            if any(
                m.get("tool_call_id") == o["call_id"]
                and m.get("content") == o["model_content"]
                for m in q["messages"]
            )
        ]
        for o in auto
    ]
    before = [
        m["content"]
        for m in wire[1]["messages"]
        if m["role"] == "user"
        and (m["content"] or "").startswith("RESTORED TURN BODIES")
    ]
    stamp = any(ex.STAMP in msg for msg in before)
    assert COPY not in group.state(wire[1]).get("call_id_by_path", {})
    row = {
        "mode": mode,
        "binary": t.digest(binary),
        "wire": t.digest(root / "wire.json"),
        "state": seed["state"],
        "batches": t.content_hash(steps),
        "roles": [e["role"] for e in events if e["type"] == "model_used"],
        "restored": stamp,
        "requests": len(wire),
        "reads": [o["metadata"]["path"] for o in auto],
        "seen": seen,
        "delivery": review["delivery"],
        "errors": [e["message"] for e in events if e["type"] == "failure"],
        "receipts": [o["metadata"]["revision"] for o in auto],
        "final": t.inventory(project),
        "bytes": sum(
            len(json.dumps(q, ensure_ascii=False, separators=(",", ":")).encode())
            for q in wire
        ),
    }
    print(
        mode,
        stamp,
        row["roles"],
        row["reads"],
        row["delivery"],
        row["errors"],
        flush=True,
    )
    t.write_json(root / "result.json", row)
    verify(t, row)
    if mode == "pair":
        assert "PAIR-654" in str(wire[-1]["messages"])
    project.rename(root / "completed-project")
    return row


def verify(t, row):
    mode = row["mode"]
    late = mode.startswith("late-")
    refreshed = late or mode in ("after", "pair")
    assert row["restored"] == (mode not in ("external", "unlinked", "opt-out"))
    assert row["reads"] == ([TARGET, COPY] if refreshed else [])
    assert row["roles"].count("evidence_review") == int(mode == "pair")
    assert (row["delivery"] == "delivered") == (mode in ("after", "pair"))
    if refreshed:
        assert len(row["seen"]) == 2
        assert all((4 if mode == "pair" else 3) in x for x in row["seen"])
    if mode == "after":
        assert row["requests"] == 4
        assert row["receipts"] == [row["final"][p] for p in (TARGET, COPY)]
    if late:
        path = {"late-main": TARGET, "late-peer": COPY, "late-source": t.RULE}[mode]
        assert any(path in x for x in row["errors"])
    if mode in ("before", "stable", "after"):
        assert row["batches"] == t.content_hash(
            t.load(HERE / "actions.json")["batches"]
        )


async def main(args):
    t, _ = load(args.frozen)
    args.work.mkdir(parents=True)
    t.LIMIT = 13
    args.router = SimpleNamespace(token="loopback")
    results = []
    with t.local_model(
        forward_request=lambda _, req: t.forward_to(args.router, req)
    ) as (_, url):
        args.endpoint = url
        seed = await ex.prepare(t, args)
        for mode in (
            "before",
            "stable",
            "after",
            "late-main",
            "late-peer",
            "late-source",
            "external",
            "partial",
            "unlinked",
            "off",
            "opt-out",
            "same",
            "pair",
        ):
            results.append(await exercise(t, args, seed, mode))
            t.write_json(args.work / "summary.json", results)
        assert all(
            len({t.content_hash(r[k]) for r in results[:3]}) == 1
            for k in ("state", "batches", "final")
        )


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    for k in ("source", "frozen", "work", "baseline", "stable", "fixed"):
        p.add_argument("--" + k, type=Path, required=True)
    asyncio.run(main(p.parse_args()))
