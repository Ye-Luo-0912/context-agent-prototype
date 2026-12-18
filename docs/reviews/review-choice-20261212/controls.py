"""Cold session controls for parent-selected source and excerpt reviews."""

import argparse
import asyncio
import json
import shutil
import sys
from pathlib import Path
from types import SimpleNamespace

HERE = Path(__file__).resolve().parent
PREV = HERE.parent / "judgment-trial-20261212"
sys.path.insert(0, str(PREV))
from measure import ex

COPY = ex.COPY
TARGET = ex.TARGET
FLAG = "FOCUS_AGENT_HANDOFF_CHOICE"
PAIR = "Compare these document excerpts"
HEADER = "INDEPENDENT DOCUMENT REVIEW."
MODES = {
    5: [
        "pair",
        "decline",
        "on-read",
        "outside",
        "one-sided",
        "changed",
        "late",
        "partial",
        "disabled",
        "single",
        "no-readback",
        "opt-out",
    ],
    4: ["tight", "sources", "off"],
}


def paired_review(req):
    return any(
        m["role"] == "system" and (m["content"] or "").startswith(PAIR)
        for m in req["messages"]
    )


def flags(q):
    tools = {
        x["function"]["name"]: x["function"]["parameters"]["properties"]
        for x in q.get("tools", [])
    }
    return (
        "review_handoff" in tools.get("fs_read", {}),
        "review_pair" in tools.get("fs_write", {}),
    )


def state(q):
    return next(
        (
            json.loads(m["content"])
            for m in q["messages"]
            if m.get("name") == "decision_sources"
        ),
        {},
    )


async def test(t, args, seed, mode):
    base = args.work / "frozen"
    root = args.work / t.content_hash(mode)[:8]
    stage = root / "evening"
    stage.mkdir(parents=True)
    project = args.work / "project"
    if not project.exists():
        shutil.copytree(base / "files", project)
    assert t.inventory(project) == seed["files"]
    path, text, _ = ex.paired.change(t, "threshold")
    (project / path).write_bytes(text.encode())
    shutil.copytree(base / "state", root / "state")
    assert t.content_hash(ex.chain.original.tree(t, root / "state")) == seed["state"]
    docs = {
        x["path"]: x["content"]
        for x in t.load(PREV / "trajectory.json")["threshold/candidate"]["drafts"]
    }
    assert "brief.md 仍写" in docs[TARGET].splitlines()[41]
    asks = mode in ("on-read", "sources", "partial")
    check = mode not in ("off", "decline", "sources", "on-read", "partial")
    read = {"path": path}
    if asks:
        read["review_handoff"] = True
    if mode == "partial":
        read.update(start_line=1, end_line=1)
    initial = [
        ("fs_read", read, "read-rule"),
        ("fs_read", {"path": TARGET}, "read-main"),
        ("fs_read", {"path": COPY}, "read-copy"),
    ]
    edit = {"path": TARGET, "content": docs[TARGET]}
    if check:
        edit["review_pair"] = True
    writes = [("fs_write", edit, "write-main")]
    if mode != "single":
        writes.append(("fs_write", {"path": COPY, "content": docs[COPY]}, "write-peer"))
    actions = [initial, writes] if mode != "partial" else [initial]
    wire = []
    cursor = 0
    corrected = False

    def forward(_, q):
        nonlocal cursor, corrected
        wire.append(q)
        if ex.paired.child(q):
            return ex.paired.scripted(
                json.dumps(
                    {
                        "result": "finding",
                        "finding": "SOURCE-711",
                        "citations": [{"path": path, "line": 3}],
                        "limits": ["No archive."],
                    }
                )
            )
        if paired_review(q):
            if mode == "changed":
                (project / COPY).write_bytes(b"External write during child.\n")
            refs = [
                {"path": TARGET, "line": 5 if mode == "outside" else 42},
                {"path": COPY, "line": 1},
            ]
            if mode == "one-sided":
                refs = refs[:1]
            return ex.paired.scripted(
                json.dumps(
                    {
                        "result": "finding",
                        "finding": "PAIR-711",
                        "citations": refs,
                        "limits": ["Other lines unexamined."],
                    }
                )
            )
        if cursor < len(actions):
            batch = actions[cursor]
            cursor += 1
            return ex.chain.emission(batch)
        if not corrected and mode in ("pair", "late") and "PAIR-711" in str(q):
            corrected = True
            content = docs[TARGET].splitlines(keepends=True)
            content[41] = "- brief.md 已按 R9 同步。\n"
            return ex.chain.emission(
                [("fs_write", {"path": TARGET, "content": "".join(content)}, "correct")]
            )
        if mode == "late":
            (project / COPY).write_bytes(b"External write before final.\n")
        return ex.paired.scripted("Reviewed.")

    with t.local_model(forward_request=forward) as (_, url):
        args.router.base_url = url
        profile, settings = ex.chain.original.profile(t, root, project, args.endpoint)
        assert settings == seed["settings"]
        cfg = t.load(profile)
        cfg["environment"][ex.paired.FLAG] = "1"
        if mode not in ("disabled", "off"):
            cfg["environment"][FLAG] = "1"
        if mode == "no-readback":
            cfg["environment"]["FOCUS_AGENT_REPLY_SOURCE_REFRESH"] = "0"
        t.write_json(profile, cfg)
        goal = t.EVENING + (" 不要补读。" if mode == "opt-out" else "")
        result = await t.native_turn(
            args.candidate,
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
            args.candidate, project, profile, "--session=shift", "--review", "--jsonl"
        )
        t.checkpoint(stage, result["ready"], seed["task"])
    t.write_json(root / "wire.json", wire)
    events = ex.chain.original.journal(stage)
    assert (
        result["ready"]["resumed_from_checkpoint"]
        and result["task_id"] == review["task_id"] == seed["task"]
    )
    roles = [e["role"] for e in events if e["type"] == "model_used"]
    main = [q for q in wire if not (ex.paired.child(q) or paired_review(q))]
    pairs = [q for q in wire if paired_review(q)]
    sources = [q for q in wire if ex.paired.child(q)]
    history = ex.chain.cp(stage).get("historical_evidence_reviews", [])
    saved = [r for r in history if r["recipe_id"] == "review.document_pair"]
    outputs = [e["output"] for e in events if e["type"] == "tool_finished"]
    notices = [
        m["content"]
        for q in main
        for m in q["messages"]
        if (m.get("content") or "").startswith(
            ("Requested handoff review", "Document review withheld")
        )
    ]
    scans = [
        o["metadata"]["path"]
        for o in outputs
        if o["call_id"].startswith("runtime-refresh-")
    ]
    row = {
        "mode": mode,
        "roles": roles,
        "flags": [flags(q) for q in main],
        "choices": [
            state(q).get("handoff", {}).get("tool_rounds_after_action_and_review")
            for q in main
        ],
        "pair": len(pairs),
        "sources": len(sources),
        "corrected": corrected,
        "readbacks": scans,
        "delivery": review["delivery"],
        "notices": notices,
        "saved": [x["source_windows"] for x in saved],
        "wire": t.digest(root / "wire.json"),
        "bytes": [
            len(json.dumps(q, ensure_ascii=False, separators=(",", ":")).encode())
            for q in wire
        ],
        "binary": t.digest(args.candidate),
        "state": seed["state"],
    }
    print(
        mode,
        roles,
        row["flags"],
        scans,
        corrected,
        row["delivery"],
        notices,
        flush=True,
    )
    assert roles == [
        "evidence_review" if paired_review(q) or ex.paired.child(q) else "main"
        for q in wire
    ]
    assert len(roles) <= seed["decisions_left"] and len(pairs) + len(sources) <= 1
    assert bool(pairs) == (mode in ("pair", "outside", "one-sided", "changed", "late"))
    # Without selection mode the previous host policy still reviews the
    # eligible changed source. A write flag cannot turn this into a pair.
    assert bool(sources) == (mode in ("on-read", "sources", "off", "disabled"))
    assert flags(main[0]) == (
        mode not in ("disabled", "off"),
        mode not in ("disabled", "off", "opt-out", "no-readback"),
    )
    assert bool(saved) == (mode in ("pair", "late"))
    if mode not in ("disabled", "off"):
        assert row["choices"][0] == seed["decisions_left"] - 3
    if pairs:
        q = pairs[0]
        assert not q.get("tools") and [m["role"] for m in q["messages"]] == [
            "system",
            "user",
        ]
        raw = q["messages"][1]["content"]
        parts = json.loads(raw)["excerpts"]
        assert len(parts) <= 4 and {(x["path"], x["line"]) for x in parts} == {
            (TARGET, 4),
            (TARGET, 42),
            (COPY, 1),
        }
        for part in parts:
            doc = docs[part["path"]]
            assert part["text"] == doc.splitlines()[part["line"] - 1].strip()
            assert part["revision"] == t.sha256(doc.encode()).hexdigest()
        assert ex.STAMP not in raw and t.EVENING not in raw
        assert not flags(main[2])[0] and not flags(main[2])[1]
        if saved:
            assert "PAIR-711" in str(main[2]) and "PAIR-711" not in str(main[-1])
            assert saved[0]["source_digest"] == t.sha256(raw.encode()).hexdigest()
            assert all(
                not w["complete"]
                and not w["covers_file"]
                and w["start_line"] == w["end_line"]
                for w in saved[0]["source_windows"]
            )
            assert corrected and scans == [TARGET, COPY, TARGET]
        else:
            assert "PAIR-711" not in str(main)
    if mode in ("outside", "one-sided"):
        assert "citations must cover both files" in str(main)
    if mode in ("tight", "single", "partial", "opt-out", "no-readback"):
        assert notices
    if mode in ("opt-out", "no-readback"):
        assert not scans
    if mode == "decline":
        assert not pairs and not sources and scans == [TARGET, COPY]
    if mode in ("late", "changed"):
        assert any(COPY in e["message"] for e in events if e["type"] == "failure")
    assert (review["delivery"] == "delivered") == (
        mode not in ("late", "changed", "partial", "no-readback", "opt-out")
    )
    t.write_json(root / "out.json", row)
    project.rename(root / "completed-project")
    return row


async def main(args):
    t, _ = ex.load(args.frozen)
    root = args.work
    root.mkdir(parents=True)
    rows = []
    args.router = SimpleNamespace(token="loopback")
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
                if args.case and mode != args.case:
                    continue
                rows.append(await test(t, args, seed, mode))
                t.write_json(root / "summary.json", rows)


if __name__ == "__main__":
    p = argparse.ArgumentParser()
    for k in ("frozen", "source", "work", "baseline", "candidate"):
        p.add_argument("--" + k, type=Path, required=True)
    p.add_argument("--case")
    asyncio.run(main(p.parse_args()))
