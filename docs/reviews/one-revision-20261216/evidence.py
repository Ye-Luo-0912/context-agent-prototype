"""Rebuild local controls from native runs, or check the redacted evidence offline."""

import argparse
import json
from pathlib import Path

import analysis as audit
from experiment import HERE, ORDER, g, p
from lifecycle import SCENARIOS


def collect_local(root):
    versions = {}
    for i, label in [(1, "trial"), (2, "followup")]:
        dry = root / f"d{i}"
        manifest = p.load_json(dry / "manifest.json")
        lifecycle = p.load_json(root / f"l{i}" / "summary.json")
        assert manifest["pins"]["prior"]["binary"] == lifecycle["binary"]
        assert not manifest["live"]
        sessions = []
        for row in manifest["sessions"]:
            folder = dry / row["tag"]
            info = p.load_json(folder / "result.json")
            observed, trace = audit.journal(folder, row, info)
            assert observed["delivery"] and not info["failures"]
            assert [e["content"] for e in trace if e["type"] == "assistant_message"] == [g.DIRECT]
            sessions.append({
                "case": [row["block"], row["arm"], row["variant"]],
                "decisions": observed["decision_requests"],
                "independent_read": observed["reader_revision"],
                "current": observed["refreshed"],
                "ok": all(a["ok"] for a in observed["actions"]),
                "steps": [a["op"] for a in observed["actions"]],
            })
        versions[label] = {**lifecycle, "cases": sessions}
    versions["after_refusal"] = p.load_json(root / "p4" / "summary.json")
    return versions


def collect_extras(root, data):
    # Distinguish the raw model choice from the host-bound operation.
    result = {}
    for session in data["sessions"]:
        folder = root / session["tag"]
        wire = p.load_json(folder / "wire.json")
        trace = audit.baseline.events(folder, "decision")
        calls = [e["call"] for e in trace if e["type"] == "tool_started"]
        outputs = {e["output"]["call_id"]: e["output"] for e in trace if e["type"] == "tool_finished"}
        [first] = g.hits(outputs[calls[2]["id"]])
        repeats = 0
        for call in calls[3:]:
            out = outputs[call["id"]]
            if call["name"] == "project.memory" and call["arguments"].get("op") == "search" and out["ok"]:
                repeats += any((h["memory_id"], h["note_revision"]) ==
                               (first["memory_id"], first["note_revision"]) for h in g.hits(out))
        raw = {}
        for q in wire[4:]:
            for m in q["messages"]:
                for c in m.get("tool_calls", []):
                    fn = c["function"]
                    if fn["name"] == "project_memory":
                        args = json.loads(fn["arguments"])
                        if args.get("op") == "revise":
                            raw[c["id"]] = {
                                "fields": sorted(args),
                                "expected_revision": args.get("expected_revision"),
                                "used_note_id": args.get("id") == first["note_id"],
                                "used_memory_id": args.get("id") == first["memory_id"],
                            }
        result[session["tag"]] = {"same_version_searches": repeats, "raw_revisions": list(raw.values())}
    return result


def verify(controls, data):
    audit.verify(data)
    assert controls["windows"]["trial"]["binary"] == data["pins"]["prior"]["binary"]
    for os in ("windows", "ubuntu"):
        record = controls[os]
        for label in ("trial", "followup"):
            stage = record[label]
            assert [tuple(s["case"]) for s in stage["cases"]] == ORDER
            for s in stage["cases"]:
                _, arm, variant = s["case"]
                assert s["current"] == (arm == "C") and s["ok"]
                assert s["independent_read"] == ([2] if arm == "C" else [1])
                steps = {"A": [], "B": ["put"], "C": ["revise"] if variant == "revise"
                         else ["put", "publish"]}[arm]
                assert s["steps"] == steps and s["decisions"] == len(steps) + 1
            assert set(stage["controls"]) == set(SCENARIOS)
            for name, x in stage["controls"].items():
                accepted = name in ("observed", "explicit")
                assert x["revision_success"] == accepted
                assert x["task_revision"] == (2 if accepted else 1)
                assert x["current"] == ([] if name == "withdrawn" else [x["task_revision"]])
                if accepted:
                    assert x["historical"] == [1]
            assert stage["controls"]["denied"]["project_approvals"] == [True, False]
        after = record["after_refusal"]
        assert after["binary"] == record["followup"]["binary"]
        assert after["delivered"] and after["reader_revision"] == 2
        before, last = after["receipts"]
        assert before["last_put_this_turn"] == "task_local" and last["last_put_this_turn"] != "task_local"
        assert before["current_task_revision"] == last["current_task_revision"] == 2
    for s in data["sessions"]:
        extra = controls["choices"][s["tag"]]
        assert len(extra["raw_revisions"]) == sum(a["op"] == "revise" for a in s["actions"])
        assert extra["same_version_searches"] <= sum(
            a["tool"] == "project.memory" and a["op"] == "search" and a["ok"] for a in s["actions"]
        )
    for variant in ("legacy", "revise"):
        rows = [s for s in data["sessions"] if s["variant"] == variant]
        other = [q for s in rows if (s["block"], s["arm"]) != ("clean", "C") for q in s["requests"]]
        print(variant, data["groups"][variant])
        print("excluding clean C", audit.bill.totals(other))
        print("first", audit.bill.totals([s["requests"][0] for s in rows]))
        print("same version searches", sum(controls["choices"][s["tag"]]["same_version_searches"] for s in rows))


if __name__ == "__main__":
    if not __debug__:
        raise ValueError("enable assertions")
    cli = argparse.ArgumentParser()
    cli.add_argument("--roots", type=Path, nargs=2, metavar=("WINDOWS", "UBUNTU"))
    roots = cli.parse_args().roots
    data = p.load_json(HERE / "usage.json")
    if roots:
        controls = {"windows": collect_local(roots[0]), "ubuntu": collect_local(roots[1]),
                    "choices": collect_extras(roots[0] / "e1", data)}
    else:
        controls = p.load_json(HERE / "controls.json")
    verify(controls, data)
    if roots:
        p.write_json(HERE / "controls.json", controls)
