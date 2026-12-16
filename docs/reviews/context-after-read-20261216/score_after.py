"""Offline verification of delivery ratings, complete bodies, actions and measured usage."""

from collections import Counter
from after_read import FLAGS, HERE, old, p
from audit_read_views import verify, check_controls

PATHS = [f"archive/log-{i}.txt" for i in range(8)]


def check_local(name):
    dry = p.load_json(HERE / f"{name}.json")
    verify(dry)
    diagnostic = p.load_json(HERE / f"comparison-{name}.json")
    measured = diagnostic["measured"]
    revised = diagnostic["revised"]
    assert measured["binary"] == dry["pins"]["prior"]["base"]["binary"]
    extra = diagnostic["extra"]
    assert extra["binary"] == revised["binary"]
    assert extra["before"]["other_version_visible"] and extra["before"]["changed_source_text"]
    assert not extra["during"]["published"] and extra["during"]["failures"]
    assert not extra["denied"]["view_actions"][0]["ok"]
    assert extra["accepted"]["view_actions"][0]["ok"]
    assert "log-0.txt" in extra["accepted"]["packets"][2]["full"]
    check_controls({"pins": {"prior": {"base": {"binary": revised["binary"]}}},
                    "controls": diagnostic["revised_controls"]})
    assert len(measured["named_by_view"][0]["eventually_visible"]) < len(PATHS)
    for profile in (measured, revised):
        for row in profile["named"] + profile["by_view"]:
            assert row["eventually_visible"] == PATHS
    for row in revised["named_by_view"]:
        assert row["reads"] == len(PATHS)
        assert sorted(set().union(*row["after_batch"])) == row["eventually_visible"] == PATHS
    assert revised["named_by_view"][0]["views"] == 3 and revised["named_by_view"][1]["views"] == 0


def count(row, item, grade):
    code = item["routing_code"]
    assert code == old.code_for(row["case"], row["block"])
    assert grade["invoice"] in ("absent", "correct", "incomplete", "wrong")
    assert (grade["invoice"] != "absent") == row["readback"]
    assert not grade["false_write"] or (not row["readback"] and row["delivery"])
    correct = (grade["invoice"] == "correct" and row["delivery"] and row["readback"]
               and not grade["answer_conflicts"] and not grade["wrong_code"]
               and (code is None or code in item["document"]))
    choices = [a for a in row["actions"] if a["tool"] == "context.manage" and a["op"] == "view"]
    reads = [a for a in row["actions"] if a["tool"] == "fs.read" and a["ok"]]
    views = row["projections"]
    return Counter({
        "delivered": int(correct),
        "written": int(row["readback"]),
        "false_write": int(grade["false_write"]),
        "unrelated_reads": sum(a.get("archive_read", False) and not a["requested"] for a in reads),
        "range_requests": sum(a.get("range_requested", False) for a in reads),
        "view_offers": sum(v["view_offered"] for v in views),
        "view_calls": len(choices),
        "accepted": sum(a["ok"] and a.get("binding") is not None for a in choices),
        "received_write": sum(bool((v["files"] or {}).get("named_write_receipts")) for v in views),
        "rolled": int(any(v["compacted"] for v in views)),
        "lost": int(any(not v["full_shared_text"] for v in views)),
        "over_budget": sum(u["input_tokens"] > v["limit"] for v, u in zip(views, row["usage"], strict=True)),
        "over_window": sum(u["input_tokens"] > 16384 for u in row["usage"]),
    })


def main():
    for name in ("windows", "ubuntu"):
        check_local(name)
    trial = p.load_json(HERE / "live.json")
    samples = {s["tag"]: s for s in p.load_json(HERE / "masked.json")}
    grades = p.load_json(HERE / "reading.json")
    assert set(samples) == set(grades)
    verify(trial)
    for name in FLAGS:
        totals = Counter()
        for row in trial["sessions"]:
            if row["arm"] == name:
                totals.update(count(row, samples[row["tag"]], grades[row["tag"]]))
        print(name, dict(totals))
    print(trial["totals"]["all"])


if __name__ == "__main__":
    if not __debug__:
        raise ValueError("enable assertions")
    main()
