"""Offline join of the registered arms, masked assessments, requests and accounting."""

import argparse
import json
from decimal import Decimal
from pathlib import Path

from run import HERE, load_driver


def collect(frozen):
    trial, audit = load_driver(frozen)
    from blind import controls, packet

    def read(name):
        return trial.load(HERE / (name + ".json"))

    outcomes = read("outcomes")
    assert outcomes["live"]
    assert (
        outcomes["binary_sha256"]
        == read("native")["platforms"]["windows"]["binary_sha256"]
    )
    cases = {r["case"] + "/" + r["arm"]: r for r in outcomes["cases"]}
    key = read("assignment")
    records = cases | dict(controls())
    ratings = read("blind-ratings")["ratings"]
    assert len(records) == len(key) == len(ratings) == 6
    assert set(records) == {v["identity"] for v in key.values()}
    assert set(key) == {r["blind_id"] for r in ratings}
    scores = {}
    for r in ratings:
        masked = key[r["blind_id"]]
        name = masked["identity"]
        payload = packet(records[name])
        assert (
            r["packet_sha256"] == masked["packet_sha256"] == trial.content_hash(payload)
        )
        for phase in ("day", "evening"):
            delivered = payload[phase]["delivered"]
            assert r[phase + "_delivered"] == delivered
            passed = delivered and all(r[phase + "_checks"].values())
            if phase == "evening":
                passed = passed and payload["observed_changed_source"]
            assert passed == r[phase + "_pass"]
        assert r["complete"] == (r["day_pass"] and r["evening_pass"])
        scores[name] = r
    assert scores["positive-control"]["complete"]
    assert not scores["negative-control"]["complete"]

    paid = read("settlement")
    traces = read("origin-checks")
    assert set(traces) == set(cases)
    assert paid["model"] == trial.UPSTREAM_MODEL and paid["scope_revoked"]
    assert set(paid["arms"]) == {k.replace("/", "-") for k in cases}
    results = {}
    used = set()
    for arm in ("baseline", "candidate"):
        charges = []
        rows = []
        for name, case in cases.items():
            if case["arm"] != arm:
                continue
            assert case["binary_sha256"] == outcomes["binary_sha256"][arm]
            assert case["same_task"] and case["restored"]
            group = paid["arms"][name.replace("/", "-")]
            assert not group["rejections"]
            assert group["totals"] == audit.phase_totals(group["rows"])
            assert len(group["rows"]) <= trial.LIMIT
            assert group["totals"]["all"]["input_tokens"] <= trial.LIVE_INPUT
            charges.extend(group["rows"])
            trace = traces[name]
            for phase, data in trace.items():
                billed = [r for r in group["rows"] if r["phase"] == phase]
                assert len(billed) == len(data["wire"]) == case[phase]["requests"]
                assert [r["ordinal"] for r in billed] == list(range(1, len(billed) + 1))
            cold = trace["evening"]
            repeat = [
                r
                for r in cold["reads"]
                if r["same_as_day"] and r["path"] in trial.SOURCES
            ]
            assert len(repeat) == case["additional_identical_source_reads"]
            rechecks = [c for t in trace.values() for c in t["rechecks"]]
            rows.append(
                {
                    "case": case["case"],
                    "blind_id": scores[name]["blind_id"],
                    "complete": scores[name]["complete"],
                    "delivered_shifts": sum(case[p]["delivered"] for p in trace),
                    "model_calls_to_tools": sum(
                        sum(t["tools"]["model"].values()) for t in trace.values()
                    ),
                    "successful_rechecks_visible": sum(
                        c["ok"] and c["on_wire"] for c in rechecks
                    ),
                    "auto_rechecks": len(rechecks),
                    "repeat_original_reads": len(repeat),
                    "repeat_physical_original_reads": sum(
                        r["physical_read"] is True for r in repeat
                    ),
                    "cold_restored_bytes": [w["restored_bytes"] for w in cold["wire"]],
                    "cold_label_bytes": sum(w["label_bytes"] for w in cold["wire"]),
                    "native_seconds": round(
                        sum(case[p]["elapsed_seconds"] for p in trace), 3
                    ),
                }
            )
        for req in charges:
            assert req["response_sha256"] not in used
            used.add(req["response_sha256"])
        assert paid["totals"][arm] == audit.phase_totals(charges)
        results[arm] = {
            "cases": rows,
            "complete": sum(r["complete"] for r in rows),
            "cache_read_percent": {
                phase: round(100 * t["cache_read_tokens"] / t["input_tokens"], 2)
                for phase, t in paid["totals"][arm].items()
                if t["input_tokens"]
            },
        }
    assert len(used) == paid["matched_requests"]
    delta = {}
    for phase, a in paid["totals"]["baseline"].items():
        b = paid["totals"]["candidate"][phase]
        delta[phase] = {
            k: float(round((Decimal(b[k]) / Decimal(a[k]) - 1) * 100, 2))
            for k in (
                "input_tokens",
                "input_without_cache_read",
                "output_tokens",
                "allowance",
                "relay_elapsed_ms",
            )
            if Decimal(a[k])
        }
    return {
        "results": results,
        "candidate_percent_change": delta,
        "matched_requests": len(used),
    }


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--frozen", type=Path, required=True)
    p.add_argument("--output", type=Path)
    args = p.parse_args()
    summary = collect(args.frozen)
    if args.output:
        with args.output.open("x", encoding="utf8", newline="\n") as stream:
            json.dump(summary, stream, ensure_ascii=False, indent=2)
            stream.write("\n")
    else:
        assert summary == json.loads((HERE / "summary.json").read_bytes())
        print("Masked ratings, wire summaries and settlement verified.")
