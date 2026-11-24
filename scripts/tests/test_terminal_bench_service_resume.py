"""Service clone admission must preserve task identity and unknown fences."""
import hashlib
import json
from pathlib import Path
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / 'terminal_bench_pilot'))
from run_agent_service_regression import validate_service_resume


class ResumeTests(unittest.TestCase):
    def setUp(self):
        self.directory = tempfile.TemporaryDirectory()
        self.addCleanup(self.directory.cleanup)
        self.repo = Path(self.directory.name)
        self.source = self.repo / 'target/agent-service-tb57-passing-test'
        self.task = '23c361ce-ae33-4890-8c46-2a74b40e0282'
        for name in ('workspace/api', 'agent/context-agent', 'runtime-state', 'supervisor'):
            (self.source / name).mkdir(parents=True)
        for name in ('schema.py', 'main.py'):
            (self.source / ('agent-' + name)).write_bytes(b'prior-model-artifact')
            (self.source / 'workspace/api' / name).write_bytes(b'prior-model-artifact')
        probe = self.repo / 'scripts/terminal_bench_pilot/agent_service_probe.py'
        probe.parent.mkdir(parents=True)
        probe.write_bytes(b'pinned-probe')
        self.save('result.json', {'status': 'supervision_finished', 'cleanup_exit_code': 0})
        self.save('provider-receipt.json', {'budget_unknown': False, 'input_tokens_reserved': 0,
            'output_tokens_reserved': 0, 'attempts': [{'state': 'completed'}]})
        self.save('preflight.json', {'input_sha256': {'probe.py': hashlib.sha256(probe.read_bytes()).hexdigest()}})
        self.end = {'kind': 'session_end', 'task_id': self.task, 'task_id_at_start': self.task,
                    'checkpoint_saved': True, 'task_completed': False, 'approval_denied': False, 'status': 'completed'}
        self.update_events()

    def save(self, name, value):
        (self.source / name).write_text(json.dumps(value), encoding='utf-8')

    def update_events(self):
        body = (json.dumps(self.end) + '\n').encode()
        (self.source / 'agent/context-agent/events.jsonl').write_bytes(body)
        self.save('supervisor/feedback-loop.json', {'task_id': self.task,
            'stop': 'public_probe_passed_awaiting_operator', 'durable_task_completion': False,
            'turns': [{'events_sha256': hashlib.sha256(body).hexdigest()}]})

    def test_settled_passing_open_task_can_be_cloned(self):
        self.assertEqual(validate_service_resume(self.repo, self.source), self.task)

    def test_unknown_and_reserved_history_never_admits(self):
        for key, value in [('budget_unknown', True), ('input_tokens_reserved', 1),
                           ('output_tokens_reserved', 1), ('attempts', [{'state': 'usage_unknown'}])]:
            with self.subTest(key=key):
                row = {'budget_unknown': False, 'input_tokens_reserved': 0, 'output_tokens_reserved': 0,
                       'attempts': [{'state': 'completed'}], key: value}
                self.save('provider-receipt.json', row)
                with self.assertRaisesRegex(RuntimeError, 'unsettled'):
                    validate_service_resume(self.repo, self.source)

    def test_changed_events_or_application_refuse(self):
        events = self.source / 'agent/context-agent/events.jsonl'
        events.write_bytes(events.read_bytes() + b'\n')
        with self.assertRaisesRegex(RuntimeError, 'event evidence changed'):
            validate_service_resume(self.repo, self.source)
        self.update_events()
        (self.source / 'workspace/api/main.py').write_bytes(b'late-change')
        with self.assertRaisesRegex(RuntimeError, 'application changed'):
            validate_service_resume(self.repo, self.source)

    def test_wrong_identity_missing_checkpoint_and_closed_task_refuse(self):
        for key, value in [('task_id_at_start', 'other-task'), ('checkpoint_saved', False),
                           ('task_completed', True), ('status', 'failed')]:
            with self.subTest(key=key):
                original = self.end[key]
                self.end[key] = value
                self.update_events()
                with self.assertRaises(RuntimeError):
                    validate_service_resume(self.repo, self.source)
                self.end[key] = original

    def test_changed_probe_and_active_source_refuse(self):
        self.save('result.json', {'status': 'preparing', 'cleanup_exit_code': 0})
        with self.assertRaisesRegex(RuntimeError, 'stopped'):
            validate_service_resume(self.repo, self.source)
        self.save('result.json', {'status': 'supervision_finished', 'cleanup_exit_code': 0})
        (self.repo / 'scripts/terminal_bench_pilot/agent_service_probe.py').write_bytes(b'changed')
        with self.assertRaisesRegex(RuntimeError, 'probe changed'):
            validate_service_resume(self.repo, self.source)

    def test_source_outside_isolated_service_directory_refuses(self):
        with self.assertRaisesRegex(RuntimeError, 'isolated service'):
            validate_service_resume(self.repo, self.repo)


if __name__ == '__main__':
    unittest.main()
