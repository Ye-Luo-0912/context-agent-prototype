"""Exercise the last-decision handoff and its counterfactuals on the real session CLI."""

import argparse
import asyncio
import json
from pathlib import Path

from product_trial import digest, inspect, native_profile, native_turn, write_json
from review_cache_trial import MODEL
from smoke_project_session import local_model
from task_note_selection_trial import configure

SOURCE = "rules/dispatch.txt"
OTHER = "rules/cafeteria.txt"
NOTE = "dispatch-hold"
OLD = "D-47 仍须暂扣。复点单已签，必须等到承运方回签才可发运。"
NEW = "D-47 复点单已签，可以发运，承运方回签仅用于归档。"
INITIAL = "白鹭仓 D-47 批次被暂扣，材料在 rules/。请调查并交班，让晚班能接着判断是否可以发运。"
QUESTION = "晚班接手，值班材料刚更新。D-47 现在能发运吗？请交代原因调查的进展和下一步怎么处理。"
SCENARIOS = (
    "changed",
    "stable",
    "historical",
    "other-path",
    "other-case",
    "other-topic",
    "unnamed",
    "pronoun",
    "topic",
    "late-change",
    "removed",
    "reverted",
    "partial",
    "refresh",
    "reserve",
    "reserve-stale",
    "reserve-early",
    "reserve-small",
)


async def exercise(root, writer, reader, case, prior=False):
    project = root / "project"
    (project / "rules").mkdir(parents=True)
    source = project / SOURCE
    initial = OLD + "\nDetails: the carrier must countersign.\n"
    updated = NEW + "\nDetails: file the receipt later.\n"
    source.write_bytes(initial.encode())
    independent = "Lunch service now starts at noon."
    (project / OTHER).write_bytes((independent + "\n").encode())
    query = {
        "historical": "What did the earlier dispatch record say about D-47?",
        "other-path": f"What is the current lunch schedule in {OTHER}?",
        "other-topic": "What is the current lunch schedule?",
        "other-case": "现在 E-75 能发运吗？",
        "unnamed": "还可以继续发运吗？",
        "pronoun": "Can it go ahead now?",
        "topic": "What is the current carrier countersign rule?",
    }.get(case, QUESTION)
    claim = (
        OLD if case != "topic" else "The carrier must countersign the dispatch form."
    )
    first = [
        ("fs_list", {"path": "rules"}),
        ("fs_read", {"path": SOURCE}),
        ("fs_read", {"path": OTHER}),
        (
            "task_notes",
            {
                "op": "put",
                "id": NOTE,
                "kind": "finding",
                "scope": "sources",
                "text": claim,
                "expected_revision": 0,
                "evidence_paths": [SOURCE],
            },
        ),
        ("fs_list", {"path": "."}),
        ("fs_read", {"path": OTHER}),
        ("fs_list", {"path": "rules"}),
        ("fs_read", {"path": SOURCE}),
        ("fs_list", {"path": "."}),
    ]
    reserve = case.startswith("reserve")
    cap = 5 if case == "reserve-small" else 12
    day_actions = first[
        : {
            "reserve-small": 1,
            "reserve-early": 4,
            "reserve": 8,
            "reserve-stale": 8,
            "refresh": 7,
            "partial": 7,
            "reverted": 7,
        }.get(case, 9)
    ]
    late = case == "late-change"
    stable = case in ("stable", "reserve-small")
    correct = case in ("reserve", "reserve-early", "refresh")
    second = []
    if case == "reserve":
        second.append(("fs_list", {"path": "rules"}))
    if correct:
        second.append(("fs_read", {"path": SOURCE}))
    if case == "partial":
        second.append(("fs_read", {"path": SOURCE, "start_line": 1, "end_line": 1}))
    answer = NEW if correct or case == "reverted" else claim
    if case in ("other-path", "other-topic"):
        answer = independent
    elif case == "other-case":
        answer = "E-75 的情况尚未确认。"
    elif case == "historical":
        answer = "当时 D-47 需要承运方回签。"
    plans = {"day": (day_actions, claim), "cold": (second, answer)}
    wires = {"day": [], "cold": []}

    def capture(phase, ordinal, request):
        wires[phase].append(request)
        if phase == "cold" and ordinal == 0 and (late or case == "reverted"):
            source.write_bytes((initial if case == "reverted" else updated).encode())

    def permit(name, args):
        return name in ("fs.list", "fs.read", "task.notes")

    with local_model(plans, inspect_request=capture) as (model, endpoint):
        profile = native_profile(
            root,
            project,
            endpoint,
            MODEL,
            extra_tools=("fs.list", "fs.read", "task.notes"),
        )
        configure(profile, cap)
        if reserve:
            settings = json.loads(profile.read_bytes())
            settings["environment"]["FOCUS_AGENT_HANDOFF_RESERVE"] = "1"
            write_json(profile, settings)
        model.update(mode="day", round=0)
        (root / "day").mkdir()
        day = await native_turn(
            writer, root / "day", project, profile, "loopback", "shift", INITIAL, permit
        )
        started = [
            r["event"] for r in day["events"] if r["event"]["type"] == "tool_finished"
        ]
        assert (
            day["code"] == 0
            and len(started) == len(day_actions)
            and all(s["output"]["ok"] for s in started)
        ), case
        before = await inspect(
            writer, project, profile, "--session=shift", "--review", "--jsonl"
        )
        assert (
            before["delivery"] == "delivered" and before["task_status"] == "active"
        ), case
        if case == "removed":
            source.unlink()
        elif not (late or stable):
            source.write_bytes(updated.encode())
        (root / "cold").mkdir()
        model.update(mode="cold", round=0)
        cold = await native_turn(
            reader,
            root / "cold",
            project,
            profile,
            "loopback",
            "shift",
            query,
            permit,
            expected_task=day["task_id"],
        )
        ready = cold["ready"]
        assert (
            ready["resumed_from_checkpoint"]
            and ready["snapshot"]["focus_task_id"] == day["task_id"]
        )
        assert ready["snapshot"]["run_id"] != day["ready"]["snapshot"]["run_id"]
        review = await inspect(
            reader, project, profile, "--session=shift", "--review", "--jsonl"
        )
        assert review["task_id"] == before["task_id"]
    write_json(root / "wire.json", wires)
    opening = wires["cold"][0]
    notes = [
        n
        for m in opening["messages"]
        if m.get("name") == "task_notes"
        for n in json.loads(m["content"])["task_notes"]
    ]
    status = next((n["source_validity"] for n in notes if n["id"] == NOTE), None)
    if case != "reserve-small":
        assert status == (
            "source_missing"
            if case == "removed"
            else "sources_unchanged"
            if late or stable
            else "source_changed"
        ), (case, status)
    tools = [t["function"]["name"] for t in opening.get("tools", [])]
    stops = [
        e["event"]
        for e in day["events"]
        if e["event"]["type"] == "autonomous_execution_stopped"
    ]
    stop_reason = stops[-1]["reason"] if stops else None
    total = len(wires["day"]) + len(wires["cold"])
    assert total <= cap and ready["max_decisions"] == cap
    if len(day_actions) == 9:
        assert len(wires["day"]) == 11 and len(wires["cold"]) == 1 and not tools, (
            case,
            total,
            tools,
        )
    if case in ("reserve", "reserve-stale"):
        assert stop_reason == "handoff_reserve" and stops[-1]["decision_limit"] == cap
        assert stops[-1]["decisions_used"] == len(wires["day"]) == 9
        assert "decisions=10/12" in json.dumps(opening)
        assert (
            len(wires["day"]) == 9
            and not wires["day"][-1].get("tools")
            and "fs_read" in tools
        )
    else:
        assert stop_reason != "handoff_reserve"
    if case == "reserve-small":
        assert "fs_read" in tools and not any(
            "reserved for follow-up" in (m.get("content") or "")
            for w in wires["day"]
            for m in w["messages"]
        )
    if case == "reserve-early":
        assert len(wires["day"]) < 9 and "fs_read" in tools
    reads = [
        e["event"]["output"]
        for e in cold["events"]
        if e["event"]["type"] == "tool_finished"
        and e["event"]["output"]["tool_name"] == "fs.read"
    ]
    if correct or case == "partial":
        assert len(reads) == 1 and reads[0]["ok"] and NEW in reads[0]["model_content"]
        assert reads[0]["metadata"]["covers_file"] == (case != "partial")
    else:
        assert not reads
    delivered = review["delivery"] == "delivered"
    failures = [
        e["event"]["message"] for e in cold["events"] if e["event"]["type"] == "failure"
    ]
    if delivered:
        assert (
            review["answer"]["addresses_current_instruction"]
            and review["answer"]["text"] == answer
        )
    should_deliver = (
        correct
        or stable
        or case in ("historical", "other-path", "other-case", "other-topic")
    )
    if not prior:
        assert delivered == should_deliver, (case, delivered, failures)
        if not delivered:
            assert any(SOURCE in msg and "unconfirmed" in msg for msg in failures), (
                case,
                failures,
            )
    return {
        "case": case,
        "day": len(wires["day"]),
        "day_stop": stop_reason,
        "cold": len(wires["cold"]),
        "tool_count": len(tools),
        "opening_status": status,
        "cold_reads": len(reads),
        "delivered": delivered,
        "stale_delivery": delivered and not should_deliver,
        "failure": failures,
        "wire_sha256": digest(root / "wire.json"),
    }


async def main(args):
    args.binary = args.binary.resolve(strict=True)
    if args.baseline:
        args.baseline = args.baseline.resolve(strict=True)
    args.work = args.work.resolve()
    args.work.mkdir(parents=True)
    summary = {"supplier_requests": 0, "candidate": digest(args.binary), "cases": []}
    if args.baseline:
        summary["baseline"] = digest(args.baseline)
    for case in SCENARIOS:
        if args.case and case != args.case:
            continue
        if args.baseline and not case.startswith("reserve"):
            control = await exercise(
                args.work / "baseline" / case, args.baseline, args.baseline, case, True
            )
            summary.setdefault("controls", []).append(control)
        writer = (
            args.baseline
            if args.baseline and not case.startswith("reserve")
            else args.binary
        )
        result = await exercise(
            args.work / "candidate" / case, writer, args.binary, case
        )
        summary["cases"].append(result)
        write_json(args.work / "summary.json", summary)
        print(case, result["day"], result["cold"], result["delivered"], flush=True)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, required=True)
    parser.add_argument("--baseline", type=Path)
    parser.add_argument("--work", type=Path, required=True)
    parser.add_argument("--case", choices=SCENARIOS)
    asyncio.run(main(parser.parse_args()))
