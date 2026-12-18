"""Exercise evidence repair and after-read review through the production CLI."""
import argparse
import asyncio
from hashlib import sha256
import json
from pathlib import Path

from model_initiative_native import cold_case, configure, wire_text
from product_trial import native_profile, native_turn, write_json
from smoke_project_session import local_model


async def review_case(binary, root, mode):
    project = root / "project"
    project.mkdir(parents=True)
    source = project / "settlement.txt"
    source.write_text("case_zero was skipped. case_negative passed.\n", encoding="utf8")
    goal = "Check whether the zero case ran. Parent working label: SILVER-PAPER-483."
    question = "Was case_zero actually executed?"
    selected = mode != "closed" and mode != "unused"
    path = "unread.txt" if mode == "unread" else "settlement.txt"
    actions = [("fs_read", {"path": "settlement.txt"})]
    if selected:
        actions.append(("review_file", {"path": path, "question": question}))
    plans = {"main": (actions, "The zero case was skipped.")}
    trace = []
    edited = False

    def capture(_phase, ordinal, request):
        nonlocal edited
        text = wire_text(request)
        child = any(message["role"] == "system" and "Independently answer the review question"
                    in (message.get("content") or "") for message in request["messages"])
        trace.append({"child": child, "request": request})
        if mode == "stale" and ordinal == 1 and not edited:
            source.write_text("case_zero passed. case_negative passed.\n", encoding="utf8")
            edited = True
        if child:
            assert question in text and "case_zero was skipped" in text
            assert "SILVER-PAPER-483" not in text and not request.get("tools")
            plans["main"] = ([None] * ordinal, json.dumps({
                "observed": "The stated record marks zero as skipped.",
                "unverified": ["File interpretation only."], "disagreements": [],
            }))
        elif ordinal >= len(actions):
            plans["main"] = ([None] * ordinal, "The zero case was skipped." if not edited
                             else "The old record cannot establish the new case result.")

    with local_model(plans, inspect_request=capture) as (model, endpoint):
        profile = native_profile(root, project, endpoint, "local", extra_tools=("fs.read",))
        settings = configure(profile, max_decisions=3 if mode == "budget" else 14)
        if mode != "closed":
            settings["environment"]["FOCUS_AGENT_FILE_REVIEW"] = "1"
        write_json(profile, settings)
        model["mode"] = "main"
        result = await native_turn(binary, root, project, profile, "loopback", "case", goal,
                                   lambda tool, args: tool == "fs.read" and args.get("path") == "settlement.txt",
                                   timeout=90)
    write_json(root / "trace.json", trace)
    tool_names = lambda row: {item["function"]["name"] for item in row["request"].get("tools", [])}
    assert "review_file" not in tool_names(trace[0]), "available without a committed read"
    assert ("review_file" in tool_names(trace[1])) == (mode != "closed"), mode
    children = [row for row in trace if row["child"]]
    assert len(children) == int(mode == "reviewed"), (mode, len(children))
    parent_text = wire_text(trace[-1]["request"])
    handoff = "The stated record marks zero as skipped." in parent_text and "file_window" in parent_text
    assert handoff == (mode == "reviewed"), mode
    events = [row["event"] for row in result["events"]]
    reads = [event["output"] for event in events if event["type"] == "tool_finished"
             and event["output"]["tool_name"] == "fs.read"]
    assert len(reads) == 1, mode
    if mode in {"stale", "budget"}:
        expected = "file_source_unconfirmed" if mode == "stale" else "parent_decision_reserved"
        assert expected in parent_text, (mode, parent_text[-1500:])
    if mode == "unread":
        assert "read that file in this turn first" in parent_text, mode
    return {"mode": mode, "requests": len(trace), "child_calls": len(children),
            "parent_handoff": handoff, "native_reads": len(reads)}


async def main(args):
    binary = args.binary.resolve(strict=True)
    args.work.mkdir()
    report = {"binary_sha256": sha256(binary.read_bytes()).hexdigest(), "cold": {}, "review": {}}
    refresh_cases = [
        ("refresh", {"source_refresh": True, "mode": "refresh"}, 1, "delivered"),
        ("disabled", {"source_refresh": False, "mode": "refresh"}, 0, "not_delivered"),
        ("stable", {"source_refresh": True, "changed": False}, 0, "delivered"),
        ("historical", {"source_refresh": True, "mode": "history"}, 0, "delivered"),
        ("no-read", {"source_refresh": True, "extra_directive": " Do not read src/router.rs again."}, 0, "not_delivered"),
        ("model-read", {"source_refresh": True, "mode": "correct"}, 0, "delivered"),
        ("same-file-history", {"source_refresh": True, "extra_directive":
                              " Also quote the historical handler initially read in src/router.rs."},
         0, "not_delivered"),
    ]
    for label, options, refreshed, delivery in refresh_cases:
        row = await cold_case(binary, args.work / label, **options)
        report["cold"][label] = row
        write_json(args.work / "summary.json", report)
        assert len(row["runtime_refreshes"]) == refreshed and row["delivery"] == delivery, row
        if delivery == "delivered":
            assert row["correct_value"], row
        if refreshed:
            assert row["cold_reads"] == ["src/router.rs"] and row["cold_requests"] == 2, row
        print(label, row, flush=True)
    for label in ("closed", "unused", "reviewed", "stale", "unread", "budget"):
        row = await review_case(binary, args.work / f"review-{label}", label)
        report["review"][label] = row
        write_json(args.work / "summary.json", report)
        print(label, row, flush=True)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", required=True, type=Path)
    parser.add_argument("--work", required=True, type=Path)
    asyncio.run(main(parser.parse_args()))
