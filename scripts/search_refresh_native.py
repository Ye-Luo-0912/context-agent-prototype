"""Exercise one post-write search through the installed native session."""
import argparse
import asyncio
import json
from pathlib import Path

from open_task_trial import tools_done, write_seed
from product_trial import inspect, native_profile, native_turn, write_json
from smoke_project_session import local_model


PRIOR = "handler=AMBER-417\n"
CURRENT = "handler=INDIGO-291\n"
SEARCH = {"path": "routes", "pattern": "handler=", "literal": True, "limit": 10}
TARGET = "routes/default.txt"
CALL_PREFIX = "runtime-search-refresh-"


async def exercise(binary, root, scenario):
    project = root / "project"
    write_seed(project, {TARGET: PRIOR, "outside.txt": "Initial dispatch note.\n"})
    target = "outside.txt" if scenario == "outside" else TARGET
    updated = PRIOR if scenario == "same-version" else CURRENT
    early_searches = [("search_grep", SEARCH)]
    if scenario == "multiple":
        early_searches.append(("search_grep", {**SEARCH, "pattern": "-417"}))
    write_ordinal = len(early_searches) + 1
    steps = [
        *early_searches,
        ("fs_read", {"path": target}),
        ("fs_write", {"path": target, "content": updated}),
    ]
    plans = {"task": (steps, "I applied the update and the earlier result was AMBER-417.")}
    requests = []
    new_visible = False

    def observe(_, ordinal, request):
        nonlocal new_visible
        requests.append(request)
        if scenario == "partial" and ordinal == write_ordinal:
            (project / "routes" / "unreadable-size.txt").write_bytes(b"Z" * (2 * 1024 * 1024 + 1))
        refreshed = [
            message["content"] for message in request["messages"]
            if message["role"] == "tool" and message.get("tool_call_id", "").startswith(CALL_PREFIX)
        ]
        if not new_visible and any("default.txt:1: handler=INDIGO-291" in body for body in refreshed):
            assert ordinal == write_ordinal + 1, (scenario, ordinal)
            new_visible = True
            plans["task"] = (steps, "The current scoped search identifies INDIGO-291.")
            if scenario == "late":
                (project / "routes" / "late.txt").write_bytes(b"handler=CORAL-815\n")

    def additional(ordinal, _):
        if scenario == "model-search" and ordinal == write_ordinal:
            return [("search_grep", SEARCH)]
        return []

    goal = "Update the dispatch configuration and report the search evidence."
    if scenario == "opt-out":
        goal += " Do not repeat the search after the edit."
    with local_model(plans, inspect_request=observe, additional_calls_for_request=additional) as (model, endpoint):
        profile = native_profile(root, project, endpoint, "local",
                                 extra_tools=("fs.read", "fs.write", "search.grep"))
        config = json.loads(profile.read_bytes())
        config.update(max_decisions=8, final_reviews=1)
        config["environment"]["FOCUS_AGENT_REPLY_SEARCH_REFRESH"] = str(int(scenario != "off"))
        write_json(profile, config)
        model["mode"] = "task"
        run = await native_turn(binary, root, project, profile, "loopback", "dispatch", goal,
                                lambda tool, args: tool == "fs.write" and args["path"] == target)
        overview = await inspect(binary, project, profile, "--session=dispatch", "--review", "--jsonl")

    assert (project / target).read_bytes() == updated.encode(), (scenario, run["approvals"])
    outputs = tools_done(run)
    replayed = [output for output in outputs if output["call_id"].startswith(CALL_PREFIX)]
    assert len(replayed) == int(scenario in {"on", "partial", "late"}), (scenario, [o["tool_name"] for o in outputs])
    if replayed:
        assert replayed[0]["ok"] and replayed[0]["metadata"]["runtime_search_refresh"], replayed
        replay_calls = [
            call for request in requests for message in request["messages"] for call in message.get("tool_calls", [])
            if call["id"].startswith(CALL_PREFIX)
        ]
        assert replay_calls and all(json.loads(call["function"]["arguments"]) == SEARCH for call in replay_calls)
    delivered = overview["delivery"] == "delivered"
    assert delivered == (scenario in {"on", "outside", "same-version", "model-search"}), (scenario, overview)
    if scenario == "on":
        assert new_visible and "INDIGO-291" in overview["answer"]["text"], overview
    if scenario == "partial":
        assert "PARTIAL scan" in replayed[0]["model_content"], replayed
    if scenario == "late":
        assert new_visible and not overview["answer"], overview
    if scenario in {"off", "on"}:
        assert len(requests) == 5, (scenario, len(requests))
    result = {"delivered": delivered, "runtime_searches": len(replayed),
              "requests": len(requests), "fresh_hit_on_wire": new_visible}
    write_json(root / "observations.json", result)
    print(scenario, result, flush=True)


async def main(args):
    binary = args.binary.resolve(strict=True)
    for scenario in ("off", "on", "outside", "same-version", "multiple", "opt-out", "model-search", "partial", "late"):
        await exercise(binary, args.work / scenario, scenario)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, required=True)
    parser.add_argument("--work", type=Path, required=True)
    asyncio.run(main(parser.parse_args()))
