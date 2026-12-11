"""Verify the native two-shift evidence, persisted records, repeats and per-shift bills."""

import argparse
import json
import re
import subprocess
import sys
from collections import Counter
from difflib import SequenceMatcher
from hashlib import sha256
from pathlib import Path

import trial

sys.path.insert(0, str(trial.HERE.parent / "natural-note-live-20261212"))
import reconcile as billing

read = trial.load
PHASES = ("day", "evening")


def messages_text(request):
    parts = []
    for m in request["messages"]:
        if m["role"] == "system":
            continue
        content = m.get("content")
        if not isinstance(content, str):
            continue
        parts.append(content)
        try:
            decoded = json.loads(content)
        except ValueError:
            continue

        def strings(value):
            if isinstance(value, str):
                yield value
            elif isinstance(value, dict):
                for child in value.values():
                    yield from strings(child)
            elif isinstance(value, list):
                for child in value:
                    yield from strings(child)

        parts.extend(strings(decoded))
    return parts


def full_coverage(reads, read):
    if not read["complete"] or not read["path"] or not read["revision"]:
        return False
    prior = [
        r
        for r in reads
        if r["complete"]
        and (r["path"], r["revision"]) == (read["path"], read["revision"])
    ]
    if any(r["whole"] for r in prior):
        return True
    if not read["lines"]:
        return False
    start, end = read["lines"]
    for lo, hi in sorted(r["lines"] for r in prior if r["lines"]):
        if lo <= start:
            start = max(start, hi + 1)
        if start > end:
            return True
    return False


def material(shift, anchor_keys):
    records = {"file/" + name: text for name, text in shift["workspace_files"].items()}
    checkpoint = shift["checkpoint"] or {}
    for n in checkpoint.get("notes", []):
        records["note/" + n["id"]] = n["text"]
    for name, value in checkpoint.get("anchor", {}).items():
        if name not in anchor_keys:
            continue
        # The runtime may supply bookkeeping; only include substantive anchor text.
        if (
            isinstance(value, str)
            and value.strip()
            and value not in (trial.DAY, trial.EVENING)
        ):
            records["task/" + name] = value
        elif isinstance(value, list) and value:
            records["task/" + name] = json.dumps(value, ensure_ascii=False)
    return records


def scan(stage, summary, wire, earlier, expected_files, change):
    phase = stage.name
    journal = [
        json.loads(l) for l in (stage / "native.jsonl").read_bytes().splitlines()
    ]
    events = [r["event"]["event"] for r in journal if r["kind"] == "event"]
    ready = next(r for r in journal if r["kind"] == "session_ready")
    if summary["checkpoint"]:
        assert (
            trial.checkpoint(stage, ready, summary["checkpoint"]["task"], captured=True)
            == summary["checkpoint"]
        )
    pending = {}
    calls = []
    reads = []
    note_writes = []
    evidence = []
    restore = None
    anchor_keys = set()
    index = 0
    for event in events:
        kind = event["type"]
        if kind == "runtime_restored":
            restore = event
        elif kind == "model_started":
            index += 1
        elif kind == "tool_started":
            call = event["call"]
            assert call["id"] not in pending
            pending[call["id"]] = (call, index)
        elif kind == "tool_finished":
            out = event["output"]
            call, ordinal = pending.pop(out["call_id"])
            name = out["tool_name"]
            assert name == call["name"]
            args = call["arguments"] if isinstance(call["arguments"], dict) else {}
            meta = out.get("metadata") or {}
            text = out.get("model_content", "")
            item = {"tool": name, "ok": out["ok"], "request": ordinal}
            if not out["ok"]:
                item["diagnostic"] = out["summary"]
                item["argument_fields"] = sorted(args)
            if args.get("op"):
                item["op"] = args["op"]
            calls.append(item)
            if name == "task.manage" and out["ok"]:
                anchor_keys.update(
                    args.keys()
                    & {
                        "current_interpretation",
                        "open_loops",
                        "plan_progress",
                        "next_action",
                    }
                )
            if name == "fs.read" and out["ok"]:
                path = meta.get("path")
                start, end = meta.get("start_line"), meta.get("end_line")
                row = {
                    "path": path,
                    "revision": meta.get("revision"),
                    "request": ordinal,
                    "lines": [start, end]
                    if isinstance(start, int) and isinstance(end, int) and start <= end
                    else None,
                    "whole": meta.get("covers_file") is True,
                    "complete": not meta.get("has_undelivered_content")
                    and not meta.get("truncated"),
                    "current_fixture_version": meta.get("revision")
                    == expected_files[path]
                    if path in expected_files
                    else None,
                    "content_read_performed": meta.get("read_reuse", {}).get(
                        "content_read_performed"
                    ),
                }
                row["repeat_of_day"] = phase == "evening" and full_coverage(
                    earlier, row
                )
                row["repeat_within_shift"] = full_coverage(reads, row)
                reads.append(row)
            if name == "task.notes" and args.get("op") == "put":
                write = {
                    "id": args.get("id"),
                    "kind": args.get("kind"),
                    "quote_requested": bool(args.get("citation")),
                    "ok": out["ok"],
                    "request": ordinal,
                }
                if out["ok"]:
                    saved = json.loads(text)
                    write.update(
                        revision=saved["note"]["revision"],
                        changed=saved["changed"],
                        persistence=saved["persistence"],
                        citation=(saved["note"].get("basis") or {}).get("citation"),
                    )
                note_writes.append(write)
            if (
                phase == "evening"
                and out["ok"]
                and name in {"fs.read", "search.grep", "artifact.read", "context.fetch"}
                and change[2] in text
            ):
                if name == "fs.read" and (
                    meta.get("path") != change[0]
                    or meta.get("revision") != expected_files[change[0]]
                ):
                    continue
                for next_ordinal, req in enumerate(wire[ordinal:], ordinal + 1):
                    if any(
                        m["role"] == "tool"
                        and m.get("tool_call_id") == out["call_id"]
                        and change[2] in (m.get("content") or "")
                        for m in req["messages"]
                    ):
                        evidence.append(
                            {
                                "method": name,
                                "tool_request": ordinal,
                                "visible_in": next_ordinal,
                            }
                        )
                        break
    assert not pending
    if index != len(wire):
        # An explicitly rejected pre-forward admission does not create an HTTP request.
        assert not summary["delivered"] and index >= len(wire)
    if phase == "evening" and not evidence:
        # A restored or revalidated native body can legitimately replace an explicit read.
        for i, req in enumerate(wire, 1):
            if any(
                m["role"] == "user"
                and change[2] in (m.get("content") or "")
                and expected_files[change[0]] in m["content"]
                and change[0] in m["content"]
                for m in req["messages"]
            ):
                evidence.append({"method": "versioned_context", "visible_in": i})
                break
    if summary["delivered"]:
        assert read(stage / "review.json")["answer"]["text"] == summary["answer"]
        assert any(
            e["type"] == "assistant_message" and e["content"] == summary["answer"]
            for e in events
        )
    return {
        "calls": calls,
        "reads": reads,
        "note_writes": note_writes,
        "changed_evidence": evidence,
        "restore": restore,
        "anchor_keys": anchor_keys,
        "failures": [e["message"] for e in events if e["type"] == "failure"],
    }


def audit_arm(folder, entry):
    raw = read(folder / "result.json")
    assert raw["wire_sha256"] == trial.digest(folder / "wire.json")
    wires = read(folder / "wire.json")
    transition = read(folder / "transition.json")
    change = trial.CHANGES[entry["case"]]
    old = {k: sha256(v.encode()).hexdigest() for k, v in trial.SOURCES.items()}
    new = {**old, change[0]: sha256(change[1].encode()).hexdigest()}
    assert all(transition["before"][k] == v for k, v in old.items()) and all(
        transition["after"][k] == v for k, v in new.items()
    )
    assert transition["before"].keys() == transition["after"].keys()
    assert [
        k
        for k in transition["before"]
        if transition["before"][k] != transition["after"][k]
    ] == [change[0]]
    assert raw["fixture_sha256"] == trial.content_hash(old) and raw[
        "mutated_sources_sha256"
    ] == trial.content_hash(new)
    day, cold = (raw["shifts"][k] for k in PHASES)
    inspection = {}
    for phase, shift, files in [("day", day, old), ("evening", cold, new)]:
        assert (
            shift["native_requests"] == len(wires[phase])
            and read(folder / phase / "result.json") == shift
        )
        if wires[phase]:
            assert any(
                m["role"] == "user" and m["content"] == shift["question"]
                for m in wires[phase][0]["messages"]
            )
        checked = scan(
            folder / phase,
            shift,
            wires[phase],
            inspection.get("day", {}).get("reads", []),
            files,
            change,
        )
        inspection[phase] = checked
    assert day["run_id"] != cold["run_id"] and not day["resumed"]
    if not cold.get("admission_block"):
        restored = inspection["evening"]["restore"]
        assert (
            raw["same_task"]
            and cold["resumed"]
            and restored["restored_run_id"] == day["run_id"]
            and restored["current_run_id"] == cold["run_id"]
        )
        assert (
            restored["source_event_cover_seq"] == day["checkpoint"]["event_cover_seq"]
        )
    opening = wires["evening"][0] if wires["evening"] else {"messages": []}
    strings = messages_text(opening)
    note_checks = []
    budget = None
    for message in opening["messages"]:
        content = message.get("content") or ""
        if message["role"] != "user" or not isinstance(content, str):
            continue
        if content.startswith("TASK ORIGIN") and (
            match := re.search(r"AUTONOMOUS RUN decisions=(\d+)/(\d+)", content)
        ):
            budget = {"used_or_reserved": int(match[1]), "limit": int(match[2])}
        if content.startswith("{"):
            try:
                obj = json.loads(content)
            except ValueError:
                continue
            if isinstance(obj, dict):
                note_checks.extend(obj.get("task_note_source_checks", []))
    day_records = material(day, inspection["day"]["anchor_keys"])
    cold_records = (
        material(
            cold,
            inspection["day"]["anchor_keys"] | inspection["evening"]["anchor_keys"],
        )
        if cold["checkpoint"]
        else {}
    )
    day_notes = {n["id"]: n for n in day["checkpoint"]["notes"]}
    cold_notes = {n["id"]: n for n in (cold["checkpoint"] or {}).get("notes", [])}
    offer = [
        [t["function"]["name"] for t in req.get("tools", [])]
        for req in (wires["day"][:1] + wires["evening"][:1])
    ]
    ans = day["answer"] or ""
    text_match = max(
        (
            SequenceMatcher(None, ans, s, autojunk=True).find_longest_match().size
            for s in strings
        ),
        default=0,
    )
    phases = {}
    for key, r in (("day", day), ("evening", cold)):
        trace = inspection[key]
        phases[key] = {
            "delivered": r["delivered"],
            "answer": r["answer"],
            "elapsed_seconds": r.get("elapsed_sec"),
            "requests": len(wires[key]),
            "tools": dict(Counter(c["tool"] for c in trace["calls"])),
            "calls": trace["calls"],
            "note_writes": trace["note_writes"],
            "failures": trace["failures"],
            "citation_offered": [
                any(
                    t["function"]["name"] == "task_notes"
                    and "citation" in t["function"]["parameters"]["properties"]
                    for t in req.get("tools", [])
                )
                for req in wires[key]
            ],
            "reads": trace["reads"],
            "records": day_records if key == "day" else cold_records,
            "workspace_files": list(r["workspace_files"]),
            "note_heads": [
                {
                    "id": n["id"],
                    "revision": n["revision"],
                    "kind": n["kind"],
                    "citation": (n.get("basis") or {}).get("citation"),
                }
                for n in (r["checkpoint"] or {}).get("notes", [])
            ],
            "checkpoint": {
                k: r["checkpoint"][k] for k in ("sha256", "sequence", "event_cover_seq")
            }
            if r["checkpoint"]
            else None,
        }
    return {
        **entry,
        "same_task": raw["same_task"],
        "restored": cold["resumed"],
        "cold_admission_block": cold.get("admission_block"),
        "fixture_sha256": raw["fixture_sha256"],
        "mutated_sources_sha256": raw["mutated_sources_sha256"],
        "config_sha256": raw["config_sha256"],
        "transition_sha256": trial.digest(folder / "transition.json"),
        "binary_sha256": raw["binary_sha256"],
        "decision_wire_sha256": raw["wire_sha256"],
        "day": phases["day"],
        "evening": phases["evening"],
        "changed_path": change[0],
        "new_evidence_on_wire": inspection["evening"]["changed_evidence"],
        "opening_tools": offer,
        "cold_open_budget": budget,
        "cold_open_note_source_checks": note_checks,
        "day_answer_chars": len(ans),
        "day_answer_longest_verbatim_in_cold_open": text_match,
        "day_answer_fully_visible": bool(ans) and any(ans in s for s in strings),
        "day_records_fully_visible": [
            k
            for k, v in day_records.items()
            if v.strip() and any(v in s for s in strings)
        ],
        "changed_existing_records": sorted(
            k
            for k in day_records.keys() & cold_records.keys()
            if day_records[k] != cold_records[k]
        ),
        "unchanged_native_ids": [
            k
            for k in sorted(day_notes.keys() & cold_notes.keys())
            if day_notes[k] == cold_notes[k]
        ],
        "new_evening_records": sorted(cold_records.keys() - day_records.keys()),
        "additional_identical_source_reads": sum(
            r["repeat_of_day"]
            for r in inspection["evening"]["reads"]
            if r["path"] in trial.SOURCES
        ),
    }


def audit(run):
    m = read(run / "manifest.json")
    assert m["driver_sha256"] == trial.digest(Path(trial.__file__))
    assert [(x["case"], x["arm"]) for x in m["schedule"]] == [
        (c, a) for c, order in trial.SCHEDULE for a in order
    ]
    complete = read(run / "completed.json")
    assert len(complete) == len(m["schedule"]) == 4
    cases = [audit_arm(run / e["slot"], e) for e in m["schedule"]]
    for r, c in zip(cases, complete, strict=True):
        assert all(
            r[k] == c[k]
            for k in (
                "case",
                "arm",
                "slot",
                "fixture_sha256",
                "config_sha256",
                "mutated_sources_sha256",
            )
        )
        assert (
            r["decision_wire_sha256"] == c["wire_sha256"]
            and r["binary_sha256"] == m["binary_sha256"][r["arm"]]
        )
    for a, b in zip(cases[::2], cases[1::2], strict=True):
        assert all(
            a[k] == b[k]
            for k in (
                "case",
                "fixture_sha256",
                "config_sha256",
                "mutated_sources_sha256",
            )
        )
    assert len({r["fixture_sha256"] for r in cases}) == 1
    return {"live": m["live"], "binary_sha256": m["binary_sha256"], "cases": cases}


def settle(run, raw_csv):
    m = read(run / "manifest.json")
    admission = read(run / "admission.json")
    retired = read(run / "retirement.json")
    assert (
        m["live"]
        and m["paid_primers"] == 0
        and m["model"] == admission["model"] == trial.UPSTREAM_MODEL
    )
    assert retired["revoked"] and retired["scope"] == admission["scope"]
    gateway = billing.supplier_rows(raw_csv, admission["scope"])
    groups = {}
    totals_by_arm = {"baseline": [], "candidate": []}
    for entry in m["schedule"]:
        folder = run / entry["slot"]
        wire = read(folder / "wire.json")
        route = read(folder / "admitted.json")
        receipt = read(folder / "meter/wire.json")
        assert (
            receipt["relay_closed"]
            and not receipt["budget_unknown"]
            and not receipt["active_calls"]
        )
        assert len(route) == len({tuple(x) for x in route}) == len(receipt["attempts"])
        assert len(route) + sum(receipt["rejections"].values()) == sum(
            map(len, wire.values())
        )
        prev = None
        rows = []
        for (phase, idx), att in zip(route, receipt["attempts"], strict=True):
            prev = billing.check_capture(att, wire[phase][idx], m["model"], prev)
            row = billing.match_attempt(
                att, gateway.pop(att["response_id_sha256"]), m["model"]
            )
            row.update(
                phase=phase,
                ordinal=idx + 1,
                relay_elapsed_ms=att["finished_at_ms"] - att["admitted_at_ms"],
            )
            rows.append(row)
        assert len(rows) <= trial.LIMIT
        assert sum(r["input_tokens"] for r in rows) <= trial.LIVE_INPUT
        groups[entry["case"] + "-" + entry["arm"]] = {
            "rows": rows,
            "totals": phase_totals(rows),
            "rejections": receipt["rejections"],
            "receipt_sha256": trial.digest(folder / "meter/wire.json"),
        }
        totals_by_arm[entry["arm"]].extend(rows)
    assert not gateway
    return {
        "model": m["model"],
        "scope_revoked": True,
        "matched_requests": sum(len(v) for v in totals_by_arm.values()),
        "arms": groups,
        "totals": {k: phase_totals(v) for k, v in totals_by_arm.items()},
    }


def phase_totals(rows):
    subsets = {
        "all": rows,
        "day": [r for r in rows if r["phase"] == "day"],
        "evening": [r for r in rows if r["phase"] == "evening"],
    }
    subsets.update(
        day_open=[r for r in subsets["day"] if r["ordinal"] == 1],
        cold_open=[r for r in subsets["evening"] if r["ordinal"] == 1],
        cold_followup=[r for r in subsets["evening"] if r["ordinal"] > 1],
    )
    return {
        k: {
            **billing.totals(v),
            "relay_elapsed_ms": sum(r["relay_elapsed_ms"] for r in v),
        }
        for k, v in subsets.items()
    }


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--run", type=Path, required=True)
    p.add_argument("--output", type=Path, required=True)
    p.add_argument("--billing", action="store_true")
    p.add_argument("--csv", type=Path)
    args = p.parse_args()
    if args.billing:
        raw = (
            args.csv.read_bytes()
            if args.csv
            else subprocess.run(
                ["magpie", "usage", "--csv", "--last", "3h"],
                capture_output=True,
                check=True,
                timeout=75,
            ).stdout
        )
        result = settle(args.run, raw)
    else:
        result = audit(args.run)
    with args.output.open("x", encoding="utf8", newline="\n") as f:
        json.dump(result, f, ensure_ascii=False, indent=2)
        f.write("\n")
