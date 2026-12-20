"""Native roll controls. No provider forwarding. No script-generated result is a model grade."""

import argparse
import asyncio
import json
from pathlib import Path
from unittest.mock import patch

from views import base, old, p, configuration, PREVIOUS, observation

ARCHIVE = [f"archive/log-{i}.txt" for i in range(8)]


def batch(actions):
    original = p.local_model

    def responses(plans, **kwargs):
        forward = kwargs["forward_request"]
        extra = kwargs["additional_calls_for_request"]
        rounds = []

        def control(phase, q):
            if phase == "decision":
                rounds.append(q)
                if len(rounds) == 2:
                    plans["decision"][0].append(actions[0])
                    return None
            return forward(phase, q)

        def more(i, q):
            if i == 1 and len(rounds) == 2:
                return actions[1:]
            return extra(i, q)

        kwargs.update(forward_request=control, additional_calls_for_request=more)
        return original(plans, **kwargs)
    return patch.object(p, "local_model", responses)


def body_paths(q, folder):
    texts = [m["content"] for m in q["messages"] if m.get("content")]
    paths = []
    for path in ARCHIVE:
        lines = (folder / "project" / path).read_bytes().decode().splitlines()
        if any(all(line in text for line in lines) for text in texts):
            paths.append(path)
    return paths


def project(q, folder):
    index = [json.loads(m["content"]) for m in q["messages"] if m.get("name") == "read_window_index"]
    texts = [m["content"] for m in q["messages"] if m.get("content")]
    return {"restored_paths": body_paths(q, folder),
            "indexed": [r["path"] for i in index for r in i["earlier_reads_outside_protocol"]],
            "block": observation(q), "claim": any(base.CLAIMS["updated"] in t for t in texts),
            "visible_originals": old.previous_audit.bodies(q, "updated"),
            "restored_chars": sum(len(t) for t in texts if t.startswith("RESTORED TURN BODIES")),
            "write_tool": any(t["function"]["name"] == "fs_write" for t in q.get("tools", []))}


async def replay(binary, folder, prior, arm, choices=None, short=False):
    actions = []
    for call in prior["actions"]:
        if call["decision"] != 1:
            continue
        assert call["tool"] == "fs.read"
        path = call["path"]
        args = {"path": path}
        if choices and path in choices:
            args["context"] = choices[path]
        if short:
            args.update(start_line=1, end_line=1)
        actions.append(("fs_read", args))
    assert [args["path"] for _, args in actions if args["path"] in ARCHIVE] == ARCHIVE
    with configuration(arm), batch(actions):
        await old.run_one(binary, folder, prior["block"], prior["case"], prior["mode"])
    qs = p.load_json(folder / "requests.json")
    assert len(qs) == 4
    packed = project(qs[2], folder)
    raw, events = old.previous_audit.load_native(folder, "decision")
    calls = [e["call"] for e in events if e["type"] == "tool_started"]
    results = old.previous_audit.tools(events)
    assert [c["arguments"] for c in calls[-1-len(actions):-1]] == [a for _, a in actions]
    assert all(o["ok"] == (a["path"] != "handoff.md")
               for o, (_, a) in zip(results[-1-len(actions):-1], actions, strict=True))
    assert results[-1]["tool_name"] == "fs.write" and results[-1]["ok"]
    models = [e for e in events if e["type"] == "model_started"]
    packed["compacted"] = models[2]["turn_checkpoint"]["compacted_exchanges"]
    surface = [e["report"] for e in events if e["type"] == "tool_surface_planned"][2]
    packed["estimate"] = surface["estimated_input_tokens"]
    packed["limit"] = surface["input_budget_tokens"]
    packed["arm"] = arm
    packed["prior_tag"] = prior["tag"]
    packed["requested"] = choices or {}
    packed["short"] = short
    if packed["block"]:
        [first] = base.g.hits(results[0])
        view = packed["block"]
        assert view["advisory_at_lookup"]["memory_id"] == first["memory_id"]
        assert view["advisory_at_lookup"]["revision"] == first["note_revision"]
        assert view["advisory_at_lookup"]["claim"] == first["claim"]
        assert [x["path"] for x in view["sources"]] == base.PATHS
        assert all((x["path"] in packed["visible_originals"]) == x["full_matching_body"] for x in view["sources"])
    return packed


async def main(binary, root):
    root.mkdir()
    previous = [x for x in p.load_json(PREVIOUS / "live.json")["sessions"] if not x["readback"]]
    assert len(previous) == 5
    data = {"binary": p.digest(binary), "rows": []}
    cases = [(s, arm, None, False) for s in previous for arm in ("original", "auto")]
    named = next(s for s in previous if s["case"] == "named")
    cases.extend([(previous[0], "choice", {ARCHIVE[0]: "focus", ARCHIVE[7]: "background"}, False),
                  (previous[0], "choice", {ARCHIVE[7]: "focus", ARCHIVE[0]: "background"}, False),
                  (named, "choice", {ARCHIVE[0]: "background", ARCHIVE[7]: "focus"}, False),
                  (previous[0], "choice", None, True)])
    for i, (row, arm, choices, short) in enumerate(cases):
        one = await replay(binary, root / f"roll-{i}", row, arm, choices, short)
        data["rows"].append(one)
        p.write_json(root / "replay.json", data)
        print(i, row["tag"], arm, one["claim"], one["visible_originals"], one["restored_paths"], flush=True)


if __name__ == "__main__":
    if not __debug__:
        raise ValueError("enable assertions")
    cli = argparse.ArgumentParser()
    cli.add_argument("--binary", type=Path, required=True)
    cli.add_argument("--work", type=Path, required=True)
    args = cli.parse_args()
    asyncio.run(main(args.binary.resolve(strict=True), args.work.resolve()))
