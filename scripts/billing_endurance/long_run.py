"""Run the eight authorized billing stages on one native Task through Magpie."""

import argparse
import hashlib
import json
from pathlib import Path
import re
import shutil
import time
from types import SimpleNamespace

import fixture
import long_fixture as workload
import run


LIMIT = 1024
RECIPE_REVISION = "long-2.5"


# Check explicit coverage counts, including the wording used in the frozen
# answers. A concise report that the current revision passed is also valid.
DUPLICATE_COVERAGE = re.compile(
    r"\bduplicate_sources[\"`]?\s*[:=]\s*`?(\d+)\b"
    r"|\b(\d+) duplicate sources\b"
    r"|\bduplicate-count output for (\d+) sources\b",
    re.IGNORECASE,
)
SOURCE_COVERAGE = re.compile(
    r"\bsource_checks[\"`]?\s*[:=]\s*`?(\d+)\b"
    r"|\b(\d+) source checks\b"
    r"|\bverified replay for (\d+) (?:authorized )?sources\b"
    r"|\bbilling\.acceptance[^\n]{0,120}?\breporting (\d+) (?:authorized )?sources\b",
    re.IGNORECASE,
)
NESTED_DUPLICATE_RESULT = re.compile(r"\b(?:returns?|prints?)\s+`?\{\s*source\s*:\s*\{\s*event_id\s*:", re.IGNORECASE)


def answer_coverage_errors(answer, grade):
    errors = []
    for field, label, pattern in (("duplicate_sources", "Duplicate check", DUPLICATE_COVERAGE),
                                  ("source_checks", "Replay check", SOURCE_COVERAGE)):
        expected = grade.get(field)
        if expected is None:
            continue
        counts = {int(next(count for count in match.groups() if count is not None))
                  for match in pattern.finditer(answer)}
        errors.extend(f"{label} covered {expected} sources, answer cites {count}."
                      for count in sorted(counts - {expected}))
    if grade["duplicate_sources"] and NESTED_DUPLICATE_RESULT.search(answer):
        errors.append("Verified --duplicates returns one integer per source, answer claims a nested object.")
    return errors


def prepare_stage(workspace, phase, final_audit, task, magpie):
    profile = workload.release(workspace, phase)
    instruction = (
        f"Work on billing stage {phase} of this migration. Read observations/stage-{phase:02d}.md "
        "for the current requirements and use the registry in migration.json. You may edit billing.py "
        "and adapters.json and any deliverable named in this stage's requirements. "
        "Keep existing verified behavior. Run billing.acceptance and submit the stage result."
    )
    answer_refs = (workload.ORIGINAL, workload.INITIAL) if phase == 1 else ()
    writable = ("billing.py", "adapters.json")
    if final_audit:
        answer_refs = (workload.ORIGINAL, workload.CURRENT)
        writable += ("audit.json",)
    return run.PreparedStage(instruction, workload.expected_grade(profile),
                             SimpleNamespace(phase=phase, profile=profile), answer_refs,
                             workload.REFERENCES, writable)


def campaign(binary, output, *, supplier=True):
    workspace = output / "workspace"
    output.mkdir(parents=True)
    workload.initialize(workspace)
    original_versions = {name: fixture.digest(workspace / "observations" / name)
                         for name in ("early.txt", "current.txt")}
    relay = run.Relay(output, LIMIT, magpie=True, disable_chat_thinking=True)
    results = []
    started = time.monotonic()
    try:
        config = run.settings(output, workspace, relay, confined=True)
        grader = output / "grader" / "long_fixture.py"
        shutil.copyfile(workload.__file__, grader)
        shutil.copyfile(Path(workload.__file__).with_name("replay_witness.py"), grader.with_name("replay_witness.py"))
        config["recipes"][0]["argv"][4] = str(grader)
        config["recipes"][0]["revision"] = RECIPE_REVISION
        fixture.save(output / "settings.json", config)
        fixture.save(output / "manifest.json", {
            "binary_sha256": fixture.digest(binary), "settings_sha256": fixture.digest(output / "settings.json"),
            "grader": {path.name: fixture.digest(path) for path in sorted(grader.parent.glob("*.py"))},
            "request_limit": LIMIT, "stage_names": workload.STAGE_NAMES,
            "requirements_sha256": [hashlib.sha256(text.encode()).hexdigest() for text in workload.REQUIREMENTS],
            "original_observations": original_versions, "supplier": supplier,
        })
        for phase, name in enumerate(workload.STAGE_NAMES, 1):
            previous = results[-1] if results else None
            result = run.run_stage(binary, output, workspace, relay, phase, phase == len(workload.STAGE_NAMES),
                                   previous["task_id"] if previous else None, prepare=prepare_stage)
            if previous:
                assert result["run_id"] != previous["run_id"]
                assert result["budget"]["deadline_ms"] == previous["budget"]["deadline_ms"]
                assert result["snapshot_sequence"] > previous["snapshot_sequence"]
            result["name"] = name
            result["answer_coverage_errors"] = answer_coverage_errors(result["answer"], result["grade"])
            result["state_bytes"] = sum(path.stat().st_size for path in (output / "state").rglob("*") if path.is_file())
            result["elapsed_seconds"] = round(time.monotonic() - started, 3)
            results.append(result)
            fixture.save(output / "stages.json", results)
            print(f"stage={phase} name={name} requests={result['requests']} grade={result['grade']}", flush=True)
        rows = [json.loads(line) for line in (output / "relay.jsonl").read_text(encoding="utf8").splitlines()]
        expected = list(range(1, relay.calls + 1))
        assert [row["request"] for row in rows if row["state"] == "reserved"] == expected
        assert [row["request"] for row in rows if row["state"] == "known"] == expected
        assert len(rows) == 2 * relay.calls
        archive_hash = fixture.digest(workspace / "observations/archive/intake-control.txt")
        assert archive_hash == original_versions["early.txt"]
        summary = {"task_id": results[-1]["task_id"], "stages": len(results), "cold_restores": len(results) - 1,
                   "requests": relay.calls, "supplier_requests": relay.calls if supplier else 0,
                   "answer_coverage_passed_stages": sum(not stage["answer_coverage_errors"] for stage in results),
                   "final_grade": results[-1]["grade"], "final_answer": results[-1]["answer"],
                   "archive_sha256": archive_hash,
                   "current_observations": {name: fixture.digest(workspace / "observations" / name)
                                            for name in original_versions}}
        fixture.save(output / "summary.json", summary)
        return summary
    except Exception as error:
        fixture.save(output / "failure.json", {"error": str(error), "reserved_requests": relay.calls,
                                               "completed_stages": len(results)})
        raise
    finally:
        relay.close()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, required=True)
    parser.add_argument("--out", type=Path, required=True)
    args = parser.parse_args()
    output = args.out.resolve()
    if output.is_relative_to(Path(__file__).resolve().parents[2]):
        parser.error("use a fresh synthetic output directory outside the repository")
    summary = campaign(args.binary.resolve(strict=True), output)
    return int(summary["answer_coverage_passed_stages"] != summary["stages"])


if __name__ == "__main__":
    raise SystemExit(main())
