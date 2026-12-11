"""Collect verified local results for both P0 release lines."""

import argparse
import json
from pathlib import Path

from regrade import grade


def read(path):
    return json.loads(path.read_bytes())


def collect(windows, ubuntu, archive, baseline_code, candidate_code):
    old = read(
        Path(__file__).resolve().parents[1]
        / "product-judgment-audit-20261209/evidence.json"
    )
    results = {}
    reference = None
    source_commits = {"baseline": baseline_code, "candidate": candidate_code}
    for platform, root in (("windows", windows), ("ubuntu", ubuntu)):
        results[platform] = {}
        for arm, commit in source_commits.items():
            row = read(root / arm / "verified.json")
            frozen = old[platform]
            expected = set(
                frozen["independently_reopened_stale_current_answers_per_build"]
            )
            assert set(row["prior_failures_reopened"]) == expected
            assert all(
                v["now"] == "not_delivered"
                for v in row["prior_failures_reopened"].values()
            )
            assert (
                row["old_data_after_upgrade"]["creator_sha256"]
                == frozen[arm + "_binary"]
            )
            # Timing and opaque IDs are excluded from the comparison.
            observed = {
                "prior_failures": row["prior_failures_reopened"],
                "positive_controls": {
                    suite: {
                        case: {
                            "delivered": value["delivered"],
                            "answer": value["answer"],
                        }
                        for case, value in cases.items()
                    }
                    for suite, cases in row["controls"].items()
                },
                "additional_cases": {
                    r["case"]: r["delivered"] for r in row["additional_controls"]
                },
                "reviews": {
                    name: {
                        "stale_answer_delivered": v["delivered"],
                        "first_packet_change_notice": v["noticed_on_first_request"],
                    }
                    for name, v in row["held_out_reviews"].items()
                },
                "corrections": row["corrected_deliveries"],
            }
            if reference is None:
                reference = observed
            assert observed == reference, (
                "A release or platform differs: inspect its actual result"
            )
            results[platform][arm] = {
                "implementation_commit": commit,
                "binary_sha256": row["binary"],
                "probe_cases": row["audit_cases"],
                "review_cases": row["review_cases"],
                "native_matrix": row.get("native_matrix"),
                "rust": row["rust"],
                "python_tests_run": row["python_count"],
                "python_result": row["python_result"],
                "strict_clippy": row["strict_clippy"],
                "readback_count": len(expected),
                "old_data_after_upgrade": row["old_data_after_upgrade"],
            }
    grades = grade(archive)
    return {
        "date": "2026-12-12",
        "supplier_calls": 0,
        "platforms": results,
        "same_native_outcomes_in_all_four_runs": reference,
        "offline_grading": grades,
    }


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    for key in ("windows", "ubuntu", "archive", "output"):
        parser.add_argument("--" + key, type=Path, required=True)
    parser.add_argument("--baseline-code", required=True)
    parser.add_argument("--candidate-code", required=True)
    args = parser.parse_args()
    evidence = collect(
        args.windows, args.ubuntu, args.archive, args.baseline_code, args.candidate_code
    )
    with args.output.open("x", encoding="utf8", newline="\n") as output:
        json.dump(evidence, output, ensure_ascii=False, indent=2)
        output.write("\n")
