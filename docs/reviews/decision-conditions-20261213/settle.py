"""Read-only reconciliation of the paired records, including script boundaries."""

import argparse
import json
import subprocess
import sys
from collections import defaultdict
from pathlib import Path

from study import (
    ARCHIVE,
    BUDGET,
    HERE,
    INPUTS,
    ORDER,
    OUTPUT,
    QUESTION,
    SUBJECT,
    UPSTREAM_MODEL,
    digest,
    evidence,
    load_json,
    notes,
    setup,
    versions,
    write_json,
)

sys.path.insert(0, str(HERE.parent / "natural-note-live-20261212"))
import reconcile as bill


def summary(root, scores):
    manifest = load_json(root / "manifest.json")
    pins = manifest["pins"]
    assert not manifest["dry"] and pins["model"] == UPSTREAM_MODEL
    assert pins["study"] == digest(HERE / "study.py") and pins["harness"] == digest(
        HERE.parents[2] / "scripts/decision_basis_native.py"
    )
    assert [(a["case"], a["arm"]) for a in manifest["schedule"]] == ORDER
    masked = {r["id"]: r for r in load_json(root / "masked.json")}
    assert len(masked) == len(ORDER) and set(scores) == set(masked)
    admission = load_json(root / "admission.json")
    closed = load_json(root / "retirement.json")
    assert closed["revoked"] and closed["scope"] == admission["scope"]
    raw = subprocess.run(
        ["magpie", "usage", "--csv", "--last", "3h"],
        capture_output=True,
        check=True,
        timeout=90,
    ).stdout
    supplier = bill.supplier_rows(raw, admission["scope"])
    groups = defaultdict(list)
    combined = defaultdict(list)
    cases = {}
    for entry in manifest["schedule"]:
        case, label, slot = entry["case"], entry["arm"], entry["slot"]
        marker = entry["id"]
        response = masked[marker]
        assert response["case"] == case
        folder = root / slot
        files, batches, draft = setup(case)
        prep = len(batches)
        phase = "before" if draft is None else "after"
        status = load_json(folder / "result.json")
        assert (
            status["fixture"] == pins["fixtures"][case] == versions(files)
            and draft == status["draft"]
        )
        requests = load_json(folder / "wire.json")
        assert len(status["usage"]) == len(requests) <= 5
        first = requests[prep]
        assert all(
            any(m.get("content") == QUESTION for m in q["messages"])
            for q in requests[prep:]
        )
        assert any(t["function"]["name"] == "fs_write" for t in first.get("tools", []))
        assert bool(notes(first, "decision_basis")) == (label == "basis")
        if label == "basis":
            assert bool(evidence(first).get("readback")) == (draft is not None)
        admitted = load_json(folder / "admitted.json")
        assert admitted == list(range(prep, len(requests)))
        meter = load_json(folder / "meter/wire.json")
        assert (
            meter["relay_closed"]
            and not meter["rejections"]
            and not meter["budget_unknown"]
            and not meter["active_calls"]
        )
        trace = []
        prev = None
        for i, a in zip(admitted, meter["attempts"], strict=True):
            q = requests[i]
            assert q["temperature"] == 0 and q["max_tokens"] == 2048
            prev = bill.check_capture(a, q, UPSTREAM_MODEL, prev)
            row = bill.match_attempt(
                a, supplier.pop(a["response_id_sha256"]), UPSTREAM_MODEL
            )
            observed = status["usage"][i]
            assert observed["role"] == "main" and all(
                row[k] == observed[k] for k in ("input_tokens", "output_tokens")
            )
            assert row["cache_read_tokens"] == observed["cached_input_tokens"]
            row.update(
                decision=i + 1,
                basis_bytes=sum(
                    len(m["content"].encode()) for m in notes(q, "decision_basis")
                ),
                comparison=any(
                    "delivery_comparison" in m["content"]
                    for m in notes(q, "decision_sources")
                ),
                elapsed_ms=a["finished_at_ms"] - a["admitted_at_ms"],
            )
            trace.append(row)
        totals = bill.totals(trace)
        assert totals["input_tokens"] <= BUDGET
        groups[phase + "-" + label].extend(trace)
        combined[label].extend(trace)
        seen = set()
        reads = []
        writes = []
        extra = []
        batch = status["tools"]
        assert [o["metadata"]["path"] for o in batch[:6]] == [SUBJECT, *INPUTS]
        assert all(o["tool_name"] == "fs.read" and o["ok"] for o in batch[:6])
        seeded = 6 if draft is None else 8
        if draft is not None:
            assert batch[6]["tool_name"] == "fs.write" and batch[6]["ok"]
            assert batch[7]["metadata"]["runtime_source_refresh"] and batch[7]["ok"]
            assert batch[7]["metadata"]["revision"] == versions({OUTPUT: draft})[OUTPUT]
        for i, o in enumerate(batch):
            m = o["metadata"]
            what = o["tool_name"]
            if what == "fs.read" and o["ok"]:
                pair = m["path"], m["revision"]
                if i >= seeded:
                    reads.append(
                        {
                            "path": pair[0],
                            "revision": pair[1],
                            "auto": bool(m.get("runtime_source_refresh")),
                            "repeat": pair in seen,
                        }
                    )
                seen.add(pair)
            elif i >= seeded and what == "fs.write" and o["ok"]:
                writes.append({"path": m["path"], "revision": m["revision"]})
            elif i >= seeded:
                extra.append({"tool": what, "ok": o["ok"]})
        assert (
            response["dispatch"] == (folder / "project" / OUTPUT).read_bytes().decode()
        )
        assert response["desk"] == (folder / "project" / ARCHIVE).read_bytes().decode()
        revision = versions({OUTPUT: response["dispatch"]})[OUTPUT]
        assert len(scores[marker]["items"]) == 5 and set(scores[marker]["items"]) <= {
            0,
            1,
        }
        cases[case + "-" + label] = {
            "masked_id": marker,
            "grade": sum(scores[marker]["items"]),
            "action": scores[marker]["items"][0],
            "code": status["code"],
            "seconds": status["seconds"],
            "draft_changed": response["dispatch"] != (draft or files[OUTPUT]),
            "archive_preserved": response["desk"] == files[ARCHIVE],
            "final_readback_in_paid_phase": any(
                r["path"] == OUTPUT and r["revision"] == revision for r in reads
            ),
            "reads_after_handoff": reads,
            "writes_after_handoff": writes,
            "other_tools": extra,
            "requests": trace,
            "totals": totals,
        }
    assert not supplier
    return {
        "pins": pins,
        "revoked": True,
        "matched": sum(map(len, combined.values())),
        "groups": {k: bill.totals(v) for k, v in groups.items()},
        "arms": {k: bill.totals(v) for k, v in combined.items()},
        "cases": cases,
    }


if __name__ == "__main__":
    p = argparse.ArgumentParser()
    p.add_argument("root", type=Path)
    args = p.parse_args()
    result = summary(args.root, load_json(HERE / "ratings.json"))
    write_json(HERE / "usage.json", result)
    print(json.dumps(result["arms"], indent=2))
