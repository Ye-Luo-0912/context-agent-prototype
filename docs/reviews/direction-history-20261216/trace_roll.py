"""Offline reconstruction of the post-read requests and their native checkpoint counts."""

import argparse
from pathlib import Path
from directions import HERE, p, previous_audit


def collect(root):
    records = {}
    for row in p.load_json(HERE / "live.json")["sessions"]:
        f = root / row["tag"]
        events = previous_audit.load_native(f, "decision")[1]
        checkpoints = [e["turn_checkpoint"] for e in events if e["type"] == "model_started"][1:]
        wire = p.load_json(f / "requests.json")[1:]
        result = []
        for checkpoint, packet in zip(checkpoints, wire, strict=True):
            texts = [m.get("content") or "" for m in packet["messages"]]
            result.append({
                "compacted_exchanges": checkpoint["compacted_exchanges"],
                "receipt_count": checkpoint["receipt_count"],
                "restored_chars": sum(len(t) for t in texts if t.startswith("RESTORED TURN BODIES")),
                "old_code_marked_as_older_version": any("workspace_identity=older_version" in line
                   and 'path="archive/log-0.txt"' in line for t in texts for line in t.splitlines()),
            })
        records[row["tag"]] = result
    return records


def check(records):
    trial = p.load_json(HERE / "live.json")
    assert {s["tag"] for s in trial["sessions"]} == set(records)
    for row in trial["sessions"]:
        steps = records[row["tag"]]
        assert len(steps) == len(row["projections"])
        if row["changed"] and row["projections"][0]["previous_code_visible"]:
            assert steps[0]["old_code_marked_as_older_version"]
        full = {a["path"] for a in row["actions"] if a["decision"] == 1 and a.get("archive_read")}
        print(row["tag"], len(full), steps[1]["compacted_exchanges"], steps[1]["restored_chars"],
              row["projections"][1]["full_shared_text"], row["readback"])


if __name__ == "__main__":
    if not __debug__:
        raise ValueError("enable assertions")
    cli = argparse.ArgumentParser()
    cli.add_argument("--root", type=Path)
    root = cli.parse_args().root
    results = collect(root) if root else p.load_json(HERE / "windows_roll.json")
    check(results)
    if root:
        p.write_json(HERE / "windows_roll.json", results)
