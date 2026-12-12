"""Separate cold opening, subsequent parent decisions and actual child calls."""

import argparse
import json
from pathlib import Path

from experiment import COPY, HERE, TARGET, chain, load


def reconcile(t, run):
    rows = t.load(HERE / "outcomes.json")
    data = {}
    for row in rows:
        name = row["case"] + "/" + row["build"]
        path = run / str(row["remaining"]) / row["slot"]
        wire = t.load(path / "wire.json")
        assert t.digest(path / "wire.json") == row["wire_sha256"]
        calls = []
        index = 0
        for event in chain.original.journal(path / "evening"):
            if event["type"] == "model_started":
                index += 1
            if event["type"] != "tool_finished":
                continue
            o = event["output"]
            if o["tool_name"] != "fs.read" or not o["ok"]:
                continue
            meta = o["metadata"]
            doc = meta.get("path")
            observed = [
                i
                for i, q in enumerate(wire, 1)
                if i > index
                and any(
                    m.get("tool_call_id") == o["call_id"]
                    and m.get("content") == o["model_content"]
                    for m in q["messages"]
                )
            ]
            calls.append(
                {
                    "at": index,
                    "path": doc,
                    "actor": "runtime"
                    if o["call_id"].startswith("runtime-")
                    else "model",
                    "same_as_day": meta.get("revision")
                    == t.load(HERE / "measurement.json")["seeds"][
                        str(row["remaining"])
                    ]["files"].get(doc),
                    "complete": meta.get("covers_file") is True
                    and not meta.get("truncated")
                    and not meta.get("has_undelivered_content"),
                    "performed": (meta.get("read_reuse") or {}).get(
                        "content_read_performed"
                    ),
                    "seen": observed,
                }
            )
        data[name] = calls
    return data


def evaluate(driver, ledger, reads):
    result = {}
    for build in ("baseline", "candidate"):
        groups = {key: [] for key in ("opening", "subsequent_parent", "reviewer")}
        documents = {}
        for name, entry in ledger["cases"].items():
            case, arm = name.split("/")
            if arm != build:
                continue
            for row in entry["rows"]:
                groups[
                    "opening"
                    if row["ordinal"] == 1
                    else "subsequent_parent"
                    if row["role"] == "main"
                    else "reviewer"
                ].append(row)
            documents[case] = {
                doc: sum(r["path"] == doc and r["same_as_day"] for r in reads[name])
                for doc in (COPY, TARGET)
            }
        result[build] = {
            k: driver.billing.totals(v) if v else None for k, v in groups.items()
        }
        result[build]["unchanged_document_calls"] = documents
        for key in (
            "requests",
            "input_tokens",
            "output_tokens",
            "cache_read_tokens",
            "input_without_cache_read",
        ):
            assert (
                sum((result[build][k] or {}).get(key, 0) for k in groups)
                == ledger["arms"][build]["all"][key]
            )
    return result


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--frozen", type=Path, required=True)
    p.add_argument("--run", type=Path)
    args = p.parse_args()
    t, driver = load(args.frozen)
    output = HERE / "phases.json"
    if args.run:
        assert not output.exists()
        reads = reconcile(t, args.run)
    else:
        reads = t.load(output)["reads"]
    ledger = t.load(HERE / "settlement.json")
    res = {"reads": reads, "totals": evaluate(driver, ledger, reads)}
    if args.run:
        t.write_json(output, res)
    else:
        assert res == json.loads(output.read_bytes())
    print("Verified all three phases against the settled arm totals.")
