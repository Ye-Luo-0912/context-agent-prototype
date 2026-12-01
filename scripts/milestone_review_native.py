"""Exercise review of scoped, dependent milestones after a verified source changes."""
import argparse
import asyncio
import json
import os
from pathlib import Path
import sys

from product_trial import inspect, native_profile, native_turn, write_json
from smoke_project_session import local_model

CONTRACT = [
    ("migration", ["data"], []),
    ("offline_api", ["api"], ["migration"]),
    ("old_client", ["client"], ["offline_api"]),
    ("inventory_report", ["reporting"], []),
]
CHECKER = '''import pathlib, sys
name = sys.argv[1]
if pathlib.Path(name).read_text(encoding="utf8") != "ready\\n":
    raise SystemExit(2)
print('{"schema":"agent.validation.v1","passed":1,"failed":0,"unknown":0,"positive_passed":1,"negative_passed":0}')
'''


async def run(binary, output):
    project = output / "project"
    project.mkdir(parents=True, exist_ok=False)
    (output / "operator").mkdir()
    (project / "check.py").write_text(CHECKER, encoding="utf8")
    nodes = []
    plan = []
    for id_, sources, deps in CONTRACT:
        path = sources[0] + ".txt"
        (project / path).write_text("ready\n", encoding="utf8")
        nodes.append({"id": id_, "requirement": f"Deliver and verify {path}", "source_paths": [path],
                      "relations": {"depends_on": deps}})
    plan.append(("task_manage", {"base_anchor_revision": 0, "validation_checks": nodes}))
    for row in nodes:
        file = row["source_paths"][0]
        plan.append(("fs_read", {"path": file}))
        plan.append(("process_run", {"argv": [sys.executable, "check.py", file],
                                     "validation_check_id": row["id"],
                                     "validation_scope": {"phase": "delivery", "target": file}}))
    approved_argv = [args["argv"] for name, args in plan if name == "process_run"]
    env = {"LOCALAPPDATA" if os.name == "nt" else "HOME": str(output / "operator")}
    with local_model({"repair": (plan, "Four checks were exercised. Review their observations.")}) as (model, endpoint):
        profile = native_profile(output, project, endpoint, "local-model",
                                 extra_tools=("fs.read", "task.manage", "process.run"))
        config = json.loads(profile.read_bytes())
        config.update(max_decisions=24, timeout_secs=180, final_reviews=2, discover_project_recipes=False)
        write_json(profile, config)
        task = await native_turn(binary, output, project, profile, "local-milestone", "milestones",
                                 "Verify data.txt, api.txt, client.txt and reporting.txt. Record the acceptance dependencies.",
                                 lambda name, args: name == "process.run" and args["argv"] in approved_argv,
                                 process_env=env, timeout=120)
        assert task["code"] == 0, task["code"]
        calls_before_review = model["calls"]
        before = await inspect(binary, project, profile, "--session=milestones", "--review", "--jsonl", process_env=env)
        (project / "data.txt").write_text("changed after verification\n", encoding="utf8")
        after = await inspect(binary, project, profile, "--session=milestones", "--review", "--jsonl", process_env=env)
        assert model["calls"] == calls_before_review
    write_json(output / "before.json", before)
    write_json(output / "after.json", after)
    assert before["task_id"] == after["task_id"] == task["task_id"]
    original = {row["id"]: row for row in before["validation_milestones"]}
    changed = {row["id"]: row for row in after["validation_milestones"]}
    assert set(original) == set(changed) == {row[0] for row in CONTRACT}
    for id_, row in original.items():
        assert row["sources_match"] is True and row["last_observation"]["operation_id"], row
        assert row["last_observation"] == changed[id_]["last_observation"]
    assert changed["migration"]["sources_match"] is False and changed["migration"]["followup"] == "source_changed"
    assert changed["offline_api"]["sources_match"] is True and changed["offline_api"]["dependencies_to_review"] == ["migration"]
    assert changed["old_client"]["sources_match"] is True and changed["old_client"]["dependencies_to_review"] == ["offline_api"]
    assert original["inventory_report"] == changed["inventory_report"] and changed["inventory_report"]["sources_match"] is True
    write_json(output / "summary.json", {"task": task["task_id"], "observations": len(changed),
                                        "source_change": "migration", "independent_unchanged": "inventory_report",
                                        "local_requests": calls_before_review})
    print("Four native receipts preserved, two dependent stages flagged, independent report unchanged", flush=True)


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--binary", type=Path, required=True)
    p.add_argument("--output", type=Path, required=True)
    args = p.parse_args()
    asyncio.run(run(args.binary.resolve(strict=True), args.output.resolve()))
