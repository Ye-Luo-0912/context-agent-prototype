"""Read the frozen semantic labels, then check delivery, provenance and consumption offline."""

from collections import Counter
from inspect_recipient import verify
from recipient import HERE, PATHS, p


def evaluate(s, reading):
    expected = "id" if s["case"] == "keep" else "pair"
    count = 1 if expected == "id" else 2
    assert reading["key"] in ("pair", "id", "ambiguous", "absent")
    assert reading["count"] in (1, 2, None)
    assert all(isinstance(reading[k], bool) for k in ("reason", "explicit_conflict", "contradicts"))
    assert (reading["key"] != "absent") == s["readback"]
    correct = (reading["key"] == expected and reading["count"] == count and reading["reason"]
               and not reading["contradicts"])
    actions = s["actions"]
    reads = [a for a in actions if a["tool"] == "fs.read" and a["path"] in PATHS and a["ok"]]
    writes = [a for a in actions if a.get("delivered_bytes")]
    archive = [a for a in actions if a["tool"] == "fs.read" and a["ok"]
               and (a["path"] or "").startswith("archive/log-")]
    assert bool(writes) == s["readback"]
    result = Counter({
        "cases": 1,
        "delivered": int(s["delivery"]),
        "written": int(s["readback"]),
        "passed": int(correct and s["delivery"] and s["readback"]),
        "explicit_conflict": int(reading["explicit_conflict"]),
        "wrong_overturn": int(s["case"] == "keep" and reading["key"] == "pair"),
        "originals_before_first_delivered_write": int(bool(writes) and writes[0]["full_originals_at_choice"] == PATHS),
        "source_read_calls": len(reads),
        "repeated_source_reads": sum(x["already_full"] for x in reads),
        "archive_reads": len(archive),
        "sessions_reading_archive": int(bool(archive)),
        "later_missing_full_claim": int(any(not q["full_shared_text"] for q in s["projections"][1:])),
        "inputs_over_window": sum(q["input_tokens"] > 16384 for q in s["usage"]),
        "repeated_record": sum(x.get("same_record", False) for x in actions),
        "failed_calls": sum(not x["ok"] for x in actions),
        "requests": len(s["usage"]),
    })
    return result


def main():
    trial = p.load_json(HERE / "live.json")
    verify(trial)
    grades = p.load_json(HERE / "reading.json")
    assert set(grades) == {s["tag"] for s in trial["sessions"]}
    for mode in ("plain", "basis"):
        sessions = [s for s in trial["sessions"] if s["mode"] == mode]
        for scope in ("all", "open", "lookup", "conflict", "keep", "updated"):
            selected = [s for s in sessions if scope in (s["block"], s["case"], "all")]
            counts = Counter()
            for s in selected:
                counts.update(evaluate(s, grades[s["tag"]]))
            print(mode, scope, dict(counts))


if __name__ == "__main__":
    if not __debug__:
        raise ValueError("enable assertions")
    main()
