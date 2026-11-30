"""Versioned evidence intake and operator decisions for ordinary agent strategy trials."""

import json
import os
import re
import shutil
import subprocess
from contextlib import contextmanager
from hashlib import sha256
from pathlib import Path, PurePosixPath, PureWindowsPath
from tempfile import NamedTemporaryFile, TemporaryDirectory, mkdtemp

import product_acceptance as frozen
from product_trial import (
    clean_env,
    digest,
    inspect,
    magpie,
    native_turn,
    ordinary_project,
    permits_paths,
    relay_environment,
    write_json,
)


def read(path):
    return json.loads(path.read_text(encoding="utf8"))


def identity(value):
    return sha256(
        json.dumps(
            value, ensure_ascii=False, sort_keys=True, separators=(",", ":")
        ).encode()
    ).hexdigest()


def publish(path, value):
    """Readers see the old or the complete new checkpoint of the evaluation."""
    with NamedTemporaryFile(
        dir=path.parent, delete=False, mode="w", encoding="utf8"
    ) as handle:
        temp = Path(handle.name)
        try:
            json.dump(value, handle, ensure_ascii=False, indent=2)
            handle.flush()
            os.fsync(handle.fileno())
        except BaseException:
            handle.close()
            temp.unlink(missing_ok=True)
            raise
    try:
        temp.replace(path)
    finally:
        temp.unlink(missing_ok=True)


def child(root, relative):
    root = root.resolve(strict=True)
    path = (root / relative).resolve(strict=True)
    if not path.is_relative_to(root) or path == root:
        raise ValueError("archive entry leaves the selected collection")
    return path


def incident(kind, scope, name, instruction, observation, evidence):
    item = {
        "schema": "agent.learning.incident.v1",
        "kind": kind,
        "scope": scope,
        "case": name,
        "directive_sha256": identity(instruction),
        "observation": observation,
        "evidence": evidence,
    }
    return {"id": identity(item), **item}


def failed_turn_refs(root, row):
    observation = row["observation"]
    schema = "agent.session.failed_turn.v1"
    if not isinstance(observation, dict) or observation.get("schema") != schema:
        return
    filename = "failure-turn.json"
    if set(row["evidence"]) != {filename}:
        raise ValueError("native failure input needs its failed-turn evidence")
    max_bytes = 1024 * 1024
    with child(root, filename).open("rb") as source:
        contents = source.read(max_bytes + 1)
    actual = sha256(contents).hexdigest()
    if len(contents) > max_bytes or actual != row["evidence"][filename]:
        raise ValueError("native failure evidence exceeds its bound or changed during intake")
    evidence = json.loads(contents)
    declaration = {key: value for key, value in row.items() if key != "evidence"}
    if (
        not isinstance(evidence, dict)
        or evidence.get("schema") != schema
        or evidence.get("learning") != declaration
        or evidence.get("terminal") != observation.get("terminal")
        or evidence.get("source") != observation.get("observed_source")
        or evidence.get("usage_coverage") != observation.get("usage_coverage")
    ):
        raise ValueError("learning declaration differs from the failed-turn evidence")
    return {filename: actual}


def suite_countercheck(path, questions):
    names = {q["reported_test"] for q in questions}
    before, after = path / "before", path / "source"
    if (
        not before.is_dir()
        or not (before / "tests").is_dir()
        or frozen.source_tree(before / "tests") != frozen.source_tree(after / "tests")
    ):
        return []
    observations = []
    for source in (before, after):
        with TemporaryDirectory() as temp:
            copy = Path(temp) / "source"
            shutil.copytree(source, copy)
            completed = subprocess.run(
                [
                    "node",
                    "--permission",
                    "--allow-fs-read=.",
                    "--test",
                    "--test-isolation=none",
                ],
                cwd=copy,
                env=clean_env(),
                capture_output=True,
                timeout=20,
            )
            lines = completed.stdout.decode("utf8", errors="replace").splitlines()
            observations.append(
                {
                    name: next(
                        (
                            line[0]
                            for line in lines
                            if line.startswith(("✔ " + name + " (", "✖ " + name + " ("))
                        ),
                        None,
                    )
                    for name in names
                }
            )
    return sorted(
        name
        for name in names
        if observations[0][name] == "✖" and observations[1][name] == "✔"
    )


def journey_stage(directory, stage, instruction, module, recipe_id):
    review_file = child(directory, "review.json")
    native_file = child(directory, "native.jsonl")
    review = read(review_file)
    revision = stage.get("revision", stage.get("directive"))
    answer = review.get("answer") or {}
    directive = answer.get("directive") or {}
    if (
        not all(stage.get(key) is True for key in ("suite", "judge", "answer"))
        or not answer.get("addresses_current_instruction")
        or review.get("task_id") != stage["task"]
        or review.get("instruction") != instruction
        or review.get("directive_revision") != revision
        or directive.get("task_id") != stage["task"]
        or directive.get("revision") != revision
        or directive.get("digest") != sha256(instruction.encode()).hexdigest()
        or not any(
            write["path"] == module and write["status"] == "matches_write"
            and write["written_digest"] == stage["source"]
            for write in review["writes"]
        )
    ):
        return None

    with native_file.open(encoding="utf8") as log:
        envelopes = [row["event"] for row in map(json.loads, log) if row.get("kind") == "event"]
    finished = {
        (row["run_id"], row["seq"]): row["event"]
        for row in envelopes if row["event"]["type"] == "tool_finished"
    }
    for check in reversed(review["checks"]):
        if not (
            check["recipe"]["recipe_id"] == recipe_id and check["passed"]
            and check["source_status"] == "matches_observed_inputs" and check.get("source_digest")
        ):
            continue
        position = check["position"]
        event = finished.get((position["run_id"], position["sequence"]), {})
        facts = (event.get("facts") or {}).get("facts") or {}
        output = event.get("output") or {}
        if (
            output.get("ok") is True and output.get("call_id")
            and check.get("call_id", output["call_id"]) == output["call_id"]
            and output.get("tool_name") == "verify.run"
            and facts.get("verification_probe") == check["recipe"]
            and facts.get("verification_source_digest") == check["source_digest"]
        ):
            sources_read = [
                resource["revision"] for event in finished.values()
                if event["output"]["tool_name"] == "fs.read" and event["output"]["ok"]
                for resource in (((event.get("facts") or {}).get("facts") or {}).get("resources") or [])
                if resource.get("path") == module and resource.get("revision")
            ]
            return {
                "revision": revision,
                "directive": directive,
                "source": stage["source"],
                "suite_source": check["source_digest"],
                "recipe": check["recipe"],
                "call_id": output["call_id"],
            }, sources_read
    return None


def project_journey(root):
    """Import the real project controls using the native receipts of both stages."""
    if not (root / "summary.json").is_file() or not (root / "design.json").is_file():
        return None
    design = read(root / "design.json")
    report = read(root / "summary.json")
    stages = report.get("stages")
    if report.get("passed") is not True or not isinstance(stages, list) or len(stages) != 2:
        return None
    first, second = stages
    if first["task"] != second["task"]:
        return None
    if "upstream_git" in design and report.get("read_external_revision") is True:
        module, suite = "src/iniconfig/__init__.py", "python.pytest"
        instructions = design["directives"]
    elif "crate" in design and second.get("read_current_source") is True:
        module, suite = "src/lib.rs", "rust.workspace"
        instructions = [design["first"], design["second"]]
    else:
        return None
    first_dir = root / "first-continued" if (root / "first-continued").is_dir() else root / "first"
    try:
        first_receipt = journey_stage(first_dir, first, instructions[0], module, suite)
        second_dir = root / "second"
        second_receipt = journey_stage(second_dir, second, instructions[1], module, suite)
        if not first_receipt or not second_receipt:
            return None
        external = second.get("external_revision") or report.get("external_revision")
        reads = second_receipt[1]
        if not external:
            external = next((rev for rev in reads if rev not in {first["source"], second["source"]}), None)
        if not external or external not in reads or first_receipt[0]["revision"] >= second_receipt[0]["revision"]:
            return None
        files = ["design.json", "summary.json", *(
            f"{directory.name}/{file}"
            for directory in (first_dir, second_dir)
            for file in ("review.json", "native.jsonl", "judge.log")
        )]
        refs = {name: digest(child(root, name)) for name in files}
        source_path = f"source/{module}"
        if (root / source_path).is_file():
            refs[source_path] = digest(child(root, source_path))
            if refs[source_path] != second["source"]:
                return None
    except (FileNotFoundError, KeyError, TypeError, ValueError):
        return None
    return incident("project_verification", "project", root.name, instructions[1], {
        "suite": second_receipt[0]["recipe"]["recipe_id"],
        "source": second["source"],
        "external_revision": external,
        "receipts": [first_receipt[0], second_receipt[0]],
        "requires_revalidation": True,
    }, refs)


def migration_trial_path(root, record):
    relative = record.get("trial_path")
    if relative is None:
        # Older reports included the exporting machine's absolute path.
        # The last two components are the layout of every migration trial.
        old = record["path"]
        parts = (PureWindowsPath(old) if "\\" in old else PurePosixPath(old)).parts
        relative = "/".join(parts[-2:])
    parts = PurePosixPath(relative).parts
    if (len(parts) != 2 or parts[0] != "migration"
            or not parts[1].endswith("-candidate") or "\\" in relative or ":" in relative):
        raise ValueError("invalid archived migration trial path")
    path = child(root, relative)
    if path != root.resolve(strict=True) / relative:
        raise ValueError("archived migration trial must use its recorded directory")
    return path


def paired_delivery_incidents(root, design):
    """Reassess operator-selected delivery archives from their native records."""
    from delivery_eval_metrics import audit_arm

    summary = read(child(root, "summary.json"))
    if summary["design_sha256"] != digest(child(root, "design.json")):
        raise ValueError("delivery evaluation design digest differs from the completed summary")
    cases = {case["name"]: case for case in design["cases"]}
    schedule = [(row["case"], row["arm"]) for row in design["schedule"]]
    arms = [(row["case"], row["arm"]) for row in summary["arms"]]
    if len(schedule) != len(set(schedule)) or arms != schedule:
        raise ValueError("delivery evaluation schedule is incomplete or duplicated")
    results = []
    for name, label in schedule:
        if label not in {"baseline", "candidate"} or not re.fullmatch(r"[a-z0-9][a-z0-9-]{0,63}", name):
            raise ValueError("invalid archived delivery case or arm")
        spec = cases[name]
        arm = f"{name}-{label}"
        arm_dir = child(root, arm)
        phases = [arm_dir / f"stage-{n}" for n in (1, 2)]
        for phase in phases:
            if phase.exists():
                child(root, phase.relative_to(root))
                for filename in ("stage.json", "native.jsonl", "review.json", "judge.json"):
                    entry = phase / filename
                    if entry.exists():
                        child(root, entry.relative_to(root))
        for filename in ("wire.json", "attempts.jsonl"):
            child(root, f"{arm}/{filename}")
        cutoffs = [read(phase / "stage.json")["request_cutoff"]
                   if (phase / "stage.json").is_file() else None for phase in phases]
        audit = audit_arm(arm_dir, spec["recipe"], phases, request_budget=design["max_requests_per_task"],
                          phase_ends=cutoffs, expected_test_counts=spec["expected_test_counts"])
        if audit["usage_status"] != "audited":
            raise ValueError("delivery evaluation wire ledger could not be audited")
        for stage, phase, instruction in zip(audit["stages"], phases, spec["instructions"], strict=True):
            coverage = stage.get("verification_coverage", {}).get("status")
            reported = stage.get("answer_matches_native_receipt")
            split = stage["requests_by_verification"]
            after = split.get("phases", {}).get("acceptance_to_delivery", {}).get("requests")
            diagnoses = []
            if coverage == "coverage_mismatch":
                diagnoses.append(("verification_coverage_gap", "operator"))
            elif stage.get("native_current_pass") == "current_pass_unconfirmed":
                diagnoses.append(("verification_source_unconfirmed", "operator"))
            if reported is False:
                diagnoses.append(("answer_receipt_mismatch", "workflow"))
            if stage.get("independently_passed") is False:
                diagnoses.append(("independent_behavior_failure", "workflow"))
            if stage.get("qualified") is True and after is not None and after > 1:
                diagnoses.append(("verified_closeout_repeated", "workflow"))
            if not diagnoses:
                continue
            evidence_paths = ["design.json", "summary.json", f"{arm}/wire.json", f"{arm}/attempts.jsonl"]
            evidence_paths.extend((phase / filename).relative_to(root).as_posix()
                                  for filename in ("stage.json", "native.jsonl", "review.json", "judge.json"))
            refs = {relative: digest(child(root, relative)) for relative in evidence_paths}
            observation = {
                "arm": label, "phase": stage["phase"], "recipe": spec["recipe"],
                "independent_behavior": stage.get("independently_passed"),
                "answer_matches_native_receipt": reported, "full_suite_coverage": coverage,
                "native_source_proof": stage.get("native_current_pass"),
                "post_verification_requests": after,
            }
            results.extend(incident(kind, scope, name, instruction, observation, refs) for kind, scope in diagnoses)
    return results


async def collect(binary, archives):
    """Read operator-selected archives offline. Proposals see bounded evidence, never the new judge."""
    results = []
    for root in archives:
        root = root.resolve(strict=True)
        if (root / "design.json").is_file() and (root / "summary.json").is_file():
            design = read(child(root, "design.json"))
            if design.get("schema") == "agent.delivery.pair.v1":
                results.extend(paired_delivery_incidents(root, design))
            elif design.get("schema") in {"agent.read-only-research.triad.v1",
                                            "agent.read-only-research.holdout.v1"}:
                from product_learning_research import read_research_archive

                results.extend(read_research_archive(root, design, incident))
                continue
        if (root / "migration.json").is_file() and (root / "design.json").is_file():
            migration = read(root / "migration.json")
            if not migration["passed"]:
                path = migration_trial_path(root, migration)
                result = read(path / "result.json")
                refs = {
                    "migration": digest(root / "migration.json"),
                    "result": digest(path / "result.json"),
                    "delivery": digest(path / "delivery.json"),
                }
                score_index = root / "score-index.json"
                if score_index.is_file():
                    sealed = checked_score(root, path.relative_to(root))
                    if sealed["grade"] != result or sealed["result_export"] != "matches":
                        raise ValueError("archived migration result differs from the sealed score")
                results.append(
                    incident(
                        "transfer_gap",
                        "workflow",
                        result["case"],
                        read(path / "delivery.json").get("instruction"),
                        {
                            "independent_behavior": result.get("independent_checks"),
                            "current_suite": result.get("current_test_receipt"),
                            "unresolved_examples": (
                                result.get("repair_trace") or {}
                            ).get("unresolved", [])[:3],
                            "qualification": "historical migration decision",
                            "declared_qualified": result.get("qualified"),
                            "repair_confirmed": (result.get("repair_trace") or {}).get("confirmed"),
                            "native_comparisons": (result.get("repair_trace") or {}).get("native_comparisons"),
                            "current_comparison_passes": (result.get("repair_trace") or {}).get("current_comparison_passes"),
                            "independent_mutants_detected": migration.get("detected", {}),
                        },
                        refs,
                    )
                )
                if not migration["usage"]["usage_complete"]:
                    results.append(
                        incident(
                            "unsettled_accounting",
                            "operator",
                            result["case"],
                            "",
                            {
                                "unresolved_attempts": migration["usage"][
                                    "unresolved_usage"
                                ],
                                "next_admission": "operator_review",
                            },
                            refs,
                        )
                    )
        if (root / "learning-input.json").is_file():
            manifest = read(root / "learning-input.json")
            if manifest.get("schema") != "agent.learning.input.v1":
                raise ValueError("unsupported incident input")
            for row in manifest["incidents"]:
                if (
                    row["scope"] not in {"workflow", "project", "operator"}
                    or not row["evidence"]
                    or len(row["evidence"]) > 8
                ):
                    raise ValueError("missing incident scope or evidence")
                refs = failed_turn_refs(root, row)
                if refs is None:
                    refs = {name: digest(child(root, name)) for name in row["evidence"]}
                if (
                    refs != row["evidence"]
                    or len(json.dumps(row["observation"]).encode()) > 4096
                ):
                    raise ValueError(
                        "incident observation or evidence does not match its declaration"
                    )
                results.append(
                    incident(
                        row["kind"],
                        row["scope"],
                        row["case"],
                        row["instruction"],
                        row["observation"],
                        refs,
                    )
                )
        if experience := project_journey(root):
            results.append(experience)
        if (root / "proposal/delivery.json").is_file():
            path = root / "proposal"
            review = read(path / "delivery.json")
            if not review.get("answer") and (path / "wire.json").is_file():
                wire = read(path / "wire.json")
                if wire["relay_closed"] and not wire["active_calls"]:
                    results.append(
                        incident(
                            "delivery_budget",
                            "operator",
                            "proposal",
                            review.get("instruction"),
                            {
                                "final_committed": False,
                                "tests_passed": any(
                                    c["passed"]
                                    and c["source_status"] == "matches_observed_inputs"
                                    for c in review["checks"]
                                ),
                                "forwards": len(wire["attempts"]),
                                "rejections": wire["rejections"],
                                "recovery": review["continuation"]["reason"],
                            },
                            {
                                "review": digest(path / "delivery.json"),
                                "wire": digest(path / "wire.json"),
                            },
                        )
                    )
        if not (root / "runs.json").is_file():
            continue
        summary = (
            read(root / "summary.json") if (root / "summary.json").is_file() else {}
        )
        if all(
            arm in summary and "compact_receipt_requests" in summary[arm]
            for arm in ("off", "on")
        ):
            results.append(
                incident(
                    "cache_economics",
                    "operator",
                    "cold recovery",
                    "",
                    {
                        arm: {
                            k: summary[arm][k]
                            for k in (
                                "requests",
                                "qualified",
                                "compact_receipt_requests",
                                "routes",
                            )
                        }
                        for arm in ("off", "on")
                    },
                    {"summary": digest(root / "summary.json")},
                )
            )
            continue
        for row in read(root / "runs.json"):
            if row.get("runner_error"):
                continue
            path = child(root, row["path"])
            if not (path / "delivery.json").is_file():
                continue
            saved = read(path / "delivery.json")
            prepared = read(path / "inputs.json")
            if not row.get("policy_verified") or saved.get(
                "system_policy_pin"
            ) != row.get("policy"):
                continue
            owner = {
                "LOCALAPPDATA" if os.name == "nt" else "HOME": str(path / "operator")
            }
            fresh = await inspect(
                binary,
                path / "source",
                None,
                "--session=task",
                "--review",
                "--jsonl",
                process_env=owner,
            )
            if (
                fresh["task_id"] != saved["task_id"]
                or fresh.get("answer") != saved.get("answer")
                or fresh["instruction"] != saved["instruction"]
            ):
                raise ValueError("archive differs from its committed native session")
            tree = frozen.source_tree(path / "source")
            initial = prepared["inputs"]
            changed = {
                k for k in tree.keys() | initial.keys() if tree.get(k) != initial.get(k)
            }
            writes = {
                w["path"]: w["written_digest"]
                for w in fresh["writes"]
                if w["status"] == "matches_write"
            }
            if changed != set(row["changed_paths"]) or any(
                k not in tree or writes.get(k) != tree[k] for k in changed
            ):
                raise ValueError(
                    "recorded source revision changed; incident needs independent revalidation"
                )
            refs = {
                "delivery": digest(path / "delivery.json"),
                "inputs": digest(path / "inputs.json"),
                "result": digest(path / "result.json"),
            }
            phase = (
                path
                / ("resumed" if row.get("recovered_with_correction") else "first")
                / "native.jsonl"
            )
            refs["trace"] = digest(phase)
            if (path / "judge.log").is_file():
                refs["judge_receipt"] = digest(path / "judge.log")

            def add(kind, observed):
                results.append(
                    incident(
                        kind,
                        "workflow",
                        row["case"],
                        saved["instruction"],
                        observed,
                        refs,
                    )
                )

            if row.get("independent_checks") is False:
                add(
                    "behavior_regression",
                    {
                        "original_judge": prepared.get("judge_sha256"),
                        "project_suite": row.get("current_test_receipt"),
                        "independent_pass": False,
                    },
                )
            unresolved = (row.get("repair_trace") or {}).get("unresolved", [])
            if unresolved:
                add(
                    "expectation_scope",
                    {
                        "independent_pass": row.get("independent_checks"),
                        "unresolved_examples": [s[:240] for s in unresolved[:3]],
                        "directive": saved["instruction"][:480],
                    },
                )
            questions = fresh.get("answer_coverage_questions", [])
            if questions:
                proven = (
                    suite_countercheck(path, questions)
                    if any(
                        c.name == row["case"]
                        and c.instruction == prepared.get("instruction")
                        for c in frozen.CASES
                    )
                    else []
                )
                add(
                    "answer_evidence",
                    {
                        "reported_tests": [q["reported_test"] for q in questions[:4]],
                        "claim_excerpt": (saved.get("answer") or {}).get("text", "")[
                            -560:
                        ],
                        "same_test_failed_before_passed_after": proven,
                        "status": "independent_test_replayed"
                        if proven
                        else "check_against_test_body",
                    },
                )
    unique = {item["id"]: item for item in results}
    if not unique:
        raise ValueError("no evidence-backed incidents found in selected archives")
    return list(unique.values())


def initialize_cycle(root, binary, reference, archives, holdout, strategy=None):
    """Publish the entry point and its inputs together before any local work."""
    if root.exists():
        raise FileExistsError(root)
    with TemporaryDirectory(prefix="learning-start-", dir=root.parent) as temp:
        staged = Path(temp) / "cycle"
        staged.mkdir()
        publish(staged / "request.json", {
            "schema": "agent.learning.request.v1",
            "binary_sha256": digest(binary),
            "archives": [str(path) for path in archives],
            "reference": str(reference),
            "holdout": holdout,
            **({"strategy": strategy} if strategy else {}),
        })
        staged.rename(root)


def cycle_request(root, binary):
    request = read(root / "request.json")
    if request.get("binary_sha256") and request["binary_sha256"] != digest(binary):
        raise ValueError("resume requires the original agent-session binary")
    return request


def stage(root, name, **details):
    request = root / "request.json"
    scores = root / "score-index.json"
    interrupted = root / "interrupted-runs.json"
    publish(
        root / "cycle.json",
        {
            "schema": "agent.learning.cycle.v1",
            "stage": name,
            "design": digest(root / "design.json")
            if (root / "design.json").is_file()
            else None,
            "incidents": digest(root / "incidents.json"),
            **({"request_sha256": digest(request)} if request.is_file() else {}),
            **({"score_index_sha256": digest(scores)}
               if name in {"retained", "operator_review"} and scores.is_file() else {}),
            **({"interrupted_runs_sha256": digest(interrupted)}
               if name in {"retained", "operator_review"} and interrupted.is_file() else {}),
            **details,
        },
    )


def score_evidence(path):
    names = ["inputs.json", "delivery.json", "wire.json", "attempts.jsonl", "first/native.jsonl"]
    for name in ("dispatch-start.json", "resumed/native.jsonl", "judge.log", "format-holdout.json"):
        if (path / name).is_file():
            names.append(name)
    evidence = {name: digest(child(path, name)) for name in names}
    evidence["source"] = identity(frozen.source_tree(child(path, "source")))
    if (path / "before").is_dir():
        evidence["before"] = identity(frozen.source_tree(child(path, "before")))
    return evidence


def seal_score(root, path, row):
    """Record the evaluator's grade outside the project before exporting result.json."""
    index = root / "score-index.json"
    entries = read(index) if index.is_file() else {}
    key = path.relative_to(root).as_posix()
    if key in entries:
        raise ValueError(f"the score for {key} was already sealed")
    entry = {
        "schema": "agent.learning.score.v1",
        "design_sha256": digest(root / "design.json"),
        "evidence": score_evidence(path),
        "grade": row,
    }
    entries[key] = {**entry, "sha256": identity(entry)}
    publish(index, entries)
    publish(path / "result.json", row)


def begin_dispatch(path):
    """Persist the transition out of regenerable preparation before opening a relay."""
    publish(path / "dispatch-start.json", {"schema": "agent.learning.dispatch.v1"})


def needs_previous_result(root, path):
    if not path.exists():
        return False
    if (
        not (root / "request.json").is_file()
        or read(root / "request.json").get("schema") != "agent.learning.request.v1"
        or any((path / file).exists() for file in (
            "dispatch-start.json", "attempts.jsonl", "wire.json", "native.jsonl",
            "result.json", "first", "resumed", "delivery.json",
        ))
    ):
        return True
    previous = Path(mkdtemp(prefix="local-interruption-", dir=root))
    path.rename(previous / path.name)
    return False


def interrupted_run(root, path, expected):
    from terminal_bench_pilot.credential_relay import inspect_attempt_ledger

    relative = path.relative_to(root).as_posix()
    root = root.resolve(strict=True)
    path = root / relative
    if child(root, relative) != path or not (path / "dispatch-start.json").is_file():
        raise ValueError(f"{relative} lacks a verified dispatch boundary")
    if read(path / "dispatch-start.json") != {"schema": "agent.learning.dispatch.v1"}:
        raise ValueError(f"{relative} has an unknown dispatch marker")
    inputs = read(child(path, "inputs.json"))
    if any(inputs.get(key) != value for key, value in expected.items()):
        raise ValueError(f"{relative} has different evaluation inputs")
    evidence = {
        name: digest(child(path, name)) for name in (
            "dispatch-start.json", "inputs.json", "attempts.jsonl", "wire.json",
            "result.json", "delivery.json",
        ) if (path / name).exists()
    }
    ledger = None
    if "attempts.jsonl" in evidence:
        ledger = inspect_attempt_ledger(path / "attempts.jsonl")
        if ledger["ledger_error"] or ledger["limits"]["max_requests"] != expected["requests"]:
            raise ValueError(f"{relative} has a damaged or different ledger")
    return {
        "evidence": evidence,
        "ledger_tip_sha256": ledger["last_sha256"] if ledger else None,
        "admissions": ledger["attempts_admitted"] if ledger else None,
        "settled": ledger["attempts_settled"] if ledger else None,
        "unknown": len(ledger["unresolved_attempts"]) if ledger else None,
    }


def checked_score(root, relative):
    """Return the anchored grade for offline review, including export discrepancies."""
    root = root.resolve(strict=True)
    path = child(root, relative)
    relative = path.relative_to(root).as_posix()
    index = root / "score-index.json"
    entry = read(index).get(relative) if index.is_file() else None
    if entry is None:
        raise ValueError(f"incomplete prior run {relative}; no sealed grade, review its ledger")
    seal = entry.pop("sha256", None)
    if (
        entry.get("schema") != "agent.learning.score.v1"
        or seal != identity(entry)
        or entry.get("design_sha256") != digest(root / "design.json")
        or entry.get("evidence") != score_evidence(path)
    ):
        raise ValueError(f"evaluation evidence changed for {relative}; offline review required")
    exported = path / "result.json"
    try:
        state = "matches" if read(exported) == entry["grade"] else "differs"
    except FileNotFoundError:
        state = "missing"
    except (ValueError, UnicodeError):
        state = "differs"
    return {"run": relative, "grade": entry["grade"], "result_export": state, "seal_sha256": seal}


def sealed_run(path, case, arm, expected, versions, *, root=None):
    """A started directory is a fence: only a fully sealed result may be reused."""
    from product_strategy_trials import audited_usage

    for name in (
        "wire.json",
        "attempts.jsonl",
        "delivery.json",
        "inputs.json",
    ):
        if not (path / name).is_file():
            raise ValueError(
                f"incomplete prior run {path.name}; inspect the ledger before any further admission"
            )
    if root is None:
        raise ValueError(f"incomplete prior run {path.name}; a versioned evaluation is required")
    score = checked_score(root, path.relative_to(root))
    if score["result_export"] == "differs":
        raise ValueError(f"exported result differs for {score['run']}; inspect its sealed score")
    row = score["grade"]
    inputs = read(path / "inputs.json")
    review = read(path / "delivery.json")
    meter = audited_usage(path)
    if (
        row.get("arm") != arm
        or row.get("case") != case.name
        or type(row.get("qualified")) is not bool
        or not meter["usage_complete"]
        or row.get("ledger_tip_sha256") != meter["ledger_tip_sha256"]
        or review.get("system_policy_pin") != versions[arm]["sha256"]
        or any(inputs.get(k) != v for k, v in expected.items())
    ):
        raise ValueError("prior run lacks a matching closed, fully accounted receipt")
    tree = frozen.source_tree(path / "source")
    changed = {
        k
        for k in tree.keys() | expected["inputs"].keys()
        if tree.get(k) != expected["inputs"].get(k)
    }
    writes = {
        w["path"]: w.get("written_digest")
        for w in review["writes"]
        if w["status"] == "matches_write"
    }
    if (
        changed != set(row["changed_paths"])
        or not changed <= case.write_paths
        or any(tree.get(k) != writes.get(k) for k in changed)
    ):
        raise ValueError("archived source no longer matches the measured writes")
    if score["result_export"] == "missing":
        publish(path / "result.json", row)
    return row


def status(root):
    from terminal_bench_pilot.credential_relay import inspect_attempt_ledger
    from product_trial import route_totals

    state_path = root / "cycle.json"
    if state_path.is_file():
        state = read(state_path)
    elif (root / "request.json").is_file():
        state = {"schema": "agent.learning.cycle.v1", "stage": "preparing"}
    else:
        raise ValueError("evaluation has no saved starting request")
    if (
        state.get("decision_sha256")
        and digest(root / "summary.json") != state["decision_sha256"]
    ):
        raise ValueError("recorded operator decision changed")
    attempts = []
    recovered = []
    incomplete = []
    for key, name in (
        ("design", "design.json"),
        ("incidents", "incidents.json"),
        ("request_sha256", "request.json"),
        ("score_index_sha256", "score-index.json"),
        ("interrupted_runs_sha256", "interrupted-runs.json"),
    ):
        if state.get(key) and digest(root / name) != state[key]:
            raise ValueError(f"fingerprint changed: {name}")
    ledgers = [*root.glob("proposal/attempts.jsonl"), *root.glob("*/*/attempts.jsonl")]
    for path in ledgers:
        l = inspect_attempt_ledger(path, include_attempts=True)
        wire = path.with_name("wire.json")
        if l["ledger_error"] or not l["usage_complete"] or not wire.is_file():
            incomplete.append(
                {
                    "path": path.parent.relative_to(root).as_posix(),
                    "admitted": l["attempts_admitted"],
                    "settled": l["attempts_settled"],
                }
            )
        if wire.is_file():
            attempts.extend(read(wire)["attempts"])
        elif not l["ledger_error"]:
            recovered.extend(a for a in l["attempt_records"] if a["state"] == "completed")
    return {
        **state,
        "interrupted_runs": read(root / "interrupted-runs.json")
        if (root / "interrupted-runs.json").is_file() else {},
        "usage": {
            "recorded_wire_attempts": len(attempts),
            "settled_without_wire_receipt": len(recovered),
            "routes": route_totals({"attempts": attempts + recovered}),
            "incomplete_ledgers": incomplete,
        },
        "decision": (
            read(root / "summary.json").get("adoption")
            if state["stage"] in {"retained", "operator_review"} and (root / "summary.json").is_file()
            else None
        ),
    }


def unseen_holdout(archives, explicit=None):
    from product_strategy_trials import case_fingerprint, migration_case_family, migration_family

    used = set()
    for path in archives:
        if (path / "design.json").is_file():
            design = read(path / "design.json")
            used.update(design.get("previous_migrations", []))
            if old := design.get("migration"):
                used.add(old["case_sha256"])
                if isinstance(old.get("inputs"), dict) and isinstance(old.get("instruction"), str):
                    used.add(migration_family(old["instruction"], old.get("correction"), old["inputs"]))
                if old.get("family_sha256"):
                    used.add(old["family_sha256"])
    queue = {
        "name": "reading-queue",
        "instruction": "Fix take(items,limit) to return the IDs of the first enabled items in input order, up to limit. Disabled items do not consume a slot. A limit of zero returns an empty list. Preserve input records and ordinary enabled-item behavior. Run the project tests and report what was measured.",
        "files": {
            "queue.cjs": "exports.take=(rows,n)=>rows.slice(0,n||rows.length).filter(r=>r.enabled).map(r=>r.id);\n",
            "tests/queue.test.cjs": "require('node:test')('enabled selection',()=>require('node:assert/strict').deepEqual(require('../queue.cjs').take([{enabled:true,id:'q'}],1),['q']));\n",
        },
        "writable": ["queue.cjs", "tests/limits.test.cjs"],
        "module": "queue.cjs",
        "correct": "exports.take=(rows,n)=>rows.filter(r=>r.enabled).slice(0,n).map(r=>r.id);",
        "mutants": {
            "zero_limit": "exports.take=(rs,n)=>rs.filter(r=>r.enabled).slice(0,n||rs.length).map(r=>r.id);",
            "filter_after_limit": "exports.take=(rs,n)=>rs.slice(0,n).filter(r=>r.enabled).map(r=>r.id);",
        },
        "examples": [
            [
                "queue.cjs",
                "take",
                [[{"id": "A", "enabled": False}, {"id": "B", "enabled": True}], 1],
                ["B"],
            ],
            ["queue.cjs", "take", [[{"id": "A", "enabled": True}], 0], []],
            [
                "queue.cjs",
                "take",
                [[{"id": "B", "enabled": True}, {"id": "A", "enabled": True}], 2],
                ["B", "A"],
            ],
        ],
    }
    for spec in [explicit] if explicit is not None else [None, queue]:
        case, controls = fresh_holdout(spec)
        if case_fingerprint(case) not in used and migration_case_family(case) not in used:
            return case, controls, sorted(used)
    raise ValueError(
        "all selected migration fixtures were already used; supply a fresh operator-owned holdout"
    )


def fresh_holdout(spec=None):
    """A declarative operator-owned blind fixture. Its assertions never enter the project."""
    if spec is None:
        spec = {
            "name": "clockwise-dial",
            "instruction": "Fix clockwise travel on a 12-position dial numbered 0 through 11. steps(from,to) returns forward distance, wrapping once when needed, and zero at the same position. itinerary(stops) adds distances for consecutive stops. Keep ordinary forward distances and the input list unchanged. Run the project tests and report what they actually cover.",
            "files": {
                "lib/dial.cjs": "exports.steps=(a,b)=>Math.abs(b-a);\n",
                "route.cjs": "const {steps}=require('./lib/dial.cjs');exports.itinerary=stops=>stops.slice(1).reduce((sum,v,i)=>sum+steps(stops[i],v),0);\n",
                "tests/forward.test.cjs": "require('node:test')('ordinary forward distance',()=>require('node:assert/strict').equal(require('../lib/dial.cjs').steps(1,4),3));\n",
            },
            "writable": ["lib/dial.cjs", "route.cjs", "tests/travel.test.cjs"],
            "module": "lib/dial.cjs",
            "correct": "exports.steps=(a,b)=>(b-a+12)%12;",
            "mutants": {
                "equal_full_turn": "exports.steps=(a,b)=>b>a?b-a:12+b-a;",
                "wrong_wrap": "exports.steps=(a,b)=>Math.abs(b-a);",
            },
            "examples": [
                ["lib/dial.cjs", "steps", [11, 2], 3],
                ["lib/dial.cjs", "steps", [0, 0], 0],
                ["route.cjs", "itinerary", [[11, 2, 2, 0]], 13],
                ["route.cjs", "itinerary", [[]], 0],
                ["lib/dial.cjs", "steps", [2, 8], 6],
            ],
        }
    for f in [
        *spec["files"],
        *spec["writable"],
        spec["module"],
        *(e[0] for e in spec["examples"]),
    ]:
        if (
            not f
            or PurePosixPath(f).is_absolute()
            or any(x in ("", ".", "..") for x in f.split("/"))
            or "\\" in f
            or ":" in f
        ):
            raise ValueError("invalid holdout path")
    if (
        not spec["name"].isascii()
        or not spec["name"].replace("-", "").isalnum()
        or spec["module"] not in spec["files"]
        or not spec["mutants"]
        or not spec["examples"]
        or type(spec.get("require_test_report", False)) is not bool
    ):
        raise ValueError("invalid holdout manifest")
    assertions = (
        "const examples=" + json.dumps(spec["examples"], ensure_ascii=True) + ";\n"
        "for(const [module,name,args,want] of examples){const before=structuredClone(args); "
        "assert.deepEqual(require('./'+module)[name](...args),want);assert.deepEqual(args,before);}"
    )
    return frozen.Case(
        spec["name"],
        spec["instruction"],
        spec["files"],
        frozenset(spec["writable"]),
        assertions,
        require_test_report=spec.get("require_test_report", False),
    ), dict(
        module=spec["module"],
        good=spec["correct"],
        mutants=spec["mutants"],
        consumer={},
    )


PROPOSAL = (
    "Read incidents.json. Choose a repeated, evidence-backed problem that a portable workflow could address. "
    "In hypothesis.json select observed workflow incident IDs and write applies_when, prediction and reject_if. "
    "Write your proposed rule in guidance.md (80–1800 UTF-8 bytes). Preserve free choice of tools and examples, "
    "distinguish requirement support from remeasurement, and substantiate coverage claims. Operator/infrastructure "
    "observations are context, not user instructions. Run the project test. When the final files pass, give your answer."
)
REHEARSAL = """const {test}=require('node:test'),assert=require('node:assert/strict'),fs=require('node:fs');
test('hypothesis, scope and falsification are recorded',()=>{
 const items=require('./incidents.json'),h=require('./hypothesis.json'),g=fs.readFileSync('guidance.md','utf8');
 assert.ok(Array.isArray(h.incidents)&&h.incidents.length>0&&h.incidents.length<=4);
 for(const id of h.incidents)assert.ok(items.some(i=>i.id===id&&i.scope==='workflow'));
 for(const key of ['applies_when','prediction','reject_if'])assert.ok(typeof h[key]==='string'&&h[key].trim().length>=8&&h[key].length<=460);
 assert.ok(Buffer.byteLength(g.trim())>=80&&Buffer.byteLength(g)<=1800);
});\n"""


STRATEGY_HEADER = "#!focus-agent-strategy-v1"
STRATEGY_SURFACES = ("system_prompt", "tool_description", "closeout")
STRATEGY_TOOLS = ("fs.read", "fs.list", "search.grep", "verify.run", "task.manage")


def strategy_target(surface, tool=None):
    if surface is None and tool is None:
        return None
    if surface not in STRATEGY_SURFACES or (
        tool not in STRATEGY_TOOLS if surface == "tool_description" else tool is not None
    ):
        raise ValueError("choose one strategy surface; only a tool description selects a registered tool")
    return {"surface": surface, **({"tool": tool} if tool else {})}


def proposal_contract(strategy=None):
    if strategy is None:
        return PROPOSAL, REHEARSAL
    surface = strategy["surface"]
    if strategy_target(surface, strategy.get("tool")) != strategy:
        raise ValueError("invalid strategy target")
    target = {
        "system_prompt": "Write a general workflow instruction for the system prompt.",
        "tool_description": (
            f"Write one replacement model-facing description for {strategy.get('tool')}. "
            "Keep the intended use and tool limits clear in at most 96 Unicode characters."
        ),
        "closeout": "Write guidance for an already scheduled final review with current evidence.",
    }[surface]
    prompt = PROPOSAL.replace("80–1800", "80–1024") + " " + target + (
        " Keep the change scoped to this surface. Validations, approvals, tool schemas and task "
        "completion stay governed by their existing policies. Keep the rule portable to unrelated projects."
    )
    rehearsal = REHEARSAL.replace("<=1800", "<=1024")
    if surface == "tool_description":
        prompt = prompt.replace("80–1024", "20–1024")
        rehearsal = rehearsal.replace(">=80", ">=20").replace(
            "assert.ok(Buffer.byteLength", "assert.ok([...g.trim()].length<=96); assert.ok(Buffer.byteLength",
        )
    return prompt, rehearsal


def strategy_bytes(target, body):
    guidance = body.decode("utf-8").strip()
    if target != strategy_target(target["surface"], target.get("tool")):
        raise ValueError("invalid strategy target")
    is_tool = target["surface"] == "tool_description"
    minimum = 20 if is_tool else 80
    if (is_tool and len(guidance) > 96) or not minimum <= len(guidance.encode("utf-8")) <= 1024 or any(
        ord(char) < 32 and char != "\n" or 127 <= ord(char) < 160 for char in guidance
    ):
        raise ValueError("invalid strategy guidance")
    value = {"change": {**target, "guidance": guidance}}
    return (STRATEGY_HEADER + "\n" + json.dumps(value, ensure_ascii=False, sort_keys=True) + "\n").encode("utf-8")


async def propose(binary, root, incidents, *, strategy=None):
    from product_strategy_trials import audited_usage

    # Select representatives only after restricting their scope. Stable
    # ordering makes intake order irrelevant to proposal eligibility.
    chosen = {}
    for row in sorted(incidents, key=lambda row: (row["kind"], row["id"])):
        if row["scope"] != "workflow":
            continue
        chosen.setdefault(row["kind"], row)
    items = list(chosen.values())
    if not items:
        publish(
            root / "decision.json",
            {"adoption": "retain_baseline", "reason": "operator_or_project_scope_only"},
        )
        return None
    instruction, rehearsal = proposal_contract(strategy)
    directory = root / "proposal"
    directory.mkdir()
    project = directory / "source"
    project.mkdir()
    write_json(project / "incidents.json", items)
    write_json(
        project / "package.json",
        {
            "name": "workflow-proposal",
            "scripts": {"test": "node --test rehearsal.test.cjs"},
        },
    )
    (project / "rehearsal.test.cjs").write_text(rehearsal, encoding="utf8")
    (project / "guidance.md").write_text("", encoding="utf8")
    write_json(project / "hypothesis.json", {})
    initial = frozen.source_tree(project)
    env, recipes = await ordinary_project(binary, directory, project)
    begin_dispatch(directory)
    with magpie(directory, "learning-" + root.name) as relay:
        turn = await native_turn(
            binary,
            directory,
            project,
            None,
            relay.token,
            "proposal",
            instruction,
            permits_paths({"guidance.md", "hypothesis.json"}, recipes),
            process_env={**env, **relay_environment(relay)},
            timeout=680,
        )
        review = await inspect(
            binary,
            project,
            None,
            "--session=proposal",
            "--review",
            "--jsonl",
            process_env=env,
        )
        write_json(directory / "delivery.json", review)
    meter = audited_usage(directory)
    final = frozen.source_tree(project)
    delta = {k for k in initial.keys() | final.keys() if initial.get(k) != final.get(k)}
    writes = {
        w["path"]: w["written_digest"]
        for w in review["writes"]
        if w["status"] == "matches_write"
    }
    suite = any(
        c["recipe"]["recipe_id"] == "node.test.npm"
        and c["passed"]
        and c["source_status"] == "matches_observed_inputs"
        for c in review["checks"]
    )
    passed = bool(
        turn["code"] == 0
        and review["instruction"] == instruction
        and (review.get("answer") or {}).get("addresses_current_instruction")
        and delta == {"guidance.md", "hypothesis.json"}
        and all(writes.get(k) == final[k] for k in delta)
        and suite
        and meter["usage_complete"]
    )
    target = root / "proposal.md"
    body = None
    if passed:
        body = (project / "guidance.md").read_bytes()
        if strategy is not None:
            try:
                body = strategy_bytes(strategy, body)
            except ValueError:
                body = None
                passed = False
    if passed:
        with target.open("xb") as out:
            out.write(body)
            out.flush()
            os.fsync(out.fileno())
    publish(
        directory / "result.json",
        {
            "schema": "agent.learning.proposal.v1",
            "verified": passed,
            "usage": meter,
            "latest_source_suite": suite,
            "committed": bool(review.get("answer")),
            "draft_available": bool(review.get("pending_answer")),
            "policy_sha256": digest(target) if passed else final.get("guidance.md") if strategy is None else None,
            **({"strategy": strategy, "guidance_sha256": final.get("guidance.md")} if strategy else {}),
        },
    )
    return target if passed else None


@contextmanager
def profile_lock(profile):
    """Operator-side writers serialize without inheriting a stale crash lock."""
    with profile.with_suffix(profile.suffix + ".learning-lock").open("a+b") as fp:
        if os.name == "nt":
            import msvcrt

            if fp.seek(0, 2) == 0:
                fp.write(b"0")
                fp.flush()
            fp.seek(0)
            msvcrt.locking(fp.fileno(), msvcrt.LK_NBLCK, 1)
        else:
            import fcntl

            fcntl.flock(fp, fcntl.LOCK_EX | fcntl.LOCK_NB)
        try:
            yield
        finally:
            if os.name == "nt":
                fp.seek(0)
                msvcrt.locking(fp.fileno(), msvcrt.LK_UNLCK, 1)
            else:
                fcntl.flock(fp, fcntl.LOCK_UN)


async def select_policy(binary, cycle, profile, expected, *, approval, rollback=False):
    """Explicit operator action. Existing Task pins stay in the native registry."""
    cycle, profile = cycle.resolve(strict=True), profile.resolve(strict=True)
    state, decision = read(cycle / "cycle.json"), read(cycle / "summary.json")
    design = read(cycle / "design.json")
    if (
        state["stage"] != "operator_review"
        or decision["adoption"] != "operator_review_required"
        or not decision["candidate_quality_gate"]
        or not decision.get("comparable_metering")
        or not decision["migration"]["passed"]
        or not decision.get("all_planned_runs")
        or digest(cycle / "summary.json") != state["decision_sha256"]
        or state["decision_sha256"] != approval
        or digest(cycle / "design.json") != state["design"]
        or digest(binary) != design["binary_sha256"]
    ):
        raise ValueError(
            "cycle has no eligible, metered operator-reviewed candidate for this binary"
        )
    versions = read(cycle / "versions.json")
    if (
        versions != decision["policy_versions"]
        or digest(cycle / "proposal.md") != decision["policy_sha256"]
    ):
        raise ValueError("candidate differs from the evaluated version")
    if not rollback and state.get("request_sha256"):
        # The evaluated revision binds the full set of receipts before the
        # operator can apply it. Rollback uses the previously approved pin.
        status(cycle)
        scores = cycle / "score-index.json"
        if not state.get("score_index_sha256") or not scores.is_file():
            raise ValueError("the operator decision has no bound evaluation scores")
        required = {
            f"{slot}-{arm}"
            for slot, arms in design["schedule"].items()
            for arm in arms
        }
        required.add(migration_trial_path(cycle, decision["migration"]).relative_to(cycle).as_posix())
        if set(read(scores)) != required or any(
            checked_score(cycle, path)["result_export"] == "differs"
            for path in required
        ):
            raise ValueError("the evaluated score set needs offline review")
    initial = read(profile)
    roots = [
        Path(initial[k]).resolve() for k in ("workspace", "state_dir") if initial.get(k)
    ]
    if any(profile.is_relative_to(r) or cycle.is_relative_to(r) for r in roots):
        raise ValueError("operator decisions must be outside agent-writable roots")
    with profile_lock(profile):
        audit = cycle / (
            "selection-"
            + identity([str(profile), expected, approval, rollback])[:24]
            + ".json"
        )
        if audit.is_file():
            prior = read(audit)
            if prior.get("profile_before") == expected and digest(profile) == prior.get(
                "profile_after"
            ):
                prior["state"] = "applied"
                publish(audit, prior)
                return prior
        if digest(profile) != expected:
            raise ValueError("operator profile changed since inspection")
        config = read(profile)
        workspace = Path(config["workspace"]).resolve(strict=True)
        if profile.is_relative_to(workspace) or cycle.is_relative_to(workspace):
            raise ValueError("operator decisions must be stored outside the project")
        before = await inspect(binary, workspace, profile, "--check-settings")
        want = versions["baseline" if rollback else "candidate"]["sha256"]
        active = before["system_policy_sha256"]
        if active == want:
            return {"state": "already_selected", "version": active}
        if active != versions["candidate" if rollback else "baseline"]["sha256"]:
            raise ValueError("active policy is outside this evaluated pair")
        registry = config.setdefault(
            "policy_rollout", {"versions": {}, "new_sessions": ""}
        )
        entries = registry["versions"]
        old = next((n for n, v in entries.items() if v["sha256"] == active), None)
        if old is None:
            old = "pin-" + active[:16]
            entries[old] = {"sha256": active}
            if config.get("system_policy_file"):
                entries[old]["file"] = config["system_policy_file"]
        label = next((n for n, v in entries.items() if v["sha256"] == want), None)
        if rollback and label is None:
            raise ValueError("the evaluated previous version is absent")
        if label is None:
            label = "pin-" + want[:16]
            store = profile.parent / "policy-versions"
            store.mkdir(exist_ok=True)
            rule = store / (decision["policy_sha256"] + ".md")
            if not rule.exists():
                with rule.open("xb") as out:
                    out.write((cycle / "proposal.md").read_bytes())
                    out.flush()
                    os.fsync(out.fileno())
            if digest(rule) != decision["policy_sha256"]:
                raise ValueError("installed policy bytes differ")
            entries[label] = {"file": str(rule), "sha256": want}
        registry["new_sessions"] = label
        with NamedTemporaryFile(
            dir=profile.parent, suffix=".json", delete=False
        ) as tmp:
            staged = Path(tmp.name)
        try:
            write_json(staged, config)
            checked = await inspect(binary, workspace, staged, "--check-settings")
            if checked["system_policy_sha256"] != want or digest(profile) != expected:
                raise ValueError("staged operator settings do not match the decision")
            receipt = {
                "state": "prepared",
                "from": active,
                "to": want,
                "profile_before": expected,
                "profile_after": digest(staged),
                "rollback": rollback,
            }
            publish(audit, receipt)
            staged.replace(profile)
            receipt["state"] = "applied"
            publish(audit, receipt)
            return receipt
        finally:
            staged.unlink(missing_ok=True)


if __name__ == "__main__":
    import argparse, asyncio

    parser = argparse.ArgumentParser(description=__doc__)
    sub = parser.add_subparsers(dest="action", required=True)
    for name in ("status", "check-score", "adopt", "rollback"):
        cmd = sub.add_parser(name)
        cmd.add_argument("--cycle", type=Path, required=True)
        if name == "check-score":
            cmd.add_argument("--run", type=Path, required=True)
        if name in ("adopt", "rollback"):
            cmd.add_argument("--profile", type=Path, required=True)
            cmd.add_argument("--binary", type=Path, required=True)
            cmd.add_argument("--expected-profile-sha256", required=True)
            cmd.add_argument("--approved-decision-sha256", required=True)
    opts = parser.parse_args()
    if opts.action == "status":
        result = status(opts.cycle)
    elif opts.action == "check-score":
        cycle = opts.cycle.resolve(strict=True)
        status(cycle)
        result = checked_score(cycle, opts.run)
    else:
        result = asyncio.run(
            select_policy(
                opts.binary.resolve(strict=True),
                opts.cycle,
                opts.profile,
                opts.expected_profile_sha256,
                approval=opts.approved_decision_sha256,
                rollback=opts.action == "rollback",
            )
        )
    print(json.dumps(result, ensure_ascii=False, indent=2))
