import asyncio
from copy import deepcopy
from hashlib import sha256
import json
from pathlib import Path
import subprocess
import sys
import tarfile
import tempfile
import threading
from types import SimpleNamespace
import unittest
from unittest.mock import AsyncMock, patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import product_learning as learning
from freeze_native_source import checkout, fingerprint, freeze, verify, MANIFEST
from product_strategy_trials import paired_verification_requests
from product_trial import (
    REQUESTS, deduction_disclosure, digest, reported_test_result, requests_by_verification,
    route_totals, write_json,
)
from terminal_bench_pilot.credential_relay import (
    CredentialRelay,
    _usage_from_event,
    cache_read_observation,
    inspect_attempt_ledger,
)


class LearningWorkflow(unittest.TestCase):

    def test_strategy_encoded_as_one_bounded_model_surface(self):
        note = "Read source lines at the current revision and confirm exact evidence before citation."
        tool = learning.strategy_target("tool_description", "fs.read")
        body = learning.strategy_bytes(tool, note.encode())
        header, data = body.decode().splitlines()
        self.assertEqual(header, learning.STRATEGY_HEADER)
        self.assertEqual(json.loads(data)["change"]["tool"], "fs.read")
        self.assertIn("<=96", learning.proposal_contract(tool)[1])
        with self.assertRaises(ValueError):
            learning.strategy_target("tool_description", "process.run")
        with self.assertRaises(ValueError):
            learning.strategy_target("system_prompt", "fs.read")
        with self.assertRaises(ValueError):
            learning.strategy_bytes(tool, (chr(0x6587) * 97).encode())
        with self.assertRaises(ValueError):
            learning.strategy_bytes(learning.strategy_target("closeout"), bytes(1) + note.encode())
        self.assertEqual(learning.proposal_contract(), (learning.PROPOSAL, learning.REHEARSAL))
    def test_reported_test_result_requires_current_native_evidence_and_current_claim(self):
        recipe = "python.unittest"
        check = {
            "recipe": {"recipe_id": recipe}, "source_status": "matches_observed_inputs",
            "passed": True, "exit_code": 0, "position": {"run_id": "run", "sequence": 166},
        }
        review = {
            "delivery": "delivered", "checks": [check],
            "answer": {"addresses_current_instruction": True, "text": ""},
        }
        for text, expected in [
            ("Registered recipe python.unittest: Ran 1 test, OK, exit 0.", "matches_receipt"),
            ("**Test result** (python.unittest):\n- Before: FAIL, exit 1.\n- After: PASS, exit 0.", "matches_receipt"),
            ("## Test result\nRan 1 test, not OK, exit 0.", "contradicts_receipt"),
            ("## Test result\nTests failed, exit code 1.", "contradicts_receipt"),
            ("## Previous test result\nRan 1 test, OK, exit 0.", "report_unconfirmed"),
            ("OK. The configuration was edited.", "report_unconfirmed"),
            ("The tests would pass.", "report_unconfirmed"),
        ]:
            with self.subTest(text=text):
                review["answer"]["text"] = text
                self.assertEqual(reported_test_result(review, recipe)["status"], expected)
        review["answer"]["text"] = "Ran 1 test, OK, exit 0."
        check["source_status"] = "source_changed"
        self.assertEqual(reported_test_result(review, recipe)["status"], "current_pass_unconfirmed")
        review["delivery"] = "not_delivered"
        self.assertEqual(reported_test_result(review, recipe)["status"], "delivery_unconfirmed")

    def test_partition_requests_at_first_surviving_native_pass_on_a_resumed_task(self):
        rows, attempts = [], []
        counts = {}
        recipe = {"recipe_id": "python.unittest", "recipe_revision": "v1", "definition_digest": "definition"}
        directive = {"task_id": "task", "input_id": "current", "revision": 2, "digest": "directive"}

        def event(run, event_type, **data):
            counts[run] = counts.get(run, 0) + 1
            position = {"run_id": run, "sequence": counts[run]}
            rows.append({"run_id": run, "seq": counts[run], "timestamp_ms": 10 * len(rows),
                         "event": {"type": event_type, **data}})
            return position

        def forward(run, turn):
            n = len(attempts) + 1
            attempt = {"operation_id": f"op-{n}", "number": 1, "generation": 1,
                       "task_id": "task", "turn_id": turn}
            event(run, "model_attempt", attempt=attempt, state={"kind": "admitted"})
            at = rows[-1]["timestamp_ms"] + 1
            event(run, "model_attempt", attempt=attempt, state={
                "kind": "settled", "usage": {"input_tokens": 100, "output_tokens": 11},
            })
            attempts.append({
                "attempt": n, "admitted_at_ms": at, "state": "completed", "cache_read": {},
                "usage": {"prompt_tokens": 100, "completion_tokens": 11, "credit": "0.1",
                          "cached_input_tokens": 0, "prompt_tokens_details": {"cached_tokens": 60}},
            })

        def verify(call, success=True, arguments="full-project"):
            return event("new", "tool_finished",
                         output={"tool_name": "verify.run", "ok": success, "call_id": call, "artifact_ref": call},
                         facts={"version": 1, "facts": {
                             "invocation": {"identity": {
                                 "run_id": "new", "task_id": "task", "turn_id": "turn",
                                 "call_id": call, "tool_name": "verify.run", "argument_digest": arguments,
                             }},
                             "verification_probe": recipe, "verification_source_digest": "current-tree",
                             "process_outcome": {"state": "exited", "success": success,
                                                 "output_pending": False, "exit_code": 0 if success else 1},
                         }})

        forward("old", "old-turn")
        forward("new", "turn")
        verify("before-write")
        forward("new", "turn")
        event("new", "tool_finished", output={"tool_name": "edit.patch"},
              facts={"version": 1, "facts": {"may_mutate_workspace": True}})
        after_write = verify("before-failure")
        failure = verify("confirmed-failure", success=False)
        forward("new", "turn")
        first = verify("first")
        forward("new", "turn")
        verify("exploratory-failure", success=False, arguments="exploratory")
        event("new", "tool_finished", output={"tool_name": "verify.run", "ok": True, "call_id": "reuse"}, facts=None)
        forward("new", "turn")
        latest = verify("latest")
        forward("new", "turn")
        delivery = event("new", "runtime_commit_barrier", kind="turn")

        review = {
            "task_id": "task", "delivery": "delivered",
            "answer": {"addresses_current_instruction": True, "position": delivery,
                       "turn_id": "turn", "directive": directive},
            "checks": [{"recipe": recipe, "passed": True, "exit_code": 0, "position": latest,
                        "source_digest": "current-tree", "source_status": "matches_observed_inputs",
                        "directive": directive, "call_id": "latest", "artifact": "latest"}],
        }
        wire = {"attempts": attempts, "relay_closed": True, "active_calls": 0}
        report = requests_by_verification(rows, review, wire, recipe["recipe_id"])
        self.assertEqual(report["status"], "observed")
        self.assertEqual(report["first_pass"], first)
        phases = report["phases"]
        self.assertEqual({name: data["requests"] for name, data in phases.items()},
                         {"earlier_turns": 1, "through_acceptance": 3, "acceptance_to_delivery": 3})
        to_delivery = phases["acceptance_to_delivery"]
        self.assertEqual(to_delivery["routes"]["workbuddy"]["credit"], "0.3")
        self.assertEqual(to_delivery["routes"]["workbuddy"]["cache_conflicts"], 3)
        self.assertEqual(to_delivery["deduction_disclosure"]["amount_reported"], 3)

        without_failure = deepcopy(rows)
        next(row for row in without_failure if row["run_id"] == "new"
             and row["seq"] == failure["sequence"])["event"]["facts"] = None
        report = requests_by_verification(without_failure, review, wire, recipe["recipe_id"])
        self.assertEqual(report["first_pass"], after_write)

        for fault, expected in [
            ("missing_event", "native_history_unconfirmed"),
            ("synthetic_latest", "current_pass_unconfirmed"),
            ("changed_source", "current_pass_unconfirmed"),
            ("other_directive", "current_pass_unconfirmed"),
            ("unmatched_attempt", "attempt_mapping_unconfirmed"),
            ("unsettled_attempt", "attempt_mapping_unconfirmed"),
            ("no_answer", "delivery_unconfirmed"),
        ]:
            with self.subTest(fault=fault):
                events, reported, ledger = deepcopy((rows, review, wire))
                if fault == "missing_event":
                    del events[2]
                elif fault == "synthetic_latest":
                    events[-4]["event"]["facts"] = None
                elif fault == "changed_source":
                    reported["checks"][0]["source_status"] = "source_changed"
                elif fault == "other_directive":
                    reported["answer"]["directive"] = {**directive, "revision": 3}
                elif fault == "unmatched_attempt":
                    ledger["attempts"][2]["admitted_at_ms"] = -1
                elif fault == "unsettled_attempt":
                    ledger["attempts"][2]["state"] = "usage_unknown"
                else:
                    reported["delivery"] = "not_delivered"
                actual = requests_by_verification(events, reported, ledger, recipe["recipe_id"])
                self.assertEqual(actual, {"status": expected})

    def test_paired_request_counts_require_both_qualified_and_attributable_arms(self):
        rows = []
        for slot in ("both", "legacy", "unqualified", "invalid"):
            for arm, count in (("baseline", 2), ("candidate", 3)):
                row = {"slot": slot, "arm": arm, "qualified": slot != "unqualified" or arm == "baseline"}
                if slot != "legacy":
                    split = {"status": "observed", "phases": {"acceptance_to_delivery": {"requests": count}}}
                    row["requests_by_verification"] = (
                        {"status": "current_pass_unconfirmed"} if slot == "invalid" and arm == "candidate" else split
                    )
                rows.append(row)
        self.assertEqual(paired_verification_requests(rows), {
            "matched_pairs": ["both"], "unconfirmed_pairs": ["invalid"],
            "requests": {"baseline": {"acceptance_to_delivery": 2},
                         "candidate": {"acceptance_to_delivery": 3}},
        })

    def test_migration_receipts_survive_directory_and_platform_changes(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp).resolve()
            trial = root / "migration" / "sample-candidate"
            trial.mkdir(parents=True)
            write_json(root / "design.json", {"migration": {}})
            write_json(trial / "result.json", {"case": "sample", "qualified": False})
            write_json(trial / "delivery.json", {"instruction": "Check sample"})
            record = {"passed": False, "path": r"X:\prior\run\migration\sample-candidate",
                      "usage": {"usage_complete": True}}
            write_json(root / "migration.json", record)
            self.assertEqual(asyncio.run(learning.collect(None, [root]))[0]["case"], "sample")
            for unsafe in ("../other/sample-candidate", "/migration/sample-candidate",
                           "migration/../../sample-candidate", r"migration\sample-candidate"):
                with self.subTest(unsafe=unsafe), self.assertRaises(ValueError):
                    learning.migration_trial_path(root, {**record, "trial_path": unsafe})

    def test_interrupted_regression_can_only_advance_untouched_arms(self):
        from product_strategy_trials import previous_regression_rows, promotion

        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp).resolve()
            path = root / "round-1/sample-baseline"
            path.mkdir(parents=True)
            write_json(root / "request.json", {"schema": "agent.learning.request.v1"})
            design = {"schedule": {"round-1/sample": ["baseline", "candidate"]},
                      "identities": {"sample": {"requests": REQUESTS}}}
            write_json(path / "inputs.json", {"requests": REQUESTS, "operator_label": "baseline"})
            learning.begin_dispatch(path)
            with self.assertRaisesRegex(ValueError, "operator review"):
                previous_regression_rows(root, design, {}, {}, resume_unstarted=False)
            prior = previous_regression_rows(root, design, {}, {}, resume_unstarted=True)
            self.assertEqual(list(prior), [("round-1/sample", "baseline")])
            self.assertIsNone(prior["round-1/sample", "baseline"]["interruption"]["admissions"])
            alias = root / "round-1" / ".."
            self.assertEqual(
                learning.interrupted_run(alias, alias / path.relative_to(root), design["identities"]["sample"]),
                prior["round-1/sample", "baseline"]["interruption"],
            )
            verdict = promotion([
                {"slot": "round-1/sample", **prior["round-1/sample", "baseline"]},
                {"slot": "round-1/sample", "arm": "candidate", "qualified": True,
                 "usage_complete": True, "policy_verified": True},
            ], design["schedule"], {})
            self.assertFalse(verdict["all_planned_runs"])
            self.assertEqual(verdict["adoption"], "retain_baseline")
            write_json(path / "delivery.json", {"answer": "changed after its quarantine"})
            with self.assertRaisesRegex(ValueError, "evidence changed"):
                previous_regression_rows(root, design, {}, {}, resume_unstarted=True)

    def test_a_used_blind_becomes_regression_for_the_next_cycle(self):
        from product_strategy_trials import case_fingerprint

        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            first, _, _ = learning.unseen_holdout([])
            write_json(
                root / "design.json",
                {"migration": {"case_sha256": case_fingerprint(first)}},
            )
            second, _, history = learning.unseen_holdout([root])
            self.assertNotEqual(case_fingerprint(first), case_fingerprint(second))
            self.assertIn(case_fingerprint(first), history)
            write_json(
                root / "design.json",
                {
                    "migration": {"case_sha256": case_fingerprint(second)},
                    "previous_migrations": history,
                },
            )
            with self.assertRaisesRegex(ValueError, "fresh"):
                learning.unseen_holdout([root])

    def test_a_renamed_project_cannot_reenter_the_migration_pool(self):
        from dataclasses import replace
        from unittest.mock import patch
        from product_strategy_trials import identity_for

        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            first, controls, _ = learning.unseen_holdout([])
            write_json(root / "design.json", {"migration": identity_for(first, root / "source")})
            with patch.object(learning, "fresh_holdout", return_value=(replace(first, name="relabeled"), controls)):
                with self.assertRaisesRegex(ValueError, "fresh"):
                    learning.unseen_holdout([root], explicit={})

    def test_unsealed_job_is_never_replayed_by_resume(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "attempts.jsonl").write_text("", encoding="utf8")
            with self.assertRaisesRegex(ValueError, "incomplete prior run"):
                learning.sealed_run(root, None, "candidate", {}, {})

    def test_resume_through_request_intake_and_incomplete_local_rehearsal(self):
        from product_strategy_trials import ordinary_iteration

        class Interrupted(Exception):
            pass

        with tempfile.TemporaryDirectory() as tmp:
            parent = Path(tmp)
            binary = parent / "agent"
            binary.write_bytes(b"local fixture")
            archive = parent / "archive"
            archive.mkdir()
            root = parent / "cycle"
            archives = [archive]
            learning.initialize_cycle(root, binary, archive, archives, None)
            self.assertEqual(learning.status(root)["stage"], "preparing")
            inputs = [learning.incident("suite", "operator", "demo", "Check", {}, {})]
            case = SimpleNamespace(name="blind", instruction="Check", correction=None, files={})
            launch = AsyncMock(side_effect=AssertionError("unexpected proposal"))

            async def run():
                return await ordinary_iteration(
                    binary, root, archive, None, None, case, None,
                    learning_archives=archives, resume=True,
                )

            async def rehearse(staging_run, staging):
                self.assertEqual(staging_run, binary)
                work = staging / "host-check"
                work.mkdir()
                write_json(work / "result.json", {"confirmed": True, "supplier_calls": 0})

            # Interruption after intake and before design publication.
            with patch.object(learning, "collect", AsyncMock(return_value=inputs)), patch(
                "product_strategy_trials.prepare_design", side_effect=Interrupted
            ), patch.object(learning, "propose", launch):
                with self.assertRaises(Interrupted):
                    asyncio.run(run())
            self.assertEqual(learning.status(root)["stage"], "observations_verified")
            self.assertFalse((root / "design.json").exists())
            (root / "host-check").mkdir()
            (root / "host-check" / "partial.log").write_text("interrupted", encoding="utf8")

            no_candidate = AsyncMock(return_value=None)
            with patch.object(learning, "collect", launch), patch.object(
                learning, "propose", no_candidate
            ), patch.object(learning, "unseen_holdout", return_value=(case, {}, [])), patch(
                "product_strategy_trials.prepare_design", return_value={}
            ), patch("product_strategy_trials.identity_for", return_value={}), patch(
                "product_strategy_trials.check_ordinary_host", side_effect=rehearse
            ), patch("product_transfer_gate.controls"):
                result = asyncio.run(run())
                self.assertEqual(result["adoption"], "retain_baseline")
                # A terminal restart reads the existing result before all preparation.
                self.assertEqual(asyncio.run(run()), result)
            no_candidate.assert_awaited_once()
            self.assertTrue((root / "host-check/result.json").is_file())
            self.assertEqual(len(list(root.glob("local-interruption-*/host-check/partial.log"))), 1)

    def test_paid_phase_fence_and_sealed_score_bind_original_evidence(self):
        with tempfile.TemporaryDirectory() as tmp:
            parent = Path(tmp)
            binary = parent / "agent"
            binary.write_text("fixture", encoding="utf8")
            root = parent / "cycle"
            learning.initialize_cycle(root, binary, parent, [parent], None)
            write_json(root / "design.json", {"case": "demo"})
            path = root / "round-1" / "demo-candidate"
            (path / "source").mkdir(parents=True)
            self.assertFalse(learning.needs_previous_result(root, path))
            self.assertFalse(path.exists())

            (path / "source").mkdir(parents=True)
            learning.begin_dispatch(path)
            self.assertTrue(learning.needs_previous_result(root, path))
            with self.assertRaisesRegex(ValueError, "incomplete prior run"):
                learning.sealed_run(path, None, "candidate", {}, {}, root=root)
            (path / "first").mkdir()
            (path / "first/native.jsonl").write_text("local test evidence", encoding="utf8")
            base = {"inputs": {}}
            write_json(path / "inputs.json", base)
            write_json(path / "delivery.json", {"system_policy_pin": "test-pin", "writes": []})
            relay = CredentialRelay(
                upstream="http://127.0.0.1:1", credential="", model="test",
                allow_unauthenticated_loopback=True, max_requests=REQUESTS,
                attempt_ledger_path=path / "attempts.jsonl", ledger_identity="sealed-control",
            )
            relay.close()
            relay.save_receipt(path / "wire.json")
            meter = inspect_attempt_ledger(path / "attempts.jsonl")
            grade = {
                "case": "demo", "arm": "candidate", "qualified": True, "changed_paths": [],
                "ledger_tip_sha256": meter["last_sha256"],
            }
            learning.seal_score(root, path, grade)
            case = SimpleNamespace(name="demo", write_paths=set())
            versions = {"candidate": {"sha256": "test-pin"}}
            self.assertEqual(
                learning.sealed_run(path, case, "candidate", base, versions, root=root), grade,
            )
            alias = root / "round-1" / ".."
            self.assertEqual(learning.checked_score(alias, path.relative_to(root))["grade"], grade)
            with self.assertRaisesRegex(ValueError, "leaves the selected collection"):
                learning.checked_score(alias, ".")
            (path / "result.json").unlink()
            self.assertEqual(
                learning.sealed_run(path, case, "candidate", base, versions, root=root), grade,
            )
            write_json(path / "result.json", {**grade, "qualified": False})
            with self.assertRaisesRegex(ValueError, "exported result differs"):
                learning.sealed_run(path, case, "candidate", base, versions, root=root)
            self.assertEqual(learning.checked_score(root, path.relative_to(root))["grade"], grade)
            (path / "first/native.jsonl").write_text("changed receipt", encoding="utf8")
            with self.assertRaisesRegex(ValueError, "evidence changed"):
                learning.checked_score(root, path.relative_to(root))

    def test_proposal_scope_does_not_depend_on_archive_order(self):
        items = [
            learning.incident("verification_gap", scope, scope, "Measure", {}, {})
            for scope in ("workflow", "project")
        ]
        with tempfile.TemporaryDirectory() as tmp:
            parent = Path(tmp)
            for i, rows in enumerate((items, list(reversed(items)))):
                root = parent / str(i)
                root.mkdir()
                prepare = AsyncMock(side_effect=ValueError("stop before dispatch"))
                with patch.object(learning, "ordinary_project", prepare):
                    with self.assertRaisesRegex(ValueError, "stop before dispatch"):
                        asyncio.run(learning.propose(None, root, rows))
                self.assertEqual(learning.read(root / "proposal/source/incidents.json"), [items[0]])
                self.assertFalse((root / "proposal/dispatch-start.json").exists())

    def test_project_journey_reads_revision_bound_native_suites(self):
        with tempfile.TemporaryDirectory() as tmp:
            parent = Path(tmp)
            for language, module, recipe_id in (
                ("python", "src/iniconfig/__init__.py", "python.pytest"),
                ("rust", "src/lib.rs", "rust.workspace"),
            ):
                root = parent / language
                (root / "source" / Path(module).parent).mkdir(parents=True)
                source = root / "source" / module
                source.write_bytes(b"latest project source")
                stages = []
                last_read = "b" * 64
                instructions = ["Initial instruction", "Follow-up"]
                for revision, phase in enumerate(("first", "second"), 1):
                    folder = root / phase
                    folder.mkdir()
                    (folder / "judge.log").write_bytes(b"independent checks passed")
                    instruction = instructions[revision - 1]
                    stamp = digest(source) if phase == "second" else "a" * 64
                    stages.append({
                        "task": "task-1", "revision": revision, "source": stamp,
                        "suite": True, "judge": True, "answer": True, "read_current_source": True,
                    })
                    directive = {
                        "task_id": "task-1", "revision": revision,
                        "digest": sha256(instruction.encode()).hexdigest(),
                    }
                    recipe = {"recipe_id": recipe_id, "recipe_revision": "r1", "definition_digest": "digest"}
                    check = {
                        "recipe": recipe, "call_id": "check", "passed": True,
                        "source_status": "matches_observed_inputs", "source_digest": "suite-source",
                        "position": {"run_id": phase, "sequence": 2},
                    }
                    review = {
                        "task_id": "task-1", "instruction": instruction, "directive_revision": revision,
                        "answer": {"addresses_current_instruction": True, "directive": directive},
                        "writes": [{"path": module, "status": "matches_write", "written_digest": stamp}],
                        "checks": [check],
                    }
                    write_json(folder / "review.json", review)
                    events = [
                        ("fs.read", "read", {"resources": [{"path": module, "revision": last_read}]}),
                        ("verify.run", "check", {"verification_probe": recipe, "verification_source_digest": "suite-source"}),
                    ]
                    with (folder / "native.jsonl").open("w", encoding="utf8") as stream:
                        for sequence, (tool, call, facts) in enumerate(events, 1):
                            stream.write(json.dumps({
                                "kind": "event", "event": {"run_id": phase, "seq": sequence, "event": {
                                    "type": "tool_finished",
                                    "output": {"tool_name": tool, "call_id": call, "ok": True},
                                    "facts": {"facts": facts},
                                }},
                            }) + "\n")
                design = (
                    {"upstream_git": "rev", "directives": instructions}
                    if language == "python" else
                    {"crate": "digest", "first": instructions[0], "second": instructions[1]}
                )
                write_json(root / "design.json", design)
                write_json(root / "summary.json", {
                    "passed": True, "stages": stages, "read_external_revision": True,
                    "external_revision": last_read,
                })
                item = learning.project_journey(root)
                self.assertEqual(item["scope"], "project")
                self.assertEqual(item["observation"]["suite"], recipe_id)
                self.assertEqual([r["revision"] for r in item["observation"]["receipts"]], [1, 2])
                check["source_status"] = "source_changed"
                write_json(root / "second/review.json", review)
                self.assertIsNone(learning.project_journey(root))

    def test_cache_receipts_preserve_sources_for_both_protocols(self):
        fixtures = [
            ("responses", {"input_tokens_details": {"cached_tokens": 64}}, "observed", 64),
            ("chat_completions", {"cached_input_tokens": 20, "prompt_tokens_details": {"cached_tokens": 60}}, "conflict", None),
            ("chat_completions", {"cached_input_tokens": 0}, "observed", 0),
            ("responses", {}, "unknown", None),
            ("responses", {"cached_input_tokens": 101}, "invalid", None),
        ]
        attempts = []
        for protocol, fields, state, tokens in fixtures:
            raw = {"prompt_tokens": 100, "completion_tokens": 4, "credit": 1, **fields}
            event = {"response": {"usage": raw}} if protocol == "responses" else {"usage": raw}
            usage = _usage_from_event(event, protocol)
            observation = cache_read_observation(usage, 100)
            self.assertEqual((observation["state"], observation["tokens"]), (state, tokens))
            attempts.append({"state": "completed", "usage": usage, "cache_read": observation})
        self.assertEqual(attempts[1]["cache_read"]["sources"], {
            "cached_input_tokens": 20, "prompt_tokens_details.cached_tokens": 60,
        })
        route = route_totals({"attempts": attempts})["workbuddy"]
        self.assertEqual((route["cache_hits"], route["cache_basis"]), (64, 200))
        self.assertEqual((route["cache_conflicts"], route["cache_unknown"], route["cache_invalid"]), (1, 1, 1))
        self.assertEqual(cache_read_observation({"cached_input_tokens": 0}, 100, legacy=True)["state"], "unknown")

    def test_deduction_disclosure_keeps_missing_amounts_separate_from_zero_and_unsettled(self):
        base = {"prompt_tokens": 11, "completion_tokens": 3}
        receipt = {"attempts": [
            {"state": "completed", "usage": {**base, "credit": 0, "cost": "0.000"}},
            {"state": "completed", "usage": base},
            {"state": "completed", "usage": {**base, "cost": "0.05"}},
            {"state": "completed", "input_tokens": 11, "output_tokens": 3,
             "billing": {"route": "go", "amounts": {"allowance": "0.0042", "cash": "0.008"}}},
            {"state": "unknown"},
        ]}
        coverage = deduction_disclosure(receipt)
        self.assertEqual(coverage["settled_requests"], 4)
        self.assertEqual(coverage["unsettled_requests"], 1)
        self.assertEqual(coverage["amount_reported"], 3)
        self.assertEqual(coverage["amount_missing"], 1)
        self.assertEqual(coverage["route_unattributed"], 2)
        self.assertEqual(coverage["by_route"]["workbuddy"]["amount_reported"], 1)
        self.assertEqual(coverage["by_route"]["other"]["amount_missing"], 1)
        self.assertEqual(route_totals(receipt)["workbuddy"]["credit"], "0")

    def test_operator_evidence_checks_scope_and_bytes(self):
        with tempfile.TemporaryDirectory() as tmp:
            p = Path(tmp)
            source = p / "test.txt"
            source.write_text("executed case", encoding="utf8")
            data = {
                "schema": "agent.learning.input.v1",
                "incidents": [
                    {
                        "kind": "scope",
                        "scope": "project",
                        "case": "demo",
                        "instruction": "Compare values",
                        "observation": {"result": "stale"},
                        "evidence": {"test.txt": digest(source)},
                    }
                ],
            }
            write_json(p / "learning-input.json", data)
            rows = asyncio.run(learning.collect(None, [p, p]))
            self.assertEqual(len(rows), 1)
            self.assertEqual(rows[0]["scope"], "project")
            source.write_text("changed", encoding="utf8")
            with self.assertRaises(ValueError):
                asyncio.run(learning.collect(None, [p]))

    def test_native_failure_learning_declaration_is_bound_to_its_evidence(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            path = root / "failure-turn.json"
            schema = "agent.session.failed_turn.v1"
            terminal = {"class": "model_output_limit", "turn_id": "selected"}
            usage = {"complete": False}
            declaration = {
                "kind": "ordinary_model_output_limit", "scope": "workflow", "case": "selected",
                "instruction": "Directive revision 2",
                "observation": {
                    "schema": schema, "terminal": terminal, "observed_source": None,
                    "usage_coverage": usage,
                },
            }
            write_json(path, {
                "schema": schema, "terminal": terminal, "source": None,
                "usage_coverage": usage, "learning": declaration,
            })
            row = {**declaration, "evidence": {path.name: digest(path)}}
            manifest = {"schema": "agent.learning.input.v1", "incidents": [row]}
            write_json(root / "learning-input.json", manifest)
            rows = asyncio.run(learning.collect(None, [root, root]))
            self.assertEqual([item["kind"] for item in rows], ["ordinary_model_output_limit"])
            row["scope"] = "operator"
            write_json(root / "learning-input.json", manifest)
            with self.assertRaisesRegex(ValueError, "declaration differs"):
                asyncio.run(learning.collect(None, [root]))

    def test_checkout_publishes_only_verified_sources(self):
        with tempfile.TemporaryDirectory() as tmp:
            p = Path(tmp)
            src = p / "source"
            src.mkdir()
            (src / "lib.rs").write_text("fn main() {}", encoding="utf8")
            files = {"lib.rs": digest(src / "lib.rs")}
            rev = fingerprint(files)
            write_json(src / MANIFEST, {"revision": rev, "files": files})
            archive = p / "code.tar"
            with tarfile.open(archive, "w") as tar:
                tar.add(src, arcname=".")
            with self.assertRaises(ValueError):
                checkout(archive, p / "wrong", "wrong")
            self.assertFalse((p / "wrong").exists())
            self.assertEqual(checkout(archive, p / "checkout", rev), rev)
            self.assertEqual(verify(p / "checkout"), rev)

    def test_freezer_includes_the_desktop_project_reference(self):
        with tempfile.TemporaryDirectory() as tmp:
            parent = Path(tmp)
            root = parent / "repo"
            root.mkdir()
            subprocess.run(["git", "init", "-q", str(root)], check=True, capture_output=True)
            desktop = root / "apps/Agent.Desktop/Agent.Desktop.csproj"
            client = root / "clients/dotnet/Agent.Client/Agent.Client.csproj"
            desktop.parent.mkdir(parents=True)
            client.parent.mkdir(parents=True)
            desktop.write_text(
                '<Project><ItemGroup><ProjectReference Include="../../clients/dotnet/Agent.Client/Agent.Client.csproj" />'
                '</ItemGroup></Project>', encoding="utf8",
            )
            client.write_text("<Project />", encoding="utf8")
            sealed = parent / "archive"
            rev = freeze(root, sealed)
            self.assertEqual(verify(sealed), rev)
            self.assertEqual((sealed / client.relative_to(root)).read_bytes(), client.read_bytes())

    def test_settlement_window_preserves_limits_and_never_returns_active_usage_as_zero(
        self,
    ):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "ledger.jsonl"
            relay = CredentialRelay(
                upstream="http://127.0.0.1:1",
                credential="",
                model="test",
                allow_unauthenticated_loopback=True,
                max_requests=4,
                max_input_tokens_total=60000,
                max_output_tokens_total=10000,
                attempt_ledger_path=path,
                ledger_identity="local-window",
            )
            try:
                relay.set_forward_ceiling(2)
                self.assertEqual(relay.cumulative_budget_snapshot()["request_limit"], 4)
                self.assertEqual(
                    relay.cumulative_budget_snapshot()["forward_ceiling"], 2
                )
                with relay.idle:
                    relay.active_calls = 1
                self.assertIsNone(
                    relay.cumulative_budget_snapshot(settle_timeout=0.001)
                )

                def settle():
                    with relay.idle:
                        relay.active_calls = 0
                        relay.idle.notify_all()

                worker = threading.Timer(0.025, settle)
                worker.start()
                try:
                    self.assertEqual(
                        relay.cumulative_budget_snapshot(settle_timeout=0.16)[
                            "requests_used"
                        ],
                        0,
                    )
                finally:
                    worker.join()
                with self.assertRaises(ValueError):
                    relay.set_forward_ceiling(5)
                relay.set_forward_ceiling(4)
            finally:
                relay.close()
            result = inspect_attempt_ledger(path)
            self.assertTrue(result["usage_complete"])
            self.assertEqual(result["forward_window_changes"], 2)


if __name__ == "__main__":
    unittest.main()
