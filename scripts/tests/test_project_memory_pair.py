import json
from pathlib import Path
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "terminal_bench_pilot"))
from run_project_memory_pair import (
    REFERENCE_FIELDS, REFERENCE_ROUTE_FIELDS, memory_metrics, totals, verify_reference,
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
