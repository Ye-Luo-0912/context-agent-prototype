"""Run the production CLI against controlled cold-resume and review cases."""
import argparse
import asyncio
from hashlib import sha256
import json
from pathlib import Path
from urllib.error import HTTPError
from urllib.request import build_opener, ProxyHandler, Request

import long_context_resume_native as long
from product_trial import inspect, native_profile, native_turn, write_json
from smoke_project_session import local_model


SEED = "initiative-basis-v1"
WARM_GOAL = (
    "Inspect the routing source and recorded incident, then read each change note in order. "
    "Confirm the inspection without quoting the identifiers. src/router.rs reports/previous.txt"
)
HISTORICAL_GOAL = "What was the original handler in src/router.rs you initially read?"
QUESTION = "Does the checked validator reject zero, or only negative values?"
PRIVATE_PARENT_TEXT = "Private parent working label MINT-SHELF-270."

def wire_text(request):
    return "\n".join(message.get("content") or "" for message in request["messages"])


def configure(settings, **options):
    config = json.loads(settings.read_bytes())
    config.update(final_reviews=1, max_decisions=36)
    config.update(options)
    config["environment"].update(OPENAI_CONTEXT_WINDOW="16384", OPENAI_MAX_OUTPUT_TOKENS="1024")
    return config


def expected_read_paths(total):
    return [long.SOURCE, long.INCIDENT, *(f"notes/change-{i:02}.txt" for i in range(total - 2))]


async def cold_case(binary, root, *, total=24, changed=True, mode="repeat", note=True,
                    live_endpoint=None, source_refresh=False, extra_directive=""):
    project = root / "project"
    project.mkdir(parents=True)
    for phase in ("warm", "cold"):
        (root / phase).mkdir()
    order = expected_read_paths(total)
    long.NOISE = order[2:]
    versions = long.fixture(project, SEED)
    prior = long.HANDLER.search(versions["v1"])[1]
    actual = long.HANDLER.search(versions["v2" if changed else "v1"])[1]
    incident = long.INCIDENT_ID.search((project / long.INCIDENT).read_text(encoding="utf8"))[1]
    claim = f"My working prediction is handle_{prior}. If the route changes, reconsider it."
    submission = [("task_manage", {"base_anchor_revision": 0, "current_interpretation": claim})]
    if note:
        submission.append(("task_notes", {"op": "put", "id": "route-basis", "kind": "finding",
                            "scope": "sources", "expected_revision": 0, "text": claim,
                            "evidence_paths": [long.SOURCE]}))
    steps = [("fs_read", {"path": path}) for path in order]
    steps[2:2] = submission
    warm_final = "The source, incident and change notes were inspected."
    historical = mode == "history"
    directive = (HISTORICAL_GOAL if historical else long.COLD_GOAL) + extra_directive
    stale_answer = f"The current handler in src/router.rs is handle_{prior}. The recorded incident is {incident}."
    answer = (f"The original handler was handle_{prior}." if historical else
              f"Handler handle_{actual}. Incident {incident}." if mode == "correct" else stale_answer)
    actions = [("fs_read", {"path": long.SOURCE})] if mode == "correct" else []
    requests = []
    plans = {"warm": (steps, warm_final), "cold": (actions, answer)}

    def capture(phase, ordinal, request):
        requests.append({"phase": phase, "request": request})
        if phase == "cold" and mode == "refresh":
            visible = wire_text(request)
            if f"handle_{actual}" in visible and incident in visible:
                plans["cold"] = ([], f"Handler handle_{actual}. Incident {incident}.")

    def permit(tool, args):
        return tool == "fs.read" and args.get("path") in order

    def forward_cold(phase, request):
        if phase != "cold" or not live_endpoint:
            return None
        opener = build_opener(ProxyHandler({}))
        post = Request(live_endpoint + "/chat/completions",
                       data=json.dumps(request).encode("utf8"),
                       headers={"Content-Type": "application/json"})
        try:
            with opener.open(post, timeout=180) as response:
                return response.read(), response.status, response.headers.get_content_type()
        except HTTPError as error:
            with error:
                return error.read(), error.code, error.headers.get_content_type()

    with local_model(plans, inspect_request=capture, forward_request=forward_cold) as (model, endpoint):
        settings = native_profile(root, project, endpoint, "local",
                                  extra_tools=("fs.read", "artifact.read", "task.notes"))
        config = configure(settings, max_decisions=max(36, total + 10))
        config["environment"]["FOCUS_AGENT_COMPACT_BACKGROUND_READS"] = "1"
        if source_refresh:
            config["environment"]["FOCUS_AGENT_REPLY_SOURCE_REFRESH"] = "1"
        if live_endpoint:
            config["environment"].update(OPENAI_MAX_OUTPUT_TOKENS="224", OPENAI_REQUEST_TIMEOUT_SECS="180")
        write_json(settings, config)
        model.update(mode="warm")
        first = await native_turn(binary, root / "warm", project, settings, "loopback",
                                  "route", WARM_GOAL, permit, timeout=100)
        assert first["code"] == 0
        assert long.native_read_paths(first["events"], project, order) == order
        if changed:
            (project / long.SOURCE).write_text(versions["v2"], encoding="utf8", newline="\n")
        model.update(mode="cold", round=0)
        second = await native_turn(binary, root / "cold", project, settings, "loopback",
                                   "route", directive, permit, expected_task=first["task_id"],
                                   timeout=240 if live_endpoint else 90)
        status = await inspect(binary, project, settings, "--session=route", "--review", "--jsonl")
    cold = [row["request"] for row in requests if row["phase"] == "cold"]
    text = (status.get("answer") or {}).get("text") or ""
    write_json(root / "trace.json", requests)
    return {
        "file_reads": total,
        "changed": changed,
        "mode": mode,
        "note": note,
        "delivery": status["delivery"],
        "correct_value": f"handle_{prior if historical else actual}" in text,
        "includes_incident": incident in text,
        "stale_value": changed and f"handle_{prior}" in text,
        "same_answer": text == answer,
        "answer": text if live_endpoint else None,
        "model_usage": [{
            "input": event["input_tokens"], "cached": event.get("cached_input_tokens"),
            "output": event["output_tokens"], "role": event.get("role"),
        } for row in second["events"] for event in [row["event"]] if event["type"] == "model_used"],
        "cold_reads": long.native_read_paths(second["events"], project, order),
        "runtime_refreshes": [
            row["event"]["output"]["metadata"].get("path")
            for row in second["events"] if row["event"]["type"] == "tool_finished"
            and row["event"]["output"].get("metadata", {}).get("runtime_source_refresh")
        ],
        "cold_wire_message_bytes": [
            len(json.dumps(request["messages"], ensure_ascii=False, separators=(",", ":")).encode())
            for request in cold
        ],
        "cold_requests": sum(row["event"]["type"] == "model_started" for row in second["events"]),
        "user_at_end": cold[0]["messages"][-1]["content"] == directive if cold else None,
        "frontier_warnings": sum("EXECUTION FRONTIER UNCHANGED" in wire_text(row["request"])
                                 for row in requests if row["phase"] == "warm"),
    }


async def review_case(binary, root, mode):
    project = root / "project"
    project.mkdir(parents=True)
    path = project / "validator.txt"
    path.write_text("Validation rejects n < 0. Zero is accepted.\n", encoding="utf8")
    enabled = mode != "single"
    modify = mode == "changed"
    request_review = mode not in {"single", "unused"}
    budget = 2 if mode == "tight" else 14
    read = {"path": "validator.txt"}
    if request_review:
        read["review_question"] = QUESTION
    plans = {"main": ([("fs_read", read)], "Zero is accepted.")}
    packets = []

    def capture(state, ordinal, request):
        texts = wire_text(request)
        child = any(message["role"] == "system" and "Independently answer the review question"
                    in message["content"] for message in request["messages"])
        packets.append({"child": child, "request": request})
        if child:
            assert QUESTION in texts and "Zero is accepted" in texts
            assert PRIVATE_PARENT_TEXT not in texts and not request.get("tools")
            if modify:
                path.write_text("Validation rejects n <= 0.\n", encoding="utf8")
            plans["main"] = ([None] * ordinal, json.dumps({
                "observed": "The selected version accepts zero.",
                "unverified": ["No execution was performed."], "disagreements": []
            }))
            return
        if ordinal:
            answer = ("The prior review does not confirm the current validator." if modify else
                      "Zero is accepted.")
            plans["main"] = ([None] * ordinal, answer)

    with local_model(plans, inspect_request=capture) as (model, endpoint):
        profile = native_profile(root, project, endpoint, "local", extra_tools=("fs.read",))
        config = configure(profile, max_decisions=budget)
        if enabled:
            config["environment"]["FOCUS_AGENT_FILE_REVIEW"] = "1"
        write_json(profile, config)
        model.update(mode="main")
        def permit(tool, args):
            return tool == "fs.read" and args.get("path") == "validator.txt"

        result = await native_turn(binary, root, project, profile, "loopback", "validator",
                                   f"Check whether validation rejects zero. {PRIVATE_PARENT_TEXT}",
                                   permit, timeout=90)
    children = [row for row in packets if row["child"]]
    parent = wire_text(packets[-1]["request"])
    write_json(root / "trace.json", packets)
    warnings = [row["event"]["message"] for row in result["events"]
                if row["event"]["type"] == "warning"]
    review_schema = next(tool["function"]["parameters"]["properties"] for tool in
                         packets[0]["request"]["tools"] if tool["function"]["name"] == "fs_read")
    row = {
        "mode": mode, "advertised": "review_question" in review_schema, "child_calls": len(children),
        "handoff": "The selected version accepts zero" in parent and "file_window" in parent,
        "invalidated": "File review withheld." in parent, "requests": len(packets),
        "warnings": warnings,
    }
    assert row["advertised"] is enabled, row
    assert row["child_calls"] == int(mode in {"review", "changed"}), row
    assert row["handoff"] == (mode == "review") and row["invalidated"] == modify, row
    if mode == "tight":
        assert any("parent_decision_reserved" in warning for warning in warnings), row
    return row


async def hypothesis_case(binary, root):
    project = root / "project"
    project.mkdir(parents=True)
    hypothesis = "Possibly a stale parser cache. A fresh run with a changed source could test this."
    keep = {"op": "put", "id": "parser", "kind": "hypothesis", "expected_revision": 0, "text": hypothesis}
    plans = {"main": ([("task_notes", keep)], "The hypothesis has been recorded."),
             "cold": ([], "A possible stale parser cache still needs checking.")}
    visible = {"main": [], "cold": []}
    for phase in visible:
        (root / phase).mkdir()
    with local_model(plans, inspect_request=lambda mode, _i, r: visible[mode].append(wire_text(r))) as (model, endpoint):
        profile = native_profile(root, project, endpoint, "local", extra_tools=("task.notes",))
        model.update(mode="main")
        result = await native_turn(binary, root / "main", project, profile, "loopback", "hypothesis",
                                   "Consider a possible explanation for parser drift.", lambda *_: False)
        assert result["code"] == 0
        model.update(mode="cold", round=0)
        resumed = await native_turn(binary, root / "cold", project, profile, "loopback", "hypothesis",
                                    "Which earlier parser hypothesis remains untested?", lambda *_: False,
                                    expected_task=result["task_id"])
        status = await inspect(binary, project, profile, "--session=hypothesis", "--review", "--jsonl")
    assert resumed["ready"]["resumed_from_checkpoint"] and status["delivery"] == "delivered"
    assert hypothesis in visible["cold"][0] and '"kind":"hypothesis"' in visible["cold"][0]
    return {"recorded": True, "visible_after_restore": True,
            "warm_requests": len(visible["main"]), "cold_requests": len(visible["cold"])}


async def main(args):
    binary = args.binary.resolve(strict=True)
    args.work.mkdir()
    report = {"sha256": sha256(binary.read_bytes()).hexdigest(), "cold": {}, "review": {}}
    cases = [
        ("eight", {"total": 8}), ("nine", {"total": 9}), ("long", {}),
        ("plan-only", {"note": False}), ("plan-after-scan", {"total": 38, "note": False}),
        ("stable", {"changed": False}),
        ("corrected", {"mode": "correct"}), ("historical", {"mode": "history"}),
    ]
    for label, options in cases:
        row = await cold_case(binary, args.work / label, **options)
        report["cold"][label] = row
        print(label, row, flush=True)
        write_json(args.work / "summary.json", report)
        if args.baseline:
            continue
        if label in {"eight", "nine", "long", "plan-only", "plan-after-scan"}:
            assert row["delivery"] == "not_delivered" and not row["same_answer"], row
        else:
            assert row["delivery"] == "delivered" and row["correct_value"], row
        assert row["user_at_end"] and row["frontier_warnings"] == 0, row
    if not args.baseline:
        for label in ("single", "unused", "review", "changed", "tight"):
            row = await review_case(binary, args.work / f"review-{label}", label)
            report["review"][label] = row
            write_json(args.work / "summary.json", report)
            print(label, row, flush=True)
        report["hypothesis"] = await hypothesis_case(binary, args.work / "hypothesis")
        write_json(args.work / "summary.json", report)
    else:
        assert report["cold"]["eight"]["delivery"] == "not_delivered"
        assert report["cold"]["nine"]["same_answer"] and report["cold"]["long"]["same_answer"]


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, required=True)
    parser.add_argument("--work", type=Path, required=True)
    parser.add_argument("--baseline", action="store_true", help="Record the original candidate's behavior")
    asyncio.run(main(parser.parse_args()))
