"""Local-only named investigation controls over the native command-line runtime."""
import argparse
import asyncio
import hashlib
import json
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
PRIOR = HERE.parent / "context-after-read-20261216"
sys.path.insert(0, str(PRIOR))
from after_read import base, configure, p, view_offered
from pressure import ARCHIVE, body_paths

FLAGS = ("CONTEXT_BLOCKS", "READ_VIEW", "INVESTIGATION_VIEWS")


def view(name, paths=None, question=None):
    args = {"op": "view", "name": name}
    if paths is not None:
        args["focus"] = paths
    if question:
        args["question"] = question
    return "context_manage", args


def directory(q):
    items = [m for m in q["messages"] if m.get("name") == "investigation_views"]
    assert len(items) <= 1 and all(m["role"] == "user" for m in items)
    return json.loads(items[0]["content"]) if items else {}


async def check(binary, root):
    root.mkdir()
    project = root / "project"
    for i, path in enumerate(ARCHIVE):
        rows = [hashlib.sha256(f"activity/{i}/{j}".encode()).hexdigest() for j in range(84)]
        base.g.notes.place(project, path, "\n".join(rows) + "\n")
    reads = [("fs_read", {"path": path}) for path in ARCHIVE]
    first = view("costs", [ARCHIVE[0]], "Which items changed cost?")
    second = view("returns", [ARCHIVE[3]], "What explains returns?")
    plans = {
        "start": ([reads[0], first, second, view("costs")], "Inspection recorded."),
        "resume": ([view("returns"), view("costs"), view("unknown")], "Checked."),
        "changed": ([view("costs"), view("returns")], "Updated observations."),
        "other": ([reads[1], view("costs")], "Independent inspection."),
    }
    packets = {k: [] for k in plans}

    def capture(phase, i, q):
        packets[phase].append(q)
        p.write_json(root / (phase + ".json"), packets[phase])

    def extra(i, q):
        return reads[1:] if model["mode"] == "start" and i == 0 else []

    with p.local_model(plans, inspect_request=capture, additional_calls_for_request=extra) as (model, url):
        profile = p.native_profile(root, project, url, base.g.notes.MODEL, memory=True, extra_tools=base.TOOLS)
        with configure(FLAGS):
            base.g.notes.configure(profile, 25)
        cfg = p.load_json(profile)
        cfg["environment"]["FOCUS_AGENT_INVESTIGATION_VIEWS"] = "1"
        p.write_json(profile, cfg)
        info = {"binary": p.digest(binary), "stages": {}}
        task = None
        for phase in plans:
            if phase == "changed":
                (project / ARCHIVE[0]).write_bytes(b"Changed after the observation.\n")
            model.update(mode=phase, round=0)
            folder = root / phase
            folder.mkdir()
            other = phase == "other"
            result = await p.native_turn(binary, folder, project, profile, "loopback",
                                         "other" if other else "investigation",
                                         "Compare archive entries." if not task or other else "Continue the analysis.",
                                         lambda name, args: name in ("fs.read", "context.manage"),
                                         expected_task=None if other else task)
            outputs = p.tools_done(result)
            if phase == "start":
                task = result["task_id"]
            qs = packets[phase]
            stage = {
                "resumed": bool(result.get("ready") and result["ready"]["resumed_from_checkpoint"]),
                "same_task": result["task_id"] == task,
                "code": result["code"],
                "reads": sum(o["tool_name"] == "fs.read" for o in outputs),
                "views": [{"ok": o["ok"], "message": o["summary"]} for o in outputs
                          if o["tool_name"] == "context.manage"],
                "packets": [{"offered": view_offered(q), "full": body_paths(q, root), "view": directory(q)}
                            for q in qs],
            }
            info["stages"][phase] = stage
            p.write_json(root / "check.json", info)
            print(phase, stage["code"], [o["ok"] for o in stage["views"]],
                  [(q["view"].get("selected"), q["full"]) for q in stage["packets"]], flush=True)
            if result["code"] != 0:
                raise ValueError("native stage failed")
    stages = info["stages"]
    for phase, expected in (("start", [True] * 3), ("resume", [True, True, False]),
                            ("changed", [False, True]), ("other", [False])):
        row = stages[phase]
        assert row["same_task"] == (phase != "other")
        assert row["resumed"] == (phase in ("resume", "changed"))
        assert row["reads"] == {"start": 8, "other": 1}.get(phase, 0)
        assert [v["ok"] for v in row["views"]] == expected
    assert stages["start"]["packets"][1]["full"] == list(ARCHIVE[-2:])
    assert [row["full"] for row in stages["resume"]["packets"]] == [
        [], [ARCHIVE[3]], [ARCHIVE[0]], [ARCHIVE[0]]]
    assert [row["full"] for row in stages["changed"]["packets"]] == [[], [], [ARCHIVE[3]]]
    for phase in ("resume", "changed"):
        for row in stages[phase]["packets"]:
            assert row["view"]["available_views"] == ["costs", "returns"]
            assert row["offered"]
            if row["full"]:
                path = row["full"][0]
                assert row["view"]["selected"] == ("costs" if path == ARCHIVE[0] else "returns")
                assert row["view"]["sources"] == [
                    {"path": path, "version_confirmed": True, "window_in_packet": True}]
    assert not any(row["view"] for row in stages["other"]["packets"])
    return info


if __name__ == "__main__":
    if not __debug__:
        raise RuntimeError("enable assertions")
    a = argparse.ArgumentParser()
    a.add_argument("--binary", type=Path, required=True)
    a.add_argument("--work", type=Path, required=True)
    args = a.parse_args()
    asyncio.run(check(args.binary.resolve(strict=True), args.work.resolve()))
