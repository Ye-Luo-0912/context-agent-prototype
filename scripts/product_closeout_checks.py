"""Ordinary package checks for user intent, factual claims and budget-bound final delivery. No supplier."""

import argparse
import asyncio
from hashlib import sha256
from pathlib import Path
from tempfile import TemporaryDirectory

import product_acceptance as frozen
from product_strategy_trials import repair_trace
from product_trial import (
    write_json,
    ordinary_project,
    native_turn,
    provider_environment,
    relay_environment,
    inspect,
)
from smoke_project_session import local_model, long_path_temp_root
from terminal_bench_pilot.credential_relay import (
    CredentialRelay,
    inspect_attempt_ledger,
)


async def intent(binary, root, *, want, reverse=False):
    root.mkdir()
    project = root / "source"
    project.mkdir()
    write_json(
        project / "package.json", {"name": "intent", "scripts": {"test": "node --test"}}
    )
    (project / "view.cjs").write_text("exports.view=name=>name;\n", encoding="utf8")
    env, _ = await ordinary_project(binary, root, project)
    case = {"module": "view.cjs", "export": "view", "args": ["elm"]}
    change = {
        "recipe_id": "node.compare",
        "cases": [{**case, "mode": "change", "expected": "[elm]"}],
    }
    preserve = {"recipe_id": "node.compare", "cases": [{**case, "mode": "preserve"}]}
    if reverse:
        choices = [
            (
                "fs_write",
                {"path": "view.cjs", "content": "exports.view=name=>'['+name+']';\n"},
            ),
            ("verify_run", preserve),
            ("verify_run", change),
        ]
    else:
        preserve["cases"][0]["reconsiders"] = sha256(b'"[elm]"').hexdigest()
        choices = [("verify_run", change), ("verify_run", preserve)]
    goal = f"For the public function view(name), apply the indicated example. For input elm the required output is exactly {want}."
    with local_model(
        {"repair": (choices, "I compared the original and current behavior.")}
    ) as (model, endpoint):
        turn = await native_turn(
            binary,
            root,
            project,
            None,
            "local",
            "task",
            goal,
            lambda n, a: n in ("verify.run", "fs.write"),
            process_env={**env, **provider_environment(endpoint, "local")},
            timeout=90,
        )
        before = model["calls"]
        review = await inspect(
            binary,
            project,
            None,
            "--session=task",
            "--review",
            "--jsonl",
            process_env=env,
        )
        assert model["calls"] == before and turn["code"] == 0
    record = next(c for c in review["case_checks"] if c["case"]["outcome"] == "failed")
    assert (
        record["measurement_rechecked"]
        and record["reassessed_by"]["changed_expectation"] == reverse
    )
    matches = want == ("[elm]" if reverse else "elm")
    assert record["declared_example"] == ("matched" if matches else "contradicted")
    assert record["needs_recheck"] == (not matches)
    audit = repair_trace(turn["events"], review, {"view.cjs"})
    assert audit["confirmed"] == matches
    write_json(
        root / "result.json", {"case": record, "trace": audit, "supplier_calls": 0}
    )


async def stateful_comparisons(binary, root, *, broken):
    source = root / "source"
    source.mkdir(parents=True)
    write_json(source / "package.json", {"name": "stateful", "scripts": {"test": "node --test"}})
    (source / "state.cjs").write_text("module.exports = {active: false};\n", encoding="utf8")
    module = (
        "import state from './state.cjs';\n"
        "export function activate() { state.active = true; return 'old'; }\n"
        "export function isActive() { return state.active; }\n"
        "export function canSpawnWorker() { return process.permission.has('worker'); }\n"
    )
    (source / "feature.mjs").write_text(module, encoding="utf8")
    env, _ = await ordinary_project(binary, root, source)
    updated = module.replace("'old'", "'new'")
    if broken:
        updated = updated.replace("return state.active", "return true")
    change = {"module": "feature.mjs", "export": "activate", "args": [], "mode": "change", "expected": "new"}
    preserve = {"module": "feature.mjs", "export": "isActive", "args": [], "mode": "preserve"}
    actions = [("fs_write", {"path": "feature.mjs", "content": updated})]
    for cases in ([change, preserve], [preserve, change], [preserve]):
        actions.append(("verify_run", {"recipe_id": "node.compare", "cases": cases}))
    actions.append(("verify_run", {
        "recipe_id": "node.compare",
        "cases": [{**change, "export": "canSpawnWorker", "expected": False}],
    }))
    with local_model({"repair": (actions, "I ran the selected comparisons.")}) as (_, url):
        turn = await native_turn(
            binary, root, source, None, "fixture", "task",
            "Change the return value of activate to new. Keep isActive behavior.",
            lambda name, _: name in {"fs.write", "verify.run"},
            process_env={**env, **provider_environment(url, "local")}, timeout=90,
        )
    measured = []
    for row in turn["events"]:
        event = row["event"]
        if event["type"] == "tool_finished" and event["output"]["tool_name"] == "verify.run":
            facts = event["facts"]["facts"]
            measured.append({
                case["mode"]: case["outcome"] for case in facts["comparison"]["cases"]
            })
    keep = "failed" if broken else "passed"
    assert measured == [
        {"change": "passed", "preserve": keep},
        {"change": "passed", "preserve": keep},
        {"preserve": keep},
        {"change": "passed"},
    ], measured
    write_json(root / "result.json", {"cases": measured, "supplier_calls": 0})


async def budget(binary, root, *, contradicts=False, unavailable=False, wire_reservation=True):
    root.mkdir()
    project = root / "source"
    frozen.seed(project, frozen.CASES[0])
    env, _ = await ordinary_project(binary, root, project)
    text = (
        "Both project tests passed."
        if not contradicts
        else "Both passed, but neither asserts an overnight window."
    )
    answer = {
        "base_anchor_revision": 0,
        "current_interpretation": "The current task is to repair overnight windows and report the project tests.",
        "execution_disposition": {
            "kind": "ready_for_review",
            "reason": "Project tests measured on the current source.",
            "evidence_call_ids": ["call-repair-1"],
        },
        "final_answer": text,
    }
    actions = [
        (
            "fs_write",
            {
                "path": "lib/window.cjs",
                "content": "exports.isOpen=(s,e,t)=>s!==e&&(s<e?s<=t&&t<e:t>=s||t<e);\n",
            },
        ),
        ("verify_run", {"recipe_id": "node.test.npm"}),
        ("task_manage", answer),
    ]
    signals = []

    def observe(mode, round_no, request):
        joined = "\n".join(
            m.get("content", "")
            for m in request.get("messages", [])
            if isinstance(m.get("content"), str)
        )
        signals.append("CUMULATIVE BUDGET status=current" in joined)

    with local_model(
        {"repair": (actions, "Final after another decision.")},
        inspect_request=observe,
        usage_for_request=lambda i, r: {
            "prompt_tokens": 11000,
            "completion_tokens": 20,
        },
    ) as (model, upstream):
        relay = CredentialRelay(
            upstream=upstream,
            credential="",
            model="local",
            allow_unauthenticated_loopback=True,
            max_requests=24,
            max_body_bytes=192 * 1024,
            max_output_tokens=4096,
            max_input_tokens_total=48000,
            max_output_tokens_total=98000,
            ledger_identity="control-" + root.name,
            attempt_ledger_path=root / "attempts.jsonl",
        )
        if unavailable:
            relay.cumulative_budget_snapshot = lambda **kwargs: None
        elif not wire_reservation:
            snapshot = relay.cumulative_budget_snapshot
            relay.cumulative_budget_snapshot = lambda **kwargs: snapshot(
                settle_timeout=kwargs.get("settle_timeout", 0),
            )
        try:
            settings = {**env, **relay_environment(relay), "OPENAI_MODEL": "local"}
            await native_turn(
                binary,
                root,
                project,
                None,
                relay.token,
                "task",
                frozen.CASES[0].instruction,
                lambda n, a: n in {"fs.write", "verify.run", "task.manage"},
                process_env=settings,
                timeout=90,
            )
            report = await inspect(
                binary,
                project,
                None,
                "--session=task",
                "--review",
                "--jsonl",
                process_env=env,
            )
        finally:
            relay.close()
            relay.save_receipt(root / "wire.json")
    ledger = inspect_attempt_ledger(root / "attempts.jsonl")
    assert (
        ledger["usage_complete"] and model["calls"] == 3 and any(signals) != unavailable
    ), (
        model["calls"],
        signals,
        report["continuation"],
    )
    if contradicts:
        from product_strategy_trials import read_phase

        ops = {
            e["event"]["attempt"]["operation_id"]
            for e in read_phase(root)
            if e["event"]["type"] == "model_attempt"
        }
        if wire_reservation:
            assert not ledger["not_forwarded"] and not relay.rejections
            assert any(row["event"]["type"] == "failure"
                       and row["event"]["class"] == "run_input_budget"
                       and row["event"]["message"].startswith("cumulative input cannot admit")
                       for row in read_phase(root))
        else:
            assert (
                len(ledger["not_forwarded"]) == 1
                and ledger["not_forwarded"][0]["operation_id"] in ops
                and relay.rejections.get("input_limit") == 1
            )
        assert (
            not report["answer"]
            and report["pending_answer"]["text"] == text
            and report["continuation"]["operator_action"] == "inspect_admission_window"
            and report["continuation"]["command"] is None
        ), report
        assert report["latest_turn"]["outcome"]["class"] == "run_input_budget"
    else:
        assert (
            report["answer"]["text"] == text
            and not report["pending_answer"]
            and not relay.rejections
        ), report
    write_json(root / "review.json", report)


async def run(binary, root):
    await intent(binary, root / "change", want="[elm]")
    await intent(binary, root / "keep", want="elm")
    await intent(binary, root / "reverse", want="[elm]", reverse=True)
    await stateful_comparisons(binary, root / "stateful-correct", broken=False)
    await stateful_comparisons(binary, root / "stateful-broken", broken=True)
    await budget(binary, root / "clean")
    await budget(binary, root / "unavailable", unavailable=True)
    await budget(binary, root / "required-review", contradicts=True)
    await budget(binary, root / "required-review-legacy", contradicts=True, wire_reservation=False)
    await registry_control(binary, root / "registry")
    print(
        "Intent, stateful comparisons, verified draft commit, pending draft, pre-forward settlement, policy adoption and rollback passed locally."
    )


async def registry_control(binary, root):
    """Exercise operator transactions with a synthetic eligibility decision in a private home."""
    import product_learning as learning
    from product_trial import digest

    root.mkdir()
    source = root / "source"
    source.mkdir()
    (source / "note.txt").write_text("Check current project evidence.", encoding="utf8")
    policy = root / "proposal.md"
    policy.write_text(
        "Cite the current project source and a measured result for each disputed behavioral claim.",
        encoding="utf8",
    )
    config_dir = root / "inspect"
    config_dir.mkdir()
    versions = await frozen.policy_versions(
        binary, config_dir, source, "http://127.0.0.1:9/v1", policy
    )
    env, _ = await ordinary_project(
        binary,
        root,
        source,
        rollout={
            "new_sessions": "baseline",
            "versions": {"baseline": versions["baseline"]},
        },
    )
    profile = next((root / "operator" / ".focus-agent-profiles").glob("*.json"))
    plan = {"binary_sha256": digest(binary), "test_only": True}
    write_json(root / "design.json", plan)
    write_json(root / "versions.json", versions)
    write_json(root / "incidents.json", [])

    def decision(eligible):
        write_json(
            root / "summary.json",
            {
                "policy_versions": versions,
                "policy_sha256": digest(policy),
                "migration": {"passed": eligible},
                "candidate_quality_gate": eligible,
                "comparable_metering": True,
                "all_planned_runs": True,
                "adoption": "operator_review_required"
                if eligible
                else "retain_baseline",
            },
        )
        h = digest(root / "summary.json")
        learning.stage(
            root, "operator_review" if eligible else "retained", decision_sha256=h
        )
        return h

    old = digest(profile)
    no = decision(False)
    try:
        await learning.select_policy(binary, root, profile, old, approval=no)
    except ValueError:
        pass
    else:
        raise AssertionError("ineligible policy was adopted")
    assert digest(profile) == old
    approved = decision(True)
    with local_model(
        {"repair": ([("fs_read", {"path": "note.txt"})], "I checked note.txt.")}
    ) as (model, url):

        async def session(name, sub, task=None):
            path = root / sub
            path.mkdir()
            model.update(mode="repair", round=0)
            return await native_turn(
                binary,
                path,
                source,
                None,
                "local",
                name,
                "Read note.txt and report its instructions.",
                lambda n, a: n == "fs.read",
                expected_task=task,
                continued=task is not None,
                process_env={**env, **provider_environment(url, "local")},
                timeout=80,
            )

        first = await session("old", "first")
        receipt = await learning.select_policy(
            binary, root, profile, old, approval=approved
        )
        assert (
            await learning.select_policy(binary, root, profile, old, approval=approved)
        ) == receipt
        new = await session("new", "adopted")
        restored = await session("old", "old-reopened", first["task_id"])
        await learning.select_policy(
            binary, root, profile, digest(profile), approval=approved, rollback=True
        )
        again = await session("new", "new-reopened", new["task_id"])
    assert [
        t["ready"]["system_policy_sha256"] for t in (first, new, restored, again)
    ] == [
        versions[k]["sha256"]
        for k in ("baseline", "candidate", "baseline", "candidate")
    ]
    assert (await inspect(binary, source, None, "--check-settings", process_env=env))[
        "system_policy_sha256"
    ] == versions["baseline"]["sha256"]


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, required=True)
    parser.add_argument("--out", type=Path)
    args = parser.parse_args()
    binary = args.binary.resolve(strict=True)
    if args.out:
        args.out.mkdir()
        asyncio.run(run(binary, args.out.resolve()))
    else:
        with TemporaryDirectory(prefix="ca-cl-", dir=long_path_temp_root()) as temp:
            asyncio.run(run(binary, Path(temp)))
