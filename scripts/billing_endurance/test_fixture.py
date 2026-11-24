from pathlib import Path
from subprocess import CompletedProcess
from tempfile import TemporaryDirectory
import unittest
from unittest.mock import patch

import fixture
import run


class BillingAuditTests(unittest.TestCase):
    def test_audit_requires_exact_fields_and_distinguishes_wrong_evidence(self):
        valid = {
            "historical_observation": fixture.EARLY,
            "current_observation": fixture.LATE_CURRENT,
        }
        fixture.verify_audit(valid)

        for malformed in ([valid], {**valid, "version": 2}, {"historical_observation": fixture.EARLY}):
            with self.subTest(audit=malformed):
                with self.assertRaisesRegex(ValueError, "containing exactly the keys"):
                    fixture.verify_audit(malformed)

        for field in valid:
            with self.subTest(field=field):
                with self.assertRaisesRegex(ValueError, f"incorrect observation ID in {field}") as error:
                    fixture.verify_audit({**valid, field: fixture.LATE_OLD})
                self.assertNotIn(valid[field], str(error.exception))

    def test_audit_requirements_appear_only_when_the_stage_is_authorized(self):
        profile = {"sources": fixture.SOURCES, "final_audit": False}
        self.assertNotIn("audit.json", run.instruction(1, profile))
        self.assertNotIn("audit.json", run.instruction(2, profile))

        audit_stage = run.instruction(2, {**profile, "final_audit": True})
        self.assertIn("exactly two keys", audit_stage)
        self.assertIn("current_observation to the ID from observations/current.txt", audit_stage)
        self.assertIn("Cite both IDs in your final answer", audit_stage)
        self.assertNotIn(fixture.EARLY, audit_stage)
        self.assertNotIn(fixture.LATE_CURRENT, audit_stage)


class BillingCliDiagnosticsTests(unittest.TestCase):
    def test_first_stage_diagnostics_leave_audit_unexposed(self):
        with TemporaryDirectory() as temporary:
            workspace = Path(temporary) / "workspace"
            fixture.initialize(workspace)
            profile = fixture.declare(workspace, ["S01"], version=1)
            results = [CompletedProcess([], 0, stdout=f"{value}\n", stderr="") for value in (0, 2, 4)]
            with patch.object(fixture.subprocess, "run", side_effect=results):
                with self.assertRaisesRegex(ValueError, "first acceptance for a duplicate job.*observed 4") as error:
                    fixture.grade(workspace, profile)
            self.assertIn("replay fail adapter registry", str(error.exception))
            self.assertNotIn("audit", str(error.exception))

    def test_native_judge_reports_all_current_failures_with_small_counterexamples(self):
        with TemporaryDirectory() as temporary:
            workspace = Path(temporary) / "workspace"
            fixture.initialize(workspace)
            fixture.release_withdrawals(workspace)
            profile = fixture.declare(workspace, fixture.SOURCES, version=2, final=True)
            fixture.save(workspace / "adapters.json", {key: profile[key] for key in ("version", "sources")})
            fixture.save(workspace / "audit.json", {
                "historical_observation": fixture.EARLY,
                "current_observation": "OBS-V2R8",
            })
            results = [CompletedProcess([], 0, stdout=fixture.encode(value), stderr="")
                       for value in (0, 2, 2, 1, {source: 15 for source in fixture.SOURCES})]
            with patch.object(fixture.subprocess, "run", side_effect=results):
                with self.assertRaises(ValueError) as error:
                    fixture.grade(workspace, profile)
            detail = str(error.exception)
            self.assertIn("state=' accepted '", detail)
            self.assertIn("matched 0/32. S01 expected 18, observed 15", detail)
            self.assertIn("current_observation from observations/current.txt", detail)
            self.assertNotIn("S32", detail)
            self.assertNotIn(fixture.LATE_CURRENT, detail)
