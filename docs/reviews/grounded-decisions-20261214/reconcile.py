"""Join the frozen blind ratings to native model usage and previously settled gateway rows."""

import argparse
import json
import subprocess
import sys
from collections import defaultdict
from datetime import datetime
from pathlib import Path

from trial_run import HERE, NOTES, ORDER, p, t, target, verify_preparation

sys.path.insert(0, str(HERE.parent / "verified-files-20261213"))
import measure as prior

bill = prior.bill


def settle(att, supplier, reserved):
    identity = att.get("response_id_sha256")
    if identity:
        assert not att.get("response_id_conflict")
        row = bill.match_attempt(att, supplier.pop(identity), p.UPSTREAM_MODEL)
        row["join"] = "response_id"
        return row
    # Conflicting streaming IDs cannot identify a request. Require an
    # independently unique scoped usage tuple and gateway start second.
    assert att["response_id_conflict"]
    candidates = [
        k
        for k, src in supplier.items()
        if k not in reserved
        and int(src["input_tokens"])
        + int(src["cache_read_tokens"])
        + int(src["cache_write_tokens"])
        == att["input_tokens"]
        and int(src["output_tokens"]) == att["output_tokens"]
        and int(src["cache_read_tokens"]) == att["cache_read"]["tokens"]
        and int(src["cache_write_tokens"]) == att["cache_write"]["reported_tokens"]
    ]
    assert len(candidates) == 1
    key = candidates[0]
    external = supplier.pop(key)
    delta = (
        int(datetime.fromisoformat(external["time"]).timestamp())
        - att["admitted_at_ms"] // 1000
    )
    assert abs(delta) <= 1
    row = bill.match_attempt(
        dict(att, response_id_sha256=None), external, p.UPSTREAM_MODEL
    )
    row.update(
        join="unique_usage_time",
        gateway_response_sha256=key,
        start_delta_s=delta,
        response_id_conflict=True,
    )
    return row


def analyze(root):
    manifest = p.load_json(root / "manifest.json")
    pins = manifest["pins"]
    assert not manifest["dry"] and pins["model"] == p.UPSTREAM_MODEL
    assert pins["runner"] == p.digest(HERE / "trial_run.py") and pins[
        "checks"
    ] == p.digest(HERE / "checks.py")
    assert [(e["case"], e["arm"]) for e in manifest["schedule"]] == ORDER
    assert p.load_json(root / "masked.json") == p.load_json(HERE / "masked.json")
    masked = {row["id"]: row for row in p.load_json(root / "masked.json")}
    grades = p.load_json(HERE / "ratings.json")
    assert set(grades) == set(masked) and len(grades) == len(ORDER)
    adm = p.load_json(root / "admission.json")
    retired = p.load_json(root / "retirement.json")
    assert retired["revoked"] and retired["scope"] == adm["scope"]
    csv = subprocess.run(
        ["magpie", "usage", "--csv", "--last", "3h"],
        capture_output=True,
        check=True,
        timeout=90,
    ).stdout
    supplier = bill.supplier_rows(csv, adm["scope"])
    reserved = {
        a["response_id_sha256"]
        for e in manifest["schedule"]
        for a in p.load_json(root / e["slot"] / "meter/wire.json")["attempts"]
        if a.get("response_id_sha256")
    }
    groups = defaultdict(list)
    cases = {}
    for e in manifest["schedule"]:
        tag, case, arm = e["id"], e["case"], e["arm"]
        folder = root / e["slot"]
        external = arm in NOTES
        files = (target if external else p.delivery)(case)[0]
        original = p.versions(files)
        assert original == pins["fixtures"][case] and masked[tag]["case"] == case
        wire = p.load_json(folder / "wire.json")
        run = p.load_json(folder / "result.json")
        messages = [
            event["content"]
            for line in (folder / "native.jsonl").read_bytes().splitlines()
            if (event := json.loads(line).get("event", {}).get("event", {})).get("type")
            == "assistant_message"
        ]
        answer = masked[tag]["answer"]
        assert messages == ([answer] if answer is not None else [])
        markup = bool(
            answer
            and answer.lstrip().startswith("<｜DSML｜ calls>")
            and "<｜DSML｜ invoke " in answer
        )
        start = run["start"]
        assert start == (1 if external else 2)
        if not external:
            verify_preparation(case, "verified", wire)
        actions = prior.read_steps(folder, wire, run)
        indices = p.load_json(folder / "admitted.json")
        receipt = p.load_json(folder / "meter/wire.json")
        assert (
            receipt["relay_closed"]
            and not receipt["active_calls"]
            and not receipt["budget_unknown"]
            and not receipt["rejections"]
        )
        assert indices == list(range(start, len(wire))) and 0 < len(actions) <= (
            3 if external else 4
        )
        prev = None
        trace = []
        for i, att, actual in zip(indices, receipt["attempts"], actions, strict=True):
            q = wire[i]
            event = run["usage"][i]
            assert q["temperature"] == 0 and q["max_tokens"] == (
                512 if p.child(q) else p.OUTPUT_CAP
            )
            assert event["role"] == ("evidence_review" if p.child(q) else "main")
            prev = bill.check_capture(att, q, p.UPSTREAM_MODEL, prev)
            row = settle(att, supplier, reserved)
            assert all(row[k] == event[k] for k in ("input_tokens", "output_tokens"))
            assert row["cache_read_tokens"] == event["cached_input_tokens"]
            repeat = [
                a["metadata"]["path"]
                for a in actual
                if not external
                and a["tool_name"] == "fs.read"
                and a["ok"]
                and not a["metadata"].get("runtime_source_refresh")
                and a["metadata"]["path"] in (p.OUTPUT, p.ARCHIVE)
                and original[a["metadata"]["path"]] == a["metadata"]["revision"]
            ]
            row.update(
                role=event["role"],
                tool_count=len(q.get("tools", [])),
                schema_retry_instruction=any(
                    m["role"] == "tool"
                    and "Submit corrected arguments" in (m.get("content") or "")
                    for m in q["messages"]
                ),
                decision=i + 1,
                elapsed_ms=att["finished_at_ms"] - att["admitted_at_ms"],
                tools=[a["tool_name"] for a in actual],
                repeat=repeat,
                review_received=bool(t.h.handoffs(q)),
                receipts=t.receipts(q),
                decision_basis=[
                    json.loads(m["content"]) for m in t.notes(q, "decision_basis")
                ],
                corrections=[
                    m["content"][:512]
                    for m in q["messages"]
                    if m["role"] == "user"
                    and "original_pair_unconfirmed" in (m.get("content") or "")
                ],
            )
            trace.append(row)
        totals = bill.totals(trace)
        assert totals["input_tokens"] <= p.CAP
        group = (
            ("transfer" if external else "learn" if case == "learn" else "draft")
            + "-"
            + arm
        )
        groups[group].extend(trace)
        grade = grades[tag]["items"]
        assert len(grade) == (2 if external else 5) and set(grade) <= {0, 1}
        details = prior.previous.behavior(wire, run)
        if external:
            hit = next(m for m in details["visible_hits"] if m["decision"] == 2)
            assert hit["claim"] == NOTES[arm] and hit["status"] == "sources_unchanged"
            assert hit["memory_id"] == p.load_json(folder / "source.json")["memory_id"]
        else:
            for path, field in ((p.OUTPUT, "dispatch"), (p.ARCHIVE, "desk")):
                assert (
                    masked[tag][field]
                    == (folder / "project" / path).read_bytes().decode()
                )
            last = p.versions({p.OUTPUT: masked[tag]["dispatch"]})[p.OUTPUT]
            details.update(
                rewritten=last != original[p.OUTPUT],
                archive_preserved=masked[tag]["desk"] == files[p.ARCHIVE],
                readback=any(
                    r["path"] == p.OUTPUT and r["digest"] == last and r["auto"]
                    for r in details["reads"]
                ),
            )
        cases[case + "-" + arm] = {
            "id": tag,
            "answer_form": "missing"
            if answer is None
            else "unexecuted_markup"
            if markup
            else "text",
            "grade": sum(grade),
            "action": grade[0],
            "seconds": run["seconds"],
            "failures": run["failures"],
            "requests": trace,
            "totals": totals,
            "delegations": prior.called(wire),
            **details,
        }
    assert not supplier
    return {
        "pins": pins,
        "revoked": True,
        "matched": sum(map(len, groups.values())),
        "groups": {a: bill.totals(records) for a, records in groups.items()},
        "cases": cases,
    }


if __name__ == "__main__":
    if not __debug__:
        raise ValueError("enable assertions")
    parser = argparse.ArgumentParser()
    parser.add_argument("root", type=Path)
    result = analyze(parser.parse_args().root)
    p.write_json(HERE / "usage.json", result)
    print(result["matched"])
