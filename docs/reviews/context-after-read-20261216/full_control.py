"""All files needed. Track actual complete bodies, including windows reached without a second read."""

import argparse
import asyncio
import hashlib
from pathlib import Path
from unittest.mock import patch

from after_read import base, p, configure, view_offered
import all_windows as reference
from pressure import ARCHIVE, body_paths

FEATURES = ("CONTEXT_BLOCKS", "READ_VIEW", "NATURAL_FOCUS", "DELIVERY_STATE")


async def adjust(binary, root, limit, enumerated=False):
    root.mkdir()
    project = root / "project"
    for i, filename in enumerate(ARCHIVE):
        lines = [hashlib.sha256(f"required/{i}/{n}".encode()).hexdigest() for n in range(84)]
        base.g.notes.place(project, filename, "\n".join(lines) + "\n")
    reads = [("fs_read", {"path": a}) for a in ARCHIVE]
    actions = [reads[0]]
    visible, history = set(), []

    def capture(phase, i, request):
        if i == 0:
            return
        complete = body_paths(request, root)
        visible.update(complete)
        history.append(complete)
        unseen = [name for name in ARCHIVE if name not in visible]
        if unseen and i < 10 and view_offered(request):
            actions.append(("context_manage", {"op": "view", "focus": unseen[:2]}))

    def others(i, q):
        return reads[1:] if i == 0 else []

    with p.local_model({"adjust": (actions, "Inspection recorded.")}, inspect_request=capture,
                       additional_calls_for_request=others) as (local, url):
        local.update(mode="adjust", round=0)
        settings = p.native_profile(root, project, url, base.g.notes.MODEL, memory=True, extra_tools=base.TOOLS)
        with configure(FEATURES):
            base.g.notes.configure(settings, 13)
        cfg = p.load_json(settings)
        cfg["environment"]["OPENAI_CONTEXT_WINDOW"] = str(limit)
        p.write_json(settings, cfg)
        goal = ("Compare every line in all eight files. " + " ".join(ARCHIVE)
                if enumerated else "Compare every line of all eight archive logs.")
        result = await p.native_turn(binary, root, project, settings, "loopback", "adjust",
                                     goal,
                                     lambda name, args: name in ("fs.read", "context.manage"))
    calls = p.tools_done(result)
    assert all(o["ok"] for o in calls)
    assert sum(o["tool_name"] == "fs.read" for o in calls) == 8
    return {"window": limit, "reads": 8, "views": len(calls) - 8, "after_batch": history,
            "eventually_visible": sorted(visible), "requests": 1 + len(history)}


async def main(binary, root):
    root.mkdir()
    doc = {"binary": p.digest(binary), "named": [], "by_view": [], "named_by_view": []}
    for limit in (16384, 65536):
        # Preserve the original fully enumerated user request and read-based control.
        with patch.object(reference, "configuration", lambda _: configure((*FEATURES, "CONTEXT_CHOICES"))):
            doc["named"].append(await reference.probe(binary, root / f"named-{limit}", limit))
        doc["by_view"].append(await adjust(binary, root / f"focus-{limit}", limit))
        doc["named_by_view"].append(await adjust(binary, root / f"listed-{limit}", limit, True))
        p.write_json(root / "full.json", doc)
        print(limit, doc["named_by_view"][-1], flush=True)


if __name__ == "__main__":
    if not __debug__:
        raise ValueError("enable assertions")
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", type=Path, required=True)
    parser.add_argument("--work", type=Path, required=True)
    args = parser.parse_args()
    asyncio.run(main(args.binary.resolve(strict=True), args.work.resolve()))
