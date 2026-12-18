"""Compact and verify native arm records without changing any task files."""

import argparse
import json
from hashlib import sha256
from itertools import pairwise
from pathlib import Path

HERE = Path(__file__).resolve().parent
BASE = HERE.parent / "judgment-consistency-20261212"


def load(path):
    return json.loads(path.read_bytes())


def digest(path):
    return sha256(path.read_bytes()).hexdigest()


def encode(obj):
    return json.dumps(obj, ensure_ascii=False, separators=(",", ":")).encode()


def common(q, r):
    total = 0
    for a, b in zip(q["messages"], r["messages"]):
        if a != b:
            break
        total += len(encode(a))
    return total


def extract(root, os):
    data = load(root / "summary.json")
    programs = {row["build"]: row["binary"] for row in data}
    assert programs["baseline"] == load(BASE / (os + ".json"))["binaries"]["candidate"]
    cases = {}
    for f in root.glob("*/*/result.json"):
        row = load(f)
        assert row in data and row["binary"] == programs[row["build"]]
        folder = f.parent
        wire = load(folder / "wire.json")
        assert digest(folder / "wire.json") == row["wire"]
        assert row["bytes"] == [len(encode(q)) for q in wire]
        assert all(
            digest(folder / "completed-project" / k) == v
            for k, v in row["final"].items()
        )
        parent = [
            q for role, q in zip(row["roles"], wire, strict=True) if role == "main"
        ]
        info = []
        for q, expected in zip(parent, row["notes"], strict=True):
            notes = [m for m in q["messages"] if m.get("name") == "decision_sources"]
            assert (
                len(notes) == 1
                and notes[0]["role"] == "user"
                and json.loads(notes[0]["content"]) == expected
            )
            v = expected
            info.append(
                {
                    "bytes": len(notes[0]["content"].encode()),
                    "editing": "fs_write"
                    in [x["function"]["name"] for x in q.get("tools", [])],
                    "calls": v.get("call_id_by_path", {}),
                    "mentions": v.get("updated_file_mentions", []),
                    "version": next(
                        (
                            {
                                k: x[k]
                                for k in (
                                    "current_revision",
                                    "prior_revision",
                                    "status",
                                    "revision",
                                )
                                if k in x
                            }
                            for x in v.get("shared_source_versions", [])
                            if x["path"] == "records/release.txt"
                        ),
                        {},
                    ),
                    "quoted": "text" in v.get("comparison", {}),
                }
            )
        out = {
            k: x
            for k, x in row.items()
            if k not in ("binary", "build", "mode", "notes", "final")
        }
        out["parents"] = info
        out["prefix_bytes"] = [common(q, r) for q, r in pairwise(parent)]
        out["files"] = {
            k: v
            for k, v in row["final"].items()
            if k in ("records/handoff.md", "brief.md", "records/release.txt")
        }
        cases.setdefault(row["mode"], {})[row["build"]] = out
    assert len(data) == 2 * len(cases)
    return {"binaries": programs, "cases": cases}


def validate(data):
    cases = data["cases"]
    assert len(cases) == 18
    for mode, pair in cases.items():
        old, new = pair["baseline"], pair["candidate"]
        assert old["state"] == new["state"]
        assert not new["parents"][0]["calls"]
        assert all(0 < v["bytes"] <= 1536 for v in new["parents"])
        assert not any("revision" in v["version"] for v in new["parents"])
        if mode in ("reference", "context", "unknown"):
            assert old["controls"] == [False] and new["controls"] == [
                mode == "reference"
            ]
            if mode == "reference":
                assert set(new["submitted"]) == set(new["parents"][3]["calls"].values())
                assert len(new["submitted"]) == 3
        if mode in ("missing", "partial"):
            assert not any(x["calls"] for x in new["parents"])
        if mode == "missing":
            assert all("current_revision" not in x["version"] for x in new["parents"])
        if mode == "revision":
            v = new["parents"][-1]["version"]
            assert v["current_revision"] == new["files"]["records/release.txt"]
            assert (
                old["parents"][-1]["version"]["revision"]
                == v["prior_revision"]
                != v["current_revision"]
            )
        if mode in ("pair", "spare", "late-peer", "late-rule", "late-main"):
            assert new["corrected"] and len(new["reads"]) == 3
            assert new["parents"][3]["editing"]
            assert any(
                v["from"] == "records/handoff.md"
                and v["to"] == "brief.md"
                and 42 in v["lines"]
                for v in new["parents"][3]["mentions"]
            )
            if mode.startswith("late-"):
                assert new["delivery"] == "not_delivered"
            else:
                assert new["delivery"] == "delivered"
        if mode in ("spare", "readonly", "already"):
            assert "evidence_review" in new["roles"]
    identical = [
        m
        for m, pair in cases.items()
        if pair["baseline"]["roles"] == pair["candidate"]["roles"]
        and pair["baseline"]["reads"] == pair["candidate"]["reads"]
    ]
    results = {"matched_schedule": sorted(identical)}
    for build in ("baseline", "candidate"):
        rows = [p[build] for p in cases.values()]
        results[build] = {
            "requests": sum(len(v["roles"]) for v in rows),
            "children": sum(v["roles"].count("evidence_review") for v in rows),
            "request_bytes": sum(sum(v["bytes"]) for v in rows),
            "same_schedule_bytes": sum(
                sum(cases[m][build]["bytes"]) for m in identical
            ),
            "same_schedule_prefix": sum(
                sum(cases[m][build]["prefix_bytes"]) for m in identical
            ),
            "same_schedule_inputs": [
                sum(cases[m][build]["bytes"]) for m in sorted(identical)
            ],
        }
    return results


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--root", type=Path)
    parser.add_argument("--platform", choices=["windows", "ubuntu"])
    args = parser.parse_args()
    if args.root:
        assert args.platform
        packet = extract(args.root, args.platform)
        packet["results"] = validate(packet)
        with (HERE / (args.platform + ".json")).open(
            "x", encoding="utf8", newline="\n"
        ) as f:
            json.dump(packet, f, ensure_ascii=False, indent=2)
            f.write("\n")
    else:
        for os in ["windows", "ubuntu"]:
            packet = load(HERE / (os + ".json"))
            assert packet["results"] == validate(packet)
            print(os, packet["results"])
