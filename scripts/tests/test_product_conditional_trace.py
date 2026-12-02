import json
from hashlib import sha256
from pathlib import Path
import tempfile
import unittest

from test_product_reaudit_claims import fixture
from context_reaudit_judge import grade, grade_conditional_execution
from context_reaudit_trial import CTEST, PYTHON
from context_reaudit_trace import verification_runs


def case_trace(case, history):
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
        call_id = f"check-{n}"
        probe = {"recipe_id": recipe, "recipe_revision": "test-v1", "definition_digest": "definition"}
        code = 0 if recipe == PYTHON else 8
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


if __name__ == "__main__":
    unittest.main()
