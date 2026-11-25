import os
from pathlib import Path
from tempfile import TemporaryDirectory
import unittest
from unittest.mock import patch

import fixture
import long_fixture as workload
from long_run import answer_coverage_errors
from replay_witness import reduce_events, replay_version_path_witness, withdrawal_witness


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
        self.assertTrue(answer_coverage_errors("It returns `{source: {event_id: extra_count}}`.", grade))
        self.assertFalse(answer_coverage_errors("Replaced `{source: {event_id: extra_count}}` with totals.", grade))

    def test_current_replay_coverage_is_distinct_from_the_total_migration_scope(self):
        grade = {"duplicate_sources": 0, "source_checks": 16}
        wrong = "The recipe `billing.acceptance` passed (exit=0), reporting 32 sources, 16 source checks."
        self.assertEqual(answer_coverage_errors(wrong, grade),
                         ["Replay check covered 16 sources, answer cites 32."])
        self.assertTrue(answer_coverage_errors('Passed with {"source_checks": 32}.', grade))
        self.assertFalse(answer_coverage_errors("Verified replay for 16 authorized sources. "
                                               "The full migration covers 32 sources.", grade))

    def test_replay_reduction_retains_the_original_order_and_checks_every_deletion(self):
        required = {1, 4, 8}
        selected, minimal = reduce_events(tuple(range(10)), lambda rows: required.issubset(rows))
        self.assertEqual(selected, (1, 4, 8))
        self.assertTrue(minimal)

    def test_unmeasured_deletion_cannot_certify_minimality(self):
        selected, minimal = reduce_events((0, 1), lambda rows: None if rows == (1,) else False)
        self.assertEqual(selected, (0, 1))
        self.assertFalse(minimal)

    def test_feed_swap_only_claims_full_coverage_when_every_source_matches(self):
        with TemporaryDirectory() as temp:
            workspace = Path(temp) / "workspace"
            workload.initialize(workspace)
            fixture.save(workspace / "migration.json", {"version": 2, "sources": ["S01", "S02"]})
            fixture.write(workspace / "billing.py", """import json
from pathlib import Path

totals = {source: sum(len(path.read_text().splitlines())
                      for path in Path('feeds/v1', source).glob('*.jsonl'))
          for source in ('S01', 'S02')}
print(json.dumps(totals))
""")
            row = '{"id":"job","event_id":"accepted","state":"accepted"}\n'
            fixture.write(workspace / "feeds/v1/S01/a.jsonl", row)
            fixture.write(workspace / "feeds/v2/S01/a.jsonl", row * 2)
            fixture.write(workspace / "feeds/v2/S01/b.jsonl", "")
            fixture.write(workspace / "feeds/v2/S02/a.jsonl", row)
            original = fixture.protected_hashes(workspace)
            with patch.dict(os.environ, {"TMPDIR": temp}), patch("replay_witness.MAX_SECONDS", 6):
                checked = withdrawal_witness(workspace, "S01", 2, 1, len, {"S01": 2, "S02": 1})
                partial = withdrawal_witness(workspace, "S01", 2, 1, len, {"S01": 2, "S02": 3})
            self.assertIn("match every expected total for all 2 sources", checked)
            self.assertIn("clearing", partial.lower())
            self.assertNotIn("match every expected total", partial)
            self.assertEqual(fixture.protected_hashes(workspace), original)
            self.assertFalse((workspace / "feeds/v1/S02").exists())

            billing = workspace / "billing.py"
            fixture.write(billing, billing.read_text(encoding="utf8").replace("feeds/v1", "feeds/2"))
            with patch.dict(os.environ, {"TMPDIR": temp}), patch("replay_witness.MAX_SECONDS", 6):
                path = replay_version_path_witness(workspace, 2, "S01", 0, {"S01": 2, "S02": 1})
                self.assertIn("feeds/2 in scratch made --replay match all 2 source totals", path)
                self.assertIsNone(replay_version_path_witness(workspace, 2, "S01", 0, {"S01": 2, "S02": 3}))
            self.assertFalse((workspace / "feeds/2").exists())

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
