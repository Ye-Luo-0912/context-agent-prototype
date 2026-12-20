"""Check observation-driven project recall through a real agent-session model wire."""

import argparse
import asyncio
import json
from pathlib import Path

from open_task_cases import LEDGER_SCHEMA
from open_task_trial import seed_memory, tool_payload, tools_done, write_seed
from product_trial import native_profile, native_turn, write_json
from smoke_project_session import local_model


GOAL = "Could you take a look at the package for me?"
CLUE = "The active queue belongs to the monthly invoice balance and reopened reconciliation."
MODES = ("late-read", "late-grep", "unrelated", "disabled", "repeated")


async def exercise(binary, root, mode, *, dynamic=True):
    root.mkdir(parents=True)
    project = root / "project"
    project.mkdir()
    state = root / "state"
    noise = [f"artifacts/packet-{n}.txt" for n in range(9)]
    write_seed(project, {
        **LEDGER_SCHEMA.files,
        **{path: f"Teal bronze geometry index {i}.\n" for i, path in enumerate(noise)},
        "dispatch.txt": "Northwind " + CLUE + "\n",
    })
    prior = await seed_memory(binary, root, project, state)
    run = root / "investigation"
    run.mkdir()
    first_reads = [("fs_read", {"path": path}) for path in noise[:5]]
    clue = ("search_grep", {"pattern": "Northwind", "path": "dispatch.txt"}) if mode == "late-grep" else (
        "fs_read", {"path": "dispatch.txt"}
    )
    query = ("project_memory", {"op": "search", "query": "monthly invoice balance reopened"})
    if mode == "unrelated":
        steps = first_reads + [("fs_read", {"path": path}) for path in noise[5:]]
    elif mode == "repeated":
        steps = first_reads + [clue] + [("fs_read", {"path": path}) for path in noise[5:]] + [clue]
    elif mode in {"late-read", "late-grep"} and dynamic:
        steps = first_reads + [clue, query]
    else:
        steps = first_reads + [clue]

    wire = []

    def capture(_phase, _ordinal, request):
        wire.append(request)

    with local_model({"task": (steps, "The materials were inspected.")}, inspect_request=capture) as (model, endpoint):
        profile = native_profile(run, project, endpoint, "local", state=state,
                                 extra_tools=("fs.read", "search.grep"))
        config = json.loads(profile.read_bytes())
        config.update(max_decisions=14, final_reviews=1)
        config["environment"]["FOCUS_AGENT_PROJECT_RECALL"] = str(int(mode != "disabled"))
        write_json(profile, config)
        model.update(mode="task", round=0)
        result = await native_turn(binary, run, project, profile, "loopback", "investigate", GOAL,
                                   lambda tool, args: tool == "project.memory" and args.get("op") == "search")
    write_json(root / "wire.json", wire)
    offered = [i for i, request in enumerate(wire, 1)
               if any(item["function"]["name"] == "project_memory" for item in request["tools"])]
    notices = [i for i, request in enumerate(wire, 1)
               if any(message.get("name") == "project_memory_observations" and message["role"] == "user"
                      for message in request["messages"])]
    expected = dynamic and mode in {"late-read", "late-grep", "repeated"}
    if expected:
        assert offered[0] == 7 and notices == [7], (mode, offered, notices)
        assert CLUE in str(wire[6]["messages"]), mode
        cue = next(json.loads(message["content"]) for message in wire[6]["messages"]
                   if message.get("name") == "project_memory_observations")
        assert cue["project_memory"]["source_status"] == "unchecked"
        assert cue["project_memory"]["related_record"]["memory_id"] in {row["memory_id"] for row in prior.values()}
        assert "Earlier arrival-order" not in str(wire[6]["messages"])
    else:
        assert not offered and not notices, (mode, offered, notices)
    if mode == "repeated":
        assert offered == [7, 8, 9, 10], offered
    outputs = [output for output in tools_done(result) if output["tool_name"] == "project.memory"]
    statuses = {}
    if expected and mode != "repeated":
        assert len(outputs) == 1 and outputs[0]["ok"], outputs
        hits = {hit["memory_id"]: hit["status"] for hit in tool_payload(outputs[0])["matches"]}
        statuses = {label: hits[row["memory_id"]] for label, row in prior.items()}
        assert statuses == {"stale": "source_changed", "usable": "sources_unchanged"}, statuses
    else:
        assert not outputs
    return {"mode": mode, "offered": offered, "notices": notices, "statuses": statuses}


async def main(args):
    args.work.mkdir()
    binary = args.binary.resolve(strict=True)
    rows = []
    for mode in MODES:
        row = await exercise(binary, args.work / mode, mode)
        rows.append(row)
        print(mode, row, flush=True)
    if args.baseline:
        row = await exercise(args.baseline.resolve(strict=True), args.work / "baseline", "late-read", dynamic=False)
        rows.append({"variant": "baseline", **row})
        print("baseline", row, flush=True)
    write_json(args.work / "summary.json", rows)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, required=True)
    parser.add_argument("--baseline", type=Path)
    parser.add_argument("--work", type=Path, required=True)
    asyncio.run(main(parser.parse_args()))
