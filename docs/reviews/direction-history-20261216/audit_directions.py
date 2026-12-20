"""Join effect receipts, source exposure, independent reads and scoped billing. Offline by default."""

import argparse
import copy
import hashlib
import json
import subprocess
from collections import Counter
from pathlib import Path
from unittest.mock import patch

from directions import (CASES, CODE, HERE, OLD_CODE, ORDER, TARGET, activity, base,
                        check_first, code_for, goals, p, previous_audit as old)

bill = old.bill


def digest(q):
    return hashlib.sha256(json.dumps(q, sort_keys=True).encode()).hexdigest()


def audit_one(root, row):
    block, case, mode = row["block"], row["case"], row["mode"]
    folder = root / row["tag"]
    before, goal = goals(case)
    with patch.object(base, "GOAL", goal), patch.object(old, "GOAL", goal):
        s, wire, native = old.session(folder, {**row, "case": "updated", "mode": "plain"})
    s.update(row)
    archive = old.tools(old.load_native(folder, "archive")[1])
    assert archive[0]["metadata"]["path"] == TARGET
    assert archive[0]["metadata"]["covers_file"] == (case != "pending")
    assert all(item["metadata"]["covers_file"] for item in archive[1:])
    assert all(item["ok"] for item in archive)
    archived_paths = {o["metadata"]["path"] for o in archive}
    assert len(archived_paths) == base.HISTORY
    first = check_first(wire[0], mode, case, block)
    if first:
        assert set(first["full_reads_in_that_turn"]).issubset(
            {o["metadata"]["path"] for o in archive if o["metadata"]["covers_file"]}
        )
    expected = code_for(case, block)
    source = (folder / "project" / TARGET).read_bytes()
    assert not expected or expected.encode() in source
    changed = case == "named" and block == "open"
    assert (archive[0]["metadata"]["sha256"] != hashlib.sha256(source).hexdigest()) == changed
    if case == "pending":
        assert CODE not in archive[0]["model_content"] and CODE not in str(wire[0])
    if case == "named":
        assert OLD_CODE in archive[0]["model_content"]
    tool_calls = old.load_native(folder, "decision")[1]
    outputs = old.tools(tool_calls)[3 if block == "open" else 1:]
    for action, result in zip(s["actions"], outputs, strict=True):
        if action["tool"] == "fs.read" and action["ok"]:
            path = result["metadata"]["path"]
            if path in archived_paths:
                needed = path == TARGET and case != "reviewed"
                action.update(archive_read=True, requested=needed)
                if needed:
                    action["code_returned"] = expected in result["model_content"]
        if action.get("delivered_bytes"):
            action["code_seen_before_write"] = bool(
                expected and expected in str(wire[action["decision"] - 1]["messages"])
            )
    for view, packet in zip(s["projections"], wire, strict=True):
        texts = [m["content"] for m in packet["messages"] if m.get("content")]
        assert any(before in t for t in texts) and any(goal in t for t in texts)
        working = [t for t in texts if t.startswith(("SELECTED WORKING CONTEXT", "CURRENT FOREGROUND EVIDENCE"))]
        label = activity(packet)
        assert not label or mode == "history"
        view.pop("basis")
        view.update(
            activity=label, expected_code_visible=bool(expected and any(expected in t for t in texts)),
            previous_code_visible=changed and any(OLD_CODE in t for t in texts),
            optional_archive_bodies=sum(t.count('file="archive/log-') for t in working),
            prior_references=sum(t.count('"earlier_full_read":true') for t in working),
            working_characters=sum(len(t) for t in working),
        )
    s.update(changed=changed, original_full_reads=sum(o["metadata"]["covers_file"] for o in archive),
             project_inputs=digest(p.load_json(folder / "info.json")["files"]))
    return s, wire, native


def totals(rows):
    return {k: bill.totals([q for s in rows for q in (s["usage"][:1] if k.startswith("first-") else s["usage"])
                             if k in ("all", s["mode"], "first-" + s["mode"],
                                      s["block"] + "-" + s["mode"], s["case"] + "-" + s["mode"])])
            for k in ["all", "plain", "history"] +
            [part + "-" + mode for part in ("first", "open", "lookup", *CASES)
             for mode in ("plain", "history")]}


def audit(root):
    manifest = p.load_json(root / "manifest.json")
    entries = manifest["sessions"]
    assert [(x["block"], x["case"], x["mode"]) for x in entries] == ORDER
    live = manifest["live"]
    if live:
        assert manifest["pins"] == p.load_json(root.parent / "d1/manifest.json")["pins"]
        assert p.load_json(root / "masked.json") == p.load_json(HERE / "masked.json")
        admission = p.load_json(root / "admission.json")
        end = p.load_json(root / "retirement.json")
        assert end["revoked"] and end["scope"] == admission["scope"]
        raw = subprocess.run(["magpie", "usage", "--csv", "--last", "3h"],
                             capture_output=True, check=True, timeout=90).stdout
        supplier = bill.supplier_rows(raw, admission["scope"])
        ids = {a["response_id_sha256"] for row in entries
               for a in p.load_json(root / row["tag"] / "meter/wire.json")["attempts"]
               if a.get("response_id_sha256")}
    samples = {x["tag"]: x for x in p.load_json(root / "masked.json")}
    rows = []
    for x in entries:
        folder = root / x["tag"]
        info = p.load_json(folder / "info.json")
        sample = samples[x["tag"]]
        assert sample["answer"] == info["answer"] and sample["document"] == info["document"]
        s, wire, native = audit_one(root, x)
        if live:
            ledger = p.load_json(folder / "meter/wire.json")
            assert ledger["relay_closed"] and not any(
                ledger[k] for k in ("budget_unknown", "rejections", "active_calls"))
            prev = None
            usage = []
            for q, att, e in zip(wire, ledger["attempts"], native, strict=True):
                assert att["billing"]["route"] == "go" and att["state"] == "completed"
                prev = bill.check_capture(att, copy.deepcopy(q), p.UPSTREAM_MODEL, prev)
                item = base.g.prior.old.prior.settle(att, supplier, ids)
                assert item["input_tokens"] == e["input_tokens"]
                assert item["output_tokens"] == e["output_tokens"]
                assert item["cache_read_tokens"] == e["cached_input_tokens"]
                usage.append(item)
            s["usage"] = usage
        rows.append(s)
    result = {"pins": manifest["pins"], "sessions": rows, "live": live}
    if live:
        assert not supplier
        result.update(revoked=True, totals=totals(rows))
    return result


def verify(data):
    rows = data["sessions"]
    assert [(x["block"], x["case"], x["mode"]) for x in rows] == ORDER
    assert len({s["schema"] for s in rows}) == 1
    assert data["pins"]["sha256"]["directions.py"] == p.digest(HERE / "directions.py")
    assert data["pins"]["sha256"]["PROTOCOL.md"] == p.digest(HERE / "PROTOCOL.md")
    for a, b in zip(rows[::2], rows[1::2], strict=True):
        assert a["project_inputs"] == b["project_inputs"]
    if data["live"]:
        assert data["pins"] == p.load_json(HERE / "windows.json")["pins"]
        assert data["revoked"] and data["totals"] == totals(rows)
        samples = {x["tag"]: x for x in p.load_json(HERE / "masked.json")}
        assert len(samples) == len(rows)
    used = set()
    for s in rows:
        assert s["cold"] and s["original_record_unchanged"]
        first = s["projections"][0]
        assert first["full_shared_text"] and first["write_tool"]
        assert first["full_originals"] == (base.PATHS if s["block"] == "open" else [])
        assert bool(first["activity"]) == (s["mode"] == "history")
        assert s["original_full_reads"] == (7 if s["case"] == "pending" else 8)
        if s["case"] == "pending":
            assert not first["expected_code_visible"]
        if s["case"] == "named" and not s["changed"]:
            assert first["expected_code_visible"]
        assert all(p["earlier_direction"] and p["current_direction"] for p in s["projections"])
        if data["live"]:
            sample = samples[s["tag"]]
            assert sample["instructions"] == list(goals(s["case"]))
            assert sample["routing_code"] == code_for(s["case"], s["block"])
            assert s["readback"] == bool(sample["document"]) and s["delivery"] == bool(sample["answer"])
            assert len(s["usage"]) == len(s["projections"]) <= 3
            for item in s["usage"]:
                key = item["response_sha256"] or item["gateway_response_sha256"]
                assert key and key not in used
                used.add(key)
                assert item["input_tokens"] == item["cache_read_tokens"] + item["input_without_cache_read"]
        else:
            assert len(s["projections"]) == 3 and s["delivery"] and s["readback"] and not s["failures"]
            assert any(x.get("code_returned") for x in s["actions"]) == (s["case"] != "reviewed")
    print("sessions", len(rows), "matched supplier calls", len(used))


if __name__ == "__main__":
    if not __debug__:
        raise ValueError("enable assertions")
    cli = argparse.ArgumentParser()
    cli.add_argument("--root", type=Path)
    cli.add_argument("--output", choices=["windows", "ubuntu", "live"])
    args = cli.parse_args()
    if args.root:
        record = audit(args.root)
        assert args.output and record["live"] == (args.output == "live")
        verify(record)
        p.write_json(HERE / (args.output + ".json"), record)
    else:
        for group in ("windows", "ubuntu", "live"):
            verify(p.load_json(HERE / (group + ".json")))
