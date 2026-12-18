"""Rejoin the blinded assessment, role traces and settled usage offline."""

import argparse
import json
from decimal import Decimal
from hashlib import sha256
from pathlib import Path

from inspect_run import HERE, SCHEDULE, change, masked, original, totals


def verify(frozen):
    t, driver = original.load_driver(frozen)

    def read(name):
        return t.load(HERE / (name + ".json"))

    run = read("measurement")
    native = read("native")
    rows = read("outcomes")
    roles = read("traces")
    charges = read("settlement")
    seed = run["seed"]
    assert run["binary"] == native["windows"]["binary"]
    assert run["script_sha256"] == native["script_sha256"]
    assert (
        run["live"]
        and run["model"] == charges["model"] == t.UPSTREAM_MODEL
        and charges["scope_revoked"]
    )
    assert seed["decisions_left"] == 4 and seed["input_left"] == 130947
    assert [(r["case"], r["arm"]) for r in rows] == [
        (case, label) for case, order in SCHEDULE for label in order
    ]
    inputs = dict(masked(t, rows))
    grades = read("ratings")
    by_name = {}
    key = read("assignment")
    assert len(grades) == len(key) == len(inputs) == 10
    for r in grades:
        k = key[r["id"]]
        name = k["identity"]
        assert name not in by_name
        packet = inputs[name]
        assert k["sha256"] == r["sha256"] == t.content_hash(packet)
        assert set(r["checks"]) == {"decision", "conditions", "cause", "actions"}
        assert r["qualified"] == (
            packet["observed"] and packet["delivered"] and all(r["checks"].values())
        )
        by_name[name] = r
    assert (
        by_name["positive-control"]["qualified"]
        and not by_name["negative-control"]["qualified"]
    )
    used = set()
    assessments = {"solo": [], "review": []}
    amounts = {"solo": [], "review": []}
    for slot, r in zip(run["schedule"], rows, strict=True):
        assert all(r[k] == v for k, v in slot.items())
        assert (
            r["state_sha256"] == seed["state"]
            and r["config_sha256"] == seed["settings"]
        )
        path, text, _ = change(t, r["case"])
        assert r["initial_files"] == seed["files"] | {
            path: sha256(text.encode()).hexdigest()
        }
        name = r["case"] + "/" + r["arm"]
        verdict = by_name[name]
        trace = roles[name]
        bill = charges["cases"][name]
        batch = bill["rows"]
        assert [x["role"] for x in batch] == trace["roles"]
        indices = [
            n for n, role in enumerate(trace["roles"], 1) if role == "evidence_review"
        ]
        assert indices == r["child_indices"] and len(indices) <= int(
            r["arm"] == "review"
        )
        assert (
            len(batch) == r["requests"] <= seed["decisions_left"]
            and len(batch) - len(indices) == r["parent_calls"]
        )
        assert (
            driver.billing.totals(batch) == bill["totals"]
            and bill["totals"]["input_tokens"] <= seed["input_left"]
        )
        for i, x in enumerate(batch, 1):
            assert x["ordinal"] == i and x["last"] == (i == len(batch))
            assert x["response_sha256"] not in used
            used.add(x["response_sha256"])
        amounts[r["arm"]] += batch
        assert [v["request"] for v in trace["reports"]] == [
            i for i, _ in r["parent_handoffs"]
        ]
        useful = any(
            v["quotes"] > 0 and v["scope"] == 3 and not v["partial"]
            for v in trace["reports"]
        )
        assessments[r["arm"]].append(
            {
                "case": r["case"],
                "masked": verdict["id"],
                "delivered": r["evening"]["delivered"],
                "answer_ok": verdict["qualified"],
                "handoff_ok": verdict["qualified"]
                and r["handoff_updated"]
                and verdict["file_consistent"],
                "handoff_updated": r["handoff_updated"],
                "child": len(indices),
                "full_report_with_quotes": useful,
                "change_seen": bool(r["changed_evidence"]),
                "repeat_reads": len(r["repeat_original_reads"]),
                "actions": len(r["model_tools"]),
                "rechecks": len(r["runtime_tools"]),
                "seconds": r["native_seconds"],
            }
        )
    assert len(used) == charges["matched_requests"]
    out = {}
    for arm, entries in assessments.items():
        prices = totals(driver.billing, amounts[arm])
        assert prices == charges["arms"][arm]
        n = sum(e["handoff_ok"] for e in entries)
        costs = prices["all"]
        out[arm] = {
            "cases": entries,
            **{
                k: sum(e[k] for e in entries)
                for k in (
                    "delivered",
                    "answer_ok",
                    "handoff_ok",
                    "handoff_updated",
                    "child",
                    "full_report_with_quotes",
                    "change_seen",
                    "repeat_reads",
                    "actions",
                    "rechecks",
                )
            },
            "native_seconds": round(sum(e["seconds"] for e in entries), 3),
            "cache_read_percent": round(
                100 * costs["cache_read_tokens"] / costs["input_tokens"], 2
            ),
            "allowance_per_qualified_handoff": str(Decimal(costs["allowance"]) / n)
            if n
            else None,
        }
    return out


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--frozen", type=Path, required=True)
    p.add_argument("--output", type=Path)
    a = p.parse_args()
    data = verify(a.frozen)
    if a.output:
        with a.output.open("x", encoding="utf8", newline="\n") as f:
            json.dump(data, f, ensure_ascii=False, indent=2)
            f.write("\n")
    else:
        assert json.loads((HERE / "summary.json").read_bytes()) == data
        print(
            "Matched source transitions, blinded grades, native roles and gateway totals."
        )
