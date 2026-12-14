"""Check public totals offline, or reconcile fresh scoped gateway records with a local run."""

import argparse
import copy
import importlib.util
import json
import re
import subprocess
from collections import defaultdict
from pathlib import Path

from delivery import DRAFT, HERE, ORDER, PRIOR, audit, p, prepare

spec = importlib.util.spec_from_file_location("prior_billing", PRIOR / "reconcile.py")
prior = importlib.util.module_from_spec(spec)
spec.loader.exec_module(prior)
bill = prior.bill


def analyze(root):
    g = p.load_json(root / "manifest.json")
    assert (
        g["live"]
        and g["pins"]
        == p.load_json(HERE / "local.json")["platforms"]["Windows"]["dry"]["pins"]
    )
    assert g["pins"]["runner"] == p.digest(HERE / "delivery.py")
    samples = p.load_json(HERE / "masked.json")
    assert samples == p.load_json(root / "masked.json")
    answers = {s["tag"]: s["answer"] for s in samples}
    ratings = p.load_json(HERE / "ratings.json")
    assert set(answers) == set(ratings) and len(answers) == len(ORDER)
    assert [(a["case"], a["arm"]) for a in g["sessions"]] == ORDER
    adm = p.load_json(root / "admission.json")
    retired = p.load_json(root / "retirement.json")
    assert retired["scope"] == adm["scope"] and retired["revoked"]
    raw = subprocess.run(
        ["magpie", "usage", "--csv", "--last", "3h"],
        capture_output=True,
        check=True,
        timeout=90,
    ).stdout
    supplier = bill.supplier_rows(raw, adm["scope"])
    reserved = {
        a["response_id_sha256"]
        for c in g["sessions"]
        for a in p.load_json(root / c["tag"] / "meter/wire.json")["attempts"]
        if a.get("response_id_sha256")
    }
    by_arm = defaultdict(list)
    cases = {}
    for s in g["sessions"]:
        tag, case, arm = s["tag"], s["case"], s["arm"]
        folder = root / tag
        assert p.load_json(folder / "result.json") == {
            k: v for k, v in s.items() if k not in ("arm", "tag", "case")
        }
        ledger = p.load_json(folder / "meter/wire.json")
        assert ledger["relay_closed"] and not any(
            ledger[k] for k in ("budget_unknown", "rejections", "active_calls")
        )
        [attempt] = ledger["attempts"]
        wire = p.load_json(folder / "wire.json")
        assert len(wire) == 6 and all(i.get("tools") for i in wire[:-1])
        q = wire[-1]
        projection = audit(q, case, arm)
        assert all(s[k] == v for k, v in projection.items())
        bill.check_capture(attempt, copy.deepcopy(q), p.UPSTREAM_MODEL, None)
        row = prior.settle(attempt, supplier, reserved)
        event = s["final_usage"]
        assert event["role"] == "main" and all(
            event[k] == row[k] for k in ("input_tokens", "output_tokens")
        )
        assert row["cache_read_tokens"] == event["cached_input_tokens"]
        assert (
            row["input_tokens"] + row["output_tokens"] <= 16384
            and row["output_tokens"] <= 2048
        )
        by_arm[arm].append(row)
        events = [
            json.loads(line).get("event", {}).get("event", {})
            for line in (folder / "native.jsonl").read_bytes().splitlines()
        ]
        answer = answers[tag]
        assert [
            e["content"] for e in events if e.get("type") == "assistant_message"
        ] == ([answer] if answer else [])
        results = [e["output"] for e in events if e.get("type") == "tool_finished"]
        assert [o["ok"] for o in results if o["tool_name"] == "task.notes"] == (
            [] if case == "none" else [case == "saved"]
        )
        assert sum(o["tool_name"] == "fs.write" for o in results) == 1
        assert all(o["tool_name"] != "project.memory" for o in results)
        project = folder / "project"
        files = prepare(case)[0] | {p.OUTPUT: DRAFT}
        assert {
            f.relative_to(project).as_posix(): f.read_bytes()
            for f in project.rglob("*")
            if f.is_file()
        } == {path: body.encode() for path, body in files.items()}
        grade = ratings[tag]["items"]
        assert len(grade) == 4 and set(grade) <= {0, 1}
        if not answer or answer.lstrip().startswith("<｜DSML｜ calls>"):
            assert not any(grade)
        focus = q["messages"][-1]["content"]
        reads = re.findall(r"^- fs\.read:.+?@([0-9a-f]{64}):", focus, re.MULTILINE)
        repeated = sum(
            any(
                m["role"] == "tool"
                and f"revision={revision}" in (m.get("content") or "")
                for m in q["messages"][:-1]
            )
            for revision in reads
        )
        cases[case + "-" + arm] = {
            "tag": tag,
            "delivered": s["delivered"],
            "failures": s["failures"],
            "grade": sum(grade),
            "projection": projection,
            "focus_read_rows": len(reads),
            "revision_already_in_tool_result": repeated,
            "usage": row,
        }
    assert not supplier and len(cases) == len(ORDER)
    return {
        "revoked": True,
        "cases": cases,
        "totals": {a: bill.totals(rows) for a, rows in by_arm.items()},
        "all": bill.totals([i for batch in by_arm.values() for i in batch]),
    }


def verify(result):
    samples = {s["tag"]: s["answer"] for s in p.load_json(HERE / "masked.json")}
    grades = p.load_json(HERE / "ratings.json")
    cases = result["cases"]
    assert result["revoked"] and len(cases) == len(ORDER)
    assert set(grades) == set(samples) == {c["tag"] for c in cases.values()}
    rows = defaultdict(list)
    seen = set()
    for case, arm in ORDER:
        c = cases[case + "-" + arm]
        tag = c["tag"]
        assert c["delivered"] == bool(samples[tag])
        assert c["grade"] == sum(grades[tag]["items"])
        status = grades[tag]["state"]
        if c["delivered"]:
            allowed = {
                "none": {"not_saved"},
                "refused": {"not_saved", "rejected"},
                "saved": {"task_local"},
            }
            assert status in allowed[case]
        else:
            assert status == "missing" and not c["grade"]
        row = c["usage"]
        key = row["response_sha256"] or row["gateway_response_sha256"]
        assert key and key not in seen
        seen.add(key)
        rows[arm].append(row)
        assert c["projection"]["tool_count"] == 0
        assert c["revision_already_in_tool_result"] <= c["focus_read_rows"]
        assert (
            row["input_tokens"]
            == row["cache_read_tokens"] + row["input_without_cache_read"]
        )
    assert {a: bill.totals(v) for a, v in rows.items()} == result["totals"]
    assert bill.totals([c["usage"] for c in cases.values()]) == result["all"]


if __name__ == "__main__":
    if not __debug__:
        raise ValueError("Assertions required")
    parser = argparse.ArgumentParser()
    parser.add_argument("root", type=Path, nargs="?")
    root = parser.parse_args().root
    result = analyze(root) if root else p.load_json(HERE / "usage.json")
    verify(result)
    if root:
        p.write_json(HERE / "usage.json", result)
    print(result["totals"], result["all"])
