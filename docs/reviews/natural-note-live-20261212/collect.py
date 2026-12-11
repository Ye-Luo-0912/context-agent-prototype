"""Check native follow-ups, retained history and repeated reads against the live journals."""

import argparse
import json
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(ROOT / "scripts"))
import natural_note_live_case as case_runner
import natural_note_recall_native as recall
from natural_note_live_trial import SCHEDULE, meter, public_result
from product_trial import digest


def read(file):
    return json.loads(file.read_bytes())


def journal(folder, phase):
    data = [
        json.loads(line)
        for line in (folder / phase / "native.jsonl").read_bytes().splitlines()
    ]
    return [r["event"]["event"] for r in data if r["kind"] == "event"]


def audit(folder, saved):
    raw = read(folder / "result.json")
    fixture = read(folder / "fixture.json")
    assert raw["fixture_sha256"] == case_runner.content_hash(fixture)
    assert raw["question"] == fixture["question"] == case_runner.QUESTION
    assert (
        digest(folder / "project" / raw["source"]) == fixture["updated_source_sha256"]
    )
    warm = journal(folder, "warm")
    offset = len(fixture["steps"])
    warm_outputs = [e["output"] for e in warm if e["type"] == "tool_finished"]
    rolling = raw["phase"] == "rolling"
    events = warm if rolling else journal(folder, "cold")
    outputs = [e["output"] for e in events if e["type"] == "tool_finished"]
    outputs = outputs[offset:] if rolling else outputs
    assert raw["decision_outputs"] == outputs
    direct = [
        (o["metadata"]["path"], o["metadata"]["revision"])
        for o in warm_outputs[:offset]
        if o["tool_name"] == "fs.read" and o["ok"]
    ]
    earlier = set(direct)
    repeated_warm = repeated_in_decision = 0
    seen = set()
    observations = []
    for o in outputs:
        item = {"tool": o["tool_name"], "ok": o["ok"]}
        if o["tool_name"] == "fs.read" and o["ok"]:
            pair = (o["metadata"]["path"], o["metadata"]["revision"])
            item.update(
                path=pair[0],
                revision=pair[1],
                matches_warm_read=pair in earlier,
                previously_read_in_decision=pair in seen,
            )
            repeated_warm += pair in earlier
            repeated_in_decision += pair in seen
            seen.add(pair)
        observations.append(item)
    wire = read(folder / "decision-wire.json")
    assert (
        raw["requests"]
        == len(wire)
        == sum(e["type"] == "model_started" for e in events)
        - (offset if rolling else 0)
    )
    assert saved["decision_wire_sha256"] == digest(folder / "decision-wire.json")
    assert (
        recall.note_exposure(wire[0], recall.PRESS_TARGET, recall.PRESS_FAILURE)
        == raw["opening"]
    )
    view = read(folder / "review.json")
    assert raw["delivery"] == view["delivery"]
    if view["delivery"] == "delivered":
        assert (
            view["answer"]["addresses_current_instruction"]
            and view["answer"]["text"] == raw["answer"]
        )
    result = public_result(raw)
    assert all(value == saved[key] for key, value in result.items())
    usage = meter(folder / "meter/wire.json", len(wire))
    assert usage == saved["usage"]
    elapsed_ms = [
        attempt["finished_at_ms"] - attempt["admitted_at_ms"]
        for attempt in read(folder / "meter/wire.json")["attempts"]
    ]
    assert all(ms >= 0 for ms in elapsed_ms)
    projections = []
    for request in wire:
        exposed = recall.note_exposure(
            request, recall.PRESS_TARGET, recall.PRESS_FAILURE
        )
        head = next(
            (
                n
                for n in recall.history.note_rows(request)
                if n["id"] == recall.PRESS_TARGET
            ),
            {},
        )
        projections.append(
            {
                "head_revision": head.get("revision"),
                "head_claim": head.get("claim"),
                "prior_visible": exposed["full_prior_claim_visible"],
                "prior_in_other_content": exposed["full_claim_in_other_content"],
                "source_status": exposed["source_validity"],
            }
        )
    return {
        **result,
        "arm": saved["arm"],
        "observations": observations,
        "decision_projections": projections,
        "repeats_of_warm_version": repeated_warm,
        "repeats_within_decision": repeated_in_decision,
        "decision_wire_sha256": saved["decision_wire_sha256"],
        "receipt_sha256": usage["receipt_sha256"],
        "relay_elapsed_ms": elapsed_ms,
        "rejections": usage["rejections"],
    }


def collect(root):
    manifest = read(root / "manifest.json")
    assert manifest["live"] and manifest["paid_primers"] == 0
    assert read(root / "retirement.json")["revoked"]
    expected = [(case, arm) for case, order in SCHEDULE for arm in order]
    saved = read(root / "results.json")
    assert [(row["case"], row["arm"]) for row in saved] == expected
    for name, hashed in manifest["source_sha256"].items():
        assert hashed == digest(ROOT / "scripts" / name), name
    rows = [audit(root / f"{r['case']}-{r['arm']}", r) for r in saved]
    for a, b in zip(rows[::2], rows[1::2], strict=True):
        assert (a["fixture_sha256"], a["config_sha256"]) == (
            b["fixture_sha256"],
            b["config_sha256"],
        )
    return {
        "model": manifest["model"],
        "binary_sha256": manifest["binary_sha256"],
        "source_sha256": manifest["source_sha256"],
        "scope_revoked": True,
        "cases": rows,
    }


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--work", required=True, type=Path)
    parser.add_argument("--output", required=True, type=Path)
    args = parser.parse_args()
    data = collect(args.work)
    with args.output.open("x", encoding="utf8", newline="\n") as out:
        json.dump(data, out, indent=2, ensure_ascii=False)
        out.write("\n")
