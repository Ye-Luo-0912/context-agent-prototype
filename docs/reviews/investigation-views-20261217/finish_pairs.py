"""Finish only the five untouched sessions after a fully settled terminal run_budget outcome."""
import argparse
import asyncio
import json
from pathlib import Path

from metered import Relay, digest, price
from window_pairs import ORDER, MODEL, run, p


def validate_closed(folder, row, ledger):
    if not row["unchanged"]:
        raise ValueError("unexpected workspace change")
    reports = [v for v in ledger if v["stage"] == "reported"]
    if not (0 < len(row["used"]) == len(reports) <= 4 and len(ledger) == 2 * len(reports)):
        raise ValueError("incomplete provider accounting")
    for i, (native, report) in enumerate(zip(row["used"], reports)):
        opening = ledger[2*i]
        assert opening["stage"] == "reserved" and ledger[2*i+1] == report
        assert opening["wire_sha"] == report["wire_sha"]
        assert opening["index"] == report["index"] == i
        assert opening["session"] == report["session"] == row["session"]
        assert report["project_match"] and report["high"] <= opening["reserve"]
        assert report["models"] == [MODEL] and report["tiers"] == ["default"]
        assert price(report["usage"])["high"] == report["high"]
        assert (native["attempts"], native["retries"]) == (1, 0)
        assert (native["input_tokens"], native["cached_input_tokens"], native["output_tokens"]) == (
            report["input"], report["cached"], report["output"])
    if row["status"]:
        events = [r["event"]["event"] for r in map(json.loads, (folder / "native.jsonl").read_bytes().splitlines())
                  if r["kind"] == "event"]
        assert row["status"] == 2 and len(reports) == 4
        assert any(e["type"] == "turn_failed" and e["class"] == "run_budget" for e in events)
        assert any(e["type"] == "autonomous_execution_stopped" and e["reason"] == "decision_budget"
                   for e in events)
    return reports


def read_ledger(path):
    return list(map(json.loads, path.read_bytes().splitlines()))


async def main(args):
    binary = args.binary.resolve(strict=True)
    first = args.first.resolve(strict=True)
    rows = json.loads((first / "results.json").read_bytes())
    assert len(rows) == 1 and rows[0]["session"] == "cedar-base" and rows[0]["status"] == 2
    assert rows[0]["binary"] == p.digest(binary)
    assert digest((first / "ledger.jsonl").read_bytes()) == "d434b24d47705447ed3e65bf9fc9a3527195b80edf460b351df6435fd38000f1"
    assert digest((first / "results.json").read_bytes()) == "9aa8bf4b2f7404bc24e664c6b640ae9e3a7941192ca727cdd972e914ff6221f0"
    reports = validate_closed(first / "cedar-base", rows[0], read_ledger(first / "ledger.jsonl"))
    if not args.live:
        print("Four settled reports, terminal budget failure preserved. No forwarding.")
        return
    root = args.work.resolve()
    root.mkdir()
    relay = Relay(args, root, MODEL)
    relay.actual = reports[0]["models"]
    for v in reports:
        relay.used += v["high"]
        relay.seen.add((v["session"], v["index"]))
    for case, enabled in ORDER[1:]:
        folder = root / (case + ("-view" if enabled else "-base"))
        row = await run(binary, folder, case, enabled, relay)
        rows.append(row)
        p.write_json(root / "results.json", rows)
        validate_closed(folder, row, [v for v in read_ledger(relay.journal) if v["session"] == row["session"]])
    for a, b in zip(rows[::2], rows[1::2]):
        assert a["sources"] == b["sources"] and a["case"] == b["case"] and a["views"] != b["views"]


if __name__ == "__main__":
    if not __debug__:
        raise RuntimeError("enable assertions")
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", type=Path, required=True)
    parser.add_argument("--work", type=Path, required=True)
    parser.add_argument("--first", type=Path, required=True)
    parser.add_argument("--live", action="store_true")
    parser.add_argument("--env-file", type=Path)
    parser.add_argument("--project")
    parser.add_argument("--organization")
    asyncio.run(main(parser.parse_args()))
