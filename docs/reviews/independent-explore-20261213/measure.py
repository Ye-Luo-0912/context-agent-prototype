"""Read-only audit. Takes masked scores saved before joining arm and supplier data."""

import argparse
import json
import subprocess
import sys
from collections import defaultdict
from hashlib import sha256
from pathlib import Path

from trial import (
    HERE,
    INPUT,
    LIMIT,
    ORDER,
    QUESTION,
    UPSTREAM_MODEL,
    digest,
    is_child,
    read,
    records,
    write_json,
)

sys.path.insert(0, str(HERE.parent / "natural-note-live-20261212"))
import reconcile as billing


def packet(q):
    if is_child(q):
        assert not q.get("tools") and [m["role"] for m in q["messages"]] == [
            "system",
            "user",
        ]
        assert q.get("max_tokens", q.get("max_completion_tokens")) == 512
        return json.loads(q["messages"][1]["content"])
    return None


def audit(root, ratings):
    manifest = read(root / "manifest.json")
    assert not manifest["dry"] and manifest["script"] == digest(HERE / "trial.py")
    assert manifest["model"] == UPSTREAM_MODEL
    adm = read(root / "admission.json")
    retired = read(root / "retirement.json")
    assert retired["revoked"] and adm["scope"] == retired["scope"]
    assert [(a["case"], a["arm"]) for a in manifest["schedule"]] == ORDER
    csv = subprocess.run(
        ["magpie", "usage", "--csv", "--last", "3h"],
        capture_output=True,
        check=True,
        timeout=60,
    ).stdout
    rows = billing.supplier_rows(csv, adm["scope"])
    scored = read(ratings)
    masked = {r["id"]: r for r in read(root / "masked.json")}
    assert len(masked) == len(ORDER) and set(scored) == set(masked)
    charges = defaultdict(list)
    joined = {}
    for config in manifest["schedule"]:
        case, arm, marker = config["case"], config["arm"], config["id"]
        folder = root / config["slot"]
        raw = read(folder / "wire.json")
        first = int(case == "C")
        admitted = read(folder / "admitted.json")
        assert admitted == list(range(first, len(raw))) and len(raw) <= LIMIT
        assert masked[marker]["case"] == case and not masked[marker]["other_edits"]
        meter = read(folder / "meter/wire.json")
        result = read(folder / "result.json")
        assert (
            meter["relay_closed"]
            and not meter["budget_unknown"]
            and not meter["active_calls"]
            and not meter["rejections"]
        )
        events = [
            json.loads(line)["event"]["event"]
            for line in (folder / "native.jsonl").read_bytes().splitlines()
            if json.loads(line)["kind"] == "event"
        ]
        used = [e for e in events if e["type"] == "model_used"]
        assert len(used) == len(raw)
        assert any(m.get("content") == QUESTION for m in raw[0]["messages"])
        assert (
            "review_counterexample" in [t["function"]["name"] for t in raw[0]["tools"]]
        ) == (arm == "team")
        trace = []
        prev = None
        scopes = []
        notes = []
        comparisons = []
        for i, att in zip(admitted, meter["attempts"], strict=True):
            req = raw[i]
            role = used[i]["role"]
            pack = packet(req)
            if pack:
                assert arm == "team" and role == "evidence_review"
                scopes.append(
                    {
                        "decision": i + 1,
                        "request": pack["request"],
                        "files": [s["path"] for s in pack["sources"]],
                    }
                )
                for s in pack["sources"]:
                    assert (
                        records(case)[s["path"]] == s["text"]
                        and sha256(s["text"].encode()).hexdigest() == s["revision"]
                    )
            else:
                assert role == "main"
                for m in req["messages"]:
                    content = m.get("content") or ""
                    if content.startswith("INDEPENDENT COUNTEREXAMPLE REVIEW"):
                        assert m["role"] == "user"
                        notes.append(
                            {
                                "decision": i + 1,
                                "review": json.loads(content.split("\n", 1)[1]),
                            }
                        )
                    if m.get(
                        "name"
                    ) == "decision_sources" and "delivery_comparison" in json.loads(
                        content
                    ):
                        comparisons.append(i + 1)
            prev = billing.check_capture(att, req, UPSTREAM_MODEL, prev)
            row = billing.match_attempt(
                att, rows.pop(att["response_id_sha256"]), UPSTREAM_MODEL
            )
            assert all(row[k] == used[i][k] for k in ("input_tokens", "output_tokens"))
            assert row["cache_read_tokens"] == used[i]["cached_input_tokens"]
            row.update(
                role=role,
                decision=i + 1,
                elapsed_ms=att["finished_at_ms"] - att["admitted_at_ms"],
            )
            trace.append(row)
        totals = billing.totals(trace)
        assert totals["input_tokens"] <= INPUT
        charges[("controlled-" if first else "open-") + arm].extend(trace)
        lineage = []
        seen = set()
        duplicates = []
        across = []
        review_paths = set()
        for item in result["tools"]:
            meta = item["metadata"]
            name = item["tool_name"]
            entry = {"tool": name, "ok": item["ok"]}
            if name == "fs.read" and item["ok"]:
                path = meta["path"]
                rev = meta["revision"]
                identity = path, rev
                if identity in seen:
                    duplicates.append(path)
                if (
                    path in review_paths
                    and records(case).get(path) is not None
                    and sha256(records(case)[path].encode()).hexdigest() == rev
                ):
                    across.append(path)
                seen.add(identity)
                entry.update(
                    path=path,
                    revision=rev,
                    automatic=bool(meta.get("runtime_source_refresh")),
                )
            if name == "review.counterexample":
                entry["paths"] = meta.get("available_paths", [])
                review_paths.update(entry["paths"])
            if name in ("fs.write", "edit.patch", "edit.replace"):
                entry["paths"] = [
                    r["path"]
                    for r in meta.get("_execution_facts", {}).get("resources", [])
                ]
            lineage.append(entry)
        score = scored[marker]
        assert len(score["items"]) == 5 and set(score["items"]) <= {0, 1}
        joined[case + "-" + arm] = {
            "masked_id": marker,
            "quality": sum(score["items"]),
            "seconds": result["seconds"],
            "code": result["code"],
            "calls": lineage,
            "same_version_parent_repeats": duplicates,
            "parent_reads_after_reviewer": across,
            "child_scopes": scopes,
            "first_parent_note": notes[:1],
            "delivery_comparison": comparisons,
            "visible_review_decisions": [
                i + 1
                for i, q in enumerate(raw)
                if any(
                    t["function"]["name"] == "review_counterexample"
                    for t in q.get("tools", [])
                )
            ],
            "requests": trace,
            "totals": totals,
        }
    assert not rows
    return {
        "binary": manifest["binary"],
        "script": manifest["script"],
        "revoked": True,
        "model": UPSTREAM_MODEL,
        "attempts": sum(map(len, charges.values())),
        "groups": {k: billing.totals(v) for k, v in charges.items()},
        "cases": joined,
    }


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("root", type=Path)
    args = parser.parse_args()
    result = audit(args.root, HERE / "ratings.json")
    write_json(HERE / "usage.json", result)
    print(json.dumps(result["groups"], indent=2))
