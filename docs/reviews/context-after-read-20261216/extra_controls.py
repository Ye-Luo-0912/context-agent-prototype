"""Additional local controls on the revised executable only."""
import argparse
import asyncio
from pathlib import Path
from unittest.mock import patch

import importlib.util
from after_read import HERE, PREVIOUS, configure, p


def load_case(name, file):
    spec = importlib.util.spec_from_file_location(name, file)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


local = load_case("after_read_controls", HERE / "controls.py")
changes = load_case("source_changes", PREVIOUS / "changes.py")
ON, READS, FILES, simulate, view = local.ON, local.READS, local.FILES, local.simulate, local.view


async def run(binary, root):
    root.mkdir()
    with patch.object(changes, "configuration", lambda _: configure((*ON, "CONTEXT_CHOICES"))):
        before, during = [await changes.probe(binary, root / stage, stage) for stage in ("before", "during")]
    assert before["other_version_visible"] and before["changed_source_text"]
    assert not during["published"] and during["failures"]
    sibling = await simulate(binary, root / "one-batch", [READS[0], READS[1]], ON,
                             extra={1: [*READS[2:], view(FILES[0], background=[FILES[-1]])]})
    # A sibling cannot be selected in the same batch. Try the same
    # investigation again with a view containing only the earlier result.
    assert not sibling["view_actions"][0]["ok"]
    accepted = await simulate(binary, root / "prior", [READS[0], READS[1]], ON,
                              extra={1: [*READS[2:], view(FILES[0])]})
    assert accepted["view_actions"][0]["ok"] and FILES[0] in accepted["packets"][2]["full"]
    assert accepted["read_paths"] == FILES
    p.write_json(root / "extra.json", {"binary": p.digest(binary), "before": before, "during": during,
                                      "denied": sibling, "accepted": accepted})
    print("same-batch and prior-window controls passed")


if __name__ == "__main__":
    if not __debug__:
        raise ValueError("enable assertions")
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", type=Path, required=True)
    parser.add_argument("--work", type=Path, required=True)
    args = parser.parse_args()
    asyncio.run(run(args.binary.resolve(strict=True), args.work.resolve()))
