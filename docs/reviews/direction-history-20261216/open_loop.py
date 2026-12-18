"""Offline-only controls. Eight full reads cannot settle an explicit open loop."""

import argparse
import asyncio
import hashlib
from pathlib import Path
from directions import ORIGINAL, HANDOFF, TARGET, activity, base, p

PENDING = "Confirm the inventory exception before release."


async def run(binary, root, leave_open):
    root.mkdir()
    project = root / "project"
    steps = []
    for i in range(8):
        path = f"archive/log-{i}.txt"
        rows = [hashlib.sha256(f"inventory/{i}/{n}".encode()).hexdigest() for n in range(84)]
        base.g.notes.place(project, path, "\n".join(rows) + "\n")
        steps.append(("fs_read", {"path": path}))
    for path, contents in zip(base.PATHS, base.originals("updated"), strict=True):
        base.g.notes.place(project, path, contents)
    steps.append(("task_manage", {"base_anchor_revision": 0, "plan_progress": ["Read the files."],
                                  "open_loops": [PENDING] if leave_open else []}))
    plans = {"early": (steps, "Review recorded."), "later": ([base.READS[0], ("fs_read", {"path": TARGET})],
                                                             "Review noted.")}
    packets = []

    def capture(phase, i, q):
        if phase == "later":
            packets.append(q)

    def extra(i, q):
        return [base.READS[1]] if local["mode"] == "later" and i == 0 else []

    with p.local_model(plans, inspect_request=capture, additional_calls_for_request=extra) as (local, url):
        profile = p.native_profile(root, project, url, base.g.notes.MODEL, memory=True, extra_tools=base.TOOLS)
        base.g.notes.configure(profile, 16)
        cfg = p.load_json(profile)
        cfg["environment"].update(FOCUS_AGENT_DIRECTION_HISTORY="1", FOCUS_AGENT_VERIFIED_FILES="1")
        p.write_json(profile, cfg)
        task = None
        for phase, text in (("early", ORIGINAL), ("later", HANDOFF)):
            local.update(mode=phase, round=0)
            folder = root / phase
            folder.mkdir()
            result = await p.native_turn(binary, folder, project, profile, "loopback",
                                         "work", text, lambda name, args: name in ("fs.read", "task.manage"),
                                         expected_task=task)
            outputs = p.tools_done(result)
            assert all(o["ok"] for o in outputs), [o["summary"] for o in outputs]
            if phase == "early":
                assert len(outputs) == 9 and outputs[-1]["tool_name"] == "task.manage"
                task = result["task_id"]
            else:
                assert result["ready"]["resumed_from_checkpoint"] and result["task_id"] == task
                assert len(outputs) == 3 and outputs[2]["metadata"]["covers_file"]
    label = activity(packets[1])
    assert label and len(label["full_reads_in_that_turn"]) == 8
    assert label["open_loops_recorded"] == int(leave_open)
    body = "\n".join(m.get("content") or "" for m in packets[1]["messages"])
    assert ORIGINAL in body and HANDOFF in body
    assert (PENDING in body) == leave_open
    return {"open_loop": leave_open, "full_reads": 8, "prompt_kept_loop": PENDING in body,
            "compacted": body.count('"earlier_full_read":true'), "readback": True}


async def main(binary, root):
    root.mkdir()
    closed = await run(binary, root / "reads", False)
    pending = await run(binary, root / "loop", True)
    assert closed["compacted"] > 0 and not pending["compacted"], (closed, pending)
    p.write_json(root / "checked.json", {"binary": p.digest(binary), "checks": [closed, pending]})
    print(closed, pending)


if __name__ == "__main__":
    if not __debug__:
        raise ValueError("enable assertions")
    cli = argparse.ArgumentParser()
    cli.add_argument("--work", type=Path, required=True)
    cli.add_argument("--binary", type=Path, required=True)
    args = cli.parse_args()
    asyncio.run(main(args.binary.resolve(strict=True), args.work.resolve()))
