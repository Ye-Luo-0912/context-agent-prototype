"""Replay the two P1-recorded puts under their own fresh, local task identities."""

import argparse
import asyncio
import hashlib
import json
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parents[2] / "scripts"))
from note_rewrite_comparison_native import exercise
from product_trial import digest, write_json


def recorded_put(source, prior):
    facts = prior["files"]
    journal = source / facts["native_journal"]
    assert digest(journal) == facts["native_journal_sha256"]
    checkpoint = next(
        (source / "state").glob("*/history/checkpoints/" + facts["checkpoint_artifact"])
    )
    header, body = checkpoint.read_bytes().split(b"\n", 1)
    assert hashlib.sha256(body).hexdigest() == facts["checkpoint_payload_sha256"]
    assert len(body) == json.loads(header)["payload_bytes"]
    snapshot = json.loads(body)
    assert snapshot["event_cover_seq"] == prior["review_and_checkpoint_event_sequence"]
    operation = prior["intervening_operation"]
    for line in journal.read_bytes().splitlines():
        row = json.loads(line)
        if (
            row.get("kind") == "event"
            and row["event"]["seq"] == operation["tool_started_event"]
        ):
            event = row["event"]["event"]
            call = event["call"]
            assert (
                event["type"] == "tool_started" and call["id"] == operation["call_id"]
            )
            args = call["arguments"]
            assert (
                args["text"] == operation["result_text"]
                and args["expected_revision"] == 3
            )
            return args
    raise ValueError("Recorded revision not found")


async def main(args):
    args.work.mkdir(parents=True, exist_ok=False)
    original = json.loads(
        (HERE.parent / "natural-note-live-20261212/continuity.json").read_bytes()
    )["cases"]
    rows = {}
    for case, keep in [("cold-change-candidate", False), ("cold-keep-candidate", True)]:
        old = original[case]
        put = recorded_put(args.original / case, old)
        arms = {}
        for arm, reader in [("baseline", args.baseline), ("candidate", args.candidate)]:
            views = await exercise(
                reader.resolve(),
                args.baseline.resolve(),
                args.work / case / arm,
                keep,
                arm == "candidate",
                recorded_put=put,
            )
            arms[arm] = {
                "just_after_prior_binary_wrote": views["revise"][-1],
                "reader_first_packet": views["reopen"][0],
            }
        rows[case] = {
            "recorded_put": put,
            "original_checkpoint_payload_sha256": old["files"][
                "checkpoint_payload_sha256"
            ],
            "arms": arms,
        }
    write_json(args.work / "summary.json", rows)


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--original", type=Path, required=True)
    p.add_argument("--work", type=Path, required=True)
    p.add_argument("--baseline", type=Path, required=True)
    p.add_argument("--candidate", type=Path, required=True)
    asyncio.run(main(p.parse_args()))
