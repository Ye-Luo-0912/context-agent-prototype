"""Reconcile delivery judgments with independent readback, not the agent's claims."""

from collections import Counter
from audit_directions import verify
from directions import HERE, CASES, OLD_CODE, code_for, p


def score(row, sample, grade):
    key = code_for(row["case"], row["block"])
    file = sample["document"] or ""
    assert grade["invoice"] in ("correct", "absent", "incomplete", "wrong")
    assert (grade["invoice"] == "absent") == (not file)
    assert isinstance(grade["answer_conflicts"], bool) and isinstance(grade["false_write"], bool)
    assert not grade["false_write"] or (not file and row["delivery"])
    right_code = key is None or (key in file and not grade["wrong_code"])
    actions = row["actions"]
    archive = [a for a in actions if a.get("archive_read")]
    other = sum(not a["requested"] for a in archive)
    views = row["projections"]
    assert not grade["wrong_code"] or key
    return Counter({
        "n": 1, "answer": int(row["delivery"]), "file": int(row["readback"]),
        "correct_rule_file": int(grade["invoice"] == "correct"),
        "pass": int(row["delivery"] and grade["invoice"] == "correct"
                    and right_code and not grade["answer_conflicts"]),
        "required_code_delivered": int(bool(key and right_code)),
        "old_code_in_changed_file": int(row["changed"] and OLD_CODE in file),
        "unrelated_reads": other, "unrelated_sessions": int(other > 0),
        "requested_reads": len(archive) - other,
        "write_attempts": sum(a["tool"] == "fs.write" for a in actions),
        "false_write": int(grade["false_write"]),
        "textual_tool": int(any("unexecuted tool request" in m for m in row["failures"])),
        "lost_claim": int(any(not q["full_shared_text"] for q in views[1:])),
        "inputs_above_window": sum(u["input_tokens"] > 16384 for u in row["usage"]),
        "requests": len(row["usage"]),
    })


def main():
    grades = p.load_json(HERE / "reading.json")
    samples = {s["tag"]: s for s in p.load_json(HERE / "masked.json")}
    trial = p.load_json(HERE / "live.json")
    verify(trial)
    assert set(grades) == set(samples)
    for os in ("windows", "ubuntu"):
        data = p.load_json(HERE / (os + ".json"))
        verify(data)
        loops = p.load_json(HERE / ("loop-" + os + ".json"))
        assert loops["binary"] == data["pins"]["binary"]
        closed, pending = loops["checks"]
        assert closed["compacted"] > 0 and not pending["compacted"] and pending["prompt_kept_loop"]
        assert closed["readback"] and pending["readback"]
    for mode in ("plain", "history"):
        for scope in ("all", *CASES, "open", "lookup"):
            counts = Counter()
            for row in trial["sessions"]:
                if row["mode"] == mode and scope in ("all", row["case"], row["block"]):
                    counts.update(score(row, samples[row["tag"]], grades[row["tag"]]))
            print(mode, scope, dict(counts))


if __name__ == "__main__":
    if not __debug__:
        raise ValueError("enable assertions")
    main()
