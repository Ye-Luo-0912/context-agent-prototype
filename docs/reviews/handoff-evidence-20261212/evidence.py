"""Use the prior fixed evaluator and add independent role, line and progress checks."""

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
import study
import verify
from study import HERE, load, paired, view


def supplement(t, root, rows, traces):
    for r in rows:
        folder = root / str(r["remaining"]) / r["slot"]
        name = r["case"] + "/" + r["build"]
        wire = t.load(folder / "wire.json")
        trace = traces[name]
        trace["observations"] = view(wire)
        if r["build"] == "baseline":
            assert not any(x["progress"] for x in trace["observations"])
        diagnostic = folder / "child-check.json"
        assert diagnostic.exists() == bool(r["child_indices"])
        if diagnostic.exists():
            trace["child_diagnostic"] = t.load(diagnostic)
        sources = study.tasks.content(t, r["case"])
        for _, note in paired.packets(wire):
            details = note.get("report", "")
            if "Verified excerpts: " not in details or note["partial"]:
                continue
            for c in json.loads(details.rsplit("Verified excerpts: ", 1)[1]):
                text = sources[c["path"]]
                # A legacy verbatim excerpt can span multiple lines.
                pos = text.find(c["excerpt"])
                assert pos >= 0
                exact = text.splitlines()[c["line"] - 1]
                assert c["excerpt"] in exact or text[:pos].count("\n") + 1 == c["line"]


def collect(args):
    # Redirect only the data root and runner identity for the registered study.
    with patch.object(adjudicate, "HERE", HERE), patch.object(adjudicate, "run", study):
        t, rows, traces, bill = adjudicate.inspect(args)
    supplement(t, args.run, rows, traces)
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
    t, _ = load(args.frozen)
    traces = t.load(HERE / "traces.json")
    for name, trace in traces.items():
        assert bool(trace.get("child_diagnostic")) == (
            "evidence_review" in trace["roles"]
        )
        for row in trace["observations"]:
            if row["progress"]:
                assert name.endswith("/candidate")
                p = row["progress"]
                assert 0 <= p["current_whole_files_in_request"] <= p["cited_files"]
                assert row["tools"] or p["tool_rounds_including_current"] == 0
    if args.output:
        with args.output.open("x", encoding="utf8", newline="\n") as f:
            json.dump(result, f, ensure_ascii=False, indent=2)
            f.write("\n")
    else:
        assert result == t.load(HERE / "summary.json")
        print(
            "Verified matched transitions, child diagnostics, grades, budgets and costs."
        )


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--frozen", type=Path, required=True)
    parser.add_argument("--run", type=Path)
    parser.add_argument("--output", type=Path)
    args = parser.parse_args()
    if args.run:
        assert args.output
        collect(args)
    else:
        offline(args)
