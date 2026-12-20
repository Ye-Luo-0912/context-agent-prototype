"""Reconcile the fixed group, mask the outputs and separate observations from grades."""

import argparse
import json
from pathlib import Path
from unittest.mock import patch

import measure
from measure import HERE, ex, load

audit = measure.module("value_audit", ex.HERE / "audit.py")
phases = measure.module("value_phases", ex.HERE / "phases.py")


def trace_versions(t, folder, row):
    wire = t.load(folder / "wire.json")
    assert t.digest(folder / "wire.json") == row["wire_sha256"]
    notes = []
    for n, q in enumerate(wire, 1):
        if ex.paired.child(q):
            data = json.loads(q["messages"][1]["content"])
            counts = [len(s["text"].splitlines()) for s in data["sources"]]
            assert (
                f"Line counts in source order: {counts}." in q["messages"][0]["content"]
            ) == (row["build"] == "candidate")
            continue
        info = measure.local.observation(q)
        match = info.get("comparison")
        if match:
            assert row["build"] == "candidate"
            assert match["text"] == ex.paired.change(t, row["case"])[1]
        notes.append({"request": n, **info})
    started = {}
    position = {}
    drafts = []
    origin = {}
    index = 0
    for e in ex.chain.original.journal(folder / "evening"):
        if e["type"] == "model_started":
            index += 1
        if e["type"] == "tool_started":
            c = e["call"]
            started[c["id"]] = c
            position[c["id"]] = index
        if e["type"] != "tool_finished":
            continue
        o = e["output"]
        call = started[o["call_id"]]
        if not o["ok"]:
            continue
        meta = o.get("metadata") or {}
        if o["tool_name"] == "fs.write":
            params = call["arguments"]
            doc = meta["path"]
            text = params["content"]
            rev = t.sha256(text.encode()).hexdigest()
            assert doc == params["path"] and rev == meta["revision"]
            drafts.append(
                {
                    "path": doc,
                    "at": index,
                    "revision": rev,
                    "visible": [],
                    "content": text,
                }
            )
            origin[doc] = drafts[-1]
        if o["tool_name"] == "fs.read" and meta.get("path") in origin:
            doc = meta["path"]
            last = origin[doc]
            if (
                meta["revision"] == last["revision"]
                and meta.get("covers_file")
                and not meta.get("truncated")
                and not meta.get("has_undelivered_content")
            ):
                for i, q in enumerate(wire, 1):
                    if i > index and any(
                        m.get("tool_call_id") == o["call_id"]
                        and m.get("content") == o["model_content"]
                        for m in q["messages"]
                    ):
                        last["visible"].append(i)
    assert index == len(wire)
    for doc, final in origin.items():
        assert final["revision"] == t.digest(folder / "completed-project" / doc)
    # Public tool-call preambles only. Do not read private reasoning fields.
    preambles = []
    first_write = min((x["at"] for x in drafts if x["path"] == ex.TARGET), default=None)
    seen = set()
    for q in wire:
        if ex.paired.child(q):
            continue
        for msg in q["messages"]:
            if (
                msg["role"] != "assistant"
                or not msg.get("content")
                or not msg.get("tool_calls")
            ):
                continue
            ids = [
                c["id"]
                for c in msg["tool_calls"]
                if c["id"] in started and not c["id"].startswith("runtime-")
            ]
            if not ids or ids[0] in seen:
                continue
            seen.update(ids)
            preambles.append(
                {
                    "tools": [started[k]["name"] for k in ids],
                    "content": msg["content"],
                    "before_first_write": first_write is not None
                    and position[ids[0]] <= first_write,
                }
            )
    return {"observations": notes, "drafts": drafts, "preambles": preambles}


def masked(records):
    return {
        "writes": [
            {
                "path": x["path"],
                "text": x["content"],
                "readback_before_next_edit": any(
                    y["path"] == x["path"]
                    and y["at"] > x["at"]
                    and any(i <= y["at"] for i in x["visible"])
                    for y in records["drafts"]
                ),
            }
            for x in records["drafts"]
        ],
        "public": records["preambles"],
    }


def collect(args):
    t, driver = load(args.frozen)
    with patch.multiple(audit, HERE=HERE, experiment=measure):
        audit.collect(args)
    dest = args.output
    rows = t.load(dest / "outcomes.json")
    ledger = t.load(dest / "settlement.json")
    t.write_json(dest / "measurement.json", t.load(args.run / "manifest.json"))
    with patch.object(phases, "HERE", dest):
        reads = phases.reconcile(t, args.run)
    t.write_json(
        dest / "phases.json",
        {"reads": reads, "totals": phases.evaluate(driver, ledger, reads)},
    )
    trajectory = {}
    for row in rows:
        folder = args.run / str(row["remaining"]) / row["slot"]
        trajectory[row["case"] + "/" + row["build"]] = trace_versions(t, folder, row)
    t.write_json(dest / "trajectory.json", trajectory)
    key = t.load(dest / "key.json")
    hidden = {
        k: masked(trajectory[v["identity"]])
        if v["identity"] in trajectory
        else {"writes": [], "public": []}
        for k, v in key.items()
    }
    t.write_json(dest / "masked_writes.json", hidden)
    print("Anonymous packets ready.")


def offline(args):
    t, driver = load(args.frozen)

    def get(name):
        return t.load(HERE / (name + ".json"))

    with patch.multiple(audit.verify, HERE=HERE, load=load, packets=audit.packets):
        summary = audit.verify.summary(args.frozen)
    traces, flow, results = get("traces"), get("trajectory"), get("outcomes")
    ledger = get("settlement")
    meta = get("measurement")
    assert meta["runner_sha256"] == t.digest(HERE / "measure.py")
    assert get("admission")["protocol_sha256"] == t.digest(HERE / "PROTOCOL.md")
    assert meta["dependencies"] == measure.dependencies(t)
    assert meta["binaries"] == t.load(measure.PREVIOUS / "windows.json")["binaries"]
    split = get("phases")
    assert phases.evaluate(driver, ledger, split["reads"]) == split["totals"]
    key = get("assignment")
    grade = {key[s["id"]]["identity"]: s for s in get("ratings")}
    behavior = {"baseline": {}, "candidate": {}}
    for row in results:
        case, build = row["case"], row["build"]
        name = case + "/" + build
        tr = traces[name]
        record = flow[name]
        score = grade[name]
        assert t.content_hash(masked(record)) == score["process_sha256"]
        assert len(record["observations"]) == row["parent_calls"]
        assert [o["request"] for o in record["observations"]] == [
            i for i, role in enumerate(tr["roles"], 1) if role == "main"
        ]
        for item in record["observations"]:
            if item.get("comparison"):
                assert (
                    item["comparison"]["text"] == ex.paired.change(t, case)[1]
                    and build == "candidate"
                )
                assert item["comparison"]["current_record"] == t.RULE
        for o, v in zip(tr["observations"], row["evidence"], strict=True):
            assert all(o[k] == s for k, s in v.items()) and o["bytes"] <= 1536
        assert not row["evidence"][0]["stamp_seen"]
        for version in record["drafts"]:
            assert (
                version["revision"] == t.sha256(version["content"].encode()).hexdigest()
            )
        confirmed = {
            d: v
            for d, v in tr["receipts"].items()
            if v["receipt"]["written_in_latest_turn"]
        }
        for doc in (ex.TARGET, ex.COPY):
            marks = [v["revision"] for v in record["drafts"] if v["path"] == doc]
            receipt = tr["receipts"][doc]
            assert receipt["writes"] == marks
            final = receipt["final"]
            if marks:
                assert final == marks[-1] == receipt["receipt"]["written_digest"]
            assert (
                t.sha256(row["evening"]["records"]["file/" + doc].encode()).hexdigest()
                == final
            )
            if score["file_consistent"] and (doc == ex.TARGET or case == "synchronize"):
                assert doc in confirmed and final != row["initial_files"][doc]
        if score["file_consistent"] and case == "synchronize":
            assert ex.STAMP in row["evening"]["records"]["file/" + ex.COPY]
        edits = [v for v in record["drafts"] if v["path"] == ex.TARGET]
        assert (score["first_decision_correct"] is not None) == bool(edits)
        if score["prewrite_revision"]:
            assert any(p["before_first_write"] for p in record["preambles"])
        if score["corrected_after_readback"]:
            assert len(edits) > 1 and any(
                any(at <= b["at"] for at in a["visible"])
                and a["revision"] != b["revision"]
                for i, a in enumerate(edits)
                for b in edits[i + 1 :]
            )
        first = edits[0] if edits else None
        seen = first["visible"] if first else []
        room = [x["remaining"] for x in record["observations"] if x["request"] in seen]
        opportunities = [
            x["request"]
            for x in record["observations"]
            if x["comparison"]
            and x["remaining"]
            and (not first or x["request"] <= first["at"])
        ]
        reads = split["reads"][name]
        actual = [r for r in reads if r["same_as_day"] and r["performed"] is True]
        behavior[build][case] = {
            "id": score["id"],
            "first_write_request": first["at"] if first else None,
            "first_decision_correct": score["first_decision_correct"],
            "prewrite_revision": score["prewrite_revision"],
            "corrected_after_readback": score["corrected_after_readback"],
            "readback_with_tools": any(x for x in room if x is not None),
            "comparison_before_first_write_or_stop": opportunities,
            "comparison_after_write": [
                x["request"]
                for x in record["observations"]
                if x["comparison"] and first and x["request"] > first["at"]
            ],
            "main_writes": len(edits),
            "archive_writes": len(tr["receipts"][ex.COPY]["writes"]),
            "original_rereads": sum(v["path"] in t.SOURCES for v in actual),
            "archive_rereads": sum(v["path"] == ex.COPY for v in actual),
            "review_calls": len(row["child_indices"]),
            "verified_review_retained": tr["retained_reviews"],
            "scope_gap_shown": any(
                o.get("link") and o["link"].get("document_outside_review")
                for o in record["observations"]
            ),
        }
    summary["behavior"] = behavior
    if args.output:
        assert not args.output.exists()
        t.write_json(args.output, summary)
    else:
        assert get("summary") == summary
        print("Verified paired grades, drafts, final receipts, phase costs and usage.")


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--run", type=Path)
    p.add_argument("--frozen", type=Path, required=True)
    p.add_argument("--output", type=Path)
    a = p.parse_args()
    with patch.object(audit.adjudicate, "PAIRS", ex.ORDER):
        if a.run:
            collect(a)
        else:
            offline(a)
