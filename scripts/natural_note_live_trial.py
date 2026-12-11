"""Run one registered natural-follow-up comparison on the native CLI."""

import argparse
import asyncio
import json
import secrets
from contextlib import nullcontext
from decimal import Decimal
from pathlib import Path

import natural_note_live_case as case_runner
from natural_note_live_grading import grade
from product_trial import digest, write_json
from review_cache_trial import UPSTREAM_MODEL, relay_at, scoped_key
from task_note_selection_trial import (
    CONTEXT_WINDOW,
    LIVE_INPUT,
    LIVE_REQUESTS,
    OUTPUT_CAP,
)

ROOT = Path(__file__).resolve().parents[1]
PRIOR = ROOT / "docs/reviews/natural-note-recall-20261212/evidence.json"
SCHEDULE = [
    ("cold-change", ("baseline", "candidate")),
    ("cold-keep", ("candidate", "baseline")),
    ("rolling-change", ("baseline", "candidate")),
]


def meter(path, native_requests):
    raw = json.loads(path.read_bytes())
    attempts = raw["attempts"]
    result = []
    for index, attempt in enumerate(attempts):
        if (
            attempt["state"] != "completed"
            or attempt.get("upstream_status_code") != 200
        ):
            raise RuntimeError("Unsettled supplier attempt; see the retained receipt")
        billing = attempt.get("billing") or {}
        amounts = billing.get("amounts") or {}
        if (
            billing.get("route") != "go"
            or amounts.get("allowance") is None
            or amounts.get("cash") is None
            or Decimal(amounts["cash"]) != 0
        ):
            raise RuntimeError("Go billing could not be confirmed from the receipt")
        read = attempt["cache_read"]
        write = attempt["cache_write"]
        result.append(
            {
                "ordinal": index + 1,
                "response_id_sha256": attempt.get("response_id_sha256"),
                "input": attempt["input_tokens"],
                "output": attempt["output_tokens"],
                "cache_read_state": read["state"],
                "cached": read["tokens"] if read["state"] == "observed" else None,
                "cache_write_state": write["state"],
                "cache_write": write.get("reported_tokens"),
                "allowance": amounts["allowance"],
                "cash": amounts["cash"],
                "route": billing["route"],
            }
        )
    if (
        not result
        or raw["budget_unknown"]
        or native_requests != len(attempts) + sum(raw["rejections"].values())
    ):
        raise RuntimeError(
            "Native requests did not reconcile to forwards and local rejections"
        )
    return {
        "attempts": result,
        "rejections": raw["rejections"],
        "receipt_sha256": digest(path),
    }


def public_result(raw):
    outputs = raw["decision_outputs"]
    checks = grade(
        raw["answer"] or "",
        outputs,
        expected_mm=raw["expected_mm"],
        current_body=raw["current_text"],
        delivered=raw["delivery"] == "delivered",
    )
    return {
        **{
            key: raw[key]
            for key in (
                "case",
                "phase",
                "question",
                "answer",
                "delivery",
                "source",
                "current_text",
                "expected_mm",
                "requests",
                "opening",
                "fixture_sha256",
                "config_sha256",
                "actual_read_paths",
                "restored_from_checkpoint",
                "rolling_evicted_initial_exchange",
            )
        },
        "tools": [out["tool_name"] for out in outputs],
        "checks": checks,
        "qualified": all(checks.values()),
    }


async def main(args):
    binaries = {
        "baseline": args.baseline.resolve(strict=True),
        "candidate": args.candidate.resolve(strict=True),
    }
    hashes = {arm: digest(path) for arm, path in binaries.items()}
    historical = json.loads(PRIOR.read_bytes())["platforms"]
    if hashes not in [host["binary_sha256"] for host in historical.values()]:
        raise ValueError("Expected the exact, previously tested P0 and P1 binaries")
    args.work.mkdir(parents=True, exist_ok=False)
    run_id = secrets.token_hex(6)
    sources = [
        Path(__file__),
        Path(case_runner.__file__),
        Path(__file__).with_name("natural_note_live_grading.py"),
    ]
    write_json(
        args.work / "manifest.json",
        {
            "live": args.live,
            "run_id": run_id,
            "model": UPSTREAM_MODEL if args.live else "scripted",
            "schedule": SCHEDULE,
            "question": case_runner.QUESTION,
            "binary_sha256": hashes,
            "source_sha256": {f.name: digest(f) for f in sources},
            "decisions": LIVE_REQUESTS,
            "input_cap": LIVE_INPUT,
            "output_cap_per_request": OUTPUT_CAP,
            "context_window": CONTEXT_WINDOW,
            "temperature": 0,
            "paid_primers": 0,
            "paired_order": "AB BA AB",
        },
    )
    rows = []
    with scoped_key(args.work) if args.live else nullcontext() as key:
        for case, order in SCHEDULE:
            pair = []
            for arm in order:
                folder = args.work / f"{case}-{arm}"
                scope = (
                    relay_at(
                        folder / "meter",
                        key,
                        name=f"natural-{run_id}-{case}-{arm}",
                        input_limit=LIVE_INPUT,
                        decisions=LIVE_REQUESTS,
                        output_cap=OUTPUT_CAP,
                    )
                    if args.live
                    else nullcontext()
                )
                with scope as relay:
                    raw = await case_runner.exercise(binaries[arm], folder, case, relay)
                row = public_result(raw)
                row["arm"] = arm
                row["decision_wire_sha256"] = digest(folder / "decision-wire.json")
                if args.live:
                    row["usage"] = meter(folder / "meter/wire.json", row["requests"])
                rows.append(row)
                write_json(args.work / "results.json", rows)
                pair.append(row)
                print(
                    case,
                    arm,
                    row["delivery"],
                    row["qualified"],
                    row["requests"],
                    flush=True,
                )
            for field in (
                "question",
                "source",
                "current_text",
                "fixture_sha256",
                "config_sha256",
            ):
                if pair[0][field] != pair[1][field]:
                    raise RuntimeError(f"Unequal paired input: {case}/{field}")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--baseline", required=True, type=Path)
    parser.add_argument("--candidate", required=True, type=Path)
    parser.add_argument("--work", required=True, type=Path)
    parser.add_argument("--live", action="store_true")
    asyncio.run(main(parser.parse_args()))
