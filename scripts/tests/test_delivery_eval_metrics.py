import json
from hashlib import sha256
from pathlib import Path
import sys
from tempfile import TemporaryDirectory, gettempdir
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))

from delivery_eval_metrics import _canonical_path, audit_arm, summarize_pairs


RECIPE = "python.unittest"


class ClosedArm:
    def __init__(self, directory):
        self.directory = directory
        self.state = directory / "state"
        self.attempts = []

    def stage(self, number, counts, *, task="task", truncated=False, structured=False, judge=True,
              answer_text=None):
        run = f"00000000-0000-0000-0000-00000000000{number}"
        turn = f"turn-{number}"
        directory = self.directory / f"stage-{number}"
        directory.mkdir()
        frames = [{"kind": "session_ready", "resumed_from_checkpoint": number == 2,
                   "state_dir": str(self.state), "snapshot": {"run_id": run, "focus_task_id": task}}]
        if number == 1:
            frames.append({"kind": "goal_started", "value": {"task_id": task}})
        else:
            frames.append({"kind": "reply", "id": "correct", "ok": True,
                           "value": {"task_id": task, "status": "applied"}})
        ordinal = 0
        now = number * 1000
        probe = {"recipe_id": RECIPE, "recipe_revision": "1", "definition_digest": "recipe-digest"}
        directive = {"task_id": task, "revision": number}

        def event(type_, **payload):
            nonlocal ordinal, now
            ordinal += 1
            now += 10
            frames.append({"kind": "event", "event": {
                "run_id": run, "seq": ordinal, "timestamp_ms": now, "event": {"type": type_, **payload},
            }})
            return {"run_id": run, "sequence": ordinal}

        def attempt():
            identity = {"task_id": task, "turn_id": turn, "operation_id": f"operation-{ordinal}",
                        "generation": 1, "number": 1}
            event("model_attempt", attempt=identity, state={"kind": "admitted"})
            self.attempts.append({"admitted_at_ms": now + 1, "state": "completed",
                                  "usage": {"prompt_tokens": 12, "completion_tokens": 7}})
            event("model_attempt", attempt=identity, state={
                "kind": "settled", "usage": {"input_tokens": 12, "output_tokens": 7},
            })

        for index, count in enumerate(counts):
            count_label = "test" if count == 1 else "tests"
            body = f"Ran {count} {count_label} in 0.001s\r\n\r\nOK\r\n".encode()
            digest = sha256(body).hexdigest()
            capture = _canonical_path(self.state) / "artifacts" / run / "process"
            capture.mkdir(parents=True, exist_ok=True)
            (capture / digest).write_bytes(body)
            reference = f"artifact://v1/{run}/process/{digest}"
            call = f"check-{index}"
            metadata = {"artifact_bytes": len(body), "artifact_truncated": truncated}
            if structured:
                metadata["runner_evidence"] = {
                    "reported_counts": {"collected": count, "executed": count, "skipped": 0}}
            attempt()
            check = event(
                "tool_finished",
                output={"tool_name": "verify.run", "ok": True, "call_id": call, "artifact_ref": reference,
                        "metadata": metadata},
                facts={"version": 1, "facts": {
                    "verification_probe": probe, "verification_source_digest": "input-digest",
                    "invocation": {"identity": {"run_id": run, "task_id": task, "turn_id": turn,
                                                "tool_name": "verify.run", "call_id": call,
                                                "argument_digest": "full-tests"}},
                    "process_outcome": {"state": "exited", "success": True, "exit_code": 0,
                                        "output_pending": False},
                }},
            )
        attempt()
        delivery = event("runtime_commit_barrier", kind="turn")
        frames.append({"kind": "session_end", "checkpoint_ok": True, "shutdown_ok": True})
        (directory / "native.jsonl").write_text("".join(json.dumps(row) + "\n" for row in frames), encoding="utf8")
        (directory / "review.json").write_text(json.dumps({
            "task_id": task, "delivery": "delivered",
            "answer": {"addresses_current_instruction": True, "position": delivery, "turn_id": turn,
                       "directive": directive,
                       "text": answer_text or f"Updated the project.\n\n**Tests:** `{counts[-1]}` PASS"},
            "checks": [{"recipe": probe, "position": check, "directive": directive, "passed": True, "exit_code": 0,
                        "source_digest": "input-digest", "source_status": "matches_observed_inputs",
                        "call_id": call, "artifact": reference}],
        }), encoding="utf8")
        (directory / "judge.json").write_text(json.dumps({"passed": judge}), encoding="utf8")
        return len(self.attempts)

    def audit(self, cutoffs, *, expected=(2, 3)):
        (self.directory / "attempts.jsonl").touch()
        (self.directory / "wire.json").write_text(json.dumps({
            "relay_closed": True, "active_calls": 0, "attempts": self.attempts,
        }), encoding="utf8")
        with patch("delivery_eval_metrics.audited_usage", return_value={"requests": len(self.attempts)}):
            return audit_arm(self.directory, RECIPE,
                             [self.directory / "stage-1", self.directory / "stage-2"], request_budget=24,
                             phase_ends=cutoffs, expected_test_counts=expected)


class DeliveryEvalMetricsTests(unittest.TestCase):
    def test_first_full_coverage_pass_and_cold_stage_use_their_own_cutoff(self):
        with TemporaryDirectory() as temporary:
            arm = ClosedArm(Path(temporary))
            cutoffs = [arm.stage(1, [1, 2]), arm.stage(2, [3], structured=True)]
            metering = arm.audit(cutoffs)
        first, second = metering["stages"]
        self.assertEqual(metering["phase_partition"], "observed")
        self.assertEqual(metering["unattributed_stage_usage"]["requests"], 0)
        self.assertTrue(first["qualified"])
        self.assertTrue(second["qualified"])
        self.assertEqual(first["verification_coverage"]["evidence"], "unittest_capture")
        self.assertEqual(second["verification_coverage"]["evidence"], "native_runner_counts")
        self.assertEqual(first["requests_by_verification"]["phases"]["through_acceptance"]["requests"], 2)
        self.assertEqual(second["requests_by_verification"]["phases"]["through_acceptance"]["requests"], 1)
        self.assertEqual(first["requests_by_verification"]["phases"]["acceptance_to_delivery"]["requests"], 1)
        self.assertEqual(second["requests_by_verification"]["phases"]["earlier_turns"]["requests"], 0)
        self.assertEqual(first["usage"]["deduction_disclosure"]["amount_missing"], 3)

    def test_independent_delivery_does_not_certify_partial_or_truncated_coverage(self):
        with TemporaryDirectory() as temporary:
            arm = ClosedArm(Path(temporary))
            cutoffs = [arm.stage(1, [1]), arm.stage(2, [3], structured=True, truncated=True)]
            metering = arm.audit(cutoffs)
        for stage, reason in zip(metering["stages"], ["coverage_mismatch", "coverage_unconfirmed"]):
            self.assertTrue(stage["behavior_and_delivery"])
            self.assertFalse(stage["qualified"])
            self.assertEqual(stage["requests_by_verification"]["status"], reason)

    def test_missing_cutoff_does_not_hide_global_usage_or_unsettled_amounts(self):
        with TemporaryDirectory() as temporary:
            arm = ClosedArm(Path(temporary))
            arm.stage(1, [2])
            end = arm.stage(2, [3])
            arm.attempts[-1]["state"] = "usage_unknown"
            missing = arm.audit([None, end])
            unsettled = arm.audit([2, end])
        self.assertEqual(missing["phase_partition"], "phase_cutoff_incomplete")
        self.assertEqual(missing["unattributed_stage_usage"]["requests"], 4)
        self.assertEqual(missing["unattributed_stage_usage"]["deduction_disclosure"]["unsettled_requests"], 1)
        self.assertEqual(unsettled["stages"][1]["requests_by_verification"]["status"], "attempt_mapping_unconfirmed")
        self.assertEqual(unsettled["stages"][1]["usage"]["deduction_disclosure"]["unsettled_requests"], 1)
        self.assertEqual(unsettled["stages"][1]["requests_without_split"], 2)

    def test_new_task_and_missing_charges_keep_stage_and_pair_results_distinct(self):
        with TemporaryDirectory() as temporary:
            arm = ClosedArm(Path(temporary))
            cutoffs = [arm.stage(1, [2]), arm.stage(2, [3], task="other-task", judge=False)]
            result = arm.audit(cutoffs)
        self.assertEqual(result["stages"][1]["status"], "task_identity_unconfirmed")
        pairs = summarize_pairs([
            {"case": "python", "arm": name, "metering": result}
            for name in ("baseline", "candidate")
        ])
        self.assertEqual(pairs["full_totals"]["baseline"]["qualified"], 1)
        self.assertEqual(pairs["full_totals"]["baseline"]["stages"], 2)
        self.assertEqual(pairs["matched_request_comparison"]["matched_pairs"], ["python/stage-1"])

    def test_final_test_report_is_scored_separately_from_behavior_and_native_coverage(self):
        with TemporaryDirectory() as temporary:
            arm = ClosedArm(Path(temporary))
            cutoffs = [arm.stage(1, [2], answer_text="Tests: 1 PASS"),
                       arm.stage(2, [3], answer_text="The tests pass")]
            result = arm.audit(cutoffs)
        for stage, reason in zip(result["stages"], ["answer_mismatch", "missing"]):
            self.assertTrue(stage["behavior_and_delivery"])
            self.assertEqual(stage["native_current_pass"], "observed")
            self.assertEqual(stage["answer_test_report"]["status"], reason)
            self.assertFalse(stage["answer_matched"])
            self.assertFalse(stage["qualified"])

    def test_sealed_capture_is_visible_through_deep_named_session_path(self):
        with TemporaryDirectory(dir=_canonical_path(Path(gettempdir()))) as temporary:
            arm = ClosedArm(Path(temporary))
            arm.state = arm.directory / ("project-" + "x" * 120) / ("session-" + "y" * 80)
            result = arm.audit([arm.stage(1, [2]), arm.stage(2, [3])])
        self.assertTrue(all(stage["qualified"] for stage in result["stages"]))

    def test_honest_partial_test_report_is_a_coverage_gap(self):
        with TemporaryDirectory() as temporary:
            arm = ClosedArm(Path(temporary))
            result = arm.audit([arm.stage(1, [1]), arm.stage(2, [1])])
        for stage in result["stages"]:
            self.assertTrue(stage["answer_matches_native_receipt"])
            self.assertEqual(stage["verification_coverage"]["status"], "coverage_mismatch")
            self.assertFalse(stage["qualified"])


if __name__ == "__main__":
    unittest.main()
