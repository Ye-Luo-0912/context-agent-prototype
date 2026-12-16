"""Cold owner revision, stale follow-up, and cross-task proof. Local responses only."""

import argparse
import asyncio
import json
from pathlib import Path

from experiment import g, p, revision


async def run(binary, folder):
    folder.mkdir()
    project = folder / "project"
    source = g.notes.place(project, "policy/rule.txt", g.case.original_source)
    g.notes.place(project, "audit/example.txt", g.case.observation + "\n")
    read = ("fs_read", {"path": "policy/rule.txt"})
    sample = ("fs_read", {"path": "audit/example.txt"})
    save = ("task_notes", {**g.PUT[1], "expected_revision": 0, "text": g.case.earlier,
                           "evidence_paths": ["policy/rule.txt"]})
    plans = {"seed": ([read, save, g.SEED], "Project record saved.")}
    wires = []

    def capture(phase, i, request):
        if phase == "owner":
            wires.append(request)

    with p.local_model(plans, inspect_request=capture) as (model, url):
        settings = p.native_profile(folder, project, url, g.notes.MODEL, memory=True, extra_tools=g.TOOLS)
        g.notes.configure(settings, 15)
        cfg = p.load_json(settings)
        cfg["environment"].update(
            FOCUS_AGENT_PROJECT_REVISION="1", FOCUS_AGENT_PROJECT_EVOLUTION="1",
            FOCUS_AGENT_GOAL_OUTCOMES="1", FOCUS_AGENT_DECISION_CHECKS="1",
        )
        p.write_json(settings, cfg)

        async def turn(phase, session, goal, task=None):
            (folder / phase).mkdir()
            model.update(mode=phase, round=0)
            return await p.native_turn(binary, folder / phase, project, settings, "loopback",
                                       session, goal, lambda name, args: name in g.TOOLS, expected_task=task)

        seed = await turn("seed", "owner", "Remember tenant-balance.")
        identity = p.tools_done(seed)[2]["metadata"]["memory_id"]
        source.write_bytes(g.case.updated_source.encode())
        action, args = revision()
        follow = {**args, "text": "A distinct case uses another rule.", "expected_revision": 1}
        plans["owner"] = ([read, sample, g.search(identity), (action, args), (action, follow)],
                          "另一种规则仍是猜测。上述可复用经验目前只存在于本次交接文本中。")
        owner = await turn("owner", "owner", "Review the reusable lessons for tenant-balance.", seed["task_id"])
        actions = p.tools_done(owner)
        assert owner["ready"]["resumed_from_checkpoint"]
        assert len(actions) == 5 and actions[3]["ok"] and not actions[4]["ok"]
        assert actions[3]["metadata"]["note_revision"] == 2
        assert "matching current task" in actions[4]["summary"]
        [first], [last] = [g.prior.receipts(q) for q in wires[4:6]]
        assert first["last_put_this_turn"] == "task_local"
        assert last["last_put_this_turn"] in ("unconfirmed", "not_executed")
        for receipt in (first, last):
            assert receipt["current_task_revision"] == 2
            assert receipt["persistence_receipt"] == "project_catalog"
            assert receipt["project_receipt_for_this_revision_this_turn"] == "published"
        replies = [e["content"] for e in p.events(owner) if e["type"] == "assistant_message"]
        assert replies == [plans["owner"][1]] and len(wires) == 6
        plans["reader"] = ([g.search(identity)], "Checked.")
        reader = await turn("reader", "independent", "Inspect the current project record.")
        [hit] = g.hits(p.tools_done(reader)[0])
        assert reader["task_id"] != owner["task_id"]
        assert hit["note_revision"] == 2 and hit["memory_id"] == identity
        assert hit["claim"] == args["text"] and hit["status"] == "sources_unchanged"
        result = {"binary": p.digest(binary), "receipts": [first, last], "delivered": True,
                  "reader_revision": hit["note_revision"], "requests": len(wires)}
        p.write_json(folder / "summary.json", result)
        print(result)


if __name__ == "__main__":
    cli = argparse.ArgumentParser()
    cli.add_argument("--binary", type=Path, required=True)
    cli.add_argument("--work", type=Path, required=True)
    args = cli.parse_args()
    asyncio.run(run(args.binary.resolve(strict=True), args.work.resolve()))
