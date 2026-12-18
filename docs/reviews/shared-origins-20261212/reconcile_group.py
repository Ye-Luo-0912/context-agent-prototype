"""Verify registered native branches, receipts, evidence origin exposure and charges."""

import argparse
import json
import secrets
import sys
from pathlib import Path
from unittest.mock import patch

sys.path.insert(
    0, str(Path(__file__).resolve().parent.parent / "handoff-delivery-20261212")
)
import adjudicate
import chain
import verify
from chain import HERE, TARGET, original, paired


def inspect(args):
    # Reuse the exact native and accounting checks with the new directory and driver.
    with patch.object(adjudicate, "HERE", HERE), patch.object(adjudicate, "run", chain):
        t, rows, traces, bill = adjudicate.inspect(args)
    for row in rows:
        folder = args.run / str(row["remaining"]) / row["slot"]
        name = row["case"] + "/" + row["build"]
        trace = traces[name]
        wire = t.load(folder / "wire.json")
        trace["observations"] = chain.origins(wire)
        diagnostic = folder / "child-check.json"
        assert diagnostic.exists() == bool(row["child_indices"])
        if diagnostic.exists():
            trace["child_diagnostic"] = t.load(diagnostic)
        review = t.load(folder / "evening/review.json")
        trace["receipt"] = next(o for o in review["writes"] if o["path"] == TARGET)
        trace["latest_turn"] = review["latest_turn"]
        events = original.journal(folder / "evening")
        trace["failures"] = [e["message"] for e in events if e["type"] == "failure"]
        trace["write_reconsideration"] = any(
            "unconfirmed_write_this_turn" in (m.get("content") or "")
            for req in wire
            for m in req["messages"]
            if m["role"] == "user"
        )
        trace["confirmed_writes"] = [
            e["output"]["metadata"]["revision"]
            for e in events
            if e["type"] == "tool_finished"
            and e["output"]["ok"]
            and e["output"]["tool_name"] == "fs.write"
            and (e["output"].get("metadata") or {}).get("path") == TARGET
        ]
        if row["build"] == "candidate":
            assert trace["receipt"]["written_in_latest_turn"] == bool(
                trace["confirmed_writes"]
            )
            if trace["confirmed_writes"]:
                assert (
                    trace["confirmed_writes"][-1]
                    == trace["final_revision"]
                    == trace["receipt"]["written_digest"]
                )
        for _, note in paired.packets(wire):
            text = note.get("report", "")
            if note.get("partial") or "Verified excerpts: " not in text:
                continue
            sources = chain.study.tasks.content(t, row["case"])
            for quote in json.loads(text.rsplit("Verified excerpts: ", 1)[1]):
                data = sources[quote["path"]]
                span = data.find(quote["excerpt"])
                assert span >= 0 and (
                    quote["excerpt"] in data.splitlines()[quote["line"] - 1]
                    or data[:span].count("\n") + 1 == quote["line"]
                )
    items = adjudicate.packets(t, rows)
    secrets.SystemRandom().shuffle(items)
    key = {}
    suite = []
    for i, (label, packet) in enumerate(items):
        blind = chr(65 + i)
        suite.append({"id": blind, **packet})
        key[blind] = {"identity": label, "sha256": t.content_hash(packet)}
    args.output.mkdir(parents=True)
    for k, data in [
        ("key", key),
        ("packets", suite),
        ("settlement", bill),
        ("outcomes", rows),
        ("traces", traces),
    ]:
        t.write_json(args.output / (k + ".json"), data)
    print("Reconciled and masked", bill["matched_requests"], "requests.")


def offline(args):
    with patch.object(verify, "HERE", HERE):
        result = verify.summary(args.frozen)
    t, _ = chain.load(args.frozen)
    traces = t.load(HERE / "traces.json")
    m = t.load(HERE / "measurement.json")
    for key, seed in m["seeds"].items():
        assert seed["day_roles"] == ["main", "evidence_review"] + ["main"] * 6
        expected = {p: seed["files"][p] for p in t.SOURCES}
        assert seed["origins"] == {TARGET: expected, chain.COPY: expected}
        assert (
            seed["origins"]
            == t.load(HERE / "admission.json")["windows"]["seeds"][key]["origins"]
        )
    for r in t.load(HERE / "outcomes.json"):
        trace = traces[r["case"] + "/" + r["build"]]
        assert bool(trace.get("child_diagnostic")) == bool(r["child_indices"])
        if r["build"] == "candidate":
            assert trace["receipt"]["written_in_latest_turn"] == bool(
                trace["confirmed_writes"]
            )
            for item in trace["observations"]:
                if item["links"]:
                    assert all(len(set(g["via"])) >= 2 for g in item["links"])
                assert item["bytes"] <= 1536
        else:
            assert not any(item["links"] for item in trace["observations"])
    if args.output:
        with args.output.open("x", encoding="utf8", newline="\n") as f:
            json.dump(result, f, ensure_ascii=False, indent=2)
            f.write("\n")
    else:
        assert result == t.load(HERE / "summary.json")
        print("Verified paired grades, input provenance, roles and ledger totals.")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--frozen", type=Path, required=True)
    parser.add_argument("--run", type=Path)
    parser.add_argument("--output", type=Path)
    args = parser.parse_args()
    if args.run:
        assert args.output
        inspect(args)
    else:
        offline(args)
