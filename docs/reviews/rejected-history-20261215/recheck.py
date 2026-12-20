"""Offline only. Recheck the final ordering-based projection with the original fixtures."""

import argparse
import asyncio
from pathlib import Path
from unittest.mock import patch

import compare
from integrity import check_packet


async def main(binary, work):
    args = argparse.Namespace(binary=binary, work=work, live=None)
    with patch.object(compare, "check_packet", check_packet):
        await compare.run(args)
    sessions = compare.p.load_json(work / "manifest.json")["sessions"]
    for s in sessions:
        if s["mode"] == "C":
            obs = compare.p.load_json(work / s["tag"] / "observations.json")
            assert obs["packets"][0]["ordered_refs"] == 1


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", type=Path, required=True)
    parser.add_argument("--work", type=Path, required=True)
    parsed = parser.parse_args()
    asyncio.run(main(parsed.binary, parsed.work))
