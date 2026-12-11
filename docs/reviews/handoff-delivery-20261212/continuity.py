"""Collect all original continuity probes, including short paths without a second draft."""

import argparse
import asyncio
import json
import sys
from pathlib import Path

sys.path.insert(0, str(Path.cwd() / "scripts"))
import review_continuity_native as old


async def run(args):
    results = []
    for scenario in old.SCENARIOS:
        for cap in (24200, 25200, 70000):
            for build in ("baseline", "candidate"):
                out = args.work / scenario / f"{build}-{cap}"
                row = {"scenario": scenario, "cap": cap, "build": build}
                try:
                    record = await old.exercise(
                        getattr(args, build).resolve(), out, cap, scenario
                    )
                    row["full_pass"] = all(
                        [
                            record["roles"]
                            == ["main", "main", "reviewer", "main", "main"],
                            len(record["reads"]) == 1,
                            record["final_review_file"],
                            not record["repacks"],
                            record["final_review_prefix"]["same_settings"],
                            record["prefix_includes_verification"],
                            record["handoff_gap"]
                            == record["final_review_gap"]
                            == record["expected_gap"],
                            record["correct_answer_with_gap"],
                            cap != 24200 or record["handoff_partial"],
                            cap != 70000 or not record["handoff_partial"],
                        ]
                    )
                    row["final_review_gap"] = record["final_review_gap"]
                except (AssertionError, ValueError) as e:
                    row.update(
                        full_pass=False, failure=type(e).__name__ + ": " + str(e)[:175]
                    )
                events = [
                    r["event"]["event"]
                    for r in map(
                        json.loads, (out / "native.jsonl").read_bytes().splitlines()
                    )
                    if r["kind"] == "event"
                ]
                row["roles"] = [e["role"] for e in events if e["type"] == "model_used"]
                row["stop"] = [
                    e["reason"]
                    for e in events
                    if e["type"] == "autonomous_execution_stopped"
                ]
                row["answers"] = [
                    e["content"] for e in events if e["type"] == "assistant_message"
                ]
                row["mentions_gap"] = any(
                    old.SCENARIOS[scenario][1] in s for s in row["answers"]
                )
                row["reservations"] = [
                    a["input_tokens_reservation"]
                    for a in json.loads((out / "wire.json").read_bytes())["attempts"]
                ]
                results.append(row)
                print(scenario, cap, build, row["full_pass"], row["stop"], flush=True)
                (args.work / "continuity.json").write_text(
                    json.dumps(results, indent=2) + "\n", encoding="utf8"
                )
    assert len(results) == 12


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    for key in ("baseline", "candidate", "work"):
        p.add_argument("--" + key, type=Path, required=True)
    asyncio.run(run(p.parse_args()))
