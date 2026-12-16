"""No provider. Native, isolated sessions for view identity, interval and receipt checks."""

import argparse
import asyncio
import hashlib
from pathlib import Path

from after_read import base, old, p, configure, file_receipt, view_offered, PREVIOUS

FILES = [f"log-{i}.txt" for i in range(8)]
READS = [("fs_read", {"path": path}) for path in FILES]
ADJUST = "context_manage"
ON = ["CONTEXT_BLOCKS", "NATURAL_FOCUS", "READ_VIEW", "DELIVERY_STATE"]
GOAL = "Create handoff.md with the review."
MISS = ("fs_read", {"path": "handoff.md"})
WRITE = ("fs_write", {"path": "handoff.md", "content": "The policy is ready.\n"})


def view(*names, background=()):
    return ADJUST, {"op": "view", "focus": list(names), "background": list(background)}


async def simulate(binary, folder, steps, flags, extra=None, goal="Compare the inputs.",
                   answer="Review recorded.", budget=12, mutation=None):
    folder.mkdir()
    project = folder / "project"
    lines = {}
    for i, name in enumerate(FILES):
        lines[name] = [hashlib.sha256(f"{i}:{j}".encode()).hexdigest() for j in range(84)]
        base.g.notes.place(project, name, "\n".join(lines[name]) + "\n")
    wire = []

    def capture(phase, i, request):
        if mutation:
            mutation(project, i)
        wire.append(request)

    def sibling(i, _):
        return (extra or {}).get(i, [])

    plan = {"local": (steps, answer)}
    with p.local_model(plan, inspect_request=capture, additional_calls_for_request=sibling) as (model, url):
        profile = p.native_profile(folder, project, url, base.g.notes.MODEL, memory=True, extra_tools=base.TOOLS)
        with configure(flags):
            base.g.notes.configure(profile, budget)
        model.update(mode="local", round=0)
        result = await p.native_turn(binary, folder, project, profile, "loopback", "probe", goal,
                                     lambda name, fields: name in (*base.TOOLS, "context.manage"))
    observations = []
    for q in wire:
        texts = [m["content"] for m in q["messages"] if m.get("content")]
        observations.append({
            "view": view_offered(q), "status": file_receipt(q),
            "line_4": [path for path in FILES if any(lines[path][3] in t for t in texts)],
            "line_41": [path for path in FILES if any(lines[path][40] in t for t in texts)],
            "full": [path for path in FILES if any(all(line in text for line in lines[path]) for text in texts)],
        })
    events = list(p.events(result))
    checks = {
        "packets": observations,
        "view_actions": [{"ok": o["ok"], "summary": o["summary"]}
                         for o in p.tools_done(result) if o["tool_name"] == "context.manage"],
        "read_paths": [o["metadata"].get("path") for o in p.tools_done(result)
                       if o["tool_name"] == "fs.read" and o["ok"]],
        "answers": [e["content"] for e in events if e["type"] == "assistant_message"],
        "failures": [e["message"] for e in events if e["type"] == "failure"],
        "written": (project / "handoff.md").exists(),
    }
    p.write_json(folder / "record.json", checks)
    return checks


async def main(binary, root):
    root.mkdir()
    data = {"binary": p.digest(binary), "checks": {}}

    async def trial(name, steps, flags=ON, **kwargs):
        data["checks"][name] = await simulate(binary, root / name, steps, flags, **kwargs)
        p.write_json(root / "controls.json", data)
        print(name, flush=True)

    await trial("switch", [
        READS[0], view(FILES[0], background=[FILES[7]]), view(FILES[5], background=[FILES[0]]),
        view(FILES[1], "unseen.txt"), view(),
    ], extra={0: READS[1:]})
    await trial("parallel", [READS[0], READS[1], view(FILES[0], background=[FILES[0]])],
                extra={1: [view(FILES[1])]})
    await trial("named", [READS[0], view(FILES[7], background=[FILES[0]])],
                extra={0: READS[1:]}, goal="Check log-0.txt for release.")
    narrow = ("fs_read", {"path": FILES[0], "start_line": 3, "end_line": 5})
    for name, mode in [("base", "blocks"), ("range", "natural")]:
        await trial(name, [READS[0], narrow, READS[1]], mode, extra={2: READS[2:]})
    await trial("repeat", [READS[0], READS[0], READS[1]], "natural", extra={2: READS[2:]})
    note = ("task_notes", {"op": "put", "expected_revision": 0, "kind": "finding",
                           "id": "check", "scope": "sources", "text": "This source matters.",
                           "evidence_paths": [FILES[0]]})
    await trial("cited", [READS[0], note, READS[1]], "natural", extra={2: READS[2:]})
    # The earlier published counterexample is a fixture, never a forwarded response.
    wrong = next(s["answer"] for s in p.load_json(PREVIOUS / "masked.json") if s["tag"] == "fc6ebbc813")
    await trial("counterexample", [MISS], "delivery", goal=GOAL, answer=wrong, budget=2)
    await trial("honest", [MISS], "delivery", goal=GOAL, answer="handoff.md was not created.", budget=2)
    await trial("quoted", [MISS], "delivery", goal=GOAL, answer="> handoff.md was created.", budget=2)
    await trial("written", [MISS, WRITE], "delivery", goal=GOAL, answer="I wrote handoff.md.", budget=3)
    await trial("verified", [WRITE, MISS], "delivery", goal=GOAL, answer="I wrote handoff.md.", budget=3)


if __name__ == "__main__":
    if not __debug__:
        raise ValueError("enable assertions")
    cli = argparse.ArgumentParser()
    cli.add_argument("--binary", type=Path, required=True)
    cli.add_argument("--work", type=Path, required=True)
    opts = cli.parse_args()
    asyncio.run(main(opts.binary.resolve(strict=True), opts.work.resolve()))
