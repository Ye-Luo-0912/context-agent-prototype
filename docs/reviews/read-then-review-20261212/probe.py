"""Native choice, freshness, opportunity and prefix controls. No paid requests."""

import argparse
import asyncio
import json
import shutil
import sys
from pathlib import Path
from types import SimpleNamespace

HERE = Path(__file__).resolve().parent
PREV = HERE.parent / "review-choice-20261212"
sys.path.insert(0, str(PREV))
import group
from group import FLAG, TARGET, ex, flags, load, original, paired, state

MODES = {
    5: [
        "later",
        "none",
        "same",
        "direct",
        "partial",
        "partial-next",
        "changed",
        "child-edit",
        "final-edit",
        "single",
        "invalid",
        "disabled",
        "spent",
    ],
    4: ["tight", "file-tight"],
}


def single(q):
    return any(
        m["role"] == "system"
        and "Independently answer the review question" in (m.get("content") or "")
        for m in q["messages"]
    )


def reviewer(q):
    return single(q) or group.child(q)


def wire_bytes(obj):
    return len(json.dumps(obj, ensure_ascii=False, separators=(",", ":")).encode())


def restored(q):
    return [
        m["content"]
        for m in q["messages"]
        if m["role"] == "user"
        and (m.get("content") or "").startswith("RESTORED TURN BODIES")
    ]


def inspect_call(q):
    return {
        t["function"]["name"]: t["function"]["parameters"]["properties"]
        for t in q.get("tools", [])
        if t["function"]["name"] in ("fs_read", "fs_write")
    }


async def exercise(t, args, seed, mode, arm):
    base = args.work / "frozen"
    root = args.work / t.content_hash([mode, arm])[:8]
    stage = root / "evening"
    stage.mkdir(parents=True)
    project = args.work / "project"
    if not project.exists():
        shutil.copytree(base / "files", project)
    assert t.inventory(project) == seed["files"]
    shutil.copytree(base / "state", root / "state")
    assert t.content_hash(original.tree(t, root / "state")) == seed["state"]
    rule, text, _ = paired.change(t, "threshold")
    if mode == "same":
        text = t.SOURCES[rule]
    (project / rule).write_bytes(text.encode())
    binary = getattr(args, arm)
    direct = mode in ("direct", "spent")
    standalone = mode in ("single", "file-tight")
    first = {"path": rule}
    if direct:
        first["review_handoff"] = True
    if mode == "partial":
        first.update(start_line=1, end_line=1)
    second = {"path": TARGET}
    if mode not in ("none", "direct", "disabled") and not standalone:
        second["review_handoff"] = True
    if mode == "partial-next":
        second.update(start_line=1, end_line=1)
    steps = [[("fs_read", first, "rule")], [("fs_read", second, "main")]]
    if standalone:
        steps[1] = [
            (
                "review_file",
                {"path": rule, "question": "Which condition changes eligibility?"},
                "explicit",
            )
        ]
    if mode in ("later", "none", "direct", "spent", "tight", "invalid"):
        steps.append(
            [
                (
                    "fs_write",
                    {
                        "path": TARGET,
                        "content": "Revised based on records/release.txt .\n",
                    },
                    "update",
                )
            ]
        )
    wire = []
    cursor = 0

    def reply(_, req):
        nonlocal cursor
        wire.append(req)
        if single(req):
            return paired.scripted(
                json.dumps(
                    {"observed": "SINGLE-217", "unverified": ["Only this file."]}
                )
            )
        if paired.child(req):
            if mode == "child-edit":
                (project / rule).write_bytes(b"Superseded during review.\n")
            return paired.scripted(
                json.dumps(
                    {
                        "result": "finding",
                        "finding": "RECORD-712",
                        "citations": [
                            {"path": rule, "line": 55 if mode == "invalid" else 3}
                        ],
                        "limits": ["Only supplied sources."],
                    }
                )
            )
        if cursor < len(steps):
            if cursor == 1 and mode == "changed":
                (project / rule).write_bytes(b"Replaced before dispatch.\n")
            batch = steps[cursor]
            cursor += 1
            return ex.chain.emission(batch)
        if mode == "final-edit":
            (project / rule).write_bytes(b"Replaced before delivery.\n")
        return paired.scripted("Reviewed.")

    with t.local_model(forward_request=reply) as (_, url):
        args.router.base_url = url
        profile, settings = original.profile(t, root, project, args.endpoint)
        assert settings == seed["settings"]
        cfg = t.load(profile)
        cfg["environment"][paired.FLAG] = "1"
        if mode != "disabled":
            cfg["environment"][FLAG] = "1"
        if standalone:
            cfg["environment"]["FOCUS_AGENT_FILE_REVIEW"] = "1"
        t.write_json(profile, cfg)
        result = await t.native_turn(
            binary,
            stage,
            project,
            profile,
            "loopback",
            "shift",
            t.EVENING,
            lambda n, a: t.allow(project, n, a),
            expected_task=seed["task"],
            timeout=100,
        )
        review = await t.inspect(
            binary, project, profile, "--session=shift", "--review", "--jsonl"
        )
        t.checkpoint(stage, result["ready"], seed["task"])
    t.write_json(root / "wire.json", wire)
    events = original.journal(stage)
    roles = [e["role"] for e in events if e["type"] == "model_used"]
    assert (
        result["ready"]["resumed_from_checkpoint"]
        and seed["task"] == result["task_id"] == review["task_id"]
    )
    assert roles == ["evidence_review" if reviewer(q) else "main" for q in wire]
    assert len(wire) <= seed["decisions_left"] and roles.count("evidence_review") <= 1
    parents = [q for q in wire if not reviewer(q)]
    notes = [state(q) for q in parents]
    opts = [n.get("handoff", {}).get("review_options") for n in notes]
    parts = [flags(q) for q in parents]
    outputs = [e["output"] for e in events if e["type"] == "tool_finished"]
    reads = [
        o["metadata"].get("path")
        for o in outputs
        if o["tool_name"] == "fs.read" and o["ok"]
    ]
    saved = [
        h
        for h in ex.chain.cp(stage).get("historical_evidence_reviews", [])
        if h["recipe_id"] == "review.handoff"
    ]
    notices = [
        m["content"]
        for q in parents
        for m in q["messages"]
        if m["role"] == "user"
        and any(
            s in (m.get("content") or "")
            for s in (
                "review not performed",
                "review withheld",
                "No independent file review",
            )
        )
    ]
    marker = ("SINGLE-217" if standalone else "RECORD-712") in str(parents)
    row = {
        "mode": mode,
        "arm": arm,
        "state": seed["state"],
        "binary": t.digest(binary),
        "roles": roles,
        "flags": parts,
        "options": opts,
        "reads": reads,
        "received": marker,
        "delivery": review["delivery"],
        "history": [r["call_id"] for r in saved],
        "notices": notices,
        "bytes": [wire_bytes(q) for q in wire],
        "restored_bytes": [sum(len(x.encode()) for x in restored(q)) for q in parents],
        "wire": t.digest(root / "wire.json"),
    }
    print(
        mode, arm, roles, parts, reads, marker, row["delivery"], notices[:1], flush=True
    )
    assert reads.count(rule) == 1, reads
    assert bool(roles.count("evidence_review")) == (
        mode
        in (
            "direct",
            "spent",
            "disabled",
            "single",
            "invalid",
            "child-edit",
            "final-edit",
        )
        or (mode == "later" and arm != "baseline")
    )
    if mode == "later":
        assert marker == (arm != "baseline")
        if marker:
            assert roles == ["main", "main", "evidence_review", "main", "main"]
            assert paired.check_child(t, wire, {**t.SOURCES, rule: text}) == [3]
            assert row["history"] == ["rule"]
            assert "RECORD-712" in str(parents[2]) and "RECORD-712" not in str(
                parents[:2]
            )
            assert state(parents[1])["call_id_by_path"][rule] == "rule"
            assert set(state(parents[1])["current_full_text_in_request"]) == {
                t.INTAKE,
                t.REPORT,
            }
        else:
            assert notices
    if mode == "single":
        assert marker and reads == [rule]
        q = next(q for q in wire if single(q))
        assert (
            not q.get("tools")
            and ex.STAMP not in str(q)
            and "Which condition" in str(q)
        )
    if mode in ("invalid", "child-edit"):
        assert not marker and not saved
    if mode in ("changed", "child-edit", "final-edit", "partial"):
        assert review["delivery"] == "not_delivered"
    if mode in ("same", "partial", "partial-next", "changed", "tight", "file-tight"):
        assert notices and not marker and not saved
    if mode == "spent":
        assert len(saved) == 1
    if mode == "none" or mode == "tight":
        assert not marker
    if mode != "disabled" and arm != "baseline":
        initial = inspect_call(parents[0])
        for q, options, parts_now in zip(parents, opts, parts, strict=True):
            if not q.get("tools"):
                assert not any(parts_now)
                continue
            if arm == "stable":
                tools = inspect_call(q)
                assert all(tools[k] == initial[k] for k in tools)
            if options and options["review_handoff"]:
                assert parts_now[0]
        if mode in ("later", "direct", "spent") and marker:
            at = roles.index("evidence_review")
            assert not opts[at]["review_handoff"]
        if mode in ("tight", "file-tight"):
            assert not opts[1]["review_handoff"]
            assert parts[1][0] == (arm == "stable")
        for p in (t.INTAKE, t.REPORT):
            body = "\n".join(restored(parents[0]))
            assert body.count(seed["files"][p]) == 1 and t.SOURCES[p] in body
        assert not notes[0].get("call_id_by_path")
    t.write_json(root / "out.json", row)
    project.rename(root / "completed-project")
    return row


async def main(args):
    t, _ = load(args.frozen)
    root = args.work
    root.mkdir(parents=True)
    args.router = SimpleNamespace(token="loopback")
    rows = []
    with t.local_model(
        forward_request=lambda _, req: t.forward_to(args.router, req)
    ) as (_, url):
        args.endpoint = url
        for left, modes in MODES.items():
            args.work = root / str(left)
            args.work.mkdir()
            t.LIMIT = 8 + left
            seed = await ex.prepare(t, args)
            for mode in modes:
                for arm in (
                    ["baseline", "dynamic", "stable"]
                    if mode in ("later", "none", "tight")
                    else ["stable"]
                ):
                    rows.append(await exercise(t, args, seed, mode, arm))
                    t.write_json(root / "summary.json", rows)


if __name__ == "__main__":
    p = argparse.ArgumentParser()
    for key in ("source", "frozen", "baseline", "dynamic", "stable", "work"):
        p.add_argument("--" + key, type=Path, required=True)
    asyncio.run(main(p.parse_args()))
