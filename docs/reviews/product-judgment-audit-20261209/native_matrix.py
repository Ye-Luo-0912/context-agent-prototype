"""Re-run existing agent-session checks with local model endpoints only."""

import argparse
import json
import subprocess
import sys
from hashlib import sha256
from pathlib import Path

ROOT = Path(__file__).resolve().parents[3]
CASES = {
    "review": ("review_recovery_native", []),
    "reply": ("reply_evidence_native", []),
    "recall": ("project_recall_native", []),
    "selection": ("task_note_selection_trial", []),
    "initiative": ("model_initiative_native", []),
    "choice": ("evidence_choice_native", []),
    "window": ("review_cache_trial", ["--capture", "--holdout"]),
    "resume": ("long_context_resume_native", ["--seed", "decision-audit"]),
}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, required=True)
    parser.add_argument("--work", type=Path, required=True)
    args = parser.parse_args()
    work = args.work.resolve()
    work.mkdir(parents=True)
    binary = args.binary.resolve(strict=True)
    record = {"binary_sha256": sha256(binary.read_bytes()).hexdigest(), "cases": {}}
    for label, (script, options) in CASES.items():
        output = "--output" if label == "resume" else "--work"
        command = [
            sys.executable,
            "-B",
            str(ROOT / "scripts" / (script + ".py")),
            "--binary",
            str(binary),
            output,
            str(work / label),
            *options,
        ]
        with (work / (label + ".log")).open("wb") as log:
            completed = subprocess.run(
                command, cwd=ROOT, stdout=log, stderr=subprocess.STDOUT, check=False
            )
        record["cases"][label] = completed.returncode
        (work / "matrix.json").write_text(
            json.dumps(record, indent=2) + "\n", encoding="utf8"
        )
        print(label, completed.returncode, flush=True)
    if any(record["cases"].values()):
        raise SystemExit(1)


if __name__ == "__main__":
    main()
