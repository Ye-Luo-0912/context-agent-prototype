"""Repeat the frozen natural follow-ups using the newly verified pair of binaries."""

import argparse
import asyncio
import json
import secrets
import sys
from contextlib import nullcontext
from pathlib import Path

HERE = Path(__file__).resolve().parent
SCRIPTS = HERE.parents[2] / "scripts"
sys.path.insert(0, str(SCRIPTS))
import natural_note_live_trial as trial
from product_trial import digest, write_json


async def run(args):
    prior = json.loads(
        (HERE.parent / "natural-note-live-20261212/outcomes.json").read_bytes()
    )
    for name, recorded in prior["source_sha256"].items():
        if digest(SCRIPTS / name) != recorded:
            raise ValueError(f"Frozen trial source changed: {name}")
    binaries = {
        "baseline": args.baseline.resolve(strict=True),
        "candidate": args.candidate.resolve(strict=True),
    }
    hashes = {arm: digest(path) for arm, path in binaries.items()}
    tested = json.loads((HERE / "native.json").read_bytes())
    recorded_p1 = json.loads(
        (HERE.parent / "natural-note-recall-20261212/evidence.json").read_bytes()
    )["platforms"]
    if not any(
        platform in recorded_p1
        and host["binary_sha256"] == hashes
        and recorded_p1[platform]["binary_sha256"]["candidate"] == hashes["baseline"]
        and hashes["baseline"] != hashes["candidate"]
        for platform, host in tested["platforms"].items()
    ):
        raise ValueError(
            "Expected the accepted P1 baseline and its native-tested citation candidate"
        )
    args.work.mkdir(parents=True, exist_ok=False)
    run_id = secrets.token_hex(6)
    write_json(
        args.work / "manifest.json",
        {
            "live": args.live,
            "model": trial.UPSTREAM_MODEL if args.live else "scripted",
            "run_id": run_id,
            "schedule": trial.SCHEDULE,
            "question": trial.case_runner.QUESTION,
            "binary_sha256": hashes,
            "source_sha256": prior["source_sha256"],
            "replay_sha256": digest(Path(__file__)),
            "decisions": trial.LIVE_REQUESTS,
            "input_cap": trial.LIVE_INPUT,
            "output_cap_per_request": trial.OUTPUT_CAP,
            "context_window": trial.CONTEXT_WINDOW,
            "temperature": 0,
            "paid_primers": 0,
        },
    )
    results = []
    with trial.scoped_key(args.work) if args.live else nullcontext() as key:
        for case, order in trial.SCHEDULE:
            for arm in order:
                folder = args.work / f"{case}-{arm}"
                context = (
                    trial.relay_at(
                        folder / "meter",
                        key,
                        name=f"citations-{run_id}-{case}-{arm}",
                        input_limit=trial.LIVE_INPUT,
                        decisions=trial.LIVE_REQUESTS,
                        output_cap=trial.OUTPUT_CAP,
                    )
                    if args.live
                    else nullcontext()
                )
                with context as relay:
                    raw = await trial.case_runner.exercise(
                        binaries[arm], folder, case, relay
                    )
                row = trial.public_result(raw)
                row.update(
                    arm=arm, decision_wire_sha256=digest(folder / "decision-wire.json")
                )
                if args.live:
                    row["usage"] = trial.meter(
                        folder / "meter/wire.json", row["requests"]
                    )
                results.append(row)
                write_json(args.work / "results.json", results)
                print(f"Completed {len(results)}/6", flush=True)
            left, right = results[-2:]
            for field in (
                "fixture_sha256",
                "config_sha256",
                "question",
                "source",
                "current_text",
            ):
                if left[field] != right[field]:
                    raise ValueError(f"Different paired inputs for {case}: {field}")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--baseline", required=True, type=Path)
    parser.add_argument("--candidate", required=True, type=Path)
    parser.add_argument("--work", required=True, type=Path)
    parser.add_argument("--live", action="store_true")
    asyncio.run(run(parser.parse_args()))
