"""Replay the synthetic meter CLI acceptance cases without a model or gateway."""

import argparse
import json
import os
from pathlib import Path
import random
import subprocess
import sys


def cases(retractions):
    if retractions:
        public = [
            [("x", 61, "accepted"), ("x", 0, "retracted")],
            [("x", 61, "accepted"), ("x", 0, "retracted"), ("x", 121, "accepted")],
            [("x", 0, "retracted"), ("x", 30, "accepted")],
            [("x", 61, "accepted"), ("y", 61, "accepted"), ("x", 0, "retracted")],
            [("x", 121, "accepted"), ("x", 0, "rejected")],
        ]
        rng = random.Random(77133)
        min_rows, max_rows, job_count, seconds_limit = 2, 18, 5, 365
        states = ["accepted", "accepted", "retracted", "rejected", " accepted "]
    else:
        public = [
            [],
            [("a", 60, "accepted")],
            [("a", 21, "accepted"), ("b", 22, "accepted")],
            [("a", 60, "accepted"), ("a", 75, "accepted")],
            [("a", 60, " accepted ")],
            [("a", 10, "rejected"), ("a", 65, "accepted"), ("b", 121, "accepted")],
        ]
        rng = random.Random(6681991)
        min_rows, max_rows, job_count, seconds_limit = 1, 16, 6, 362
        states = ["accepted", "accepted", "rejected", " accepted "]
    yield from public
    for _ in range(40):
        yield [
            (str(rng.randrange(job_count)), rng.randrange(1, seconds_limit), rng.choice(states))
            for _ in range(rng.randrange(min_rows, max_rows))
        ]


def expected_minutes(rows, retractions):
    total = 0
    for job in {row[0] for row in rows}:
        history = [(seconds, state) for name, seconds, state in rows if name == job]
        last_retraction = max(
            (i for i, (_, state) in enumerate(history) if retractions and state == "retracted"),
            default=-1,
        )
        for seconds, state in history[last_retraction + 1 :]:
            if state == "accepted":
                minutes, remainder = divmod(seconds, 60)
                total += minutes + bool(remainder)
                break
    return total


def grade(program, retractions=False):
    failed = []
    total = 0
    env = {k: v for k, v in os.environ.items() if k.upper() in {"SYSTEMROOT", "WINDIR", "TMP", "TEMP"}}
    for total, rows in enumerate(cases(retractions), start=1):
        wire = []
        for job, seconds, state in rows:
            entry = {"id": job, "state": state}
            if not (retractions and state == "retracted"):
                entry["seconds"] = seconds
            wire.append(entry)
        try:
            run = subprocess.run(
                [sys.executable, "-I", "-S", "-B", str(program)],
                input=json.dumps(wire), text=True, capture_output=True,
                cwd=program.parent, env=env, timeout=5,
            )
            if run.returncode == 0 and run.stdout.strip() == str(expected_minutes(rows, retractions)):
                continue
        except subprocess.TimeoutExpired:
            pass
        failed.append(total)
    return {"passed": total - len(failed), "total": total, "failed_cases": failed}


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("program", type=Path)
    parser.add_argument("--retractions", action="store_true")
    args = parser.parse_args()
    result = grade(args.program.resolve(strict=True), args.retractions)
    print(json.dumps(result))
    sys.exit(int(bool(result["failed_cases"])))
