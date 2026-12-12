"""Replay settled actions from two failed cases without provider calls."""

import argparse
import asyncio
import json
import shutil
from pathlib import Path
from types import SimpleNamespace

from chain import COPY, TARGET, emission, load, original, paired, seed

PINS = {
    "unknown": "a794059a609872683fdca855fc434493413a98f0d1d6732d307ad2a40454bfd7",
    "exception": "dc0245d2ca68959cd02b09e10b5777f8d54d8a2e8d079584247d5f618f1cbefd",
}


def actions(t, root, case):
    row = next(
        r
        for r in t.load(root / "complete.json")
        if r["build"] == "candidate" and r["case"] == case
    )
    stage = root / str(row["remaining"]) / row["slot"] / "evening"
    assert t.digest(stage / "native.jsonl") == PINS[case]
    batches = []
    for e in original.journal(stage):
        if e["type"] == "model_started":
            batches.append([])
        elif e["type"] == "tool_started":
            call = e["call"]
            assert call["name"] in ("fs.write", "fs.read", "fs.list")
            batches[-1].append(
                (call["name"].replace(".", "_"), call["arguments"], call["id"])
            )
    return [b for b in batches if b]


async def arm(t, args, initial, case, mode, binary):
    root = args.work / mode
    stage = root / "evening"
    stage.mkdir(parents=True)
    project = args.work / "project"
    if not project.exists():
        shutil.copytree(args.work / "frozen/files", project)
    assert t.inventory(project) == initial["files"]
    path, body, excerpt = paired.change(t, case)
    (project / path).write_bytes(body.encode())
    shutil.copytree(args.work / "frozen/state", root / "state")
    assert t.content_hash(original.tree(t, root / "state")) == initial["state"]
    batches = actions(t, args.trace, case)
    if mode == "partial":
        batches[0][1][1].update(start_line=1, end_line=1)
    if mode == "unread":
        batches[1] = batches[1][:1]
    if mode == "same-path":
        batches[2][1][1]["path"] = TARGET
    # For tight budgets only: choose a write if the two original reads
    # leave a tool slot. This decision is scripted and is not a quality score.
    index = 0
    wire = []

    def forward(_, req):
        nonlocal index
        wire.append(req)
        if paired.child(req):
            return paired.scripted(
                json.dumps(
                    {
                        "result": "finding",
                        "finding": "Recorded review",
                        "citations": [{"path": path, "line": 3}],
                        "limits": ["Test."],
                    }
                )
            )
        if index < len(batches):
            batch = batches[index]
            index += 1
            return emission(batch)
        if (
            case == "exception"
            and index == 2
            and any(t["function"]["name"] == "fs_write" for t in req.get("tools", []))
        ):
            index += 1
            return emission(
                [
                    (
                        "fs_write",
                        {"path": TARGET, "content": excerpt + "\n"},
                        "opportunity",
                    )
                ]
            )
        if mode == "late":
            (project / COPY).write_bytes(b"New external revision.\n")
        return paired.scripted("Reviewed the supplied files.")

    with t.local_model(forward_request=forward) as (_, url):
        args.router.base_url = url
        profile, settings = original.profile(t, root, project, args.endpoint)
        assert settings == initial["settings"]
        cfg = t.load(profile)
        cfg["environment"][paired.FLAG] = "1"
        if mode == "off":
            cfg["environment"]["FOCUS_AGENT_REPLY_SOURCE_REFRESH"] = "0"
        t.write_json(profile, cfg)
        directive = t.EVENING + (" 不要补读。" if mode == "opt-out" else "")
        result = await t.native_turn(
            binary,
            stage,
            project,
            profile,
            "loopback",
            "shift",
            directive,
            lambda n, a: t.allow(project, n, a),
            expected_task=initial["task"],
            timeout=100,
        )
        review = await t.inspect(
            binary, project, profile, "--session=shift", "--review", "--jsonl"
        )
    events = original.journal(stage)
    roles = [e["role"] for e in events if e["type"] == "model_used"]
    assert (
        result["ready"]["resumed_from_checkpoint"]
        and len(roles) <= initial["decisions_left"]
    )
    model_calls = [
        e["call"]
        for e in events
        if e["type"] == "tool_started"
        and not e["call"]["id"].startswith("runtime-")
        and e["call"]["id"] != "opportunity"
    ]
    assert model_calls == [
        {"id": i, "name": n.replace("_", "."), "arguments": a}
        for b in batches
        for n, a, i in b
    ]
    refreshed = [
        e["output"]
        for e in events
        if e["type"] == "tool_finished"
        and e["output"]["call_id"].startswith("runtime-")
    ]
    assert all(o["ok"] and o["metadata"]["runtime_source_refresh"] for o in refreshed)
    assert all(
        any(
            m.get("tool_call_id") == o["call_id"]
            and m.get("content") == o["model_content"]
            for m in wire[-1]["messages"]
        )
        for o in refreshed
    )
    t.write_json(root / "wire.json", wire)
    record = {
        "case": case,
        "mode": mode,
        "binary_sha256": t.digest(binary),
        "state": initial["state"],
        "wire": t.digest(root / "wire.json"),
        "batches": t.content_hash(model_calls),
        "roles": roles,
        "readbacks": [o["metadata"]["path"] for o in refreshed],
        "updated": t.digest(project / TARGET) != initial["files"][TARGET],
        "delivery": review["delivery"],
        "failures": [e["message"] for e in events if e["type"] == "failure"],
    }
    print(
        mode,
        record["roles"],
        record["delivery"],
        record["readbacks"],
        record["updated"],
        flush=True,
    )
    expected = {
        "tight-before": (True, 0, False),
        "tight-after": (True, 1, True),
        "before": (False, 0, True),
        "after": (True, 2, True),
        "late": (False, 2, True),
        "off": (False, 0, True),
        "opt-out": (False, 0, True),
        "partial": (False, 0, True),
        "unread": (False, 0, True),
    }
    if mode in expected:
        assert (
            review["delivery"] == "delivered",
            len(refreshed),
            record["updated"],
        ) == expected[mode], record
    if mode == "late":
        assert any(COPY in message for message in record["failures"])
    if mode == "same-path":
        assert not refreshed
    dest = root / "completed-project"
    if (
        project.resolve() != args.work / "project"
        or dest.resolve().parent.parent != args.work
        or dest.exists()
    ):
        raise RuntimeError("Unexpected folder")
    project.rename(dest)
    return record


async def main(args):
    t, _ = load(args.frozen)
    root = args.work.resolve()
    root.mkdir(parents=True)
    args.router = SimpleNamespace(token="loopback")
    results = []
    with t.local_model(
        forward_request=lambda _, req: t.forward_to(args.router, req)
    ) as (_, endpoint):
        args.endpoint = endpoint
        for case, remaining, modes in [
            (
                "unknown",
                5,
                [
                    "before",
                    "after",
                    "late",
                    "off",
                    "opt-out",
                    "partial",
                    "unread",
                    "same-path",
                ],
            ),
            ("exception", 4, ["tight-before", "tight-after"]),
        ]:
            args.work = root / str(remaining)
            args.work.mkdir()
            t.LIMIT = 8 + remaining
            start = await seed(t, args)
            for mode in modes:
                results.append(
                    await arm(
                        t,
                        args,
                        start,
                        case,
                        mode,
                        args.previous if mode.endswith("before") else args.candidate,
                    )
                )
                t.write_json(root / "summary.json", results)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("source", "trace", "frozen", "work", "previous", "candidate"):
        parser.add_argument("--" + name, type=Path, required=True)
    asyncio.run(main(parser.parse_args()))
