"""Compare two native builds on the original unmodified two-shift driver."""

import argparse
import asyncio
import secrets
import sys
from contextlib import nullcontext
from pathlib import Path
from unittest.mock import patch

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent / "handoff-revalidation-20261212"))
from replay import ORIGINAL, load_driver

OPTIONS = {
    "FOCUS_AGENT_HANDOFF_RESERVE": "1",
    "FOCUS_AGENT_REPLY_SEARCH_REFRESH": "1",
    "FOCUS_AGENT_REPLY_SOURCE_REFRESH": "1",
}


async def main(args):
    trial, _ = load_driver(args.frozen)
    binaries = {
        "baseline": args.baseline.resolve(strict=True),
        "candidate": args.candidate.resolve(strict=True),
    }
    hashes = {k: trial.digest(v) for k, v in binaries.items()}
    registered = trial.load(HERE / "native.json")["platforms"]
    previous = trial.load(
        HERE.parent / "handoff-revalidation-20261212/write-replay.json"
    )["platforms"]
    if not any(
        row["binary_sha256"] == hashes
        and previous[host]["binary_sha256"] == hashes["baseline"]
        for host, row in registered.items()
    ):
        raise ValueError("The binary pair did not pass native admission.")
    work = args.work.resolve()
    work.mkdir(parents=True, exist_ok=False)
    schedule = [
        {"case": case, "arm": label, "slot": secrets.token_hex(6)}
        for case, order in trial.SCHEDULE
        for label in order
    ]
    trial.write_json(
        work / "manifest.json",
        {
            "live": args.live,
            "model": trial.UPSTREAM_MODEL if args.live else "scripted",
            "binary_sha256": hashes,
            "schedule": schedule,
            "driver_sha256": ORIGINAL["trial.py"],
            "runner_sha256": trial.digest(Path(__file__)),
            "common_options": OPTIONS,
            "paid_primers": 0,
            "temperature": 0,
            "requests_per_arm": trial.LIMIT,
            "window": trial.CONTEXT_WINDOW,
            "input_tokens_per_arm": trial.LIVE_INPUT,
            "output_cap": trial.OUTPUT_CAP,
        },
    )
    configure = trial.configure

    def profile_with_rechecks(profile, limit):
        configure(profile, limit)
        config = trial.load(profile)
        config["environment"].update(OPTIONS)
        trial.write_json(profile, config)

    completed = []
    with (
        patch.object(trial, "configure", profile_with_rechecks),
        trial.scoped_key(work) if args.live else nullcontext() as key,
    ):
        for entry in schedule:
            folder = work / entry["slot"]
            row = await trial.arm(
                binaries[entry["arm"]],
                folder,
                entry["case"],
                key,
                "origin-" + entry["slot"],
            )
            completed.append(
                {
                    **entry,
                    **{
                        k: row[k]
                        for k in (
                            "fixture_sha256",
                            "mutated_sources_sha256",
                            "config_sha256",
                            "wire_sha256",
                        )
                    },
                }
            )
            trial.write_json(work / "completed.json", completed)
            if len(completed) % 2 == 0:
                left, right = completed[-2:]
                assert all(
                    left[k] == right[k]
                    for k in (
                        "case",
                        "config_sha256",
                        "fixture_sha256",
                        "mutated_sources_sha256",
                    )
                )
            print(f"Settled {len(completed)}/4 two-shift arms", flush=True)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("frozen", "work", "baseline", "candidate"):
        parser.add_argument("--" + name, type=Path, required=True)
    parser.add_argument("--live", action="store_true")
    asyncio.run(main(parser.parse_args()))
