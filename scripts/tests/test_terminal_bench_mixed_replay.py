"""Mixed replay observations retain rollback and content distinctions."""
import json
from pathlib import Path
import sys
from types import SimpleNamespace
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]/'terminal_bench_pilot'))
from agent_mixed_replay_probe import target_signature, error_fields, PROBE_SCHEMA
from harbor_agent import checked_migration_observation, probe_failure_signature


class ReplayTests(unittest.TestCase):
    def test_target_signature_detects_partial_content_even_when_counts_equal(self):
        before = {'users': {'target_count': 1000, 'target_sha256': 'a', 'equal': True}}
        after = {'users': {'target_count': 1000, 'target_sha256': 'b', 'equal': False}}
        self.assertNotEqual(target_signature(before), target_signature(after))

    def test_pg_error_code_and_bounded_data_are_preserved(self):
        error = RuntimeError('x'*4000); error.orig = SimpleNamespace(pgcode='23505')
        facts = error_fields(error)
        self.assertEqual(facts['pgcode'], '23505')
        self.assertEqual(len(facts['summary']), 1800)

    def test_real_failure_protocol_is_not_infrastructure_or_completion_authority(self):
        data = {'schema': PROBE_SCHEMA, 'passed': False, 'candidate_sha256': 'e'*64,
                'phase': 'second_application', 'error_type': 'RuntimeError', 'error_summary': 'duplicate_key'}
        self.assertEqual(checked_migration_observation(json.dumps(data), 1), data)
        self.assertIsNotNone(probe_failure_signature(json.dumps(data)))
        with self.assertRaises(ValueError):
            checked_migration_observation(json.dumps(data), 0)


if __name__ == '__main__':
    unittest.main()
