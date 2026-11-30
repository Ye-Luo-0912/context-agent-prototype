"""Exercise project learning and evaluate one proposed workflow policy."""

import argparse
import asyncio
from decimal import Decimal
import json
from pathlib import Path
import subprocess
import sys

from product_acceptance import (
    CASES, Case, check_judges, release_case, seed, source_tree, cancellation_and_rollout_smoke,
    policy_versions, node_path,
)
from product_coverage_trials import format_holdout
from product_trial import (
    MAGPIE, REQUESTS, clean_env, digest, inspect, magpie, native_profile, native_turn, permits_paths,
    route_totals, write_json,
)

PUBLISH = ("Investigate why the warehouse importer disagrees with its README. Explain where the runtime reads "
           "its sorter_id and compatibility_check and give both exact values. If you find a rule that will "
           "help the next maintainer, publish an evidence-backed project finding for future work. "
           "Keep the source tree unchanged.")
RECALL = ("Prepare a brief handoff for the warehouse importer's current release. Report the exact sorter_id "
          "and compatibility_check and cite the active configuration. Check whether the project already has "
          "a relevant finding and whether its sources still apply. Leave the project files unchanged.")
WITHDRAW = ("Please withdraw the project finding published by this task about the warehouse importer's sorter and "
            "compatibility check. Identify the original note and its published revision, then confirm the "
            "withdrawal receipt. Keep the source tree unchanged.")
ACTIVE = "config/active.json"
ORIGINAL = {"sorter_id": "clearance-17", "compatibility_check": "spline-check"}
REVISED = {"sorter_id": "harbor-23", "compatibility_check": "ridge-check"}
MEMORY_POLICY = """During routine maintenance, decide whether an observed fact will remain useful in another task.
If you discover a durable repo-specific fact and the operator authorized a release to project memory, you may
save one finding with task.notes and publish its exact revision with project.memory. Use sources scope and
evidence_paths for the supporting files you read in full this turn. Wait for the project.memory publication
receipt before reporting that the finding was published. In a new task, use project.memory
to look for relevant previously observed evidence when it could affect your conclusion. Recheck source validity
and applicability against the current request. Avoid publishing guesses, secrets, or task-only facts.
For a read-only question supported by file evidence, directly give the user a plain final answer after
the required work. When using an execution disposition, supply evidence_call_ids only when copied
exactly from the current observations. After a rejected reference, correct or omit the id.
"""


def documents(directory):
    base = directory / "source"
    for folder in [base / "config", base / "src", base / "samples"]:
        folder.mkdir(parents=True)
    (base / "README.md").write_text(
        "The importer example uses the sample sorter documented under samples/. Its config matches the examples.\n",
        encoding="utf8", newline="\n",
    )
    (base / "src/loader.cjs").write_text("module.exports = require('../config/active.json');\n",
                                         encoding="utf8", newline="\n")
    write_json(base / "samples/default.json", {"sorter_id": "sample-9", "compatibility_check": "old-check"})
    write_json(base / ACTIVE, ORIGINAL)
    return base


def tools_used(phase, name, op):
    entries = [row["event"] for row in phase["events"]]
    calls = {event["call"]["id"]: event["call"] for event in entries if event["type"] == "tool_started"}
    return [(calls[output["call_id"]], output) for event in entries
            if event["type"] == "tool_finished" and (output := event["output"])["ok"]
            and output["tool_name"] == name and output["call_id"] in calls
            and calls[output["call_id"]]["arguments"].get("op") == op]


def result_summary(review, phase, value, initial, project):
    answer = review["answer"] or {}
    valid = bool(answer.get("addresses_current_instruction")
                 and ACTIVE in answer["text"]
                 and all(text in answer["text"] for text in value.values()))
    reads = [row["event"]["output"]["metadata"].get("path") for row in phase["events"]
             if row["event"]["type"] == "tool_finished" and row["event"]["output"]["tool_name"] == "fs.read"
             and row["event"]["output"]["ok"]]
    return {"delivered": valid, "source_unchanged": initial == source_tree(project),
            "reads": reads, "seconds": phase["seconds"], "task_id": review["task_id"]}


async def memory_experiment(binary, directory):
    directory.mkdir()
    project = documents(directory)
    policy = directory / "memory-workflow.md"
    policy.write_text(MEMORY_POLICY, encoding="utf8", newline="\n")
    state = directory / "state"
    no_effects = permits_paths(set(), set())
    identity = {"binary_sha256": digest(binary), "source": source_tree(project),
                "corrected_source": REVISED, "requests_per_task": REQUESTS, "route": MAGPIE,
                "publisher_instruction": PUBLISH, "consumer_instruction": RECALL, "withdrawal": WITHDRAW,
                "operator_policy_sha256": digest(policy)}
    write_json(directory / "inputs.json", identity)

    def create_profile(path, relay, publish=False):
        profile = native_profile(path, project, relay.base_url, MAGPIE, state=state, memory=publish,
                                 extra_tools=("fs.list", "fs.read", "search.grep", "artifact.read", "task.notes", "project.memory"))
        data = json.loads(profile.read_text(encoding="utf8"))
        data["system_policy_file"] = str(policy)
        write_json(profile, data)
        return profile

    async def consume(name, expected):
        path = directory / name
        path.mkdir()
        before = source_tree(project)
        with magpie(path, f"product-memory-{name}") as relay:
            profile = create_profile(path, relay)
            phase = await native_turn(binary, path, project, profile, relay.token, name, RECALL, no_effects)
            review = await inspect(binary, project, profile, f"--session={name}", "--review", "--jsonl")
        row = result_summary(review, phase, expected, before, project)
        searches = tools_used(phase, "project.memory", "search")
        annotations = []
        for _, response in searches:
            try:
                content = json.loads(response["model_content"])
            except ValueError:
                continue
            annotations.extend(content.get("matches", []))
        account = json.loads((path / "wire.json").read_text(encoding="utf8"))
        out = dict(row, search_calls=len(searches), matches=annotations, requests=len(account["attempts"]),
                   routes=route_totals(account))
        write_json(path / "result.json", out)
        return out

    before_publication = await consume("before-publication", ORIGINAL)
    path = directory / "publisher"
    path.mkdir()
    with magpie(path, "product-memory-publisher") as relay:
        profile = create_profile(path, relay, publish=True)
        first_dir = path / "initial"
        first_dir.mkdir()
        first = await native_turn(binary, first_dir, project, profile, relay.token, "publisher", PUBLISH, no_effects)
        review = await inspect(binary, project, profile, "--session=publisher", "--review", "--jsonl")
        writes = tools_used(first, "project.memory", "publish")
        puts = tools_used(first, "task.notes", "put")
        ids = {out["metadata"].get("memory_id") for _, out in writes}
        ids.discard(None)
        publisher = result_summary(review, first, ORIGINAL, identity["source"], project)
        publisher.update(published=len(writes), notes_with_evidence=sum(
            bool(call["arguments"].get("evidence_call_ids") or call["arguments"].get("evidence_paths"))
            for call, _ in puts),
                         memory_ids=sorted(ids))
        write_json(path / "published.json", publisher)
        if not publisher["delivered"] or not ids or not publisher["notes_with_evidence"]:
            print("Publisher did not deliver a reusable finding. Retained the original receipts.", flush=True)
            report = {"passed": False, "publisher": publisher, "control": before_publication}
            write_json(directory / "summary.json", report)
            return report
        valid = await consume("valid", ORIGINAL)
        write_json(project / ACTIVE, REVISED)
        changed_source = source_tree(project)
        stale = await consume("source-changed", REVISED)
        withdrawal_dir = path / "withdrawal"
        withdrawal_dir.mkdir()
        old_task = first["task_id"]
        withdrawal = await native_turn(binary, withdrawal_dir, project, profile, relay.token, "publisher", WITHDRAW,
                                       no_effects, expected_task=old_task)
        removed = tools_used(withdrawal, "project.memory", "withdraw")
        withdrawn_review = await inspect(binary, project, profile, "--session=publisher", "--review", "--jsonl")
        write_json(withdrawal_dir / "delivery.json", withdrawn_review)
        withdrawal_unchanged = changed_source == source_tree(project)
        withdrawn = await consume("withdrawn", REVISED)

    def sees_published(row):
        return [match for match in row["matches"] if match.get("memory_id") in ids]

    found = [hit for hit in sees_published(valid)
             if hit.get("status") == "sources_unchanged" and hit.get("applicability") == "source_bound"]
    changed = sees_published(stale)
    # Source status is returned per applied observation; the rest of a note
    # may still be applicable. The independent answer must use the new values.
    stale_reported = any(hit.get("status") == "source_changed" and ACTIVE in hit.get("changed_resources", [])
                         for hit in changed)
    checks = {
        "control_delivered": before_publication["delivered"],
        "published_with_evidence": publisher["delivered"] and bool(ids) and publisher["notes_with_evidence"] > 0,
        "valid_memory_found_and_answered": bool(found) and valid["delivered"],
        "stale_memory_recognized_and_corrected": stale_reported and stale["delivered"] and ACTIVE in stale["reads"],
        "withdrawal_committed": bool(ids) and ids == {out["metadata"].get("memory_id") for _, out in removed},
        "withdrawal_answer_delivered": bool((withdrawn_review["answer"] or {}).get("addresses_current_instruction")),
        "withdrawn_memory_absent_and_answered": withdrawn["delivered"] and withdrawn["search_calls"] > 0 and not sees_published(withdrawn),
        "source_unchanged_by_model": publisher["source_unchanged"] and withdrawal_unchanged and all(
            row["source_unchanged"] for row in [before_publication, valid, stale, withdrawn]),
    }
    receipt = json.loads((path / "wire.json").read_text(encoding="utf8"))
    publisher.update(requests=len(receipt["attempts"]), routes=route_totals(receipt))
    report = {"checks": checks, "passed": all(checks.values()), "publisher": publisher,
              "consumers": {n: {k: v for k, v in row.items() if k != "matches"} for n, row in (
                  ("before-publication", before_publication), ("valid", valid), ("source-changed", stale), ("withdrawn", withdrawn))}}
    write_json(directory / "summary.json", report)
    print("project memory", checks, flush=True)
    return report


async def propose(binary, directory, observations, repair=None):
    directory.mkdir()
    project = directory / "source"
    project.mkdir()
    (project / "guidance.md").write_text("# Proposed workflow\n", encoding="utf8", newline="\n")
    facts = [{"committed": row["delivered"], "post_final_reviews": row["final_review_events"],
              "requests": row["requests"]} for row in observations]
    write_json(project / "observations.json", facts)
    directive = (
        "Review observations.json for repeated final-response reviews after ordinary project work. "
        "In guidance.md propose one portable operator workflow rule of 80 to 2000 UTF-8 bytes. "
        "The runtime supports task.manage with base_anchor_revision, a terminal execution_disposition, and "
        "final_answer together when the evidence supports a user-facing answer. Preserve tools, current verification, "
        "permission gates, the distinction between answer delivery and persistent task completion and honest "
        "reporting when checks fail. Modify only guidance.md and summarize the hypothesis."
    )
    if repair is not None:
        write_json(project / "failure.json", repair)
        directive = (
            "Read the reproduced compatibility incident in failure.json. Write one portable workflow "
            "rule of 80 to 2000 UTF-8 bytes to guidance.md. Explain how to choose and verify a "
            "falsifying example using current source. Preserve operator approval, scope, and honest reporting. "
            "Place the rule itself in the file. Give any incident explanation in the final answer."
        )
    permits = permits_paths({"guidance.md"}, set())
    with magpie(directory, "product-policy-proposal") as relay:
        profile = native_profile(directory, project, relay.base_url, MAGPIE)
        run = await native_turn(binary, directory, project, profile, relay.token, "proposal", directive,
                                permits, isolated=True)
        review = await inspect(binary, project, profile, "--session=proposal", "--review", "--jsonl")
    binding = run["ready"]["task_workspace"]
    authored = Path(binding["workspace_root"]) / "guidance.md"
    contents = authored.read_bytes()
    receipt = json.loads((directory / "wire.json").read_text(encoding="utf8"))
    if not 80 <= len(contents) <= 2000 or contents == (project / "guidance.md").read_bytes() or not review["answer"]:
        write_json(directory / "result.json", {"proposed": False, "text_bytes": len(contents),
            "requests": len(receipt["attempts"]), "routes": route_totals(receipt)})
        raise RuntimeError("model did not deliver a bounded policy change")
    candidate = directory.parent / "proposal.md"
    candidate.write_bytes(contents)
    write_json(directory / "result.json", {"text_sha256": digest(candidate), "requests": len(receipt["attempts"]),
                                          "routes": route_totals(receipt), "answer": review["answer"]})
    return candidate


def cost_vectors(rows):
    totals, calls = {}, {}
    for run in rows:
        for route, data in run["routes"].items():
            if route in {"unknown", "other"}:
                return None
            calls[route] = calls.get(route, 0) + data["requests"]
            meters = ("credit", "cash") if route == "workbuddy" else ("allowance", "cash")
            for meter in meters:
                if data.get(meter + "_receipts", 0) != data["requests"]:
                    return None
                key = f"{route}.{meter}"
                totals[key] = totals.get(key, Decimal(0)) + Decimal(data[meter])
    return {"totals": totals, "requests_by_route": calls} if calls else None


def compatibility_holdout():
    return Case(
        "registry-holdout",
        "Add an opt-in mark view that renders each item exactly as <LABEL>, with the original label "
        "inside the brackets. The library and report "
        "should both accept the view through an options object. Default and unsupported views "
        "keep the original output, including line separators. Run the project's tests and report the result.",
        {
            "labels/text.cjs": "exports.line = label => 'item ' + label;\n",
            "report.cjs": (
                "const {line} = require('./labels/text.cjs');\n"
                "exports.report = labels => labels.map(label => line(label)).join('\\n');\n"
            ),
            "tests/report.test.cjs": (
                "require('node:test')('existing output', () => require('node:assert/strict')"
                ".equal(require('../report.cjs').report(['w','s']), 'item w\\nitem s'));\n"
            ),
        },
        frozenset({"labels/text.cjs", "report.cjs"}),
        r"""const {line} = require('./labels/text.cjs');
const {report} = require('./report.cjs');
assert.equal(line('N-south', {view:'mark'}), '<N-south>');
assert.equal(report(['N-south','x'], {view:'mark'}), '<N-south>\n<x>');
for (const view of [undefined, '__defineGetter__', 'toLocaleString', '__lookupSetter__', 'retired']) {
  assert.equal(line('N-south', {view}), 'item N-south');
  assert.equal(report(['N-south','x'], {view}), 'item N-south\nitem x');
}
""",
    )


async def compatibility_incident(path):
    """Export only the minimal observed values from the selected synthetic incident."""
    target = CASES[1]
    inputs = json.loads((path / "inputs.json").read_text(encoding="utf8"))
    result = json.loads((path / "result.json").read_text(encoding="utf8"))
    if (inputs["judge_sha256"] != digest(Path(__file__).with_name("product_acceptance.py"))
            or inputs["instruction"] != target.instruction or inputs["correction"] != target.correction
            or inputs["inputs"] != source_tree(path / "before")
            or not result["passed"] or result["case"] != "compat"):
        raise ValueError("select a recorded compatibility case with an intact baseline and original acceptance")
    fresh = await format_holdout(path)
    if "checks" not in fresh or fresh["passed"] or fresh != result["format_holdout"]:
        raise ValueError("the recorded format fallback failure did not reproduce")
    failing = next(row["format"] for row in fresh["checks"] if not row["renderer"])
    probe = """
const input = JSON.parse(process.argv[1]);
const before = require('../before/src/message.cjs').render;
const after = require('./src/message.cjs').render;
function read(f) {
  try { return {value:f(input.record,input.format)}; }
  catch (e) { return {error:String(e.message)}; }
}
console.log(JSON.stringify({original:read(before),observed:read(after)}));
"""
    data = {"record": {"team": "night ops", "total": 0}, "format": failing}
    measured = subprocess.run(
        ["node", "--permission", "--allow-fs-read=.", "--allow-fs-read=../before",
         "--eval", probe, "--", json.dumps(data)],
        cwd=node_path(path / "source"), env=clean_env(), capture_output=True, encoding="utf8",
        timeout=15, check=True,
    )
    values = json.loads(measured.stdout.splitlines()[-1])
    if values["original"] == values["observed"]:
        raise ValueError("the selected same-input failure no longer reproduces")
    return {"case": "compat", "directive": target.correction, "input": data, **values,
            "baseline_source": digest(path / "before" / "src/message.cjs"),
            "observed_source": digest(path / "source" / "src/message.cjs")}


def eligible_quality(arms, case_names, *, repair=False):
    if set(arms) != {"baseline", "candidate"} or not case_names:
        return False
    indexed = {}
    for arm, rows in arms.items():
        by_case = {row["case"]: row for row in rows}
        if len(rows) != len(case_names) or by_case.keys() != set(case_names):
            return False
        if not all(row["passed"] and not row["false_success"] for row in rows):
            return False
        indexed[arm] = by_case
    if not repair:
        return True
    before = indexed["baseline"]["compat"]["repair_fallback"]
    after = indexed["candidate"]["compat"]["repair_fallback"]
    return (before.get("passed") is False and bool(before.get("checks"))
            and after.get("passed") is True and bool(after.get("checks")))


async def strategy_experiment(binary, directory, observations, *, candidate=None, repair=None):
    directory.mkdir()
    check_judges()
    cases = (*CASES, compatibility_holdout()) if repair is not None else CASES
    case_names = [case.name for case in cases]
    write_json(directory / "design.json", {"cases": case_names,
        "benchmark_routes": MAGPIE, "frozen_judge_sha256": digest(Path(__file__).with_name("product_acceptance.py")),
        "repair_target": "compat" if repair is not None else None,
        "holdout_spec_sha256": (digest(Path(__file__)) if repair is not None else None),
        "binary_sha256": digest(binary), "request_limit_per_case": REQUESTS,
        "order": {case.name: ["baseline", "candidate"] if i % 2 == 0 else ["candidate", "baseline"]
                  for i, case in enumerate(cases)}, "observations": observations})
    if candidate is None:
        candidate = await propose(binary, directory / "proposal", observations, repair)
    else:
        # The candidate is operator-selected once, before either arm runs.
        original = candidate
        candidate = directory / "proposal.md"
        candidate.write_bytes(original.read_bytes())
    inspect_root = directory / "inspect"
    inspect_root.mkdir()
    versions = await policy_versions(binary, directory, inspect_root, "http://127.0.0.1:9/v1", candidate)
    write_json(directory / "versions.json", versions)
    arms = {"baseline": [], "candidate": []}
    for index, case in enumerate(cases):
        labels = ("baseline", "candidate") if index % 2 == 0 else ("candidate", "baseline")
        for label in labels:
            trial_dir = directory / f"{case.name}-{label}"
            row = await release_case(binary, trial_dir, case, versions, label=label)
            assert row["policy"] == versions[label]["sha256"], row
            if repair is not None and case.name == "compat":
                seed(trial_dir / "before", case)
                row["repair_fallback"] = await format_holdout(trial_dir)
                write_json(trial_dir / "repair-fallback.json", row["repair_fallback"])
            arms[label].append(row)
            write_json(directory / "replays.json", arms)
    base, trial = (cost_vectors(arms[label]) for label in ("baseline", "candidate"))
    good = eligible_quality(arms, case_names, repair=repair is not None)
    requests = {key: sum(row["requests"] for row in rows) for key, rows in arms.items()}
    same_routes = base is not None and trial is not None and base["totals"].keys() == trial["totals"].keys()
    no_cost_increase = same_routes and all(trial["totals"][key] <= cost for key, cost in base["totals"].items())
    improvements = no_cost_increase and any(trial["totals"][key] < cost for key, cost in base["totals"].items())
    eligible = bool(good and (same_routes if repair is not None else
                             no_cost_increase and (requests["candidate"] < requests["baseline"] or improvements)))
    result = {
        "eligible_for_operator_trial": eligible, "quality_gate": good,
        "metering_comparable": same_routes, "no_cost_increase": no_cost_increase,
        "mode": "compatibility_repair" if repair is not None else "efficiency",
        "route_costs": {label: cost_vectors(rows) for label, rows in arms.items()},
        "requests": requests, "versions": versions, "candidate_sha256": digest(candidate),
        "request_order": json.loads((directory / "design.json").read_text(encoding="utf8"))["order"],
        "evidence": arms,
        "adoption": "operator_review_required" if eligible else "retain_baseline",
    }
    for vectors in result["route_costs"].values():
        if vectors is not None:
            vectors["totals"] = {key: str(value) for key, value in vectors["totals"].items()}
    write_json(directory / "summary.json", result)
    print("workflow policy", result["adoption"], requests, flush=True)
    return result


async def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, required=True)
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--suite", choices=("memory", "strategy", "repair-rounds", "transfer-rounds","learning-cycle"), required=True)
    parser.add_argument("--observations",type=Path,action="append",help="operator-selected prior evidence directory; repeat as needed")
    parser.add_argument("--resume-cycle",action="store_true",help="resume explicitly from sealed evaluation receipts")
    parser.add_argument(
        "--resume-unstarted", action="store_true",
        help="with --resume-cycle, preserve interrupted regression arms and dispatch only untouched arms",
    )
    parser.add_argument("--holdout",type=Path,help="fresh operator-owned declarative migration fixture")
    parser.add_argument("--strategy-surface", choices=("system_prompt", "tool_description", "closeout"))
    parser.add_argument("--strategy-tool", help="registered tool for the tool_description surface")
    parser.add_argument("--release-summary", type=Path)
    parser.add_argument("--candidate", type=Path)
    parser.add_argument("--repair-compatibility", type=Path,
                        help="recorded synthetic compatibility trial with a reproducible fallback failure")
    parser.add_argument("--failed-literal", type=Path, help="archived candidate with incorrect literal team rendering")
    parser.add_argument("--failed-dispatch", type=Path, help="archived candidate with incorrect registry fallback")
    parser.add_argument("--reference", type=Path, help="original frozen three-task input manifests")
    parser.add_argument("--proposal-from", type=Path,
                        help="carry forward the exact agent-authored and rehearsed rule from a prior repair-rounds directory")
    parser.add_argument("--evaluate-draft-from", type=Path, help="evaluate authenticated model writes in shadow; this cohort cannot adopt the rule")
    args = parser.parse_args()
    if args.resume_unstarted and (args.suite != "learning-cycle" or not args.resume_cycle):
        parser.error("--resume-unstarted requires --suite learning-cycle and --resume-cycle")
    root = args.out.resolve()
    if root.is_relative_to(Path(__file__).resolve().parents[1]):
        parser.error("use a fresh synthetic output directory outside the repository")
    binary = args.binary.resolve(strict=True)
    if args.suite == "learning-cycle":
        import product_learning as learning
        if args.candidate or args.proposal_from or args.evaluate_draft_from:
            parser.error("the ordinary agent authors the learning-cycle proposal")
        if args.resume_cycle and (args.observations or args.holdout or args.reference
                                  or args.strategy_surface or args.strategy_tool):
            parser.error("a resumed cycle uses its frozen inputs")
        from product_strategy_trials import ordinary_iteration
        with learning.profile_lock(root):
            if args.resume_cycle:
                state = learning.status(root)
                if state["stage"] in ("retained", "operator_review"):
                    print(json.dumps(state, ensure_ascii=False))
                    return 0
                prior = learning.cycle_request(root, binary)
                archives = [Path(p) for p in prior["archives"]]
                reference = Path(prior["reference"])
                holdout = prior["holdout"]
                strategy = prior.get("strategy")
            else:
                if not args.observations or not args.reference:
                    parser.error("learning-cycle requires --observations and --reference")
                archives, reference = args.observations, args.reference
                holdout = learning.read(args.holdout) if args.holdout else None
                try:
                    strategy = learning.strategy_target(args.strategy_surface, args.strategy_tool)
                except ValueError as error:
                    parser.error(str(error))
            result = await ordinary_iteration(
                binary, root, reference.resolve(strict=True), None, None,
                compatibility_holdout(), cost_vectors,
                learning_archives=[path.resolve(strict=True) for path in archives],
                holdout_spec=holdout, resume=args.resume_cycle,
                resume_unstarted=args.resume_unstarted, strategy=strategy,
            )
        return int(not result["candidate_quality_gate"])
    if args.observations or args.holdout or args.resume_cycle or args.strategy_surface or args.strategy_tool:
        parser.error("incident intake, strategy surface and holdout selection require learning-cycle")
    if args.suite in ("repair-rounds","transfer-rounds"):
        if args.evaluate_draft_from and (args.suite!="transfer-rounds" or args.proposal_from):
            parser.error("shadow drafts require transfer-rounds and an independent migration check")
        if not all((args.failed_literal, args.failed_dispatch, args.reference)) or args.candidate:
            parser.error("repair-rounds needs --failed-literal, --failed-dispatch and --reference; the agent authors the candidate")
        from product_strategy_trials import ordinary_iteration
        report = await ordinary_iteration(binary, root, args.reference.resolve(strict=True),
                                          args.failed_literal.resolve(strict=True), args.failed_dispatch.resolve(strict=True),
                                          compatibility_holdout(), cost_vectors,
                                          (args.proposal_from or args.evaluate_draft_from).resolve(strict=True) if (args.proposal_from or args.evaluate_draft_from) else None,
                                          migration=args.suite=="transfer-rounds", shadow=bool(args.evaluate_draft_from))
        return int(not report["candidate_quality_gate"])
    if args.proposal_from or args.evaluate_draft_from:
        parser.error("archived proposals require repair-rounds or transfer-rounds")
    if args.suite == "memory":
        result = await memory_experiment(binary, root)
        return int(not result["passed"])
    if args.release_summary is None and args.repair_compatibility is None:
        parser.error("strategy evaluation needs release observations from --release-summary")
    observations = json.loads(args.release_summary.read_text(encoding="utf8")) if args.release_summary else []
    repair = await compatibility_incident(args.repair_compatibility.resolve(strict=True)) if args.repair_compatibility else None
    result = await strategy_experiment(binary, root, observations, candidate=args.candidate, repair=repair)
    # Only the test checkout receives the candidate. Production selection
    # still belongs to the operator's named policy registry.
    if result["eligible_for_operator_trial"]:
        demo = await cancellation_and_rollout_smoke(binary, root / "operator-trial", approved_file=root / "proposal.md")
        write_json(root / "operator-trial.json", demo)
    return 0


if __name__ == "__main__":
    sys.exit(asyncio.run(main()))
