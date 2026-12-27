"""Local evidence and measurement guards for the adaptive decision trial."""

import json
from pathlib import Path
import sys
import tempfile
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from adaptive_decision_cases import cases, correction_cases, followup
from audit_adaptive_decisions import trace_decisions
from continuation_behavior_trial import digest, fingerprint, write_json
from inquiry_loopback import child_report


class GuideAuditTests(unittest.TestCase):
    def setUp(self):
        handle = tempfile.TemporaryDirectory()
        self.addCleanup(handle.cleanup)
        root = self.root = Path(handle.name)
        self.case = dict(project={"a.py": "unit", "b.py": "consumer"}, setup=[], conditional_on=None)
        self.result = dict(name="check", requests=[{}], task=fingerprint("owner"), delivered=True)
        (root / "project").mkdir()
        (root / "check").mkdir()
        write_json(root / "check" / "review.json", {"latest_turn": {"task_id": "owner"}})
        sources, locations = [], []
        for key, text in self.case["project"].items():
            source = root / "project" / key
            source.write_bytes(text.encode())
            locations.append(dict(path=key, start_line=1, end_line=1))
            window = dict(path=key, complete=True, covers_file=True, end_line=1, revision=digest(source))
            sources.append(dict(tool="fs.read", ok=True, observed_body=window))
        self.note = dict(id="saved", task_id="owner", revision=1, evidence=sources,
                         basis=dict(plan=dict(kind="guide", ranges=locations)))
        self.data = dict(note=self.note, storage_scope="task_local", checkpoint_sequence=3,
                         persistence="checkpoint", interpretation_verified=False)
        self.call = dict(id="save", name="task.notes", arguments=dict(op="retain", id="saved", candidate="private"))

    def verify(self):
        output = dict(ok=True, call_id="save", tool_name="task.notes", model_content=json.dumps(self.data))
        raw = [dict(type="model_used"), dict(type="tool_started", call=self.call),
               dict(type="checkpoint_durable", sequence=3), dict(type="tool_finished", output=output)]
        with patch("audit_adaptive_decisions.events", return_value=iter(raw)):
            return trace_decisions(self.root, self.case, self.result)

    def test_one_task_local_receipt_never_implies_publication(self):
        proof = self.verify()
        self.assertEqual(proof["retained"], 1)
        self.assertFalse(proof["approved"])
        self.assertIsNone(proof["consumer"])
        self.assertNotIn("private", json.dumps(proof))

    def test_stale_or_duplicate_original_is_refused(self):
        (self.root / "project" / "a.py").write_bytes(b"changed")
        with self.assertRaises(RuntimeError):
            self.verify()
        (self.root / "project" / "a.py").write_bytes(b"unit")
        self.note["evidence"][1] = self.note["evidence"][0]
        self.note["basis"]["plan"]["ranges"][1]["path"] = "a.py"
        with self.assertRaises(RuntimeError):
            self.verify()

    def test_other_task_preview_or_absent_checkpoint_is_refused(self):
        for field, value in [("checkpoint_sequence", 4), ("storage_scope", "project"),
                             ("interpretation_verified", True)]:
            with self.subTest(field=field), patch.dict(self.data, {field: value}), self.assertRaises(RuntimeError):
                self.verify()
        self.note["task_id"] = "other"
        with self.assertRaises(RuntimeError):
            self.verify()

    def test_scripted_initial_action_cannot_receive_save_credit(self):
        self.case["setup"] = ["scripted"]
        with self.assertRaises(RuntimeError):
            self.verify()


class DecisionTrialTests(unittest.TestCase):
    def test_independent_case_sets_and_ceilings(self):
        seen = set()
        for group, budget in [(cases(), 56), (followup(), 20), (correction_cases(), 15)]:
            self.assertEqual(sum(spec["max_forwards"] for _, spec in group), budget)
            for _, spec in group:
                self.assertNotIn(spec["name"], seen)
                if spec["conditional_on"]:
                    self.assertIn(spec["conditional_on"], seen)
                seen.add(spec["name"])

    def test_report_only_role_needs_a_real_child_instruction_and_marker(self):
        self.assertFalse(child_report({}))
        self.assertFalse(child_report({"messages": None}))
        req = dict(messages=[
            dict(role="system", content="READ-ONLY RESEARCH CHILD\nCheck."),
            dict(role="user", name="research_goal", content='{"select_lines":true}'),
            dict(role="user", name="research_budget", content='{"report_only":true,"decisions_left_including_this":1}'),
        ])
        self.assertTrue(child_report(req))
        self.assertFalse(child_report({"messages": req["messages"][:2]}))
        req["messages"][0]["role"] = "user"
        with self.assertRaises(RuntimeError):
            child_report(req)
