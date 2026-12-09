"""Collect reproducible native findings. All inputs are existing local traces."""

import argparse
import json
import re
from hashlib import sha256
from pathlib import Path

from recount import (
    judge_probes,
    load,
    note_trials,
    open_results,
    review_and_cache,
    three_tasks,
)


def read(path):
    return json.loads(path.read_bytes())


def digest(item):
    return sha256(json.dumps(item, sort_keys=True).encode()).hexdigest()


def integration(root, name):
    text = (root / (name + ".log")).read_text(encoding="utf8", errors="replace")
    counts = re.findall(
        r"^test result: ok\. (\d+) passed; 0 failed; (\d+) ignored; 0 measured; 0 filtered out;",
        text,
        re.MULTILINE,
    )
    assert len(counts) == 1
    if name == "turn":
        assert (
            "tb157_thousand_dialogue_turns_keep_scoped_amendments_through_gc_and_cold_restore ... ok"
            in text
        )
    passed, ignored = map(int, counts[0])
    return {"passed": passed, "failed": 0, "ignored": ignored}


def window_stats(root):
    trace = read(root / "window/summary.json")
    assert trace["archive_holdout"]["archived_background_fetched"]
    result = {}
    for mode, arm in trace["long"].items():
        assert not arm["execution"]["failures"]
        result[mode] = {}
        for stage in ("before_roll", "after_roll", "cold_resume"):
            rows = [row for row in arm["geometry"] if row["stage"] == stage]
            result[mode][stage] = {
                "requests": len(rows),
                "message_bytes": sum(r["bytes"] for r in rows),
                "adjacent_equal_message_bytes": sum(r["prefix_bytes"] for r in rows),
            }
    return result


def check_native(root, platform):
    baseline = (
        load("task-note-revision-history-20261209")["manifest"]["candidate_sha256"]
        if platform == "windows"
        else load("task-note-revision-history-20261209", "ubuntu-final.json")[
            "linux_binary_sha256"
        ]
    )
    candidate = load("task-note-evidence-projection-20261209")[platform][
        "binary_sha256"
    ]
    matrix = root / "matrix"
    runs = read(matrix / "matrix.json")
    assert (
        runs["binary_sha256"] == candidate
        and len(runs["cases"]) == 8
        and not any(runs["cases"].values())
    )
    assert len(read(matrix / "review/summary.json")) == 18
    assert (
        b"24 late-edit cases, five controls and additional scope checks passed"
        in (matrix / "reply.log").read_bytes()
    )
    assertions = []
    readbacks = []
    for name, expected in (("baseline", baseline), ("candidate", candidate)):
        run = read(root / name / "summary.json")
        assert run["binary_sha256"] == expected
        results = run["results"]
        # Also accept the two independent batches used in the original audit.
        if "current_note" not in results:
            supplement = read(root / (name + "-final") / "summary.json")
            assert supplement["binary_sha256"] == expected
            results.update(supplement["results"])
        assert sum(map(len, results.values())) == 32
        confirmed = read(root / name / "readback.json")[
            "current_directive_stale_deliveries"
        ]
        found = [
            suite + "/" + case
            for suite, rows in results.items()
            for case, row in rows.items()
            if row.get("stale_current_delivery")
        ]
        assert sorted(confirmed) == sorted(found)
        readbacks.append(confirmed)
        assertions.append(results)
    assert assertions[0] == assertions[1], "Report divergent observations separately."
    assert readbacks[0] == readbacks[1]
    return {
        "baseline_binary": baseline,
        "candidate_binary": candidate,
        "probe_outcomes_sha256": digest(assertions[0]),
        "independently_reopened_stale_current_answers_per_build": readbacks[0],
        "native_matrix_exit_codes": runs["cases"],
        "turn": integration(root, "turn"),
        "autonomous_execution": integration(root, "autonomy"),
        "window_switch_off_on": window_stats(matrix),
        "resume": read(matrix / "resume/summary.json")["arms"],
    }, assertions[0]


def old_wire(root):
    # Count only exact request bodies matched to the already reconciled receipts.
    previous = load("task-note-evidence-projection-20261209", "go-live-evidence.json")
    result = {}
    for arm in previous["arms"]:
        if arm["mode"] != "cold":
            continue
        run = root / ("cold-" + arm["variant"])
        requests = read(run / "decision-wire.json")
        meter = read(run / "meter/wire.json")["attempts"]
        schemas = [json.dumps(request["tools"]).encode() for request in requests]
        for request, entry, receipt in zip(
            requests, meter, arm["receipts"], strict=True
        ):
            data = json.dumps(request).encode()
            assert sha256(data).hexdigest() == entry["request_sha256"]
            assert len(data) == receipt["wire_bytes"]
            assert entry["response_id_sha256"] == receipt["response_sha256"]
        first = requests[0]["messages"]
        result[arm["variant"]] = {
            "matched_requests": len(requests),
            "first_tools_bytes": len(schemas[0]),
            "first_notes_message_bytes": sum(
                len(json.dumps(m).encode())
                for m in first
                if m.get("name") == "task_notes"
            ),
            "first_reference_catalog_message_bytes": sum(
                len(json.dumps(m).encode())
                for m in first
                if (m.get("content") or "").startswith("EXTERNAL CONTEXT")
            ),
            "all_tools_bytes": sum(map(len, schemas)),
            "identical_schemas_after_first": len(set(schemas[1:])) == 1,
            "total_bytes": sum(r["wire_bytes"] for r in arm["receipts"]),
        }
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--windows", type=Path, required=True)
    parser.add_argument("--ubuntu", type=Path, required=True)
    parser.add_argument(
        "--previous-live",
        type=Path,
        help="Optional original Go captures for the exact wire breakdown",
    )
    parser.add_argument("--output", type=Path, required=True)
    args = parser.parse_args()
    windows, outcomes = check_native(args.windows, "windows")
    ubuntu, other = check_native(args.ubuntu, "ubuntu")
    assert outcomes == other, "Report platform differences separately."
    result = {
        "source": {
            "baseline": "b7fa0d5155ed732dbebc9d86f0d29f523ac02070",
            "candidate": "9f5425e1f1e5524d5a9aa2ef8e96be6c521e5ba4",
        },
        "new_supplier_requests": 0,
        "windows": windows,
        "ubuntu": ubuntu,
        "identical_outcomes_on_both_versions_and_platforms": outcomes,
        "synthetic_wrong_answers": judge_probes(),
        "recount_of_prior_experiments": {
            "delegation": open_results(),
            "cache": review_and_cache(),
            "experience": three_tasks(),
            "notes": note_trials(),
        },
    }
    if args.previous_live:
        result["previous_cold_request_geometry"] = old_wire(args.previous_live)
    with args.output.open("x", encoding="utf8", newline="\n") as target:
        json.dump(result, target, ensure_ascii=False, indent=2)
        target.write("\n")


if __name__ == "__main__":
    main()
