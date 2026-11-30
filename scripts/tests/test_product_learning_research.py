"""Regression coverage for read-only research archive intake."""

import asyncio
from collections import Counter
from hashlib import sha256
import json
from pathlib import Path
import sys
import tempfile
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))

import product_learning as learning
from product_learning_research import (
    decision_limit_observation,
    SCHEMA, attributed_turn_events, reported_output_overruns, review_stage,
)
from subagent_research_trial import (
    CASES, MARKERS, REQUESTS, canonical, judge, project_snapshot, role_attribution, schedule,
)


def write(path, value):
    path.write_text(json.dumps(value, ensure_ascii=False) + "\n", encoding="utf8")


def native_receipts(case, text, child, typed_stop, unconfirmed):
    directive = {"task_id": "task", "input_id": "input", "revision": 1,
                 "digest": sha256(case.instruction.encode()).hexdigest()}
    parent = {"turn_id": "turn", "operation_id": "parent"}
    child_id = {"turn_id": "turn", "task_id": "task", "operation_id": "child", "generation": 1, "number": 1}
    events = [
        {"type": "run_started"},
        {"type": "user_message_accepted", "lifecycle": "applied", "turn_id": "turn", **directive},
    ]
    if child:
        events.extend([
            {"type": "model_attempt", "attempt": child_id, "state": {"kind": "admitted"}},
            {"type": "model_attempt", "attempt": child_id, "state": {
                "kind": "settled", "usage": {"input_tokens": 5, "output_tokens": 3},
            }},
        ])
    stops = []
    if typed_stop:
        stops.append({"type": "research_stopped", "task_id": "task", "turn_id": "turn",
                      "operation_id": "child", "child_decisions": 1, "reason": {
                          "kind": "model_failed", "class": "model_output_limit",
                          "usage_covers_dispatch": True,
                      }})
        events.extend(stops)
    events.extend([
        {"type": "model_dispatch_recorded_v1", "context": parent, "directive": directive},
        {"type": "model_started", **parent},
        {"type": "autonomous_execution_stopped", "task_id": "task", "turn_id": "turn",
         "reason": "final_review_limit" if unconfirmed else "model_ready_for_review"},
        {"type": "assistant_message", "content": text},
        {"type": "turn_completed"},
        {"type": "runtime_commit_barrier", "kind": "turn", "turn": {"turn_id": "turn", "task_id": "task"}},
    ])
    envelopes = [{"run_id": "run", "seq": index, "timestamp_ms": index * 10, "event": event}
                 for index, event in enumerate(events, 1)]
    rows = [
        {"kind": "session_ready", "resumed_from_checkpoint": False, "snapshot": {"run_id": "run"}},
        {"kind": "goal_started", "value": {"task_id": "task"}},
        *[{"kind": "event", "event": event} for event in envelopes],
        {"kind": "session_end", "checkpoint_ok": True, "shutdown_ok": True},
    ]
    answer = {"addresses_current_instruction": True, "text": text, "turn_id": "turn",
              "directive": directive, "position": {"run_id": "run", "sequence": len(events)}}
    review = {"task_id": "task", "delivery": "delivered", "answer": answer, "history": "complete"}
    return rows, envelopes, review, stops


class ResearchArchiveIntake(unittest.TestCase):
    def setUp(self):
        self.home = tempfile.TemporaryDirectory()
        self.addCleanup(self.home.cleanup)
        self.root = Path(self.home.name).resolve()
        self.audits = {}
        design = {"schema": SCHEMA, "schedule": schedule(), "cases": [],
                  "max_requests_per_arm": REQUESTS, "max_requests_total": REQUESTS * len(schedule())}
        scores = []
        cases = {case.name: case for case in CASES}
        for job in schedule():
            case = cases[job["case"]]
            arm = job["arm"]
            folder = self.root / f"{case.name}-{arm}"
            folder.mkdir()
            project = folder / "project"
            case.seed(project)
            if arm == "single":
                design["cases"].append({
                    "name": case.name, "instruction": case.instruction, "sources": project_snapshot(project),
                    "scope": case.scope, "oracle_sha256": sha256(canonical(case.expected).encode()).hexdigest(),
                })
            packet = json.loads(case.sample_answer())
            if arm == "sequential" and case == CASES[0]:
                packet["cases"][0]["result"] = {"SECRET_WRONG_VALUE": 919191}
                packet["cases"][0]["sources"] = ["orders/entry.py"]
            text = json.dumps(packet)
            child = arm != "single"
            typed_limit = child and arm == "sequential" and case == CASES[0]
            unknown = arm == "single" and case == CASES[0]
            rows, events, review, stops = native_receipts(case, text, child, typed_limit, arm == "dynamic")
            wire = {"attempts": []}
            if child or unknown:
                wire["attempts"].append({
                    "attempt": 1, "admitted_at_ms": 31, "state": "unknown" if unknown else "completed",
                    "usage": None if unknown else {"prompt_tokens": 5, "completion_tokens": 3},
                    "request_shape": {"tool_count": 1},
                    "context_marker_presence": {key: child and key in {"child_policy", "child_tool"} for key in MARKERS},
                })
            self.audits[folder.name] = usage = {
                "requests": len(wire["attempts"]), "usage_complete": not unknown,
                "unresolved_usage": int(unknown), "ledger_tip_sha256": "a" * 64,
                "routes": {"unknown": {"requests": 1}} if unknown else (
                    {"go": {"requests": 1, "allowance": "0.125", "cash": "0"}} if child else {}
                ),
                "deduction_disclosure": {"amount_missing": 0, "route_unattributed": 0},
            }
            grade = judge(case, text)
            qualified = grade["passed"]
            grade.update(qualified=qualified, delivery="observed", changed_sources=[])
            row = {
                "delivery": "observed", "native_exit_code": 0, "task_id": "task", "qualified": qualified,
                "changed_sources": [], "scenarios_total": len(case.expected),
                "scenarios_passed": sum(p["result_exact"] and not p["missing_sources"]
                                        and not p["unrecognized_sources"] for p in grade["scenarios"].values()),
                "usage": usage, "roles": role_attribution(events, wire),
            }
            if typed_limit:
                row["research_stopped"] = stops
            scores.append({**job, **row})
            for name, value in (("arm.json", row), ("review.json", review), ("wire.json", wire), ("judge.json", grade)):
                write(folder / name, value)
            (folder / "native.jsonl").write_text(
                "".join(json.dumps(line) + "\n" for line in rows), encoding="utf8",
            )
            (folder / "attempts.jsonl").write_text("audited by the ledger stub in this test\n", encoding="utf8")
        write(self.root / "design.json", design)
        design_sha = sha256((self.root / "design.json").read_bytes()).hexdigest()
        write(self.root / "summary.json", {
            "schema": SCHEMA, "mode": "magpie", "design_sha256": design_sha, "arms": scores,
        })
        write(self.root / "admission.json", {
            "mode": "magpie", "design_sha256": design_sha, "physical_forward_maximum": REQUESTS * len(schedule()),
        })

    def collect(self):
        # The real triad replay exercises the ledger auditor. For these failure
        # injections use its typed result without constructing a fake chain.
        with patch("product_learning_research.audited_usage",
                   side_effect=lambda arm, **_: self.audits[arm.name]):
            return asyncio.run(learning.collect(None, [self.root]))

    def test_imports_typed_facts_and_keeps_legacy_and_unknown_distinct(self):
        first = self.collect()
        self.assertEqual(first, self.collect())
        by_kind = Counter(item["kind"] for item in first)
        self.assertEqual(by_kind["research_business_result_mismatch"], 1)
        self.assertEqual(by_kind["research_source_chain_gap"], 1)
        self.assertEqual(by_kind["research_child_output_limit"], 1)
        self.assertEqual(by_kind["research_child_report_unconfirmed"], 3)
        self.assertEqual(by_kind["research_review_unconfirmed"], 0)
        self.assertEqual(by_kind["research_review_delivery_unconfirmed"], 2)
        self.assertEqual(by_kind["research_usage_unconfirmed"], 1)
        billed = next(item for item in first if item["kind"] == "research_usage_attributed"
                      and "go" in item["observation"]["routes"])
        self.assertEqual(billed["observation"]["routes"]["go"]["allowance"], "0.125")
        unknown = next(item for item in first if item["kind"] == "research_usage_unconfirmed")
        self.assertEqual(unknown["scope"], "operator")
        self.assertEqual(unknown["observation"]["unresolved_attempts"], 1)
        self.assertEqual(unknown["observation"]["routes"], {"unknown": {"requests": 1}})
        limit = next(item for item in first if item["kind"] == "research_child_output_limit")
        self.assertEqual(limit["observation"]["usage_confirmed_stops"], 1)
        for item in first:
            for relative, expected in item["evidence"].items():
                self.assertEqual(sha256((self.root / relative).read_bytes()).hexdigest(), expected)
        payload = json.dumps(first)
        for secret in ("SECRET_WRONG_VALUE", "919191", "fulfill/shipping.py", "alder_island", "Trace the current behavior"):
            self.assertNotIn(secret, payload)

    def test_review_requires_a_wire_bound_parent_operation_in_the_current_turn(self):
        native = [
            {"type": "scenario_review_scheduled", "turn_id": "turn"},
            {"type": "review_input_delivery", "turn_id": "turn", "scenario_review": "compact",
             "operation_id": "parent"},
            {"type": "autonomous_execution_stopped", "turn_id": "turn", "task_id": "task",
             "reason": "final_review_limit"},
            {"type": "review_input_delivery", "turn_id": "other-turn", "scenario_review": "full",
             "operation_id": "other-parent"},
            {"type": "review_input_delivery", "turn_id": "turn", "task_id": "other-task",
             "scenario_review": "full", "operation_id": "unrelated"},
        ]
        case = CASES[0]
        rows, _, _, _ = native_receipts(case, case.sample_answer(), False, False, False)
        rows = rows[:4] + [
            {"kind": "event", "event": {"run_id": "run", "seq": index, "event": event}}
            for index, event in enumerate(native, 3)
        ]
        current = attributed_turn_events(rows, "task", case.instruction)
        self.assertEqual([event for event in current if event["type"] != "user_message_accepted"], native[:3])
        attempt = {"role": "parent", "native_operation_id": "other-parent", "scenario_review_on_wire": True}
        self.assertEqual(review_stage(current, [attempt], False)[:2],
                         ("delivery_unconfirmed", ["final_review_limit"]))
        attempt["native_operation_id"] = "parent"
        self.assertEqual(review_stage(current, [attempt], False)[:2],
                         ("dispatched_unconfirmed", ["final_review_limit"]))
        native[1].update(scenario_review="omitted_input_budget", operation_id=None)
        self.assertEqual(review_stage(current, [attempt], False)[:2], ("input_omitted", ["final_review_limit"]))

    def test_records_a_delivered_round_then_a_budget_omitted_round(self):
        scheduled = {"type": "scenario_review_scheduled", "turn_id": "turn"}
        dispatched = {"type": "review_input_delivery", "turn_id": "turn",
                      "scenario_review": "compact", "operation_id": "first"}
        checked = {"type": "scenario_review_checked", "turn_id": "turn", "after_review": True,
                   "findings": {"missing_scenario_trace": 1}}
        omitted = {"type": "review_input_delivery", "turn_id": "turn",
                   "scenario_review": "omitted_input_budget", "operation_id": None}
        terminal = {"type": "autonomous_execution_stopped", "reason": "scenario_review_input_budget"}
        attempt = {"role": "parent", "native_operation_id": "first", "scenario_review_on_wire": True}
        state, reasons, rounds = review_stage(
            [scheduled, dispatched, checked, scheduled, omitted, terminal], [attempt], False
        )
        self.assertEqual((state, reasons), ("input_omitted", ["scenario_review_input_budget"]))
        self.assertEqual([round_["stage"] for round_ in rounds], ["dispatched_unconfirmed", "input_omitted"])
        self.assertEqual(rounds[0]["deliveries"][0]["operation_id"], "first")
        self.assertEqual(rounds[0]["remaining_checks"], 1)
        self.assertIsNone(rounds[1]["deliveries"][0]["operation_id"])

    def test_decision_limit_reports_verified_parent_handoff(self):
        stop = {"type": "research_stopped", "reason": {"kind": "child_decision_limit"},
                "operation_id": "child", "child_decisions": 5}
        events = [
            {"type": "review_input_delivery", "research_handoff": "full", "operation_id": "prior"},
            stop,
            {"type": "review_input_delivery", "research_handoff": "compact", "operation_id": "parent"},
            {"type": "review_input_delivery", "research_handoff": "omitted_input_budget", "operation_id": None},
        ]
        attempts = [
            {"role": "child", "native_operation_id": "child", "handoff_on_wire": False},
            {"role": "parent", "native_operation_id": "prior", "handoff_on_wire": True},
            {"role": "parent", "native_operation_id": "parent", "handoff_on_wire": True},
        ]
        self.assertEqual(decision_limit_observation(events, attempts, {"child"}), {
            "child_decisions": 5, "usage_confirmed_stop": True, "child_requests": 1,
            "verified_compact_requests": 1, "verified_full_requests": 0,
        })
        attempts[-1]["handoff_on_wire"] = False
        fact = decision_limit_observation(events, attempts, set())
        self.assertEqual(fact["verified_compact_requests"], 0)
        self.assertFalse(fact["usage_confirmed_stop"])

    def test_completed_source_checks_preserve_review_scope(self):
        events = [
            {"type": "scenario_review_scheduled"},
            {"type": "review_input_delivery", "scenario_review": "full", "operation_id": "parent"},
            {"type": "scenario_review_finished", "outcome": {"status": "evidence_checked"}},
        ]
        attempts = [{"role": "parent", "native_operation_id": "parent", "scenario_review_on_wire": True}]
        stage, _, rounds = review_stage(events, attempts, True)
        self.assertEqual(stage, "evidence_checked")
        self.assertEqual(rounds[0]["stage"], "evidence_checked")

    def test_provider_overrun_without_parent_work_does_not_start_a_review(self):
        attempt = {"attempt": 5, "role": "child", "native_operation_id": "child",
                   "scenario_review_on_wire": False}
        receipt = {"state": "completed", "reported_output_limit_exceeded": True,
                   "output_tokens_reservation": 768, "usage": {"completion_tokens": 858}}
        wire = {"attempts": [receipt]}
        self.assertEqual(list(reported_output_overruns({"child"}, [attempt], wire)), [(attempt, 768, 858)])
        self.assertFalse(list(reported_output_overruns({"other"}, [attempt], wire)))
        receipt["usage"]["completion_tokens"] = 768
        self.assertFalse(list(reported_output_overruns({"child"}, [attempt], wire)))
        current = [{"type": "autonomous_execution_stopped", "reason": "cumulative_budget"}]
        self.assertEqual(review_stage(current, [attempt], False)[:2], ("not_started", []))
        self.assertEqual(review_stage([], [attempt], False)[:2], ("unknown", []))

    def test_rejects_a_review_export_detached_from_the_committed_answer(self):
        review = self.root / "order-checkout-sequential/review.json"
        value = json.loads(review.read_text(encoding="utf8"))
        value["answer"]["text"] = CASES[0].sample_answer()
        write(review, value)
        with self.assertRaisesRegex(ValueError, "oracle and committed answer"):
            self.collect()

    def test_recognized_archive_only_uses_its_bound_triads(self):
        first = self.collect()
        # Other archive formats have separate semantics, even if a file with
        # that name was later placed beside these frozen receipts.
        write(self.root / "learning-input.json", {"schema": "other"})
        self.assertEqual(self.collect(), first)

    def test_rejects_a_tampered_oracle_and_ledger(self):
        judge_file = self.root / "order-checkout-sequential/judge.json"
        before = judge_file.read_bytes()
        value = json.loads(before)
        value["scenarios"]["cedar_free"]["result_exact"] = True
        write(judge_file, value)
        with self.assertRaisesRegex(ValueError, "oracle and committed answer"):
            self.collect()
        judge_file.write_bytes(before)
        self.audits["order-checkout-sequential"]["requests"] += 1
        with self.assertRaisesRegex(ValueError, "usage differs"):
            self.collect()


if __name__ == "__main__":
    unittest.main()
