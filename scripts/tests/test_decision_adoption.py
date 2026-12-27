"""Offline invariants of the adoption pilot. These tests never start a provider."""

import json
import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import decision_adoption_trial as trial
from decision_adoption_cases import BOOKS, MAX_REQUESTS, cases, grade
from pace_loopback import script_response


class Adoption(unittest.TestCase):
    def test_order_scopes_and_aggregate_limit(self):
        specs = cases()
        self.assertEqual(sum(s["max_forwards"] for s in specs), MAX_REQUESTS)
        self.assertEqual(len(specs), len(set(s["name"] for s in specs)))
        for branch, order in [("mixed", ["base", "candidate"]), ("refused", ["candidate", "base"])]:
            pair = [s for s in specs if s["branch"] == branch]
            self.assertEqual([s["binary"] for s in pair], order)
            for key in ("project", "prompt", "judge", "max_forwards", "scripted_before_first_forward"):
                self.assertEqual(pair[0][key], pair[1][key])
        for name in ("optional", "requested", "opportunity", "reuse"):
            spec = next(s for s in specs if s["name"] == name)
            self.assertFalse(spec["scripted_before_first_forward"])

    def test_boundary_fixtures_and_separate_follow_up(self):
        for q in BOOKS.values():
            self.assertNotEqual(q.answer(), q.answer(again=True))
            self.assertEqual(q.answer(), q.draft(True))
            self.assertEqual(grade(json.dumps(q.draft(False)), q.answer())["score"], 2)
            first, second = q.files().values()
            self.assertIn(f"flat, threshold = {q.flat}, {q.units}", first)
            self.assertIn(f"units * {q.rate}", second)
            self.assertIn(f"units >= {q.symbol}.threshold", second)
            self.assertIn(f"subtotal - {q.credit} if qualifies", second)
            self.assertNotIn("parent_answer", q.request(False)[1]["review"])

    def test_strict_grading(self):
        wanted = {"standard": 1, "member": 2, "zone": "t"}
        self.assertEqual(grade(json.dumps(wanted), wanted)["score"], 3)
        for malformed in (None, "", "prefix\n{}\nend", "[]", '{"member":2}',
                          '{"member":2,"standard":1,"zone":"t","zone":"t"}',
                          '{"member":2,"standard":1,"zone":"t","extra":0}'):
            self.assertEqual(grade(malformed, wanted)["score"], 0)
        for value in (True, 1.0, "1"):
            score = grade(json.dumps(dict(wanted, standard=value)), wanted)
            self.assertEqual(score["correct_fields"], ["member", "zone"])

    def test_submission_is_not_delivery_or_a_child_answer(self):
        wanted = BOOKS["revise"].answer()
        def tools(name):
            return {"tools": [{"function": {"name": name}}]}
        first, _, _ = script_response([], 1, json.dumps(wanted))
        self.assertEqual(trial.response_summary(first, {}, wanted)["draft"]["score"], 3)
        self.assertNotIn("draft", trial.response_summary(first, tools("research_read"), wanted))
        proposal, _, _ = script_response([BOOKS["revise"].request(False)], 2)
        summary = trial.response_summary(proposal, tools("research_request"), wanted)
        self.assertEqual(summary["provisional"]["score"], 2)
        self.assertNotIn("draft", summary)

    def test_envelope_refuses_other_routes_source_mutation_and_private_paths(self):
        valid = dict(model=trial.FREE, max_tokens=512, messages=[])
        self.assertEqual(trial.secure(trial.encode(valid)), valid)
        for extra in [
            {"model": "other"}, {"max_tokens": 3073},
            {"tools": [{"function": {"name": "fs_write"}}]},
            {"messages": [{"content": "C:/Users/example/private.txt"}]},
            {"messages": [{"content": "/home/fixture/private.txt"}]},
        ]:
            with self.subTest(extra=extra), self.assertRaises(RuntimeError):
                trial.secure(trial.encode(dict(valid, **extra)))


if __name__ == "__main__":
    unittest.main()
