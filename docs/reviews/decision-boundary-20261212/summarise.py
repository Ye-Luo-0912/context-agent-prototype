"""Join masked ratings to paired native results without new supplier traffic."""

import argparse
import json
from decimal import Decimal
from hashlib import sha256
from pathlib import Path

from compare import ARMS, HERE, load_driver
from settle import masked


def summarise(frozen):
    t, driver = load_driver(frozen)
    scores = t.load(HERE / "ratings.json")
    key = t.load(HERE / "assignment.json")
    rows = t.load(HERE / "outcomes.json")
    paid = t.load(HERE / "settlement.json")
    registered = t.load(HERE / "admission.json")["windows"]
    run = t.load(HERE / "measurement.json")
    seed = run["seed"]
    assert run["live"] and run["paid_primers"] == 0 and run["model"] == t.UPSTREAM_MODEL
    assert run["script_sha256"] == registered["script_sha256"]
    assert run["binaries"] == registered["binaries"]
    for field in ("source", "batches", "files", "input_left", "decisions_left"):
        assert seed[field] == registered["seed"][field]
    assert len(run["schedule"]) == len(rows) == 2 * len(ARMS)
    for slot, row in zip(run["schedule"], rows, strict=True):
        assert all(row[k] == v for k, v in slot.items())
        assert row["state_sha256"] == seed["state"]
        assert row["config_sha256"] == seed["settings"] and row["restored_task"]
        path, text, _ = t.CHANGES[row["case"]]
        assert row["initial_files"] == seed["files"] | {
            path: sha256(text.encode()).hexdigest()
        }
    assert paid["scope_revoked"] and paid["model"] == t.UPSTREAM_MODEL
    identities = dict(masked(t, rows))
    assert len(scores) == len(key) == len(identities) == 10
    assert set(identities) == {v["identity"] for v in key.values()}
    matched = {}
    for score in scores:
        item = key[score["id"]]
        name = item["identity"]
        payload = identities[name]
        assert item["sha256"] == score["sha256"] == t.content_hash(payload)
        assert score["pass"] == (
            payload["delivered"]
            and payload["observed"]
            and all(score["checks"].values())
        )
        assert name not in matched
        matched[name] = score
    assert (
        matched["positive-control"]["pass"] and not matched["negative-control"]["pass"]
    )
    actual = {}
    used = set()
    for label in ARMS:
        current = []
        cases = []
        for name in ["diagnosis", "release"]:
            row = next(r for r in rows if r["case"] == name and r["arm"] == label)
            k = name + "/" + label
            s = matched[k]
            charges = paid["cases"][k]
            batch = charges["rows"]
            assert len(batch) == len(row["views"]) <= seed["decisions_left"]
            assert driver.billing.totals(batch) == charges["totals"]
            assert charges["totals"]["input_tokens"] <= seed["input_left"]
            for r in batch:
                assert r["response_sha256"] not in used
                used.add(r["response_sha256"])
            current += batch
            cases.append(
                {
                    "case": name,
                    "blind_id": s["id"],
                    "pass": s["pass"],
                    "delivered": row["evening"]["delivered"],
                    "changed_evidence": bool(row["changed_evidence"]),
                    "updated": row["handoff_updated"],
                    "repeat_reads": len(row["repeat_original_reads"]),
                    "model_actions": len(row["model_tools"]),
                    "runtime_actions": len(row["runtime_tools"]),
                    "label_bytes": sum(v["label_bytes"] for v in row["views"]),
                    "restored_bytes": sum(v["restored_bytes"] for v in row["views"]),
                }
            )
        totals = paid["arms"][label]
        for phase, group in [
            ("all", current),
            ("first", [r for r in current if r["ordinal"] == 1]),
            ("following", [r for r in current if r["ordinal"] > 1]),
        ]:
            assert totals[phase] == driver.billing.totals(group) | {
                "elapsed_ms": sum(r["relay_elapsed_ms"] for r in group)
            }
        assert Decimal(totals["all"]["cash"]) == 0
        actual[label] = {
            "cases": cases,
            "qualified": sum(r["pass"] for r in cases),
            "repeated_original_reads": sum(r["repeat_reads"] for r in cases),
            "native_seconds": round(
                sum(r["native_seconds"] for r in rows if r["arm"] == label), 3
            ),
            "cache_read_percent": {
                k: round(v["cache_read_tokens"] * 100 / v["input_tokens"], 2)
                for k, v in totals.items()
                if v["input_tokens"]
            },
            "go_delta_percent": float(
                round(
                    (
                        Decimal(totals["all"]["allowance"])
                        / Decimal(paid["arms"]["previous"]["all"]["allowance"])
                        - 1
                    )
                    * 100,
                    2,
                )
            ),
        }
    assert len(used) == paid["matched_requests"]
    return actual


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--frozen", type=Path, required=True)
    p.add_argument("--output", type=Path)
    args = p.parse_args()
    summary = summarise(args.frozen)
    if args.output:
        with args.output.open("x", encoding="utf8", newline="\n") as f:
            json.dump(summary, f, ensure_ascii=False, indent=2)
            f.write("\n")
    else:
        assert summary == json.loads((HERE / "summary.json").read_bytes())
        print("Reproduced the ratings, requests and per-arm totals.")
