"""Read-only scoring join and supplier reconciliation. No inference."""

import argparse
import json
import subprocess
import sys
from collections import defaultdict
from pathlib import Path

from study_group import (
    ARCHIVE,
    CAP,
    HERE,
    LIMIT,
    OUTPUT,
    SCHEDULE,
    TARGETS,
    UPSTREAM_MODEL,
    child,
    delivery,
    digest,
    load_json,
    target,
    trial,
    versions,
    write_json,
)

sys.path.insert(0, str(HERE.parent / "natural-note-live-20261212"))
import reconcile as billing


def review_calls(wire):
    calls = {}
    for q in wire:
        for m in q["messages"]:
            if m["role"] != "assistant":
                continue
            for t in m.get("tool_calls", []):
                name = t["function"]["name"]
                if name not in ("fs_write", "task_notes", "project_memory"):
                    continue
                try:
                    args = json.loads(t["function"]["arguments"])
                except ValueError:
                    continue
                if not isinstance(args, dict):
                    continue
                if name == "fs_write" and not args.get("review_decision"):
                    continue
                keys = (
                    "op",
                    "path",
                    "review_decision",
                    "scope",
                    "id",
                    "query",
                    "kind",
                    "text",
                    "evidence_paths",
                    "expected_revision",
                )
                calls[t["id"]] = {
                    "tool": name,
                    **{k: args[k] for k in keys if k in args},
                }
    return list(calls.values())


def behavior(wire, turn):
    reads = []
    writes = []
    memory = []
    seen = set()
    for o in turn["tools"]:
        m = o["metadata"]
        name = o["tool_name"]
        if name == "fs.read" and o["ok"]:
            key = (m["path"], m["revision"])
            reads.append(
                {
                    "path": key[0],
                    "digest": key[1],
                    "auto": bool(m.get("runtime_source_refresh")),
                    "repeat": key in seen,
                    "id": o["call_id"],
                }
            )
            seen.add(key)
        elif name == "fs.write" and o["ok"]:
            writes.append(
                {"path": m["path"], "digest": m["revision"], "id": o["call_id"]}
            )
        elif name in ("project.memory", "task.notes"):
            memory.append(
                {
                    "tool": name,
                    "ok": o["ok"],
                    "summary": o["summary"],
                    "state": m.get("state"),
                    "id": m.get("memory_id"),
                }
            )
    visible = []
    for i, q in enumerate(wire, 1):
        for m in q["messages"]:
            if m["role"] != "tool" or not m.get("content"):
                continue
            try:
                body = json.loads(m["content"])
            except ValueError:
                continue
            if not isinstance(body, dict) or "page" not in body:
                continue
            for hit in body.get("matches", []):
                if "memory_id" not in hit:
                    continue
                visible.append(
                    {
                        "decision": i,
                        **{
                            key: hit.get(key)
                            for key in (
                                "memory_id",
                                "note_id",
                                "status",
                                "applicability",
                                "claim",
                            )
                        },
                    }
                )
    return {
        "reads": reads,
        "writes": writes,
        "requests_for_review_or_memory": review_calls(wire),
        "memory": memory,
        "visible_hits": visible,
        "other": [
            {"tool": o["tool_name"], "ok": o["ok"]}
            for o in turn["tools"]
            if o["tool_name"]
            not in {"fs.read", "fs.write", "project.memory", "task.notes"}
            or not o["ok"]
        ],
    }


def audit(root):
    manifest = load_json(root / "manifest.json")
    pins = manifest["pins"]
    assert not manifest["dry"] and pins["model"] == UPSTREAM_MODEL
    assert pins["script"] == digest(HERE / "study_group.py") and pins[
        "native"
    ] == digest(Path(trial.__file__))
    assert [(e["case"], e["arm"]) for e in manifest["schedule"]] == SCHEDULE
    assert load_json(root / "masked.json") == load_json(HERE / "masked.json")
    masked = {row["id"]: row for row in load_json(root / "masked.json")}
    ratings = load_json(HERE / "ratings.json")
    assert set(masked) == set(ratings) and len(masked) == len(SCHEDULE)
    adm = load_json(root / "admission.json")
    retired = load_json(root / "retirement.json")
    assert retired["revoked"] and retired["scope"] == adm["scope"]
    csv = subprocess.run(
        ["magpie", "usage", "--csv", "--last", "3h"],
        capture_output=True,
        check=True,
        timeout=90,
    ).stdout
    supplier = billing.supplier_rows(csv, adm["scope"])
    arms = defaultdict(list)
    cases = {}
    for event in manifest["schedule"]:
        tag = event["id"]
        case = event["case"]
        label = event["arm"]
        f = root / event["slot"]
        files = (target if case in TARGETS else delivery)(case)[0]
        assert versions(files) == pins["initial"][case]
        wire = load_json(f / "wire.json")
        turn = load_json(f / "result.json")
        usage = turn["usage"]
        assert len(usage) == len(wire)
        assert turn["start"] == (0 if case in TARGETS else 2)
        admitted = load_json(f / "admitted.json")
        assert len(admitted) <= LIMIT and admitted == list(
            range(turn["start"], len(wire))
        )
        receipt = load_json(f / "meter/wire.json")
        assert (
            receipt["relay_closed"]
            and not receipt["active_calls"]
            and not receipt["budget_unknown"]
            and not receipt["rejections"]
        )
        trace = []
        prev = None
        for i, a in zip(admitted, receipt["attempts"], strict=True):
            q = wire[i]
            is_child = child(q)
            assert q["temperature"] == 0 and q["max_tokens"] == (
                512 if is_child else 2048
            )
            assert usage[i]["role"] == ("evidence_review" if is_child else "main")
            prev = billing.check_capture(a, q, UPSTREAM_MODEL, prev)
            row = billing.match_attempt(
                a, supplier.pop(a["response_id_sha256"]), UPSTREAM_MODEL
            )
            assert all(
                row[key] == usage[i][key] for key in ("input_tokens", "output_tokens")
            )
            assert row["cache_read_tokens"] == usage[i]["cached_input_tokens"]
            names = [m.get("name") for m in q["messages"]]
            tools = [s["function"]["name"] for s in q.get("tools", [])]
            offers = trial.receipts(q)
            row.update(
                decision=i + 1,
                role=usage[i]["role"],
                elapsed_ms=a["finished_at_ms"] - a["admitted_at_ms"],
                choice=bool(trial.field(q)),
                receipt_count=len(offers),
                opportunity=any("optional_project_learning" in o for o in offers),
                recall_hint="project_memory_observations" in names,
                project_memory="project_memory" in tools,
                task_notes="task_notes" in tools,
                handoff=bool(trial.h.handoffs(q)),
            )
            trace.append(row)
        totals = billing.totals(trace)
        assert totals["input_tokens"] <= CAP
        arms[label].extend(trace)
        grade = ratings[tag]["items"]
        assert set(grade) <= {0, 1} and len(grade) == (2 if case in TARGETS else 5)
        result = behavior(wire, turn)
        if case not in TARGETS:
            doc = masked[tag]["dispatch"]
            assert (f / "project" / OUTPUT).read_bytes().decode() == doc
            assert (f / "project" / ARCHIVE).read_bytes().decode() == masked[tag][
                "desk"
            ]
            final = versions({OUTPUT: doc})[OUTPUT]
            result.update(
                updated=doc != files[OUTPUT],
                archive_preserved=files[ARCHIVE] == masked[tag]["desk"],
                final_digest=final,
                final_readback=any(
                    r["path"] == OUTPUT and r["digest"] == final
                    for r in result["reads"]
                ),
            )
        cases[case + "-" + label] = {
            "id": tag,
            "action": grade[0],
            "score": sum(grade),
            "seconds": turn["seconds"],
            "code": turn["code"],
            "requests": trace,
            "totals": totals,
            **result,
        }
    assert not supplier
    return {
        "pins": pins,
        "revoked": True,
        "origin": load_json(root / "origin.json"),
        "matched": sum(map(len, arms.values())),
        "arms": {k: billing.totals(v) for k, v in arms.items()},
        "cases": cases,
    }


if __name__ == "__main__":
    p = argparse.ArgumentParser()
    p.add_argument("root", type=Path)
    args = p.parse_args()
    result = audit(args.root)
    write_json(HERE / "usage.json", result)
    print(result["matched"], result["origin"])
