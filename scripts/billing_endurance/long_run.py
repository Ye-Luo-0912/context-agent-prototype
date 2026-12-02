"""Run the eight authorized billing stages on one native Task through Magpie."""

import argparse
import hashlib
import json
from pathlib import Path
import re
import secrets
import shutil
import time
from types import SimpleNamespace

import fixture
import long_fixture as workload
from replay_witness import snapshot_inputs
import run


LIMIT = 1024
RECIPE_REVISION = "long-2.7"


# Counts are optional. Check explicit claims and common English/Chinese
# coverage wording in the current report, with independent historical clauses.
COVERAGE = {
    "duplicate_sources": ("Duplicate check", "sources",
                          r"\b(\d+) duplicate sources\b|duplicate-count output for (\d+) sources\b"
                          r"|(\d+)\s*个\s*来源[^，。；\n]{0,12}去重"),
    "source_checks": ("Replay check", "sources",
                      r"\b(\d+) source checks\b|\bverified replay for (\d+) (?:authorized )?sources\b"
                      r"|\bbilling\.acceptance[^\n]{0,120}?\breporting (\d+) (?:authorized )?sources\b"
                      r"|(\d+)\s*个\s*(?:授权)?\s*来源\s*(?:均|都)?\s*通过(?:了)?\s*(?:重放|回放)"
                      r"|(?:重放|回放)(?:检查|验收)\s*覆盖(?:了)?\s*(\d+)\s*个\s*(?:授权)?\s*来源"),
    "settlement_sources": ("Settlement check", "sources",
                           r"\bsettlement (?:check(?:s|ed)? )?(?:for|covers?) (?:all )?(\d+) sources\b"
                           r"|(\d+)\s*个\s*来源[^，。；\n]{0,12}结算"),
    "legacy_checks": ("Legacy CLI", "checks",
                      r"\b(\d+) legacy(?: CLI)? (?:checks|cases|tests)\b"
                      r"|(\d+)\s*(?:项|个|次)\s*旧(?:版)?\s*CLI\s*(?:检查|测试|用例)"),
    "replays": ("Replay consistency", "runs", r"\b(\d+) replays\b|(?:重放|回放)\s*(\d+)\s*次"),
}
COVERAGE = {
    field: (label, unit, re.compile(rf"\b{field}[\"*\x60]{{0,2}}\s*[:=]\s*\x60?([+-]?\d+)\b|{phrasing}", re.I))
    for field, (label, unit, phrasing) in COVERAGE.items()
}
ZERO_CHECK_CLAIMS = {
    field: re.compile(
        rf"\bno {name} (?:checks|cases|tests) (?:were )?(?:run|executed)\b"
        rf"|(?:未|没(?:有)?)(?:执行|运行|进行|做)\s*(?:任何)?\s*{translated}\s*(?:检查|测试|用例)",
        re.I,
    )
    for field, name, translated in (
        ("legacy_checks", r"legacy(?: CLI)?", r"旧(?:版)?\s*CLI"),
        ("settlement_sources", r"settlement", r"结算"),
    )
}
NESTED_DUPLICATE_RESULT = re.compile(
    r"\b(?:returns?|prints?)\s+\x60?\{\s*source\s*:\s*\{\s*event_id\s*:", re.I,
)
CLAUSE_BOUNDARY = re.compile(
    r"[\n;；。！？]+|(?<=[.!?])\s+|(?:,\s*|\s+)(?=(?:but|whereas|now\b|current (?:receipt|verification))\b)"
    r"|[，,]\s*(?=(?:但|而|本阶段|当前|此前|先前))", re.I,
)
PAST_CLAIM = re.compile(
    r"^\W*(?:(?:but|whereas|and)\s+)?(?:historically\b|(?:the )?(?:old|earlier|previous|prior) "
    r"(?:answer|report|receipt|stage|verification)\b|此前|先前|上(?:一|个)阶段|旧(?:答复|回执|报告))", re.I,
)
OBSERVATION_ID = re.compile(r"\bOBS-LONG-[A-Z-]+\b")
OBSERVATION_ROLE = re.compile(
    r"(?P<historical>\bhistorical(?:[ _-]observation)?\b|"
    r"\boriginal (?:intake(?: control)?|control|observation)\b|\barchived intake(?: control)?\b|"
    r"历史(?:观察|证据)?|原始(?:观察|证据|控制))"
    r"|(?P<current>\bcurrent(?:[ _-](?:observation|control|evidence)| closeout)?\b|"
    r"当前(?:观察|证据|版本)?|现行(?:观察|证据)?)", re.I,
)
OBSERVATION_DENIAL = re.compile(r"(?:\bnot\b|不是|并非|不等于|≠)[\s:：=\x60\"*]*$", re.I)
OBSERVATION_ROLE_SUFFIX = re.compile(
    r"[\x60\"*\s]*(?:(?P<parenthesis>[(（])|[—–:：]|-(?=\s))"
    r"[\x60\"*\s]*(?P<denial>not\s+|不是|并非)?[\x60\"*\s]*", re.I
)
OBSERVATION_LABELS_NEXT_ID = re.compile(
    r"[\x60\"*\s]*(?:(?:[:=：]|\b(?:is|was)\b)[\x60\"*\s]*)?\bOBS-LONG-[A-Z-]+\b", re.I
)


def current_claims(answer):
    return [clause for clause in CLAUSE_BOUNDARY.split(answer) if not PAST_CLAIM.match(clause)]


def audit_answer_errors(clauses):
    required = {("historical", workload.ORIGINAL), ("current", workload.CURRENT)}
    bindings = set()
    denied = set()
    for clause in clauses:
        start = 0
        for reference in OBSERVATION_ID.finditer(clause):
            labels = list(OBSERVATION_ROLE.finditer(clause, start, reference.start()))
            suffix = OBSERVATION_ROLE_SUFFIX.match(clause, reference.end())
            label = OBSERVATION_ROLE.match(clause, suffix.end()) if suffix else None
            # A role heading directly followed by another ID labels that ID.
            # Parenthesized annotations explicitly qualify the preceding ID.
            if (label is not None and suffix["parenthesis"] is None
                    and OBSERVATION_LABELS_NEXT_ID.match(clause, label.end())):
                label = None
            if label is not None:
                negated = bool(suffix["denial"])
                start = label.end()
            else:
                label = labels[-1] if labels else None
                negated = label is not None and OBSERVATION_DENIAL.search(clause[label.end():reference.start()])
                start = reference.end()
            if label is not None:
                (denied if negated else bindings).add((label.lastgroup, reference.group()))
    if bindings != required or denied & required:
        return [f"Closeout answer must identify {workload.ORIGINAL} as historical and {workload.CURRENT} as current."]
    return []


def answer_coverage_errors(answer, grade):
    errors = []
    clauses = current_claims(answer)
    for field, (label, unit, pattern) in COVERAGE.items():
        expected = grade.get(field)
        if expected is None:
            continue
        counts = {int(next(count for count in match.groups() if count is not None))
                  for clause in clauses for match in pattern.finditer(clause)}
        zero_claim = ZERO_CHECK_CLAIMS.get(field)
        if zero_claim and any(zero_claim.search(clause) for clause in clauses):
            counts.add(0)
        errors.extend(f"{label} covered {expected} {unit}, answer cites {count}."
                      for count in sorted(counts - {expected}))
    if grade.get("duplicate_sources") and any(NESTED_DUPLICATE_RESULT.search(clause) for clause in clauses):
        errors.append("Verified --duplicates returns one integer per source, answer claims a nested object.")
    if grade.get("audit") is True:
        errors.extend(audit_answer_errors(clauses))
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


def write_settings(output, workspace, relay, grader_source=None):
    config = run.settings(output, workspace, relay, confined=True)
    grader_dir = output / "grader"
    if grader_source is None:
        grader_source = Path(workload.__file__).parent
    for name in ("fixture.py", "long_fixture.py", "replay_witness.py"):
        shutil.copyfile(grader_source / name, grader_dir / name)
    grader = grader_dir / "long_fixture.py"
    config["recipes"][0]["argv"][4] = str(grader)
    config["recipes"][0]["revision"] = RECIPE_REVISION
    fixture.save(output / "settings.json", config)


class CloseoutCheck:
    """Two loopback decisions entering the normal native verification tool."""

    phase = 1

    def stream(self, index, wire):
        if index == 0:
            delta = {"tool_calls": [{"index": 0, "id": "closeout-holdout", "type": "function",
                      "function": {"name": "verify_run",
                                   "arguments": fixture.encode({"recipe_id": "billing.acceptance"})}}]}
        elif index == 1:
            delta = {"content": "Independent closeout verification submitted."}
        else:
            raise ValueError(f"unexpected holdout decision {index}")
        usage = {"prompt_tokens": 500, "completion_tokens": 30}
        frame = {"model": wire["model"], "usage": usage,
                 "choices": [{"index": 0, "delta": delta,
                              "finish_reason": "stop" if index else "tool_calls"}]}
        return (f"data: {fixture.encode(frame)}\n\ndata: [DONE]\n\n").encode(), usage


def verify_closeout_case(binary, check, profile, deployed, grader_source):
    staged = check / "workspace"
    relay = run.Relay(check, 2)
    try:
        write_settings(check, staged, relay, grader_source)

        def prepare(*_):
            return run.PreparedStage("Verify the authorized billing profile with billing.acceptance.",
                                     workload.expected_grade(profile), CloseoutCheck(),
                                     writable_paths=(), scripted_requests=2)

        result = run.run_stage(binary, check, staged, relay, 1, True, None, prepare=prepare)
        assert all(fixture.digest(staged / name) == digest for name, digest in deployed.items())
        receipt = {"status": "passed", "grade": result["grade"],
                   "loopback_requests": relay.calls, "supplier_requests": relay.supplier_requests}
        fixture.save(check / "result.json", receipt)
        return receipt
    except Exception as error:
        fixture.save(check / "result.json", {"status": "failed", "error": str(error),
                                            "loopback_requests": relay.calls,
                                            "supplier_requests": relay.supplier_requests})
        raise
    finally:
        relay.close()


def check_closeout(binary, output, workspace):
    workspace = workspace.resolve(strict=True)
    inputs = snapshot_inputs(workspace)
    audit = workspace / "audit.json"
    if not audit.resolve(strict=True).is_relative_to(workspace):
        raise ValueError("holdout audit input escaped the workspace")
    inputs[Path("audit.json")] = audit.read_bytes()
    candidate = {name: hashlib.sha256(inputs[Path(name)]).hexdigest()
                 for name in ("billing.py", "adapters.json", "audit.json")}
    profile = json.loads(inputs[Path("migration.json")])
    staged_grader = output / "grader"
    grader_source = staged_grader if staged_grader.is_dir() else None
    receipts = {}
    for name in ("closeout-holdout", "registry-holdout"):
        check = output / name
        staged = check / "workspace"
        staged.mkdir(parents=True)
        for relative, data in inputs.items():
            path = staged / relative
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_bytes(data)
        nonce = secrets.token_hex(8)
        deployed = dict(candidate)
        if name == "registry-holdout":
            verification_profile = workload.add_registry_holdout(staged, profile, nonce)
            deployed["adapters.json"] = fixture.digest(staged / "adapters.json")
        else:
            workload.add_closeout_holdout(staged, nonce)
            verification_profile = profile
        fixture.save(check / "inputs.json", {"nonce": nonce, "candidate_sha256": candidate,
                                            "deployed_sha256": deployed,
                                            "protected_sha256": fixture.protected_hashes(staged)})
        receipts[name] = verify_closeout_case(binary, check, verification_profile, deployed, grader_source)
    assert all(fixture.digest(workspace / name) == digest for name, digest in candidate.items())
    return {"status": "passed", "grade": workload.expected_grade(profile), "cases": receipts,
            "loopback_requests": sum(row["loopback_requests"] for row in receipts.values()),
            "supplier_requests": sum(row["supplier_requests"] for row in receipts.values())}


def campaign(binary, output, *, supplier=True, prepare=prepare_stage):
    if not supplier and prepare is prepare_stage:
        raise ValueError("supplier=False requires a scripted local stage preparer")
    workspace = output / "workspace"
    output.mkdir(parents=True)
    workload.initialize(workspace)
    original_versions = {name: fixture.digest(workspace / "observations" / name)
                         for name in ("early.txt", "current.txt")}
    relay = run.Relay(output, LIMIT, magpie=supplier, disable_chat_thinking=supplier)
    results = []
    started = time.monotonic()
    try:
        write_settings(output, workspace, relay)
        fixture.save(output / "manifest.json", {
            "binary_sha256": fixture.digest(binary), "settings_sha256": fixture.digest(output / "settings.json"),
            "grader": {path.name: fixture.digest(path) for path in sorted((output / "grader").glob("*.py"))},
            "request_limit": LIMIT, "stage_names": workload.STAGE_NAMES,
            "requirements_sha256": [hashlib.sha256(text.encode()).hexdigest() for text in workload.REQUIREMENTS],
            "original_observations": original_versions, "supplier": supplier,
        })
        for phase, name in enumerate(workload.STAGE_NAMES, 1):
            previous = results[-1] if results else None
            result = run.run_stage(binary, output, workspace, relay, phase, phase == len(workload.STAGE_NAMES),
                                   previous["task_id"] if previous else None, prepare=prepare)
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
        assert sum(row.get("forwarded", False) for row in rows) == relay.supplier_requests
        archive_hash = fixture.digest(workspace / "observations/archive/intake-control.txt")
        assert archive_hash == original_versions["early.txt"]
        holdout = check_closeout(binary, output, workspace)
        summary = {"task_id": results[-1]["task_id"], "stages": len(results), "cold_restores": len(results) - 1,
                   "requests": relay.calls, "supplier_requests": relay.supplier_requests,
                   "answer_coverage_passed_stages": sum(not stage["answer_coverage_errors"] for stage in results),
                   "final_grade": results[-1]["grade"], "final_answer": results[-1]["answer"],
                   "closeout_holdout": holdout,
                   "archive_sha256": archive_hash,
                   "current_observations": {name: fixture.digest(workspace / "observations" / name)
                                            for name in original_versions}}
        fixture.save(output / "summary.json", summary)
        return summary
    except Exception as error:
        fixture.save(output / "failure.json", {"error": str(error), "reserved_requests": relay.calls,
                                               "supplier_requests": relay.supplier_requests,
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
