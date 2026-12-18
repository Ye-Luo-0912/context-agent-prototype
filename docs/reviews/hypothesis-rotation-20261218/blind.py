"""Show only case and original public text. Keep the random mapping outside the repo."""
import argparse
from pathlib import Path
import secrets

import remaining as ext
import rotation as rot
from pairs import CASES


def blind(root):
    actual = root / "pairs"
    items = []
    for case, arm in CASES:
        name = case+"-"+arm
        packet = rot.p.load_json(actual/name/"record.json")
        assert len(packet["records"]) == 13
        last = packet["records"][-1]
        rot.check_turn(actual, name, last)
        items.append((case, name, last["answer"][0]))
    secrets.SystemRandom().shuffle(items)
    labels = {f"R{j}": name for j, (_, name, _) in enumerate(items, 1)}
    dest = rot.HERE / "blind.json"
    assert not dest.exists() and not (actual/"map.json").exists()
    rot.p.write_json(actual/"map.json", labels)
    rot.p.write_json(dest, [dict(label=key, case=case, text=text)
                           for key, (case, _, text) in zip(labels, items, strict=True)])


if __name__ == "__main__":
    cli = argparse.ArgumentParser()
    cli.add_argument("--work", type=Path, required=True)
    blind(cli.parse_args().work)
