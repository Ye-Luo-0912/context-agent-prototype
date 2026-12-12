"""Native CLI checks for optional file selection and literal delivery comparisons."""

import argparse
import asyncio
import json
from hashlib import sha256
from pathlib import Path

from open_task_trial import tools_done, write_seed
from product_trial import native_profile, native_turn, write_json
from smoke_project_session import local_model
from task_note_selection_trial import configure

REVIEW = "review.counterexample"
FLAG = "FOCUS_AGENT_COUNTEREXAMPLE"
SEED = "order.txt"
NEW = "policy/current.txt"
UNUSED = "policy/old.txt"
QUOTE = "Express shipping has no waiver."
SECRET = "INVISIBLE-44"
ANSWER = "I would charge shipping."
CHECK = "The express waiver is automatic."
CLAIM = "A full waiver conflicts with the express policy."
NOTICE = "INDEPENDENT COUNTEREXAMPLE REVIEW"


def is_child(q):
    return any(
        m["role"] == "system"
        and "fresh, read-only counterexample reviewer" in m["content"]
        for m in q["messages"]
    )


async def exercise(binary, root, mode):
    project = root / "project"
    files = {
        SEED: "Express delivery. Total 200.\n",
        NEW: QUOTE + "\nPrivate tail TANGO-78\n",
        UNUSED: SECRET + "\n",
        "outside.txt": "SECRET-45",
    }
    if mode == "missing":
        del files[NEW]
    if mode == "oversized":
        files[NEW] = "x" * 2049
    write_seed(project, files)
    initial = {"claim": CHECK, "paths": [SEED], "candidates": [NEW, UNUSED]}
    if mode == "duplicate":
        initial["candidates"].append(SEED)
    plans = {"task": ([("review_counterexample", initial)], ANSWER)}
    wire, packets, approvals = [], [], []

    cold_wire = []

    def capture(phase, i, req):
        if phase == "cold":
            cold_wire.append(req)
            return
        wire.append(req)
        write_json(root / "wire.json", wire)
        if is_child(req):
            assert not req.get("tools")
            assert [m["role"] for m in req["messages"]] == ["system", "user"]
            assert "PARENT-19" not in str(req) and SECRET not in str(req)
            packet = json.loads(req["messages"][1]["content"])
            packets.append(packet)
            if len(packets) == 1 and mode != "direct":
                if mode == "changed-seed":
                    (project / SEED).write_text("Standard now.", encoding="utf8")
                answer = {"inspect": ["outside.txt" if mode == "escape" else NEW]}
                if mode == "mixed":
                    answer["result"] = "none"
            else:
                if mode in ("changed", "changed-premise"):
                    (project / (NEW if mode == "changed" else SEED)).write_text(
                        "Superseded", encoding="utf8"
                    )
                citations = (
                    [{"path": NEW, "quote": QUOTE}]
                    if mode != "direct"
                    else [{"path": SEED, "quote": "Express delivery."}]
                )
                if mode == "forged":
                    citations.append({"path": UNUSED, "quote": "invented finding"})
                answer = {
                    "result": "counterexample",
                    "finding": CLAIM,
                    "citations": citations,
                    "limits": ["No claim on other orders."],
                }
                if mode == "recurse":
                    answer = {"inspect": [UNUSED]}
            plans["task"] = ([None] * i, json.dumps(answer))
        elif i:
            plans["task"] = ([None] * i, ANSWER)

    def allow(name, args):
        approvals.append([name, args])
        return name == REVIEW

    with local_model(plans, inspect_request=capture) as (model, endpoint):
        p = native_profile(root, project, endpoint, "local", extra_tools=("fs.read",))
        configure(p, 4 if mode == "budget" else 12)
        cfg = json.loads(p.read_bytes())
        cfg["environment"][FLAG] = "1" if mode == "legacy" else "explore"
        write_json(p, cfg)
        model["mode"] = "task"
        result = await native_turn(
            binary,
            root,
            project,
            p,
            "local",
            "scope",
            "Check the express waiver. PARENT-19",
            allow,
            timeout=90,
        )
        if mode in ("good", "cold"):
            changed = NEW if mode == "cold" else SEED
            (project / changed).write_text(
                "Revision changed after shutdown.", encoding="utf8"
            )
            (root / "cold").mkdir()
            model.update(mode="cold", round=0)
            plans["cold"] = ([], ANSWER)
            cold = await native_turn(
                binary,
                root / "cold",
                project,
                p,
                "local",
                "scope",
                "Given the previous independent review, is this decision still valid?",
                allow,
                expected_task=result["task_id"],
                timeout=90,
            )
    outputs = tools_done(result)
    assert result["code"] == 0 and not is_child(wire[-1]), mode
    parent = "\n".join(m.get("content") or "" for m in wire[-1]["messages"])
    summary = {
        "children": len(packets),
        "tools": [[o["tool_name"], o["ok"]] for o in outputs],
        "approvals": len(approvals),
        "handoff": CLAIM in parent,
    }
    write_json(root / "observed.json", summary)
    if packets:
        assert [r["path"] for r in packets[0]["sources"]] == [SEED]
        assert QUOTE not in str(packets[0])
        if len(packets) > 1:
            assert [r["path"] for r in packets[1]["sources"]] == [SEED, NEW]
            assert "candidates" not in packets[1]["request"]
    expected = (
        0
        if mode in ("legacy", "budget", "duplicate")
        else 1
        if mode in ("direct", "escape", "mixed", "changed-seed", "missing", "oversized")
        else 2
    )
    assert len(packets) == expected, (mode, summary)
    assert all(o["tool_name"] == REVIEW for o in outputs)
    assert (CLAIM in parent) == (mode in ("good", "direct", "cold")), (mode, summary)
    assert "TANGO-78" not in parent and SECRET not in parent
    if mode in ("good", "cold"):
        assert [is_child(q) for q in wire[:4]] == [False, True, True, False]
        assert CLAIM in str(wire[3])
        assert len(outputs) == 2 and all(o["ok"] for o in outputs) and QUOTE in parent
        note = next(
            m["content"]
            for m in wire[-1]["messages"]
            if (m.get("content") or "").startswith(NOTICE)
        )
        data = json.loads(note.split("\n", 1)[1])
        assert (
            data["call_id"] == outputs[0]["call_id"]
            and outputs[1]["call_id"] != data["call_id"]
        )
        windows = data["source_windows"]
        assert [w["path"] for w in windows] == [SEED, NEW] and not any(
            w["complete"] or w["covers_file"] for w in windows
        )
        write_json(root / "cold-wire.json", cold_wire)
        assert cold["ready"]["resumed_from_checkpoint"]
        assert not any(is_child(q) for q in cold_wire)
        note = next(
            m
            for m in cold_wire[0]["messages"]
            if (m.get("content") or "").startswith(
                "Earlier file review needs current evidence"
            )
        )
        assert note["role"] == "user"
        assert any(
            r["path"] == changed and r["status"] == "source_changed"
            for r in json.loads(note["content"].split("\n", 1)[1])
        )
        assert any(
            e["event"]["type"] == "failure" and changed in e["event"]["message"]
            for e in cold["events"]
        )
        assert not any(
            e["event"]["type"] == "assistant_message" for e in cold["events"]
        )
        summary["cold_changed_blocked"] = changed
    if mode == "budget":
        assert "parent_delivery_reserved" in parent
    if mode in ("changed", "changed-premise"):
        assert "Counterexample review withheld" in parent
    if mode in ("escape", "mixed", "changed-seed", "direct"):
        assert len(outputs) == 1
    return summary


async def delivery(binary, root, mode):
    project = root / "project"
    paths = ["order.md", "notice.md"] if mode == "pair" else ["order.md"]
    write_seed(project, {p: "Initial draft.\n" for p in paths})
    draft = "Decision: Ship immediately.\nAction: Hold until signed.\nAdvice: Random checks.\n"
    final = "Decision: Hold until signed.\nAction: Await signature.\nAdvice: Random checks.\n"
    actions = [
        ("fs_write", {"path": p, "content": draft if i == 0 else final})
        for i, p in enumerate(paths)
    ]
    if mode != "unread":
        actions.extend(("fs_read", {"path": p}) for p in paths)
    if mode == "repair":
        actions.extend(
            [
                ("fs_write", {"path": paths[0], "content": final}),
                ("fs_read", {"path": paths[0]}),
            ]
        )
    wire = []

    def capture(_, i, req):
        wire.append(req)
        write_json(root / "wire.json", wire)
        if mode == "changed" and i == 2:
            (project / paths[0]).write_text("New draft.", encoding="utf8")

    plans = {"task": (actions, "I checked the status.")}
    with local_model(plans, inspect_request=capture) as (model, endpoint):
        p = native_profile(
            root, project, endpoint, "local", extra_tools=("fs.read", "fs.write")
        )
        configure(p, 9)
        cfg = json.loads(p.read_bytes())
        cfg["environment"].update(
            FOCUS_AGENT_HANDOFF_RESERVE="1",
            FOCUS_AGENT_INDEPENDENT_HANDOFF=str(int(mode != "disabled")),
        )
        write_json(p, cfg)
        model["mode"] = "task"
        result = await native_turn(
            binary,
            root,
            project,
            p,
            "local",
            "draft",
            "Update the order and check the result.",
            lambda tool, a: tool in ("fs.write", "fs.read") and a.get("path") in paths,
            timeout=90,
        )
    assert all(o["ok"] for o in tools_done(result))
    if mode == "changed":
        assert any(
            e["event"]["type"] == "failure" and paths[0] in e["event"]["message"]
            for e in result["events"]
        )
    else:
        assert result["code"] == 0

    def rows(req):
        return next(
            (
                json.loads(m["content"])["delivery_comparison"]
                for m in req["messages"]
                if '"delivery_comparison"' in (m.get("content") or "")
                and (m.get("content") or "").startswith("{")
            ),
            [],
        )

    seen = [rows(q) for q in wire]
    assert not seen[1]
    if mode in ("disabled", "unread"):
        assert not any(seen)
    elif mode == "changed":
        assert seen[2] and not seen[-1], seen
    elif mode == "pair":
        assert sorted(r["path"] for r in seen[4]) == sorted(paths), seen
        assert not seen[5]
    elif mode == "repair":
        assert seen[2][0]["lines"] == [
            [i, v] for i, v in enumerate(draft.splitlines(), 1)
        ]
        assert not seen[3] and seen[4][0]["lines"] == [
            [i, v] for i, v in enumerate(final.splitlines(), 1)
        ]
    return [len(s) for s in seen]


async def restored_output(binary, root, mode):
    project = root / "project"
    project.mkdir(parents=True)
    early = root / "early"
    early.mkdir()
    paths = ["order.md", "desk.md"]
    draft = "Decision: Hold.\nAction: Wait.\n"
    edited = "Decision: Go.\nAction: Dispatch.\n"

    def write(path, body):
        return ("fs_write", {"path": path, "content": body})

    def read(path):
        return ("fs_read", {"path": path})

    def allow(name, args):
        return name in {"fs.read", "fs.write"} and args["path"] in paths

    plans = {
        "early": ([write(paths[0], draft), read(paths[0])], "Draft saved."),
        "late": ([write(paths[0], edited)], "The current order is ready."),
    }
    requests = []

    def extra(i, _):
        if session["mode"] == "early":
            return [[write(paths[1], draft)], [read(paths[1])]][i]
        return [write(paths[1], edited)] if mode == "pair" else []

    def capture(phase, _, q):
        if phase == "late":
            requests.append(q)

    with local_model(
        plans, inspect_request=capture, additional_calls_for_request=extra
    ) as (session, url):
        p = native_profile(
            root, project, url, "local", extra_tools=("fs.read", "fs.write")
        )
        configure(p, 7)
        cfg = json.loads(p.read_bytes())
        cfg["environment"].update(
            FOCUS_AGENT_HANDOFF_RESERVE="1",
            FOCUS_AGENT_INDEPENDENT_HANDOFF="1",
            FOCUS_AGENT_HANDOFF_CHOICE="0",
            FOCUS_AGENT_REPLY_SOURCE_REFRESH=str(int(mode != "disabled")),
        )
        write_json(p, cfg)
        session.update(mode="early", round=0)
        first = await native_turn(
            binary,
            early,
            project,
            p,
            "local",
            "draft",
            "Save the two drafts.",
            allow,
            timeout=90,
        )
        assert first["code"] == 0 and session["round"] == 4
        if mode == "changed":
            (project / paths[0]).write_text("Replaced before resume.", encoding="utf8")
        session.update(mode="late", round=0)
        result = await native_turn(
            binary,
            root,
            project,
            p,
            "local",
            "draft",
            "Update order.md and keep desk.md in its agreed role.",
            allow,
            expected_task=first["task_id"],
            timeout=90,
        )
    write_json(root / "wire.json", requests)
    assert result["ready"]["resumed_from_checkpoint"]
    reads = [o for o in tools_done(result) if o["tool_name"] == "fs.read"]
    expected = {"pair": 2, "single": 1, "changed": 0, "disabled": 0}[mode]
    assert len(reads) == expected and all(
        o["ok"] and o["call_id"].startswith("runtime-refresh-") for o in reads
    ), mode
    assert ("delivery_comparison" in str(requests[1])) == bool(expected), mode
    return len(reads)


async def main(args):
    binary = args.binary.resolve(strict=True)
    args.work.mkdir()
    summary = {"binary_sha256": sha256(binary.read_bytes()).hexdigest()}
    for mode in ("single", "pair", "changed", "disabled"):
        name = "restored-" + mode
        summary[name] = await restored_output(binary, args.work / name, mode)
        print(name, summary[name], flush=True)
    for mode in ("repair", "pair", "changed", "unread", "disabled"):
        name = "delivery-" + mode
        summary[name] = await delivery(binary, args.work / name, mode)
        print(name, summary[name], flush=True)
    for mode in (
        "good",
        "cold",
        "escape",
        "mixed",
        "changed-seed",
        "changed",
        "changed-premise",
        "forged",
        "missing",
        "recurse",
        "direct",
        "budget",
        "duplicate",
        "legacy",
        "oversized",
    ):
        summary[mode] = await exercise(binary, args.work / mode, mode)
        write_json(args.work / "summary.json", summary)
        print(mode, summary[mode], flush=True)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, required=True)
    parser.add_argument("--work", type=Path, required=True)
    asyncio.run(main(parser.parse_args()))
