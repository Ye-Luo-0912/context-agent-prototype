import json
from pathlib import Path
import sys
import tempfile
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "terminal_bench_pilot"))
from run_project_memory_pair import (
    REFERENCE_FIELDS, REFERENCE_ROUTE_FIELDS, arm_passed, delivery_metrics, main,
    maintenance_metrics, memory_metrics, run_arm, totals, verify_reference,
)

TARGET = "1" * 64
STALE = "2" * 64


def tool(name, call_id, arguments, *, metadata=None, body=None):
    return [
        {"type": "tool_started", "call": {
            "name": name, "id": call_id, "arguments": arguments,
        }},
        {"type": "tool_finished", "output": {
            "tool_name": name, "call_id": call_id, "ok": True,
            "metadata": metadata, "model_content": json.dumps(body),
        }},
    ]


def search(call_id, query, identifier, status, *, cursor=None, next_cursor=None):
    return tool("project.memory", call_id, {
        "op": "search", "query": query, "cursor": cursor,
    }, body={
        "matching": 2,
        "matches": [{"memory_id": identifier, "status": status}],
        "next_cursor": next_cursor,
    })


class ProjectMemoryMetricsTests(unittest.TestCase):
    def test_terminal_failure_or_missing_reply_cannot_pass_an_eight_check_judge(self):
        answer = {"type": "assistant_message", "content": "ok"}
        done = {"type": "turn_completed"}
        report = dict(turn_settled=True, turns_settled=[True] * 3, sequence=True)
        result = dict(judge={"passed": True}, same_fixture=True, accounted=True,
                      process_exit=0, controls_match=True)

        def score(events):
            return arm_passed(dict(result, delivery=delivery_metrics(dict(report, events=events))))

        self.assertTrue(score([answer, done] * 3))
        self.assertFalse(score([answer, done] * 2))
        self.assertFalse(score([answer, done, done, answer, done]))
        self.assertFalse(score([{"type": "assistant_message", "content": " "}, done] * 3))
        for terminal in ("turn_failed", "turn_cancelled", "recovery_required"):
            self.assertFalse(score([answer, {"type": terminal}] * 3))
        result["accounted"] = False
        self.assertFalse(score([answer, done] * 3))

    def test_prepared_card_is_distinct_from_admitted_marker(self):
        report = {"events": [], "target_memory": TARGET, "model_calls": [
            {"memory_opportunity": False}, {"memory_opportunity": True},
        ]}
        self.assertEqual(memory_metrics(report)["prepared_opportunity_requests"], 1)
        attempt = {"state": "usage_unknown", "context_marker_presence": {"memory_opportunity": False}}
        self.assertEqual(totals({"attempts": [attempt]})["forwarded_opportunity_requests"], 0)
        self.assertIsNone(totals({"attempts": [{"state": "usage_unknown"}]})["forwarded_opportunity_requests"])
        report["model_calls"].append({})
        self.assertIsNone(memory_metrics(report)["prepared_opportunity_requests"])

    def test_receipts_are_bound_to_the_action_and_revision(self):
        note = {"op": "put", "id": "rule", "expected_revision": 0}
        publish = {"op": "publish", "id": "rule", "expected_revision": 1}
        shared = {"memory_id": TARGET, "state": "published", "note_revision": 1}
        refused = tool("project.memory", "bad", {"op": "publish", "query": "text"})
        refused[1]["output"]["ok"] = False
        events = [
            *refused,
            *tool("task.notes", "local", note, metadata={
                "note_id": "rule", "storage_scope": "task_local", "changed": True,
                "persistence": "checkpoint", "checkpoint_sequence": 14, "revision": 1,
            }),
            *tool("project.memory", "publish", publish, metadata=shared),
            *tool("project.memory", "wrong", dict(publish, expected_revision=2), metadata=shared),
            *tool("project.memory", "revise", dict(publish, op="revise"),
                  metadata=dict(shared, note_revision=2, replaces_revision=1)),
            *tool("project.memory", "drop", dict(publish, op="withdraw", expected_revision=2),
                  metadata=dict(shared, state="withdrawn", note_revision=2)),
            {"type": "turn_completed"},
            {"type": "assistant_message", "content": "Stored it."},
        ]
        writes = maintenance_metrics({"events": events})
        self.assertEqual(writes["publish"], dict(attempts=3, receipts=1, refused=1))
        for op in ("put", "revise", "withdraw"):
            self.assertEqual(writes[op], dict(attempts=1, receipts=1, refused=0))

    def test_arm_environment_uses_the_same_task_for_preflight_and_both_modes(self):
        with tempfile.TemporaryDirectory() as directory, patch("run_project_memory_pair.subprocess.run") as run:
            path = Path(directory)
            for mode in ("fixture", "off", "autonomy"):
                run_arm(path / "binary", path, path, mode, autonomy_task=True, sequence=True)
                env = run.call_args.kwargs["env"]
                self.assertEqual(env["PROJECT_MEMORY_AUTONOMY_TASK"], "1")
                self.assertEqual(env["PROJECT_MEMORY_SEQUENCE"], "1")
                self.assertNotIn("FOCUS_AGENT_EVIDENCE_REVIEW", env)
            run_arm(path / "binary", path, path, "fixture", autonomy_task=False, sequence=False)
            self.assertNotIn("PROJECT_MEMORY_AUTONOMY_TASK", run.call_args.kwargs["env"])

    def test_binary_with_zero_matching_tests_stops_before_live_work(self):
        with tempfile.TemporaryDirectory() as directory, patch("run_project_memory_pair.subprocess.run") as run:
            output = Path(directory) / "results"
            run.return_value.stdout = "0 tests, 0 benchmarks"
            with patch.object(sys, "argv", ["pair", "--binary", sys.executable, "--out", str(output), "--live"]):
                with self.assertRaisesRegex(SystemExit, "Linux test binary"):
                    main()
            self.assertFalse(output.exists())
            self.assertEqual(run.call_count, 1)

    def test_records_successful_loading_and_links_the_actual_stale_cursor(self):
        events = [
            *tool("capability.manage", "load", {"op": "find_load"}, metadata={
                "op": "load", "tool": "project.memory",
            }),
            *search("first", "rollup", STALE, "source_changed", next_cursor="cursor"),
            *search("next", " Rollup ", TARGET, "sources_unchanged", cursor="cursor"),
            *tool("fs.write", "edit", {}),
            {"type": "assistant_message", "content": f"memory_used: {TARGET}"},
        ]
        result = memory_metrics({"events": events, "target_memory": TARGET,
                                 "stale_memories": [STALE]})
        self.assertEqual(result["memory_find_loads"], 1)
        self.assertEqual(result["stale_page_continuations"], 1)
        self.assertEqual(result["memory_pages"][1]["continuation_from"], "first")
        self.assertTrue(result["found_target_after_stale_page"])
        self.assertTrue(result["evidence_supported_claim"])
        self.assertEqual(result["current_precision"], 1)
        self.assertEqual(result["raw_precision"], 0.5)

    def test_late_retrieval_and_unobserved_cursor_do_not_prove_early_use(self):
        events = [
            *search("first", "rollup", STALE, "source_changed", next_cursor="cursor"),
            *tool("fs.write", "edit", {}),
            *search("different", "parser", TARGET, "sources_unchanged", cursor="cursor"),
            {"type": "assistant_message", "content": f"memory_used: {TARGET} {STALE}"},
        ]
        result = memory_metrics({"events": events, "target_memory": TARGET,
                                 "stale_memories": [STALE]})
        self.assertEqual(result["cursor_pages"], 0)
        self.assertEqual(result["claimed_stale_count"], 1)
        self.assertEqual(result["claimed_target"], 1)
        self.assertFalse(result["evidence_supported_claim"])

    def test_first_response_lookahead_counts_as_recall_without_a_cursor_call(self):
        events = [
            *tool("project.memory", "first", {"op": "search", "query": "rollup"}, body={
                "matching": 2,
                "matches": [{"memory_id": STALE, "status": "source_changed"}],
                "lookahead": {"reviewed": 1, "recommendation": {
                    "memory_id": TARGET, "status": "sources_unchanged", "applicability": "source_bound",
                }},
                "next_cursor": "cursor",
            }),
            *tool("fs.write", "edit", {}),
            {"type": "assistant_message", "content": f"memory_used: {TARGET}"},
        ]
        result = memory_metrics({"events": events, "target_memory": TARGET,
                                 "stale_memories": [STALE]})
        self.assertEqual(result["cursor_pages"], 0)
        self.assertEqual(result["relevant_current_hits"], 1)
        self.assertTrue(result["found_target_via_lookahead"])
        self.assertTrue(result["evidence_supported_claim"])

    def test_conflicting_cache_counts_leave_provider_cost_fields_intact(self):
        receipt = {"attempts": [{
            "state": "completed", "input_tokens": 80, "output_tokens": 10,
            "usage": {
                "cost": 0, "prompt_tokens_details": {"cached_tokens": 40},
                "opencode": {"tokens": {"cache_read": 35}, "list_cost": 0.004,
                             "allowance": 0.003, "billing_source": "go"},
            },
        }]}
        result = totals(receipt)
        self.assertIsNone(result["cache_hit_ratio"])
        self.assertEqual(result["provider_billing"]["allowance_usd"]["known_total"], "0.003")
        self.assertEqual(result["provider_billing"]["balance_usd"]["known_total"], "0")

    def test_prior_fixture_validation_detects_a_changed_relay_budget(self):
        fixture = dict.fromkeys(REFERENCE_FIELDS, "original fixture")
        identity = dict.fromkeys(REFERENCE_ROUTE_FIELDS, "original route")
        with tempfile.TemporaryDirectory() as directory:
            reference = Path(directory) / "fixture.json"
            reference.write_text(json.dumps(fixture), encoding="utf-8")
            reference.with_name("identity.json").write_text(json.dumps(identity), encoding="utf-8")
            result = verify_reference(fixture, identity, reference)
            self.assertIn("judge_sha256", result["matched_fields"])
            with self.assertRaisesRegex(SystemExit, "budget"):
                verify_reference(fixture, {**identity, "budget": "larger"}, reference)


if __name__ == "__main__":
    unittest.main()
