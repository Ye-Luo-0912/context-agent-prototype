"""Focused regression checks for the research trial and independent scoring."""

import copy
import json
from pathlib import Path
import subprocess
import sys
from tempfile import TemporaryDirectory
import unittest

from subagent_research_cases import CASES
from subagent_research_trial import (
    ARMS, MARKERS, REQUESTS, aggregate, answer_packet, judge,
    role_attribution, schedule, scripted_request_plan,
)


class ResearchTrialTests(unittest.TestCase):
    def test_oracles_match_fixture_behavior(self):
        for case in CASES:
            with self.subTest(case=case.name), TemporaryDirectory() as directory:
                project = Path(directory)
                case.seed(project)
                file, function = case.entry.split(": ", 1)
                module = file.replace("/", ".").removesuffix(".py")
                inputs = json.dumps(case.scenarios)
                evaluator = (
                    "from importlib import import_module; import json; "
                    f"evaluate = getattr(import_module({module!r}), {function!r}); "
                    f"print(json.dumps({{key: evaluate(*args) for key, args in json.loads({inputs!r}).items()}}))"
                )
                output = subprocess.check_output([sys.executable, "-B", "-c", evaluator], cwd=project, text=True)
                self.assertEqual(json.loads(output), {name: value for name, (value, _) in case.expected.items()})
                for _, required in case.expected.values():
                    self.assertTrue(set(required).issubset(case.scope))

    def test_scoring_requires_results_and_valid_source_chain(self):
        case = CASES[0]
        answer = json.loads(case.sample_answer())
        self.assertTrue(judge(case, f"```json\n{json.dumps(answer)}\n```")["passed"])
        forged = copy.deepcopy(answer)
        forged["cases"][0]["result"]["shipping"] = False
        self.assertFalse(judge(case, json.dumps(forged))["scenarios"]["cedar_free"]["result_exact"])
        forged = copy.deepcopy(answer)
        forged["cases"][0]["sources"].remove("price/quote.py")
        forged["cases"][0]["sources"].append("../price/quote.py")
        result = judge(case, json.dumps(forged))
        self.assertFalse(result["passed"])
        self.assertEqual(result["scenarios"]["cedar_free"]["missing_sources"], ["price/quote.py"])
        self.assertEqual(result["scenarios"]["cedar_free"]["unrecognized_sources"], ["../price/quote.py"])
        forged["cases"].append(forged["cases"][0])
        self.assertFalse(judge(case, json.dumps(forged))["passed"])
        with self.assertRaises(ValueError):
            answer_packet('{"cases":[],"cases":[]}')

    def test_fixed_budget_and_reversed_group_order(self):
        entries = schedule()
        self.assertEqual(len(entries) * REQUESTS, 96)
        self.assertEqual(tuple(row["arm"] for row in entries[:3]), ARMS)
        self.assertEqual(tuple(row["arm"] for row in entries[3:]), ARMS[::-1])
        for case in CASES:
            for arm in ARMS:
                plan = scripted_request_plan(case, arm)
                self.assertLessEqual(len(plan), REQUESTS)
                child = [action[1]["path"] for role, action, _ in plan if role == "child" and action]
                self.assertEqual(len(child), 0 if arm == "single" else 2)
                self.assertEqual(len({path.split("/")[0] for path in child}), len(child))

    def test_role_requires_an_unambiguous_native_window(self):
        child_markers = {key: key in {"child_policy", "child_tool"} for key in MARKERS}
        ordinary_markers = dict.fromkeys(MARKERS, False)

        def attempt(number, state, markers):
            return {"attempt": number, "state": state, "admitted_at_ms": number * 100 + 3,
                    "usage": {"prompt_tokens": 5, "completion_tokens": 3},
                    "context_marker_presence": markers, "request_shape": {"tool_count": 1}}

        def native(number, state):
            return {
                "run_id": "run", "timestamp_ms": number * 100 + (0 if state == "admitted" else 10),
                "event": {"type": "model_attempt", "attempt": {"task_id": "task", "turn_id": "turn",
                          "operation_id": f"operation-{number}", "generation": 1, "number": 1},
                          "state": {"kind": state, "usage": {"input_tokens": 5, "output_tokens": 3}}},
            }

        wire = {"attempts": [attempt(1, "completed", child_markers), attempt(2, "completed", ordinary_markers),
                             attempt(3, "unknown", child_markers)]}
        events = [native(n, state) for n in (1, 2, 3) for state in ("admitted", "settled")]
        result = role_attribution(events, wire)
        self.assertEqual(result["counts"], {"parent": 1, "child": 1, "unknown": 1})
        self.assertEqual(result["attempts"][0]["native_operation_id"], "operation-1")
        self.assertEqual(result["attempts"][2]["wire_role"], "child")
        self.assertIsNone(result["attempts"][2]["native_operation_id"])

    def test_aggregate_preserves_meter_units_and_missing_amounts(self):
        routes = {"gateway": {"allowance": "0.15", "allowance_receipts": 1,
                               "credit": "0", "credit_receipts": 1}}
        usage = {"requests": 4, "unresolved_usage": 1, "routes": routes,
                 "deduction_disclosure": {"by_route": {"gateway": {
                     "settled_requests": 3, "amount_reported": 2, "amount_missing": 1,
                 }}}}
        rows = [{"arm": arm, "qualified": True, "seconds": seconds, "usage": usage,
                 "roles": {"counts": {"parent": 1, "child": 2, "unknown": 1}}}
                for arm in ARMS for seconds in (7, 9)]
        dynamic = aggregate(rows)["dynamic"]
        self.assertEqual(dynamic["qualified_rate"], 1)
        self.assertEqual(dynamic["median_seconds"], 8)
        self.assertEqual(dynamic["deductions_unknown_requests"], 4)
        gateway = dynamic["deductions_by_route"]["gateway"]
        self.assertEqual(gateway["reported_amounts"], {"allowance": "0.30", "credit": "0"})
        self.assertEqual(gateway["meter_receipts"], {"allowance": 2, "credit": 2})


if __name__ == "__main__":
    unittest.main()
