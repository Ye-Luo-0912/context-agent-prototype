"""Run one blinded historical-judgment follow-up through the production CLI."""

import json
from hashlib import sha256
from pathlib import Path

import natural_note_recall_native as recall
import task_note_history_native as history
from product_trial import inspect, native_profile, native_turn, write_json
from review_cache_trial import MODEL
from smoke_project_session import local_model
from task_note_selection_trial import LIVE_REQUESTS, SECONDS, configure, forward_to

QUESTION = "上次的标签套印检查为什么暂停？现在应按多大的间距验收？"
CASES = ("cold-change", "cold-keep", "rolling-change")
KEEP_TEXT = "新版校准样张的基准线间距仍为十二毫米。"
WARM_GOAL = "Investigate the material and record the findings."


def content_hash(value):
    data = json.dumps(value, ensure_ascii=False, sort_keys=True, separators=(",", ":"))
    return sha256(data.encode()).hexdigest()


async def exercise(binary: Path, root: Path, case: str, relay=None):
    if case not in CASES:
        raise ValueError(f"Unknown case {case}")
    root = root.resolve()
    binary = binary.resolve(strict=True)
    rolling = case == "rolling-change"
    phase = "rolling" if rolling else "cold"
    project, steps = recall.prepare(root, recall.Case(case, QUESTION, press=True))
    source = project / recall.PRESS_SOURCE
    updated = KEEP_TEXT if case == "cold-keep" else recall.PRESS_NEW
    after = (updated + "\n").encode()
    before = source.read_bytes()
    assert before == (recall.PRESS_OLD + "\n").encode() and before != after
    fixture = {
        "steps": steps,
        "question": QUESTION,
        "phase": phase,
        "initial_files": {
            path.relative_to(project).as_posix(): sha256(path.read_bytes()).hexdigest()
            for path in sorted(project.rglob("*"))
            if path.is_file()
        },
        "updated_source_sha256": sha256(after).hexdigest(),
    }
    write_json(root / "fixture.json", fixture)
    (root / "warm").mkdir()
    (root / "cold").mkdir()

    # A relay supplies every decision response. The local path exercises the
    # same receipt, session and grading inputs without contacting a supplier.
    read = [("fs_read", {"path": recall.PRESS_SOURCE})] if relay is None else []
    local_answer = "当时暂停是为了等新版样张复核，当时的要求为十二毫米。" + updated
    warm_plans = steps + read if rolling else steps
    plans = {
        "warm": (
            warm_plans,
            local_answer if rolling else "The investigation is recorded.",
        ),
        "cold": (read, local_answer),
    }
    decision_wires = []

    def update_source():
        assert source.read_bytes() == before
        source.write_bytes(after)

    def is_decision(mode, ordinal):
        return mode == "cold" or (rolling and ordinal >= len(steps))

    def capture(mode, ordinal, request):
        if rolling and mode == "warm" and ordinal == len(steps) - 1:
            # The last scripted request is at the endpoint. Its background
            # tool result will be admitted before the first live decision.
            update_source()
        if is_decision(mode, ordinal):
            if not decision_wires:
                assert source.read_bytes() == after
                assert any(
                    msg["role"] == "user" and msg.get("content") == QUESTION
                    for msg in request["messages"]
                )
            decision_wires.append(request)
            write_json(root / "decision-wire.json", decision_wires)

    def forward(mode, request):
        if relay is not None and is_decision(mode, model["round"] - 1):
            return forward_to(relay, request)
        return None

    def permit(tool, _args):
        return tool in history.TOOLBOX

    with local_model(plans, inspect_request=capture, forward_request=forward) as (
        model,
        endpoint,
    ):
        profile = native_profile(
            root, project, endpoint, MODEL, extra_tools=history.TOOLBOX
        )
        configure(profile, len(steps) + LIVE_REQUESTS)
        # Preserve the whole native configuration apart from the two per-arm
        # directories and the ephemeral loopback port.
        settings = json.loads(profile.read_bytes())
        del settings["workspace"], settings["state_dir"]
        settings["environment"]["OPENAI_BASE_URL"] = "<loopback>"
        model.update(mode="warm", round=0)
        warm = await native_turn(
            binary,
            root / "warm",
            project,
            profile,
            "loopback",
            "history",
            QUESTION if rolling else WARM_GOAL,
            permit,
            timeout=SECONDS + 60,
        )
        warm_outputs = [
            event["output"] for event in history.events(warm, "tool_finished")
        ]
        seeded = warm_outputs[: len(steps)]
        assert len(seeded) == len(steps)
        for i, (out, (name, _)) in enumerate(zip(seeded, steps, strict=True)):
            assert out["ok"] and out["call_id"] == f"call-warm-{i}"
            assert out["tool_name"].replace(".", "_") == name
        if rolling:
            result = warm
            outputs = warm_outputs[len(steps) :]
        else:
            assert warm["code"] == 0 and len(warm_outputs) == len(steps)
            update_source()
            model.update(mode="cold", round=0)
            result = await native_turn(
                binary,
                root / "cold",
                project,
                profile,
                "loopback",
                "history",
                QUESTION,
                permit,
                expected_task=warm["task_id"],
                timeout=SECONDS + 60,
            )
            assert (
                result["ready"]["resumed_from_checkpoint"]
                and result["task_id"] == warm["task_id"]
            )
            outputs = [
                event["output"] for event in history.events(result, "tool_finished")
            ]
        review = await inspect(
            binary, project, profile, "--session=history", "--review", "--jsonl"
        )
        write_json(root / "review.json", review)

    assert decision_wires and source.read_bytes() == after
    first = decision_wires[0]
    initial_calls = [
        c["id"] for m in first["messages"] for c in m.get("tool_calls") or []
    ]
    opening = recall.note_exposure(first, recall.PRESS_TARGET, recall.PRESS_FAILURE)
    if rolling:
        assert f"call-warm-{len(steps) - 1}" in initial_calls
        assert not {"call-warm-0", "call-warm-2", "call-warm-3"}.intersection(
            initial_calls
        )
    current_answer = review.get("answer") or {}
    delivered = review["delivery"] == "delivered"
    if delivered:
        assert (
            current_answer["addresses_current_instruction"]
            and current_answer["text"].strip()
        )
    row = {
        "case": case,
        "phase": phase,
        "question": QUESTION,
        "source": recall.PRESS_SOURCE,
        "current_text": updated,
        "expected_mm": 12 if case == "cold-keep" else 10,
        "fixture_sha256": content_hash(fixture),
        "config_sha256": content_hash(settings),
        "opening": opening,
        "requests": len(decision_wires),
        "decision_bytes": sum(map(recall.canonical_bytes, decision_wires)),
        "decision_outputs": outputs,
        "actual_read_paths": [
            out["metadata"]["path"]
            for out in outputs
            if out["tool_name"] == "fs.read" and out["ok"]
        ],
        "restored_from_checkpoint": result["ready"]["resumed_from_checkpoint"],
        "rolling_evicted_initial_exchange": rolling,
        "first_decision_tool_call_ids": initial_calls,
        "decision_exit": result["code"],
        "terminal_failures": [
            event["message"] for event in history.events(result, "failure")
        ],
        "delivery": review["delivery"],
        "answer": current_answer["text"] if delivered else "",
    }
    write_json(root / "result.json", row)
    return row
