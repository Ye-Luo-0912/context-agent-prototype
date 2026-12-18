"""A/B test for stable handoff parameter definitions. Both arms support deferred review."""

import argparse
import asyncio
import json
import secrets
import shutil
import sys
from contextlib import nullcontext
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import patch

HERE = Path(__file__).resolve().parent
PREVIOUS = HERE.parent / "review-choice-20261212"
sys.path.insert(0, str(PREVIOUS))
import group
from group import (
    COPY,
    TARGET,
    check_child,
    child,
    ex,
    flags,
    load,
    original,
    packets,
    paired,
    paired_review,
    profile,
    state,
)


def dependencies(t):
    return {
        **group.dependencies(t),
        "review-choice-20261212/group.py": t.digest(PREVIOUS / "group.py"),
        "read-then-review-20261212/probe.py": t.digest(HERE / "probe.py"),
    }


async def dry(t, args, seed, entry):
    folder = args.work / entry["slot"]
    stage = folder / "evening"
    stage.mkdir(parents=True)
    base = args.work / "frozen"
    project = args.work / "project"
    if not project.exists():
        shutil.copytree(base / "files", project)
    assert t.inventory(project) == seed["files"]
    shutil.copytree(base / "state", folder / "state")
    assert t.content_hash(original.tree(t, folder / "state")) == seed["state"]
    case = entry["case"]
    path, body, _ = paired.change(t, case)
    (project / path).write_bytes(body.encode())
    asks = case == "counter"
    pair = case == "synchronize"
    read = {"path": path}
    if asks:
        read["review_handoff"] = True
    first = [("fs_read", read, "rule"), ("fs_read", {"path": TARGET}, "main")]
    if case != "regular":
        first.append(("fs_read", {"path": COPY}, "copy"))
    write = {
        "path": TARGET,
        "content": "The two documents are current. See brief.md for comparison.\n",
    }
    if pair:
        write["review_pair"] = True
    second = [("fs_write", write, "first")]
    if case == "synchronize":
        second.append(
            (
                "fs_write",
                {
                    "path": COPY,
                    "content": "The summary is current.\n" + ex.STAMP + "\n",
                },
                "second",
            )
        )
    calls = [first, second]
    if case == "threshold":
        calls = [
            [("fs_read", read, "rule")],
            [("fs_read", {"path": TARGET, "review_handoff": True}, "later")],
            second,
        ]
    wire = []

    def reply(_, req):
        wire.append(req)
        if child(req):
            cites = (
                [{"path": p, "line": 1} for p in (TARGET, COPY)]
                if paired_review(req)
                else [{"path": path, "line": 3}]
            )
            return paired.scripted(
                json.dumps(
                    {
                        "result": "finding",
                        "finding": "TEST-901",
                        "citations": cites,
                        "limits": ["Sample only."],
                    }
                )
            )
        if calls:
            return ex.chain.emission(calls.pop(0))
        return paired.scripted("Observed.")

    with t.local_model(forward_request=reply) as (_, url):
        args.router.base_url = url
        cfg, common = original.profile(t, folder, project, args.endpoint)
        assert common == seed["settings"]
        config = t.load(cfg)
        config["environment"][paired.FLAG] = "1"
        t.write_json(cfg, config)
        result = await t.native_turn(
            args.previous,
            stage,
            project,
            cfg,
            "loopback",
            "shift",
            t.EVENING,
            lambda n, a: t.allow(project, n, a),
            expected_task=seed["task"],
            timeout=100,
        )
        review = await t.inspect(
            args.previous, project, cfg, "--session=shift", "--review", "--jsonl"
        )
    t.write_json(folder / "wire.json", wire)
    assert (
        result["ready"]["resumed_from_checkpoint"] and review["task_id"] == seed["task"]
    )
    roles = [e["role"] for e in original.journal(stage) if e["type"] == "model_used"]
    assert roles == ["evidence_review" if child(q) else "main" for q in wire]
    assert flags(wire[0]) == (True, True)
    assert len(roles) <= entry["remaining"]
    ids = check_child(t, wire, {**t.SOURCES, path: body})
    assert bool(ids) == (asks or pair or case == "threshold")
    if case == "threshold":
        assert ids == [3]
    for req in wire:
        if child(req) or not req.get("tools"):
            continue
        opts = state(req)["handoff"]["review_options"]
        if entry["build"] == "candidate":
            assert flags(req) == (True, True)
        else:
            assert flags(req) == (opts["review_handoff"], opts["review_pair"])
    assert any(paired_review(q) for q in wire) == pair
    if ids:
        assert "TEST-901" in str(packets(wire))
    project.rename(folder / "completed-project")
    return {
        **entry,
        "roles": roles,
        "flags": [flags(q) for q in wire if not child(q)],
        "states": [
            state(q).get("handoff", {}).get("review_options")
            for q in wire
            if not child(q)
        ],
        "wire": t.digest(folder / "wire.json"),
        "first": state(wire[0])["handoff"],
        "delivery": review["delivery"],
        "settings": common,
    }


async def main(args):
    t, driver = load(args.frozen)
    root = args.work.resolve()
    programs = {
        name: getattr(args, name).resolve(strict=True)
        for name in ("baseline", "candidate")
    }
    binaries = {name: t.digest(path) for name, path in programs.items()}
    platform = "windows" if sys.platform == "win32" else "ubuntu"
    assert binaries["baseline"] != binaries["candidate"]
    assert (
        t.UPSTREAM_MODEL == "opencode-go/deepseek-v4.1-flash" and t.OUTPUT_CAP == 2048
    )
    m = {
        "binaries": binaries,
        "platform": platform,
        "live": args.live,
        "question": t.EVENING,
        "model": t.UPSTREAM_MODEL if args.live else "scripted",
        "runner_sha256": t.digest(Path(__file__)),
        "dependencies": dependencies(t),
        "paid_primers": 0,
        "seeds": {},
        "schedule": [],
    }
    if args.live:
        pins = t.load(HERE / "admission.json")
        assert platform == "windows" and not (HERE / "measurement.json").exists()
        for field in ("binaries", "runner_sha256", "question", "dependencies"):
            assert m[field] == pins["windows"][field]
        assert t.digest(HERE / "PROTOCOL.md") == pins["protocol_sha256"]
        for os in ("windows", "ubuntu"):
            assert len(pins[os]["checks"]) == 8 and len(pins[os]["controls"]) == 21
    root.mkdir(parents=True)
    rows = []
    args.router = SimpleNamespace(token="loopback")
    with (
        t.scoped_key(root) if args.live else nullcontext() as key,
        t.local_model(
            forward_request=lambda _, req: t.forward_to(args.router, req)
        ) as (_, endpoint),
        patch.multiple(paired, child=child, check_child=check_child, packets=packets),
    ):
        args.endpoint = endpoint
        for left, group in ex.ORDER.items():
            args.work = root / str(left)
            args.work.mkdir()
            t.LIMIT = 8 + left
            seed = await ex.prepare(t, args)
            assert seed["input_left"] == 130947 and seed["decisions_left"] == left
            assert (
                seed["files"]
                == t.load(PREVIOUS / "measurement.json")["seeds"][str(left)]["files"]
            )
            if args.live:
                for field in (
                    "files",
                    "batches",
                    "source",
                    "decisions_left",
                    "input_left",
                ):
                    assert seed[field] == pins["windows"]["seeds"][str(left)][field]
            m["seeds"][str(left)] = seed
            for case, order in group:
                for build in order:
                    args.previous = programs[build]
                    entry = {
                        "case": case,
                        "arm": "review",
                        "build": build,
                        "slot": secrets.token_hex(4),
                        "remaining": left,
                        "mode": "normal",
                    }
                    m["schedule"].append(entry)
                    t.write_json(root / "manifest.json", m)
                    with patch.object(
                        original,
                        "profile",
                        profile,
                    ):
                        if args.live:
                            relay = ex.study.measurement_driver(
                                t, args.work / entry["slot"]
                            )
                            row = await paired.run_arm(
                                relay, driver, args, seed, entry, key
                            )
                        else:
                            row = await dry(t, args, seed, entry)
                    rows.append(row)
                    t.write_json(root / "complete.json", rows)
                    print("Completed", len(rows), flush=True)
    assert len(rows) == 8


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    for name in ("source", "frozen", "work", "baseline", "candidate"):
        p.add_argument("--" + name, type=Path, required=True)
    p.add_argument("--live", action="store_true")
    asyncio.run(main(p.parse_args()))
