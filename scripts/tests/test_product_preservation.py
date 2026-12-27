import json
from hashlib import sha256
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from product_preservation import PREFIX, SCOPED_PREFIX, Preservation, ScopedPreservation
from product_trial import clean_env, digest


class TrialDigestTests(unittest.TestCase):
    def test_binary_digest_streams_the_exact_bytes(self):
        with tempfile.TemporaryDirectory() as directory:
            binary = Path(directory) / "session.bin"
            for payload in (b"", bytes(range(256)) * 4096 + b"\xff\x00\r\n"):
                binary.write_bytes(payload)
                with patch.object(Path, "read_bytes", side_effect=MemoryError):
                    self.assertEqual(digest(binary), sha256(payload).hexdigest())


class PreservationTests(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory(prefix="ca-preservation-test-")
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name)
        self.source = self.root / "source"
        self.before = self.root / "before"
        self.source.mkdir()
        self.before.mkdir()
        (self.before / "unit.cjs").write_text("exports.keep = n => n > 0;", encoding="utf8")
        (self.source / "unit.test.cjs").write_text(
            "require('node:test')('original suite', () => "
            "require('node:assert/strict').equal(require('./unit.cjs').keep(1),true));",
            encoding="utf8",
        )
        self.preservation = Preservation(self.root)

    def source_code(self, text):
        (self.source / "unit.cjs").write_text(text, encoding="utf8")

    def probe(self, cases):
        payload = json.dumps(cases)
        self.assertTrue(self.preservation.admit(payload))
        return subprocess.run(
            [*PREFIX, payload], cwd=self.source, encoding="utf8", capture_output=True, timeout=10
        )

    def suite(self):
        original = {
            "revision": "test-v1", "argv": [
                "node", "--permission", "--allow-fs-read=.", "--test", "--experimental-test-isolation=none",
            ],
        }
        return subprocess.run(
            self.preservation.recipe(original)["argv"], cwd=self.source, encoding="utf8",
            capture_output=True, timeout=20,
        )

    def test_original_expectation_survives_override_omission_and_fresh_process(self):
        self.source_code("exports.keep = n => n >= 0;")
        retained = {"module": "unit.cjs", "export": "keep", "args": [0], "mode": "preserve"}
        observed = self.probe([{**retained, "mode": "observe"}])
        self.assertEqual(observed.returncode, 0, observed.stderr)
        self.assertIn("original=false current=true", observed.stdout)
        self.assertEqual(self.preservation.cases(), [])
        first = self.probe([retained])
        self.assertEqual(first.returncode, 1, first.stderr)
        self.assertIn("expected=false actual=true", first.stdout)

        override = self.probe([{**retained, "mode": "change", "expected": True}])
        self.assertIn("KEPT ORIGINAL EXPECTATION", override.stdout)
        self.assertEqual(override.returncode, 1, override.stderr)
        omitted = self.probe([{**retained, "args": [1], "mode": "change", "expected": True}])
        self.assertEqual(omitted.returncode, 1, omitted.stderr)
        self.assertEqual(self.preservation.cases(), [retained])

        suite = self.suite()
        self.assertIn("original suite", suite.stdout)
        self.assertEqual(suite.returncode, 1, suite.stderr)
        self.source_code("exports.keep = n => n > 0;")
        repaired = self.suite()
        self.assertEqual(repaired.returncode, 0, repaired.stderr)
        self.assertIn("checked=1 failures=0 preserved=1", repaired.stdout)

        self.preservation.new_directive()
        self.assertEqual(self.preservation.cases(), [])
        archived = self.root / "preserved-before-correction.json"
        self.assertEqual(json.loads(archived.read_text(encoding="utf8")), [retained])

    def test_model_selected_literal_path_catches_token_overlap(self):
        self.source_code("exports.show = ({name, n}) => '[FIELD] I=I'.replace('FIELD', name).replace('I', n);")
        case = {
            "module": "unit.cjs", "export": "show", "args": [{"name": "river", "n": 3}],
            "mode": "change", "expected": "[river] 3=I", "literal": [0, "name"],
        }
        first = self.probe([case])
        self.assertEqual(first.returncode, 1, first.stderr)
        self.assertIn("FAIL literal-overlap", first.stdout)
        self.assertIn("literal_overlap=2", first.stdout)
        self.source_code("exports.show = ({name, n}) => '[' + name + '] ' + n + '=I';")
        repaired = self.probe([case])
        self.assertEqual(repaired.returncode, 0, repaired.stderr)
        self.assertIn("checked=3 failures=0 preserved=0 literal_overlap=2", repaired.stdout)

    def test_equal_bounds_require_a_probe_at_the_shared_boundary(self):
        self.source_code("exports.keep = n => n > 0;")
        self.preservation = ScopedPreservation(self.root, "overnight")
        for root in (self.source, self.before):
            (root / "lib").mkdir()
            (root / "lib/window.cjs").write_text(
                "exports.isOpen = (s,e,t) => s < e && s <= t && t < e;", encoding="utf8"
            )
        inputs = [
            {"module": "lib/window.cjs", "export": "isOpen", "args": args, "mode": "preserve"}
            for args in ([30, 60, 30], [30, 60, 60], [75, 75, 76])
        ]
        self.assertEqual(self.probe(inputs).returncode, 0)
        missing = self.suite()
        self.assertEqual(missing.returncode, 3, missing.stdout + missing.stderr)
        self.assertIn("PRESERVATION SCOPE missing=equal-bounds", missing.stdout)
        self.assertEqual(self.probe([{**inputs[-1], "args": [75, 75, 75]}]).returncode, 0)
        suite = self.suite()
        self.assertEqual(suite.returncode, 0, suite.stdout + suite.stderr)
        self.assertIn("PRESERVATION SCOPE missing=\n", suite.stdout)

    def test_malformed_or_changed_invocations_do_not_stick_after_correction(self):
        self.source_code("exports.keep = n => n > 0;")
        self.preservation = ScopedPreservation(self.root, "default")
        self.preservation.new_directive()
        for root in (self.source, self.before):
            (root / "src").mkdir()
            (root / "src/cli.cjs").write_text(
                "exports.command = records => records.map(row => row.team).join('\\n');",
                encoding="utf8",
            )
        records = [{"team": "a"}, {"team": "b"}]
        cases = [
            {"module": "src/cli.cjs", "export": "command", "args": args, "mode": "preserve"}
            for args in ([records], [records, "compact"], [records, "unused"], [[]], [], [records, "annotated"])
        ]
        payload = json.dumps([{**case, "expected": "model guess"} for case in cases])
        self.assertTrue(self.preservation.admit_probe(payload))
        self.assertEqual(self.preservation.cases(), cases[:4])
        probe = subprocess.run(
            [*SCOPED_PREFIX, payload], cwd=self.source / "src",
            env={**clean_env(), **self.preservation.process_env()},
            encoding="utf8", capture_output=True, timeout=10,
        )
        self.assertEqual(probe.returncode, 2, probe.stdout + probe.stderr)
        self.assertIn("UNREGISTERED PRESERVATION command []", probe.stdout)
        self.assertIn("checked=4 failures=0 preserved=4", probe.stdout)
        suite = self.suite()
        self.assertEqual(suite.returncode, 0, suite.stdout + suite.stderr)
        self.assertIn("PRESERVATION SCOPE missing=\n", suite.stdout)


if __name__ == "__main__":
    unittest.main()
