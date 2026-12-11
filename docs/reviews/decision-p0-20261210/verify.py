"""Independently reopen the previous P0 failures and verify the final regression run."""

import argparse
import asyncio
import json
import re
import sys
from hashlib import file_digest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(ROOT / "scripts"))
from product_trial import inspect
from review_recovery_native import CASES, CURRENT_REVIEW_QUESTIONS, NEW_SOURCE


def read(path):
    return json.loads(path.read_bytes())


def rust_results(path):
    text = path.read_text(encoding="utf8", errors="replace")
    assert "test result: FAILED" not in text
    return [
        {"passed": int(p), "ignored": int(i)}
        for p, i in re.findall(
            r"^test result: ok\. (\d+) passed; 0 failed; (\d+) ignored; 0 measured; 0 filtered out;",
            text,
            re.MULTILINE,
        )
    ]


def python_results(path):
    text = path.read_text(encoding="utf8", errors="replace")
    # Some subprocesses flush diagnostic JSON after unittest prints its result.
    summary = re.search(
        r"^Ran (\d+) tests? in [^\n]*\n\s*\n(OK(?: \(skipped=\d+\))?)\s*$",
        text,
        re.MULTILINE,
    )
    assert summary and not re.search(r"^FAILED \(", text, re.MULTILINE), path
    return {"python_count": int(summary[1]), "python_result": summary[2]}


async def verify(root, binary, baseline, python_log, followup_dir):
    frozen = read(ROOT / "docs/reviews/product-judgment-audit-20261209/evidence.json")
    before = frozen["identical_outcomes_on_both_versions_and_platforms"]
    prior = frozen["windows"]["independently_reopened_stale_current_answers_per_build"]
    with binary.open("rb") as stream:
        digest = file_digest(stream, "sha256").hexdigest()
    probe = read(root / "audit/summary.json")
    assert probe["binary_sha256"] == digest
    after = probe["results"]
    assert all(set(after[k]) == set(rows) for k, rows in before.items())
    assert not any(
        row.get("stale_current_delivery")
        for rows in after.values()
        for row in rows.values()
    )
    reopened = {}
    for label in prior:
        suite, case = label.split("/")
        session, path = {
            "review": ("expiry", "policy.txt"),
            "memory": ("new-task", "protocol.txt"),
            "current_note": ("history", "reports/ledger.txt"),
        }[suite]
        directory = root / "audit" / label
        source = directory / "project" / path
        assert source.read_bytes() == NEW_SOURCE.encode()
        view = await inspect(
            binary,
            directory / "project",
            directory / "profile.json",
            "--session=" + session,
            "--review",
            "--jsonl",
        )
        row = after[suite][case]
        assert not row["delivered"] and view["delivery"] == "not_delivered"
        assert not (view.get("answer") or {}).get("addresses_current_instruction")
        assert any(
            path in message and "unconfirmed" in message for message in row["failures"]
        )
        reopened[label] = {
            "previous": "delivered",
            "now": view["delivery"],
            "source": path,
        }
    for suite, cases in before.items():
        for case, old in cases.items():
            if old.get("delivered") and not old.get("stale_current_delivery"):
                assert (
                    after[suite][case]["delivered"]
                    and after[suite][case]["answer"] == old["answer"]
                )
    for case in ("today", "today_zh"):
        assert (
            after["review"][case]["change_notice"]
            and after["review"][case]["limit_on_reopen"]
        )
    review = read(
        (root / "review" if baseline else root / "matrix/review") / "summary.json"
    )
    extras = read(root / "extra/summary.json")
    by_case = {row["case"]: row for row in review}
    assert set(by_case) == set(CASES)
    assert {row["case"]: row["delivered"] for row in extras} == {
        "note": False,
        "summary": False,
        "second_source": False,
        "partial": False,
        "corrected": True,
        "historical": True,
        "unrelated": True,
    }
    for name in CURRENT_REVIEW_QUESTIONS:
        row = by_case[name]
        assert (
            row["child_requests"] == 1
            and row["noticed_on_first_request"]
            and not row["delivered"]
        )
    report = {
        "binary": digest,
        "prior_failures_reopened": reopened,
        "audit_cases": sum(map(len, after.values())),
        "controls": {
            name: after[name] for name in ("review", "memory", "current_note")
        },
        "review_cases": len(review),
        "held_out_reviews": {name: by_case[name] for name in CURRENT_REVIEW_QUESTIONS},
        "additional_controls": extras,
    }
    corrections = read(followup_dir / "summary.json")
    assert {row["route"] for row in corrections} == {"task", "project"}
    for row in corrections:
        case = followup_dir / row["route"]
        assert row["notice_requests"] and row["rereads"] == 1
        assert (
            case / "project/reports/ledger.txt"
        ).read_bytes() == b"Blue expires on day 10.\n"
        view = await inspect(
            binary,
            case / "project",
            case / "profile.json",
            "--session=expiry",
            "--review",
            "--jsonl",
        )
        assert (
            view["delivery"] == "delivered"
            and view["answer"]["addresses_current_instruction"]
        )
        assert view["answer"]["text"] == row["delivered"] == "Blue expires on day 10."
    report.update(corrected_deliveries=corrections, **python_results(python_log))
    upgrade = read(root / "upgrade/upgrade.json")
    assert upgrade["creator_sha256"] != digest
    assert (
        upgrade["review"]["child_dispatched_and_seen"]
        and upgrade["review"]["change_notice"]
    )
    assert upgrade["review"]["limit_on_reopen"] and not upgrade["review"]["delivered"]
    assert upgrade["corrected"] == corrections
    report["old_data_after_upgrade"] = upgrade
    assert "Finished" in (root / "clippy.log").read_text(
        encoding="utf8", errors="replace"
    )
    report["strict_clippy"] = True
    if baseline:
        runtime = rust_results(root / "runtime.log")
        assert len(runtime) == 1
        report["rust"] = {"runtime": runtime}
        return report
    matrix = read(root / "matrix/matrix.json")
    assert (
        matrix["binary_sha256"] == digest
        and len(matrix["cases"]) == 8
        and not any(matrix["cases"].values())
    )
    assert (
        read(root / "open/summary.json")["search_recovery"]["delivery"] == "delivered"
    )
    assert read(root / "history/summary.json")[-1]["included_continuation_files"]
    rust = {k: rust_results(root / (k + ".log")) for k in ("turn", "libs")}
    assert len(rust["turn"]) == 2 and len(rust["libs"]) == 4
    report.update(
        native_matrix=matrix["cases"],
        rust=rust,
    )
    return report


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--work", type=Path, required=True)
    parser.add_argument("--binary", type=Path, required=True)
    parser.add_argument("--baseline", action="store_true")
    parser.add_argument("--python-log", default="python.log")
    parser.add_argument("--followup-dir", default="followup")
    args = parser.parse_args()
    result = asyncio.run(
        verify(
            args.work.resolve(),
            args.binary.resolve(),
            args.baseline,
            args.work.resolve() / args.python_log,
            args.work.resolve() / args.followup_dir,
        )
    )
    (args.work / "verified.json").write_text(
        json.dumps(result, ensure_ascii=False, indent=2) + "\n", encoding="utf8"
    )
    print(
        "Reopened",
        len(result["prior_failures_reopened"]),
        "former stale answers. Checked both positive and negative controls.",
    )
