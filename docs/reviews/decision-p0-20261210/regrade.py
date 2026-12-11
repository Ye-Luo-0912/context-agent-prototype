"""Regrade the previous answers offline and check the original negative examples."""

import argparse
import json
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(ROOT / "scripts"))
import project_recall_trial as transfer
import task_note_history_native as history


def load(path):
    return json.loads(path.read_bytes())


def grade(archive):
    reviews = ROOT / "docs/reviews"
    negatives = load(reviews / "product-judgment-audit-20261209/evidence.json")[
        "synthetic_wrong_answers"
    ]
    old = load(reviews / "task-note-evidence-projection-20261209/go-live-evidence.json")
    scores = []
    for arm in old["arms"]:
        phase = "cold" if arm["mode"] == "cold" else "warm"
        trace = archive / (arm["mode"] + "-" + arm["variant"]) / phase / "native.jsonl"
        events = [
            json.loads(line).get("event", {}).get("event", {})
            for line in trace.read_text(encoding="utf8").splitlines()
        ]
        answers = [e["content"] for e in events if e.get("type") == "assistant_message"]
        assert answers[-1] == arm["answer"]
        outputs = [e["output"] for e in events if e.get("type") == "tool_finished"]
        if phase == "warm":
            outputs = outputs[31:]
        verdict = history.assess(arm["mode"], arm["answer"], outputs)
        scores.append(
            {
                "case": arm["mode"],
                "arm": arm["variant"],
                "old": arm["qualified"],
                "new": all(verdict.values()),
                "checks": verdict,
            }
        )
        if phase == "cold":
            assert history.observed_empty_export(outputs)
            negative = negatives["cold_with_successful_read"]
            negative["new_checks"] = history.assess("cold", negative["answer"], outputs)
    experience = load(reviews / "dynamic-project-recall-20261209/evidence.json")
    for arm in experience["runs"]:
        task = getattr(transfer, arm["task"].upper())
        verdict = transfer.judge(task, arm["answer"])
        scores.append(
            {
                "case": arm["task"],
                "arm": arm["variant"],
                "old": arm["qualified"],
                "new": all(verdict.values()),
                "checks": verdict,
            }
        )
    negative = negatives["transfer"]
    negative["new_checks"] = transfer.judge(transfer.TRANSFER, negative["answer"])
    assert all(
        all(x["judge"].values()) and not all(x["new_checks"].values())
        for x in negatives.values()
    )
    return {"negative_controls": negatives, "old_answers_with_new_checks": scores}


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--archive", type=Path, required=True)
    print(json.dumps(grade(parser.parse_args().archive), indent=2))
