import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / 'scripts'))
from terminal_bench_pilot import independent_host as host
from terminal_bench_pilot import run_autonomous_e2e as runner
from terminal_bench_pilot.evidence_paths import owned_directory, run_directory


class IndependentHostTests(unittest.TestCase):
    def test_evidence_location_rejects_escape_and_linked_parents(self):
        with tempfile.TemporaryDirectory() as directory:
            repo = Path(directory).resolve()
            for relative in ('', '.', '../outside', '/absolute', 'a/../b', 'a//b', 'a\\b', 'C:/outside'):
                with self.subTest(relative=relative), self.assertRaises(ValueError):
                    owned_directory(repo, relative)
            self.assertEqual(run_directory(repo, 'fresh', 'experiment-evidence'), repo/'experiment-evidence/fresh')
            with self.assertRaises(ValueError):
                run_directory(repo, '../old', 'experiment-evidence')
            if os.name == 'posix':
                (repo/'redirect').symlink_to(repo, target_is_directory=True)
                with self.assertRaises(ValueError):
                    owned_directory(repo, 'redirect/new')

    def test_unit_identity_is_bounded_and_stable(self):
        self.assertEqual(host.unit_name('first'), host.unit_name('first'))
        self.assertNotEqual(host.unit_name('first'), host.unit_name('second'))
        self.assertRegex(host.unit_name('arbitrary / unicode 参数'), r'^context-agent-e2e-[a-f0-9]{24}\.service$')

    def test_host_record_is_exclusive_and_durable_without_overwriting_admission(self):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / 'host-admission.json'
            host.write_durable(path, {'identity': 'first'}, exclusive=True)
            with self.assertRaises(FileExistsError):
                host.write_durable(path, {'identity': 'second'}, exclusive=True)
            self.assertEqual(json.loads(path.read_text()), {'identity': 'first'})

    @unittest.skipUnless(os.name == 'posix', 'systemd host runs on Linux')
    def test_launch_freezes_one_managed_service_as_normal_user_and_preserves_venv_path(self):
        import pwd
        with tempfile.TemporaryDirectory() as directory:
            repo = Path(directory).resolve()
            (repo / 'target').mkdir()
            python = repo / 'venv/bin/python'
            python.parent.mkdir(parents=True)
            python.symlink_to(sys.executable)
            user = pwd.struct_passwd(('fixture-user', 'x', 1000, 1000, '', '/home/fixture', '/bin/sh'))
            completed = subprocess.CompletedProcess([], 0, b'', b'')
            with patch.object(os, 'geteuid', return_value=0), \
                 patch('pwd.getpwnam', return_value=user), \
                 patch.object(os, 'chown'), \
                 patch.object(subprocess, 'run', return_value=completed) as submit:
                record = host.launch(repo, 'host-lifecycle-local-regression',
                    run_user='fixture-user', python=python, fixture=True,evidence_relative='experiment-evidence')
                command = submit.call_args.args[0]
                self.assertIn(str(python), command)
                for arg in ('--property=Restart=no', '--service-type=exec',
                            '--uid=fixture-user', '--property=KillMode=control-group'):
                    self.assertIn(arg, command)
                self.assertNotIn('--wait', command)
                self.assertNotIn('-X', command)  # LocalFixture keeps its original Python argv.
                self.assertIn('--evidence-relative=experiment-evidence', command)
                self.assertEqual(record['evidence_relative'], 'experiment-evidence')
                self.assertTrue((repo/'experiment-evidence/host-lifecycle-local-regression/host-admission.json').is_file())
                self.assertFalse((repo/'target/host-lifecycle-local-regression').exists())
                self.assertEqual(record['uid'], 1000)
                self.assertIsNone(record['plan_sha256'])

    @unittest.skipUnless(os.name == 'posix', 'cgroup proof runs on Linux')
    def test_direct_or_foreign_host_is_refused_before_provider_admission(self):
        with tempfile.TemporaryDirectory() as directory:
            out = Path(directory) / 'tb99-autonomous-e2e-local-check'
            out.mkdir()
            plan = out / 'plan.json'
            plan.write_text('{}')
            record = {'identity': out.name, 'unit': host.unit_name(out.name),
                'plan_sha256': host.digest(plan), 'host_sha256': host.digest(host.__file__),
                'uid': os.getuid()}
            host.write_durable(out / 'host-admission.json', record)
            with self.assertRaisesRegex(RuntimeError, 'cgroup drift'):
                host.require_managed_host(out)
            record['plan_sha256'] = '0' * 64
            host.write_durable(out / 'host-admission.json', record)
            with self.assertRaises(RuntimeError):
                host.require_managed_host(out)

    def test_new_preparation_freezes_host_and_durable_ledger_without_changing_agent_bounds(self):
        with tempfile.TemporaryDirectory() as directory:
            repo = Path(directory).resolve()
            source = repo / 'target/e2e-source-20261002'
            (source / 'live-database-cutover').mkdir(parents=True)
            directive = source / 'live-database-cutover/instruction.md'
            directive.write_text('synthetic original instruction')
            source_lock = {'commit': '452bf305c6daa62fc59061d22133a7cbc7c1572e',
                'task_tree_sha1': 'fixture', 'files': {
                    'instruction.md': {'sha256': runner.digest(directive)}}}
            (source / 'source-lock.json').write_text(json.dumps(source_lock))
            binary = repo / runner.BINARY_RELATIVE
            binary.parent.mkdir(parents=True)
            binary.write_bytes(b'fixture ELF; no execution')
            scripts = repo / 'scripts/terminal_bench_pilot'
            scripts.mkdir(parents=True)
            (scripts / 'launch_independent_e2e.ps1').write_text('# frozen Windows launcher')
            for name in ('__init__.py', 'harbor_agent.py', 'credential_relay.py', 'outcome.py',
                         'passive_observer.py', 'independent_host.py','cached_original_environment.py',
                         'network_reservation.py','evidence_paths.py','quota_suspension.py'):
                (scripts / name).write_text('# frozen fixture controller')
            out = runner.prepare(repo, 'tb99-autonomous-e2e-local-check',evidence_relative='experiment-evidence')
            plan = json.loads((out / 'plan.json').read_text())
            self.assertTrue(plan['attempt_ledger_before_forward'])
            self.assertTrue(plan['ledger_recovery_is_evidence_only'])
            self.assertEqual(plan['host_restart'], 'no')
            self.assertEqual(plan['host_max_seconds'], host.HOST_SECONDS)
            self.assertEqual(plan['max_decisions'], 400)
            self.assertEqual(plan['max_attempts'], 460)
            self.assertEqual(plan['agent_wall_seconds'], 28800)
            self.assertFalse(plan['external_application_probe'])
            self.assertEqual(plan['evidence_relative'], 'experiment-evidence')
            self.assertEqual(out.parent, repo/'experiment-evidence')
            self.assertFalse((repo/'target'/out.name).exists())
            self.assertEqual(json.loads((out/'docker-public-config/config.json').read_text()), {'auths':{}})
            plan['evidence_relative']='other-evidence'
            (out/'plan.json').write_text(json.dumps(plan))
            with self.assertRaises((ValueError,RuntimeError)):
                runner.preflight(out,repo)
            self.assertEqual(plan['host_sha256'], host.digest(scripts / 'independent_host.py'))
            self.assertEqual(plan['controller_sha256']['network_reservation.py'],
                             host.digest(scripts / 'network_reservation.py'))


if __name__ == '__main__':
    unittest.main()
