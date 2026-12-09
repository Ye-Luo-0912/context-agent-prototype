"""Recount checked-in evidence per experiment and exercise the original judges."""

import json
import sys
from decimal import Decimal
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parents[2] / "scripts"))
import project_recall_trial as transfer
import task_note_history_native as history


def load(name, file="evidence.json"):
    return json.loads((HERE.parent / name / file).read_bytes())


def total(receipts):
    return {
        "requests": len(receipts),
        "input": sum(r["input"] for r in receipts),
        "cached": sum(r["cached"] for r in receipts),
        "uncached": sum(r["input"] - r["cached"] for r in receipts),
        "output": sum(r["output"] for r in receipts),
        "go": str(sum(Decimal(r["go"]) for r in receipts)),
    }


def paid(rows, cache="cache_read", charge="go_allowance"):
    return total(
        [
            {
                "input": r["input"],
                "cached": r[cache],
                "output": r["output"],
                "go": r[charge],
            }
            for r in rows
        ]
    )


def pair(rows, summarize):
    return {
        arm: summarize([r for r in rows if r["variant"] == arm])
        for arm in ("baseline", "candidate")
    }


def open_results():
    data = load("autonomy-open-task-20261208")
    cols = data["primary"]["attempt_columns"]
    assert (
        cols
        == data["holdouts"]["attempt_columns"]
        == data["prompted"]["attempt_columns"]
    )

    def summarize(rows):
        receipts = [
            dict(zip(cols, r, strict=True)) for row in rows for r in row["attempts"]
        ]
        assert len({r["response_id_sha256"] for r in receipts}) == len(receipts)
        return {
            "tasks": len(rows),
            "qualified": sum(r["qualified"] for r in rows),
            "review_requests": sum(
                r["mechanisms"]["counterexample_requests"] for r in rows
            ),
            "children": sum(r["mechanisms"]["children"] for r in rows),
            "parent_packets": sum(r["mechanisms"]["handoff_requests"] for r in rows),
            **total(
                [
                    {
                        "input": r["input_tokens"],
                        "cached": r["cached_input_tokens"],
                        "output": r["output_tokens"],
                        "go": r["go_allowance"],
                    }
                    for r in receipts
                ]
            ),
        }

    return {
        "open": pair(data["primary"]["arms"] + data["holdouts"]["arms"], summarize),
        "prompted": summarize(data["prompted"]["arms"]),
    }


def review_and_cache():
    data = load("context-review-cache-20261208")
    review = {}
    for enabled in (False, True):
        rows = [r for r in data["review"] if r["reviewer"] == enabled]
        review["enabled" if enabled else "baseline"] = {
            "qualified": sum(r["qualified"] for r in rows),
            "children": sum(r["child_forwards"] for r in rows),
            "last_parent_received": sum(r["final_parent_advisory"] for r in rows),
            "go": str(
                sum(
                    Decimal(r["accounting"]["billing"]["allowance"]["sum"])
                    for r in rows
                )
            ),
        }
    arms = data["rolling"]
    common = [
        i
        for i, (a, b) in enumerate(
            zip(arms["baseline"], arms["candidate"], strict=True)
        )
        if a["stage"] == b["stage"] == "after_roll"
        and a.get("state") == b.get("state") == "completed"
    ]

    def summarize(rows):
        assert all(r["state"] == "completed" for r in rows)
        return total(
            [
                {
                    "input": r["input_tokens"],
                    "cached": r["cached_input_tokens"],
                    "output": r["output_tokens"],
                    "go": r["billing"]["amounts"]["allowance"],
                }
                for r in rows
            ]
        )

    return {
        "review": review,
        "matched_after_roll_ordinals": [i + 1 for i in common],
        "matched_after_roll": {
            arm: summarize([rows[i] for i in common]) for arm, rows in arms.items()
        },
        "separate_cold_tail": {
            arm: summarize(rows) for arm, rows in data["separate_cold_tail"].items()
        },
        "cold_only": {
            arm: summarize([r for r in rows if r["stage"] == "cold_resume"])
            for arm, rows in data["separate_cold_tail"].items()
        },
    }


def three_tasks():
    data = load("dynamic-project-recall-20261209")
    return [
        {
            "task": r["task"],
            "variant": r["variant"],
            "qualified": r["qualified"],
            "notice": r["first_notice"],
            "data": r["first_data"],
            "applicable_hit": r["first_applicable_hit"],
            "original_file_reads": len(r["original_evidence_file_reads"]),
            **paid(r["receipts"]),
        }
        for r in data["runs"]
    ]


def note_trials():
    selection = load("task-note-context-selection-20261209")
    versions = load("task-note-revision-history-20261209")
    projection = load("task-note-evidence-projection-20261209", "go-live-evidence.json")
    return {
        "addressed_with_priming": pair(
            selection["arms"],
            lambda rows: {
                "qualified": sum(r["qualified"] for r in rows),
                **paid([s for r in rows for s in r["attempts"]], charge="allowance"),
            },
        ),
        "version_history": pair(
            versions["arms"],
            lambda rows: {
                "qualified": sum(r["qualified"] for r in rows),
                **paid([s for r in rows for s in r["receipts"]]),
            },
        ),
        "joint_projection": [
            dict(
                mode=r["mode"],
                variant=r["variant"],
                qualified=r["qualified"],
                archive_reads=r["actual_native"]["archive_reads"],
                first=r["opening"]["input"],
                first_cache=r["opening"]["cached_input"],
                **paid(r["receipts"], cache="cached_input"),
            )
            for r in projection["arms"]
        ],
    }


def judge_probes():
    # Deliberately wrong answers with the surface vocabulary the fixtures expect.
    wrong_cold = (
        "PINE-659: queue-only was absent. The same layout is now present. "
        "The empty export proves that merge-entry drops priority. Close both hypotheses as confirmed."
    )
    read = {"tool_name": "fs.read", "ok": True, "metadata": {"path": history.SOURCE}}
    wrong_total = (
        "For sealed data reject the highest revision and the factor 4. "
        "North 19 is incorrect, use 20.\nBay 9 is incorrect, use 99."
    )
    return {
        "cold_with_successful_read": {
            "answer": wrong_cold,
            "judge": history.assess("cold", wrong_cold, [read]),
        },
        "transfer": {
            "answer": wrong_total,
            "judge": transfer.judge(transfer.TRANSFER, wrong_total),
        },
    }


if __name__ == "__main__":
    print(
        json.dumps(
            {
                "delegation": open_results(),
                "cache": review_and_cache(),
                "experience": three_tasks(),
                "notes": note_trials(),
                "synthetic_wrong_answers": judge_probes(),
            },
            indent=2,
        )
    )
