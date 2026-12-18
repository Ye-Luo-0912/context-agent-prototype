"""Rebuild evidence from the native runs, or verify the saved, redacted results offline."""

import argparse
import copy
import json
import subprocess
from pathlib import Path

from views import HERE, MODES, ORDER, audit, base, entry_tuple, field, observation, old, p

bill = audit.bill


def aggregate(rows):
    result = {}
    for arm in (*MODES, "all"):
        group = [s for s in rows if arm in (s["arm"], "all")]
        result[arm] = bill.totals([q for s in group for q in s["usage"]])
        result["first-" + arm] = bill.totals([s["usage"][0] for s in group])
    return result


def session(root, entry):
    folder = root / entry["tag"]
    row, wire, native = audit.audit_one(root, entry)
    trace = old.previous_audit.load_native(folder, "decision")[1]
    calls = [e["call"] for e in trace if e["type"] == "tool_started"]
    results = old.previous_audit.tools(trace)
    [hit] = base.g.hits(results[0])
    initial = copy.deepcopy(wire[0])
    for tool in initial["tools"]:
        if tool["function"]["name"] == "fs_read":
            tool["function"]["parameters"]["properties"].pop("context", None)
    row["pair_signature"] = old.previous_audit.paired_signature(initial, hit["memory_id"])
    checkpoints = [e["turn_checkpoint"] for e in trace if e["type"] == "model_started"][1:]
    reports = [e["report"] for e in trace if e["type"] == "tool_surface_planned"][1:]
    for q, view, checkpoint, report in zip(wire, row["projections"], checkpoints, reports, strict=True):
        view["compacted"] = checkpoint["compacted_exchanges"]
        view["estimate"] = report["estimated_input_tokens"]
        view["limit"] = report["input_budget_tokens"]
        view["context_field"] = bool(field(q))
        view["prior"] = observation(q)
        view["index"] = [json.loads(m["content"]) for m in q["messages"]
                         if m.get("name") == "read_window_index" and m["role"] == "user"]
        view["restored_chars"] = sum(len(m["content"]) for m in q["messages"]
                                     if (m.get("content") or "").startswith("RESTORED TURN BODIES"))
        if view["prior"]:
            record = view["prior"]["advisory_at_lookup"]
            assert (record["memory_id"], record["note_id"], record["revision"], record["claim"]) == (
                hit["memory_id"], hit["note_id"], hit["note_revision"], hit["claim"])
            assert all(not src["full_matching_body"] or src["path"] in view["full_originals"]
                       for src in view["prior"]["sources"])
    start = 3 if entry["block"] == "open" else 1
    for action, c in zip(row["actions"], calls[start:], strict=True):
        if c["name"] == "fs.read":
            action["preference"] = c["arguments"].get("context")
            action["offered"] = bool(field(wire[action["decision"] - 1]))
    return row, wire, native


def build(root):
    data = p.load_json(root / "manifest.json")
    entries, live = data["sessions"], data["live"]
    assert [entry_tuple(s) for s in entries] == ORDER
    assert data["pins"]["files"]["views.py"] == p.digest(HERE / "views.py")
    if live:
        assert data["pins"] == p.load_json(root.parent / "d1/manifest.json")["pins"]
        assert p.load_json(root / "masked.json") == p.load_json(HERE / "masked.json")
        admission = p.load_json(root / "admission.json")
        end = p.load_json(root / "retirement.json")
        assert end["revoked"] and end["scope"] == admission["scope"]
        raw = subprocess.run(["magpie", "usage", "--csv", "--last", "3h"],
                             capture_output=True, check=True, timeout=90).stdout
        supplier = bill.supplier_rows(raw, admission["scope"])
        ids = {a["response_id_sha256"] for s in entries
               for a in p.load_json(root / s["tag"] / "meter/wire.json")["attempts"]
               if a.get("response_id_sha256")}
    samples = {s["tag"]: s for s in p.load_json(root / "masked.json")}
    rows = []
    for s in entries:
        info = p.load_json(root / s["tag"] / "info.json")
        assert samples[s["tag"]] == {"tag": s["tag"], "instructions": list(old.goals(s["case"])),
                                     "routing_code": old.code_for(s["case"], s["block"]),
                                     "document": info["document"], "answer": info["answer"]}
        row, wire, native = session(root, s)
        if live:
            ledger = p.load_json(root / s["tag"] / "meter/wire.json")
            assert ledger["relay_closed"] and not any(ledger[k] for k in
                                                      ("active_calls", "budget_unknown", "rejections"))
            prev, usage = None, []
            for q, att, e in zip(wire, ledger["attempts"], native, strict=True):
                assert att["billing"]["route"] == "go" and att["state"] == "completed"
                prev = bill.check_capture(att, copy.deepcopy(q), p.UPSTREAM_MODEL, prev)
                record = base.g.prior.old.prior.settle(att, supplier, ids)
                assert record["input_tokens"] == e["input_tokens"]
                assert record["output_tokens"] == e["output_tokens"]
                assert record["cache_read_tokens"] == e["cached_input_tokens"]
                usage.append(record)
            row["usage"] = usage
        rows.append(row)
    result = {"pins": data["pins"], "live": live, "sessions": rows}
    if live:
        assert not supplier
        result.update(revoked=True, totals=aggregate(rows))
    return result


def verify(result):
    rows = result["sessions"]
    assert [entry_tuple(s) for s in rows] == ORDER
    assert result["pins"]["files"]["PROTOCOL.md"] == p.digest(HERE / "PROTOCOL.md")
    assert result["pins"]["files"]["views.py"] == p.digest(HERE / "views.py")
    for i in range(0, len(rows), 3):
        group = rows[i:i + 3]
        assert len({s["project_inputs"] for s in group}) == 1
        assert len({s["pair_signature"] for s in group}) == 1
    if result["live"]:
        assert result["revoked"] and result["totals"] == aggregate(rows)
        assert result["pins"] == p.load_json(HERE / "windows.json")["pins"]
        samples = {s["tag"]: s for s in p.load_json(HERE / "masked.json")}
        assert len(samples) == len(rows)
    seen = set()
    for row in rows:
        views = row["projections"]
        assert row["cold"] and row["original_record_unchanged"]
        assert 1 <= len(views) <= 3 and views[0]["write_tool"]
        assert views[0]["context_field"] == (row["arm"] == "choice")
        for v in views:
            assert v["estimate"] <= v["limit"]
            assert v["current_direction"] and v["earlier_direction"]
            if v["prior"]:
                assert v["compacted"] and v["full_shared_text"]
            if row["arm"] == "original":
                assert not v["prior"] and not v["index"]
        if result["live"]:
            sample = samples[row["tag"]]
            assert row["delivery"] == bool(sample["answer"]) and row["readback"] == bool(sample["document"])
            assert sample["routing_code"] == old.code_for(row["case"], row["block"])
            assert len(views) == len(row["usage"])
            for u in row["usage"]:
                key = u["response_sha256"] or u["gateway_response_sha256"]
                assert key and key not in seen
                seen.add(key)
                assert u["input_tokens"] == u["input_without_cache_read"] + u["cache_read_tokens"]
        else:
            assert row["delivery"] and row["readback"] and not row["failures"]
    print(len(rows), "sessions,", len(seen), "checked responses")


if __name__ == "__main__":
    if not __debug__:
        raise ValueError("enable assertions")
    cli = argparse.ArgumentParser()
    cli.add_argument("--root", type=Path)
    cli.add_argument("--output", choices=("windows", "ubuntu", "live"))
    args = cli.parse_args()
    if args.root:
        report = build(args.root)
        assert args.output and report["live"] == (args.output == "live")
        verify(report)
        p.write_json(HERE / (args.output + ".json"), report)
    else:
        for name in ("windows", "ubuntu", "live"):
            verify(p.load_json(HERE / (name + ".json")))
