"""Check the original terminal-reply probes and the new native matrix without a supplier."""

import argparse
import asyncio
import json
from pathlib import Path

from replay import load_driver


async def main(args):
    trial, _ = load_driver(args.frozen)
    if (
        trial.digest(args.frozen / "final_round.py")
        != "a7faf977c19ad7718e72318705be4fd6bc832aa7aeab6ef081103e7d816728ea"
    ):
        raise ValueError("Expected the frozen terminal-response probe")
    import final_round

    args.output.mkdir(parents=True, exist_ok=False)
    matrix = json.loads((args.matrix / "summary.json").read_bytes())
    controls = {r["case"]: r for r in matrix["controls"]}
    rows = {}
    for arm, binary in (("baseline", args.baseline), ("candidate", args.candidate)):
        assert trial.digest(binary) == matrix[arm]
        rows[arm] = {}
        for mode in ("generic", "named", "history", "stable", "headroom"):
            result = await final_round.probe(
                binary.resolve(), args.output / arm / mode, "finding", mode
            )
            expected = (
                mode in ("history", "stable", "headroom")
                or arm == "baseline"
                and mode == "generic"
            )
            assert (result["delivery"] == "delivered") == expected, result
            rows[arm][mode] = result
    for arm, entries in [("controls", matrix["controls"]), ("cases", matrix["cases"])]:
        for row in entries:
            binary = "baseline" if arm == "controls" else "candidate"
            folder = args.matrix / binary / row["case"]
            assert trial.digest(folder / "wire.json") == row["wire_sha256"]
            if row["case"] in controls:
                assert row["opening_status"] == controls[row["case"]]["opening_status"]
    assert len(controls) == 14 and len(matrix["cases"]) == 18
    assert not any(r["stale_delivery"] for r in matrix["cases"])
    trial.write_json(
        args.output / "verified.json", {"original_probe": rows, "native": matrix}
    )


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    for key in ("frozen", "matrix", "baseline", "candidate", "output"):
        p.add_argument("--" + key, type=Path, required=True)
    asyncio.run(main(p.parse_args()))
