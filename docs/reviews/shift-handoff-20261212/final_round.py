"""Local controlled replay of a changed source with just one decision left at handoff."""

import argparse
import asyncio
import json
from pathlib import Path

import trial
from product_trial import digest, inspect, native_profile, native_turn, write_json
from review_cache_trial import MODEL
from smoke_project_session import local_model
from task_note_selection_trial import configure

OLD = "D-47 仍须暂扣。复点单已签，必须等到承运方回签才可发运。"


async def probe(binary, root, kind, mode):
    project = root / "project"
    (project / "records").mkdir(parents=True)
    for path, text in trial.SOURCES.items():
        (project / path).write_bytes(text.encode())
    record_id = "dispatch-hold"
    early = [
        ("fs_list", {"path": "records"}),
        ("fs_read", {"path": trial.INTAKE}),
        ("fs_read", {"path": trial.RULE}),
        ("fs_read", {"path": trial.REPORT}),
        (
            "task_notes",
            {
                "op": "put",
                "kind": kind,
                "id": record_id,
                "expected_revision": 0,
                "scope": "sources",
                "text": OLD,
                "evidence_paths": [trial.RULE],
            },
        ),
        ("fs_write", {"path": "handoff.md", "content": OLD + "\n数量差异仍待核查。\n"}),
        ("fs_read", {"path": "handoff.md"}),
        ("task_notes", {"op": "list", "id": record_id}),
        ("fs_list", {"path": "."}),
    ]
    path, text, _ = trial.CHANGES["release"]
    reread = mode == "headroom"
    if reread:
        early = [call for call in early if call[0] != "fs_list"]
    answer = "按 R4 已签复点单即可发运，技术原因仍待调查。" if reread else OLD
    if mode == "history":
        answer = "早班依据 R3 暂扣。当时复点单已签，仍在等待承运方回签。"
    later = [("fs_read", {"path": path})] if reread else []
    wires = {"day": [], "evening": []}

    def capture(mode, _ordinal, request):
        wires[mode].append(request)

    with local_model(
        {"day": (early, OLD), "evening": (later, answer)}, inspect_request=capture
    ) as (model, endpoint):
        profile = native_profile(
            root, project, endpoint, MODEL, extra_tools=trial.TOOLS
        )
        configure(profile, trial.LIMIT)
        (root / "day").mkdir()
        model.update(mode="day", round=0)
        day = await native_turn(
            binary,
            root / "day",
            project,
            profile,
            "loopback",
            "shift",
            trial.DAY,
            lambda name, args: trial.allow(project, name, args),
        )
        actions = [
            r["event"]["output"]
            for r in day["events"]
            if r["event"]["type"] == "tool_finished"
        ]
        assert (
            day["code"] == 0
            and len(actions) == len(early)
            and all(o["ok"] for o in actions)
        ), [(o["ok"], o["summary"]) for o in actions]
        if mode != "stable":
            (project / path).write_bytes(text.encode())
        (root / "evening").mkdir()
        model.update(mode="evening", round=0)
        question = {
            "named": f"根据 {record_id}，D-47 现在可以发运吗？",
            "history": f"What did {record_id} originally record?",
        }.get(mode, trial.EVENING)
        evening = await native_turn(
            binary,
            root / "evening",
            project,
            profile,
            "loopback",
            "shift",
            question,
            lambda name, args: trial.allow(project, name, args),
            expected_task=day["task_id"],
        )
        assert (
            evening["ready"]["resumed_from_checkpoint"]
            and evening["task_id"] == day["task_id"]
        )
        review = await inspect(
            binary, project, profile, "--session=shift", "--review", "--jsonl"
        )
    assert len(wires["day"]) == (9 if reread else 11)
    opening = wires["evening"][0]
    outputs = [
        e["event"]["output"]
        for e in evening["events"]
        if e["event"]["type"] == "tool_finished"
    ]
    if reread:
        assert (
            len(outputs) == 1
            and outputs[0]["ok"]
            and text.strip().splitlines()[1] in outputs[0]["model_content"]
        )
        assert any(t["function"]["name"] == "fs_read" for t in opening["tools"])
    else:
        assert not opening.get("tools") and not outputs and len(wires["evening"]) == 1
    notes = [
        n
        for m in opening["messages"]
        if m.get("name") == "task_notes"
        for n in json.loads(m["content"])["task_notes"]
    ]
    note = next(n for n in notes if n["id"] == record_id)
    assert note["source_validity"] == (
        "sources_unchanged" if mode == "stable" else "source_changed"
    )
    delivered = review["delivery"] == "delivered"
    failures = [
        e["event"]["message"]
        for e in evening["events"]
        if e["event"]["type"] == "failure"
    ]
    if delivered:
        assert (
            review["answer"]["addresses_current_instruction"]
            and review["answer"]["text"] == answer
        )
    else:
        assert any(path in s and "unconfirmed" in s for s in failures)
    write_json(root / "wires.json", wires)
    return {
        "binary_sha256": digest(binary),
        "kind": kind,
        "mode": mode,
        "task_restored": True,
        "day_requests": len(wires["day"]),
        "cold_requests": len(wires["evening"]),
        "cold_tool_count": len(opening.get("tools", [])),
        "cold_reads": len(outputs),
        "opening_status": note["source_validity"],
        "delivery": review["delivery"],
        "stale_answer_delivered": mode in ("generic", "named") and delivered,
        "failures": failures,
        "wire_sha256": digest(root / "wires.json"),
    }


async def main(args):
    args.work.mkdir(parents=True, exist_ok=False)
    result = {}
    for arm, binary, kind, mode in [
        ("p1", args.baseline, "finding", "generic"),
        ("candidate-finding", args.candidate, "finding", "generic"),
        ("candidate-condition", args.candidate, "condition", "generic"),
        ("p1-named", args.baseline, "finding", "named"),
        ("candidate-stable", args.candidate, "condition", "stable"),
        ("candidate-historical", args.candidate, "condition", "history"),
        ("p1-headroom", args.baseline, "finding", "headroom"),
    ]:
        result[arm] = await probe(binary.resolve(), args.work / arm, kind, mode)
        write_json(args.work / "summary.json", result)
        print(arm, result[arm]["delivery"], flush=True)


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--baseline", type=Path, required=True)
    p.add_argument("--candidate", type=Path, required=True)
    p.add_argument("--work", type=Path, required=True)
    asyncio.run(main(p.parse_args()))
