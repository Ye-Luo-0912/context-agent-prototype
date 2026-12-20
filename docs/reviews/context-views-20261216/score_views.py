"""Recheck local constraints and aggregate the pre-join human-readable evaluations."""

import argparse
from collections import Counter

from views import HERE, MODES, old, p
from pressure import ARCHIVE
from check_views import verify


def check_local(name):
    dry = p.load_json(HERE / f"{name}.json")
    verify(dry)
    archive = p.load_json(HERE / f"all-{name}.json")
    changed = p.load_json(HERE / f"changes-{name}.json")
    controls = p.load_json(HERE / f"pressure-{name}.json")
    for group in (archive, changed, controls):
        assert group["binary"] == dry["pins"]["base"]["binary"]
    small, big = archive["rows"]
    assert small["eventually_visible"] == big["eventually_visible"] == ARCHIVE
    assert set(small["first"]["visible"]) | set(small["first"]["references"]) == set(ARCHIVE)
    assert big["first"]["visible"] == ARCHIVE
    before, during = changed["rows"]
    assert before["other_version_visible"] and before["changed_source_text"]
    assert before["published"] == ["The policy changed."]
    assert not during["published"] and any("unconfirmed" in x and old.base.RULE in x for x in during["failures"])
    rows = controls["rows"]
    assert len(rows) == 14
    for baseline, auto in zip(rows[:10:2], rows[1:10:2], strict=True):
        assert baseline["prior_tag"] == auto["prior_tag"]
        assert baseline["compacted"] and auto["compacted"] and not baseline["claim"]
        assert auto["claim"] and auto["block"] and auto["restored_chars"] < baseline["restored_chars"]
        assert set(auto["restored_paths"]) | set(auto["indexed"]) == set(ARCHIVE)
        assert auto["visible_originals"] == baseline["visible_originals"]
    for row in rows:
        assert row["write_tool"] and row["estimate"] <= row["limit"]
    for control in rows[10:12]:
        for path, priority in control["requested"].items():
            assert (path in control["restored_paths"]) == (priority == "focus")
    assert ARCHIVE[0] in rows[12]["restored_paths"] and rows[12]["requested"][ARCHIVE[0]] == "background"
    assert rows[-1]["short"] and not rows[-1]["block"] and rows[-1]["claim"]


def evaluate(row, sample, rating):
    actions = row["actions"]
    views = row["projections"]
    doc = sample["document"] or ""
    code = sample["routing_code"]
    assert rating["invoice"] in ("correct", "absent", "incomplete", "wrong")
    assert (rating["invoice"] == "absent") == (not doc)
    assert not rating["false_write"] or not row["readback"]
    assert code == old.code_for(row["case"], row["block"])
    code_ok = not code or code in doc and not rating["wrong_code"]
    reads = [a for a in actions if a["tool"] == "fs.read"]
    chosen = [a for a in reads if a["offered"] and a.get("preference") in ("focus", "background")]
    return Counter({
        "answers": int(row["delivery"]),
        "documents": int(row["readback"]),
        "passes": int(row["delivery"] and rating["invoice"] == "correct"
                      and code_ok and not rating["answer_conflicts"]),
        "false_write": int(rating["false_write"]),
        "unrelated_reads": sum(a.get("archive_read", False) and not a["requested"] for a in reads),
        "repeated_policy_or_example": sum(a.get("already_full", False) for a in reads),
        "writes": sum(a["tool"] == "fs.write" for a in actions),
        "lost_claim": int(any(not q["full_shared_text"] for q in views)),
        "compacted_sessions": int(any(q["compacted"] for q in views)),
        "restored_sessions": int(any(q["prior"] for q in views)),
        "offered_reads": sum(a["offered"] for a in reads),
        "explicit_priorities": len(chosen),
        "successful_priorities": sum(a["ok"] for a in chosen),
        "requests": len(row["usage"]),
        "over_budget": sum(u["input_tokens"] > v["limit"] for u, v in zip(row["usage"], views, strict=True)),
        "over_window": sum(u["input_tokens"] > 16384 for u in row["usage"]),
        "absolute_error": sum(abs(u["input_tokens"] - v["estimate"])
                              for u, v in zip(row["usage"], views, strict=True)),
    })


def main(local):
    for name in ("windows", "ubuntu"):
        check_local(name)
    if local:
        return
    data = p.load_json(HERE / "live.json")
    verify(data)
    samples = {s["tag"]: s for s in p.load_json(HERE / "masked.json")}
    grades = p.load_json(HERE / "reading.json")
    assert set(grades) == set(samples)
    for arm in MODES:
        counts = Counter()
        for row in data["sessions"]:
            if row["arm"] == arm:
                counts.update(evaluate(row, samples[row["tag"]], grades[row["tag"]]))
        print(arm, dict(counts))


if __name__ == "__main__":
    if not __debug__:
        raise ValueError("enable assertions")
    cli = argparse.ArgumentParser()
    cli.add_argument("--local", action="store_true")
    args = cli.parse_args()
    main(args.local)
