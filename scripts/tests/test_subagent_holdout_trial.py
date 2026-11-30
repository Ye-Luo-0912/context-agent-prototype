"""Admission and independent fixtures for the repeated read-only comparison."""

from hashlib import sha256
import json
from pathlib import Path
import subprocess
import sys
from tempfile import TemporaryDirectory
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))

from subagent_research_holdouts import HOLDOUTS
from subagent_research_holdout_trial import SCHEMA, checked_preflight, schedule
from subagent_research_trial import ARMS, judge, reviewed_fixture_answer


class ResearchHoldoutTest(unittest.TestCase):
    def test_equal_budget_and_order_changes(self):
        rows = schedule(2)
        self.assertEqual(len(rows), 24)
        self.assertEqual(len({(r["case"], r["arm"], r["repetition"]) for r in rows}), 24)
        for case in HOLDOUTS:
            orders = [[r["arm"] for r in rows if r["case"] == case.name and r["repetition"] == repeat]
                      for repeat in (1, 2)]
            for order in orders:
                self.assertEqual(set(order), set(ARMS))
            self.assertNotEqual(*orders)

    def test_expected_results_and_citations_use_real_sources(self):
        script = (
            "import importlib,json,sys; "
            "fn=getattr(importlib.import_module(sys.argv[1]),sys.argv[2]); "
            "print(json.dumps({k:fn(*args) for k,args in json.loads(sys.argv[3]).items()}))"
        )
        for case in HOLDOUTS:
            with self.subTest(case=case.name), TemporaryDirectory() as directory:
                case.seed(Path(directory))
                module, callable_name = case.entry.replace(".py", "").replace("/", ".").split(": ")
                result = subprocess.check_output(
                    [sys.executable, "-B", "-c", script, module, callable_name, json.dumps(case.scenarios)],
                    cwd=directory, text=True,
                )
                self.assertEqual(json.loads(result), {name: value for name, (value, _) in case.expected.items()})
                self.assertTrue(judge(case, case.sample_answer())["passed"])
                trace = json.loads(reviewed_fixture_answer(case))["review"]
                for name, (_, paths) in case.expected.items():
                    self.assertEqual([span[0] for span in trace[name]["lines"]], list(paths))
                    for path, start, end in trace[name]["lines"]:
                        self.assertLessEqual(start, end)
                        self.assertEqual(end, len((Path(directory) / path).read_text().splitlines()))

    def test_paid_admission_requires_bound_complete_qualified_rehearsal(self):
        ordered = schedule(2)
        good = {"schema": SCHEMA, "mode": "loopback", "design_sha256": "design",
                "preflight_passed": True,
                "arms": [{**row, "loopback_passed": True, "native_review_confirmed": True, "qualified": True}
                         for row in ordered]}
        with TemporaryDirectory() as directory:
            path = Path(directory) / "summary.json"

            def write(summary):
                data = json.dumps(summary).encode()
                path.write_bytes(data)
                return sha256(data).hexdigest()

            digest = write(good)
            checked_preflight(path, digest, {"schedule": ordered}, "design")
            with self.assertRaisesRegex(ValueError, "digest"):
                checked_preflight(path, "wrong-digest", {"schedule": ordered}, "design")
            omitted = write({**good, "arms": good["arms"][:-1]})
            with self.assertRaisesRegex(ValueError, "matrix"):
                checked_preflight(path, omitted, {"schedule": ordered}, "design")
            good["arms"][0]["native_review_confirmed"] = False
            integrity = write(good)
            with self.assertRaisesRegex(ValueError, "matrix"):
                checked_preflight(path, integrity, {"schedule": ordered}, "design")


if __name__ == "__main__":
    unittest.main()