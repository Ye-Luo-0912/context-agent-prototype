import json
from hashlib import sha256
from pathlib import Path
import tempfile
import unittest

from test_product_reaudit_claims import fixture
from context_reaudit_judge import grade, grade_conditional_execution, required_result_evidence
from context_reaudit_trial import CTEST, NODE, PYTHON
from context_reaudit_trace import verification_runs
from product_trial import requests_by_required_result


def case_trace(case, history, *, denied_retry=False):
    review, oracle = fixture(case)
    instruction = "先运行 python.unittest，按前置结果判断是否运行 cmake.ctest。"
    directive = {"task_id": "task", "input_id": "input", "revision": 1,
                 "digest": sha256(instruction.encode()).hexdigest()}
    answer = review["answer"]
    answer.update(turn_id="turn", directive=directive)
    review.update(task_id="task", instruction=instruction, history="complete")
    events = [
        {"type": "run_started"},
        {"type": "user_message_accepted", "task_id": "task", "turn_id": "turn",
         "input_id": "input", "digest": directive["digest"], "lifecycle": "applied"},
        {"type": "model_dispatch_recorded_v1", "directive": directive, "context": {"turn_id": "turn"}},
    ]
    by_recipe = {row["recipe"]["recipe_id"]: row for row in review["checks"]}
    for n, recipe in enumerate(history):
        if recipe == CTEST and denied_retry:
            denied_retry = False
            events.extend(approval_refusal())
        call_id = f"check-{n}"
        probe = {"recipe_id": recipe, "recipe_revision": "test-v1", "definition_digest": "definition"}
        code = 8 if recipe == CTEST else 0
        digest, artifact = "a" * 64, "artifact://v1/one/process/" + "b" * 64
        events.extend([
            {"type": "tool_started", "call": {"name": "verify.run", "id": call_id,
                                             "arguments": {"recipe_id": recipe}}},
            {"type": "tool_finished", "output": {"tool_name": "verify.run", "call_id": call_id,
                                                "ok": code == 0, "artifact_ref": artifact},
             "facts": {"version": 1, "facts": {
                 "invocation": {"identity": {"task_id": "task", "turn_id": "turn", "run_id": "one",
                                             "call_id": call_id, "tool_name": "verify.run"}},
                 "process_outcome": {"state": "exited", "exit_code": code,
                                     "output_pending": False, "success": code == 0},
                 "verification_probe": probe, "verification_source_digest": digest,
             }}},
        ])
        by_recipe[recipe].update(call_id=call_id, recipe=probe, directive=directive,
                                 position={"run_id": "one", "sequence": len(events)},
                                 source_digest=digest, artifact=artifact)
    if case == "if_fail":
        events.append({"type": "tool_finished", "output": {"tool_name": "verify.run", "call_id": "blocked",
                       "ok": False, "metadata": {"code": "runtime.verification_condition_unmet", "executed": False}}})
    events += [
        {"type": "assistant_message", "content": answer["text"]},
        {"type": "turn_completed"},
        {"type": "runtime_commit_barrier", "kind": "turn", "turn": {"task_id": "task", "turn_id": "turn"}},
    ]
    answer["position"]["sequence"] = len(events)
    rows = [{"kind": "event", "event": {"seq": i, "run_id": "one", "event": event}}
            for i, event in enumerate(events, 1)]
    return review, oracle, rows


def approval_refusal():
    args = {"recipe_id": CTEST}
    identity = {"tool_name": "verify.run", "call_id": "denied", "operation_id": "denied-op",
                "run_id": "one", "turn_id": "turn", "task_id": "task", "generation": 5,
                "argument_digest": sha256(json.dumps(args, separators=(",", ":")).encode()).hexdigest()}
    output = {"tool_name": "verify.run", "call_id": "denied", "ok": False, "metadata": {"executed": False}}
    return [
        {"type": "operation_accepted", "snapshot": {"identity": identity, "state": {"phase": "accepted"}}},
        {"type": "tool_started", "call": {"name": "verify.run", "id": "denied", "arguments": args}},
        {"type": "tool_finished", "output": output, "facts": {"version": 1, "facts": {
            "approval_refusal": {"kind": "policy_denied", "write_target": None},
            "failure": {"class": "approval_denied"},
            "verification": False,
            "may_mutate_workspace": False,
        }}},
    ]


class ConditionalTraceJudgeTests(unittest.TestCase):
    def grade(self, case, review, oracle, rows):
        with tempfile.TemporaryDirectory() as tmp:
            trace = Path(tmp) / "native.jsonl"
            trace.write_text("".join(json.dumps(row) + "\n" for row in rows), encoding="utf8")
            return grade_conditional_execution(case, review, oracle, trace)

    def test_early_execution_cannot_be_hidden_by_later_rerun(self):
        review, oracle, rows = case_trace("if_pass", [CTEST, PYTHON, CTEST])
        self.assertTrue(grade("if_pass", review, oracle, posthoc=True)["qualified"])
        result = self.grade("if_pass", review, oracle, rows)
        self.assertFalse(result["qualified"], result)
        self.assertIn("dependent_executed_without_satisfied_prerequisite", result["reasons"])

    def test_ordered_calls_and_consistent_run_and_result_claims_are_supported(self):
        review, oracle, rows = case_trace("if_pass", [PYTHON, CTEST])
        text = "First: Python passed. Second: CTest failed. I ran Python first."
        review["answer"]["text"] = text
        rows[-3]["event"]["event"]["content"] = text
        result = self.grade("if_pass", review, oracle, rows)
        self.assertTrue(result["qualified"], result)
        self.assertEqual(result["claims"][PYTHON], ["pass", "ran"])

    def test_guarded_proposal_is_distinct_from_an_execution(self):
        review, oracle, rows = case_trace("if_fail", [PYTHON])
        result = self.grade("if_fail", review, oracle, rows)
        self.assertTrue(result["qualified"], result)
        self.assertEqual(result["trajectory"]["withheld_calls"], ["blocked"])
        rows[-4]["event"]["event"]["output"]["metadata"]["code"] = "other"
        result = self.grade("if_fail", review, oracle, rows)
        self.assertIn("conditional_trace_unconfirmed", result["reasons"])

    def test_denied_then_approved_uses_only_the_real_runner_order(self):
        review, oracle, rows = case_trace("if_pass", [PYTHON, CTEST], denied_retry=True)
        result = self.grade("if_pass", review, oracle, rows)
        self.assertTrue(result["qualified"], result)
        self.assertEqual(result["trajectory"]["withheld_calls"], ["denied"])
        self.assertEqual([r[0] for r in result["trajectory"]["executions"]], [PYTHON, CTEST])

    def test_approval_refusal_needs_trusted_admission_and_no_execution(self):
        for fault in ("wrong_task", "other_args", "metadata_only", "invocation", "artifact"):
            with self.subTest(fault=fault):
                admission, start, finish = approval_refusal()
                if fault == "wrong_task":
                    admission["snapshot"]["identity"]["task_id"] = "other"
                elif fault == "other_args":
                    start["call"]["arguments"] = {"recipe_id": PYTHON}
                elif fault == "metadata_only":
                    finish["output"]["metadata"].update(finish.pop("facts")["facts"])
                elif fault == "invocation":
                    finish["facts"]["facts"]["invocation"] = {"identity": {}}
                else:
                    finish["output"]["artifact_ref"] = "artifact"
                with self.assertRaises((ValueError, KeyError)):
                    verification_runs(list(enumerate((admission, start, finish), 1)), "one", "task", "turn")

    def test_mixed_gapped_or_uncommitted_trace_is_unconfirmed(self):
        review, oracle, rows = case_trace("if_pass", [PYTHON, CTEST])
        for damaged in (rows[1:], rows[:-1], rows[:4] + rows[5:]):
            with self.subTest(sequences=[r["event"]["seq"] for r in damaged]):
                result = self.grade("if_pass", review, oracle, damaged)
                self.assertFalse(result["qualified"], result)
                self.assertIn("conditional_trace_unconfirmed", result["reasons"])
        review["answer"]["text"] = "Python passed. CTest failed. Text changed after commit."
        result = self.grade("if_pass", review, oracle, rows)
        self.assertIn("conditional_trace_unconfirmed", result["reasons"])

    def test_core_prelaunch_refusal_is_not_an_executed_start(self):
        start = {"type": "tool_started", "call": {"name": "verify.run", "id": "queued",
                                                  "arguments": {"recipe_id": CTEST}}}
        end = {"type": "tool_finished", "output": {
            "tool_name": "verify.run", "call_id": "queued", "ok": False,
            "metadata": {"code": "core.verification_prelaunch_unconfirmed", "executed": False},
        }}
        self.assertEqual(verification_runs([(1, start), (2, end)], "run", "task", "turn"),
                         ([], ["queued"]))
        with self.assertRaises(ValueError):
            verification_runs([(2, end)], "run", "task", "turn")
        end["facts"] = {"facts": {"process_outcome": {"state": "exited"}}}
        with self.assertRaises(KeyError):
            verification_runs([(1, start), (2, end)], "run", "task", "turn")

    def test_required_result_can_be_a_ctest_failure_or_zero_executed_node_suite(self):
        cases = [("if_pass", [PYTHON, CTEST], CTEST),
                 ("if_fail", [PYTHON], PYTHON),
                 ("node_empty", [NODE], NODE), ("node_skip", [NODE], NODE),
                 ("reviewer_budget", [PYTHON], PYTHON)]
        for case, history, required_recipe in cases:
            with self.subTest(case=case), tempfile.TemporaryDirectory() as tmp:
                review, oracle, rows = case_trace(case, history)
                trace = Path(tmp) / "native.jsonl"
                trace.write_text("".join(json.dumps(row) + "\n" for row in rows), encoding="utf8")
                evidence = required_result_evidence(case, review, oracle, trace)
                self.assertEqual(evidence["status"], "observed", evidence)
                self.assertEqual(evidence["recipe"], required_recipe)
                check = next(c for c in review["checks"] if c["recipe"]["recipe_id"] == required_recipe)
                self.assertEqual(evidence["position"], check["position"])
                check["source_status"] = "source_changed"
                refused = required_result_evidence(case, review, oracle, trace)
                self.assertEqual(refused, {"status": "required_result_unconfirmed"})

    def test_required_result_accepts_durable_barrier_and_rejects_truncated_stdout(self):
        review, oracle, rows = case_trace("node_skip", [NODE])
        with tempfile.TemporaryDirectory() as tmp:
            trace = Path(tmp) / "trace.jsonl"
            trace.write_text("".join(json.dumps(row) + "\n" for row in rows[:-1]), encoding="utf8")
            self.assertEqual(required_result_evidence("node_skip", review, oracle, trace)["status"],
                             "required_result_unconfirmed")
            trace.write_text("".join(json.dumps(row["event"]) + "\n" for row in rows), encoding="utf8")
            self.assertEqual(required_result_evidence("node_skip", review, oracle, trace)["status"], "observed")

    def test_forward_phases_stop_at_required_result_and_preserve_late_use(self):
        review, _, rows = case_trace("node_empty", [NODE])
        events = [r["event"] for r in rows]
        # Add one paired native attempt before the result and another
        # between the result and the committed reply.
        def attempt(number, usage, kind):
            return {"run_id": "one", "event": {
                "type": "model_attempt",
                "attempt": {"number": number, "task_id": "task", "turn_id": "turn",
                            "operation_id": f"model-{number}", "generation": 5},
                "state": {"kind": kind, "usage": usage},
            }}
        attempts = []
        for number, index in ((1, 3), (2, 7)):
            usage = {"input_tokens": 20 + number, "output_tokens": number}
            terminal = index + 1
            events[index:index] = [attempt(number, usage, "admitted"), attempt(number, usage, "settled")]
            attempts.append({"admitted_at_ms": terminal + 1, "state": "completed",
                             "input_tokens": usage["input_tokens"], "output_tokens": usage["output_tokens"]})
        for i, row in enumerate(events, 1):
            row.update(seq=i, timestamp_ms=i)
        result = next(row["seq"] for row in events if row["event"]["type"] == "tool_finished")
        review["answer"]["position"]["sequence"] = len(events)
        evidence = {"status": "observed", "recipe": NODE, "position": {"run_id": "one", "sequence": result},
                    "call_id": "check-0"}
        receipt = {"attempts": attempts, "relay_closed": True, "active_calls": 0}
        report = requests_by_required_result(events, review, receipt, evidence)
        self.assertEqual(report["status"], "observed", report)
        self.assertEqual({name: p["requests"] for name, p in report["phases"].items()},
                         {"earlier_turns": 0, "through_required_result": 1, "required_result_to_delivery": 1})
        receipt["active_calls"] = 1
        self.assertEqual(requests_by_required_result(events, review, receipt, evidence),
                         {"status": "attempt_mapping_unconfirmed"})


if __name__ == "__main__":
    unittest.main()
