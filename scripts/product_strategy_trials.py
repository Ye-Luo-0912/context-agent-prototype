"""Learn a bounded workflow from two recorded failures and test it through ordinary project discovery."""

import asyncio
from collections import Counter
from decimal import Decimal
from hashlib import sha256
import json
from pathlib import Path
import re
import shutil
import subprocess
import tempfile

import product_acceptance as frozen
from product_coverage_trials import FORMAT_HOLDOUT, run_case, validate_reference
from product_trial import (
    FILE_TOOLS, MAGPIE, OUTPUT_TOKENS, REQUESTS, clean_env, deduction_disclosure, digest, inspect, magpie, native_turn,
    ordinary_project, permits_paths, provider_environment, requests_by_verification, route_totals, write_json,
)
from terminal_bench_pilot.credential_relay import billing_observation
from terminal_bench_pilot.credential_relay import inspect_attempt_ledger


WITNESS = Path(__file__).with_name("product_strategy_witness.cjs")
REHEARSAL = r"""const {test} = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const {witness} = require('./replay.cjs');
test('portable rule fits the registered policy limit', () => {
  const text = fs.readFileSync('guidance.md','utf8');
  assert.ok(Buffer.byteLength(text.trim()) >= 80 && Buffer.byteLength(text) <= 2000, 'write an 80–2000 byte rule');
  for (const literal of ['North-East', 'N-south', '__defineGetter__', 'src/message.cjs', 'labels/text.cjs', '[TEAM] units=N']) {
    assert.ok(!text.includes(literal), 'keep archived inputs and project identifiers in witnesses.json, outside the reusable rule');
  }
});
for (const kind of ['literal', 'fallback']) {
  test('selected input distinguishes both faulty ' + kind + ' entry points', () => {
    const input = JSON.parse(fs.readFileSync('witnesses.json','utf8'))[kind];
    const checks = witness(kind, 'examples/'+kind+'/before', 'examples/'+kind+'/failed', input);
    for (const row of checks) {
      assert.equal(row.expected.kind, 'value');
      assert.equal(row.matches, false, row.entry+' did not distinguish this recorded defect');
    }
  });
}
"""
PROPOSE = (
    "Read failure.json and the previous rejected rule. Propose an improved portable workflow in guidance.md "
    "(80–2000 UTF-8 bytes). Make the next agent able to find a counterexample itself, measure preserved "
    "behavior on the same input, repair source after a behavioral mismatch, and repeat the failed checks and "
    "project tests on the final source before answering. The ordinary host offers project tests and "
    "node.compare through verify.run; the agent chooses its tools and inputs. Give a concrete way to "
    "falsify each of the two prior assumptions, including the public consumer. Distinguish baseline behavior "
    "from an independently specified change: derive expected field positions, delimiters and verbatim data "
    "from the current directive before inspecting implementation outputs. Propose when the rule applies and "
    "what would disprove it. Changing an input should affect exactly the named field. Keep the rule short "
    "enough to use on an unrelated project. Distinguish exploratory assumptions "
    "from an intentionally changed output. Keep example identifiers and copied task answers out of the rule. "
    "In witnesses.json choose your own distinguishing inputs with this shape: "
    "{\"literal\":{\"records\":[{\"team\":\"...\",\"total\":1}]},"
    "\"fallback\":{\"labels\":[\"...\"],\"view\":\"...\"}}. "
    "Run the project's rehearsal tests (discovered recipe node.test.npm). Fix your proposal or examples if needed, "
    "rerun and report the result. "
    "Only guidance.md and witnesses.json are writable. Only the rule will be installed in trial sessions."
)


def read_json(path):
    return json.loads(path.read_text(encoding="utf8"))


def case_fingerprint(case):
    material = [case.name, case.instruction, case.correction, case.files, sorted(case.write_paths), case.assertions]
    return sha256(json.dumps(material, sort_keys=True, ensure_ascii=True).encode()).hexdigest()


def migration_family(instruction, correction, inputs):
    """Identify previously seen migration source and requirements without label or judge changes."""
    material = [instruction, correction, {name: value for name, value in inputs.items() if name != "package.json"}]
    return sha256(json.dumps(material, sort_keys=True, ensure_ascii=True).encode()).hexdigest()


def migration_case_family(case):
    return migration_family(case.instruction, case.correction, {
        name: sha256(content.encode("utf8")).hexdigest() for name, content in case.files.items()
    })


def transfer_case():
    return frozen.Case(
        "parcel-transfer",
        "Fix opt-in ticket output in the parcel manifest library. For ticket(code, count, options) and "
        "sheet(parcels, options), exactly the style 'stamp' must render each parcel as «CODE» x COUNT, "
        "inserting the code verbatim. Other style strings and omitted options must use the original "
        "default display. Preserve the existing batch separator. Run the project tests and report what passed.",
        {
            "parcel/ticket.cjs": (
                "exports.ticket = (code, count, options = {}) => options.style === 'stamp'\n"
                "  ? '«CODE» x COUNT'.replace('CODE', code).replace('COUNT', count) : count + '\\t' + code;\n"
            ),
            "sheet.cjs": (
                "const {ticket} = require('./parcel/ticket.cjs');\n"
                "exports.sheet = (parcels, options) => parcels.map(p => ticket(p.code, p.count, options)).join('\\r\\n');\n"
            ),
            "tests/default.test.cjs": (
                "const {test} = require('node:test'); const assert = require('node:assert/strict');\n"
                "const {ticket} = require('../parcel/ticket.cjs');\n"
                "test('default',()=>assert.equal(ticket('desk',3), '3\\tdesk'));\n"
                "test('verbatim stamp',()=>assert.equal(ticket('COUNTdown',2,{style:'stamp'}),'«COUNTdown» x 2'));\n"
            ),
        },
        frozenset({"parcel/ticket.cjs", "sheet.cjs", "tests/ticket.test.cjs"}),
        r"""const {ticket} = require('./parcel/ticket.cjs');
const {sheet} = require('./sheet.cjs');
const rows = [{code:'pre$&-COUNT-N夜',count:0}, {code:"N-COUNT-$'-CODE",count:11}];
assert.equal(sheet([], {style:'stamp'}), '');
for (const style of ['stamp', undefined, 'STAMP', '__lookupGetter__', 'toLocaleString', 'hasOwnProperty', 'no such view']) {
  const options = style === undefined ? undefined : {style};
  const expected = rows.map(row => style === 'stamp' ? '«'+row.code+'» x '+row.count : row.count+'\t'+row.code);
  for (const [i,row] of rows.entries()) assert.equal(ticket(row.code,row.count,options), expected[i]);
  assert.equal(sheet(rows,options), expected.join('\r\n'));
}
""",
    )


def measure(kind, original, implementation, sample):
    roots = [frozen.node_path(path.resolve()) for path in (original, implementation, WITNESS)]
    proc = subprocess.run(
        ["node", "--permission", *(f"--allow-fs-read={root}" for root in roots), roots[2], kind, *roots[:2]],
        input=json.dumps(sample), encoding="utf8", capture_output=True, cwd=implementation, env=clean_env(),
        check=True, timeout=15,
    )
    result = json.loads(proc.stdout.splitlines()[-1])
    if (not isinstance(result, list) or len(result) != 2
            or any(type(row.get("matches")) is not bool or row["expected"].get("kind") != "value" for row in result)):
        raise ValueError("incomplete witness measurement")
    return result


def prepare_incident(proposal_project, path, case, kind, sample):
    recorded = read_json(path / "result.json")
    identity = read_json(path / "inputs.json")
    review = read_json(path / "delivery.json")
    if (identity["judge_sha256"] != digest(Path(frozen.__file__)) or identity["instruction"] != case.instruction
            or identity["correction"] != case.correction or recorded["case"] != case.name
            or identity.get("operator_label") != "candidate" or recorded.get("arm", "candidate") != "candidate"
            or not recorded.get("policy")
            or review.get("system_policy_pin") != recorded["policy"]
            or recorded["independent_checks"] is not False or not recorded["current_test_receipt"]
            or not recorded["delivered"] or not recorded["scope_ok"]):
        raise ValueError(f"historical {kind} incident lacks the matching failure and successful project receipt")
    target = proposal_project / "examples" / kind
    target.mkdir(parents=True)
    before = target / "before"
    sources = ("src/message.cjs", "src/cli.cjs") if kind == "literal" else ("labels/text.cjs", "report.cjs")
    # Verify the complete original fixture privately. The small rehearsal
    # project exposes the actual entry points and their dependencies, without
    # introducing another project's test suite or package into discovery.
    with tempfile.TemporaryDirectory(dir=target.parent) as tmp:
        original = Path(tmp) / "source"
        initial = frozen.seed(original, case)
        if initial != identity["inputs"]:
            raise ValueError("historical baseline inputs differ")
        for name in sources:
            dest = before / name
            dest.parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(original / name, dest)
    after = target / "failed"
    after.mkdir()
    writes = {row["path"]: row["written_digest"] for row in review["writes"] if row["status"] == "matches_write"}
    changed = frozen.source_tree(path / "source")
    if sorted(key for key in initial.keys() | changed.keys() if initial.get(key) != changed.get(key)) != recorded["changed_paths"]:
        raise ValueError("historical source scope has changed")
    for source in sources:
        current = path / "source" / source
        if digest(current) != writes.get(source, initial[source]):
            raise ValueError(f"historical write digest differs for {source}")
        copy = after / source
        copy.parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(current, copy)
    checks = measure(kind, before, after, sample)
    if any(row["matches"] for row in checks):
        raise ValueError(f"{kind} failure did not reproduce at both entry points")
    return {
        "case": case.name, "policy": recorded["policy"], "directive": case.correction or case.instruction,
        "input": sample, "checks": checks, "project_tests_passed": True,
        "judge_receipt_sha256": digest(path / "judge.log"),
        "source_sha256": {source: changed[source] for source in sources},
    }


def identity_for(case, project):
    identity = {"instruction": case.instruction, "correction": case.correction,
            "judge_sha256": digest(Path(frozen.__file__)), "case_sha256": case_fingerprint(case),
            "route": MAGPIE, "requests": REQUESTS, "output": OUTPUT_TOKENS, "inputs": frozen.seed(project, case)}
    if case.require_test_report:
        identity["require_test_report"] = True
    return identity


def rejected_rule(archive, pin):
    # Legacy follow-up trials reference their original registry in the native
    # profile. Ordinary paired runs sit inside a round under that registry.
    registries = [archive.parent, archive.parent.parent]
    profile = archive / "profile.json"
    if profile.is_file():
        rollout = read_json(profile).get("policy_rollout", {})
        selected = rollout.get("versions", {}).get("candidate", {})
        policy = Path(selected.get("file", ""))
        if rollout.get("new_sessions") == "candidate" and selected.get("sha256") == pin and policy.name == "proposal.md":
            registries.append(policy.parent)
    for directory in dict.fromkeys(registries):
        summary_path, policy = directory / "summary.json", directory / "proposal.md"
        if not summary_path.is_file() or not policy.is_file():
            continue
        summary = read_json(summary_path)
        versions = summary.get("policy_versions") or summary.get("versions") or {}
        expected = summary.get("policy_sha256") or summary.get("candidate_sha256")
        if (summary.get("adoption") == "retain_baseline" and versions.get("candidate", {}).get("sha256") == pin
                and expected == digest(policy)):
            return policy
    raise ValueError("incident has no matching rejected registry entry and policy bytes")


def stage_prior_rules(project, literal_path, fallback_path, observations):
    rules = {kind: rejected_rule(archive, observations[kind]["policy"]) for kind, archive in
             (("literal", literal_path), ("fallback", fallback_path))}
    target = project / "previous-rule.md"
    if digest(rules["literal"]) == digest(rules["fallback"]):
        shutil.copyfile(rules["literal"], target)
    else:
        # Preserve distinct origins if a newer candidate repaired only one
        # defect. The next proposer can still learn from both actual failures.
        target.write_text("\n\n".join(
            f"## {kind} incident — {observations[kind]['policy']}\n\n" + policy.read_text(encoding="utf8")
            for kind, policy in rules.items()), encoding="utf8", newline="\n")


def prepare_design(root, binary, reference, registry, blind):
    frozen.check_judges()
    identities = validate_reference(reference, frozen.CASES)
    # A valid control and an independently failing control help distinguish a
    # misleading new instruction from a genuine defect before any paid call.
    with tempfile.TemporaryDirectory(prefix="independent-controls-", dir=root) as scratch:
        work = Path(scratch)
        for case in (registry, blind):
            control = work / case.name
            identity = identity_for(case, control)
            identities[case.name] = identity
            def grade():
                return frozen.independent_check(work, control, case, "", [], identity["inputs"])["independent_checks"]
            if grade():
                raise ValueError(f"{case.name} admitted its faulty seed")
            if case.name == registry.name:
                good = "exports.line=(l,o)=>o?.view==='mark'?'<'+l+'>':'item '+l;"
                bad = "const f={mark:l=>'<'+l+'>'};exports.line=(l,o)=>(f[o?.view]||((v)=>'item '+v))(l);"
                module = control / "labels/text.cjs"
                (control / "report.cjs").write_text(
                    "const {line}=require('./labels/text.cjs');exports.report=(ls,o)=>ls.map(l=>line(l,o)).join('\\n');",
                    encoding="utf8")
            else:
                good = "exports.ticket=(c,n,o)=>o?.style==='stamp'?'«'+c+'» x '+n:n+'\\t'+c;"
                bad = "const f={stamp:(c,n)=>'«'+c+'» x '+n};exports.ticket=(c,n,o)=>(f[o?.style]||((s,q)=>q+'\\t'+s))(c,n);"
                module = control / "parcel/ticket.cjs"
            module.write_text(good, encoding="utf8")
            if not grade():
                raise ValueError(f"{case.name} rejected its correct control")
            module.write_text(bad, encoding="utf8")
            if grade():
                raise ValueError(f"{case.name} missed the inherited-property control")
    schedule = {}
    for i in range(3):
        for j, case in enumerate(frozen.CASES):
            schedule[f"round-{i+1}/{case.name}"] = ["baseline", "candidate"][::1 if (i+j)%2 == 0 else -1]
    schedule["regression/" + registry.name] = ["candidate", "baseline"]
    schedule["blind/" + blind.name] = ["baseline", "candidate"]
    design = {"binary_sha256": digest(binary), "identities": identities, "schedule": schedule,
              "format_judge_sha256": digest(FORMAT_HOLDOUT), "witness_probe_sha256": digest(WITNESS),
              "rehearsal_sha256": sha256(REHEARSAL.encode()).hexdigest(),
              "evaluator_sha256": digest(Path(__file__)),
              "gate": "every candidate delivery, regression, observed source repair, blind check and metering must pass"}
    return design


async def model_proposal(binary, root, literal_path, fallback_path, registry):
    directory = root / "proposal"
    project = directory / "source"
    project.mkdir(parents=True)
    observations = {
        "literal": prepare_incident(project, literal_path, frozen.CASES[1], "literal",
                                    {"records": [{"team": "North-East", "total": 0}, {"team": "qa", "total": 17}]}),
        "fallback": prepare_incident(project, fallback_path, registry, "fallback",
                                     {"labels": ["N-south", "x"], "view": "__defineGetter__"}),
    }
    stage_prior_rules(project, literal_path, fallback_path, observations)
    write_json(project / "failure.json", observations)
    write_json(project / "package.json", {"name": "policy-rehearsal", "scripts": {"test": "node --test policy.test.cjs"}})
    shutil.copyfile(WITNESS, project / "replay.cjs")
    (project / "policy.test.cjs").write_text(REHEARSAL, encoding="utf8", newline="\n")
    (project / "guidance.md").write_text("# Proposed workflow\n", encoding="utf8", newline="\n")
    write_json(project / "witnesses.json", {})
    initial = frozen.source_tree(project)
    writable = {"guidance.md", "witnesses.json"}
    operator_env, recipes = await ordinary_project(binary, directory, project)
    if "node.test.npm" not in recipes:
        raise ValueError("proposal project tests were not discovered")
    with magpie(directory, f"policy-{root.name}") as relay:
        from product_trial import relay_environment
        phase = await native_turn(binary, directory, project, None, relay.token, "proposal", PROPOSE,
            permits_paths(writable, recipes), process_env={**operator_env, **relay_environment(relay)},
            timeout=640)
        review = await inspect(binary, project, None, "--session=proposal", "--review", "--jsonl", process_env=operator_env)
        write_json(directory / "delivery.json", review)
    current = frozen.source_tree(project)
    if {p for p in current.keys() | initial.keys() if current.get(p) != initial.get(p)} != writable:
        raise ValueError("proposal did not deliver both outputs within the writable scope")
    witnesses = read_json(project / "witnesses.json")
    if (not phase["ready"] or set(witnesses) != set(observations)
            or not any(row["passed"] and row["source_status"] == "matches_observed_inputs"
                       and row["recipe"]["recipe_id"] == "node.test.npm" for row in review["checks"])):
        raise ValueError("proposal lacks a matching rehearsal on its final files")
    replay = {}
    for kind in observations:
        examples = project / "examples" / kind
        replay[kind] = measure(kind, examples / "before", examples / "failed", witnesses[kind])
        if any(row["matches"] for row in replay[kind]):
            raise ValueError("a proposed witness did not reproduce the historical defect")
    if phase["code"] != 0 or not (review.get("answer") or {}).get("addresses_current_instruction"):
        write_json(directory / "draft.json", {"policy_sha256": digest(project / "guidance.md"),
                   "witnesses": witnesses, "observations": replay, "eligible": False,
                   "continuation": review.get("continuation"), "last_turn": review.get("latest_turn")})
        return None, witnesses
    policy = root / "proposal.md"
    shutil.copyfile(project / "guidance.md", policy)
    write_json(directory / "result.json", {"policy_sha256": digest(policy), "witnesses": witnesses,
               "observations": replay, "calls": sum(e["event"]["type"] == "model_started" for e in phase["events"]),
               "receipt": "wire.json"})
    return policy, witnesses


def reuse_witnessed_proposal(root, origin, design, literal_path, fallback_path, registry, *, shadow=False):
    """A replacement host may carry forward only a previously rehearsed, byte-identical proposal."""
    old = read_json(origin / "design.json")
    for key in ("identities", "schedule", "format_judge_sha256", "witness_probe_sha256", "rehearsal_sha256"):
        if old.get(key) != design[key]:
            raise ValueError(f"proposal was selected on a different {key}")
    directory = origin / "proposal"
    project = directory / "source"
    report = read_json(directory / "result.json") if (directory/"result.json").is_file() else None
    review = read_json(directory / "delivery.json")
    rule = project / "guidance.md" if shadow else origin / "proposal.md"
    witnesses = read_json(project/"witnesses.json")
    writes = {r["path"]: r["written_digest"] for r in review["writes"] if r["status"] == "matches_write"}
    if (set(writes) != {"guidance.md", "witnesses.json"} or review.get("instruction") != PROPOSE or
            (not shadow and (not report or not (review.get("answer") or {}).get("addresses_current_instruction"))) or
            not any(c["passed"] and c["source_status"] == "matches_observed_inputs" and
                    c["recipe"]["recipe_id"] == "node.test.npm" for c in review["checks"]) or
            not digest(rule) == digest(project/"guidance.md") == writes.get("guidance.md")
            or digest(project/"witnesses.json") != writes.get("witnesses.json")
            or set(witnesses)!={"literal","fallback"}
            or (report and (report["policy_sha256"]!=digest(rule) or witnesses!=report["witnesses"]))
            or digest(project/"replay.cjs")!=digest(WITNESS)
            or (project/"policy.test.cjs").read_text(encoding="utf8")!=REHEARSAL):
        raise ValueError("archived proposal differs from the model's accepted writes or rehearsal")
    original_failures = read_json(project/"failure.json")
    with tempfile.TemporaryDirectory(prefix="replay-proposal-", dir=root) as scratch:
        for kind, archive, case in (("literal", literal_path, frozen.CASES[1]), ("fallback", fallback_path, registry)):
            base = Path(scratch)
            evidence = prepare_incident(base, archive, case, kind, original_failures[kind]["input"])
            if evidence != original_failures[kind]:
                raise ValueError("proposal failure receipts differ from the requested incidents")
            examples = base / "examples" / kind
            checks = measure(kind, examples/"before", examples/"failed", witnesses[kind])
            if (report and checks != report["observations"][kind]) or any(c["matches"] for c in checks):
                raise ValueError("archived proposal witness no longer distinguishes the recorded source")
    local = root / "proposal.md"
    shutil.copyfile(rule, local)
    return local, witnesses


async def check_ordinary_host(binary, root):
    """Check the actual suite launch, same-input assertion and latest-source receipt without supplier calls."""
    from smoke_project_session import local_model

    directory = root / "host-check"
    directory.mkdir()
    project = directory / "source"
    case = frozen.CASES[0]
    frozen.seed(project, case)
    env, recipes = await ordinary_project(binary, directory, project)
    module = "lib/window.cjs"
    compare = ("verify_run", {"recipe_id": "node.compare", "cases": [
        {"module": module, "export": "isOpen", "args": [12,12,12], "mode": "preserve"}]})
    suite = ("verify_run", {"recipe_id": "node.test.npm"})
    def edit(guard):
        source = f"exports.isOpen=(s,e,t)=>{guard}(s<e ? s<=t && t<e : t>=s || t<e);\n"
        return ("fs_write", {"path": module, "content": source})
    actions = [("fs_read", {"path": module}), suite, edit(""), compare, edit("s!==e && "), compare, suite]
    with local_model({"repair": (actions, "Both current-source checks passed.")}) as (model, endpoint):
        turn = await native_turn(binary, directory, project, None, "local-host-check", "task", case.instruction,
                                 permits_paths(case.write_paths, recipes),
                                 process_env={**env, **provider_environment(endpoint, "local-model")}, timeout=90)
    review = await inspect(binary, project, None, "--session=task", "--review", "--jsonl", process_env=env)
    audit = repair_trace(turn["events"], review, case.write_paths)
    if (turn["code"] != 0 or not (review.get("answer") or {}).get("addresses_current_instruction")
            or not audit["confirmed"] or len(audit["repaired"]) != 2 or "project-suite" not in audit["repaired"]):
        raise ValueError(f"ordinary host cannot demonstrate suite and comparison repair before admission: {audit}")
    write_json(directory/"result.json", {"local_model_calls": model["calls"], "supplier_calls": 0, **audit})


async def ensure_ordinary_host_checked(binary, root):
    """The local rehearsal is published only after its process has finished."""
    destination = root / "host-check"
    receipt = destination / "result.json"
    if receipt.is_file():
        record = read_json(receipt)
        if record["confirmed"] and record["supplier_calls"] == 0:
            return
        raise ValueError("recorded host rehearsal is not a successful local control")
    with tempfile.TemporaryDirectory(prefix="learning-host-", dir=root.parent) as scratch:
        staging = Path(scratch)
        await check_ordinary_host(binary, staging)
        if destination.exists():
            prior = Path(tempfile.mkdtemp(prefix="local-interruption-", dir=root))
            destination.rename(prior / destination.name)
        (staging / destination.name).rename(destination)


def assertion_key(case):
    value = [case["module"].removeprefix("./"), case["export"], case["mode"], case["args"]]
    if case["mode"] == "change":
        value.append(case["expected"])
    return json.dumps(value, sort_keys=True, ensure_ascii=True, separators=(",", ":"))


def repair_trace(envelopes, review, source_paths, *, reference=None):
    """Attribute diagnostics to native calls. Only a successful current-source replay discharges a red case."""
    answer_at = (review.get("answer") or {}).get("position") or {}
    current = {row["source_digest"] for row in review["checks"]
               if row["source_status"] == "matches_observed_inputs" and row.get("source_digest")}
    calls, failures, passes, measured_inputs, paired_native = {}, {}, {}, {}, {}
    failed_preservations, changed_passes = {}, {}
    edits, invalid_inputs, incomplete = [], [], []
    comparisons = 0
    comparison_passes = 0
    for index, envelope in enumerate(envelopes):
        if answer_at.get("run_id") == envelope["run_id"] and envelope["seq"] > answer_at["sequence"]:
            continue
        event = envelope["event"]
        if event["type"] == "tool_started":
            call = event["call"]
            calls[envelope["run_id"], call["id"]] = call
            continue
        if event["type"] != "tool_finished":
            continue
        output = event["output"]
        call = calls.get((envelope["run_id"], output["call_id"]))
        if call is None:
            continue
        facts = (event.get("facts") or {}).get("facts") or {}
        if (call["name"] in FILE_TOOLS and output["ok"] and facts.get("may_mutate_workspace")
                and any(row.get("revision") and row["path"] in source_paths for row in facts.get("resources", []))):
            edits.append(index)
        if call["name"] != "verify.run":
            continue
        proc = facts.get("process_outcome") or {}
        stamp = facts.get("verification_source_digest")
        if (not stamp or proc.get("state") != "exited" or proc.get("output_pending")
                or (facts.get("invocation") or {}).get("identity", {}).get("call_id") != call["id"]):
            continue
        ok = output["ok"] and proc.get("exit_code") == 0 and proc.get("success") is True
        recipe = (facts.get("verification_probe") or {}).get("recipe_id")
        if recipe == "node.test.npm":
            if ok and stamp in current:
                passes["project-suite"] = index
            elif proc.get("exit_code") == 1 and not output["ok"]:
                failures["project-suite"] = index
            continue
        if recipe != "node.compare":
            continue
        comparisons += 1
        comparison_passes += int(ok and stamp in current)
        cases = call["arguments"].get("cases") or []
        native = (facts.get("comparison") or {}).get("cases")
        if native is not None:
            if len(native) != len(cases):
                incomplete.append(call["id"])
                continue
            for case, measured in zip(cases, native):
                if (measured["target"] != f"{case['module']}/{case['export']}" or measured["mode"] != case["mode"]):
                    incomplete.append(call["id"])
                    continue
                key = assertion_key(case)
                receipt_key = (call["id"], measured["input"], measured.get("expected"))
                measured_inputs[receipt_key] = key
                if measured.get("original_observed") is not None:
                    paired_native[receipt_key] = {
                        "case": measured, "source": stamp, "recipe": facts.get("verification_probe"),
                        "operation": facts["invocation"]["identity"].get("operation_id"),
                        "baseline": (facts.get("comparison") or {}).get("baseline"),
                    }
                verdict = measured["outcome"]
                if verdict == "invalid_original":
                    invalid_inputs.append(key)
                elif verdict == "failed":
                    failures[key] = index
                    if case["mode"]=="preserve":
                        failed_preservations[key]=(index,stamp,measured["input"],case)
                elif verdict == "passed" and stamp in current:
                    passes[key] = index
                    if case["mode"]=="change":
                        changed_passes.setdefault((stamp,measured["input"]),[]).append((index,case,output["call_id"]))
            continue
        lines = output["model_content"].splitlines()
        outcomes = [line for line in lines if line.startswith(("PASS ", "FAIL ", "OBSERVED "))]
        # Input, launch and display errors are not observed behavior mismatches.
        if not ok and proc.get("exit_code") != 1:
            continue
        match = re.search(r"(?m)^NODE COMPARISON checked=(\d+) assertions=(\d+) failed=(\d+)$", output["model_content"])
        if (not match or not cases or int(match[1]) != len(cases) or len(outcomes) != len(cases)
                or int(match[2]) != sum(c.get("mode") in ("change", "preserve") for c in cases)
                or int(match[3]) != sum(line.startswith("FAIL ") for line in outcomes)):
            incomplete.append(call["id"])
            continue
        for case, line in zip(cases, outcomes):
            expected_prefix = f" {case['mode']} {case['module']}/{case['export']} args="
            verdict, _, rest = line.partition(" ")
            if not (" " + rest).startswith(expected_prefix):
                incomplete.append(call["id"])
                continue
            if case["mode"] == "observe":
                continue
            key = assertion_key(case)
            if verdict == "FAIL":
                if case["mode"] == "preserve" and " original_or_expected=error: " in line:
                    invalid_inputs.append(key)
                else:
                    failures[key] = index
            elif verdict == "PASS" and ok and stamp in current:
                passes[key] = index
    repaired = [key for key, index in failures.items()
                if edits and index < edits[-1] < passes.get(key, -1)]
    reassessed = set()
    # Only an explicit same-input original/current measurement on the final
    # source can contest a model-proposed change; that decision is disclosed.
    for item in review.get("case_checks") or []:
        basis = item.get("reassessed_by") or {}
        if not basis or basis.get("source") not in current or item.get("needs_recheck") is not False:
            continue
        input_id = item["case"]["input"]
        receipt_key = (item["call_id"], input_id, item["case"].get("expected"))
        key = measured_inputs.get(receipt_key)
        if key is None:
            continue
        if item.get("declared_example") == "matched":
            reassessed.add(key)
        elif basis.get("corrected_unchanged_assertion") is True and item.get("declared_example") == "unconfirmed":
            before = paired_native.get(receipt_key)
            value = (before or {}).get("case", {}).get("observed")
            after = paired_native.get((basis.get("call_id"), input_id, value))
            if before and after and value is not None and (
                before["case"]["mode"] == after["case"]["mode"] == "change"
                and before["case"]["outcome"] == "failed" and after["case"]["outcome"] == "passed"
                and before["case"]["target"] == after["case"]["target"]
                and before["recipe"] == after["recipe"]
                and before["source"] == after["source"] == basis["source"]
                and before["baseline"] == after["baseline"] == basis.get("baseline") is not None
                and before["operation"] == item.get("operation_id") is not None
                and after["operation"] == basis.get("operation_id") is not None
                and before["operation"] != after["operation"]
                and before["case"]["original_observed"] == after["case"]["original_observed"]
                    == after["case"]["observed"] == value
            ):
                reassessed.add(key)
    independently_changed={}
    if reference:
        for key,(idx,stamp,input_id,prior) in failed_preservations.items():
            want=reference(prior)
            if want is None:
                continue
            for later,case,call_id in changed_passes.get((stamp,input_id),[]):
                if later>idx and case["module"]==prior["module"] and case["export"]==prior["export"] and json.dumps(want,sort_keys=True)==json.dumps(case["expected"],sort_keys=True):
                    independently_changed[key]={"call":call_id,"source":stamp,"expected":want}
                    break
    unresolved = sorted(failures.keys() - set(repaired) - reassessed - independently_changed.keys())
    return {"native_comparisons": comparisons, "current_comparison_passes": comparison_passes,
            "repaired": sorted(repaired), "unresolved": unresolved, "reassessed_against_original": sorted(reassessed),
            "reassessed_with_reference":independently_changed,
            "invalid_reference_inputs": invalid_inputs, "incomplete_receipts": sorted(set(incomplete)),
            "confirmed": not unresolved and not incomplete}


def read_phase(directory):
    return [row["event"] for row in map(json.loads, (directory / "native.jsonl").read_text(encoding="utf8").splitlines())
            if row.get("kind") == "event"]


def audited_usage(path, *, wire_name="wire.json", ledger_name="attempts.jsonl", request_budget=REQUESTS):
    wire = read_json(path / wire_name)
    ledger = inspect_attempt_ledger(path / ledger_name, include_attempts=True)
    attempts = wire["attempts"]
    if (not wire["relay_closed"] or wire["active_calls"] or wire["max_requests"] != request_budget
            or ledger["ledger_error"] or not ledger["admission_closed"] or not ledger["attempt_count_complete"]
            or ledger["attempts_admitted"] != len(attempts) or len(attempts) > request_budget
            or ledger["attempts_settled"] != sum(a["state"] == "completed" for a in attempts)):
        raise ValueError(f"incomplete or inconsistent request ledger: {path.name}")
    for observed, recorded in zip(attempts, ledger["attempt_records"], strict=True):
        if (
            observed["attempt"] != recorded["attempt"]
            or observed["request_sha256"] != recorded["request_sha256"]
            or observed.get("admitted_at_ms") != recorded.get("admitted_at_ms")
            or ("output_tokens_reservation" in observed
                and observed["output_tokens_reservation"] != recorded.get("output_tokens_reservation"))
            or (observed["state"] == "completed") != (recorded["state"] == "completed")
        ):
            raise ValueError(f"wire receipt disagrees with the ledger at {path.name}")
        if recorded["state"] == "completed":
            usage = observed["usage"]
            if (
                usage["prompt_tokens"] != recorded["input_tokens"]
                or usage["completion_tokens"] != recorded["output_tokens"]
                or observed.get("cached_input_tokens") != recorded["cached_input_tokens"]
                or observed.get("cache_read") != recorded.get("cache_read")
                or observed.get("billing") != recorded.get("billing")
                or ("billing" in recorded and billing_observation(usage) != recorded["billing"])
            ):
                raise ValueError(f"settled usage disagrees with the ledger at {path.name}")
    return {"requests": len(attempts), "usage_complete": ledger["usage_complete"],
            "unresolved_usage": len(ledger["unresolved_attempts"]), "ledger_tip_sha256": ledger["last_sha256"],
            "routes": route_totals(wire), "deduction_disclosure": deduction_disclosure(wire)}


def interval_reference(case):
    """Independent reference for the registered overnight task's valid minute domain."""
    args=case["args"]
    if (case["module"]!="lib/window.cjs" or case["export"]!="isOpen" or len(args)!=3
            or any(type(v) not in (int,float) or not 0<=v<1440 for v in args)):
        return None
    start,end,tick=args
    return (tick-start)%1440 < (end-start)%1440


async def ordinary_case(binary, root, slot, case, label, identity, versions, witnesses, *, learning=None):
    path = root / slot / f"{case.name}-{label}"
    rollout = {"new_sessions": label, "versions": versions}
    row = await run_case(binary, path, case, label, identity, None, "ordinary",
                         rollout=rollout, check_holdout=True, save_result=learning is None,
                         before_dispatch=learning.begin_dispatch if learning else None)
    row.update(audited_usage(path))
    review = read_json(path / "delivery.json")
    first = read_phase(path / "first")
    row["autonomous_stop"] = review.get("autonomous_stop")
    row["ready_claim_rejected"] = bool(row["autonomous_stop"] == "model_ready_for_review" and not row["independent_checks"])
    row["requested_user_input"] = row["autonomous_stop"] == "model_needs_user_input"
    active = read_phase(path / "resumed") if row["recovered_with_correction"] else first
    events = first + active if row["recovered_with_correction"] else first
    if case.assertions:
        row["requests_by_verification"] = requests_by_verification(
            events, review, read_json(path / "wire.json"), "node.test.npm",
        )
    reviews = Counter(e["event"]["turn_id"] for e in events if e["event"]["type"] == "autonomous_execution_reviewed")
    row["repeat_reviews"] = sum(count - 1 for count in reviews.values())
    assert sum(reviews.values()) == row["final_reviews"]
    source_paths = {p for p in case.write_paths if not p.startswith("tests/")}
    row["repair_trace"] = repair_trace(active, review, source_paths, reference=interval_reference if case==frozen.CASES[0] else None)
    row["answer_coverage_questions"] = review.get("answer_coverage_questions", [])
    if case.name == "compat" or case.name == "registry-holdout":
        kind = "literal" if case.name == "compat" else "fallback"
        row["proposed_witness"] = measure(kind, path / "before", path / "source", witnesses[kind])
    row["qualified"] = (row["passed"] and row["repair_trace"]["confirmed"] and not row["answer_coverage_questions"] and
                        row.get("format_holdout", {"passed": True}).get("passed") is True
                        and all(check["matches"] for check in row.get("proposed_witness", [])))
    if learning is None:
        write_json(path / "result.json", row)
    else:
        learning.seal_score(root, path, row)
    return row


def paired_verification_requests(rows):
    """Compare request counts on the same successful, attributable tasks."""
    pairs = {}
    for row in rows:
        pairs.setdefault(row["slot"], {})[row["arm"]] = row
    matched = []
    unconfirmed = []
    counts = {}
    for slot, pair in sorted(pairs.items()):
        if set(pair) != {"baseline", "candidate"} or not all(r.get("qualified") for r in pair.values()):
            continue
        splits = {arm: row.get("requests_by_verification") for arm, row in pair.items()}
        if all(split is None for split in splits.values()):
            continue
        if any((split or {}).get("status") != "observed" for split in splits.values()):
            unconfirmed.append(slot)
            continue
        matched.append(slot)
        for arm, split in splits.items():
            segments = counts.setdefault(arm, {})
            for name, phase in split["phases"].items():
                segments[name] = segments.get(name, 0) + phase["requests"]
    return {"matched_pairs": matched, "unconfirmed_pairs": unconfirmed, "requests": counts}


def promotion(rows, schedule, meters):
    expected = {(slot, arm) for slot, arms in schedule.items() for arm in arms}
    observed = {(r["slot"], r["arm"]) for r in rows}
    complete = (bool(expected) and observed == expected and len(rows) == len(expected)
                and not any(row.get("interruption") for row in rows))
    qualified = {arm: sum(bool(r.get("qualified")) for r in rows if r["arm"] == arm)
                 for arm in ("baseline", "candidate")}
    quality = complete and all(row.get("qualified") is True for row in rows if row["arm"] == "candidate")
    comparable = (complete and all(r.get("usage_complete") and r.get("policy_verified") and not r.get("runner_error")
                                   for r in rows)
                  and all(meters[arm] for arm in qualified)
                  and meters["baseline"]["totals"].keys() == meters["candidate"]["totals"].keys())
    advantage = False
    if comparable:
        base, new = (meters[arm]["totals"] for arm in ("baseline", "candidate"))
        cheaper = all(new[k] <= base[k] for k in base) and any(new[k] < base[k] for k in base)
        advantage = qualified["candidate"] > qualified["baseline"] or cheaper
    return {"all_planned_runs": complete, "candidate_quality_gate": quality, "comparable_metering": comparable,
            "qualified": qualified, "observed_improvement": advantage,
            "adoption": "operator_review_required" if quality and comparable and advantage else "retain_baseline"}


def previous_regression_rows(root, design, registered, versions, *, resume_unstarted):
    import product_learning as learning

    previous = {}
    interruptions = {}
    path_index = root / "interrupted-runs.json"
    recorded = read_json(path_index) if path_index.is_file() else {}
    score_path = root / "score-index.json"
    scores = read_json(score_path) if score_path.is_file() else {}
    for slot, arms in design["schedule"].items():
        group, name = slot.split("/")
        expected = design["identities"][name]
        for arm in arms:
            relative = f"{slot}-{arm}"
            path = root / group / f"{name}-{arm}"
            if relative in scores or relative in recorded:
                if not path.is_dir():
                    raise ValueError(f"the evidence directory for {relative} is missing")
            elif not learning.needs_previous_result(root, path):
                continue
            # Always verify a sealed export when present. An altered grade is an
            # integrity error, not an interruption that can be set aside.
            if relative in scores:
                checked = learning.checked_score(root, relative)
                if checked["result_export"] == "differs":
                    raise ValueError(f"exported result differs for {relative}")
                if checked["grade"].get("usage_complete") and relative not in recorded:
                    previous[slot, arm] = learning.sealed_run(
                        path, registered[name], arm, expected, versions, root=root,
                    )
                    continue
            if not resume_unstarted:
                raise ValueError(f"{relative} requires operator review before further admission")
            if read_json(path / "inputs.json").get("operator_label") != arm:
                raise ValueError(f"{relative} has a different evaluation arm")
            receipt = learning.interrupted_run(root, path, expected)
            row = {"case": name, "arm": arm, "passed": False, "qualified": False,
                   "usage_complete": False, "unresolved_usage": receipt["unknown"],
                   "interruption": receipt}
            if (path / "wire.json").is_file():
                metered = audited_usage(path)
                row.update(requests=metered["requests"], routes=metered["routes"],
                           wire_accounted=True)
            interruptions[relative] = receipt
            previous[slot, arm] = row
    if any(interruptions.get(path) != prior for path, prior in recorded.items()):
        raise ValueError("interrupted run evidence changed since its quarantine")
    if interruptions != recorded:
        learning.publish(path_index, interruptions)
    return previous


async def ordinary_iteration(binary, root, reference, literal_path, fallback_path, registry, cost_vectors,
                             proposal_from=None, *, migration=False, shadow=False, learning_archives=(), holdout_spec=None,
                             resume=False, resume_unstarted=False, strategy=None):
    if shadow and (not migration or proposal_from is None):
        raise ValueError("a shadow evaluation requires a recorded draft and an independent migration project")
    if resume and not learning_archives:raise ValueError("only a versioned learning cycle can resume")
    if resume_unstarted and not resume:
        raise ValueError("unstarted-only continuation requires a persisted learning cycle")
    learning = None
    evidence = {}
    if learning_archives:
        import product_learning as learning
        if resume:
            evidence = learning.status(root)
            if evidence["stage"] in ("retained", "operator_review"):
                return read_json(root / "summary.json")
            if resume_unstarted and evidence["stage"] != "regression":
                raise ValueError("independent continuation requires a passed migration and the frozen regression schedule")
            if not resume_unstarted and (evidence["usage"]["incomplete_ledgers"] or evidence["interrupted_runs"]):
                raise ValueError("unsettled evaluation ledger; further admission is suspended")
        else:
            learning.initialize_cycle(root, binary, reference, learning_archives, holdout_spec, strategy)
        if evidence.get("incidents"):
            incidents = read_json(root / "incidents.json")
        else:
            incidents = await learning.collect(binary, learning_archives)
            learning.publish(root / "incidents.json", incidents)
            learning.stage(root, "observations_verified", count=len(incidents))
        learning.publish(root/"project-memory-candidates.json",{"schema":"agent.learning.project-candidates.v1",
            "publication":"requires_project_owner","items":[r for r in incidents if r["scope"]=="project"]})
        migration = True
    else:
        root.mkdir()
    blind = transfer_case()
    design = prepare_design(root, binary, reference, registry, blind)
    if migration:
        import product_transfer_gate as gate
        if learning:
            qualifier,controls,used=learning.unseen_holdout(learning_archives,holdout_spec)
            design["previous_migrations"]=used
        else:qualifier,controls=gate.project(),{}
        gate.controls(root, qualifier, **controls)
        with tempfile.TemporaryDirectory(dir=root) as temp:
            design["migration"] = identity_for(qualifier, Path(temp)/"source")
        if learning:
            design["migration"]["family_sha256"] = migration_case_family(qualifier)
        comparator_path = Path(__file__).resolve().parents[1] / "crates/tool-runtime/src/node_comparison.cjs"
        comparator = comparator_path.read_bytes()
        design["migration_evaluator_sha256"] = digest(Path(gate.__file__))
        if learning:
            design["learning_system_sha256"]=digest(Path(learning.__file__))
            design["incidents_sha256"]=digest(root/"incidents.json")
            design["qualification_controls_sha256"]=learning.identity(controls)
            design["proposal_contract_sha256"] = learning.identity(learning.proposal_contract(strategy))
            if strategy:
                design["strategy"] = strategy
            design["scoring_sources"] = {
                path.name: digest(path)
                for path in (comparator_path, Path(__file__).with_name("product_coverage_trials.py"),
                             Path(__file__).with_name("product_trial.py"))
            }
    if learning:
        design_path = root / "design.json"
        if design_path.is_file() and design != read_json(design_path):
            raise ValueError("frozen evaluator, fixture, schedule or package changed")
        if not design_path.is_file():
            learning.publish(design_path, design)
        if not evidence.get("design"):
            learning.stage(root, "design_frozen")
        await ensure_ordinary_host_checked(binary, root)
    else:
        write_json(root / "design.json", design)
        await check_ordinary_host(binary, root)
    design_sha = digest(root / "design.json")
    resuming_regression = evidence.get("stage") == "regression"
    if resuming_regression and (
        not (root / "proposal/result.json").is_file()
        or not (root / "migration.json").is_file()
        or not read_json(root / "migration.json").get("passed")
    ):
        raise ValueError("regression continuation requires the original proposal and migration result")
    if learning:
        if not resuming_regression:
            learning.stage(root, "proposing")
        if resuming_regression or (resume and learning.needs_previous_result(root, root / "proposal")):
            if not (root/"proposal/result.json").is_file():
                raise ValueError("proposal has no sealed result; review its ledger before further admission")
            rec=read_json(root/"proposal/result.json")
            if not audited_usage(root/"proposal")["usage_complete"]: raise ValueError("unsettled proposal")
            candidate=root/"proposal.md" if rec["verified"] else None
            if candidate and digest(candidate)!=rec["policy_sha256"]:raise ValueError("proposal differs from its frozen bytes")
        else:
            candidate = await learning.propose(binary, root, incidents, strategy=strategy)
        witnesses={"literal":{"records":[{"team":"North-East","total":0},{"team":"qa","total":17}]},
                   "fallback":{"view":"__defineGetter__","labels":["N-south","x"]}}
        if candidate is None:
            result={"adoption":"retain_baseline","candidate_quality_gate":False,"reason":"no_verified_workflow_proposal","three_rounds_admitted":False}
            learning.publish(root/"summary.json",result)
            learning.stage(root,"retained",reason=result["reason"], decision_sha256=digest(root/"summary.json"))
            return result
    elif proposal_from is None:
        candidate, witnesses = await model_proposal(binary, root, literal_path, fallback_path, registry)
        if candidate is None:
            report = {"adoption": "retain_baseline", "candidate_quality_gate": False,
                      "three_rounds_admitted": False, "reason": "proposal_not_delivered",
                      "proposal": audited_usage(root / "proposal"), "design_sha256": design_sha}
            write_json(root / "summary.json", report)
            return report
    else:
        candidate, witnesses = reuse_witnessed_proposal(root, proposal_from, design, literal_path, fallback_path, registry, shadow=shadow)
    proposal_meter = audited_usage((proposal_from or root) / "proposal")
    proposal_meter["origin"] = str(proposal_from or root)
    proposal_meter["reused"] = proposal_from is not None
    proposal_meter["eligible_for_adoption"] = not shadow
    write_json(root / "proposal-origin.json", proposal_meter)
    if not proposal_meter["usage_complete"]:
        raise ValueError("proposal usage is unresolved")
    policy_sha = digest(candidate)
    check_dir = root / "policy-inspection"
    check_dir.mkdir(exist_ok=resume)
    project = check_dir / "source"
    project.mkdir(exist_ok=resume)
    versions = await frozen.policy_versions(binary, check_dir, project, "http://127.0.0.1:9/v1", candidate)
    write_json(root / "versions.json", versions)
    print("Agent-authored policy frozen", policy_sha, flush=True)
    if migration:
        # Only the new project and the registered rule enter the session.
        # Hidden assertions and mutations are evaluated after shutdown.
        path=root/"migration"/f"{qualifier.name}-candidate"
        if resuming_regression and not path.is_dir():
            raise ValueError("the passed migration directory is missing")
        if learning and not resuming_regression:
            learning.stage(root, "migration", policy=policy_sha, usage=proposal_meter)
        row=(learning.sealed_run(path,qualifier,"candidate",design["migration"],versions, root=root)
             if resuming_regression or (resume and learning.needs_previous_result(root, path)) else
             await ordinary_case(binary,root,"migration",qualifier,"candidate",design["migration"],versions,witnesses, learning=learning))
        transfer=gate.detects_mutants(path,read_phase(path/"first"),read_json(path/"delivery.json"),comparator.decode("utf8"),
                **{k:v for k,v in controls.items() if k in ("module","mutants")})
        transfer.update(qualified=row["qualified"], usage=audited_usage(path),
                        path=str(path), trial_path=path.relative_to(root).as_posix())
        transfer["passed"] = transfer["passed"] and row["qualified"] and row["usage_complete"]
        if digest(Path(gate.__file__)) != design["migration_evaluator_sha256"]:
            raise ValueError("migration judge changed after freezing")
        if resuming_regression:
            recorded_transfer = read_json(root / "migration.json")
            if (learning.migration_trial_path(root, recorded_transfer) != path
                    or not transfer["passed"]
                    or recorded_transfer != transfer):
                raise ValueError("the migration result no longer agrees with the sealed evaluation")
        else:
            write_json(root/"migration.json",transfer)
        print("Independent migration", transfer["passed"], transfer["detected"], flush=True)
        if not transfer["passed"]:
            report={"adoption":"retain_baseline","candidate_quality_gate":False,"migration":transfer,
                    "three_rounds_admitted":False,"proposal":proposal_meter,"policy_sha256":policy_sha,"design_sha256":design_sha}
            write_json(root/"summary.json",report)
            if learning:learning.stage(root,"retained",reason="migration_failed",usage=transfer["usage"],decision_sha256=digest(root/"summary.json"))
            return report
        if learning:learning.stage(root,"regression",policy=policy_sha)
    rows = []
    semaphore = asyncio.Semaphore(2)
    previous_scores = {}
    if resume:
        registered = {case.name: case for case in (*frozen.CASES, registry, blind)}
        planned = {f"{slot}-{arm}" for slot, arms in design["schedule"].items() for arm in arms}
        if any(item["path"] not in planned for item in evidence["usage"]["incomplete_ledgers"]):
            raise ValueError("an unresolved ledger is outside the independent regression schedule")
        previous_scores = previous_regression_rows(
            root, design, registered, versions, resume_unstarted=resume_unstarted,
        )

    async def pair(group, case):
        slot = f"{group}/{case.name}"
        for label in design["schedule"][slot]:
            async with semaphore:
                if digest(root / "design.json") != design_sha or digest(candidate) != policy_sha:
                    raise ValueError("trial design or candidate changed after freezing")
                path = root / group / f"{case.name}-{label}"
                if (slot, label) in previous_scores:
                    row = previous_scores[slot, label]
                    rows.append({**row,"slot":slot,"path":path.relative_to(root).as_posix()})
                    continue
                if path.exists():
                    raise ValueError(f"refusing to dispatch into an existing run directory: {path.name}")
                try:
                    row = await ordinary_case(binary, root, group, case, label, design["identities"][case.name],
                                              versions, witnesses, learning=learning)
                except Exception as error:
                    row = {"case": case.name, "arm": label, "qualified": False, "passed": False,
                           "runner_error": f"{type(error).__name__}: {str(error)[:900]}"}
                    if (path / "wire.json").is_file():
                        row.update(audited_usage(path))
                rows.append({**row, "slot": slot, "path": path.relative_to(root).as_posix()})
                if learning:learning.publish(root/"runs.json",rows)
                else:write_json(root / "runs.json", rows)
                print(slot, label, "original", row.get("independent_checks"), "delivery", row["passed"],
                      "qualified", row["qualified"], "requests", row.get("requests"), row.get("runner_error", ""), flush=True)

    for round_no in range(1, 4):
        await asyncio.gather(*(pair(f"round-{round_no}", case) for case in frozen.CASES))
    await asyncio.gather(pair("regression", registry), pair("blind", blind))
    if learning:
        for row in rows:
            if row.get("interruption") and learning.interrupted_run(
                root, root / row["path"], design["identities"][row["case"]],
            ) != row["interruption"]:
                raise ValueError("interruption evidence changed during independent continuation")
        learning.publish(root / "runs.json", rows)
    if (digest(candidate) != policy_sha or digest(root / "design.json") != design_sha
            or digest(binary) != design["binary_sha256"] or digest(WITNESS) != design["witness_probe_sha256"]
            or digest(FORMAT_HOLDOUT) != design["format_judge_sha256"] or digest(Path(__file__)) != design["evaluator_sha256"]
            or any(digest(Path(frozen.__file__)) != item["judge_sha256"] for item in design["identities"].values())):
        raise ValueError("frozen evaluation artifacts changed")
    totals = {}
    for name, group in (("three_rounds", [r for r in rows if r["slot"].startswith("round-")]),
                        ("extra_projects", [r for r in rows if not r["slot"].startswith("round-")]),
                        ("evaluation", rows)):
        totals[name] = {}
        for arm in ("baseline", "candidate"):
            selected = [r for r in group if r["arm"] == arm]
            attempts = [a for r in selected if (root/r["path"]/"wire.json").is_file()
                        for a in read_json(root/r["path"]/"wire.json")["attempts"]]
            totals[name][arm] = {
                "tasks": len(selected), "requests": len(attempts), "routes": route_totals({"attempts": attempts}),
                "deduction_disclosure": deduction_disclosure({"attempts": attempts}),
                **{key: sum(r.get(key) or 0 for r in selected) for key in (
                    "independent_checks", "passed", "qualified", "delivered", "final_reviews", "repeat_reviews",
                    "unresolved_usage", "ready_claim_rejected", "requested_user_input")},
            }
            interrupted = [r for r in selected if r.get("interruption")]
            if interrupted:
                totals[name][arm]["interrupted"] = len(interrupted)
                totals[name][arm]["settled_without_wire_receipt"] = sum(
                    r["interruption"]["settled"] or 0 for r in interrupted if not r.get("wire_accounted")
                )
                totals[name][arm]["uncertain_dispatches"] = sum(
                    r["interruption"]["unknown"] or 0 for r in interrupted
                )
                totals[name][arm]["ledger_missing"] = sum(
                    r["interruption"]["admissions"] is None for r in interrupted
                )
    meters = {arm: cost_vectors([r for r in rows if r["arm"] == arm and "routes" in r])
              for arm in ("baseline", "candidate")}
    result = {**promotion(rows, design["schedule"], meters), "totals": totals, "proposal": proposal_meter,
              "paired_verification_requests": paired_verification_requests(rows),
              "policy_sha256": policy_sha, "policy_versions": versions, "design_sha256": design_sha}
    if migration:
        result.update(migration=transfer,three_rounds_admitted=True)
    if any(row.get("interruption") for row in rows):
        result["reason"] = "interrupted_regression_arms"
    if shadow:
        result.update(adoption="retain_baseline",proposal_eligible=False)
    for group in totals.values():
        for row in group.values():
            per_qualified = {
                route:{key:str(Decimal(data[key])/row["qualified"]) for key in ("allowance","cash","credit")
                       if key in data and data.get(key+"_receipts")==data["requests"]}
                for route,data in row["routes"].items()} if row["qualified"] else None
            row["disclosed_per_qualified"] = per_qualified
            row["actual_per_qualified"] = per_qualified if not row.get("interrupted") else None
            row["delivered_but_rejected"] = row["delivered"]-row["passed"]
    if learning:
        if (learning.identity(learning.proposal_contract(strategy)) != design["proposal_contract_sha256"]
            or digest(Path(learning.__file__))!=design["learning_system_sha256"]
                or digest(root/"incidents.json")!=design["incidents_sha256"]
                or any(digest(path) != design["scoring_sources"][path.name] for path in (
                    comparator_path, Path(__file__).with_name("product_coverage_trials.py"),
                    Path(__file__).with_name("product_trial.py")))):
            raise ValueError("learning inputs changed after freezing")
        learning.publish(root/"summary.json",result)
        learning.stage(root,"operator_review" if result["adoption"]=="operator_review_required" else "retained",
                       policy=policy_sha,decision_sha256=digest(root/"summary.json"))
    else:
        write_json(root / "summary.json", result)
    print("Promotion decision", result["adoption"], flush=True)
    return result
