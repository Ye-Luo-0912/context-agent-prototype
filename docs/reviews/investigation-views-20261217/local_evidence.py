"""Compare the Windows and Ubuntu local traces. Strip environment and request identifiers."""
import argparse
import json
from pathlib import Path
import re


def get(path):
    return json.loads(path.read_bytes())


def stats(path):
    suites = re.findall(r"test result: ok. (\d+) passed; (\d+) failed; (\d+) ignored;",
                        path.read_text("utf-8"))
    assert suites and all(failed == "0" for _, failed, _ in suites)
    return dict(passed=sum(int(s[0]) for s in suites), ignored=sum(int(s[2]) for s in suites),
                suites=len(suites))


def read(root, logs):
    binary = get(root / "views1/check.json")["binary"]

    def checked(path):
        result = get(root / path)
        assert result.pop("binary") == binary
        return result

    stages = checked("views1/check.json")["stages"]
    intervals = checked("ranges3/check.json")
    boundaries = checked("base/controls.json")["checks"]
    assert len(boundaries) == 12
    extra = checked("extra/extra.json")
    all_files = checked("all/full.json")
    assert all(len(t["eventually_visible"]) == 8 for runs in all_files.values() for t in runs)
    controls = checked("causal2/report.json")["controls"]
    assert len(controls) == 15
    for control in controls:
        kind = control["mode"]
        assert control["delivered"] == (kind in ("repeat", "narrow"))
        assert control["written"] == (kind != "refresh")
        assert control["requests"] == (3 if kind == "refresh" else 6)
        if kind in ("changed", "original", "refresh_only"):
            assert any("search results are unconfirmed" in msg for msg in control["failures"])
        if kind == "repeat":
            assert len(control["scans"]) == 2 and all(scan["complete"] for scan in control["scans"])
    matched = []
    for row in get(root / "dry4/results.json"):
        assert row["binary"] == binary and row["status"] == 0 and row["unchanged"]
        assert len(row["choices"]) == len(row["used"]) == 4
        first, after = row["choices"][:2]
        assert first["visible"] == [False, False] and all(after["visible"])
        matched.append({k: row[k] for k in ("session", "seed_packets", "initial_both", "actions",
                                              "file_sha", "answers")} | {
            "decisions": [{k: c[k] for k in ("remaining", "visible", "offered", "full", "views")}
                          for c in row["choices"]]})
    assert len(matched) == 6
    platform = dict(binary=binary, targeted=stats(logs/"tests.log"), project_memory=stats(logs/"integration.log"))
    return platform, dict(recovery=stages, intervals=intervals["wires"]["cold"],
                          local_pairs=matched, search_replay=controls,
                          boundaries=sorted(boundaries), extra=sorted(extra), all_files=all_files)


if __name__ == "__main__":
    if not __debug__:
        raise RuntimeError("enable assertions")
    parser = argparse.ArgumentParser()
    parser.add_argument("--windows", type=Path, required=True)
    parser.add_argument("--logs", type=Path, required=True)
    parser.add_argument("--ubuntu", type=Path, required=True)
    args = parser.parse_args()
    win, a = read(args.windows, args.logs)
    linux, b = read(args.ubuntu, args.ubuntu)
    assert a == b
    with Path(__file__).with_name("local.json").open("x", encoding="utf-8", newline="\n") as out:
        json.dump({"windows": win, "ubuntu": linux, "common": a}, out, ensure_ascii=False, indent=2)
        out.write("\n")
