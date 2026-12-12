"""Compare actual local parent request growth and the two versions' receipts."""

import argparse
import json
from hashlib import sha256
from itertools import pairwise
from pathlib import Path

HERE = Path(__file__).resolve().parent
PREV = HERE.parent / "decision-value-20261212"


def encode(value):
    return json.dumps(value, ensure_ascii=False, separators=(",", ":")).encode()


def digest(path):
    return sha256(path.read_bytes()).hexdigest()


def load(path):
    return json.loads(path.read_bytes())


def prefix(prev, next_req):
    same = 0
    for a, b in zip(prev["messages"], next_req["messages"]):
        if a != b:
            break
        same += len(encode(a))
    return same


def extract(root, platform):
    rows = load(root / "summary.json")
    binaries = {r["build"]: r["binary"] for r in rows}
    assert (
        binaries["baseline"]
        == load(PREV / "replay.json")["platforms"][platform]["replay"][1]["binary"]
    )
    cases = {}
    for file in sorted(root.glob("*/*/result.json")):
        source = load(file)
        assert source in rows
        parent = file.parent
        wire = load(parent / "wire.json")
        assert source["wire"] == digest(parent / "wire.json")
        assert source["request_bytes"] == [len(encode(q)) for q in wire]
        assert (
            digest(parent / "completed-project/records/handoff.md") == source["final"]
        )
        mains = [
            q for q, role in zip(wire, source["roles"], strict=True) if role == "main"
        ]
        scopes = []
        for message in (
            m
            for q in mains
            for m in q["messages"]
            if m.get("name") == "decision_sources"
        ):
            assert message["role"] == "user"
            views = json.loads(message["content"])
            pair = views.get("comparison")
            scopes.append(
                {
                    "bytes": len(message["content"].encode()),
                    "remaining": views.get("handoff", {}).get(
                        "tool_rounds_including_current"
                    ),
                    "comparison": pair,
                    "link": views.get("changed_source_reference"),
                }
            )
        assert scopes == source["observations"]
        record = {
            k: v
            for k, v in source.items()
            if k not in ("mode", "build", "binary", "case")
        }
        record["parent_prefix_bytes"] = [prefix(a, b) for a, b in pairwise(mains)]
        record["observations"] = [
            {
                **o,
                "comparison": None
                if not c
                else {
                    **{k: v for k, v in c.items() if k != "text"},
                    "text_sha256": sha256(c["text"].encode()).hexdigest(),
                },
            }
            for o in scopes
            for c in [o.get("comparison")]
        ]
        cases.setdefault(source["mode"], {})[source["build"]] = record
    assert len(cases) * 2 == len(rows) == 36
    return {"binaries": binaries, "cases": cases}


def validate(data):
    assert len(data["cases"]) == 18
    expected = {
        row["case"]: row["initial_files"]["records/release.txt"]
        for row in load(PREV / "outcomes.json")
    }
    totals = {}
    for build in ("baseline", "candidate"):
        rows = [pair[build] for pair in data["cases"].values()]
        totals[build] = {
            "requests": sum(len(x["roles"]) for x in rows),
            "children": sum(x["roles"].count("evidence_review") for x in rows),
            "request_bytes": sum(sum(x["request_bytes"]) for x in rows),
            "observation_bytes": sum(
                o["bytes"] for x in rows for o in x["observations"]
            ),
            "automatic_reads": sum(len(x["readbacks"]) for x in rows),
            "prefix_bytes": sum(sum(x["parent_prefix_bytes"]) for x in rows),
        }
    for mode, pair in data["cases"].items():
        old, new = pair["baseline"], pair["candidate"]
        assert old["state"] == new["state"] and old["roles"] == new["roles"]
        assert old["final"] == new["final"]
        assert all(not o["comparison"] for o in old["observations"])
        assert all(o["bytes"] <= 1536 for o in new["observations"])
        case = {
            "hold": "threshold",
            "spare": "synchronize",
            "exception": "synchronize",
            "invalid": "synchronize",
        }.get(mode, "regular")
        for view in new["observations"]:
            if cmp := view.get("comparison"):
                assert cmp["text_sha256"] == expected[case] and cmp["opening_line"] == 4
                assert (
                    cmp["current_record"] == "records/release.txt"
                    and cmp["task_document"] == "records/handoff.md"
                )
        if mode in ("correct", "late", "late-source", "revert"):
            assert len(old["readbacks"]) == 1 and len(new["readbacks"]) == 2
            assert (
                3 in new["readbacks"][0]["visible"]
                and 4 in new["readbacks"][1]["visible"]
            )
            assert new["observations"][2]["comparison"][
                "same_first_sentence_as_before_edit"
            ]
        if mode == "correct":
            assert not old["delivered"] and new["delivered"]
            assert new["readbacks"][1]["version"] == new["final"]
            assert not new["observations"][3]["comparison"][
                "same_first_sentence_as_before_edit"
            ]
        else:
            assert old["delivered"] == new["delivered"]
        if mode.startswith("late"):
            assert not new["delivered"]
        if mode == "exact":
            assert new["observations"][-1]["remaining"] == 0
            assert new["observations"][-1]["comparison"][
                "same_first_sentence_as_before_edit"
            ]
        if mode == "spare":
            assert new["observations"][1]["link"]["document_outside_review"]
        if mode in ("exception", "invalid"):
            assert "document_outside_review" not in new["observations"][1]["link"]
    return totals


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--root", type=Path)
    p.add_argument("--platform", choices=["windows", "ubuntu"])
    options = p.parse_args()
    if options.root:
        assert options.platform
        packet = extract(options.root, options.platform)
        packet["totals"] = validate(packet)
        with (HERE / (options.platform + ".json")).open(
            "x", encoding="utf8", newline="\n"
        ) as f:
            json.dump(packet, f, ensure_ascii=False, indent=2)
            f.write("\n")
    else:
        checks = load(HERE / "checks.json")
        for name in ["windows", "ubuntu"]:
            packet = load(HERE / (name + ".json"))
            assert packet["totals"] == validate(packet)
            old, new = checks["platforms"][name]["hold_control"]
            assert old["state"] == new["state"] and old["final"] == new["final"]
            assert old["delivered"] and new["delivered"]
            assert (
                old["binary"] == packet["binaries"]["baseline"]
                and new["binary"] == packet["binaries"]["candidate"]
            )
            assert new["observations"][-1]["comparison"][
                "same_first_sentence_as_before_edit"
            ]
            assert new["observations"][1]["link"]["document_outside_review"]
            print(name, packet["totals"])
