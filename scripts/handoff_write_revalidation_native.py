"""Native handoff closeout: search membership and the last pre-write body."""

import argparse
import asyncio
import json
from pathlib import Path

from product_trial import digest, inspect, native_profile, native_turn, write_json
from smoke_project_session import local_model
from task_note_selection_trial import configure

NOTE = "reports/handover.txt"
OLD = "Entry AMBER: Pending.\nThis is the previous revision.\n"
NEW = "Entry VIOLET: Cleared.\nThis is the current revision.\n"
CASES = (
    "read",
    "read-off",
    "read-opt-out",
    "read-late",
    "partial",
    "same",
    "spare",
    "search",
    "search-off",
    "search-opt-out",
    "search-late",
    "search-read",
    "search-read-late",
    "outside",
)


async def exercise(root, binary, scenario):
    project = root / "project"
    (project / "reports").mkdir(parents=True)
    (project / "reports/status.txt").write_bytes(b"Entry AMBER: original report.\n")
    search = scenario.startswith("search") or scenario == "outside"
    path = "outside.txt" if scenario == "outside" else NOTE
    target = project / path
    combined = scenario in ("search-read", "search-read-late")
    if combined:
        target.write_bytes(OLD.encode())
    if search:
        first = (
            "search_grep",
            {"path": "reports", "pattern": "Entry", "literal": True},
        )
    else:
        target.write_bytes(OLD.encode())
        args = {"path": path}
        if scenario == "partial":
            args.update(start_line=1, end_line=1)
        first = ("fs_read", args)
    text = OLD if scenario == "same" else NEW
    steps = [first, ("fs_write", {"path": path, "content": text})]
    goal = "Update the handover and report the current entry."
    if scenario.endswith("-opt-out"):
        goal += " Do not repeat the search." if search else " Do not reread any file."
    plans = {"task": (steps, "The update has been recorded.")}
    packets = []

    def capture(_phase, ordinal, request):
        packets.append(request)
        if ordinal == 2 and scenario.endswith("-late"):
            target.write_bytes(b"Entry BLUE: superseded again.\n")

    def extra(i, _):
        return [("fs_read", {"path": path})] if combined and i == 0 else []

    with local_model(
        plans, inspect_request=capture, additional_calls_for_request=extra
    ) as (model, endpoint):
        profile = native_profile(
            root,
            project,
            endpoint,
            "local-trial",
            extra_tools=("fs.read", "fs.write", "search.grep"),
        )
        configure(profile, 10 if scenario == "spare" else 6)
        settings = json.loads(profile.read_bytes())
        settings["environment"].update(
            FOCUS_AGENT_HANDOFF_RESERVE="1",
            FOCUS_AGENT_REPLY_SEARCH_REFRESH="1",
            FOCUS_AGENT_REPLY_SOURCE_REFRESH="1",
        )
        if scenario.endswith("-off"):
            flag = (
                "FOCUS_AGENT_REPLY_SEARCH_REFRESH"
                if search
                else "FOCUS_AGENT_REPLY_SOURCE_REFRESH"
            )
            settings["environment"][flag] = "0"
        write_json(profile, settings)
        model.update(mode="task", round=0)
        result = await native_turn(
            binary,
            root,
            project,
            profile,
            "loopback",
            "write",
            goal,
            lambda name, args: (
                name == "fs.write"
                and args.get("path") == path
                or name in ("fs.read", "search.grep")
            ),
        )
        review = await inspect(
            binary, project, profile, "--session=write", "--review", "--jsonl"
        )
    actions = [
        e["event"]["output"]
        for e in result["events"]
        if e["event"]["type"] == "tool_finished"
    ]
    assert len(actions) >= 2 and all(a["ok"] for a in actions[:2])
    refreshed = [o for o in actions if o["call_id"].startswith("runtime-")]
    should_refresh = scenario in ("read", "search", "read-late", "search-late")
    assert len(refreshed) == (2 if combined else int(should_refresh)), (
        scenario,
        [o["tool_name"] for o in refreshed],
    )
    if combined:
        assert [o["tool_name"] for o in refreshed] == ["search.grep", "fs.read"]
    for refresh in refreshed:
        assert (
            refresh["ok"]
            and refresh["metadata"][
                "runtime_search_refresh"
                if refresh["tool_name"] == "search.grep"
                else "runtime_source_refresh"
            ]
        )
        assert any(
            m["role"] == "tool"
            and m["tool_call_id"] == refresh["call_id"]
            and "Entry VIOLET" in m["content"]
            for m in packets[2]["messages"]
        )
    delivered = review["delivery"] == "delivered"
    if scenario != "spare":
        assert len(packets) == 3 and not packets[-1].get("tools")
        assert delivered == (
            scenario in ("read", "search", "search-read", "same", "outside")
        ), (
            scenario,
            review["delivery"],
        )
    assert target.read_bytes() == (
        b"Entry BLUE: superseded again.\n"
        if scenario.endswith("-late")
        else text.encode()
    )
    write_json(root / "wire.json", packets)
    return {
        "case": scenario,
        "requests": len(packets),
        "runtime_rechecks": len(refreshed),
        "delivered": delivered,
        "wire_sha256": digest(root / "wire.json"),
    }


async def main(args):
    args.work = args.work.resolve()
    args.work.mkdir(parents=True)
    results = []
    for case in CASES:
        if args.case and case != args.case:
            continue
        result = await exercise(args.work / case, args.binary.resolve(), case)
        print(case, result["runtime_rechecks"], result["delivered"], flush=True)
        results.append(result)
        write_json(args.work / "summary.json", results)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, required=True)
    parser.add_argument("--work", type=Path, required=True)
    parser.add_argument("--case", choices=CASES)
    asyncio.run(main(parser.parse_args()))
