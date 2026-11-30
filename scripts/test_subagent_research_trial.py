"""Focused regression checks for the research trial and independent scoring."""

import copy
from hashlib import sha256
import json
from pathlib import Path
import subprocess
import sys
from tempfile import TemporaryDirectory
import unittest
from unittest.mock import patch

from subagent_research_cases import CASES
from subagent_research_trial import (
    ARMS, MARKERS, REQUESTS, TRIAL_SCRIPT, adversarial_answer, aggregate, answer_packet,
    frozen_arm_protocol, frozen_scoring, judge, role_attribution, schedule, score_native_delivery,
    native_review_confirmed, reviewed_fixture_answer, scripted_request_plan, verified_retest,
)


class ResearchTrialTests(unittest.TestCase):
    def test_scores_only_the_exact_native_answer_of_the_reviewed_turn(self):
        case = CASES[0]
        committed = case.sample_answer()
        directive = {"task_id": "task", "input_id": "input", "revision": 1,
                     "digest": sha256(case.instruction.encode()).hexdigest()}
        identity = {"turn_id": "turn", "operation_id": "operation"}
        events = [
            {"type": "run_started"},
            {"type": "user_message_accepted", "lifecycle": "applied", "turn_id": "turn", **directive},
            {"type": "model_dispatch_recorded_v1", "context": identity, "directive": directive},
            {"type": "model_started", **identity},
            {"type": "assistant_message", "content": committed},
            {"type": "turn_completed"},
            {"type": "runtime_commit_barrier", "kind": "turn", "turn": {"turn_id": "turn", "task_id": "task"}},
        ]
        rows = [{"kind": "session_ready", "resumed_from_checkpoint": False, "snapshot": {"run_id": "run"}},
                {"kind": "goal_started", "value": {"task_id": "task"}},
                *[{"kind": "event", "event": {"run_id": "run", "seq": i, "event": event}}
                  for i, event in enumerate(events, 1)],
                {"kind": "session_end", "checkpoint_ok": True, "shutdown_ok": True}]
        answer = {"addresses_current_instruction": True, "text": committed, "turn_id": "turn",
                  "directive": directive, "position": {"run_id": "run", "sequence": len(events)}}
        review = {"task_id": "task", "delivery": "delivered", "answer": answer, "history": "complete"}
        self.assertEqual(score_native_delivery(case, rows, review, 0), ("observed", judge(case, committed)))
        streamed = rows.copy()
        streamed.insert(6, {"kind": "event", "event": {"run_id": "run", "seq": 4,
                                                      "event": {"type": "model_delta", "text": "partial"}}})
        self.assertEqual(score_native_delivery(case, streamed, review, 0), ("observed", judge(case, committed)))

        def rejected(sample, checked, expected):
            status, result = score_native_delivery(case, sample, checked, 0)
            self.assertEqual(status, expected)
            self.assertFalse(result["passed"])
            self.assertEqual(result["scenarios"], {})

        rejected(rows, {**review, "answer": {**answer, "text": committed + " "}}, "native_answer_mismatch")
        replaced = copy.deepcopy(rows)
        replaced[6]["event"]["event"]["content"] = adversarial_answer(case)[0]
        rejected(replaced, review, "native_answer_mismatch")
        rejected(rows, {**review, "answer": {**answer, "turn_id": "other"}}, "native_answer_unconfirmed")
        for attack in ("wrong_barrier", "wrong_operation", "wrong_directive", "missing_content", "gap"):
            with self.subTest(attack=attack):
                sample = copy.deepcopy(rows)
                if attack == "wrong_barrier":
                    sample[-2]["event"]["event"]["turn"]["task_id"] = "other"
                elif attack == "wrong_operation":
                    sample[5]["event"]["event"]["operation_id"] = "other"
                elif attack == "wrong_directive":
                    sample[3]["event"]["event"]["digest"] = "other"
                elif attack == "missing_content":
                    del sample[6]["event"]["event"]["content"]
                else:
                    sample.pop(4)
                rejected(sample, review, "native_answer_unconfirmed")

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

    def test_frozen_pairing_refuses_fixture_scoring_and_native_setting_drift(self):
        source = Path(__file__).with_name(Path(TRIAL_SCRIPT).name)
        contents = source.read_bytes()
        scoring = frozen_scoring(contents)
        protocol = frozen_arm_protocol(contents)
        original = {
            "binary": {"sha256": "original"}, "inputs": {TRIAL_SCRIPT: "old", "oracle.py": "fixture"},
            "max_requests_per_arm": REQUESTS, "cases": [{"instruction": "frozen"}],
        }
        candidate = {**original, "binary": {"sha256": "new"}, "inputs": {**original["inputs"], TRIAL_SCRIPT: "new"}}
        def verify(design=candidate):
            return verified_retest(design, original, "initial", scoring, protocol)

        self.assertTrue(verify()["parent_scenario_verification"])
        with self.assertRaisesRegex(ValueError, "cases"):
            verify({**candidate, "cases": [{"instruction": "modified"}]})
        with self.assertRaisesRegex(ValueError, "fixture"):
            verify({**candidate, "inputs": {**candidate["inputs"], "oracle.py": "different fixture"}})
        with patch("subagent_research_trial.frozen_scoring", return_value={"judge": "different"}):
            with self.assertRaisesRegex(ValueError, "scoring"):
                verify()
        with patch("subagent_research_trial.frozen_arm_protocol", return_value="different"):
            with self.assertRaisesRegex(ValueError, "native settings"):
                verify()
        edited = contents.replace(b"shell_enabled=False", b"shell_enabled=True")
        self.assertNotEqual(frozen_arm_protocol(edited), protocol)

    def test_retest_loopback_proposal_is_well_formed_but_fails_old_judge(self):
        for case in CASES:
            content, missing, entry = adversarial_answer(case)
            score = judge(case, content)
            self.assertFalse(score["passed"])
            self.assertEqual(score["status"], "scored")
            self.assertFalse(score["scenarios"][missing]["result_exact"])
            first = next(iter(case.expected))
            self.assertIn(entry, score["scenarios"][first]["missing_sources"])
            for arm in ARMS:
                plan = scripted_request_plan(case, arm, retest=True)
                self.assertLessEqual(len(plan), REQUESTS)
                role, action, text = plan[-3]
                self.assertEqual(role, "parent")
                if arm == "sequential":
                    self.assertEqual(action[0], "task_manage")
                    self.assertEqual(action[1]["final_answer"], content)
                else:
                    self.assertIsNone(action)
                    self.assertEqual(text, content)
                reviewed = reviewed_fixture_answer(case)
                self.assertEqual(plan[-2:], [("parent", None, reviewed)] * 2)
                envelope = json.loads(reviewed)
                self.assertEqual(set(envelope.pop("review")), set(case.scenarios))
                self.assertEqual(envelope, json.loads(case.sample_answer()))

    def test_correct_scripted_answers_cannot_mask_an_unconfirmed_native_review(self):
        delivery = {"type": "review_input_delivery", "turn_id": "turn", "operation_id": "op",
                    "scenario_review": "compact"}
        stop = {"type": "autonomous_execution_stopped", "turn_id": "turn", "task_id": "task",
                "reason": "model_ready_for_review"}
        attempts = [{"role": "parent", "native_operation_id": "op", "scenario_review_on_wire": True}]

        def confirmed(terminal, wire):
            return native_review_confirmed([{"event": delivery}, {"event": terminal}], wire, "task", "turn")

        self.assertTrue(confirmed(stop, attempts))
        self.assertFalse(confirmed({**stop, "reason": "final_review_limit"}, attempts))
        self.assertFalse(confirmed({**stop, "turn_id": "another"}, attempts))
        self.assertFalse(confirmed(stop, [{**attempts[0], "native_operation_id": "another-op"}]))
        self.assertFalse(confirmed(stop, []))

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
