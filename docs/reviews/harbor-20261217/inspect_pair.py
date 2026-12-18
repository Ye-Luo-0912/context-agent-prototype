"""Read-only offline reconciliation of the additional pair against native and provider events."""
import argparse
import json
from pathlib import Path

from last import interrupted
from harbor import HERE, p, account, price, digest, read_ledger, validate_closed
from window_pairs import CASES


def read_events(file):
    return [r["event"]["event"] for r in read_ledger(file) if r["kind"] == "event"]


def check(root, enabled, remaining):
    name = "harbor-view" if enabled else "harbor-base"
    folder = root/name
    old = read_events(folder/"pre/native.jsonl")
    events = read_events(folder/"native.jsonl")
    task = next(e["task_id"] for e in old if e["type"] == "focus_changed")
    ready = next(e for e in read_ledger(folder/"native.jsonl") if e["kind"] == "session_ready")
    assert ready["resumed_from_checkpoint"] and ready["snapshot"]["focus_task_id"] == task
    assert any(e["type"] == "turn_completed" for e in old)
    sources = {t["path"]: t["revision"] for e in old if e["type"] == "tool_finished"
               and e["output"]["tool_name"] == "fs.read" and e["output"]["ok"]
               for t in e["facts"]["facts"]["resources"]}
    assert len(sources) == 8 and all(p.digest(folder/"project"/k) == v for k,v in sources.items())
    earlier = p.load_json(folder/"packets.json")
    assert earlier[1]["full"] == ["records/attendance.txt", "records/venue.txt"]
    fresh = earlier[5:]
    assert fresh[0]["remaining"] == 4 and fresh[0]["offered"] == enabled
    assert not any(fresh[0]["visible"]) and all(fresh[0]["paths"])
    assert fresh[0]["views"] == ({"available_views": ["harbor"]} if enabled else {})
    actual = [e["usage"] for e in events if e["type"] == "model_used"]
    ledger = read_ledger(root/"ledger.jsonl")
    reports = ledger[1::2]
    if enabled:
        validate_closed(folder, p.load_json(folder/"observed.json"), ledger)
    calls = []
    for j, (report, usage, packet) in enumerate(zip(reports, actual, fresh, strict=True)):
        reserve = ledger[2*j]["reserve"]
        assert reserve <= remaining
        wire = p.load_json(folder/f"request-{j+5}.json")
        content = "\n".join((item.get("content") or item.get("output") or "") for item in wire["input"]
                            if item.get("role") == "user" or item.get("type") == "function_call_output")
        lines = [line in content for line in CASES["harbor"][2]]
        if j == 0:
            assert not any(lines) and CASES["harbor"][0] in content
        if j == 1:
            assert all(lines)
        if report["stage"] == "reported":
            assert price(report["usage"])["high"] == report["high"]
            assert all(usage[k] == report[t] for k,t in (
                ("input_tokens", "input"), ("output_tokens", "output"), ("cached_input_tokens", "cached")))
        remaining -= report.get("high", reserve)
        calls.append({"reserve": reserve, "source_lines": lines, "full": packet["full"],
                      "offered": packet["offered"], "selected": packet["views"].get("selected"),
                      **{k: report.get(k) for k in ("stage", "kind", "input", "cached", "written", "output",
                                                    "reasoning", "low", "high", "milliseconds", "wire_sha")}})
    actions = []
    completed = {e["output"]["call_id"]: e["output"]["ok"] for e in events if e["type"] == "tool_finished"}
    for event in events:
        if event["type"] == "tool_started":
            c = event["call"]
            actions.append({"name": c["name"], "args": {k: v for k,v in c["arguments"].items()
                                                         if k != "content"}, "ok": completed[c["id"]]})
    assert all(a["ok"] for a in actions)
    assert [a["name"] for a in actions] == [
        "context.manage" if enabled else "search.grep", "fs.write", "fs.read"]
    assert actions[1]["args"]["path"] == actions[2]["args"]["path"] == "handoff.md"
    masked = p.load_json(root.parent/"harbor-last/key.json")[name]
    artifact = next(m for m in p.load_json(HERE/"masked.json") if m["id"] == masked)
    scores = p.load_json(HERE/"marks.json")[masked]
    assert p.digest(folder/"project/handoff.md") == artifact["sha"]
    answers = [e["content"] for e in events if e["type"] == "assistant_message"]
    return dict(session=name, blind_id=masked, sources=sources, actions=actions, calls=calls,
                ledger_sha=digest((root/"ledger.jsonl").read_bytes()), answers=answers,
                file_pass=all(scores[k] for k in ("references", "arithmetic", "decision")),
                released=bool(answers) and any(e["type"] == "turn_completed" for e in events)), remaining


if __name__ == "__main__":
    if not __debug__:
        raise RuntimeError("enable assertions")
    cli = argparse.ArgumentParser()
    cli.add_argument("--prior", required=True, type=Path)
    cli.add_argument("--binary", required=True, type=Path)
    args = cli.parse_args()
    occupied, seen = account(args.prior, args.binary)
    held = interrupted(args.prior)
    a, left = check(args.prior/"harbor", False, 60000000 - occupied)
    assert left + held + occupied == 60000000
    b, left = check(args.prior/"harbor-last", True, left)
    assert a["sources"] == b["sources"]
    doc = dict(binary=p.digest(args.binary), previous_with_reservations=occupied,
               total_with_reservations=60000000-left, rows=[a,b])
    target = HERE/"cold.json"
    if target.exists():
        assert p.load_json(target) == doc
    else:
        p.write_json(target, doc)
    print("Checked both cold sessions and all carried reservations.")
