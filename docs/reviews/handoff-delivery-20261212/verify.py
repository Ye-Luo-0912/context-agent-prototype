"""Verify the frozen grade joins, per-arm caps, accounting and completed files offline."""

import argparse
import json
from decimal import Decimal
from hashlib import sha256
from pathlib import Path

from adjudicate import HERE, load, packets, schedule, totals
from run import paired


def summary(frozen):
    t, audit = load(frozen)

    def read(name):
        return t.load(HERE / (name + ".json"))

    m, admission, rows = read("measurement"), read("admission"), read("outcomes")
    settlements, traces = read("settlement"), read("traces")
    assert (
        m["live"]
        and m["paid_primers"] == 0
        and m["model"] == settlements["model"] == t.UPSTREAM_MODEL
    )
    assert m["question"] == admission["windows"]["question"] == t.EVENING
    assert (
        m["binaries"] == admission["windows"]["binaries"]
        and m["runner_sha256"] == admission["runner_sha256"]
    )
    assert settlements["scope_revoked"]
    assert [(r["remaining"], r["case"], r["build"]) for r in rows] == schedule()
    assert len(rows) == len(m["schedule"]) == 8
    grades = read("ratings")
    key = read("assignment")
    inputs = dict(packets(t, rows))
    assert len(inputs) == len(key) == len(grades) == 10
    marked = {}
    for score in grades:
        k = key[score["id"]]
        name = k["identity"]
        assert name not in marked
        packet = inputs[name]
        assert k["sha256"] == score["sha256"] == t.content_hash(packet)
        assert set(score["checks"]) == {"decision", "conditions", "cause", "actions"}
        assert score["qualified"] == (
            packet["observed"] and packet["delivered"] and all(score["checks"].values())
        )
        marked[name] = score
    assert (
        marked["positive-control"]["qualified"]
        and not marked["negative-control"]["qualified"]
    )
    groups = {"baseline": [], "candidate": []}
    used = set()
    for slot, row in zip(m["schedule"], rows, strict=True):
        assert all(row[k] == v for k, v in slot.items()) and row["arm"] == "review"
        key = str(row["remaining"])
        seed = m["seeds"][key]
        assert (
            seed["settings"] == row["config_sha256"]
            and seed["state"] == row["state_sha256"]
        )
        assert (
            seed["decisions_left"] == row["remaining"] and seed["input_left"] == 130947
        )
        for k in ["source", "files", "batches", "decisions_left", "input_left"]:
            assert seed[k] == admission["windows"]["seeds"][key][k]
        path, body, _ = paired.change(t, row["case"])
        assert row["initial_files"] == seed["files"] | {
            path: sha256(body.encode()).hexdigest()
        }
        name = row["case"] + "/" + row["build"]
        tr = traces[name]
        bill = settlements["cases"][name]
        batch = bill["rows"]
        assert audit.billing.totals(batch) == bill["totals"]
        assert [r["role"] for r in batch] == tr["roles"]
        assert len(batch) == len(tr["steps"]) == row["requests"] <= row["remaining"]
        assert bill["totals"]["input_tokens"] <= seed["input_left"]
        assert tr["roles"].count("main") == row["parent_calls"]
        assert [
            i for i, r in enumerate(tr["roles"], 1) if r == "evidence_review"
        ] == row["child_indices"]
        assert [h["request"] for h in tr["reports"]] == [
            i for i, _ in row["parent_handoffs"]
        ]
        assert tr["final_readback_seen"] == any(
            h["revision"] == tr["final_revision"] and h["on_wire"]
            for h in tr["readbacks"]
        )
        for i, r in enumerate(batch, 1):
            assert r["response_sha256"] not in used
            used.add(r["response_sha256"])
            assert r["ordinal"] == i and r["last"] == (i == len(batch))
        score = marked[name]
        answer = score["qualified"]
        complete = answer and row["handoff_updated"] and score["file_consistent"]
        groups[row["build"]].append(
            (
                {
                    "case": row["case"],
                    "remaining": row["remaining"],
                    "blind_id": score["id"],
                    "answer": answer,
                    "file_updated": row["handoff_updated"],
                    "complete": complete,
                    "readback_seen": tr["final_readback_seen"],
                    "repeat_reads": len(row["repeat_original_reads"]),
                    "parent": row["parent_calls"],
                    "child": len(row["child_indices"]),
                    "reserved": bool(tr["reserved_before_request"]),
                    "review_with_quotes": any(
                        r["scope"] and r["quotes"] and not r["partial"]
                        for r in tr["reports"]
                    ),
                    "seconds": row["native_seconds"],
                },
                batch,
            )
        )
    assert settlements["matched_requests"] == len(used)

    def aggregate(items):
        entries = [e for e, _ in items]
        requests = [r for _, batch in items for r in batch]
        counts = totals(audit.billing, requests)
        all_costs = counts["all"]
        complete = sum(r["complete"] for r in entries)
        return {
            "results": entries,
            **{
                k: sum(e[k] for e in entries)
                for k in [
                    "answer",
                    "file_updated",
                    "complete",
                    "readback_seen",
                    "repeat_reads",
                    "parent",
                    "child",
                    "reserved",
                    "review_with_quotes",
                ]
            },
            "seconds": round(sum(r["seconds"] for r in entries), 3),
            "cache_read_percent": round(
                100 * all_costs["cache_read_tokens"] / all_costs["input_tokens"], 2
            ),
            "go_per_complete": str(Decimal(all_costs["allowance"]) / complete)
            if complete
            else None,
            "costs": counts,
        }

    result = {}
    for arm, items in groups.items():
        result[arm] = {
            key: aggregate(
                [
                    item
                    for item in items
                    if key == "all" or item[0]["remaining"] == int(key)
                ]
            )
            for key in ("4", "5", "all")
        }
        assert settlements["arms"][arm] == result[arm]["all"]["costs"]
    return result


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--frozen", type=Path, required=True)
    parser.add_argument("--output", type=Path)
    args = parser.parse_args()
    data = summary(args.frozen)
    if args.output:
        with args.output.open("x", encoding="utf8", newline="\n") as f:
            json.dump(data, f, ensure_ascii=False, indent=2)
            f.write("\n")
    else:
        assert data == json.loads((HERE / "summary.json").read_bytes())
        print("Matched state, both budgets, blinded assessments and settled costs.")
