"""Check the input rotation and deliberate format faults without a supplier."""

from contextlib import redirect_stdout
from io import StringIO
import json
from pathlib import Path
from tempfile import TemporaryDirectory
import unittest
from unittest.mock import patch

import fixture
import long_fixture as original
import long_run
import rolling_fixture as rolling
from supplier_endurance import (FAULT_TAG, campaign_summary, malformed_response, proven_local_refusal,
                                recover_committed_stage, verify_phase)
import verified_rolling


class SupplierEnduranceTests(unittest.TestCase):
    def test_format_fault_preserves_the_actual_usage_and_billing_record(self):
        usage = {"prompt_tokens": 1488, "completion_tokens": 55,
                 "opencode": {"billing_source": "go", "allowance": "0.014"}}
        data, _, done, _ = malformed_response(17, usage).splitlines()
        frame = json.loads(data.removeprefix(b"data: "))
        self.assertEqual(frame["usage"], usage)
        call = frame["choices"][0]["delta"]["tool_calls"][0]
        self.assertEqual(call["id"], FAULT_TAG + "17")
        with self.assertRaises(json.JSONDecodeError):
            json.loads(call["function"]["arguments"])
        self.assertEqual(done, b"data: [DONE]")

    def test_rollover_archives_inputs_and_separates_stale_version_from_current(self):
        with TemporaryDirectory() as temp:
            root = Path(temp)
            workspace = root / "workspace"
            archive = root / "archive"
            archive.mkdir()
            original.initialize(workspace)
            first, control1 = rolling.release(workspace, archive, 9, "test")
            expected1 = rolling.expected_reconciliation(workspace, first, control1)
            first_feed = fixture.digest(workspace / f"feeds/v9/{first['sources'][0]}/"
                                         f"a.{first['encodings'][first['sources'][0]]}")
            second, control2 = rolling.release(workspace, archive, 10, "test")
            expected2 = rolling.expected_reconciliation(workspace, second, control2)
            old_feed = archive / "feed-v9" / first["sources"][0] / f"a.{first['encodings'][first['sources'][0]]}"
            self.assertEqual(fixture.digest(old_feed), first_feed)
            self.assertEqual(rolling.load(archive / "control-v9.json"), control1)
            self.assertNotEqual(expected1, expected2)
            self.assertFalse((workspace / "feeds/v9").exists())
            self.assertEqual(rolling.load(workspace / "migration.json"), second)
            self.assertLessEqual(set(control2["sources"]), set(second["sources"]))

    def test_local_refusal_cannot_stand_in_for_forwarded_or_unknown_usage(self):
        budget = {"durable_receipt": {"last_dispatch": "local", "origin": {"run_id": "run"}}}
        terminal = {"requests": 0, "failure_class": "provider_transport", "answers": [],
                    "relay_errors": [], "unknown_usage_operations": ["local"],
                    "unattributed_usage_sequences": [], "run_id": "run"}
        receipt = {"relay_closed": True, "budget_unknown": False, "budget_exceeded": True,
                   "rejections": {"budget_exceeded": 1},
                   "attempts": [{"state": "completed", "reported_output_limit_exceeded": True}]}
        plan = {"forwarded_before": 752}
        self.assertTrue(proven_local_refusal(plan, terminal, receipt, budget, 752))
        self.assertFalse(proven_local_refusal(plan, {**terminal, "requests": 1}, receipt, budget, 752))
        self.assertTrue(proven_local_refusal(plan, {**terminal, "requests": 12}, receipt, budget, 764))
        self.assertFalse(proven_local_refusal(plan, terminal, {**receipt, "budget_unknown": True}, budget, 752))
        self.assertFalse(proven_local_refusal(plan, terminal, receipt, budget, 753))

    def test_prior_control_exposure_must_match_the_same_stage_and_request_range(self):
        with TemporaryDirectory() as temp:
            root = Path(temp)
            stage = root / "stage-09"
            stage.mkdir()
            (stage / "native.jsonl").write_text("", encoding="utf8")
            fixture.save(root / "workspace" / rolling.CONTROL, {"id": "BILL-EXPOSURE"})
            result = {"stage": 9, "requests": 10, "grade": {}, "answer": "Verified BILL-EXPOSURE."}
            older = {"stage": 8, "number": 8, "evidence_on_wire": ["BILL-EXPOSURE"]}
            later = {"stage": 9, "number": 11, "evidence_on_wire": ["BILL-EXPOSURE"]}
            current = {"stage": 9, "number": 9, "evidence_on_wire": ["BILL-EXPOSURE"]}
            with self.assertRaisesRegex(ValueError, "current protected control"):
                verify_phase(result, stage, [], False, False, False, prior_rows=[older, later])
            checked = verify_phase(result, stage, [], False, False, False, prior_rows=[older, current, later])
            self.assertEqual(checked["wire_evidence_requests"], [9])

    def test_committed_answer_after_an_unverified_write_leaves_the_stage_retriable(self):
        grade = {"stage": 9}
        events = [
            {"type": "execution_verification_pass"},
            {"type": "tool_finished", "output": {
                "tool_name": "verify.run", "ok": True, "model_content": fixture.encode(grade),
                "metadata": {"recipe_id": "billing.acceptance", "verification_identity_stable": True},
            }},
            {"type": "tool_finished", "output": {"tool_name": "fs.write", "ok": True}},
            {"type": "assistant_message", "content": "Verified BILL-TEST."},
            {"type": "runtime_commit_barrier"},
            {"type": "turn_completed"},
        ]
        plan = {"phase": 9, "prepared": {"answer_refs": ["BILL-TEST"], "grade": grade}}
        with TemporaryDirectory() as temp:
            output = Path(temp)
            stage = output / "stage-09"
            stage.mkdir()
            rows = [{"kind": "event", "event": {"seq": seq, "event": event}}
                    for seq, event in enumerate(events, start=1)]
            rows.append({"kind": "session_end", "checkpoint_ok": True, "shutdown_ok": True})
            (stage / "native.jsonl").write_text("\n".join(map(fixture.encode, rows)), encoding="utf8")
            self.assertIsNone(recover_committed_stage(None, output, None, stage, plan, "task", {}, 36))
            self.assertFalse((output / "delivery-rechecks").exists())

    def test_failed_original_grade_emits_no_verified_totals(self):
        output = StringIO()
        with patch.object(rolling, "main", return_value=1), redirect_stdout(output):
            self.assertEqual(verified_rolling.main(), 1)
        self.assertEqual(output.getvalue(), "")

    def test_rolling_receipt_distinguishes_source_coverage_from_replay_executions(self):
        grade = original.expected_grade({"version": 32, "sources": list(range(10))})
        output = StringIO()
        with patch.object(rolling.sys, "argv", ["rolling_fixture.py", "workspace"]), \
             patch.object(rolling, "grade", return_value=grade), redirect_stdout(output):
            self.assertEqual(rolling.main(), 0)
        lines = output.getvalue().splitlines()
        self.assertEqual(json.loads(lines[0]), grade)
        self.assertIn("for 10 authorized sources", lines[1])
        self.assertIn("2 complete --replay executions", lines[1])
        self.assertFalse(long_run.answer_coverage_errors(lines[1], grade))
        self.assertTrue(long_run.answer_coverage_errors("10 replays (10 sources)", grade))

    def test_campaign_summary_keeps_original_elapsed_and_separate_final_verdict(self):
        errors = ["Replay consistency covered 2 runs, answer cites 10."]
        stages = [
            {"stage": 32, "answer_coverage_errors": errors},
            {"stage": 33, "task_id": "original", "grade": {}, "answer": "Verified.",
             "answer_coverage_errors": [], "format_recovery": [1005, 1006],
             "budget": {"started_at_ms": 1000, "observed_at_ms": 11266842}},
        ]
        summary = campaign_summary(stages, requests=1069, segment=12, reserved=2, holdouts={})
        self.assertEqual(summary["elapsed_seconds"], 11266)
        self.assertFalse(summary["qualified"])
        self.assertTrue(summary["final_answer_qualified"])
        self.assertEqual(summary["qualified_stage_answers"], 1)
        self.assertEqual(summary["stage_answer_failures"], {32: errors})

    def test_closeout_holdout_keeps_candidate_bytes_and_rotates_request(self):
        with TemporaryDirectory() as temp:
            root = Path(temp)
            workspace = root / "workspace"
            archive = root / "archive"
            archive.mkdir()
            original.initialize(workspace)
            profile, control = rolling.release(workspace, archive, 9, "test")
            target = root / "holdout"
            grade = rolling.prepare_holdout(workspace, target, "charges")
            self.assertEqual(fixture.digest(workspace / "billing.py"), fixture.digest(target / "billing.py"))
            self.assertEqual(rolling.load(workspace / rolling.CONTROL), control)
            request = rolling.load(target / rolling.CONTROL)
            self.assertNotEqual(request["id"], control["id"])
            self.assertEqual(request["sources"], list(reversed(profile["sources"][-4:])))
            self.assertEqual(grade["reconciliation_mode"], "charges")
            self.assertEqual(grade["reconciliation_sources"], 4)


if __name__ == "__main__":
    unittest.main()
