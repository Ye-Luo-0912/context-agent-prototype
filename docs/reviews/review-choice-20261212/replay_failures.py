"""Replay the two missed deliveries with the recorded tools on fresh native state."""

import argparse
import asyncio
import json
import shutil
from pathlib import Path
from types import SimpleNamespace

from group import FLAG, HERE, child, ex, load, original, paired


async def exercise(t, args, seed, mode):
    case = "threshold" if mode.startswith("early-") else "synchronize"
    folder = args.work / t.content_hash(mode)[:8]
    stage = folder / "evening"
    stage.mkdir(parents=True)
    base = args.work / "frozen"
    project = args.work / "project"
    if not project.exists():
        shutil.copytree(base / "files", project)
    assert t.inventory(project) == seed["files"]
    shutil.copytree(base / "state", folder / "state")
    assert t.content_hash(original.tree(t, folder / "state")) == seed["state"]
    path, text, _ = paired.change(t, case)
    (project / path).write_bytes(text.encode())
    sample = t.load(HERE / "actions.json")[case]
    batches = sample["batches"]
    version = (
        mode.split("-")[-1]
        if mode.startswith("early-")
        else mode
        if mode in ("before", "after")
        else "after"
    )
    binary = {
        "before": args.baseline if case == "threshold" else args.measured,
        "after": args.fixed,
    }[version]
    wire = []
    index = 0

    def model_reply(_, req):
        nonlocal index
        wire.append(req)
        assert not child(req)
        if index < len(batches):
            batch = batches[index]
            index += 1
            return ex.chain.emission(
                [(c["name"].replace(".", "_"), c["arguments"], c["id"]) for c in batch]
            )
        if mode in ("late-file", "late-peer", "late-member"):
            p = {
                "late-file": ex.TARGET,
                "late-peer": ex.COPY,
                "late-member": "records/new.txt",
            }[mode]
            (project / p).write_bytes(b"R10 changed after final input.\n")
        return paired.scripted("Reviewed.")

    with t.local_model(forward_request=model_reply) as (_, url):
        args.router.base_url = url
        profile, common = original.profile(t, folder, project, args.endpoint)
        assert common == seed["settings"]
        cfg = t.load(profile)
        cfg["environment"][paired.FLAG] = "1"
        if mode != "early-before":
            cfg["environment"][FLAG] = "1"
        if mode == "no-search":
            cfg["environment"]["FOCUS_AGENT_REPLY_SEARCH_REFRESH"] = "0"
        if mode == "no-read":
            cfg["environment"]["FOCUS_AGENT_REPLY_SOURCE_REFRESH"] = "0"
        t.write_json(profile, cfg)
        res = await t.native_turn(
            binary,
            stage,
            project,
            profile,
            "loopback",
            "shift",
            t.EVENING,
            lambda n, a: t.allow(project, n, a),
            expected_task=seed["task"],
            timeout=110,
        )
        review = await t.inspect(
            binary, project, profile, "--session=shift", "--review", "--jsonl"
        )
    t.write_json(folder / "wire.json", wire)
    assert res["ready"]["resumed_from_checkpoint"] and res["task_id"] == seed["task"]
    events = original.journal(stage)
    calls = [e["call"] for e in events if e["type"] == "tool_started"]
    issued = [c for c in calls if not c["id"].startswith("runtime-")]
    assert issued == [c for b in batches for c in b]
    outputs = [e["output"] for e in events if e["type"] == "tool_finished"]
    auto = [o for o in outputs if o["call_id"].startswith("runtime-")]
    assert all(o["ok"] for o in auto)
    visible = [
        [
            i
            for i, q in enumerate(wire, 1)
            if any(
                m.get("tool_call_id") == o["call_id"]
                and m["content"] == o["model_content"]
                for m in q["messages"]
            )
        ]
        for o in auto
    ]
    row = {
        "case": case,
        "mode": mode,
        "binary": t.digest(binary),
        "state": seed["state"],
        "batches": t.content_hash(batches),
        "wire": t.digest(folder / "wire.json"),
        "requests": len(wire),
        "runtime": [o["tool_name"] for o in auto],
        "seen": visible,
        "bytes": sum(
            len(json.dumps(q, ensure_ascii=False, separators=(",", ":")).encode())
            for q in wire
        ),
        "delivery": review["delivery"],
        "errors": [e["message"] for e in events if e["type"] == "failure"],
        "tool_failures": [o["summary"] for o in outputs if not o["ok"]],
        "final": t.inventory(project),
    }
    assert len(wire) == 5
    assert (row["delivery"] == "delivered") == (mode in ("after", "early-after"))
    if case == "synchronize":
        expected = [] if mode == "no-search" else ["search.grep"]
        if mode not in ("before", "no-read"):
            expected += ["fs.read", "fs.read"]
        assert row["runtime"] == expected and all(5 in seq for seq in visible)
        if mode in ("late-member", "no-search"):
            assert any("search results are unconfirmed" in msg for msg in row["errors"])
        if mode in ("late-file", "late-peer"):
            assert any(
                (ex.TARGET if mode == "late-file" else ex.COPY) in msg
                for msg in row["errors"]
            )
    else:
        assert row["runtime"] == ([] if mode == "early-before" else ["fs.read"])
        assert any("task.notes refused" in msg for msg in row["tool_failures"])
    print(mode, row["runtime"], visible, row["delivery"], row["errors"], flush=True)
    t.write_json(folder / "out.json", row)
    project.rename(folder / "completed-project")
    return row


async def main(args):
    t, _ = load(args.frozen)
    t.LIMIT = 13
    root = args.work
    root.mkdir(parents=True)
    args.router = SimpleNamespace(token="loopback")
    results = []
    with t.local_model(
        forward_request=lambda _, req: t.forward_to(args.router, req)
    ) as (_, url):
        args.endpoint = url
        seed = await ex.prepare(t, args)
        for mode in [
            "before",
            "after",
            "late-file",
            "late-peer",
            "late-member",
            "no-search",
            "no-read",
            "early-before",
            "early-after",
        ]:
            results.append(await exercise(t, args, seed, mode))
            t.write_json(root / "summary.json", results)
    for before, after in [(results[0], results[1]), (results[-2], results[-1])]:
        assert all(
            before[k] == after[k] for k in ("batches", "final", "state", "requests")
        )


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    for key in ("source", "frozen", "work", "baseline", "measured", "fixed"):
        p.add_argument("--" + key, type=Path, required=True)
    asyncio.run(main(p.parse_args()))
