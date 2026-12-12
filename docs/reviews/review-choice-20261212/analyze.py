"""Verify cold sessions, real delegation, selected scope and individual charges."""

import argparse
import json
from hashlib import sha256
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import patch

import group
from group import (
    FLAG,
    HERE,
    check_child,
    child,
    earlier,
    ex,
    flags,
    load,
    original,
    packets,
    paired,
    paired_review,
    state,
)

audit = earlier.module("value_audit", ex.HERE / "audit.py")
phases = earlier.module("value_phases", ex.HERE / "phases.py")


def inspect_arm(t, run, m, entry, row):
    seed = m["seed"]
    root = run / entry["slot"]
    assert row == t.load(root / "result.json") and all(
        row[k] == v for k, v in entry.items()
    )
    assert (
        row["state_sha256"] == seed["state"]
        and row["config_sha256"] == seed["settings"]
    )
    settings = t.load(root / "profile.json")
    settings.pop("state_dir")
    assert settings["environment"].pop(paired.FLAG) == str(
        int(entry["arm"] == "review")
    )
    assert settings["environment"].pop(FLAG, None) == (
        "1" if row["build"] == "candidate" else None
    )
    assert t.content_hash(settings) == seed["settings"]
    path, body, _ = paired.change(t, row["case"])
    assert row["initial_files"] == seed["files"] | {
        path: sha256(body.encode()).hexdigest()
    }
    wire = t.load(root / "wire.json")
    assert row["wire_sha256"] == t.digest(root / "wire.json") and row[
        "requests"
    ] == len(wire)
    expected = {**t.SOURCES, path: body}
    assert check_child(t, wire, expected) == row["child_indices"]
    stage = root / "evening"
    events = original.journal(stage)
    roles = [e["role"] for e in events if e["type"] == "model_used"]
    assert roles == ["evidence_review" if child(r) else "main" for r in wire]
    assert [e["model_round"] for e in events if e["type"] == "model_started"] == list(
        range(9, 9 + len(wire))
    )
    ready = next(
        x
        for x in map(json.loads, (stage / "native.jsonl").read_bytes().splitlines())
        if x["kind"] == "session_ready"
    )
    assert (
        ready["resumed_from_checkpoint"]
        and ready["snapshot"]["focus_task_id"] == seed["task"]
    )
    cp = t.checkpoint(stage, ready, seed["task"], captured=True)
    assert cp["sha256"] == row["checkpoint_sha256"]
    envelope = json.loads(
        (stage / "checkpoint-envelope").read_bytes().split(b"\n", 1)[1]
    )
    task = next(q for q in envelope["tasks"]["tasks"] if q["id"] == seed["task"])
    saved = [
        v
        for v in task["resume"].get("historical_evidence_reviews", [])
        if v["recipe_id"] in ("review.handoff", "review.document_pair")
    ]
    assert len(saved) <= 1
    assert packets(wire) == [tuple(v) for v in row["parent_handoffs"]]
    review = t.load(stage / "review.json")
    answer = review.get("answer") or {}
    delivered = (
        review["delivery"] == "delivered"
        and answer.get("addresses_current_instruction") is True
    )
    assert delivered == row["evening"]["delivered"]
    if delivered:
        assert row["evening"]["answer"] == answer["text"]
    project = root / "completed-project"
    assert {
        f"file/{p}": (project / p).read_text(encoding="utf8", errors="replace")
        for p in t.inventory(project)
        if p not in t.SOURCES
    } == row["evening"]["records"]
    for file, text in expected.items():
        assert (project / file).read_bytes() == text.encode()
    offers = []
    for i, req in enumerate(wire, 1):
        if child(req):
            continue
        f = flags(req)
        offers.append(
            {
                "request": i,
                "source_option": f[0],
                "document_option": f[1],
                "after": state(req)
                .get("handoff", {})
                .get("tool_rounds_after_action_and_review"),
                "can_write": any(
                    x["function"]["name"] == "fs_write" for x in req.get("tools", [])
                ),
            }
        )
    asks = []
    writes = {}
    n = 0
    for e in events:
        if e["type"] == "model_started":
            n += 1
        if e["type"] != "tool_started":
            continue
        call = e["call"]
        a = call["arguments"]
        if call["name"] == "fs.write":
            writes[(a["path"], sha256(a["content"].encode()).hexdigest())] = a[
                "content"
            ]
        for field in ("review_handoff", "review_pair"):
            if a.get(field) is True:
                asks.append(
                    {"at": n, "choice": field, "tool": call["name"], "id": call["id"]}
                )
    assert (
        all(
            x["source_option"] is False and x["document_option"] is False
            for x in offers
        )
        if row["build"] == "baseline"
        else offers[0]["source_option"]
    )
    inspected = []
    kind = None
    if row["child_indices"]:
        i = row["child_indices"][0]
        req = wire[i - 1]
        kind = "review.document_pair" if paired_review(req) else "review.handoff"
        if row["build"] == "candidate":
            assert any(
                x["at"] == i - 1
                and x["choice"]
                == ("review_pair" if paired_review(req) else "review_handoff")
                for x in asks
            )
        if paired_review(req):
            inspected = json.loads(req["messages"][1]["content"])["excerpts"]
            for x in inspected:
                version = writes[(x["path"], x["revision"])]
                assert x["text"] == version.splitlines()[x["line"] - 1].strip()
                assert any(
                    e["type"] == "tool_finished"
                    and e["output"]["ok"]
                    and e["output"]["tool_name"] == "fs.read"
                    and e["output"]["metadata"].get("path") == x["path"]
                    and e["output"]["metadata"].get("revision") == x["revision"]
                    and e["output"]["metadata"].get("covers_file")
                    for e in events
                )
    reports = []
    for i, note in packets(wire):
        assert row["child_indices"] and i > row["child_indices"][0]
        assert note["recipe_id"] == kind
        payload = json.loads(
            wire[row["child_indices"][0] - 1]["messages"][1]["content"]
        )
        digest = sha256(
            json.dumps(
                payload, sort_keys=True, ensure_ascii=False, separators=(",", ":")
            ).encode()
        ).hexdigest()
        assert note["source_digest"] == digest
        windows = note.get("source_windows", [])
        assert all(
            not w["complete"]
            and (
                w["revision"] == row["initial_files"][w["path"]]
                if not inspected
                else any(
                    x["path"] == w["path"]
                    and x["revision"] == w["revision"]
                    and x["line"] == w["start_line"] == w["end_line"]
                    and not w["covers_file"]
                    for x in inspected
                )
            )
            for w in windows
        )
        details = note.get("report", "")
        citations = []
        if "Verified excerpts: " in details:
            try:
                citations = json.loads(details.rsplit("Verified excerpts: ", 1)[1])
            except json.JSONDecodeError:
                assert note["partial"]
        for c in citations:
            if inspected:
                assert any(
                    x["path"] == c["path"]
                    and x["revision"] == c["revision"]
                    and x["line"] == c["line"]
                    and c["excerpt"] in x["text"]
                    for x in inspected
                )
            else:
                assert c["revision"] == row["initial_files"][c["path"]]
                assert c["excerpt"] in expected[c["path"]]
        reports.append(
            {
                "request": i,
                "partial": note["partial"],
                "quotes": len(citations),
                "scope": len(windows),
                "changed_source_cited": any(c["path"] == path for c in citations),
            }
        )
    for h in saved:
        assert (
            reports
            and h["source_digest"] == row["parent_handoffs"][0][1]["source_digest"]
        )
        assert all(not w["complete"] for w in h["source_windows"])
    return wire, {
        "offers": offers,
        "requests_for_review": asks,
        "review_kind": kind,
        "reviewed_lines": inspected,
        "roles": roles,
        "reports": reports,
        "retained_reviews": len(saved),
        "retained_paths": [w["path"] for h in saved for w in h["source_windows"]],
        "retained_excerpt": [h["excerpt"] for h in saved],
    }


def trace_versions(t, folder, row):
    wire = t.load(folder / "wire.json")
    assert t.digest(folder / "wire.json") == row["wire_sha256"]
    notes = []
    for n, q in enumerate(wire, 1):
        if child(q):
            continue
        info = earlier.local.observation(q)
        match = info.get("comparison")
        if match and "text" in match:
            assert match["text"] == paired.change(t, row["case"])[1]
        notes.append({"request": n, **info})
    started = {}
    position = {}
    drafts = []
    origin = {}
    index = 0
    for e in ex.chain.original.journal(folder / "evening"):
        if e["type"] == "model_started":
            index += 1
        if e["type"] == "tool_started":
            c = e["call"]
            started[c["id"]] = c
            position[c["id"]] = index
        if e["type"] != "tool_finished":
            continue
        o = e["output"]
        call = started[o["call_id"]]
        if not o["ok"]:
            continue
        meta = o.get("metadata") or {}
        if o["tool_name"] == "fs.write":
            params = call["arguments"]
            doc = meta["path"]
            text = params["content"]
            rev = t.sha256(text.encode()).hexdigest()
            assert doc == params["path"] and rev == meta["revision"]
            drafts.append(
                {
                    "path": doc,
                    "at": index,
                    "revision": rev,
                    "visible": [],
                    "content": text,
                }
            )
            origin[doc] = drafts[-1]
        if o["tool_name"] == "fs.read" and meta.get("path") in origin:
            doc = meta["path"]
            last = origin[doc]
            if (
                meta["revision"] == last["revision"]
                and meta.get("covers_file")
                and not meta.get("truncated")
                and not meta.get("has_undelivered_content")
            ):
                for i, q in enumerate(wire, 1):
                    if i > index and any(
                        m.get("tool_call_id") == o["call_id"]
                        and m.get("content") == o["model_content"]
                        for m in q["messages"]
                    ):
                        last["visible"].append(i)
    assert index == len(wire)
    for doc, final in origin.items():
        assert final["revision"] == t.digest(folder / "completed-project" / doc)
    # Public tool-call preambles only. Do not read private reasoning fields.
    preambles = []
    first_write = min((x["at"] for x in drafts if x["path"] == ex.TARGET), default=None)
    seen = set()
    for q in wire:
        if child(q):
            continue
        for msg in q["messages"]:
            if (
                msg["role"] != "assistant"
                or not msg.get("content")
                or not msg.get("tool_calls")
            ):
                continue
            ids = [
                c["id"]
                for c in msg["tool_calls"]
                if c["id"] in started and not c["id"].startswith("runtime-")
            ]
            if not ids or ids[0] in seen:
                continue
            seen.update(ids)
            preambles.append(
                {
                    "tools": [started[k]["name"] for k in ids],
                    "content": msg["content"],
                    "before_first_write": first_write is not None
                    and position[ids[0]] <= first_write,
                }
            )
    return {"observations": notes, "drafts": drafts, "preambles": preambles}


def masked(records):
    return {
        "writes": [
            {
                "path": x["path"],
                "text": x["content"],
                "readback_before_next_edit": any(
                    y["path"] == x["path"]
                    and y["at"] > x["at"]
                    and any(i <= y["at"] for i in x["visible"])
                    for y in records["drafts"]
                ),
            }
            for x in records["drafts"]
        ],
        "public": records["preambles"],
    }


def exposure(wire):
    return [
        dict(ex.exposure([q])[0], request=i)
        for i, q in enumerate(wire, 1)
        if not child(q)
    ]


def collect(args):
    t, driver = load(args.frozen)
    runner = SimpleNamespace(__file__=group.__file__, exposure=exposure)
    with (
        patch.multiple(audit, HERE=HERE, experiment=runner, load=load),
        patch.object(audit.adjudicate, "inspect_arm", inspect_arm),
    ):
        audit.collect(args)
    dest = args.output
    rows = t.load(dest / "outcomes.json")
    ledger = t.load(dest / "settlement.json")
    t.write_json(dest / "measurement.json", t.load(args.run / "manifest.json"))
    with patch.object(phases, "HERE", dest):
        reads = phases.reconcile(t, args.run)
    t.write_json(
        dest / "phases.json",
        {"reads": reads, "totals": phases.evaluate(driver, ledger, reads)},
    )
    trajectory = {}
    for row in rows:
        folder = args.run / str(row["remaining"]) / row["slot"]
        trajectory[row["case"] + "/" + row["build"]] = trace_versions(t, folder, row)
    t.write_json(dest / "trajectory.json", trajectory)
    key = t.load(dest / "key.json")
    hidden = {
        k: masked(trajectory[v["identity"]])
        if v["identity"] in trajectory
        else {"writes": [], "public": []}
        for k, v in key.items()
    }
    t.write_json(dest / "masked_writes.json", hidden)
    print("Anonymous packets ready.")


def offline(args):
    t, driver = load(args.frozen)

    def get(name):
        return t.load(HERE / (name + ".json"))

    with patch.multiple(audit.verify, HERE=HERE, load=load, packets=audit.packets):
        summary = audit.verify.summary(args.frozen)
    traces, flow, results = get("traces"), get("trajectory"), get("outcomes")
    ledger = get("settlement")
    meta = get("measurement")
    assert meta["runner_sha256"] == t.digest(HERE / "group.py")
    assert get("admission")["protocol_sha256"] == t.digest(HERE / "PROTOCOL.md")
    assert meta["dependencies"] == group.dependencies(t)
    assert meta["binaries"] == get("admission")["windows"]["binaries"]
    split = get("phases")
    assert phases.evaluate(driver, ledger, split["reads"]) == split["totals"]
    key = get("assignment")
    grade = {key[s["id"]]["identity"]: s for s in get("ratings")}
    behavior = {"baseline": {}, "candidate": {}}
    for row in results:
        case, build = row["case"], row["build"]
        name = case + "/" + build
        tr = traces[name]
        record = flow[name]
        score = grade[name]
        assert t.content_hash(masked(record)) == score["process_sha256"]
        assert len(record["observations"]) == row["parent_calls"]
        assert [o["request"] for o in record["observations"]] == [
            i for i, role in enumerate(tr["roles"], 1) if role == "main"
        ]
        for item in record["observations"]:
            if item.get("comparison") and "text" in item["comparison"]:
                assert item["comparison"]["text"] == ex.paired.change(t, case)[1]
                assert item["comparison"]["current_record"] == t.RULE
        for o, v in zip(tr["observations"], row["evidence"], strict=True):
            assert all(o[k] == s for k, s in v.items()) and o["bytes"] <= 1536
        assert not row["evidence"][0]["stamp_seen"]
        for version in record["drafts"]:
            assert (
                version["revision"] == t.sha256(version["content"].encode()).hexdigest()
            )
        confirmed = {
            d: v
            for d, v in tr["receipts"].items()
            if v["receipt"]["written_in_latest_turn"]
        }
        for doc in (ex.TARGET, ex.COPY):
            marks = [v["revision"] for v in record["drafts"] if v["path"] == doc]
            receipt = tr["receipts"][doc]
            assert receipt["writes"] == marks
            final = receipt["final"]
            if marks:
                assert final == marks[-1] == receipt["receipt"]["written_digest"]
            assert (
                t.sha256(row["evening"]["records"]["file/" + doc].encode()).hexdigest()
                == final
            )
            if score["file_consistent"] and (doc == ex.TARGET or case == "synchronize"):
                assert doc in confirmed and final != row["initial_files"][doc]
        if score["file_consistent"] and case == "synchronize":
            assert ex.STAMP in row["evening"]["records"]["file/" + ex.COPY]
        if score["file_consistent"] and case == "regular":
            assert not tr["receipts"][ex.COPY]["writes"]
        edits = [v for v in record["drafts"] if v["path"] == ex.TARGET]
        assert (score["first_decision_correct"] is not None) == bool(edits)
        if score["prewrite_revision"]:
            assert any(p["before_first_write"] for p in record["preambles"])
        if score["corrected_after_readback"]:
            assert len(edits) > 1 and any(
                any(at <= b["at"] for at in a["visible"])
                and a["revision"] != b["revision"]
                for i, a in enumerate(edits)
                for b in edits[i + 1 :]
            )
        first = edits[0] if edits else None
        seen = first["visible"] if first else []
        room = [x["remaining"] for x in record["observations"] if x["request"] in seen]
        opportunities = [
            x["request"]
            for x in record["observations"]
            if x["comparison"]
            and x["remaining"]
            and (not first or x["request"] <= first["at"])
        ]
        reads = split["reads"][name]
        actual = [r for r in reads if r["same_as_day"] and r["performed"] is True]
        behavior[build][case] = {
            "id": score["id"],
            "requests_for_review": len(tr["requests_for_review"]),
            "review_kind": tr["review_kind"],
            "write_after_readback": any(
                x["request"] in seen and x["can_write"] for x in tr["offers"]
            ),
            "first_write_request": first["at"] if first else None,
            "first_decision_correct": score["first_decision_correct"],
            "prewrite_revision": score["prewrite_revision"],
            "corrected_after_readback": score["corrected_after_readback"],
            "readback_with_tools": any(x for x in room if x is not None),
            "comparison_before_first_write_or_stop": opportunities,
            "comparison_after_write": [
                x["request"]
                for x in record["observations"]
                if x["comparison"] and first and x["request"] > first["at"]
            ],
            "main_writes": len(edits),
            "archive_writes": len(tr["receipts"][ex.COPY]["writes"]),
            "original_rereads": sum(v["path"] in t.SOURCES for v in actual),
            "archive_rereads": sum(v["path"] == ex.COPY for v in actual),
            "review_calls": len(row["child_indices"]),
            "verified_review_retained": tr["retained_reviews"],
            "scope_gap_shown": any(
                o.get("link") and o["link"].get("document_outside_review")
                for o in record["observations"]
            ),
        }
    summary["behavior"] = behavior
    if args.output:
        assert not args.output.exists()
        t.write_json(args.output, summary)
    else:
        assert get("summary") == summary
        print("Verified paired grades, drafts, final receipts, phase costs and usage.")


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--run", type=Path)
    p.add_argument("--frozen", type=Path, required=True)
    p.add_argument("--output", type=Path)
    a = p.parse_args()
    with patch.object(audit.adjudicate, "PAIRS", ex.ORDER):
        if a.run:
            collect(a)
        else:
            offline(a)
