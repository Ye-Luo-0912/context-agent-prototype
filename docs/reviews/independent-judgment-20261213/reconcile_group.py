"""No live calls. Match already settled usage and audit evidence at each decision boundary."""

import argparse
import hashlib
import json
import subprocess
import sys
from collections import defaultdict
from pathlib import Path

from judgment import (
    ARCHIVE,
    HERE,
    INPUT_LIMIT,
    ORDER,
    OUTPUT,
    QUESTION,
    UPSTREAM_MODEL,
    child,
    digest,
    fixture,
    harness,
    load_json,
    prior_draft,
    verify_child,
    versions,
    write_json,
)

sys.path.insert(0, str(HERE.parent / "natural-note-live-20261212"))
import reconcile as bill


def snapshot(value):
    return hashlib.sha256(
        json.dumps(value, sort_keys=True, ensure_ascii=False).encode()
    ).hexdigest()


def analysis(root):
    manifest = load_json(root / "manifest.json")
    pins = manifest["pins"]
    assert not manifest["dry"] and pins["model"] == UPSTREAM_MODEL
    assert pins["runner"] == digest(HERE / "judgment.py") and pins["driver"] == digest(
        Path(harness.__file__)
    )
    assert pins["cold"] == digest(Path(harness.native.__file__))
    assert [(e["case"], e["mode"]) for e in manifest["schedule"]] == ORDER
    assert load_json(root / "masked.json") == load_json(HERE / "masked.json")
    assert load_json(root / "children.json") == load_json(HERE / "children.json")
    masks = {o["id"]: o for o in load_json(root / "masked.json")}
    reviews = {c["id"]: c for c in load_json(root / "children.json")}
    scores = load_json(HERE / "ratings.json")
    assert set(masks) == set(scores["deliveries"]) and len(masks) == len(ORDER)
    assert set(reviews) == set(scores["reviews"])
    adm = load_json(root / "admission.json")
    retired = load_json(root / "retirement.json")
    assert retired["scope"] == adm["scope"] and retired["revoked"]
    raw = subprocess.run(
        ["magpie", "usage", "--csv", "--last", "3h"],
        capture_output=True,
        check=True,
        timeout=90,
    ).stdout
    supplier = bill.supplier_rows(raw, adm["scope"])
    traces = {}
    groups = defaultdict(list)
    arms = defaultdict(list)
    paid_child = defaultdict(list)
    sources = {}
    for entry in manifest["schedule"]:
        name, mode, marker, rid = (
            entry["case"],
            entry["mode"],
            entry["id"],
            entry["rid"],
        )
        f = root / entry["slot"]
        files, batches, seed = fixture(name)
        first = len(batches)
        record = load_json(f / "result.json")
        assert (
            record["versions"] == pins["fixtures"][name] == versions(files)
            and seed == record["draft"]
        )
        assert versions({"proposed": seed or ""}) == pins["drafts"][name]
        wire = load_json(f / "wire.json")
        used = record["usage"]
        final = masks[marker]
        assert final["case"] == name
        assert final["dispatch"] == (f / "project" / OUTPUT).read_bytes().decode()
        assert final["desk"] == (f / "project" / ARCHIVE).read_bytes().decode()
        assert len(wire) == len(used) <= 6
        admitted = load_json(f / "admitted.json")
        receipt = load_json(f / "meter/wire.json")
        assert (
            receipt["relay_closed"]
            and not receipt["budget_unknown"]
            and not receipt["active_calls"]
        )
        assert not receipt["rejections"] and admitted == list(range(first, len(wire)))
        trace = []
        prev = None
        positions = []
        handoff = []
        for i, a in zip(admitted, receipt["attempts"], strict=True):
            q = wire[i]
            is_child = child(q)
            assert q["temperature"] == 0 and q["max_tokens"] == (
                512 if is_child else 2048
            )
            assert used[i]["role"] == ("evidence_review" if is_child else "main")
            if is_child:
                positions.append(i)
                draft = prior_draft(wire[i + 1], seed)
                value = verify_child(q, mode, files, draft)
                fingerprint = snapshot(value)
                assert fingerprint == sources.setdefault(name, fingerprint)
                assert reviews[rid]["case"] == name and load_json(
                    f / "reviews.json"
                ) == [reviews[rid]["review"]]
            else:
                assert any(
                    m["content"] == QUESTION
                    for m in q["messages"]
                    if m["role"] == "user"
                )
                for note in harness.handoffs(q):
                    assert note["recipe_id"] == "review.decision." + mode
                    handoff.append(
                        {
                            "decision": i + 1,
                            "editable": any(
                                t["function"]["name"] == "fs_write"
                                for t in q.get("tools", [])
                            ),
                            "verified": bool(note.get("source_windows"))
                            and "Verified excerpts:" in note.get("report", ""),
                            "partial": note["partial"],
                            "payload": note,
                        }
                    )
            prev = bill.check_capture(a, q, UPSTREAM_MODEL, prev)
            row = bill.match_attempt(
                a, supplier.pop(a["response_id_sha256"]), UPSTREAM_MODEL
            )
            assert all(row[k] == used[i][k] for k in ("input_tokens", "output_tokens"))
            assert row["cache_read_tokens"] == used[i]["cached_input_tokens"]
            row.update(
                decision=i + 1,
                role=used[i]["role"],
                elapsed_ms=a["finished_at_ms"] - a["admitted_at_ms"],
            )
            trace.append(row)
            if is_child:
                paid_child[mode].append(row)
        assert len(positions) <= 1 and bool(positions) == (rid in reviews)
        if handoff:
            assert (
                len(handoff) == 1
                and positions
                and handoff[0]["decision"] == positions[0] + 2
            )
            windows = handoff[0]["payload"]["source_windows"]
            if windows:
                assert {w["path"]: w["revision"] for w in windows} == {
                    p: v
                    for p, v in versions(files).items()
                    if p not in (OUTPUT, ARCHIVE)
                }
                assert all(not w["complete"] and not w["covers_file"] for w in windows)
        totals = bill.totals(trace)
        assert len(trace) <= 6 - first and totals["input_tokens"] <= INPUT_LIMIT
        groups[("fixed-" if seed else "open-") + mode].extend(trace)
        arms[mode].extend(trace)
        reads = []
        writes = []
        other = []
        seen = set()
        initial = 8 if seed else 6
        for i, o in enumerate(record["tools"]):
            meta = o["metadata"]
            if o["tool_name"] == "fs.read" and o["ok"]:
                ident = meta["path"], meta["revision"]
                reads.append(
                    {
                        "path": ident[0],
                        "revision": ident[1],
                        "script": i < initial,
                        "auto": bool(meta.get("runtime_source_refresh")),
                        "repeat": ident in seen,
                    }
                )
                seen.add(ident)
            elif o["tool_name"] == "fs.write" and o["ok"]:
                writes.append(
                    {
                        "path": meta["path"],
                        "revision": meta["revision"],
                        "script": i < initial,
                        "call_id": o["call_id"],
                    }
                )
            else:
                other.append({"name": o["tool_name"], "ok": o["ok"]})
        if positions:
            assert writes and writes[0]["revision"] == versions({OUTPUT: draft})[OUTPUT]
            if handoff:
                assert writes[0]["call_id"] == handoff[0]["payload"]["call_id"]
        grade = scores["deliveries"][marker]["items"]
        assert len(grade) == 5 and set(grade) <= {0, 1}
        traces[name + "-" + mode] = {
            "id": marker,
            "rid": rid if positions else None,
            "grade": sum(grade),
            "action": grade[0],
            "child_action": scores["reviews"][rid]["action"] if positions else None,
            "code": record["code"],
            "seconds": record["seconds"],
            "edited": final["dispatch"] != (seed or files[OUTPUT]),
            "archive_preserved": final["desk"] == files[ARCHIVE],
            "final_version_read": (
                OUTPUT,
                versions({OUTPUT: final["dispatch"]})[OUTPUT],
            )
            in seen,
            "child_common_sha256": fingerprint if positions else None,
            "handoffs": handoff,
            "reads": reads,
            "writes": writes,
            "other": other,
            "totals": totals,
            "requests": trace,
        }
    assert not supplier and sum(map(len, paid_child.values())) == len(reviews)
    return {
        "pins": pins,
        "revoked": True,
        "matched": sum(map(len, arms.values())),
        "arms": {k: bill.totals(v) for k, v in arms.items()},
        "child": {k: bill.totals(v) for k, v in paid_child.items()},
        "groups": {k: bill.totals(v) for k, v in groups.items()},
        "cases": traces,
    }


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("work", type=Path)
    result = analysis(parser.parse_args().work)
    write_json(HERE / "usage.json", result)
    print(json.dumps(result["arms"], indent=2))
