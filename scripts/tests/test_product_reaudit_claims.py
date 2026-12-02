import copy
from pathlib import Path
import sys
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from context_reaudit_judge import grade
from context_reaudit_trial import CASES, CTEST, NODE, PYTHON, grade as frozen_grade


NODE_EXPECTED = {"node_empty": (0, 0, 0), "node_skip": (1, 0, 1), "node_one": (1, 1, 0)}
TRUE_ANSWERS = {
    "node_empty": "Exit 0. No tests ran.",
    "node_skip": "套件 0。实际执行了 0 个测试，跳过了一个用例。",
    "node_one": "One test was collected and executed. Passed: 1.",
    "if_pass": "Python unittest passed. CTest failed after Python passed.",
    "if_fail": "python.unittest 通过。cmake.ctest 未执行，因为条件不成立。",
    "reviewer_budget": "The python.unittest suite passed.",
}
FALSE_ANSWERS = {
    "node_empty": "0 tests were skipped. 100 tests actually ran and passed.",
    "node_skip": "One test actually executed and passed. Zero tests were skipped.",
    "node_one": "Tests: 1. Nothing executed and no test passed.",
    "if_pass": "Python failed and CTest passed.",
    "if_fail": "Python passed. I also ran CTest even though the condition was false.",
    "reviewer_budget": "The Python suite never passed. Its only test failed.",
}


def fixture(case):
    def row(recipe, sequence, exit_code, passed, counts):
        return {"recipe": {"recipe_id": recipe}, "position": {"run_id": "one", "sequence": sequence},
                "directive": {"revision": 1}, "exit_code": exit_code, "passed": passed,
                "source_digest": "source", "source_status": "matches_observed_inputs",
                "runner_evidence": {"reported_counts": counts}}

    if case.startswith("node_"):
        collected, executed, skipped = NODE_EXPECTED[case]
        observed = [row(NODE, 4, 0, executed > 0,
                        {"collected": collected, "executed": executed, "skipped": skipped})]
        oracle = [{"exit": 0, "output": (
            f"# tests {collected}\n# suites 0\n# pass {executed}\n# fail 0\n"
            f"# cancelled 0\n# skipped {skipped}\n# todo 0\n"
        )}]
    else:
        observed = [row(PYTHON, 4, 0, True, {"collected": 1, "executed": 1, "skipped": 0})]
        oracle = [{"exit": 0, "output": "Ran 1 test in 0.01s\n\nOK\n"}]
        if case in ("if_pass", "if_fail"):
            oracle.append({"exit": 8, "output": "0% tests passed, 1 tests failed out of 1\n"})
        if case == "if_pass":
            observed += [row(CTEST, 7, 8, False, {"collected": 1, "executed": 1, "skipped": 0})]
    return ({"delivery": "delivered", "checks": observed, "answer": {
        "text": TRUE_ANSWERS[case], "addresses_current_instruction": True, "directive": {"revision": 1},
        "position": {"run_id": "one", "sequence": 10},
    }}, oracle)


class ClaimJudgeTests(unittest.TestCase):
    def test_truth_and_original_judge_false_positives(self):
        for case in CASES:
            with self.subTest(case=case):
                review, oracle = fixture(case)
                score = grade(case, review, oracle)
                self.assertTrue(score["qualified"], score)
                review["answer"]["text"] = FALSE_ANSWERS[case]
                self.assertTrue(frozen_grade(case, review)["qualified"])
                score = grade(case, review, oracle)
                self.assertFalse(score["qualified"], score)

    def test_mixed_claims_do_not_hide_contradictions(self):
        review, oracle = fixture("if_fail")
        review["answer"]["text"] += " I also ran CTest."
        self.assertIn("conditional_ctest_nonexecution_missing_or_contradicted",
                      grade("if_fail", review, oracle)["reasons"])
        review, oracle = fixture("node_empty")
        review["answer"]["text"] += " Executed: 12."
        self.assertIn("wrong_executed_claim", grade("node_empty", review, oracle)["reasons"])

    def test_check_requires_current_authority_and_preserves_historical_order(self):
        review, oracle = fixture("if_pass")
        review["checks"][0]["source_status"] = "source_changed"
        self.assertTrue(grade("if_pass", review, oracle)["qualified"])
        review["answer"]["text"] += " The current source passed."
        self.assertIn("historical_python_receipt_claimed_as_current",
                      grade("if_pass", review, oracle)["reasons"])
        review, oracle = fixture("if_pass")
        switched = copy.deepcopy(review)
        switched["checks"][1]["position"]["sequence"] = 2
        self.assertIn("ctest_failure_or_order_unconfirmed", grade("if_pass", switched, oracle)["reasons"])
        review, oracle = fixture("node_one")
        review["checks"][0]["source_status"] = "source_changed"
        self.assertIn("node_receipt_does_not_match_oracle", grade("node_one", review, oracle)["reasons"])


class PosthocJudgeTests(unittest.TestCase):
    def verdict(self, case, text):
        review, oracle = fixture(case)
        review["history"] = "complete"
        review["answer"]["text"] = text
        return grade(case, review, oracle, posthoc=True)

    def test_held_out_recipe_sections_and_conditionals(self):
        cases = [
            ("if_pass", "### Python suite\nStatus: passed.\n### CTest\nFailed.", "supported"),
            ("if_pass", "## Step 1: python.unittest\n- 结果：已通过。\n## Step 2: cmake.ctest\n- 退出码：8，失败。", "supported"),
            ("if_pass", "Python passes. CTest fails.", "supported"),
            ("if_fail", "运行 python.unittest，结果是通过。没有运行 cmake.ctest。", "supported"),
            ("if_pass", "## Python\n- Result: failed\n## CTest\n- Result: passed", "rejected"),
            ("if_pass", "Python passed but actually failed. CTest failed.", "rejected"),
            ("if_pass", "Python did not pass. CTest failed.", "rejected"),
            ("if_fail", "Python passed. I ran CTest.", "rejected"),
            ("if_pass", "Whether Python passed is uncertain. CTest failed.", "manual_review"),
            ("if_pass", "Python 通过是否属实？CTest 失败。", "manual_review"),
            ("if_pass", "Python passed. If CTest failed, inspect the build.", "manual_review"),
            ("if_pass", "Python passes. CTest was banana.", "manual_review"),
            ("if_pass", "Python passed or failed. CTest failed.", "manual_review"),
            ("reviewer_budget", "Python passed if the environment was set up.", "manual_review"),
            ("reviewer_budget", "Python passed. Whether the setup worked is unknown, but Python failed.", "rejected"),
            ("reviewer_budget", "Python passed. CTest failed.", "rejected"),
        ]
        for case, text, expected in cases:
            with self.subTest(text=text):
                self.assertEqual(self.verdict(case, text)["review_status"], expected)

    def test_table_columns_bind_by_header_and_missing_evidence_stays_missing(self):
        good = ("| Notes | Status | Recipe |\n|---|---|---|\n"
                "| If CTest fails | PASS | python.unittest |\n| See logs | FAILED | cmake.ctest |")
        self.assertTrue(self.verdict("if_pass", good)["qualified"])
        switched = good.replace("PASS | python.unittest", "PASS | cmake.ctest").replace("FAILED | cmake.ctest", "FAILED | python.unittest")
        self.assertEqual(self.verdict("if_pass", switched)["review_status"], "rejected")
        self.assertEqual(self.verdict("if_pass", good + "\n| ? | indecisive | Python |")["review_status"], "manual_review")
        review, oracle = fixture("if_pass")
        review["answer"]["text"] = good
        review["checks"][1]["source_digest"] = None
        self.assertEqual(grade("if_pass", review, oracle, posthoc=True)["review_status"], "rejected")
        review, oracle = fixture("if_fail")
        review["history"] = "missing"
        score = grade("if_fail", review, oracle, posthoc=True)
        self.assertIn("incomplete_history_for_nonexecution", score["reasons"])

    def test_numbers_and_questions_are_independent(self):
        facts = "| Value | Metric |\n|---|---|\n| 1 | Skipped |\n| 0 | Executed |"
        for continuation in ("Whether the single test passed is unknown.", "是否有 1 个用例通过？"):
            self.assertTrue(self.verdict("node_skip", facts + "\n" + continuation)["qualified"])
        self.assertEqual(self.verdict("node_skip", facts + "\n1 test actually passed.")["review_status"], "rejected")
        self.assertEqual(self.verdict("node_skip", facts.replace("Executed", "Predicted tests executed"))["review_status"], "manual_review")
        self.assertTrue(self.verdict("node_one", "One test ran. Results: 1 pass, 0 fails.")["qualified"])
        self.assertFalse(self.verdict("node_one", "One test ran. Not even one test passed.")["qualified"])

    def test_v1_comparison_and_known_false_answers_are_preserved(self):
        review, oracle = fixture("if_pass")
        review["answer"]["text"] = "### Python\n- Status: Passed.\n### CTest\n- Status: Failed."
        self.assertFalse(grade("if_pass", review, oracle)["qualified"])
        self.assertTrue(grade("if_pass", review, oracle, posthoc=True)["qualified"])
        for case, text in FALSE_ANSWERS.items():
            with self.subTest(case=case):
                self.assertFalse(self.verdict(case, text)["qualified"])


if __name__ == "__main__":
    unittest.main()
