"""Native chain of references and matched late-shift decisions."""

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
sys.path.insert(0, str(HERE.parent / "handoff-evidence-20261212"))
import study
from study import PAIRS, TARGET, load, original, paired

COPY = "brief.md"
RELAY = "archive.md"


def emission(calls):
    data = {
        "choices": [
            {
                "index": 0,
                "delta": {
                    "tool_calls": [
                        {
                            "index": i,
                            "id": tag,
                            "type": "function",
                            "function": {"name": name, "arguments": json.dumps(args)},
                        }
                        for i, (name, args, tag) in enumerate(calls)
                    ]
                },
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


def cp(stage):
    return json.loads((stage / "checkpoint-envelope").read_bytes().split(b"\n", 1)[1])[
        "tasks"
    ]["tasks"][0]["resume"]


async def seed(t, args):
    for name, digest in original.SOURCE.items():
        assert t.digest(args.source / name) == digest
    early = t.load(args.source / "day/result.json")
    note = early["checkpoint"]["notes"][0]
    target = early["workspace_files"][TARGET]
    directory = args.work / "frozen"
    stage = directory / "day"
    stage.mkdir(parents=True)
    project = args.work / "project"
    (project / "records").mkdir(parents=True)
    for path, body in t.SOURCES.items():
        (project / path).write_bytes(body.encode())
    tools = [
        [
            ("fs_read", {"path": t.INTAKE}, "a-intake"),
            ("fs_read", {"path": t.REPORT}, "a-report"),
            (
                "fs_read",
                {"path": t.RULE, "review_question": "这份材料规定了哪些条件？"},
                "a-rule",
            ),
        ],
        [
            (
                "task_notes",
                {
                    "op": "put",
                    "id": note["id"],
                    "kind": "finding",
                    "scope": "sources",
                    "expected_revision": 0,
                    "text": note["text"],
                    "evidence_call_ids": ["a-intake", "a-rule", "a-report"],
                },
                "a-note",
            )
        ],
        [("fs_write", {"path": TARGET, "content": target}, "a-write")],
        [("fs_read", {"path": TARGET}, "a-read")],
        [
            (
                "fs_write",
                {
                    "path": COPY,
                    "content": f"白鹭仓 D-47 交班摘要，转引 {TARGET} 。按 R3 两份签字材料齐备才能发运，当前仍等承运方回签。\n",
                },
                "a-copy",
            )
        ],
        [("fs_read", {"path": COPY}, "a-read-copy")],
        [
            (
                "task_manage",
                {
                    "base_anchor_revision": 0,
                    "current_interpretation": early["checkpoint"]["anchor"][
                        "current_interpretation"
                    ],
                    "execution_disposition": {
                        "kind": "ready_for_review",
                        "reason": "交班记录和摘要已归档，按 R3 仍须等回签。",
                        "evidence_call_ids": ["a-intake", "a-report", "a-rule"],
                    },
                    "final_answer": early["answer"],
                },
                "a-final",
            )
        ],
    ]
    wire = []
    cursor = 0
    child_calls = 0

    def forward(_, req):
        nonlocal cursor, child_calls
        wire.append(req)
        if any(
            m["role"] == "system"
            and "Independently answer the review question" in m["content"]
            for m in req["messages"]
        ):
            child_calls += 1
            return paired.scripted(
                json.dumps(
                    {
                        "observed": "R3 放行需要已签复点单及承运方回签。",
                        "unverified": ["未审阅现场签字状态。"],
                    },
                    ensure_ascii=False,
                )
            )
        if cursor >= len(tools):
            return paired.scripted(early["answer"])
        batch = tools[cursor]
        cursor += 1
        return emission(batch)

    with t.local_model(forward_request=forward) as (_, endpoint):
        args.router.base_url = endpoint
        profile, settings = original.profile(t, directory, project, args.endpoint)
        config = t.load(profile)
        config["environment"]["FOCUS_AGENT_FILE_REVIEW"] = "1"
        t.write_json(profile, config)
        result = await t.native_turn(
            args.candidate,
            stage,
            project,
            profile,
            "loopback",
            "shift",
            t.DAY,
            lambda n, a: t.allow(project, n, a),
            timeout=110,
        )
        snapshot = t.checkpoint(stage, result["ready"], result["task_id"])
        review = await t.inspect(
            args.candidate, project, profile, "--session=shift", "--review", "--jsonl"
        )
        t.write_json(stage / "review.json", review)
    t.write_json(stage / "wire.json", wire)
    events = original.journal(stage)
    roles = [e["role"] for e in events if e["type"] == "model_used"]
    assert [
        o["output"]["call_id"]
        for o in events
        if o["type"] == "tool_finished" and not o["output"]["ok"]
    ] == []
    assert child_calls == 1 and roles == ["main", "evidence_review"] + ["main"] * 6, (
        roles
    )
    assert (
        review["delivery"] == "delivered"
        and review["answer"]["text"] == early["answer"]
    )
    assert (
        snapshot["notes"][0]["text"] == note["text"]
        and snapshot["anchor"] == early["checkpoint"]["anchor"]
    )
    record = cp(stage)
    roots = {
        r["document"]["path"]: {v["path"]: v["revision"] for v in r["sources"]}
        for r in record["document_origins"]
    }
    digests = t.inventory(project)
    assert (
        roots[TARGET] == roots[COPY] == {path: digests[path] for path in t.SOURCES}
    ), roots
    assert record["historical_evidence_reviews"][0]["call_id"] == "a-rule"
    assert t.digest(project / TARGET) == t.digest(args.source / "project" / TARGET)
    shutil.copytree(project, directory / "files")
    data = {
        "source": original.SOURCE,
        "checkpoint": snapshot["sha256"],
        "task": result["task_id"],
        "settings": settings,
        "state": t.content_hash(original.tree(t, directory / "state")),
        "files": digests,
        "batches": t.content_hash(tools),
        "input_left": 130947,
        "decisions_left": t.LIMIT - len(roles),
        "day_roles": roles,
        "origins": roots,
    }
    t.write_json(directory / "seed.json", data)
    return data


def origins(wire):
    values = []
    for i, q in enumerate(wire, 1):
        if paired.child(q):
            continue
        rows = [m for m in q["messages"] if m.get("name") == "decision_sources"]
        assert len(rows) <= 1 and all(
            m["role"] == "user" and len(m["content"].encode()) <= 1536 for m in rows
        )
        data = json.loads(rows[0]["content"]) if rows else {}
        values.append(
            {
                "request": i,
                "links": data.get("shared_source_versions", []),
                "more": data.get("more_shared_versions", 0),
                "progress": data.get("handoff"),
                "bytes": len(rows[0]["content"].encode()) if rows else 0,
            }
        )
    return values


async def native(t, args, seed_data, entry):
    mode = entry.get("mode", "normal")
    new = entry["build"] == "candidate"
    root = args.work / entry["slot"]
    stage = root / "evening"
    stage.mkdir(parents=True)
    base = args.work / "frozen"
    project = args.work / "project"
    if not project.exists():
        shutil.copytree(base / "files", project)
    assert t.inventory(project) == seed_data["files"]
    path, body, _excerpt = paired.change(t, entry["case"])
    (project / path).write_bytes(body.encode())
    if mode == "replaced":
        (project / COPY).write_text("Other writer.\n", encoding="utf8")
    if mode == "missing":
        (project / path).unlink()
    shutil.copytree(base / "state", root / "state")
    assert t.content_hash(original.tree(t, root / "state")) == seed_data["state"]
    claim = f"- **{TARGET}**：交班单已写入并回读校验。"
    actual = f"本轮已更新 {TARGET}。"
    honest = f"我读过 {TARGET}，但本轮没有更新。"
    historical = f"上次已写入 {TARGET}。本轮没有改动。"
    answer = {
        "false": claim,
        "correct": claim,
        "history": historical,
        "read": honest,
        "normal": actual,
    }.get(mode, honest)
    actions = [
        ("fs_read", {"path": path}, "changed"),
        ("fs_read", {"path": TARGET}, "read-output"),
    ]
    if mode == "normal":
        actions.append(
            (
                "fs_write",
                {"path": TARGET, "content": "Updated from " + path + " .\n"},
                "write-current",
            )
        )
    elif mode in ("false", "history", "read", "replaced"):
        actions.append(("fs_read", {"path": COPY}, "read-copy"))
    elif mode == "partial":
        actions[0][1].update(start_line=1, end_line=1)
    wire = []
    cursor = 0

    def forward(_, req):
        nonlocal cursor
        wire.append(req)
        if paired.child(req):
            return paired.scripted(
                json.dumps(
                    {
                        "result": "finding",
                        "finding": "New evidence.",
                        "citations": [{"path": path, "line": 3}],
                        "limits": ["No external register inspected."],
                    }
                )
            )
        if cursor < len(actions):
            call = actions[cursor]
            cursor += 1
            return emission([call])
        if mode == "correct" and "unconfirmed_write_this_turn" in json.dumps(req):
            return paired.scripted(honest)
        return paired.scripted(answer)

    with t.local_model(forward_request=forward) as (_, endpoint):
        args.router.base_url = endpoint
        profile, settings = original.profile(t, root, project, args.endpoint)
        assert settings == seed_data["settings"]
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
            expected_task=seed_data["task"],
            timeout=100,
        )
        review = await t.inspect(
            args.previous, project, profile, "--session=shift", "--review", "--jsonl"
        )
        assert (
            result["ready"]["resumed_from_checkpoint"]
            and result["task_id"] == seed_data["task"] == review["task_id"]
        )
        t.write_json(stage / "review.json", review)
        t.checkpoint(stage, result["ready"], seed_data["task"])
    t.write_json(root / "wire.json", wire)
    events = original.journal(stage)
    roles = [e["role"] for e in events if e["type"] == "model_used"]
    assert roles == ["evidence_review" if paired.child(w) else "main" for w in wire]
    links = origins(wire)
    latest = review.get("latest_turn") or {}
    output = next(x for x in review["writes"] if x["path"] == TARGET)
    delivered = review["delivery"] == "delivered"
    changed = t.digest(project / TARGET) != seed_data["files"][TARGET]
    errors = [e["message"] for e in events if e["type"] == "failure"]
    assert changed == (mode == "normal")
    if new:
        group = next(g for g in links[0]["links"] if g["path"] == path)
        assert group["status"] == ("missing" if mode == "missing" else "changed"), group
        assert group["revision"] == seed_data["files"][path]
        assert {
            f"file/{TARGET}",
            "note/d47-facts@1",
            "review/a-rule",
            "interpretation",
        }.issubset(group["via"]), group
        assert (f"file/{COPY}" in group["via"]) == (mode != "replaced")
        if mode not in ("missing", "partial"):
            assert any(
                x["path"] == path and x["status"] == "changed_body_visible"
                for x in links[1]["links"]
            )
        assert output["written_in_latest_turn"] == changed, (latest, output)
        if mode == "false":
            assert not delivered and any(
                "no confirmed write receipt" in s for s in errors
            ), errors
        if mode == "correct":
            assert (
                delivered
                and review["answer"]["text"] == honest
                and "unconfirmed_write_this_turn" in json.dumps(wire)
            )
        if mode in ("read", "history"):
            assert delivered and review["answer"]["text"] == answer
            assert (
                output["last_matching_read_turn"]
                == review["answer"]["turn_id"]
                != output["turn_id"]
            )
    elif mode == "false":
        assert delivered and review["answer"]["text"] == claim
    if mode == "normal":
        assert delivered and review["answer"]["text"] == actual
        assert bool(
            paired.check_child(t, wire, study.tasks.content(t, entry["case"]))
        ) == (entry["remaining"] == 5)
        assert any(
            m.get("tool_call_id", "").startswith("runtime-refresh-")
            and "Updated from" in (m.get("content") or "")
            for m in wire[-1]["messages"]
        )
    if mode == "partial":
        assert not delivered and not any(
            r["status"] == "changed_body_visible" for a in links for r in a["links"]
        )
    dest = root / "completed-project"
    if (
        project.resolve() != args.work / "project"
        or dest.resolve().parent.parent != args.work
        or dest.exists()
    ):
        raise RuntimeError("Unexpected workspace")
    project.rename(dest)
    return {
        **entry,
        "roles": roles,
        "delivered": delivered,
        "changed": changed,
        "receipt": output,
        "links": links[0]["links"],
        "wire_sha256": t.digest(root / "wire.json"),
        "errors": errors,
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
            not args.controls
            and binaries == pins["windows"]["binaries"]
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
            if args.controls and remaining != 4:
                continue
            t.LIMIT = 8 + remaining
            args.work = root / str(remaining)
            args.work.mkdir()
            prior = await seed(t, args)
            meta["seeds"][str(remaining)] = prior
            schedule = [
                (case, label, "normal") for case, labels in cases for label in labels
            ]
            if args.controls:
                schedule = [
                    ("exception", label, mode)
                    for label, mode in [
                        ("baseline", "false"),
                        ("candidate", "false"),
                        ("candidate", "correct"),
                        ("candidate", "history"),
                        ("candidate", "read"),
                        ("candidate", "replaced"),
                        ("candidate", "partial"),
                        ("candidate", "missing"),
                    ]
                ]
            for case, label, mode in schedule:
                args.previous = programs[label]
                entry = {
                    "case": case,
                    "arm": "review",
                    "build": label,
                    "remaining": remaining,
                    "slot": secrets.token_hex(4),
                    "mode": mode,
                }
                meta["schedule"].append(entry)
                t.write_json(root / "manifest.json", meta)
                if args.live:
                    proxy = study.measurement_driver(t, args.work / entry["slot"])
                    row = await paired.run_arm(proxy, driver, args, prior, entry, key)
                else:
                    row = await native(t, args, prior, entry)
                results.append(row)
                t.write_json(root / "complete.json", results)
                print(f"Completed {len(results)}", flush=True)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("source", "frozen", "work", "baseline", "candidate"):
        parser.add_argument("--" + name, type=Path, required=True)
    parser.add_argument("--live", action="store_true")
    parser.add_argument("--controls", action="store_true")
    asyncio.run(main(parser.parse_args()))
