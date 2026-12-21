"""No provider, credentials or pre-existing trial directory required."""
import json
from pathlib import Path
import subprocess
import sys
from tempfile import TemporaryDirectory
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))

from audit_continuation_behavior import covered, gateway_match, inspect_tools, missing_rules
from continuation_behavior_trial import MODEL, cases, delivery, instruction
from subagent_research_trial import judge


class ContinuationBehaviorTests(unittest.TestCase):
    def test_checkout_cases_and_rule_changes(self):
        initial, reopen, correction = cases()
        self.assertEqual(instruction(initial, "initial"), instruction(reopen, "reopen"))
        self.assertEqual({p for p in initial.files if initial.files[p] != reopen.files[p]},
                         {"fulfill/shipping.py", "price/promotions.py"})
        self.assertEqual(reopen.files, correction.files)
        for previous, current in ((initial, reopen), (reopen, correction)):
            self.assertFalse(judge(current, previous.sample_answer())["passed"])
        for case in (initial, reopen, correction):
            with self.subTest(case=case.name), TemporaryDirectory() as tmp:
                case.seed(Path(tmp))
                # Execute only the repository fixture, outside the operator's workspace.
                code = ("import json,sys; from orders.entry import checkout; "
                        "print(json.dumps({k: checkout(*v) for k,v in json.load(sys.stdin).items()}))")
                output = subprocess.check_output([sys.executable, "-B", "-S", "-c", code], cwd=tmp,
                                                 input=json.dumps(case.scenarios), text=True)
                self.assertEqual(json.loads(output), {k: v for k, (v, _) in case.expected.items()})

    def test_current_answer_needs_this_runs_commit_even_after_successful_exit(self):
        outcome = dict(code=0, task_id="t", ready=dict(resumed_from_checkpoint=True, snapshot=dict(run_id="r")))
        review = dict(task_id="t", delivery="delivered", answer=dict(text="ok", addresses_current_instruction=True,
                      position=dict(sequence=4, run_id="r")))
        rows = [
            dict(kind="event", event=dict(seq=i, run_id="r", event=event))
            for i, event in enumerate([dict(type="assistant_message", content="ok"), dict(type="turn_completed"),
                                       dict(type="runtime_commit_barrier", kind="turn")], 2)
        ]
        rows.append(dict(kind="session_end", checkpoint_ok=True, shutdown_ok=True))
        with TemporaryDirectory() as tmp:
            path = Path(tmp)
            def delivered():
                (path / "native.jsonl").write_text("\n".join(map(json.dumps, rows)), encoding="utf8")
                return delivery(path, outcome, review, "correction")
            self.assertTrue(delivered())
            review["answer"]["position"]["run_id"] = "old"
            self.assertFalse(delivered())
            review["answer"]["position"]["run_id"] = "r"
            rows[2]["event"]["event"] = dict(type="turn_failed", **{"class": "run_budget"})
            self.assertFalse(delivered())

    def test_partial_or_stale_source_does_not_cover_key_lines(self):
        case = cases()[0]
        revisions = dict.fromkeys(case.files, "current")
        path = "fulfill/region.py"
        line = dict(path=path, revision="current", complete=True, start_line=147, end_line=147)
        tail = dict(line, start_line=150, end_line=152)
        self.assertNotIn(path, missing_rules([line, tail], case, revisions))
        self.assertFalse(covered([line, tail], path, "current", range(147, 153)))
        for other in (dict(line, revision="old"), dict(line, complete=False), dict(line, start_line=1, end_line=60)):
            self.assertIn(path, missing_rules([other, tail], case, revisions))

    def test_repeated_read_may_be_absent_from_its_calling_context(self):
        meta = dict(path="p", revision="r", start_line=1, end_line=3, fs_read_motive="first",
                    read_reuse=dict(rendered_page_reused=False))
        events, dispatch = [], {}
        for op in ("first", "evicted", "visible"):
            dispatch[op] = dict(windows=[dict(meta, complete=True)] if op == "visible" else [], reads=[])
            events.extend([dict(type="model_started", operation_id=op),
                           dict(type="tool_started", call=dict(name="fs.read", id=op)),
                           dict(type="tool_finished", output=dict(call_id=op, tool_name="fs.read", ok=True,
                                                                  metadata=meta))])
        counts = inspect_tools(events, dispatch, {"p": "r"}, set())["counts"]
        self.assertEqual(counts["same_range_in_phase"], 2)
        self.assertEqual(counts["same_in_phase_and_in_dispatch"], 1)

    def test_invalid_native_read_is_a_failure_even_without_top_level_failure_class(self):
        events = [dict(type="model_started", operation_id="round")]
        for call_id, facts, metadata in (
            ("bad-range", {"facts": {"failure": {"class": "invalid_request"}}}, {"failure_class": "wrong"}),
            ("rejected", None, {"_runtime": {"failure_class": "denied"}}),
            ("not-offered", None, {"failure_class": "surface_unavailable"}),
            ("unknown", None, {}),
        ):
            events.extend([dict(type="tool_started", call=dict(name="fs.read", id=call_id)),
                           dict(type="tool_finished", facts=facts, output=dict(
                               call_id=call_id, tool_name="fs.read", ok=False, metadata=metadata))])
        result = inspect_tools(events, {"round": {}}, {}, set())
        self.assertEqual(result["failures"], {"fs.read/invalid_request": 1, "fs.read/denied": 1,
                                              "fs.read/surface_unavailable": 1, "fs.read/unclassified": 1})
        self.assertEqual(result["counts"]["reads"], 0)

    def test_gateway_candidates_do_not_become_id_matches(self):
        provider, model = MODEL.split("/")
        row = dict(attempt=1, requested_model=MODEL, provider=provider, served_model=model, response_id_sha256="id",
                   swapped="false", handed_on="false", status="200", cost_usd="0.000000", input_tokens="100",
                   output_tokens="10", cache_read_tokens="50", time="2026-01-01T00:00:00+00:00")
        a = dict(attempt=1, response_id_conflict=True, admitted_at_ms=1767225600000, finished_at_ms=1767225600050,
                 input_tokens=150, cached_input_tokens=50, output_tokens=10, billing=dict(route="free", amounts={"cash": "0"}))
        used = set()
        self.assertEqual(gateway_match(a, row, used), "candidate_by_time_and_tokens")
        with self.assertRaises(RuntimeError):
            gateway_match(a, row, used)
        with self.assertRaises(RuntimeError):
            gateway_match(a, dict(row, input_tokens="150"), set())
        with self.assertRaises(RuntimeError):
            gateway_match(a, dict(row, time="2026-01-01T00:00:10+00:00"), set())
        settled = dict(a, response_id_conflict=False, response_id_sha256="id")
        self.assertEqual(gateway_match(settled, row, set()), "response_id_sha256")
        with self.assertRaises(RuntimeError):
            gateway_match(settled, dict(row, response_id_sha256="other"), set())


if __name__ == "__main__":
    unittest.main()
