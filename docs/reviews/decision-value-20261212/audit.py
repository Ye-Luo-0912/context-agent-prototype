"""Recheck cold start, linked evidence, final files and the isolated ledger."""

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
import experiment
import verify
from experiment import COPY, HERE, STAMP, TARGET, chain, load, paired


def packets(t, rows):
    items = adjudicate.packets(t, rows)
    for name, packet in items:
        if packet["case"] in ("counter", "synchronize"):
            evidence = next(r for r in rows if r["case"] + "/" + r["build"] == name)
            packet["observed"] &= any(v["stamp_seen"] for v in evidence["evidence"])
    return items


def collect(args):
    with patch.multiple(adjudicate, HERE=HERE, run=experiment, load=load):
        t, rows, traces, bill = adjudicate.inspect(args)
    for row in rows:
        folder = args.run / str(row["remaining"]) / row["slot"]
        trace = traces[row["case"] + "/" + row["build"]]
        wire = t.load(folder / "wire.json")
        obs = experiment.exposure(wire)
        assert not obs[0]["stamp_seen"]
        row["evidence"] = [
            {key: v[key] for key in ("request", "stamp_seen", "restored_stamp")}
            for v in obs
        ]
        trace["observations"] = obs
        trace["failures"] = [
            e["message"]
            for e in chain.original.journal(folder / "evening")
            if e["type"] == "failure"
        ]
        trace["receipts"] = {}
        review = t.load(folder / "evening/review.json")
        for doc in (TARGET, COPY):
            receipt = next(o for o in review["writes"] if o["path"] == doc)
            revisions = [
                e["output"]["metadata"]["revision"]
                for e in chain.original.journal(folder / "evening")
                if e["type"] == "tool_finished"
                and e["output"]["ok"]
                and e["output"]["tool_name"] == "fs.write"
                and (e["output"].get("metadata") or {}).get("path") == doc
            ]
            final = t.digest(folder / "completed-project" / doc)
            if revisions:
                assert (
                    receipt["written_in_latest_turn"]
                    and revisions[-1] == final == receipt["written_digest"]
                )
            trace["receipts"][doc] = {
                "final": final,
                "receipt": receipt,
                "writes": revisions,
            }
        diag = folder / "child-check.json"
        if diag.exists():
            trace["child_diagnostic"] = t.load(diag)
        for _, note in paired.packets(wire):
            text = note.get("report", "")
            if note.get("partial") or "Verified excerpts: " not in text:
                continue
            for quote in json.loads(text.rsplit("Verified excerpts: ", 1)[1]):
                body = chain.study.tasks.content(t, row["case"])[quote["path"]]
                assert (
                    quote["excerpt"] in body.splitlines()[quote["line"] - 1]
                    or body[: body.index(quote["excerpt"])].count("\n") + 1
                    == quote["line"]
                )
    items = packets(t, rows)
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
    t, _ = load(args.frozen)
    with patch.multiple(verify, HERE=HERE, load=load, packets=packets):
        summary = verify.summary(args.frozen)
    traces = t.load(HERE / "traces.json")
    assert (
        t.digest(HERE / "experiment.py")
        == t.load(HERE / "measurement.json")["runner_sha256"]
    )
    for row in t.load(HERE / "outcomes.json"):
        name = row["case"] + "/" + row["build"]
        tr = traces[name]
        assert len(tr["observations"]) == row["parent_calls"]
        assert not row["evidence"][0]["stamp_seen"]
        for v, seen in zip(tr["observations"], row["evidence"], strict=True):
            assert v["bytes"] <= 1536 and all(v[k] == x for k, x in seen.items())
        result = next(
            x
            for x in summary[row["build"]]["all"]["results"]
            if x["case"] == row["case"]
        )
        for doc in [TARGET, COPY]:
            record = tr["receipts"][doc]
            if record["writes"]:
                assert (
                    record["writes"][-1]
                    == record["receipt"]["written_digest"]
                    == record["final"]
                )
            if result["complete"] and (doc == TARGET or row["case"] == "synchronize"):
                assert (
                    record["receipt"]["written_in_latest_turn"]
                    and record["final"] != row["initial_files"][doc]
                )
        if result["complete"] and row["case"] == "synchronize":
            assert STAMP in row["evening"]["records"]["file/" + COPY]
    if args.output:
        with args.output.open("x", encoding="utf8", newline="\n") as stream:
            json.dump(summary, stream, ensure_ascii=False, indent=2)
            stream.write("\n")
    else:
        assert summary == t.load(HERE / "summary.json")
        print("Verified matched budgets, evidence, receipts, grades and charges.")


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--frozen", type=Path, required=True)
    p.add_argument("--run", type=Path)
    p.add_argument("--output", type=Path)
    args = p.parse_args()
    with patch.object(adjudicate, "PAIRS", experiment.ORDER):
        if args.run:
            collect(args)
        else:
            offline(args)
