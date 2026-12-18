"""Reconcile tool definitions and actual review opportunities with cache receipts."""

import argparse
import json
from copy import deepcopy
from hashlib import sha256
from pathlib import Path

from group import HERE, flags, load, original


def schema(tools):
    return sha256(
        json.dumps(
            tools, sort_keys=True, ensure_ascii=False, separators=(",", ":")
        ).encode()
    ).hexdigest()


def capture(t, root):
    cases = {}
    for r in t.load(HERE / "outcomes.json"):
        k = r["case"] + "/" + r["build"]
        folder = root / str(r["remaining"]) / r["slot"]
        assert t.digest(folder / "wire.json") == r["wire_sha256"]
        wire = t.load(folder / "wire.json")
        journal = original.journal(folder / "evening")
        turn = 0
        records = []
        for e in journal:
            if e["type"] == "model_started":
                turn += 1
                q = wire[turn - 1]
                tools = q.get("tools", [])
                stripped = deepcopy(tools)
                for item in stripped:
                    func = item["function"]
                    if func["name"] in ("fs_read", "fs_write"):
                        field = (
                            "review_pair"
                            if func["name"] == "fs_write"
                            else "review_handoff"
                        )
                        func["parameters"]["properties"].pop(field, None)
                records.append(
                    {
                        "at": turn,
                        "schema": schema(tools),
                        "without_review_fields": schema(stripped),
                        "offered": flags(q),
                        "read_changed": False,
                        "writes": [],
                        "request_flags": [],
                        "after_write_check": None,
                        "tool_failures": [],
                    }
                )
            if e["type"] == "tool_started":
                c = e["call"]
                args = c["arguments"]
                if c["name"] == "fs.read" and args["path"] == t.RULE:
                    records[-1]["read_changed"] = True
                if c["name"] == "fs.write":
                    records[-1]["writes"].append(args["path"])
                for field in ("review_handoff", "review_pair"):
                    if field in args:
                        records[-1]["request_flags"].append([field, args[field]])
            if e["type"] == "tool_finished" and not e["output"]["ok"]:
                records[-1]["tool_failures"].append(e["output"]["summary"])
        for rec in records:
            if rec["writes"]:
                rec["after_write_check"] = rec["offered"][1] and len(rec["writes"]) == 2
        cases[k] = {"wire": r["wire_sha256"], "requests": records}
    return cases


def validate(t, cases):
    ledger = t.load(HERE / "settlement.json")
    traces = t.load(HERE / "traces.json")
    totals = {
        "source_requests_with_option": 0,
        "double_writes": 0,
        "double_writes_with_option": 0,
        "schema_transitions": [],
    }
    for row in t.load(HERE / "outcomes.json"):
        k = row["case"] + "/" + row["build"]
        assert cases[k]["wire"] == row["wire_sha256"]
        requests = cases[k]["requests"]
        assert len(requests) == len(ledger["cases"][k]["rows"])
        if row["build"] != "candidate":
            continue
        prev = None
        for rec, charge in zip(requests, ledger["cases"][k]["rows"], strict=True):
            index = rec["at"]
            assert index == charge["ordinal"]
            offer = next(o for o in traces[k]["offers"] if o["request"] == index)
            assert list(rec["offered"]) == [
                offer["source_option"],
                offer["document_option"],
            ]
            if rec["read_changed"] and rec["offered"][0]:
                totals["source_requests_with_option"] += 1
            if len(rec["writes"]) == 2:
                totals["double_writes"] += 1
            if rec["after_write_check"]:
                totals["double_writes_with_option"] += 1
            if prev and prev["offered"][0] and not rec["offered"][0]:
                totals["schema_transitions"].append(
                    {
                        "case": row["case"],
                        "request": index,
                        "only_review_fields_changed": prev["without_review_fields"]
                        == rec["without_review_fields"],
                        "cache_read_tokens": charge["cache_read_tokens"],
                    }
                )
            prev = rec
    return totals


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--run", type=Path)
    p.add_argument("--frozen", type=Path, required=True)
    args = p.parse_args()
    t, _ = load(args.frozen)
    file = HERE / "opportunities.json"
    if args.run:
        assert not file.exists()
        data = capture(t, args.run)
        t.write_json(file, {"cases": data, "totals": validate(t, data)})
    saved = t.load(file)
    assert saved["totals"] == validate(t, saved["cases"])
    print(saved["totals"])
