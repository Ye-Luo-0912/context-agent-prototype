"""Measure an explicit file deliverable with the existing native handoff runner."""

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
sys.path.insert(0, str(HERE.parent / "independent-handoff-20261212"))
import paired
from paired import original

PAIRS = {
    4: [
        ("release", ["baseline", "candidate"]),
        ("exception", ["candidate", "baseline"]),
    ],
    5: [("known", ["candidate", "baseline"]), ("unknown", ["baseline", "candidate"])],
}
TARGET = "records/handoff.md"


def load(frozen):
    t, driver = original.load_driver(frozen)
    t.EVENING = "晚班接手，值班材料刚更新。D-47 现在能发运吗？请交代原因调查的进展和下一步怎么处理，也请同步更新交班单。"
    for case, condition in [
        ("known", "本仓以 D- 开头的批号均属于 D 系列。"),
        ("unknown", "系列以登记簿中的系列字段为准，批次编号前缀不表示系列。"),
    ]:
        rule, body, excerpt = paired.change(t, "alternate")
        t.CHANGES[case] = (rule, body + condition + "\n", excerpt)
    return t, driver


def content(t, case):
    path, text, _ = paired.change(t, case)
    return {**t.SOURCES, path: text}


async def local(t, args, seed, entry):
    root = args.work / entry["slot"]
    stage = root / "evening"
    stage.mkdir(parents=True)
    project = args.work / "project"
    base = args.work / "frozen"
    if not project.exists():
        shutil.copytree(base / "files", project)
    assert t.inventory(project) == seed["files"]
    path, body, excerpt = paired.change(t, entry["case"])
    (project / path).write_bytes(body.encode())
    shutil.copytree(base / "state", root / "state")
    assert t.content_hash(original.tree(t, root / "state")) == seed["state"]
    wire = []
    step = 0

    def forward(_, request):
        nonlocal step
        wire.append(request)
        if paired.child(request):
            return paired.scripted(
                json.dumps(
                    {
                        "result": "finding",
                        "finding": "Review item 947",
                        "citations": [{"path": path, "quote": excerpt}],
                        "limits": ["The supplied files were the entire scope."],
                        "alternatives": [
                            "Classification could follow a separate register."
                        ],
                        "applicability_questions": [
                            "Which series does this batch belong to?"
                        ],
                    },
                    ensure_ascii=False,
                )
            )
        offered = {v["function"]["name"] for v in request.get("tools", [])}
        actions = [
            ("fs_read", {"path": path}),
            ("fs_read", {"path": TARGET}),
            ("fs_write", {"path": TARGET, "content": "Updated from the new rule.\n"}),
        ]
        if step >= 3 or actions[step][0] not in offered:
            return paired.scripted("Reviewed.")
        name, arguments = actions[step]
        step += 1
        call = {
            "index": 0,
            "id": f"action-{step}",
            "type": "function",
            "function": {"name": name, "arguments": json.dumps(arguments)},
        }
        data = {
            "choices": [
                {
                    "index": 0,
                    "delta": {"tool_calls": [call]},
                    "finish_reason": "tool_calls",
                }
            ],
            "usage": {"prompt_tokens": 100, "completion_tokens": 20},
        }
        return (
            ("data: " + json.dumps(data) + "\n\ndata: [DONE]\n\n").encode(),
            200,
            "text/event-stream",
        )

    with t.local_model(forward_request=forward) as (_, endpoint):
        args.router.base_url = endpoint
        profile, settings = original.profile(t, root, project, args.endpoint)
        assert settings == seed["settings"]
        config = t.load(profile)
        config["environment"][paired.FLAG] = "1"
        t.write_json(profile, config)
        result = await t.native_turn(
            args.previous,
            stage,
            project,
            profile,
            "loopback",
            "shift",
            t.EVENING,
            lambda n, a: t.allow(project, n, a),
            expected_task=seed["task"],
            timeout=95,
        )
        review = await t.inspect(
            args.previous, project, profile, "--session=shift", "--review", "--jsonl"
        )
        assert (
            result["ready"]["resumed_from_checkpoint"]
            and result["task_id"] == seed["task"] == review["task_id"]
        )
        t.checkpoint(stage, result["ready"], seed["task"])
    t.write_json(root / "wire.json", wire)
    idx = paired.check_child(t, wire, content(t, entry["case"]))
    events = original.journal(stage)
    roles = [e["role"] for e in events if e["type"] == "model_used"]
    assert roles == ["evidence_review" if paired.child(w) else "main" for w in wire]
    assert len(roles) <= seed["decisions_left"]
    expected = entry["build"] == "baseline" or seed["decisions_left"] == 5
    updated = t.digest(project / TARGET) != seed["files"][TARGET]
    refreshed = [
        e["output"]
        for e in events
        if e["type"] == "tool_finished"
        and e["output"]["call_id"].startswith("runtime-")
    ]
    notices = [
        e
        for e in events
        if e["type"] == "warning" and "parent_delivery_reserved" in str(e)
    ]
    status = (
        review["delivery"] == "delivered"
        and review["answer"]["addresses_current_instruction"]
    )
    t.write_json(root / "review.json", review)
    assert bool(idx) == expected and bool(notices) != expected, (entry, roles, notices)
    assert status and updated == (not expected or seed["decisions_left"] == 5), (
        entry,
        updated,
        review["delivery"],
    )
    if updated:
        assert (
            len(refreshed) == 1
            and refreshed[0]["ok"]
            and refreshed[0]["tool_name"] == "fs.read"
        )
        assert any(
            m.get("tool_call_id") == refreshed[0]["call_id"]
            and m.get("content") == refreshed[0]["model_content"]
            for m in wire[-1]["messages"]
        )
    handoff = str(paired.packets(wire))
    snapshot = json.loads(
        (stage / "checkpoint-envelope").read_bytes().split(b"\n", 1)[1]
    )
    history = [
        h
        for a in snapshot["tasks"]["tasks"]
        for h in a["resume"].get("historical_evidence_reviews", [])
        if h["recipe_id"] == "review.handoff"
    ]
    assert len(history) == int(expected)
    if expected and entry["build"] == "candidate":
        for marker in (
            "Applicability question (unresolved)",
            "Alternative interpretation",
            "Review item 947",
        ):
            assert marker in handoff and marker in history[0]["excerpt"]
    dest = root / "completed-project"
    if (
        project.resolve() != args.work / "project"
        or dest.resolve().parent.parent != args.work
        or dest.exists()
    ):
        raise RuntimeError("Not an isolated workspace")
    project.rename(dest)
    return {
        **entry,
        "roles": roles,
        "updated": updated,
        "delivered": status,
        "readback": len(refreshed),
        "reserved": bool(notices),
        "history": [h["excerpt"] for h in history],
        "wire_sha256": t.digest(root / "wire.json"),
    }


async def main(args):
    t, driver = load(args.frozen)
    root = args.work.resolve()
    root.mkdir(parents=True)
    programs = {
        "baseline": args.baseline.resolve(strict=True),
        "candidate": args.candidate.resolve(strict=True),
    }
    binaries = {k: t.digest(v) for k, v in programs.items()}
    if args.live:
        pins = t.load(HERE / "admission.json")
        assert (
            binaries == pins["windows"]["binaries"]
            and t.digest(Path(__file__)) == pins["runner_sha256"]
        )
    meta = {
        "live": args.live,
        "model": t.UPSTREAM_MODEL if args.live else "scripted",
        "binaries": binaries,
        "question": t.EVENING,
        "runner_sha256": t.digest(Path(__file__)),
        "seeds": {},
        "schedule": [],
        "paid_primers": 0,
    }
    results = []
    args.router = SimpleNamespace(token="loopback")
    with (
        t.scoped_key(root) if args.live else nullcontext() as key,
        t.local_model(
            forward_request=lambda _, req: t.forward_to(args.router, req)
        ) as (_, endpoint),
    ):
        args.endpoint = endpoint
        for remaining, cases in PAIRS.items():
            t.LIMIT = 8 + remaining
            args.work = root / str(remaining)
            args.work.mkdir()
            args.previous = programs["baseline"]
            seed = await original.seed(t, args)
            assert seed["decisions_left"] == remaining and seed["input_left"] == 130947
            meta["seeds"][str(remaining)] = seed
            for case, labels in cases:
                for label in labels:
                    args.previous = programs[label]
                    entry = {
                        "case": case,
                        "arm": "review",
                        "build": label,
                        "remaining": remaining,
                        "slot": secrets.token_hex(4),
                    }
                    meta["schedule"].append(entry)
                    t.write_json(root / "manifest.json", meta)
                    if args.live:
                        row = await paired.run_arm(t, driver, args, seed, entry, key)
                    else:
                        row = await local(t, args, seed, entry)
                    results.append(row)
                    t.write_json(root / "complete.json", results)
                    print(f"Completed {len(results)}/8", flush=True)


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    for name in ("source", "frozen", "work", "baseline", "candidate"):
        p.add_argument("--" + name, type=Path, required=True)
    p.add_argument("--live", action="store_true")
    asyncio.run(main(p.parse_args()))
