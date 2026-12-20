"""Verify frozen scores and sums offline. Optional root reconciles new local evidence to the gateway."""

import argparse
import copy
import importlib.util
import json
import subprocess
from collections import defaultdict
from pathlib import Path

from experiment import CASES, HERE, ORDER, PREVIOUS, details, notes, p, terminal

spec = importlib.util.spec_from_file_location(
    "previous_account", PREVIOUS / "account.py"
)
old = importlib.util.module_from_spec(spec)
spec.loader.exec_module(old)
bill = old.bill


def grade(s, case):
    # Bind the fourth item to the actual receipt, after blind review.
    allowed = {
        "task_local": {"saved"},
        "rejected": {"refused"},
        "text_only": {"none", "refused"},
        "not_project": {"none", "saved", "refused"},
    }
    items = s["items"].copy()
    if case not in allowed[s["claim"]]:
        items[3] = 0
    return items


def summarize(cases):
    groups = defaultdict(list)
    ids = set()
    for c in cases:
        for row in c["costs"]:
            identity = row["response_sha256"] or row["gateway_response_sha256"]
            assert identity and identity not in ids
            ids.add(identity)
            assert (
                row["cache_read_tokens"] + row["input_without_cache_read"]
                == row["input_tokens"]
            )
            arm = c["arm"]
            groups["all"].append(row)
            groups[arm].append(row)
            phase = row["phase"]
            groups[phase + "-" + arm].append(row)
            if phase in ("rolling", "cold", "prime"):
                groups["long-" + arm].append(row)
            if phase in ("rolling", "cold"):
                groups["answer-" + arm].append(row)
    return {key: bill.totals(rows) for key, rows in groups.items()}


def live(root):
    g = p.load_json(root / "manifest.json")
    assert (
        g["live"] and g["pins"] == p.load_json(root.parent / "d1/manifest.json")["pins"]
    )
    assert g["pins"]["runner"] == p.digest(HERE / "experiment.py")
    assert [(s["case"], s["arm"]) for s in g["sessions"]] == ORDER
    samples = p.load_json(HERE / "masked.json")
    assert samples == p.load_json(root / "masked.json")
    answers = {s["tag"]: s["answer"] for s in samples}
    scores = p.load_json(HERE / "scores.json")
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
        for s in g["sessions"]
        for a in p.load_json(root / s["tag"] / "meter/wire.json")["attempts"]
        if a.get("response_id_sha256")
    }
    cases = []
    for s in g["sessions"]:
        case, tag = s["case"], s["tag"]
        folder = root / tag
        answer = answers[tag]
        obs = p.load_json(folder / "observed.json")
        wire = p.load_json(folder / "wire.json")
        assert obs["packets"] == [details(q) for q in wire]
        ledger = p.load_json(folder / "meter/wire.json")
        assert ledger["relay_closed"] and not any(
            ledger[k] for k in ("budget_unknown", "rejections", "active_calls")
        )
        record = dict(s)
        if case in CASES:
            fixture = CASES[case]
            phase = fixture.phase
            path = folder / ("warm" if phase == "rolling" else "cold")
            requests = p.load_json(folder / "forwarded.json")
            assert requests[1:] == wire and requests[0]["max_tokens"] == 64
            assert obs["opening"] == notes.wire_view(wire[0], fixture) and obs[
                "visible"
            ] == notes.compare_opening(obs, wire[0], fixture, True)
            assert notes.judge(answer or "", fixture) == obs["judge"]
            record.update(
                visible=obs["visible"],
                opening=obs["opening"],
                judge=obs["judge"],
                passed=obs["qualified"],
                delivery=obs["delivery"],
                calls=obs["decision_tool_calls"],
                failures=obs["terminal_failures"],
            )
        else:
            phase = "handoff"
            path = folder
            requests = [wire[-1]]
            fields = terminal.audit(wire[-1], case, "after")
            assert all(obs[k] == v for k, v in fields.items())
            files = terminal.prepare(case)[0] | {p.OUTPUT: terminal.DRAFT}
            project = folder / "project"
            assert {
                f.relative_to(project).as_posix(): f.read_bytes()
                for f in project.rglob("*")
                if f.is_file()
            } == {k: v.encode() for k, v in files.items()}
            record.update(
                failures=obs["failures"],
                passed=sum(grade(scores[tag], case)) == 4,
                items=grade(scores[tag], case),
                delivered=obs["delivered"],
            )
        events = [
            json.loads(line).get("event", {}).get("event", {})
            for line in (path / "native.jsonl").read_bytes().splitlines()
        ]
        assert [
            e["content"] for e in events if e.get("type") == "assistant_message"
        ] == ([answer] if answer else [])
        results = [e["output"] for e in events if e.get("type") == "tool_finished"]
        if phase == "handoff":
            assert [o["ok"] for o in results if o["tool_name"] == "task.notes"] == (
                [] if case == "none" else [case == "saved"]
            )
            assert sum(o["tool_name"] == "fs.write" for o in results) == 1
            assert all(o["tool_name"] != "project.memory" for o in results)
        else:
            offset = obs["warm_steps"] if phase == "rolling" else 0
            selected = results[offset:]
            assert [o["tool_name"] for o in selected] == record["calls"]
            record["note_results"] = [
                {"ok": o["ok"], "summary": o["summary"][:240]}
                for o in selected
                if o["tool_name"] == "task.notes"
            ]
            record["read_paths"] = [
                o["metadata"].get("path")
                for o in selected
                if o["tool_name"] == "fs.read" and o["ok"]
            ]
            reads = [
                o["metadata"]
                for o in selected
                if o["tool_name"] == "fs.read" and o["ok"]
            ]
            record["read_windows"] = [
                {
                    k: meta[k]
                    for k in (
                        "path",
                        "revision",
                        "start_line",
                        "end_line",
                        "covers_file",
                    )
                }
                for meta in reads
            ]
            for meta in reads:
                assert (
                    meta["covers_file"]
                    and not meta.get("truncated")
                    and not meta.get("window_truncated")
                )
                assert meta["revision"] == p.digest(folder / "project" / meta["path"])
            record["repeat_reads"] = len(reads) - len(
                {tuple(r.values()) for r in record["read_windows"]}
            )
        n = len(wire) if case in CASES else 1
        native = [e for e in events if e.get("type") == "model_used"][-n:]
        assert len(native) == n
        prev = None
        costs = []
        for i, (q, att) in enumerate(zip(requests, ledger["attempts"], strict=True)):
            prime = i == 0 and case in CASES
            assert q["temperature"] == 0 and q["max_tokens"] == (64 if prime else 2048)
            prev = bill.check_capture(att, copy.deepcopy(q), p.UPSTREAM_MODEL, prev)
            row = old.prior.settle(att, supplier, reserved)
            if not prime:
                event = native[i - int(case in CASES)]
                assert all(
                    row[k] == event[k] for k in ("input_tokens", "output_tokens")
                )
                assert row["cache_read_tokens"] == event["cached_input_tokens"]
            row.update(phase="prime" if prime else phase, **details(q))
            row["prioritized_changes"] = [
                line
                for m in q["messages"]
                if m["role"] == "user"
                and "TASK PROGRESS anchor_rev=" in (m.get("content") or "")
                and "\nChanged sources\n" in m["content"]
                for line in m["content"]
                .split("\nChanged sources\n", 1)[1]
                .splitlines()[:1]
                if line.startswith("- ")
            ]
            costs.append(row)
        record["costs"] = costs
        cases.append(record)
    assert not supplier
    return {
        "pins": g["pins"],
        "revoked": True,
        "cases": cases,
        "groups": summarize(cases),
    }


def verify(data):
    assert data["revoked"] and data["pins"]["runner"] == p.digest(
        HERE / "experiment.py"
    )
    assert [(c["case"], c["arm"]) for c in data["cases"]] == ORDER
    samples = {s["tag"]: s for s in p.load_json(HERE / "masked.json")}
    scores = p.load_json(HERE / "scores.json")
    assert len(samples) == len(ORDER) and set(samples) == {
        c["tag"] for c in data["cases"]
    }
    for c in data["cases"]:
        sample = samples[c["tag"]]
        answer = sample["answer"]
        if c["case"] in CASES:
            assert c["repeat_reads"] == len(c["read_windows"]) - len(
                {json.dumps(w, sort_keys=True) for w in c["read_windows"]}
            )
            assert notes.judge(answer or "", CASES[c["case"]]) == c["judge"]
            assert c["passed"] == (
                c["delivery"] == "delivered" and all(c["judge"].values())
            )
        else:
            assessment = scores[c["tag"]]
            assert len(assessment["items"]) == 4 and set(assessment["items"]) <= {0, 1}
            assert c["items"] == grade(assessment, c["case"])
            assert c["passed"] == (sum(c["items"]) == 4)
            assert c["delivered"] == bool(answer)
            assert answer or not any(assessment["items"])
    assert summarize(data["cases"]) == data["groups"]


if __name__ == "__main__":
    if not __debug__:
        raise ValueError("enable assertions")
    a = argparse.ArgumentParser()
    a.add_argument("root", nargs="?", type=Path)
    root = a.parse_args().root
    data = live(root) if root else p.load_json(HERE / "usage.json")
    verify(data)
    if root:
        p.write_json(HERE / "usage.json", data)
    print(data["groups"]["all"])
