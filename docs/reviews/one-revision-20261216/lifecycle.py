"""Scripted negative and positive controls in unmodified native sessions, without a provider."""

import argparse
import asyncio
import json
from pathlib import Path

from experiment import g, p, revision

SCENARIOS = (
    "observed", "explicit", "denied", "source_changed", "partial", "unread",
    "stale", "withdrawn", "wrong_id", "disabled",
)


async def one(binary, folder, scenario):
    owner, reader = folder / "owner", folder / "reader"
    owner.mkdir(parents=True)
    reader.mkdir()
    project = folder / "project"
    source = g.notes.place(project, "policy/rule.txt", g.case.original_source)
    g.notes.place(project, "audit/example.txt", g.case.observation + "\nSecond line.\n")
    original = {
        "op": "put",
        "id": g.TARGET,
        "kind": "finding",
        "scope": "sources",
        "text": g.case.earlier,
        "evidence_paths": ["policy/rule.txt"],
        "expected_revision": 0,
    }
    read = ("fs_read", {"path": "policy/rule.txt"})
    example = ("fs_read", {"path": "audit/example.txt"})
    withdraw = (
        "project_memory",
        {"op": "withdraw", "id": g.TARGET, "expected_revision": 1},
    )
    steps = [read, ("task_notes", original), g.SEED]
    action, args = revision()
    if scenario == "explicit":
        args["expected_revision"] = 1
    if scenario == "stale":
        args["expected_revision"] = 2
    if scenario == "wrong_id":
        args["id"] = "unrelated"
        args["expected_revision"] = 1
    if scenario == "withdrawn":
        steps.append(withdraw)
        args["expected_revision"] = 1
    steps.append(read)
    if scenario == "partial":
        steps.append(("fs_read", {"path": "audit/example.txt", "start_line": 1, "end_line": 1}))
    elif scenario != "unread":
        steps.append(example)
    steps.extend([(action, args), ("task_notes", {"op": "list", "id": g.TARGET})])
    plans = {"owner": (steps, "Finished the local review.")}
    success = scenario in ("observed", "explicit")

    def capture(phase, i, q):
        if phase != "owner":
            return
        if i == 3:
            source.write_bytes(g.case.updated_source.encode())
        if i == len(steps) - 2 and scenario == "source_changed":
            source.write_bytes(b"Another policy revision.\n")

    def permit(name, fields):
        if name == "project.memory" and fields.get("op") == "revise":
            assert fields["expected_revision"] == 1 and fields["text"] == args["text"]
            return scenario != "denied"
        return name in g.TOOLS

    with p.local_model(plans, inspect_request=capture) as (model, url):
        settings = p.native_profile(
            folder, project, url, g.notes.MODEL, memory=True, extra_tools=g.TOOLS
        )
        g.notes.configure(settings, 14)
        cfg = p.load_json(settings)
        if scenario in ("denied", "observed"):
            cfg["project_memory_write"] = False
        cfg["environment"].update(
            FOCUS_AGENT_PROJECT_REVISION="0" if scenario == "disabled" else "1",
            FOCUS_AGENT_PROJECT_EVOLUTION="1",
            FOCUS_AGENT_GOAL_OUTCOMES="0",
            FOCUS_AGENT_DECISION_CHECKS="0",
        )
        p.write_json(settings, cfg)
        model.update(mode="owner", round=0)
        result = await p.native_turn(
            binary, owner, project, settings, "loopback", "owner", "Review tenant-balance.", permit
        )
        ops = p.tools_done(result)
        assert len(ops) == len(steps) and all(o["ok"] for o in ops[:-2]), [
            o["summary"] for o in ops
        ]
        identity = ops[2]["metadata"]["memory_id"]
        approvals = [a["allowed"] for a in result["approvals"] if a["tool"] == "project.memory"]
        expected = {"denied": [True, False], "observed": [True, True], "withdrawn": [True]}
        assert approvals == expected.get(scenario, []), (scenario, approvals)
        assert ops[-2]["ok"] == success, (scenario, ops[-2]["summary"])
        [saved] = json.loads(ops[-1]["model_content"])["notes"]
        local = saved["note"]
        assert local["revision"] == (2 if success else 1)
        assert local["text"] == (args["text"] if success else g.case.earlier)
        plans["reader"] = (
            [
                g.search(identity),
                (
                    "project_memory",
                    {"op": "search", "query": identity, "view": "previous"},
                ),
                read,
                example,
            ],
            "Inspection finished.",
        )
        model.update(mode="reader", round=0)
        inspect = await p.native_turn(
            binary,
            reader,
            project,
            settings,
            "loopback",
            "reader",
            "Check the current and previous project records.",
            lambda name, args: (
                name == "fs.read"
                or name == "project.memory"
                and args.get("op") == "search"
            ),
        )
        assert inspect["task_id"] != result["task_id"]
        active, prior, *_ = p.tools_done(inspect)
        current = g.hits(active)
        withdrawn = scenario == "withdrawn"
        if withdrawn:
            assert not current and not g.hits(prior)
        elif success:
            [hit] = current
            [past] = g.hits(prior)
            assert (
                hit["memory_id"] == past["memory_id"] == identity
                and hit["note_revision"] == 2
                and hit["replaces_revision"] == 1
            )
            assert (
                hit["claim"] == g.PUT[1]["text"]
                and hit["status"] == "sources_unchanged"
            )
            assert past["note_revision"] == 1 and past["superseded_by_revision"] == 2
            assert past["claim"] == g.case.earlier and past["status"] == "historical"
            assert (
                past["coverage"]["changed"] == 1
                and past["evidence"][0]["resources"][0]["revision"]
                == ops[0]["metadata"]["revision"]
            )
            assert json.loads(prior["model_content"])["page"]["usable"] == 0
        else:
            assert (
                len(current) == 1
                and current[0]["claim"] == g.case.earlier
                and current[0]["note_revision"] == 1
                and not prior["ok"]
            )
    return {
        "current": [h["note_revision"] for h in current],
        "historical": [h["note_revision"] for h in g.hits(prior)]
        if prior["ok"]
        else None,
        "project_approvals": approvals,
        "revision_success": ops[-2]["ok"],
        "task_revision": local["revision"],
        "result": ops[-2]["summary"][:210],
        "different_reader": True,
    }


async def main(args):
    if not __debug__:
        raise ValueError("enable assertions")
    root = args.work.resolve()
    root.mkdir()
    binary = args.binary.resolve(strict=True)
    data = {"binary": p.digest(binary), "controls": {}}
    for scenario in SCENARIOS:
        data["controls"][scenario] = await one(binary, root / scenario, scenario)
        print(scenario, data["controls"][scenario], flush=True)
        p.write_json(root / "summary.json", data)


if __name__ == "__main__":
    a = argparse.ArgumentParser()
    a.add_argument("--binary", type=Path, required=True)
    a.add_argument("--work", type=Path, required=True)
    asyncio.run(main(a.parse_args()))
