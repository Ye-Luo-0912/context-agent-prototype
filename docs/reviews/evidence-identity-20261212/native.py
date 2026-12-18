"""Native cold replay of the three public handoff failures. No provider calls."""

import argparse
import asyncio
import json
import re
import shutil
import sys
from pathlib import Path
from types import SimpleNamespace

HERE = Path(__file__).resolve().parent
TRIAL = HERE.parent / "judgment-trial-20261212"
sys.path.insert(0, str(TRIAL))
from measure import ex

MAIN = ex.TARGET
OTHER = ex.COPY
MODES = {
    4: ["revision", "partial", "missing", "replaced", "stable"],
    5: [
        "reference",
        "context",
        "unknown",
        "pair",
        "peer-edit",
        "same-version",
        "late-main",
        "late-peer",
        "late-rule",
        "already",
        "single",
        "readonly",
    ],
    6: ["spare"],
}


def state(q):
    labels = [m for m in q["messages"] if m.get("name") == "decision_sources"]
    assert len(labels) <= 1
    if not labels:
        return {}
    m = labels[0]
    assert m["role"] == "user" and len(m["content"].encode()) <= 1536
    return json.loads(m["content"])


def ids(q):
    return {
        path: key
        for msg in q["messages"]
        if msg["role"] == "user"
        for key, path in re.findall(
            r"\[ToolObservation \| Turn \| (?:context_)?id=([\w-]+) \| path=([^@\n]+)@",
            msg.get("content") or "",
        )
    }


async def exercise(t, args, seed, mode, build):
    root = args.work / t.content_hash([mode, build])[:8]
    stage = root / "evening"
    stage.mkdir(parents=True)
    project = args.work / "project"
    frozen = args.work / "frozen"
    if not project.is_dir():
        shutil.copytree(frozen / "files", project)
    assert t.inventory(project) == seed["files"]
    shutil.copytree(frozen / "state", root / "state")
    assert t.content_hash(ex.chain.original.tree(t, root / "state")) == seed["state"]
    short = seed["decisions_left"] == 4
    submit = mode in ("reference", "context", "unknown")
    case = (
        "counter"
        if short
        else "synchronize"
        if submit or mode == "already"
        else "threshold"
    )
    arm = "candidate" if case == "threshold" else "baseline"
    name = case + "/" + arm
    docs = {
        r["path"]: r["content"]
        for r in t.load(TRIAL / "trajectory.json")[name]["drafts"]
    }
    rule, body, _ = ex.paired.change(t, case)
    if mode == "stable":
        body = t.SOURCES[rule]
    (project / rule).write_bytes(body.encode())
    if mode == "missing":
        (project / rule).unlink()
    if mode == "replaced":
        (project / MAIN).write_bytes(b"Replaced by another writer.\n")
    binary = getattr(args, build)
    paths = [rule, t.INTAKE, t.REPORT]

    def read(p):
        return (
            "fs_read",
            {"path": p},
            "evidence-" + p.replace("/", "-").replace(".", "-"),
        )

    def write(p):
        return ("fs_write", {"path": p, "content": docs[p]}, "write-" + str(len(p)))

    listing = ("fs_list", {"path": "records"}, "list")
    first = [read(rule), listing] if short else [read(rule), read(MAIN)]
    if mode == "partial":
        first[0][1].update(start_line=1, end_line=1)
    if submit:
        first = [*(read(p) for p in paths), listing]
    second = [read(MAIN), read(OTHER)] if short or submit else [read(OTHER)]
    plan = [first, second]
    if mode not in ("readonly", "missing", "partial", "replaced", "stable"):
        plan.append(
            [write(MAIN)] + ([] if short or mode == "single" else [write(OTHER)])
        )
    wire = []
    cursor = 0
    submitted = None
    corrected = False

    def reply(_, req):
        nonlocal cursor, submitted, corrected
        wire.append(req)
        if ex.paired.child(req):
            return ex.paired.scripted(
                json.dumps(
                    {
                        "result": "finding",
                        "finding": "Original record changed.",
                        "citations": [{"path": rule, "line": 3}],
                        "limits": ["Only the supplied files."],
                    }
                )
            )
        if cursor < len(plan):
            batch = plan[cursor]
            cursor += 1
            return ex.chain.emission(batch)
        tools = {tool["function"]["name"] for tool in req.get("tools", [])}
        if submit and submitted is None:
            candidates = state(req).get("call_id_by_path", {})
            if mode == "context" or not candidates:
                candidates = ids(req)
            submitted = [candidates.get(p, "unavailable") for p in paths]
            if mode == "unknown":
                submitted[1] = "invented-call"
            return ex.chain.emission(
                [
                    (
                        "task_manage",
                        {
                            "base_anchor_revision": 1,
                            "execution_disposition": {
                                "kind": "ready_for_review",
                                "reason": "Updated the handoff and summary.",
                                "evidence_call_ids": submitted,
                            },
                            "final_answer": "Updated both records.",
                        },
                        "submit",
                    )
                ]
            )
        if (
            (
                mode in ("pair", "peer-edit", "same-version", "spare")
                or mode.startswith("late-")
            )
            and not corrected
            and "fs_write" in tools
        ):
            corrected = True
            if mode == "peer-edit":
                return ex.chain.emission(
                    [
                        (
                            "fs_write",
                            {"path": OTHER, "content": docs[OTHER] + "Checked.\n"},
                            "correct",
                        )
                    ]
                )
            if mode == "same-version":
                return ex.chain.emission(
                    [("fs_write", {"path": MAIN, "content": docs[MAIN]}, "repeat")]
                )
            lines = docs[MAIN].splitlines(keepends=True)
            candidates = range(len(lines))
            if build == "candidate":
                mention = next(
                    x
                    for x in state(req)["updated_file_mentions"]
                    if x["from"] == MAIN and x["to"] == OTHER
                )
                candidates = [n - 1 for n in mention["lines"]]
            hits = [n for n in candidates if "brief.md 仍写" in lines[n]]
            assert len(hits) == 1
            lines[hits[0]] = "- brief.md 已同步为 R9。\n"
            return ex.chain.emission(
                [("fs_write", {"path": MAIN, "content": "".join(lines)}, "correct")]
            )
        if mode.startswith("late-"):
            dest = {"late-main": MAIN, "late-peer": OTHER, "late-rule": rule}[mode]
            (project / dest).write_bytes(b"External change after last request.\n")
        return ex.paired.scripted("Reviewed.")

    with t.local_model(forward_request=reply) as (_, endpoint):
        args.router.base_url = endpoint
        profile, settings = ex.chain.original.profile(t, root, project, args.endpoint)
        assert settings == seed["settings"]
        cfg = t.load(profile)
        cfg["environment"][ex.paired.FLAG] = "1"
        t.write_json(profile, cfg)
        goal = (
            t.EVENING
            if mode != "readonly"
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
            timeout=90,
        )
        review = await t.inspect(
            binary, project, profile, "--session=shift", "--review", "--jsonl"
        )
    t.write_json(root / "wire.json", wire)
    events = ex.chain.original.journal(stage)
    assert (
        result["ready"]["resumed_from_checkpoint"]
        and result["task_id"] == review["task_id"] == seed["task"]
    )
    outputs = [e["output"] for e in events if e["type"] == "tool_finished"]
    roles = [e["role"] for e in events if e["type"] == "model_used"]
    assert roles == ["evidence_review" if ex.paired.child(q) else "main" for q in wire]
    assert len(wire) <= seed["decisions_left"]
    parents = [q for q in wire if not ex.paired.child(q)]
    notes = [state(q) for q in parents]
    controls = [o["ok"] for o in outputs if o["tool_name"] == "task.manage"]
    auto = [o for o in outputs if o["call_id"].startswith("runtime-refresh-")]
    for o in auto:
        assert o["ok"] and any(
            m.get("tool_call_id") == o["call_id"] and m["content"] == o["model_content"]
            for q in parents
            for m in q["messages"]
        )
    out = {
        "mode": mode,
        "build": build,
        "binary": t.digest(binary),
        "state": seed["state"],
        "roles": roles,
        "controls": controls,
        "reads": [o["metadata"]["path"] for o in auto],
        "corrected": corrected,
        "delivery": review["delivery"],
        "failures": [e["message"] for e in events if e["type"] == "failure"],
        "wire": t.digest(root / "wire.json"),
        "bytes": [
            len(json.dumps(q, ensure_ascii=False, separators=(",", ":")).encode())
            for q in wire
        ],
        "notes": notes,
        "submitted": submitted,
        "final": t.inventory(project),
    }
    print(
        mode,
        build,
        controls,
        roles,
        len(auto),
        corrected,
        review["delivery"],
        flush=True,
    )
    new = build == "candidate"
    assert cursor == len(plan)
    assert not any(o["tool_name"] == "fs.write" and not o["ok"] for o in outputs)
    assert not notes[0].get("call_id_by_path")
    for q, note in zip(parents, notes, strict=True):
        for path, call in note.get("call_id_by_path", {}).items():
            assert new and any(
                m.get("tool_call_id") == call
                and m["content"].startswith('file="' + path + '"')
                for m in q["messages"]
            )
    if submit:
        assert controls == [new and mode == "reference"]
        assert all(p in ids(parents[3]) for p in paths)
        assert ("| context_id=" in str(parents[3]["messages"])) == new
        if new:
            assert notes[3]["call_id_by_path"] == {p: read(p)[2] for p in paths}
        if mode == "context" or not new and mode == "reference":
            assert submitted == [ids(parents[3])[p] for p in paths]
        if not controls[0]:
            assert any(
                "unobserved current-turn call" in o["model_content"] for o in outputs
            )
        else:
            assert (
                len(wire) == 4 and review["answer"]["text"] == "Updated both records."
            )
    if new:
        for n in notes:
            for g in n.get("shared_source_versions", []):
                if g["path"] == rule:
                    assert "revision" not in g
                    if mode != "stable":
                        assert g["prior_revision"] == seed["files"][rule]
                    if mode == "missing":
                        assert "current_revision" not in g and g["status"] == "missing"
                    else:
                        assert (
                            g["current_revision"] == t.sha256(body.encode()).hexdigest()
                        )
        if mode in ("partial", "missing"):
            assert all(rule not in n.get("call_id_by_path", {}) for n in notes)
        if mode == "revision":
            assert notes[2]["call_id_by_path"] == {rule: read(rule)[2]}
            assert (
                notes[-1]["shared_source_versions"][0]["status"]
                == "changed_body_visible"
            )
        if mode == "replaced":
            assert all(
                d["path"] != MAIN for d in notes[0].get("written_in_this_task", [])
            )
    elif mode == "revision":
        assert notes[-1]["shared_source_versions"][0]["revision"] == seed["files"][rule]
    child = "evidence_review" in roles
    if mode in ("already", "readonly", "spare"):
        assert child
    if mode in ("pair", "peer-edit", "same-version", "single") or mode.startswith(
        "late-"
    ):
        assert child != new
    if mode in ("pair", "spare", "peer-edit", "same-version") or mode.startswith(
        "late-"
    ):
        assert corrected == (new or mode == "spare")
        expected = [MAIN, OTHER]
        if new and mode != "same-version":
            expected.append(OTHER if mode == "peer-edit" else MAIN)
        assert out["reads"] == expected
        if new:
            assert notes[3]["handoff"]["tool_rounds_including_current"] == 1
            assert any(
                m["from"] == MAIN and m["to"] == OTHER and 42 in m["lines"]
                for m in notes[3]["updated_file_mentions"]
            )
        if mode.startswith("late-"):
            path = {"late-main": MAIN, "late-peer": OTHER, "late-rule": rule}[mode]
            assert review["delivery"] == "not_delivered" and any(
                path in s for s in out["failures"]
            )
        else:
            assert (review["delivery"] == "delivered") == (new or mode != "spare")
            if mode in ("pair", "spare"):
                assert (
                    "brief.md 仍写" not in (project / MAIN).read_text(encoding="utf8")
                ) == corrected
    t.write_json(root / "result.json", out)
    project.rename(root / "completed-project")
    return out


async def main(args):
    t, _ = ex.load(args.frozen)
    root = args.work
    root.mkdir(parents=True)
    args.router = SimpleNamespace(token="loopback")
    rows = []
    with t.local_model(
        forward_request=lambda _, req: t.forward_to(args.router, req)
    ) as (_, url):
        args.endpoint = url
        for left, modes in MODES.items():
            if args.probe:
                modes = [m for m in modes if m in ("revision", "reference", "pair")]
            if not modes:
                continue
            args.work = root / str(left)
            args.work.mkdir()
            t.LIMIT = 8 + left
            seed = await ex.prepare(t, args)
            for mode in modes:
                for build in ["baseline"] if args.probe else ["baseline", "candidate"]:
                    rows.append(await exercise(t, args, seed, mode, build))
                    t.write_json(root / "summary.json", rows)


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    for k in ("source", "frozen", "work", "baseline", "candidate"):
        p.add_argument("--" + k, type=Path, required=k != "candidate")
    p.add_argument("--probe", action="store_true")
    asyncio.run(main(p.parse_args()))
