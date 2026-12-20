"""Reconcile exact model roles, source bytes, parent handoff, checkpoint and ledger."""

import argparse
import json
import secrets
import subprocess
from hashlib import sha256
from pathlib import Path

from paired import FLAG, HERE, SCHEDULE, change, check_child, child, original, packets
from settle import masked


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
    assert settings["environment"].pop(FLAG) == str(int(entry["arm"] == "review"))
    assert t.content_hash(settings) == seed["settings"]
    path, body, _ = change(t, row["case"])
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
        if v["recipe_id"] == "review.handoff"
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
    reports = []
    for i, note in packets(wire):
        assert row["child_indices"] and i > row["child_indices"][0]
        assert note["recipe_id"] == "review.handoff"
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
            not w["complete"] and w["revision"] == row["initial_files"][w["path"]]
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
        "roles": roles,
        "reports": reports,
        "retained_reviews": len(saved),
        "retained_paths": [w["path"] for h in saved for w in h["source_windows"]],
        "retained_excerpt": [h["excerpt"] for h in saved],
    }


def audit(args):
    t, driver = original.load_driver(args.frozen)
    root = args.run
    m = t.load(root / "manifest.json")
    rows = t.load(root / "complete.json")
    assert m["live"] and m["model"] == t.UPSTREAM_MODEL and m["paid_primers"] == 0
    pins = t.load(HERE / "native.json")
    assert m["script_sha256"] == pins["script_sha256"] == t.digest(HERE / "paired.py")
    assert m["binary"] == pins["windows"]["binary"]
    seed = m["seed"]
    assert seed["state"] == t.content_hash(original.tree(t, root / "frozen/state"))
    assert seed["decisions_left"] == 4 and seed["input_left"] == 130947
    assert len(rows) == len(m["schedule"]) == 8
    assert [(r["case"], r["arm"]) for r in rows] == [
        (case, a) for case, order in SCHEDULE for a in order
    ]
    admission = t.load(root / "admission.json")
    retired = t.load(root / "retirement.json")
    assert (
        retired["revoked"]
        and retired["scope"] == admission["scope"]
        and admission["model"] == m["model"]
    )
    billing = driver.billing
    raw = subprocess.run(
        ["magpie", "usage", "--csv", "--last", "3h"],
        capture_output=True,
        check=True,
        timeout=75,
    ).stdout
    gateway = billing.supplier_rows(raw, admission["scope"])
    charges = {k: [] for k in ("solo", "review")}
    matched = {}
    traces = {}
    for row, slot in zip(rows, m["schedule"], strict=True):
        folder = root / row["slot"]
        name = row["case"] + "/" + row["arm"]
        wire, trace = inspect_arm(t, root, m, slot, row)
        traces[name] = trace
        receipt = t.load(folder / "meter/wire.json")
        admitted = t.load(folder / "admitted.json")
        assert (
            receipt["relay_closed"]
            and not receipt["budget_unknown"]
            and not receipt["active_calls"]
        )
        assert admitted == list(range(len(wire))) and not receipt["rejections"]
        assert t.meter(folder / "meter/wire.json", len(wire))
        prev = None
        batch = []
        for i, (req, att) in enumerate(zip(wire, receipt["attempts"], strict=True), 1):
            prev = billing.check_capture(att, req, m["model"], prev)
            r = billing.match_attempt(
                att, gateway.pop(att["response_id_sha256"]), m["model"]
            )
            r.update(
                ordinal=i,
                phase="evening",
                role=trace["roles"][i - 1],
                last=i == len(wire),
                relay_elapsed_ms=att["finished_at_ms"] - att["admitted_at_ms"],
            )
            batch.append(r)
        assert (
            len(batch) <= seed["decisions_left"]
            and sum(r["input_tokens"] for r in batch) <= seed["input_left"]
        )
        matched[name] = {"rows": batch, "totals": billing.totals(batch)}
        charges[row["arm"]].extend(batch)
    assert not gateway
    return (
        t,
        rows,
        traces,
        {
            "model": m["model"],
            "scope_revoked": True,
            "matched_requests": sum(map(len, charges.values())),
            "cases": matched,
            "arms": {label: totals(billing, group) for label, group in charges.items()},
        },
    )


def totals(billing, group):
    def subtotal(rows):
        return billing.totals(rows) | {
            "elapsed_ms": sum(r["relay_elapsed_ms"] for r in rows)
        }

    return {
        "all": subtotal(group),
        "parent": subtotal([r for r in group if r["role"] == "main"]),
        "child": subtotal([r for r in group if r["role"] == "evidence_review"]),
        "first": subtotal([r for r in group if r["ordinal"] == 1]),
        "last": subtotal([r for r in group if r["last"]]),
    }


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    for name in ("run", "frozen", "output"):
        p.add_argument("--" + name, required=True, type=Path)
    args = p.parse_args()
    t, rows, traces, bill = audit(args)
    pairs = masked(t, rows)
    secrets.SystemRandom().shuffle(pairs)
    key = {}
    suite = []
    for i, (label, item) in enumerate(pairs):
        name = chr(65 + i)
        suite.append({"id": name, **item})
        key[name] = {"identity": label, "sha256": t.content_hash(item)}
    args.output.mkdir(parents=True)
    for k, data in [
        ("key", key),
        ("packets", suite),
        ("settlement", bill),
        ("outcomes", rows),
        ("traces", traces),
    ]:
        t.write_json(args.output / (k + ".json"), data)
    print("Reconciled and masked", bill["matched_requests"], "requests")
