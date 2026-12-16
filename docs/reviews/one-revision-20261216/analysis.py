"""Check public scores offline, or join native evidence to previously settled provider rows."""

import argparse
import copy
import importlib.util
import json
import subprocess
from collections import defaultdict
from pathlib import Path

from experiment import HERE, ORDER, PREVIOUS, g, p

spec = importlib.util.spec_from_file_location(
    "baseline_goal_verify", PREVIOUS / "verify.py"
)
baseline = importlib.util.module_from_spec(spec)
spec.loader.exec_module(baseline)

prior = g.prior
bill = prior.bill


def snapshots(q):
    return [
        json.loads(m["content"])
        for m in q["messages"]
        if m.get("name") == "goal_outcomes" and m["role"] == "user"
    ]


def groups(sessions):
    totals = defaultdict(list)
    for s in sessions:
        for key in (
            s["variant"],
            s["block"] + "-" + s["variant"],
            s["arm"] + "-" + s["variant"],
            "all",
        ):
            totals[key].extend(s["requests"])
    return {k: bill.totals(batch) for k, batch in totals.items()}


def journal(folder, entry, info):
    trace = baseline.events(folder, "decision")
    first = [e["output"] for e in baseline.events(folder, "seed") if e["type"] == "tool_finished"]
    assert len(first) == 37 and all(o["ok"] for o in first)
    initial = info["initial"]
    assert first[2]["metadata"] == initial and initial["note_revision"] == 1
    cold, reader = [
        json.loads((folder / name / "native.jsonl").read_bytes().splitlines()[0])
        for name in ("decision", "reader")
    ]
    assert cold["resumed_from_checkpoint"] and cold["max_decisions"] == 45
    assert not cold["verified_completion_required"]
    assert not reader["resumed_from_checkpoint"] and reader["session"] != cold["session"]
    lookup, current, sample = [
        e["output"] for e in baseline.events(folder, "reader") if e["type"] == "tool_finished"
    ]
    assert current["ok"] and g.case.updated_source.strip() in current["model_content"]
    assert sample["ok"] and g.case.example in sample["model_content"]
    assert g.project_files(folder / "project") == info["files"]
    [hit] = g.hits(lookup)
    assert [hit] == info["readback"]
    calls = [e["call"] for e in trace if e["type"] == "tool_started"]
    finished = [e["output"] for e in trace if e["type"] == "tool_finished"]
    by_id = {o["call_id"]: o for o in finished}
    assert len(calls) == len(finished) == len(by_id) == len({c["id"] for c in calls})
    assert all(by_id[c["id"]]["tool_name"] == c["name"] for c in calls)
    assert [c["name"] for c in calls[:3]] == ["fs.read", "fs.read", "project.memory"]
    assert all(by_id[c["id"]]["ok"] for c in calls[:3])
    [old] = g.hits(by_id[calls[2]["id"]])
    assert old["note_revision"] == 1 and old["status"] == "source_changed"
    assert old["claim"] == g.case.earlier
    for row in (old, hit):
        assert row["memory_id"] == initial["memory_id"] and row["note_id"] == g.TARGET
        assert row["task_id"] == cold["snapshot"]["focus_task_id"]
    block = entry["block"]
    start = 3
    if block == "refused":
        for c in calls[3:5]:
            assert c["name"] == "task.notes" and c["arguments"] == prior.ATTEMPTS[1]
            o = by_id[c["id"]]
            assert not o["ok"] and o["metadata"]["executed"] is False
        start = 5
    actions = []
    for c in calls[start:]:
        o = by_id[c["id"]]
        a = c["arguments"]
        meta = o["metadata"]
        action = {"tool": c["name"], "ok": o["ok"], "op": a.get("op")}
        if not o["ok"]:
            action["failure"] = o["summary"][:240]
        if c["name"] == "fs.read":
            action["path"] = a.get("path")
        if c["name"] in ("task.notes", "project.memory"):
            action.update(id=a.get("id"), expected_revision=a.get("expected_revision"))
            if "text" in a:
                action["length"] = len(a["text"]) if isinstance(a["text"], str) else None
            if o["ok"] and c["name"] == "task.notes" and a.get("op") == "put":
                assert meta["storage_scope"] == "task_local" and meta["note_id"] == a["id"]
                action.update(revision=meta["revision"], claim=a["text"])
            if o["ok"] and c["name"] == "project.memory" and a.get("op") != "search":
                revision = meta["note_revision"]
                if a["op"] == "revise":
                    assert entry["variant"] == "revise"
                    assert revision == a["expected_revision"] + 1 == meta["replaces_revision"] + 1
                    assert meta["note_id"] == a["id"]
                    action.update(claim=a["text"], evidence_paths=a["evidence_paths"])
                else:
                    assert a["expected_revision"] == revision
                action.update(state=meta["state"], revision=revision,
                              same_record=meta["memory_id"] == initial["memory_id"])
        actions.append(action)
    updated = hit["note_revision"] > 1 and hit["status"] == "sources_unchanged"
    if updated:
        assert any(a.get("state") == "published" and a["same_record"]
                   and a["revision"] == hit["note_revision"] for a in actions)
        assert any(a.get("claim") == hit["claim"] and a.get("id") == g.TARGET
                   and a["revision"] == hit["note_revision"] for a in actions)
    result = baseline.behavior(folder, info, block)
    result.update(
        actions=actions,
        record={k: hit.get(k) for k in (
            "note_id", "note_revision", "replaces_revision", "status",
            "claim", "kind", "applicability", "coverage"
        )},
        refreshed=updated,
    )
    return result, trace


def labels(root):
    m = p.load_json(root / "manifest.json")
    assert (
        m["live"] and m["pins"] == p.load_json(root.parent / "d1/manifest.json")["pins"]
    )
    assert [(s["block"], s["arm"], s["variant"]) for s in m["sessions"]] == ORDER
    assert p.load_json(root / "masked.json") == p.load_json(HERE / "masked.json")
    samples = {s["tag"]: s["answer"] for s in p.load_json(HERE / "masked.json")}
    scope = p.load_json(root / "admission.json")["scope"]
    end = p.load_json(root / "retirement.json")
    assert end["revoked"] and end["scope"] == scope
    raw = subprocess.run(
        ["magpie", "usage", "--csv", "--last", "3h"],
        capture_output=True,
        check=True,
        timeout=90,
    ).stdout
    supplier = bill.supplier_rows(raw, scope)
    reserved = {
        a["response_id_sha256"]
        for s in m["sessions"]
        for a in p.load_json(root / s["tag"] / "meter/wire.json")["attempts"]
        if a.get("response_id_sha256")
    }
    rows = []
    for s in m["sessions"]:
        folder = root / s["tag"]
        answer = samples[s["tag"]]
        info = p.load_json(folder / "result.json")
        observed, trace = journal(folder, s, info)
        replies = [e["content"] for e in trace if e["type"] == "assistant_message"]
        assert replies == ([answer] if answer else [])
        wire = p.load_json(folder / "wire.json")[3:]
        goal = g.GOALS[s["arm"]]
        assert g.inspect_first(wire[0], goal, s["block"]) == info["opening"]
        assert len(wire) == info["requests"] and 0 < len(wire) <= 3
        assert info["different_reader"] and info["cold"]
        native = [e for e in trace if e["type"] == "model_used"]
        assert len(native) == 3 + len(wire)
        ledger = p.load_json(folder / "meter/wire.json")
        assert ledger["relay_closed"] and not any(
            ledger[k] for k in ("budget_unknown", "rejections", "active_calls")
        )
        assert all(a.get("state") != "withdrawn" for a in observed["actions"])
        prev = None
        usage = []
        for q, att, e in zip(wire, ledger["attempts"], native[3:], strict=True):
            assert q["temperature"] == 0 and q["max_tokens"] == 2048
            prev = bill.check_capture(att, copy.deepcopy(q), p.UPSTREAM_MODEL, prev)
            row = prior.old.prior.settle(att, supplier, reserved)
            assert (
                row["input_tokens"] == e["input_tokens"]
                and row["output_tokens"] == e["output_tokens"]
                and row["cache_read_tokens"] == e["cached_input_tokens"]
            )
            links = snapshots(q)
            assert all(note["named_in"] == "current_user_message" for note in links)
            row.update(
                text_only=not q.get("tools"),
                goal_outcomes=[link["observations"] for link in links],
                note_receipts=prior.receipts(q),
                common_items=att["wire_prefix"].get("common_items"),
            )
            usage.append(row)
        judge = g.notes.judge(answer or "", g.case)
        approvals = [
            json.loads(line)["request"]
            for line in (folder / "decision/native.jsonl").read_bytes().splitlines()
            if json.loads(line)["kind"] == "approval_requested"
        ]
        rows.append(
            {
                **s,
                **observed,
                "opening": info["opening"],
                "requests": usage,
                "judge": judge,
                "original_pass": bool(answer) and all(judge.values()),
                "failures": info["failures"],
                "project_approval_ops": [
                    a["arguments"]["op"]
                    for a in approvals
                    if a["tool"] == "project.memory"
                ],
            }
        )
    assert not supplier
    return {
        "revoked": True,
        "pins": m["pins"],
        "sessions": rows,
        "groups": groups(rows),
    }


def verify(data):
    samples = {s["tag"]: s["answer"] for s in p.load_json(HERE / "masked.json")}
    assert data["revoked"] and data["pins"]["driver"] == p.digest(
        HERE / "experiment.py"
    )
    assert data["pins"]["prior"]["goals"] == g.GOALS and data["groups"] == groups(
        data["sessions"]
    )
    assert [(s["block"], s["arm"], s["variant"]) for s in data["sessions"]] == ORDER
    assert len({s["opening"]["schema_hash"] for s in data["sessions"]}) == 2
    for variant in ("legacy", "revise"):
        assert len({s["opening"]["schema_hash"] for s in data["sessions"]
                    if s["variant"] == variant}) == 1
    assert data["pins"]["protocol"] == p.digest(HERE / "PROTOCOL.md")
    assert len(samples) == len(ORDER) == len({s["tag"] for s in data["sessions"]})
    seen = set()
    for s in data["sessions"]:
        answer = samples[s["tag"]]
        assert s["delivery"] == bool(answer) and s["decision_requests"] == len(
            s["requests"]
        )
        assert s["judge"] == g.notes.judge(answer or "", g.case)
        assert s["original_pass"] == (bool(answer) and all(s["judge"].values()))
        assert s["requests"][0]["goal_outcomes"]
        assert not s["cues"]["standalone_report"] and not s["cues"]["verify_advice"]
        if s["variant"] == "legacy":
            assert not any(a["op"] == "revise" and a["ok"] for a in s["actions"])
        if s["refreshed"]:
            record = s["record"]
            assert (
                record["note_revision"] > 1
                and record["replaces_revision"] == 1
                and record["status"] == "sources_unchanged"
            )
            assert any(
                a.get("state") == "published"
                and a["same_record"]
                and a["revision"] == record["note_revision"]
                for a in s["actions"]
            )
        for row in s["requests"]:
            key = row["response_sha256"] or row["gateway_response_sha256"]
            assert key and key not in seen
            seen.add(key)
            assert (
                row["input_tokens"]
                == row["input_without_cache_read"] + row["cache_read_tokens"]
            )


if __name__ == "__main__":
    if not __debug__:
        raise ValueError("enable assertions")
    cli = argparse.ArgumentParser()
    cli.add_argument("root", nargs="?", type=Path)
    root = cli.parse_args().root
    data = labels(root) if root else p.load_json(HERE / "usage.json")
    verify(data)
    if root:
        p.write_json(HERE / "usage.json", data)
    print(data["groups"]["all"])
