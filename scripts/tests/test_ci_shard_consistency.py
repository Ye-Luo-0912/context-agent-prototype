"""Coverage controls for the shared Windows and Ubuntu cargo-test matrix."""

import sys
import unittest
from pathlib import Path
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import ci_shard_consistency as gate


WORKFLOW = """jobs:
  test:
    runs-on: ${{ matrix.os }}
    strategy:
      matrix:
        os: [ubuntu-latest, windows-latest]
        shard:
          - part: 1
            cargo_pkgs: "-p a -p b"
          - part: 2
            cargo_pkgs: "-p c"
    steps:
      - name: Test
        run: cargo test -j 2 ${{ matrix.shard.cargo_pkgs }} -- --test-threads 2
"""


class ShardCoverage(unittest.TestCase):
    def test_shared_matrix_and_live_workflow(self):
        shards = gate.parse_shards(WORKFLOW)
        self.assertEqual(shards, {"1": ["a", "b"], "2": ["c"]})
        gate.check_coverage(shards, {"a", "b", "c"})
        gate.parse_shards(gate.CI.read_text(encoding="utf-8"))

    def test_both_platforms_must_run_every_shard(self):
        for old, new in [
            (", windows-latest", ""),
            ("ubuntu-latest", "windows-latest"),
            ("matrix.os", "runner.os"),
            ("  - part: 2", "  - part: 1"),
            ("    steps:", "        exclude:\n          - part: 2\n    steps:"),
            ("matrix.shard.cargo_pkgs", "matrix.cargo_pkgs"),
            ('"-p c"', '""'),
            ('"-p c"', '"-p c --lib"'),
        ]:
            with self.subTest(old=old, new=new), self.assertRaises(ValueError):
                gate.parse_shards(WORKFLOW.replace(old, new))

    def test_rejects_omissions_unknowns_and_duplicates_even_within_one_list(self):
        for packages, problem in [
            ("-p a", "missing packages"),
            ("-p a -p b -p d", "unknown packages"),
            ("-p a -p b -p a", "duplicate packages"),
            ("-p a -p b -p c", "duplicate packages"),
        ]:
            with self.subTest(packages=packages), self.assertRaisesRegex(ValueError, problem):
                shards = gate.parse_shards(WORKFLOW.replace("-p a -p b", packages))
                gate.check_coverage(shards, {"a", "b", "c"})

    def test_exclusions_are_named_and_disjoint(self):
        shards = gate.parse_shards(WORKFLOW)
        with patch.object(gate, "EXCLUDED", {"d": "  "}):
            with self.assertRaisesRegex(ValueError, "reason"):
                gate.check_coverage(shards, {"a", "b", "c", "d"})
        with patch.object(gate, "EXCLUDED", {"a": "already selected"}):
            with self.assertRaisesRegex(ValueError, "still selected"):
                gate.check_coverage(shards, {"a", "b", "c"})


if __name__ == "__main__":
    unittest.main()
