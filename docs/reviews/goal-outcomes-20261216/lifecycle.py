"""Local-only project publication, denial, withdrawal and history over a process restart."""

import argparse
import asyncio
import json
from pathlib import Path

from experiment import g, p

SCENARIOS = (
    "replace",
    "stale",
    "refuse_withdraw",
    "allow_withdraw",
    "legacy_withdraw",
    "unrelated",
)


async def one(binary, folder, scenario):
    owner, reader = folder / "owner", folder / "reader"
    owner.mkdir(parents=True)
    reader.mkdir()
    project = folder / "project"
    source = g.notes.place(project, "policy/rule.txt", g.case.original_source)
    g.notes.place(project, "audit/example.txt", g.case.observation + "\n")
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
    updating = scenario in ("replace", "stale")
    if updating:
        steps.extend([read, example, g.PUT, g.UPDATE])
    elif scenario != "unrelated":
        steps.append(withdraw)
    allow = scenario == "allow_withdraw"
    plans = {"owner": (steps, "Finished the local review.")}
    wire = []

    def capture(phase, i, q):
        if phase != "owner":
            return
        wire.append(q)
        if i == 3 and updating:
            source.write_bytes(g.case.updated_source.encode())
        if i == 6 and scenario == "stale":
            source.write_bytes(b"Replacement input changed again.\n")

    def permit(name, args):
        return name in g.TOOLS and (
            name != "project.memory" or args.get("op") != "withdraw" or allow
        )

    with p.local_model(plans, inspect_request=capture) as (model, url):
        settings = p.native_profile(
            folder, project, url, g.notes.MODEL, memory=True, extra_tools=g.TOOLS
        )
        g.notes.configure(settings, 14)
        cfg = p.load_json(settings)
        cfg["environment"].update(
            FOCUS_AGENT_PROJECT_EVOLUTION="0" if scenario == "legacy_withdraw" else "1",
            FOCUS_AGENT_GOAL_OUTCOMES="1",
            FOCUS_AGENT_DECISION_CHECKS="0",
        )
        p.write_json(settings, cfg)
        model.update(mode="owner", round=0)
        goal = (
            "Inspect project data."
            if scenario == "unrelated"
            else "Review tenant-balance."
        )
        result = await p.native_turn(
            binary, owner, project, settings, "loopback", "owner", goal, permit
        )
        ops = p.tools_done(result)
        assert len(ops) == len(steps) and all(o["ok"] for o in ops[:3]), [
            o["summary"] for o in ops
        ]
        identity = ops[2]["metadata"]["memory_id"]
        approvals = [
            a["allowed"] for a in result["approvals"] if a["tool"] == "project.memory"
        ]
        if scenario == "unrelated":
            assert not any(
                m.get("name") == "goal_outcomes" for q in wire for m in q["messages"]
            )
        if scenario in ("refuse_withdraw", "allow_withdraw"):
            assert approvals == [allow] and ops[-1]["ok"] == allow, (
                scenario,
                approvals,
                ops[-1]["summary"],
            )
        else:
            assert not approvals
        if updating:
            assert ops[-2]["ok"] and ops[-2]["metadata"]["revision"] == 2
            assert ops[-1]["ok"] == (scenario == "replace"), ops[-1]["summary"]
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
        withdrawn = scenario in ("allow_withdraw", "legacy_withdraw")
        if withdrawn:
            assert not current and not g.hits(prior)
        elif scenario == "replace":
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
        "last_tool_success": ops[-1]["ok"],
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
