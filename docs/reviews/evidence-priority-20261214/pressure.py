"""Offline cold-start test with more named judgments than available claim slots."""

import argparse
import asyncio
from pathlib import Path
from unittest.mock import patch

from experiment import CASES, enabled, notes, p


class Crowded(notes.Case):
    @property
    def goal(self):
        return (
            "Revisit tenant-balance, rounding, display, week-format and archive-label. "
            "Which earlier decisions need another look, and why?"
        )


async def main(args):
    if not __debug__:
        raise RuntimeError("enable assertions")
    root = args.work.resolve()
    root.mkdir()
    case = Crowded(**vars(CASES["invoice"]))
    summary = {}
    with patch.object(notes, "configure", enabled):
        for arm in ("before", "after", "followup"):
            binary = getattr(args, arm).resolve(strict=True)
            row, wire = await notes.exercise(binary, root / arm, case)
            q = wire[0]
            view = notes.wire_view(q, case)
            assert row["delivery"] == "delivered"
            summary[arm] = {
                "binary": p.digest(binary),
                "opening": view,
                "turns": len(wire),
            }
            p.write_json(root / "summary.json", summary)
            print(arm, view["note_ids"], view["target_status"], flush=True)
            if arm != "before":
                assert view["target_claim"] == case.earlier
                assert view["target_status"] == "source_changed"
                assert view["note_ids"][0] == case.target
                assert len(view["note_ids"]) <= 4
            if arm == "followup":
                assert view["observation_status"] == "sources_unchanged"
                assert view["example_in_request"]
                assert view["note_ids"][1] == notes.NOTE


if __name__ == "__main__":
    a = argparse.ArgumentParser()
    for param in ("before", "after", "followup", "work"):
        a.add_argument("--" + param, type=Path, required=True)
    asyncio.run(main(a.parse_args()))
