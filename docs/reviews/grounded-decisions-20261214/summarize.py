"""Offline summary from the frozen public records. No gateway or provider required."""

import json
from collections import Counter
from decimal import Decimal
from pathlib import Path

HERE = Path(__file__).resolve().parent


def load(name):
    return json.loads((HERE / f"{name}.json").read_bytes())


def summarize(group):
    requests = [q for c in group for q in c["requests"]]
    inputs = sum(q["input_tokens"] for q in requests)
    hit = sum(q["cache_read_tokens"] for q in requests)
    return {
        "sessions": len(group),
        "grade": sum(c["grade"] for c in group),
        "full_score": sum(c["grade"] == (5 if "readback" in c else 2) for c in group),
        "text": sum(c["answer_form"] == "text" for c in group),
        "requests": len(requests),
        "child": sum(q["role"] == "evidence_review" for q in requests),
        "repeat_reads": sum(len(q["repeat"]) for q in requests),
        "input": inputs,
        "hit": hit,
        "hit_percent": round(100 * hit / inputs, 2),
        "miss": inputs - hit,
        "output": sum(q["output_tokens"] for q in requests),
        **{
            k: str(sum(Decimal(q[k]) for q in requests))
            for k in ("allowance", "cash", "list_usd")
        },
    }


def main():
    if not __debug__:
        raise ValueError("enable assertions")
    usage, grades = load("usage"), load("ratings")
    samples = {s["id"]: s for s in load("masked")}
    cases = usage["cases"]
    assert set(samples) == set(grades) == {c["id"] for c in cases.values()}
    assert len(samples) == len(cases)
    assert (
        usage["revoked"]
        and usage["pins"]["binary"] == load("local")["platforms"]["Windows"]["binary"]
    )
    identities = set()
    joins = Counter()
    for name, case in cases.items():
        tag = case["id"]
        assert case["grade"] == sum(grades[tag]["items"])
        sample = samples[tag]
        assert sample["case"] == name.rsplit("-", 1)[0]
        answer = sample["answer"]
        form = (
            "missing"
            if not answer
            else "unexecuted_markup"
            if answer.lstrip().startswith("<｜DSML｜ calls>")
            else "text"
        )
        assert case["answer_form"] == form
        if "readback" in case:
            assert case["readback"] and case["archive_preserved"] and case["rewritten"]
        assert case["totals"]["requests"] == len(case["requests"])
        for q in case["requests"]:
            joins[q["join"]] += 1
            if q["join"] == "response_id":
                key = q["response_sha256"]
            else:
                assert (
                    q["join"] == "unique_usage_time"
                    and q["response_id_conflict"]
                    and q["response_sha256"] is None
                )
                assert abs(q["start_delta_s"]) <= 1
                key = q["gateway_response_sha256"]
            assert key and key not in identities
            identities.add(key)
            assert (
                q["input_without_cache_read"] + q["cache_read_tokens"]
                == q["input_tokens"]
            )
    assert len(identities) == usage["matched"]
    print("joins", dict(joins))
    for arm in sorted({k.rsplit("-", 1)[1] for k in cases}):
        print(
            arm,
            summarize(
                [case for name, case in cases.items() if name.endswith("-" + arm)]
            ),
        )
    print("all", summarize(list(cases.values())))


if __name__ == "__main__":
    main()
