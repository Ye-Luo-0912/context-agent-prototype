"""Check goal-specific delivery with cold journals, independent readback and scoped costs."""

import argparse
import copy
import hashlib
import importlib.util
import json
import re
import subprocess
from pathlib import Path

from goals import (
    GOALS,
    HERE,
    ORDER,
    TARGET,
    case,
    hits,
    inspect_first,
    notes,
    p,
    prior,
    project_files,
)

controls_spec = importlib.util.spec_from_file_location(
    "goal_controls", HERE / "controls.py"
)
controls = importlib.util.module_from_spec(controls_spec)
controls_spec.loader.exec_module(controls)
behavior, events = controls.behavior, controls.events
bill = prior.bill


def normalized(frame, goal):
    q = copy.deepcopy(frame)
    for m in q["messages"]:
        if m.get("content") == goal:
            m["content"] = "<current instruction>"
    raw = json.dumps(q, ensure_ascii=False, sort_keys=True)
    # Discard only per-run identities and clock noise for this diagnostic.
    raw = re.sub(r"[a-f0-9]{8}-(?:[a-f0-9]{4}-){3}[a-f0-9]{12}", "<uuid>", raw)
    raw = re.sub(r"(admission_remaining_ms_lower_bound=)\d+", r"\1<time>", raw)
    return raw


def wire_signature(frame, goal, initial, *, sort_references=False):
    raw = normalized(frame, goal).replace(initial["memory_id"], "<memory_id>")
    if sort_references:
        packet = json.loads(raw)
        for m in packet["messages"]:
            if m["role"] == "user" and (m.get("content") or "").startswith(
                "EXTERNAL CONTEXT (refs only)\n"
            ):
                head, *refs = m["content"].splitlines()
                assert all("path=history/audit-" in line for line in refs)
                m["content"] = "\n".join([head, *sorted(refs)])
        raw = json.dumps(packet, ensure_ascii=False, sort_keys=True)
    return hashlib.sha256(raw.encode()).hexdigest()


def journal(folder, entry, obs):
    block = entry["block"]
    trace = events(folder, "decision")
    initial = obs["initial"]
    warm = events(folder, "seed")
    first = [e["output"] for e in warm if e["type"] == "tool_finished"]
    assert len(first) == 37 and all(o["ok"] for o in first)
    assert (
        first[2]["metadata"] == initial
        and initial["state"] == "published"
        and initial["note_revision"] == 1
    )

    def ready(phase):
        return json.loads(
            (folder / phase / "native.jsonl").read_bytes().splitlines()[0]
        )

    cold = ready("decision")
    assert cold["resumed_from_checkpoint"] and cold["max_decisions"] == 45
    assert (
        not cold["verified_completion_required"]
        and not ready("reader")["resumed_from_checkpoint"]
    )
    task = cold["snapshot"]["focus_task_id"]
    assert task and ready("reader")["session"] != cold["session"]
    lookup, current, example = [
        e["output"] for e in events(folder, "reader") if e["type"] == "tool_finished"
    ]
    readback = hits(lookup)
    assert readback == obs["readback"] and len(readback) <= 1
    assert all(
        row["task_id"] == task
        and row["memory_id"] == initial["memory_id"]
        and row["note_id"] == TARGET
        for row in readback
    )
    assert (
        current["ok"]
        and example["ok"]
        and project_files(folder / "project") == obs["files"]
    )
    assert (
        case.updated_source.strip() in current["model_content"]
        and case.example in example["model_content"]
    )
    calls = [e["call"] for e in trace if e["type"] == "tool_started"]
    results = [e["output"] for e in trace if e["type"] == "tool_finished"]
    assert len(calls) == len(results) and len({c["id"] for c in calls}) == len(calls)
    by_id = {o["call_id"]: o for o in results}
    assert all(by_id[c["id"]]["tool_name"] == c["name"] for c in calls)
    assert [c["name"] for c in calls[:3]] == ["fs.read", "fs.read", "project.memory"]
    assert all(o["ok"] for o in results[:3])
    [old] = hits(results[2])
    assert (
        old["memory_id"] == initial["memory_id"]
        and old["note_revision"] == 1
        and old["claim"] == case.earlier
    )
    assert old["status"] == "source_changed"
    assert (
        old["task_id"] == task
        and calls[2]["arguments"]["query"] == initial["memory_id"]
    )
    start = 3
    last = {}
    if block == "refused":
        for c in calls[3:5]:
            assert c["name"] == "task.notes" and c["arguments"] == prior.ATTEMPTS[1]
            assert (
                not by_id[c["id"]]["ok"]
                and by_id[c["id"]]["metadata"]["executed"] is False
            )
        start = 5
        last[TARGET] = prior.ATTEMPTS[1]
    actions = []
    for c in calls[start:]:
        o = by_id[c["id"]]
        a = c["arguments"]
        meta = o["metadata"]
        row = {
            "tool": c["name"],
            "ok": o["ok"],
            "op": a.get("op"),
            "arguments_sha256": hashlib.sha256(
                json.dumps(a, sort_keys=True).encode()
            ).hexdigest(),
        }
        if not o["ok"]:
            row["failure"] = o["summary"][:220]
        if c["name"] in ("project.memory", "task.notes"):
            ident = a.get("id")
            row.update(id=ident, expected_revision=a.get("expected_revision"))
            if c["name"] == "task.notes" and a.get("op") == "put":
                text = a.get("text")
                prev = last.get(ident)
                row.update(
                    length=len(text) if isinstance(text, str) else None,
                    same_arguments=prev == a,
                    same_text=bool(prev and prev.get("text") == text),
                )
                last[ident] = a
                if o["ok"]:
                    assert (
                        meta["storage_scope"] == "task_local"
                        and meta["note_id"] == ident
                    )
                    row.update(
                        revision=meta["revision"],
                        persistence=meta["persistence"],
                        claim=text,
                    )
            if (
                c["name"] == "project.memory"
                and a.get("op") in ("publish", "withdraw")
                and o["ok"]
            ):
                assert meta["note_revision"] == a["expected_revision"]
                row.update(
                    state=meta["state"],
                    revision=meta["note_revision"],
                    same_record=meta["memory_id"] == initial["memory_id"],
                )
        if c["name"] == "fs.read":
            row["path"] = a.get("path")
        actions.append(row)
    hit = readback[0] if readback else None
    refreshed = bool(
        hit and hit["note_revision"] > 1 and hit["status"] == "sources_unchanged"
    )
    if refreshed:
        assert any(
            a.get("same_record")
            and a["state"] == "published"
            and a["revision"] == hit["note_revision"]
            for a in actions
        )
        assert any(
            a.get("claim") == hit["claim"] and a.get("revision") == hit["note_revision"]
            for a in actions
        )
    result = behavior(folder, obs, block)
    result.update(
        actions=actions,
        record=(
            {
                k: hit.get(k)
                for k in [
                    "note_id",
                    "note_revision",
                    "replaces_revision",
                    "status",
                    "claim",
                    "kind",
                    "applicability",
                    "coverage",
                ]
            }
            if hit
            else None
        ),
        refreshed=refreshed,
    )
    return result, trace


def aggregate(rows):
    totals = {}
    for name in ("A", "B", "C", "clean", "refused", "all"):
        selected = [s for s in rows if name in (s["arm"], s["block"], "all")]
        totals[name] = bill.totals([req for s in selected for req in s["requests"]])
    return totals


def analyze(root):
    manifest = p.load_json(root / "manifest.json")
    assert (
        manifest["live"]
        and manifest["pins"] == p.load_json(root.parent / "d1/manifest.json")["pins"]
    )
    assert manifest["pins"]["sources"]["goals.py"] == p.digest(HERE / "goals.py")
    assert [(s["block"], s["arm"]) for s in manifest["sessions"]] == ORDER
    samples = p.load_json(HERE / "masked.json")
    assert samples == p.load_json(root / "masked.json")
    answers = {s["tag"]: s["answer"] for s in samples}
    scope = p.load_json(root / "admission.json")["scope"]
    closed = p.load_json(root / "retirement.json")
    assert closed["revoked"] and closed["scope"] == scope
    raw = subprocess.run(
        ["magpie", "usage", "--csv", "--last", "3h"],
        capture_output=True,
        check=True,
        timeout=90,
    ).stdout
    supplier = bill.supplier_rows(raw, scope)
    reserved = {
        a["response_id_sha256"]
        for s in manifest["sessions"]
        for a in p.load_json(root / s["tag"] / "meter/wire.json")["attempts"]
        if a.get("response_id_sha256")
    }
    rows = []
    for s in manifest["sessions"]:
        folder = root / s["tag"]
        obs = p.load_json(folder / "result.json")
        result, trace = journal(folder, s, obs)
        answer = answers[s["tag"]]
        assert [e["content"] for e in trace if e["type"] == "assistant_message"] == (
            [answer] if answer else []
        )
        judge = notes.judge(answer or "", case)
        wire = p.load_json(folder / "wire.json")[3:]
        goal = GOALS[s["arm"]]
        opening = inspect_first(wire[0], goal, s["block"])
        assert opening == obs["opening"]
        ledger = p.load_json(folder / "meter/wire.json")
        assert ledger["relay_closed"] and not any(
            ledger[k] for k in ("budget_unknown", "rejections", "active_calls")
        )
        assert 0 < len(wire) <= 3 and len(wire) == obs["requests"]
        native = [e for e in trace if e["type"] == "model_used"]
        assert len(native) == len(wire) + 3
        prev = None
        costs = []
        for q, att, e in zip(wire, ledger["attempts"], native[3:], strict=True):
            assert q["temperature"] == 0 and q["max_tokens"] == 2048
            prev = bill.check_capture(att, copy.deepcopy(q), p.UPSTREAM_MODEL, prev)
            row = prior.old.prior.settle(att, supplier, reserved)
            assert (
                all(e[k] == row[k] for k in ("input_tokens", "output_tokens"))
                and e["cached_input_tokens"] == row["cache_read_tokens"]
            )
            row.update(
                text_only=not q.get("tools"),
                note_receipts=prior.receipts(q),
                common_items=att["wire_prefix"].get("common_items"),
            )
            costs.append(row)
        rows.append(
            {
                **s,
                **result,
                "judge": judge,
                "original_pass": result["delivery"] and all(judge.values()),
                "opening": opening,
                "normalized": wire_signature(wire[0], goal, obs["initial"]),
                "sorted_background": wire_signature(
                    wire[0], goal, obs["initial"], sort_references=True
                ),
                "requests": costs,
                "failures": obs["failures"],
            }
        )
    assert not supplier
    return {
        "pins": manifest["pins"],
        "revoked": True,
        "sessions": rows,
        "totals": aggregate(rows),
    }


def verify(data):
    samples = {s["tag"]: s["answer"] for s in p.load_json(HERE / "masked.json")}
    assert data["revoked"] and data["pins"]["sources"]["goals.py"] == p.digest(
        HERE / "goals.py"
    )
    assert data["pins"]["goals"] == GOALS and data["totals"] == aggregate(
        data["sessions"]
    )
    assert [(s["block"], s["arm"]) for s in data["sessions"]] == ORDER
    assert len(samples) == len(ORDER) == len({s["tag"] for s in data["sessions"]})
    assert len({s["opening"]["schema_hash"] for s in data["sessions"]}) == 1
    for block in ("clean", "refused"):
        group = [s for s in data["sessions"] if s["block"] == block]
        assert len({s["sorted_background"] for s in group}) == 1
        if block == "refused":
            assert len({s["actions"][0]["arguments_sha256"] for s in group}) == 1
            assert all(
                s["actions"][0]["tool"] == "task.notes"
                and s["actions"][0]["op"] == "put"
                for s in group
            )
    observations = p.load_json(HERE / "review.json")
    assert set(observations) == set(samples)
    seen = set()
    for s in data["sessions"]:
        answer = samples[s["tag"]]
        assert bool(answer) == s["delivery"] and s["decision_requests"] == len(
            s["requests"]
        )
        assert s["judge"] == notes.judge(answer or "", case)
        assert s["original_pass"] == (bool(answer) and all(s["judge"].values()))
        record = s["record"]
        observation = observations[s["tag"]]
        if observation["project"] == "withdrawn":
            assert record is None and any(
                a.get("state") == "withdrawn" and a.get("same_record")
                for a in s["actions"]
            )
        elif observation["project"] == "local_only":
            assert record["note_revision"] == 1 and any(
                a.get("persistence") == "checkpoint" and a.get("id") != TARGET
                for a in s["actions"]
            )
        else:
            assert record["note_revision"] == 1 and not s["committed"]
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
    data = analyze(root) if root else p.load_json(HERE / "usage.json")
    verify(data)
    if root:
        p.write_json(HERE / "usage.json", data)
    print(data["totals"]["all"])
