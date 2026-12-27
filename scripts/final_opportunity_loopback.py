"""Native controls for the last parent decision. Uses no external provider."""

import argparse
import asyncio
import json
from pathlib import Path

from continuation_behavior_trial import check, digest, write_json
from decision_paths_loopback import j, d, t, p
from memory_choices_loopback import advice


async def run(lab, name, steps, last_text, *, room=1, **options):
    expected = last_text or room > 1
    try:
        row = await lab.run(name, steps, cap={"max_requests": len(steps) + room},
                            answer="Inspection recorded.", **options)
    except RuntimeError as err:
        if expected or str(err) != "missing delivery " + name:
            raise
        row = None
    folder = lab.root / name
    trace = list(t.events(folder))
    raw = (json.loads(line) for line in (folder / "native.jsonl").read_bytes().splitlines())
    (goal,) = [entry for entry in raw if entry["kind"] == "goal_result"]
    check(not goal["completed"] and goal["checkpoint_ok"] and goal["delivered"] == expected
          and not any(e["type"] == "task_completed" for e in trace), "wrong closure or missing receipt")
    offered = [len(p.names(q)) for q in lab.packets]
    check(bool(offered[len(steps)]) != last_text and len(offered) == len(steps) + room,
          "wrong decision surface " + name)
    check(sum(e["type"] == "context_consumed" for e in trace) == len(offered), "missing parent receipt")
    if row:
        check(row["reviews"] == room - 1 and not row["approvals"], "added review or approval")
    else:
        check(any(e["type"] == "turn_failed" and e["class"] == "run_budget" for e in trace),
              "unrelated delivery failure")
    return dict(delivered=goal["delivered"], reserved=last_text, tool_counts=offered,
                outcomes=[[o["tool_name"], o["ok"]] for o in t.note_output(folder)])


async def mixed(exe, root, baseline):
    lab = j.Lab(exe, root)
    inspect = ("capability_manage", dict(op="inspect", query="fs statistics zone"))
    absent = ("fs_read", dict(path="harbor/zone.py"))
    invalid = ("fs_read", dict(path="../outside"))
    results = {}
    for key, a, b in [("before", inspect, absent), ("after", absent, inspect),
                      ("current", inspect, t.READS[1]), ("invalid", inspect, invalid)]:
        row = await run(lab, key, [t.READS[0], a], not baseline and key != "invalid", additional={1: [b]})
        check(sorted(row["outcomes"][1:]) == [["capability.manage", False], ["fs.read", key == "current"]],
              "wrong mixed result")
        results[key] = row
    return results


async def saves(exe, root, baseline):
    results = {}
    for key in ("retain", "put", "mixed-put", "correct", "spare", "no-save", "task-only"):
        if baseline and key == "correct":
            continue
        lab = j.Lab(exe, root / key)
        await d.seed(lab, session_name="editor")
        f = lab.project / t.PATHS[0]
        f.write_bytes(f.read_bytes().replace(b"quartz", b"copper"))

        def omit(notes):
            card = notes["lesson_candidate"]
            return "task_notes", dict(candidate=card["candidate"], op="retain", kind="finding")

        def accept(notes):
            card = notes["lesson_candidate"]
            return card["retain_tool"], card["retain"]

        put = dict(op="put", id="rates", kind="finding", scope="sources", expected_revision=0,
                   text="Check the policy and its branch.", evidence_paths=t.PATHS[:2])
        missing = dict(put, expected_revision=4)
        del missing["evidence_paths"]
        steps = [p.lookup, t.READS[0]]
        if key in ("correct", "mixed-put"):
            steps.append(omit)
        if key == "mixed-put":
            steps.extend([("task_notes", missing), ("task_notes", dict(put, expected_revision=4))])
        if key == "no-save":
            steps.append(("task_notes", missing))
        elif key == "task-only":
            steps.append(("task_notes", dict(put, scope="task")))
        else:
            steps.append(accept if key in ("correct", "retain") else ("task_notes", put))
        reserve = not baseline and key in ("retain", "put", "mixed-put", "correct")
        row = await run(lab, "save", steps, reserve, room=2 if key == "spare" else 1,
                        additional={1: t.READS[1:2]})
        proposals = [v for req in lab.packets if (v := advice(req, "lesson_candidate"))]
        if not baseline and key in ("mixed-put", "correct"):
            check(len(proposals) == 2 and proposals[0]["candidate"] != proposals[1]["candidate"]
                  and proposals[1]["correction"] and "kind" not in proposals[1]["retain"],
                  "wrong correction identity")
        else:
            check(len(proposals) == 1, "unearned retry")
        folder = lab.root / "save"
        durable = set()
        saved = []
        for e in t.events(folder):
            if e["type"] == "checkpoint_durable":
                durable.add(e["sequence"])
            if e["type"] == "tool_finished" and (o := e["output"])["tool_name"] == "task.notes" and o["ok"]:
                receipt = json.loads(o["model_content"])
                check(receipt["checkpoint_sequence"] in durable and receipt["storage_scope"] == "task_local",
                      "missing durable local receipt")
                saved.append(receipt)
        check(len(saved) == int(key != "no-save"), "wrong write count")
        if saved:
            record = saved[0]["note"]
            check(record["basis"]["scope"] == ("task" if key == "task-only" else "sources")
                  and bool(record["basis"].get("plan")) == (key in ("retain", "correct")),
                  "confused findings and guides")
        results[key] = dict(row, corrections=len(proposals)-1, writes=len(saved))
    return results


async def main(args):
    args.output.mkdir(parents=True)
    result = {}
    for name, exe in (("base", args.base), ("binary", args.binary)):
        if not exe:
            continue
        result[name] = dict(sha256=digest(exe), mixed=await mixed(exe, args.output / name / "mixed", name == "base"),
                            saves=await saves(exe, args.output / name / "saves", name == "base"))
    write_json(args.output / "CONTROL.json", result)
    print("Verified", {k: len(v["mixed"]) + 2 * len(v["saves"]) for k, v in result.items()})


if __name__ == "__main__":
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("--binary", required=True, type=Path)
    cli.add_argument("--base", type=Path)
    cli.add_argument("--output", required=True, type=Path)
    asyncio.run(main(cli.parse_args()))
