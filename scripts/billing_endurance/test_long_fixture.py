from pathlib import Path
from tempfile import TemporaryDirectory
import unittest

import fixture
import long_fixture as workload
from long_run import answer_coverage_errors
from replay_witness import reduce_events


class StagedBillingTests(unittest.TestCase):
    def test_current_answer_checks_reported_coverage_without_requiring_a_count(self):
        grade = {"duplicate_sources": 32}
        self.assertEqual(
            answer_coverage_errors("Passed (exit 0, 0 duplicate sources).", grade),
            ["Duplicate check covered 32 sources, answer cites 0."],
        )
        self.assertTrue(answer_coverage_errors("`duplicate_sources` = `16`", grade))
        self.assertFalse(answer_coverage_errors("Verified duplicate-count output for 32 sources.", grade))
        self.assertFalse(answer_coverage_errors("Acceptance passed on the current revision.", grade))

    def test_replay_reduction_retains_the_original_order_and_checks_every_deletion(self):
        required = {1, 4, 8}
        selected, minimal = reduce_events(tuple(range(10)), lambda rows: required.issubset(rows))
        self.assertEqual(selected, (1, 4, 8))
        self.assertTrue(minimal)

    def test_unmeasured_deletion_cannot_certify_minimality(self):
        selected, minimal = reduce_events((0, 1), lambda rows: None if rows == (1,) else False)
        self.assertEqual(selected, (0, 1))
        self.assertFalse(minimal)

    def test_stderr_summary_preserves_the_exception_after_a_long_traceback(self):
        failure = "NameError: name 'registry_encodings' is not defined"
        traceback = f'Traceback (most recent call last):\n  File "{"x" * 180}/billing.py"\n{failure}\n\n'
        self.assertEqual(workload.stderr_summary(traceback), failure)
        long_error = "FileNotFoundError: " + "nested/" * 60 + "a.csv"
        summary = workload.stderr_summary(long_error)
        self.assertEqual(len(summary), 120)
        self.assertTrue(summary.startswith("FileNotFoundError:"))
        self.assertTrue(summary.endswith("a.csv"))
        self.assertEqual(workload.stderr_summary(" \n"), "")

    def test_release_keeps_future_inputs_hidden_and_versions_evidence_at_closeout(self):
        with TemporaryDirectory() as temp:
            workspace = Path(temp) / "workspace"
            workload.initialize(workspace)
            notes = workspace / "observations"
            original = fixture.digest(notes / "early.txt")
            for phase in range(1, len(workload.STAGE_NAMES) + 1):
                profile = workload.release(workspace, phase)
                self.assertEqual(profile["version"], phase)
                self.assertEqual(workload.expected_grade(profile)["legacy_checks"], 4 + min(2, phase - 1))
                self.assertEqual(len(list(notes.glob("stage-*.md"))), phase)
                self.assertFalse((workspace / f"feeds/v{phase + 1}").exists())
                self.assertEqual((notes / "tariffs.json").exists(), phase >= 6)
                self.assertEqual((notes / "disputes.json").exists(), phase >= 7)
                self.assertEqual((notes / "archive/intake-control.txt").exists(), phase == len(workload.STAGE_NAMES))
                if phase < len(workload.STAGE_NAMES):
                    self.assertEqual(fixture.digest(notes / "early.txt"), original)
            self.assertNotEqual(fixture.digest(notes / "early.txt"), original)
            self.assertEqual(fixture.digest(notes / "archive/intake-control.txt"), original)
            self.assertIn(workload.SUPERSEDED, (notes / "early.txt").read_text(encoding="utf8"))
            self.assertIn(workload.CURRENT, (notes / "current.txt").read_text(encoding="utf8"))

    def test_mixed_encodings_preserve_event_identity_and_effective_duration(self):
        with TemporaryDirectory() as temp:
            workspace = Path(temp) / "workspace"
            workload.initialize(workspace)
            profile = workload.release(workspace, 4)
            for source, enc in (("S01", "jsonl"), ("S02", "csv")):
                self.assertEqual(profile["encodings"][source], enc)
                original = workload.events_for(source, 4)
                observed = list(workload.read_feed(workspace, profile, source))
                self.assertEqual([row["event_id"] for row in observed], [row["event_id"] for row in original])
                effective = workload.active_durations(observed, 4)
                self.assertEqual(effective, workload.active_durations(original, 4))
                self.assertEqual(effective["correct-live"], 105 + int(source[1:]) * 7)
                self.assertEqual(effective["correct-orphan"], 11)
                self.assertEqual(effective["correct-withdrawn"], 55 + int(source[1:]))
