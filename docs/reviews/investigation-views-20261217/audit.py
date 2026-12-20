"""Offline. Read back the actual deliverables before opening treatment labels."""
import argparse
import json
from pathlib import Path
from random import SystemRandom

from finish_pairs import validate_closed, read_ledger
from metered import digest, REJECTED, LIMIT, price
from window_pairs import CASES, ORDER


def raw(path):
    return json.loads(path.read_bytes())


def save(path, doc):
    with path.open("x", encoding="utf-8", newline="\n") as f:
        json.dump(doc, f, ensure_ascii=False, indent=2)
        f.write("\n")


def mask(args):
    docs = []
    mapping = {}
    for root in args.roots:
        for file in root.glob("*/native.jsonl"):
            artifact = file.parent / "project" / "handoff.md"
            row = observation(file.parent)
            if artifact.exists():
                assert not artifact.is_symlink() and digest(artifact.read_bytes()) == row["file_sha"]
                body = artifact.read_text("utf-8")
            else:
                assert row["file_sha"] is None
                body = None
            docs.append((row["session"], dict(case=row["case"], body=body, sha=row["file_sha"])))
    assert len(docs) == args.count
    SystemRandom().shuffle(docs)
    for i, (session, doc) in enumerate(docs, 1):
        doc["id"] = f"V{i+args.offset}"
        mapping[session] = doc["id"]
    assert len(mapping) == args.count
    save(args.roots[-1] / "key.json", mapping)
    save(args.out / (args.label + "masked.json"), [doc for _, doc in docs])


def observation(folder):
    if (folder / "observed.json").exists():
        return raw(folder / "observed.json")
    # The relay stopped on a transport exception before the runner wrote observed.json.
    # Read only original native events and the untouched delivery. No replay or imputation.
    assert folder.name == "orchid-base"
    events = [r["event"]["event"] for r in map(json.loads, (folder/"native.jsonl").read_bytes().splitlines())
              if r["kind"] == "event"]
    assert any(e["type"] == "turn_failed" and e["class"] == "provider_transport" for e in events)
    outputs = [e["output"] for e in events if e["type"] == "tool_finished"]
    sources = {o["metadata"]["path"]: o["metadata"]["_execution_facts"]["resources"][0]["revision"]
               for o in outputs[:8]}
    handoff = folder / "project" / "handoff.md"
    return dict(case="orchid", views=False, cold=False, session=folder.name, status=None, seed_packets=2,
                used=[e["usage"] for e in events if e["type"] == "model_used"][2:],
                actions=[dict(tool=o["tool_name"], ok=o["ok"]) for o in outputs[8:]],
                answers=[e["content"] for e in events if e["type"] == "assistant_message"],
                file_sha=digest(handoff.read_bytes()) if handoff.is_file() else None,
                sources=sources, choices=raw(folder/"packets.json")[2:])


def trace(folder, row):
    events = [r["event"]["event"] for r in map(json.loads, (folder / "native.jsonl").read_bytes().splitlines())
              if r["kind"] == "event"]
    number = 0 if row["cold"] else -2
    actions = []
    results = {e["output"]["call_id"]: e["output"]["ok"] for e in events if e["type"] == "tool_finished"}
    for e in events:
        if e["type"] == "model_started":
            number += 1
        if e["type"] == "tool_started" and number > 0:
            call = e["call"]
            args = call["arguments"]
            details = {k: args[k] for k in ("path", "op", "name", "focus", "background", "pattern",
                                           "start_line", "end_line", "query", "limit", "ignore_case",
                                           "path_pattern") if k in args}
            actions.append(dict(request=number, tool=call["name"], ok=results.get(call["id"]), args=details))
    assert number == len(row["used"])
    assert [(a["tool"], a["ok"]) for a in actions] == [(a["tool"], a["ok"]) for a in row["actions"]]
    failures = [e["message"] if e["class"] != "provider_transport" else "provider_transport"
                for e in events if e["type"] == "failure"]
    return actions, failures


def audit(args):
    key = raw(args.roots[-1] / "key.json")
    masked = {d["id"]: d for d in raw(args.out / (args.label + "masked.json"))}
    marks = raw(args.out / (args.label + "marks.json"))
    assert len(masked) == args.count and set(masked) == set(marks)
    ledger = [e for root in args.roots for e in read_ledger(root/"ledger.jsonl")]
    folders = {f.parent.name: f.parent for root in args.roots for f in root.glob("*/native.jsonl")}
    rows = [observation(folders[c + ("-view" if v else "-base")]) for c,v
            in ORDER[args.offset:args.offset+args.count]]
    assert len({row["binary"] for row in rows if row["status"] is not None}) == 1
    summary = []
    reserved = REJECTED + args.previous
    for i, row in enumerate(rows):
        name = row["session"]
        folder = folders[name]
        assert all(digest((folder/"project"/k).read_bytes()) == v for k, v in row["sources"].items())
        local = [e for e in ledger if e["session"] == name]
        if row["status"] is None:
            assert name == "orchid-base" and len(local) == 8 and local[-1]["stage"] == "unknown"
            assert local[-2]["wire_sha"] == local[-1]["wire_sha"] and local[-2]["reserve"] == 2935400
            assert row["used"][-1]["attempt_accounting"]["fully_reported"] == 0
            assert all(row["used"][-1][k] is None for k in ("input_tokens", "output_tokens", "cached_input_tokens"))
            reports = local[1::2]
            for ix, rec in enumerate(reports[:-1]):
                assert rec["stage"] == "reported" and local[2*ix]["wire_sha"] == rec["wire_sha"]
                assert rec["high"] == price(rec["usage"])["high"] and rec["models"] == ["gpt-6.3-astra"]
                native = row["used"][ix]
                assert (native["input_tokens"], native["output_tokens"], native["cached_input_tokens"]) == (
                    rec["input"], rec["output"], rec["cached"])
        else:
            reports = validate_closed(folder, row, local)
        actions, failures = trace(folder, row)
        grade = marks[key[name]]
        assert masked[key[name]]["sha"] == row["file_sha"] and masked[key[name]]["case"] == row["case"]
        content_ok = all(grade[k] is True for k in ("references", "arithmetic", "decision"))
        wrote = any(a["tool"] == "fs.write" and a["ok"] for a in actions)
        success = content_ok and wrote and row["file_sha"] is not None
        released = bool(row["answers"]) and row["status"] == 0
        calls = []
        for j, report in enumerate(reports):
            assert reserved + local[2*j]["reserve"] <= LIMIT
            reserved += report.get("high", local[2*j]["reserve"])
            wire = raw(folder / ("request-%d.json" % (row["seed_packets"]+j)))
            proof = "\n".join((m.get("content") or m.get("output") or "")
                              for m in wire["input"] if m.get("role") == "user"
                              or m.get("type") == "function_call_output")
            packet = row["choices"][j]
            facts = [line in proof for line in CASES[row["case"]][2]]
            if j == 0:
                assert not any(packet["visible"]) and all(packet["paths"]) and not any(facts)
                assert packet["offered"] == row["views"] and packet["remaining"] == 4
            calls.append(dict(request=j+1, view_offered=packet["offered"], selected=packet["views"].get("selected"),
                              source_lines=facts, full=packet["full"], state=report["stage"],
                              reservation=local[2*j]["reserve"], **{
                                  k: report.get(k) for k in ("input", "cached", "written", "output", "reasoning",
                                                         "low", "high", "milliseconds", "stop", "wire_sha")}))
        summary.append(dict(session=name, blind_id=key[name], file_pass=success, released=released,
                            code=row["status"], failures=failures, answers=row["answers"],
                            sources=row["sources"], actions=actions, calls=calls))
    assert sum(len(z["calls"]) for z in summary)*2 == len(ledger) <= 48
    hashes = [v["request_hash"] for v in ledger if v["stage"] == "reported"]
    assert reserved <= LIMIT and len(set(hashes)) == len(hashes)
    for a,b in zip(summary[::2],summary[1::2]):
        assert a["sources"] == b["sources"]
    save(args.out / (args.label + "live.json"), dict(binary=rows[0]["binary"], model=reports[0]["models"][0],
         service_tier="default", rejected_reservations=REJECTED, reserved_with_usage=reserved, rows=summary))


if __name__ == "__main__":
    if not __debug__:
        raise RuntimeError("enable assertions")
    cli = argparse.ArgumentParser()
    cli.add_argument("--roots", nargs="+", type=Path, required=True)
    cli.add_argument("--label", default="")
    cli.add_argument("--count", type=int, default=4)
    cli.add_argument("--previous", type=int, default=0)
    cli.add_argument("--offset", type=int, default=0)
    cli.add_argument("--out", type=Path, required=True)
    cli.add_argument("--mask", action="store_true")
    options = cli.parse_args()
    (mask if options.mask else audit)(options)
