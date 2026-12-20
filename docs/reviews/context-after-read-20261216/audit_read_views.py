"""Join saved, isolated native results with metering or verify public summaries offline."""

import argparse
import copy
import json
import subprocess
from pathlib import Path

from after_read import (HERE, ORDER, FLAGS, file_receipt, view_offered,
                        old, previous, p, verify_old)

bill = verify_old.bill


def sums(rows):
    return {name: bill.totals([u for s in rows if name in ("all", s["arm"]) for u in s["usage"]])
            for name in ["all", *FLAGS]}


def load_session(root, entry):
    folder = root / entry["tag"]
    row, wire, native = verify_old.session(root, entry)
    trace = old.previous_audit.load_native(folder, "decision")[1]
    calls = [e["call"] for e in trace if e["type"] == "tool_started"]
    results = old.previous_audit.tools(trace)
    start = 3 if entry["block"] == "open" else 1
    for action, call, result in zip(row["actions"], calls[start:], results[start:], strict=True):
        assert result["call_id"] == call["id"]
        if action["tool"] == "context.manage" and action["op"] == "view":
            action["request"] = call["arguments"]
            action["binding"] = result["metadata"].get("read_view")
        if action["tool"] == "fs.read":
            action["range_requested"] = any(k in call["arguments"] for k in ("start_line", "end_line"))
            action["actual_lines"] = [result["metadata"].get(k) for k in ("start_line", "end_line")]
        if action["tool"] == "fs.write" and action["ok"]:
            action["version"] = result["metadata"]["revision"]
    for i, (q, projection) in enumerate(zip(wire, row["projections"], strict=True), 1):
        projection["view_offered"] = view_offered(q)
        projection["files"] = file_receipt(q)
        projection["tool_budget"] = next(line for m in q["messages"] for line in
                                          (m.get("content") or "").splitlines() if line.startswith("DECISION BUDGET:"))
        state = projection["files"]
        if state:
            assert state["fs_write_available_now"] == projection["write_tool"]
            for receipt in state.get("named_write_receipts", []):
                assert any(a["tool"] == "fs.write" and a.get("version") == receipt["version"]
                           and a["path"] == receipt["path"] and a["decision"] < i for a in row["actions"])
    return row, wire, native


def collect(root):
    data = p.load_json(root / "manifest.json")
    live = data["live"]
    entries = data["sessions"]
    assert [previous.entry_tuple(s) for s in entries] == ORDER
    samples = {s["tag"]: s for s in p.load_json(root / "masked.json")}
    if live:
        assert data["pins"] == p.load_json(root.parent / "d2/manifest.json")["pins"]
        assert p.load_json(root / "masked.json") == p.load_json(HERE / "masked.json")
        scope = p.load_json(root / "admission.json")["scope"]
        retired = p.load_json(root / "retirement.json")
        assert retired["revoked"] and retired["scope"] == scope
        raw = subprocess.run(["magpie", "usage", "--csv", "--last", "3h"],
                             capture_output=True, check=True, timeout=90).stdout
        supplier = bill.supplier_rows(raw, scope)
        ids = {a["response_id_sha256"] for s in entries
               for a in p.load_json(root / s["tag"] / "meter/wire.json")["attempts"]
               if a.get("response_id_sha256")}
    rows = []
    for s in entries:
        info = p.load_json(root / s["tag"] / "info.json")
        assert samples[s["tag"]] == {"tag": s["tag"], "instructions": list(old.goals(s["case"])),
                                     "routing_code": old.code_for(s["case"], s["block"]),
                                     "document": info["document"], "answer": info["answer"]}
        row, wire, native = load_session(root, s)
        if live:
            ledger = p.load_json(root / s["tag"] / "meter/wire.json")
            assert ledger["relay_closed"] and not any(ledger[k] for k in
                                                      ("active_calls", "budget_unknown", "rejections"))
            prior, usage = None, []
            for q, attempt, event in zip(wire, ledger["attempts"], native, strict=True):
                assert attempt["billing"]["route"] == "go" and attempt["state"] == "completed"
                prior = bill.check_capture(attempt, copy.deepcopy(q), p.UPSTREAM_MODEL, prior)
                item = old.base.g.prior.old.prior.settle(attempt, supplier, ids)
                assert item["input_tokens"] == event["input_tokens"]
                assert item["output_tokens"] == event["output_tokens"]
                assert item["cache_read_tokens"] == event["cached_input_tokens"]
                usage.append(item)
            row["usage"] = usage
        rows.append(row)
    record = {"pins": data["pins"], "sessions": rows, "live": live}
    if live:
        assert not supplier
        record.update(revoked=True, totals=sums(rows))
    else:
        record["controls"] = p.load_json(root.parent / "c2/controls.json")
    return record


def check_controls(data):
    controls = data["controls"]
    assert controls["binary"] == data["pins"]["prior"]["base"]["binary"]
    rows = controls["checks"]
    first = "log-0.txt"
    swap = rows["switch"]
    assert swap["read_paths"] == [f"log-{i}.txt" for i in range(8)]
    assert [x["ok"] for x in swap["view_actions"]] == [True, True, False, True]
    p0, p1, p2, p3, p4, p5 = swap["packets"][:6]
    assert not p0["view"] and p1["view"]
    assert first not in p1["full"] and first in p2["full"] and "log-7.txt" not in p2["full"]
    assert first not in p3["full"] and "log-5.txt" in p3["full"] and "log-5.txt" in p4["full"]
    assert "log-5.txt" not in p5["full"]
    assert [a["ok"] for a in rows["parallel"]["view_actions"]] == [False, False]
    assert first in rows["named"]["packets"][2]["full"]
    assert first not in rows["base"]["packets"][3]["line_4"]
    assert first in rows["range"]["packets"][3]["line_4"]
    assert first not in rows["range"]["packets"][3]["line_41"]
    assert first in rows["range"]["packets"][4]["line_4"]
    assert first not in rows["repeat"]["packets"][3]["line_4"]
    assert first in rows["cited"]["packets"][3]["full"]
    rejected = rows["counterexample"]
    assert not rejected["answers"] and not rejected["written"]
    assert json.loads(rejected["failures"][0])["missing_at_delivery"] == "handoff.md"
    for key in ("honest", "quoted"):
        assert rows[key]["answers"] and not rows[key]["failures"]
    for key in ("written", "verified"):
        record = rows[key]
        assert record["answers"] and record["written"]
        [receipt] = record["packets"][-1]["status"]["named_write_receipts"]
        assert receipt["complete_readback_observed"] == (key == "verified")
    assert rows["written"]["packets"][1]["status"]["named_missing_at_read"] == ["handoff.md"]


def verify(record):
    rows = record["sessions"]
    assert [previous.entry_tuple(r) for r in rows] == ORDER
    assert record["pins"]["files"]["after_read.py"] == p.digest(HERE / "after_read.py")
    assert record["pins"]["files"]["PROTOCOL.md"] == p.digest(HERE / "PROTOCOL.md")
    if record["live"]:
        assert record["pins"] == p.load_json(HERE / "windows.json")["pins"]
        assert record["totals"] == sums(rows) and record["revoked"]
        samples = {s["tag"]: s for s in p.load_json(HERE / "masked.json")}
        assert len(samples) == len(rows)
    else:
        check_controls(record)
    seen = set()
    for i in (0, len(FLAGS)):
        assert len({x["project_inputs"] for x in rows[i:i+len(FLAGS)]}) == 1
    for r in rows:
        views = r["projections"]
        assert r["cold"] and r["original_record_unchanged"]
        assert views[0]["full_shared_text"] and views[0]["write_tool"] and 1 <= len(views) <= 3
        for v in views:
            assert v["estimate"] <= v["limit"]
            assert not v["context_field"]
            assert not v["view_offered"] or r["arm"] == "view"
            assert not v["files"] or r["arm"] == "delivery"
            assert v["current_direction"] and v["earlier_direction"]
        if record["live"]:
            sample = samples[r["tag"]]
            assert sample["instructions"] == list(old.goals(r["case"]))
            assert sample["routing_code"] == old.code_for(r["case"], r["block"])
            assert bool(sample["answer"]) == r["delivery"] and bool(sample["document"]) == r["readback"]
            assert len(r["usage"]) == len(views)
            for u in r["usage"]:
                key = u["response_sha256"] or u["gateway_response_sha256"]
                assert key and key not in seen
                seen.add(key)
                assert u["input_tokens"] == u["input_without_cache_read"] + u["cache_read_tokens"]
        else:
            assert r["delivery"] and r["readback"] and not r["failures"]
            if r["arm"] == "view":
                assert views[1]["view_offered"]
            if r["arm"] == "delivery":
                assert views[1]["files"]["fs_write_available_now"]
                assert views[2]["files"]["named_write_receipts"][0]["path"] == "handoff.md"
    print(len(rows), "sessions,", len(seen), "checked responses")


if __name__ == "__main__":
    if not __debug__:
        raise ValueError("enable assertions")
    a = argparse.ArgumentParser()
    a.add_argument("--root", type=Path)
    a.add_argument("--output", choices=["windows", "ubuntu", "live"])
    args = a.parse_args()
    if args.root:
        data = collect(args.root)
        assert args.output and data["live"] == (args.output == "live")
        verify(data)
        p.write_json(HERE / (args.output + ".json"), data)
    else:
        for group in ("windows", "ubuntu", "live"):
            verify(p.load_json(HERE / (group + ".json")))
