"""Guard same-task admission and the independent post-cutover receipt oracle."""
import hashlib
import json
import os
from pathlib import Path
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]/'terminal_bench_pilot'))
from agent_online_migration_probe import expected_tail, fields, canonical, validate_child_directory
from run_agent_online_migration import validate_resume, online_init


class OracleTests(unittest.TestCase):
    @unittest.skipIf(os.name == 'nt', 'contained child directory is a Linux fixture')
    def test_private_process_accepts_only_its_native_temporary_directory(self):
        with tempfile.TemporaryDirectory(prefix='agent-online-migration-', dir='/tmp') as directory:
            validate_child_directory(Path(directory))
    def test_private_process_flags_cannot_redirect_writes_to_workspace(self):
        for path in (None, Path('/app/api'), Path('/tmp'), Path('/tmp/../app/api')):
            with self.subTest(path=path), self.assertRaises(ValueError):
                validate_child_directory(path)
    def test_only_committed_postgres_tail_overlays_frozen_source(self):
        records = [{'worker': 1, 'seq': 1, 'backend': 'mysql', 'order_id': 101, 'item_id': 201},
                   {'worker': 1, 'seq': 2, 'backend': 'postgres', 'order_id': 102, 'item_id': 202},
                   {'worker': 1, 'seq': 3, 'backend': 'postgres', 'order_id': 103, 'item_id': 203}]
        changes, additions = expected_tail(records)
        self.assertEqual(changes['users'][1], fields(1, 3)['users'])
        self.assertEqual(set(additions['orders']), {102, 103})
        self.assertEqual(additions['order_items'][202]['order_id'], 102)
        self.assertEqual(changes['reviews'][1]['body'], 'online-1-3')

    def test_duplicate_generated_identity_cannot_pass_oracle(self):
        row = {'worker': 1, 'seq': 1, 'backend': 'postgres', 'order_id': 1, 'item_id': 1}
        with self.assertRaisesRegex(RuntimeError, 'duplicate_committed_identity'):
            expected_tail([row, dict(row, worker=2)])

    def test_bool_json_cross_database_representation(self):
        cols = ('id', 'is_active', 'preferences')
        self.assertEqual(canonical('users', cols, (1, 1, '{"主题":"在线"}')),
                         canonical('users', cols, (1, True, {'主题': '在线'})))

    def test_expansion_does_not_grant_source_privileges(self):
        sql = online_init('USE shop;\nGRANT REPLICATION CLIENT, REPLICATION SLAVE ON *.* TO app;')
        self.assertNotIn('GRANT', sql)
        self.assertIn('o.id<=10000', sql)


class AdmissionTests(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory(); self.addCleanup(self.tmp.cleanup)
        self.repo = Path(self.tmp.name); self.source = self.repo/'target/agent-migration-tb56-test'
        for name in ('runtime-state', 'workspace/api', 'agent/context-agent', 'verification', 'supervisor'):
            (self.source/name).mkdir(parents=True)
        self.task = '51020c70-3428-4553-8dc8-46048c68ead6'
        for path in ('agent-migration.py', 'workspace/api/migration.py', 'workspace/api/routing.py', 'verification/probe.py'):
            (self.source/path).write_bytes(b'original-evidence')
        self.save('result.json', {'status': 'supervision_finished', 'cleanup': {'fixture': 0}, 'network_cleanup_exit': 0})
        self.provider = {'budget_unknown': False, 'budget_exceeded': False, 'input_tokens_reserved': 0,
                         'output_tokens_reserved': 0, 'active_calls_after_close': 0, 'attempts': [{'state': 'completed'}]}
        self.save('provider-receipt.json', self.provider)
        end = {'kind': 'session_end', 'task_id': self.task, 'task_id_at_start': self.task,
               'checkpoint_saved': True, 'task_completed': False, 'status': 'completed', 'approval_denied': False}
        events = (json.dumps(end)+'\n').encode()
        (self.source/'agent/context-agent/events.jsonl').write_bytes(events)
        self.save('supervisor/feedback-loop.json', {'task_id': self.task, 'stop': 'public_probe_passed_awaiting_operator',
            'durable_task_completion': False, 'turns': [{'events_sha256': hashlib.sha256(events).hexdigest()}]})
        sha = hashlib.sha256(b'original-evidence').hexdigest()
        self.save('preflight.json', {'original_api_sha256': {'routing.py': sha, 'migration.py': sha}, 'fixture_sha256': {'probe.py': sha}})

    def save(self, name, value):
        (self.source/name).write_text(json.dumps(value))

    def test_settled_task_admits_without_changing_identity(self):
        self.assertEqual(validate_resume(self.repo, self.source)[0], self.task)

    def test_online_passing_source_retains_original_readonly_provenance(self):
        source = self.repo/'target/agent-online-tb56-passing'
        self.source.rename(source); self.source = source
        sha = hashlib.sha256(b'original-evidence').hexdigest()
        self.save('preflight.json', {'source_evidence_sha256': {'workspace/api/routing.py': sha},
                                    'fixture_sha256': {'probe.py': sha}})
        self.assertEqual(validate_resume(self.repo, source)[0], self.task)
        (source/'workspace/api/routing.py').write_bytes(b'changed')
        with self.assertRaisesRegex(RuntimeError, 'dependency changed'):
            validate_resume(self.repo, source)

    def test_unknown_reservations_and_active_calls_refuse(self):
        for key in ('budget_unknown', 'budget_exceeded', 'input_tokens_reserved', 'output_tokens_reserved', 'active_calls_after_close'):
            with self.subTest(key=key):
                self.save('provider-receipt.json', dict(self.provider, **{key: 1}))
                with self.assertRaisesRegex(RuntimeError, 'unsettled'):
                    validate_resume(self.repo, self.source)

    def test_dependency_and_event_drift_refuse(self):
        (self.source/'workspace/api/routing.py').write_bytes(b'changed')
        with self.assertRaisesRegex(RuntimeError, 'dependency changed'):
            validate_resume(self.repo, self.source)
        (self.source/'workspace/api/routing.py').write_bytes(b'original-evidence')
        events = self.source/'agent/context-agent/events.jsonl'
        events.write_bytes(events.read_bytes()+b'\n')
        with self.assertRaisesRegex(RuntimeError, 'event evidence changed'):
            validate_resume(self.repo, self.source)

    def test_active_fixture_refuses(self):
        self.save('result.json', {'status': 'supervision_finished', 'cleanup': {'fixture': 1}, 'network_cleanup_exit': 0})
        with self.assertRaisesRegex(RuntimeError, 'stopped'):
            validate_resume(self.repo, self.source)

    def test_settled_failed_window_requires_explicit_opt_in_and_never_bypasses_unknown(self):
        path = self.source/'supervisor/feedback-loop.json'
        data = json.loads(path.read_text()); data['stop'] = 'feedback_turn_cap'
        self.save('supervisor/feedback-loop.json', data)
        with self.assertRaisesRegex(RuntimeError, 'open passing'):
            validate_resume(self.repo, self.source)
        self.assertEqual(validate_resume(self.repo, self.source, allow_settled_failure=True)[0], self.task)
        self.save('provider-receipt.json', dict(self.provider, budget_unknown=True))
        with self.assertRaisesRegex(RuntimeError, 'unsettled'):
            validate_resume(self.repo, self.source, allow_settled_failure=True)


if __name__ == '__main__':
    unittest.main()
