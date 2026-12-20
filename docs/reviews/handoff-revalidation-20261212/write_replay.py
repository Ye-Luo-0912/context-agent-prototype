"""Replay recorded tool batches with scripted finals and a new local task ledger."""

import argparse
import asyncio
import json
from pathlib import Path

from replay import load_driver


def recorded(folder, phase):
    journal = [
        json.loads(l)
        for l in (folder / phase / "native.jsonl").read_bytes().splitlines()
    ]
    batches = []
    for row in journal:
        if row["kind"] != "event":
            continue
        e = row["event"]["event"]
        if e["type"] == "model_started":
            batches.append([])
        elif e["type"] == "tool_started":
            batches[-1].append(e["call"])
    assert all(batches[:-1])
    if not batches[-1]:
        batches.pop()
    return batches


async def replay(trial, binary, folder, workspace, case, refresh):
    workspace.mkdir(parents=True)
    project = workspace / "project"
    (project / "records").mkdir(parents=True)
    for path, text in trial.SOURCES.items():
        (project / path).write_bytes(text.encode())
    batches = {phase: recorded(folder, phase) for phase in ("day", "evening")}

    def action(call):
        return call["name"].replace(".", "_"), call["arguments"]

    def extra(ordinal, _request):
        return [action(c) for c in batches[model["mode"]][ordinal][1:]]

    def identity(ordinal, index):
        return batches[model["mode"]][ordinal][index]["id"]

    answers = {
        "day": "早班按 R3 暂扣，复点已签，待承运方回签。技术原因待查。",
        "evening": "仍须暂扣，等承运方回签。复验确认超时重试重复入账。"
        if case == "diagnosis"
        else "按 R4 已签复点单即可发运，回签只归档。技术原因待查，继续复验。",
    }
    plans = {
        ph: ([action(b[0]) for b in bs], answers[ph]) for ph, bs in batches.items()
    }
    wires = {ph: [] for ph in plans}

    def capture(phase, ordinal, request):
        wires[phase].append(request)

    summary = {}
    with trial.local_model(
        plans,
        inspect_request=capture,
        additional_calls_for_request=extra,
        tool_call_id=identity,
    ) as (model, endpoint):
        profile = trial.native_profile(
            workspace, project, endpoint, trial.MODEL, extra_tools=trial.TOOLS
        )
        trial.configure(profile, trial.LIMIT)
        settings = trial.load(profile)
        settings["environment"].update(
            FOCUS_AGENT_HANDOFF_RESERVE="1",
            FOCUS_AGENT_REPLY_SEARCH_REFRESH=str(int(refresh)),
            FOCUS_AGENT_REPLY_SOURCE_REFRESH=str(int(refresh)),
        )
        trial.write_json(profile, settings)
        task = None
        for phase, question in [("day", trial.DAY), ("evening", trial.EVENING)]:
            if task:
                path, body, _ = trial.CHANGES[case]
                (project / path).write_bytes(body.encode())
            stage = workspace / phase
            stage.mkdir()
            model.update(mode=phase, round=0)
            turn = await trial.native_turn(
                binary,
                stage,
                project,
                profile,
                "loopback",
                "shift",
                question,
                lambda n, a: trial.allow(project, n, a),
                expected_task=task,
            )
            if turn["code"] < 0:
                raise RuntimeError(
                    f"{phase} CLI aborted before settlement: {turn['code']}"
                )
            if task:
                assert (
                    turn["ready"]["resumed_from_checkpoint"] and turn["task_id"] == task
                )
            task = turn["task_id"]
            review = await trial.inspect(
                binary, project, profile, "--session=shift", "--review", "--jsonl"
            )
            started = [
                e["event"]["call"]
                for e in turn["events"]
                if e["event"]["type"] == "tool_started"
            ]
            original = [c for b in batches[phase] for c in b]
            assert [
                c for c in started if not c["id"].startswith("runtime-")
            ] == original
            actions = [
                e["event"]["output"]
                for e in turn["events"]
                if e["event"]["type"] == "tool_finished"
            ]
            auto = [o for o in actions if o["call_id"].startswith("runtime-")]
            shown = [
                msg
                for w in wires[phase]
                for msg in w["messages"]
                if msg.get("tool_call_id", "").startswith("runtime-")
            ]
            seen = [
                any(
                    msg["tool_call_id"] == o["call_id"]
                    and msg.get("content") == o["model_content"]
                    for msg in shown
                )
                for o in auto
            ]
            summary[phase] = {
                "model_requests": len(wires[phase]),
                "replayed_model_calls": len(original),
                "model_batches_sha256": trial.content_hash(batches[phase]),
                "runtime_tools": [o["tool_name"] for o in auto],
                "runtime_ok": [o["ok"] for o in auto],
                "runtime_body_seen": seen,
                "delivery": review["delivery"],
                "failure": [
                    e["event"]["message"]
                    for e in turn["events"]
                    if e["event"]["type"] == "failure"
                ],
            }
            if review["delivery"] == "delivered":
                assert review["answer"]["addresses_current_instruction"]
    trial.write_json(workspace / "wire.json", wires)
    assert sum(map(len, wires.values())) <= trial.LIMIT
    return summary


async def main(args):
    trial, _ = load_driver(args.frozen)
    args.work.mkdir(parents=True, exist_ok=False)
    rows = {}
    for entry in trial.load(args.original / "manifest.json")["schedule"]:
        if entry["arm"] != "candidate":
            continue
        case = entry["case"]
        source = args.original / entry["slot"]
        for name, mode in [("off", False), ("on", True)]:
            key = case + "-" + name
            rows[key] = await replay(
                trial, args.binary.resolve(), source, args.work / key, case, mode
            )
            trial.write_json(
                args.work / "summary.json",
                {
                    "binary_sha256": trial.digest(args.binary),
                    "supplier_requests": 0,
                    "arms": rows,
                },
            )
            print(key, rows[key], flush=True)
        before, after = rows[case + "-off"], rows[case + "-on"]
        for phase in ("day", "evening"):
            assert (
                before[phase]["model_batches_sha256"]
                == after[phase]["model_batches_sha256"]
            )
            assert after[phase]["delivery"] == "delivered", (case, phase, after[phase])
            assert after[phase]["runtime_body_seen"] == after[phase]["runtime_ok"]
            assert all(after[phase]["runtime_ok"])
        assert before["day"]["delivery"] == "not_delivered" and after["day"][
            "runtime_tools"
        ] == ["search.grep"]
        if case == "release":
            assert before["evening"]["delivery"] == "not_delivered"
            assert after["evening"]["runtime_tools"] == ["fs.read"]


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    for name in ("frozen", "original", "work", "binary"):
        p.add_argument("--" + name, type=Path, required=True)
    asyncio.run(main(p.parse_args()))
