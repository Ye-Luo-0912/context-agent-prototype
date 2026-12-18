"""Local-only checks of the changed tool contract, version facts, and independent reader."""

import argparse
import asyncio
import importlib.util
import json
from pathlib import Path
from unittest.mock import patch

import goals

spec = importlib.util.spec_from_file_location(
    "goal_controls", goals.HERE / "controls.py"
)
controls = importlib.util.module_from_spec(spec)
spec.loader.exec_module(controls)
behavior, events = controls.behavior, controls.events


async def exercise(root, binary, scenario):
    # Run a real length rejection under the controlled local B path, or
    # use the two-write positive control. Only the scripted model is changed.
    payload = dict(goals.prior.ATTEMPTS[1], expected_revision=0)
    block = "refused" if scenario == "incident" else "clean"
    if scenario == "incident":
        payload = goals.p.load_json(goals.HERE / "observed-put.json")
    if scenario == "missing":
        payload.pop("expected_revision")
    if scenario == "aligned":
        payload["expected_revision"] = 1
    if scenario == "new":
        payload.update(id="fresh-rule", expected_revision=0)
    if scenario == "future":
        payload.update(id="fresh-rule", expected_revision=1)
    if scenario == "replace":
        payload = goals.PUT[1]
    script = "C" if scenario == "replace" else "B"
    write_json = goals.p.write_json

    def settings(path, config):
        if scenario == "disabled" and path.name == "profile.json":
            config["environment"]["FOCUS_AGENT_DECISION_CHECKS"] = "0"
        write_json(path, config)

    with (
        patch.object(goals, "PUT", ("task_notes", payload)),
        patch.object(goals.p, "write_json", settings),
    ):
        info, _ = await goals.session(binary, root, block, script, None)
    wire = goals.p.load_json(root / "wire.json")[3:]
    spec = next(
        t["function"]
        for t in wire[0]["tools"]
        if t["function"]["name"] == "project_memory"
    )
    action = behavior(root, info, block)
    assert action["delivery"]
    observed = action["reader_revision"]
    messages = [m for m in wire[1]["messages"] if m["role"] == "tool"]
    output = [
        e["output"]
        for e in events(root, "decision")
        if e["type"] == "tool_finished" and e["output"]["tool_name"] == "task.notes"
    ][-1]
    if scenario == "replace":
        assert (
            output["ok"]
            and observed == [2]
            and info["readback"][0]["replaces_revision"] == 1
        )
        assert action["committed"] == [("local", 2), ("publish", 2)]
        facts = None
    else:
        assert (
            not output["ok"]
            and output["metadata"]["executed"] is False
            and observed == [1]
            and not action["committed"]
        )
        [message] = [m for m in messages if m["tool_call_id"] == output["call_id"]]
        facts = json.loads(message["content"].removeprefix("argument_schema_repair: "))
        assert (
            facts["over_by"] == (21 if scenario == "incident" else 20)
            and facts["executed"] is False
            and facts["current_task_revision"]
            == (None if scenario in ("future", "new") else 1)
        )
        if scenario in ("mismatch", "future", "incident"):
            assert (
                facts["revision_mismatch"]
                and facts["submitted_revision"] == payload["expected_revision"]
            )
        else:
            assert "revision_mismatch" not in facts
        assert ("missing_put_fields" in facts) == (scenario == "missing")
    assert ("Withdraw removes it from search" in spec["description"]) == (
        scenario != "disabled"
    )
    return {
        "project_tool": spec["description"],
        "feedback": facts,
        "committed": action["committed"],
        "reader_revision": observed,
    }


async def main(args):
    if not __debug__:
        raise ValueError("enable assertions")
    binary = args.binary.resolve(strict=True)
    root = args.work.resolve()
    root.mkdir()
    summary = {"binary": goals.p.digest(binary), "checks": {}}
    for name in (
        ("incident",)
        if args.incident_only
        else (
            "mismatch",
            "aligned",
            "missing",
            "new",
            "future",
            "disabled",
            "replace",
            "incident",
        )
    ):
        summary["checks"][name] = await exercise(root / name, binary, name)
        goals.p.write_json(root / "checked.json", summary)
        print(name, "ok", flush=True)


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("--incident-only", action="store_true")
    for arg in ("binary", "work"):
        parser.add_argument("--" + arg, type=Path, required=True)
    asyncio.run(main(parser.parse_args()))
