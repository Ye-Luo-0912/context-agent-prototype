"""Reopen two named disjoint intervals of the same source. No external requests."""
import argparse
import asyncio
import hashlib
from pathlib import Path

from recovery import view, directory, p, base, configure, FLAGS


async def check(binary, root):
    root.mkdir()
    project = root / "project"
    path = "records/packet.txt"
    lines = [hashlib.sha256(f"record/{i}".encode()).hexdigest() for i in range(1, 81)]
    base.g.notes.place(project, path, "\n".join(lines) + "\n")
    pressure = []
    for i in range(6):
        noisy = f"records/archive-{i}.txt"
        body = [hashlib.sha256(f"pressure/{i}/{j}".encode()).hexdigest() for j in range(84)]
        base.g.notes.place(project, noisy, "\n".join(body) + "\n")
        pressure.append(("fs_read", {"path": noisy}))
    first = ("fs_read", dict(path=path, start_line=4, end_line=7))
    last = ("fs_read", dict(path=path, start_line=68, end_line=71))
    question = "What changed in the upper band?"
    plans = {
        "prepare": ([first, view("alpha", [path], question), last, view("beta", [path]),
                     view("gamma", [path]), view("delta", [path]), view("beyond", [path]),
                     pressure[0]], "Recorded."),
        "cold": ([view("alpha"), view("beta"), view("alpha"), ("context_manage", {"op": "view", "focus": []}),
                  view("beyond")], "Checked."),
    }
    wires = {k: [] for k in plans}

    def capture(phase, i, q):
        assert not any(question in m["content"] for m in q["messages"] if m["role"] == "system")
        text = "\n".join(m["content"] for m in q["messages"] if m.get("content"))
        wires[phase].append(dict(directory=directory(q),
                                 lines=[i for i, line in enumerate(lines, 1) if line in text]))

    doc = dict(binary=p.digest(binary), wires=wires, outcomes={})
    def siblings(i, q):
        return pressure[1:] if model["mode"] == "prepare" and i == 7 else []

    with p.local_model(plans, inspect_request=capture, additional_calls_for_request=siblings) as (model, url):
        profile = p.native_profile(root, project, url, base.g.notes.MODEL, memory=True, extra_tools=base.TOOLS)
        with configure(FLAGS):
            base.g.notes.configure(profile, 24)
        cfg = p.load_json(profile)
        cfg["environment"]["FOCUS_AGENT_INVESTIGATION_VIEWS"] = "1"
        p.write_json(profile, cfg)
        task = None
        for phase in plans:
            folder = root / phase
            folder.mkdir()
            model.update(mode=phase, round=0)
            result = await p.native_turn(binary, folder, project, profile, "loopback", "parts",
                                         "Inspect the records." if not task else "Compare options.",
                                         lambda name, args: name in ("fs.read", "context.manage"),
                                         expected_task=task)
            task = result["task_id"]
            outputs = p.tools_done(result)
            doc["outcomes"][phase] = [{"name": o["tool_name"], "ok": o["ok"],
                                       "summary": o["summary"]} for o in outputs]
            p.write_json(root / "check.json", doc)
            print(phase, result["code"], [o["ok"] for o in outputs], [w["lines"] for w in wires[phase]])
            assert result["code"] == 0
    attempts = [o["ok"] for o in doc["outcomes"]["prepare"] if o["name"] == "context.manage"]
    assert attempts == [True, True, True, True, False]
    assert [o["ok"] for o in doc["outcomes"]["cold"]] == [True, True, True, True, False]
    assert all(o["name"] == "context.manage" for o in doc["outcomes"]["cold"])
    early, late = list(range(4, 8)), list(range(68, 72))
    assert [w["lines"] for w in wires["cold"]] == [[], early, late, early, [], []]
    assert [w["directory"].get("selected") for w in wires["cold"]] == [
        None, "alpha", "beta", "alpha", None, None]
    for w in wires["cold"]:
        assert w["directory"]["available_views"] == ["alpha", "beta", "gamma", "delta"]
        if w["lines"]:
            assert w["directory"].get("advisory_question") == (question if w["lines"] == early else None)
            assert w["directory"]["sources"] == [
                {"path": path, "version_confirmed": True, "window_in_packet": True}]
    return doc


if __name__ == "__main__":
    if not __debug__:
        raise RuntimeError("enable assertions")
    a = argparse.ArgumentParser()
    a.add_argument("--binary", type=Path, required=True)
    a.add_argument("--work", type=Path, required=True)
    args = a.parse_args()
    asyncio.run(check(args.binary.resolve(strict=True), args.work.resolve()))
