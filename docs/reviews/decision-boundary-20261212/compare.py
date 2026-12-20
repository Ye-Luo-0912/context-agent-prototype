"""Replay the recorded model actions once. Branch the stopped native session for each shift."""

import argparse
import asyncio
import json
import secrets
import shutil
import sys
from contextlib import nullcontext
from pathlib import Path
from types import SimpleNamespace

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent / "handoff-revalidation-20261212"))
from replay import load_driver
from write_replay import recorded

OPTIONS = {
    "FOCUS_AGENT_HANDOFF_RESERVE": "1",
    "FOCUS_AGENT_REPLY_SEARCH_REFRESH": "1",
    "FOCUS_AGENT_REPLY_SOURCE_REFRESH": "1",
}
SOURCE = {
    "day/native.jsonl": "173c28fa8d2669ccfbd5078efe58c15f67da0e4c7523cca46f343d0c2e514342",
    "day/result.json": "dd16df53c38fec84a9fdc851ab9b2930b8fdbf0b8cd3921fff6e0e18d806ad0b",
}
ARMS = ["previous", "labels", "bodies", "combined"]


def profile(t, root, project, endpoint):
    path = t.native_profile(root, project, endpoint, t.MODEL, extra_tools=t.TOOLS)
    t.configure(path, t.LIMIT)
    config = t.load(path)
    config["environment"].update(OPTIONS)
    t.write_json(path, config)
    config.pop("state_dir")
    return path, t.content_hash(config)


def tree(t, root):
    return {
        p.relative_to(root).as_posix(): t.digest(p)
        for p in sorted(root.rglob("*"))
        if p.is_file()
    }


def journal(stage):
    rows = [json.loads(l) for l in (stage / "native.jsonl").read_bytes().splitlines()]
    return [r["event"]["event"] for r in rows if r["kind"] == "event"]


async def seed(t, args):
    src = args.source
    for rel, expected in SOURCE.items():
        assert t.digest(src / rel) == expected, rel
    original = t.load(src / "day/result.json")
    frozen = t.load(HERE.parent / "decision-origin-20261212/outcomes.json")
    old = next(
        x for x in frozen["cases"] if x["case"] == "release" and x["arm"] == "candidate"
    )
    assert old["day"]["answer"] == original["answer"] and original["question"] == t.DAY
    totals = t.load(HERE.parent / "decision-origin-20261212/settlement.json")["arms"][
        "release-candidate"
    ]
    rows = [r for r in totals["rows"] if r["phase"] == "day"]
    batches = [
        [c for c in b if not c["id"].startswith("runtime-")]
        for b in recorded(src, "day")
    ]
    assert all(batches) and len(batches) == len(rows) == 8

    def action(c):
        return c["name"].replace(".", "_"), c["arguments"]

    def usage(i, _):
        r = rows[i]
        return {
            "prompt_tokens": r["input_tokens"],
            "completion_tokens": r["output_tokens"],
            "prompt_tokens_details": {"cached_tokens": r["cache_read_tokens"]},
        }

    directory = args.work / "frozen"
    directory.mkdir()
    stage = directory / "day"
    stage.mkdir()
    project = args.work / "project"
    (project / "records").mkdir(parents=True)
    for path, body in t.SOURCES.items():
        (project / path).write_bytes(body.encode())
    plans = {"day": ([action(b[0]) for b in batches], original["answer"])}
    with t.local_model(
        plans,
        usage_for_request=usage,
        additional_calls_for_request=lambda i, _: [action(c) for c in batches[i][1:]],
        tool_call_id=lambda i, j: batches[i][j]["id"],
    ) as (model, endpoint):
        args.router.base_url = endpoint
        config, settings = profile(t, directory, project, args.endpoint)
        model.update(mode="day", round=0)
        result = await t.native_turn(
            args.previous,
            stage,
            project,
            config,
            "loopback",
            "shift",
            t.DAY,
            lambda n, a: t.allow(project, n, a),
        )
        assert model["round"] == 8
        task = result["task_id"]
        review = await t.inspect(
            args.previous, project, config, "--session=shift", "--review", "--jsonl"
        )
        assert (
            review["delivery"] == "delivered"
            and review["answer"]["text"] == original["answer"]
        )
        assert [
            e["call"]
            for e in journal(stage)
            if e["type"] == "tool_started"
            and not e["call"]["id"].startswith("runtime-")
        ] == [c for b in batches for c in b]
        cp = t.checkpoint(stage, result["ready"], task)
    assert cp["anchor"] == original["checkpoint"]["anchor"]
    assert [(n["id"], n["revision"], n["text"]) for n in cp["notes"]] == [
        (n["id"], n["revision"], n["text"]) for n in original["checkpoint"]["notes"]
    ]
    assert t.inventory(project) == t.load(src / "transition.json")["before"]
    shutil.copytree(project, directory / "files")
    data = {
        "source": SOURCE,
        "checkpoint": cp["sha256"],
        "task": task,
        "settings": settings,
        "state": t.content_hash(tree(t, directory / "state")),
        "files": t.inventory(project),
        "batches": t.content_hash(batches),
        "input_left": t.LIVE_INPUT - totals["totals"]["day"]["input_tokens"],
        "decisions_left": t.LIMIT - len(batches),
    }
    t.write_json(directory / "seed.json", data)
    return data


async def evening(t, audit, args, seed_data, arm, key):
    case = arm["case"]
    label = arm["arm"]
    root = args.work / arm["slot"]
    stage = root / "evening"
    stage.mkdir(parents=True)
    frozen = args.work / "frozen"
    project = args.work / "project"
    if project.exists() and set(t.inventory(project)) != set(seed_data["files"]):
        raise RuntimeError("Unexpected files in the isolated trial workspace")
    shutil.copytree(frozen / "files", project, dirs_exist_ok=True)
    assert t.inventory(project) == seed_data["files"]
    path, body, _ = t.CHANGES[case]
    (project / path).write_bytes(body.encode())
    before = t.inventory(project)
    assert [p for p in before if before[p] != seed_data["files"][p]] == [path]
    shutil.copytree(frozen / "state", root / "state")
    assert t.content_hash(tree(t, root / "state")) == seed_data["state"]
    requests = []

    def capture(_, i, request):
        assert i == len(requests)
        requests.append(request)
        t.write_json(root / "wire.json", requests)

    admitted = []

    def admit(_):
        admitted.append(len(requests) - 1)
        t.write_json(root / "admitted.json", admitted)

    def permit(name, arguments):
        return t.allow(project, name, arguments)

    if key:
        relay_scope = t.relay_at(
            root / "meter",
            key,
            name="boundary-" + arm["slot"],
            input_limit=seed_data["input_left"],
            decisions=seed_data["decisions_left"],
            output_cap=t.OUTPUT_CAP,
            collector=admit,
        )
    else:
        relay_scope = nullcontext()
    dry = {
        "evening": (
            [("fs_read", {"path": path}), ("fs_read", {"path": "records/handoff.md"})],
            "Reviewed.",
        )
    }
    binary = getattr(args, label)
    with (
        relay_scope as relay,
        t.local_model(
            None if key else dry,
            inspect_request=capture,
            forward_request=lambda _, req: t.forward_to(relay, req) if relay else None,
        ) as (model, endpoint),
    ):
        args.router.base_url = endpoint
        config, settings = profile(t, root, project, args.endpoint)
        assert settings == seed_data["settings"]
        model.update(mode="evening", round=0)
        result = await t.native_turn(
            binary,
            stage,
            project,
            config,
            "loopback",
            "shift",
            t.EVENING,
            permit,
            expected_task=seed_data["task"],
            timeout=t.SECONDS + 60,
        )
        assert (
            result["ready"]["resumed_from_checkpoint"]
            and result["task_id"] == seed_data["task"]
        )
        review = await t.inspect(
            binary, project, config, "--session=shift", "--review", "--jsonl"
        )
        t.write_json(stage / "review.json", review)
        assert review["task_id"] == seed_data["task"]
        answer = review.get("answer") or {}
        delivered = (
            review["delivery"] == "delivered"
            and answer.get("addresses_current_instruction") is True
        )
        snap = t.checkpoint(stage, result["ready"], seed_data["task"])
    if key:
        meter = t.meter(root / "meter/wire.json", len(requests))
        assert len(admitted) == len(meter["attempts"])
    after = t.inventory(project)
    assert all(after[p] == before[p] for p in t.SOURCES)
    assert 0 < len(requests) <= seed_data["decisions_left"]
    summary = {
        "delivered": delivered,
        "answer": answer.get("text") if delivered else None,
        "checkpoint": snap,
    }
    scan = audit.scan(stage, summary, requests, [], before, t.CHANGES[case])
    evidence = scan["changed_evidence"]
    views = []
    for request in requests:
        origins = [
            m for m in request["messages"] if m.get("name") == "decision_sources"
        ]
        assert len(origins) <= 1 and all(m["role"] == "user" for m in origins)
        origin = json.loads(origins[0]["content"]) if origins else {}
        restored = "".join(
            m["content"]
            for m in request["messages"]
            if m["role"] == "user"
            and (m.get("content") or "").startswith("RESTORED TURN BODIES")
        )
        assert path + "@" + seed_data["files"][path] not in restored
        views.append(
            {
                "written": [d["path"] for d in origin.get("written_in_this_task", [])],
                "claims": origin.get("model_claims", []),
                "label_bytes": len(origins[0]["content"].encode()) if origins else 0,
                "restored_bytes": len(restored.encode()),
                "tools": len(request.get("tools", [])),
            }
        )
    assert bool(views[0]["written"]) == (label != "bodies")
    assert bool(views[0]["restored_bytes"]) == (label != "labels")
    if label in ("combined", "labels"):
        assert any(
            c["path"] == path and c["state"] == "changed"
            for n in views[0]["claims"]
            for c in n.get("changed_inputs", [])
        )
    if not key:
        assert delivered and evidence
    rereads = [
        r["path"]
        for r in scan["reads"]
        if r["path"] in t.SOURCES and seed_data["files"][r["path"]] == r["revision"]
    ]
    actions = [e["output"] for e in journal(stage) if e["type"] == "tool_finished"]
    row = {
        **arm,
        "case": case,
        "native_seconds": result["seconds"],
        "restored_task": True,
        "state_sha256": seed_data["state"],
        "initial_files": before,
        "config_sha256": settings,
        "wire_sha256": t.digest(root / "wire.json"),
        "checkpoint_sha256": snap["sha256"],
        "views": views,
        "changed_evidence": evidence,
        "repeat_original_reads": rereads,
        "model_tools": [
            o["tool_name"] for o in actions if not o["call_id"].startswith("runtime-")
        ],
        "runtime_tools": [
            o["tool_name"] for o in actions if o["call_id"].startswith("runtime-")
        ],
        "handoff_updated": after.get("records/handoff.md")
        != before["records/handoff.md"],
        "evening": {
            "answer": summary["answer"],
            "delivered": delivered,
            "records": {
                "file/" + p: (project / p).read_text(encoding="utf8", errors="replace")
                for p in after
                if p not in t.SOURCES
            },
        },
    }
    t.write_json(root / "result.json", row)
    destination = root / "completed-project"
    if (
        project.resolve() != args.work / "project"
        or destination.resolve().parent.parent != args.work
        or destination.exists()
    ):
        raise RuntimeError("Invalid branch workspace")
    project.rename(destination)
    return row


async def main(args):
    t, audit = load_driver(args.frozen)
    args.work = args.work.resolve()
    args.work.mkdir(parents=True)
    hashes = {arm: t.digest(getattr(args, arm)) for arm in ARMS if getattr(args, arm)}
    if args.live:
        assert set(hashes) == set(ARMS) and len(set(hashes.values())) == len(ARMS)
        assert hashes == t.load(HERE / "admission.json")["windows"]["binaries"]
    # Budget identity includes the native provider endpoint. Keep the same
    # loopback listener across the seed and every isolated evening run.
    args.router = SimpleNamespace(token="loopback")
    with t.local_model(
        forward_request=lambda _, req: t.forward_to(args.router, req)
    ) as (_, endpoint):
        args.endpoint = endpoint
        await compare(t, audit, args, hashes)


async def compare(t, audit, args, hashes):
    base = await seed(t, args)
    schedule = [
        {"case": case, "arm": arm, "slot": secrets.token_hex(6)}
        for case, order in [("diagnosis", ARMS), ("release", ARMS[::-1])]
        for arm in order
        if arm in hashes
    ]
    manifest = {
        "live": args.live,
        "model": t.UPSTREAM_MODEL if args.live else "scripted",
        "schedule": schedule,
        "seed": base,
        "binaries": hashes,
        "script_sha256": t.digest(Path(__file__)),
        "paid_primers": 0,
    }
    t.write_json(args.work / "manifest.json", manifest)
    results = []
    with t.scoped_key(args.work) if args.live else nullcontext() as key:
        for arm in schedule:
            results.append(await evening(t, audit, args, base, arm, key))
            t.write_json(args.work / "complete.json", results)
            print(f"Completed {len(results)}/{len(schedule)}", flush=True)


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    for k in ("frozen", "source", "work", *ARMS):
        p.add_argument("--" + k, type=Path, required=k not in ("labels", "bodies"))
    p.add_argument("--live", action="store_true")
    asyncio.run(main(p.parse_args()))
