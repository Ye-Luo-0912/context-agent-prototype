"""Profile admission with mocked service/scheduler boundaries; no paid launch."""
from contextlib import ExitStack, contextmanager
import copy
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
from types import SimpleNamespace
import unittest
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / 'scripts'))
from terminal_bench_pilot import independent_host as host

IDENTITY = 'tb99-autonomous-e2e-profile-fixture'
RELATIVE = 'experiment-evidence'


def fixture(repo, *, profile=True, profile_name=host.EXECUTION_PROFILE):
    scripts = repo / 'scripts/terminal_bench_pilot'
    scripts.mkdir(parents=True)
    (scripts / 'run_autonomous_e2e.py').write_text('# fixture runner; never executed\n')
    shutil.copyfile(ROOT / 'scripts/terminal_bench_pilot/launch_independent_e2e.ps1',
                    scripts / 'launch_independent_e2e.ps1')
    profile_file = host.EXECUTION_PROFILE_FILES[profile_name]
    current = scripts / profile_file
    current.write_text('# fixture profile; never imported\n')
    out = repo / RELATIVE / IDENTITY
    frozen = out / 'controller/terminal_bench_pilot'
    frozen.mkdir(parents=True)
    shutil.copyfile(current, frozen / profile_file)
    plan = dict(identity=IDENTITY, evidence_relative=RELATIVE,
                runner_sha256=host.digest(scripts / 'run_autonomous_e2e.py'),
                host_sha256=host.digest(host.__file__), host_max_seconds=host.HOST_SECONDS,
                windows_launcher_sha256=host.digest(scripts / 'launch_independent_e2e.ps1'),
                controller_sha256={})
    if profile:
        controllers = list(host.COMMON_PROFILE_CONTROLLERS)
        if profile_name == host.REPAIRED_GLM_EXECUTION_PROFILE:
            controllers.extend(['retained_original_environment.py','repaired_retained_environment.py'])
            plan['host_max_seconds'] = 10800
        if profile_name == host.RETAINED_GLM_EXECUTION_PROFILE:
            controllers.append('retained_original_environment.py')
            plan['host_max_seconds'] = 10800
        for name in controllers:
            controller = scripts / name
            controller.write_text('# fixture controller; never imported\n')
            shutil.copyfile(controller, frozen / name)
            plan['controller_sha256'][name] = host.digest(controller)
        plan.update(execution_profile=profile_name,
                    execution_profile_sha256=host.digest(current))
        plan['controller_sha256'][profile_file] = host.digest(current)
    save_plan(out, plan)
    return out, plan


def save_plan(out, plan):
    (out / 'plan.json').write_text(json.dumps(plan), encoding='utf-8')


@contextmanager
def managed_os(identity=IDENTITY):
    original = Path.read_text
    def read(path, *args, **kwargs):
        if path.as_posix() == '/proc/1/comm':
            return 'systemd\n'
        if path.as_posix() == '/proc/self/cgroup':
            return '0::/system.slice/' + host.unit_name(identity) + '\n'
        return original(path, *args, **kwargs)
    with ExitStack() as stack:
        stack.enter_context(patch.object(Path, 'read_text', read))
        stack.enter_context(patch.object(os, 'geteuid', return_value=0, create=True))
        stack.enter_context(patch.object(os, 'getuid', return_value=1000, create=True))
        stack.enter_context(patch.object(os, 'access', return_value=True))
        stack.enter_context(patch.dict(sys.modules, pwd=SimpleNamespace(
            getpwnam=lambda _: SimpleNamespace(pw_uid=1000, pw_gid=1000))))
        yield


def admit(repo, out, plan):
    record = dict(identity=IDENTITY, unit=host.unit_name(IDENTITY), uid=1000,
                  host_sha256=host.digest(host.__file__), plan_sha256=host.digest(out / 'plan.json'),
                  **host.execution_binding(repo, out, plan))
    host.write_durable(out / 'host-admission.json', record)
    return record


class ProfileHostTests(unittest.TestCase):
    def test_retained_profile_host_uses_three_hour_bound_and_rejects_old_duration(self):
        with tempfile.TemporaryDirectory() as directory, managed_os():
            repo = Path(directory).resolve()
            out, plan = fixture(repo, profile_name=host.RETAINED_GLM_EXECUTION_PROFILE)
            python = repo/'python'
            python.write_text('fixture; never executed')
            original = plan['host_max_seconds']
            plan['host_max_seconds'] = host.HOST_SECONDS
            save_plan(out, plan)
            with patch.object(subprocess, 'run') as submit, self.assertRaises(RuntimeError):
                host.launch(repo, IDENTITY, run_user='ordinary', python=python, evidence_relative=RELATIVE)
            submit.assert_not_called()
            self.assertFalse((out/'host-admission.json').exists())
            plan['host_max_seconds'] = original
            save_plan(out, plan)
            with patch.object(subprocess, 'run', return_value=subprocess.CompletedProcess([], 0)) as submit:
                record = host.launch(repo, IDENTITY, run_user='ordinary', python=python, evidence_relative=RELATIVE)
            self.assertEqual(record['host_max_seconds'], 10800)
            self.assertIn('--property=RuntimeMaxSec=10800', submit.call_args.args[0])

    def test_repaired_profile_host_uses_three_hour_bound_and_rejects_old_duration(self):
        with tempfile.TemporaryDirectory() as directory, managed_os():
            repo = Path(directory).resolve()
            out, plan = fixture(repo, profile_name=host.REPAIRED_GLM_EXECUTION_PROFILE)
            python = repo/'python'
            python.write_text('fixture; never executed')
            original = plan['host_max_seconds']
            plan['host_max_seconds'] = host.HOST_SECONDS
            save_plan(out, plan)
            with patch.object(subprocess, 'run') as submit, self.assertRaises(RuntimeError):
                host.launch(repo, IDENTITY, run_user='ordinary', python=python, evidence_relative=RELATIVE)
            submit.assert_not_called()
            self.assertFalse((out/'host-admission.json').exists())
            plan['host_max_seconds'] = original
            save_plan(out, plan)
            with patch.object(subprocess, 'run', return_value=subprocess.CompletedProcess([], 0)) as submit:
                record = host.launch(repo, IDENTITY, run_user='ordinary', python=python, evidence_relative=RELATIVE)
            self.assertEqual(record['host_max_seconds'], 10800)
            self.assertIn('--property=RuntimeMaxSec=10800', submit.call_args.args[0])

    def test_two_profile_whitelist_binds_selected_inventory_and_rejects_substitution(self):
        for name, filename in host.EXECUTION_PROFILE_FILES.items():
            with self.subTest(profile=name), tempfile.TemporaryDirectory() as directory:
                repo = Path(directory).resolve()
                out, plan = fixture(repo, profile_name=name)
                self.assertEqual(host.execution_binding(repo, out, plan)['execution_profile'], name)
                self.assertEqual(len(plan['controller_sha256']), 13 if name == host.REPAIRED_GLM_EXECUTION_PROFILE else 12 if name == host.RETAINED_GLM_EXECUTION_PROFILE else 11)
                other_file = next(value for value in host.EXECUTION_PROFILE_FILES.values() if value != filename)
                for unwanted in (other_file, '../untrusted_profile.py'):
                    changed = copy.deepcopy(plan)
                    changed['controller_sha256'][unwanted] = plan['execution_profile_sha256']
                    with self.subTest(unwanted=unwanted), self.assertRaisesRegex(RuntimeError, 'inventory drift'):
                        host.execution_binding(repo, out, changed)
                changed = copy.deepcopy(plan)
                changed['controller_sha256'].pop('__init__.py')
                with self.assertRaisesRegex(RuntimeError, 'inventory drift'):
                    host.execution_binding(repo, out, changed)
                for path in (repo / 'scripts/terminal_bench_pilot' / filename,
                             out / 'controller/terminal_bench_pilot' / filename):
                    content = path.read_bytes()
                    path.write_bytes(content + b'# drift\n')
                    with self.assertRaisesRegex(RuntimeError, 'hash drift'):
                        host.execution_binding(repo, out, plan)
                    path.write_bytes(content)

    def test_luna_priority_host_and_runner_keep_cache_isolation_and_bind_admission(self):
        with tempfile.TemporaryDirectory() as directory, managed_os():
            repo = Path(directory).resolve()
            out, plan = fixture(repo, profile_name=host.LUNA_EXECUTION_PROFILE)
            python = repo / 'python'
            python.write_text('fixture')
            prefix_arg = 'pycache_prefix=' + str(out / 'private-source-pycache')
            with patch.object(subprocess, 'run', return_value=subprocess.CompletedProcess([], 0)) as submit:
                record = host.launch(repo, IDENTITY, run_user='ordinary', python=python, evidence_relative=RELATIVE)
            self.assertEqual(record['execution_profile'], host.LUNA_EXECUTION_PROFILE)
            self.assertEqual(record['execution_profile_sha256'], plan['execution_profile_sha256'])
            command = submit.call_args.args[0]
            worker_index = command.index('--') + 1
            self.assertEqual(command[worker_index:worker_index + 4], [str(python), '-B', '-X', prefix_arg])
            with patch.object(subprocess, 'call', return_value=0) as invoke:
                self.assertEqual(host.worker(repo, IDENTITY, evidence_relative=RELATIVE), 0)
            self.assertEqual(invoke.call_args.args[0][:4], [sys.executable, '-B', '-X', prefix_arg])
            self.assertFalse((out / 'private-source-pycache').exists())

    def test_luna_existing_cache_or_profile_drift_refuses_before_host_reservation(self):
        for invalid in ('cache', 'profile'):
            with self.subTest(invalid=invalid), tempfile.TemporaryDirectory() as directory, managed_os():
                repo = Path(directory).resolve()
                out, _ = fixture(repo, profile_name=host.LUNA_EXECUTION_PROFILE)
                python = repo / 'python'
                python.write_text('fixture')
                if invalid == 'cache':
                    (out / 'private-source-pycache').mkdir()
                else:
                    (out / 'controller/terminal_bench_pilot/luna_long_profile.py').write_text('# drift')
                with patch.object(subprocess, 'run') as submit, self.assertRaises(RuntimeError):
                    host.launch(repo, IDENTITY, run_user='ordinary', python=python, evidence_relative=RELATIVE)
                submit.assert_not_called()
                self.assertFalse((out / 'host-admission.json').exists())

    def test_exact_profile_and_runner_bind_without_importing_profile(self):
        with tempfile.TemporaryDirectory() as directory:
            repo = Path(directory).resolve()
            out, plan = fixture(repo)
            # A matching file is hashed, never evaluated by the host gate.
            malicious = 'raise AssertionError("profile must not execute during host admission")\n'
            for path in (repo / 'scripts/terminal_bench_pilot' / host.PROFILE_FILE,
                         out / 'controller/terminal_bench_pilot' / host.PROFILE_FILE):
                path.write_text(malicious)
            sha = host.digest(repo / 'scripts/terminal_bench_pilot' / host.PROFILE_FILE)
            plan['execution_profile_sha256'] = plan['controller_sha256'][host.PROFILE_FILE] = sha
            self.assertEqual(host.execution_binding(repo, out, plan), dict(
                runner_sha256=plan['runner_sha256'], execution_profile=host.EXECUTION_PROFILE,
                execution_profile_sha256=sha))
            self.assertFalse((out / 'host-admission.json').exists())

    def test_bad_selector_partial_binding_and_each_hash_drift_are_refused(self):
        with tempfile.TemporaryDirectory() as directory:
            repo = Path(directory).resolve()
            out, original = fixture(repo)
            changes = [
                {'execution_profile': None}, {'execution_profile': 'unrecognized'},
                {'execution_profile_sha256': '0' * 64}, {'execution_profile_sha256': 123},
                {'controller_sha256': {host.PROFILE_FILE: '0' * 64}},
                {'runner_sha256': '0' * 64},
            ]
            for change in changes:
                with self.subTest(change=change), self.assertRaises(RuntimeError):
                    host.execution_binding(repo, out, {**original, **change})
            stripped = copy.deepcopy(original)
            stripped.pop('execution_profile')
            with self.assertRaisesRegex(RuntimeError, 'selector'):
                host.execution_binding(repo, out, stripped)
            stripped.pop('execution_profile_sha256')
            with self.assertRaisesRegex(RuntimeError, 'selector'):
                host.execution_binding(repo, out, stripped)
            for path in (repo / 'scripts/terminal_bench_pilot' / host.PROFILE_FILE,
                         out / 'controller/terminal_bench_pilot' / host.PROFILE_FILE):
                content = path.read_bytes()
                path.write_bytes(content + b'# drift\n')
                with self.subTest(path=path), self.assertRaisesRegex(RuntimeError, 'hash drift'):
                    host.execution_binding(repo, out, original)
                path.write_bytes(content)

    def test_launch_binds_profile_before_systemd_and_retains_unknown_reservation(self):
        with tempfile.TemporaryDirectory() as directory, managed_os():
            repo = Path(directory).resolve()
            out, plan = fixture(repo)
            python = repo / 'venv/bin/python'
            python.parent.mkdir(parents=True)
            python.write_text('fixture; never executed')
            with patch.object(subprocess, 'run', return_value=subprocess.CompletedProcess([], 0)) as submit:
                record = host.launch(repo, IDENTITY, run_user='ordinary', python=python,
                                     evidence_relative=RELATIVE)
            self.assertEqual(record['execution_profile'], host.EXECUTION_PROFILE)
            self.assertEqual(record['execution_profile_sha256'], plan['execution_profile_sha256'])
            self.assertEqual(record['runner_sha256'], plan['runner_sha256'])
            command = submit.call_args.args[0]
            for arg in ('--property=Restart=no', '--uid=ordinary', '--property=KillMode=control-group',
                        '--property=RuntimeMaxSec=32400', '--worker', '--repo=' + str(repo)):
                self.assertIn(arg, command)
            self.assertEqual(record['uid'], 1000)
            self.assertNotIn('--execution-profile', ' '.join(command))
            worker_index = command.index('--') + 1
            self.assertEqual(command[worker_index:worker_index + 5], [str(python), '-B', '-X',
                'pycache_prefix=' + str(out / 'private-source-pycache'), str(Path(host.__file__).resolve())])
            self.assertFalse((out / 'private-source-pycache').exists())
            (out / 'host-admission.json').unlink()
            (out / 'host-launch-result.json').unlink()
            with patch.object(subprocess, 'run', side_effect=subprocess.TimeoutExpired('systemd-run', 30)):
                with self.assertRaises(subprocess.TimeoutExpired):
                    host.launch(repo, IDENTITY, run_user='ordinary', python=python, evidence_relative=RELATIVE)
            self.assertTrue((out / 'host-admission.json').exists())
            with patch.object(subprocess, 'run') as submit, self.assertRaises(FileExistsError):
                host.launch(repo, IDENTITY, run_user='ordinary', python=python, evidence_relative=RELATIVE)
            submit.assert_not_called()

    def test_profile_drift_blocks_launch_before_reservation(self):
        with tempfile.TemporaryDirectory() as directory, managed_os():
            repo = Path(directory).resolve()
            out, plan = fixture(repo)
            python = repo / 'python'
            python.write_text('fixture')
            plan['execution_profile_sha256'] = '0' * 64
            save_plan(out, plan)
            with patch.object(subprocess, 'run') as submit, self.assertRaisesRegex(RuntimeError, 'profile'):
                host.launch(repo, IDENTITY, run_user='ordinary', python=python, evidence_relative=RELATIVE)
            submit.assert_not_called()
            self.assertFalse((out / 'host-admission.json').exists())

    def test_launch_refuses_existing_cache_file_or_directory_before_reservation(self):
        for kind in ('file', 'directory'):
            with self.subTest(kind=kind), tempfile.TemporaryDirectory() as directory, managed_os():
                repo = Path(directory).resolve()
                out, _ = fixture(repo)
                python = repo / 'python'
                python.write_text('fixture')
                prefix = out / 'private-source-pycache'
                if kind == 'file':
                    prefix.write_bytes(b'old bytecode')
                else:
                    prefix.mkdir()
                with patch.object(subprocess, 'run') as submit, self.assertRaisesRegex(RuntimeError, 'cache prefix'):
                    host.launch(repo, IDENTITY, run_user='ordinary', python=python, evidence_relative=RELATIVE)
                submit.assert_not_called()
                self.assertFalse((out / 'host-admission.json').exists())
                self.assertFalse((out / 'host-launch-result.json').exists())
                self.assertTrue(prefix.exists())

    @unittest.skipUnless(os.name == 'posix', 'dangling symlink without Windows privilege')
    def test_launch_refuses_dangling_cache_symlink_before_reservation(self):
        with tempfile.TemporaryDirectory() as directory, managed_os():
            repo = Path(directory).resolve()
            out, _ = fixture(repo)
            python = repo / 'python'
            python.write_text('fixture')
            prefix = out / 'private-source-pycache'
            prefix.symlink_to(out / 'absent-cache')
            self.assertFalse(prefix.exists())
            with patch.object(subprocess, 'run') as submit, self.assertRaisesRegex(RuntimeError, 'cache prefix'):
                host.launch(repo, IDENTITY, run_user='ordinary', python=python, evidence_relative=RELATIVE)
            submit.assert_not_called()
            self.assertFalse((out / 'host-admission.json').exists())

    def test_worker_rechecks_admission_and_invokes_same_runner_with_plan_selection(self):
        with tempfile.TemporaryDirectory() as directory, managed_os():
            repo = Path(directory).resolve()
            out, plan = fixture(repo)
            record = admit(repo, out, plan)
            host.require_managed_host(out, repo=repo)
            host.require_managed_host(out)  # Frozen import can infer legacy call location.
            for field in ('runner_sha256', 'execution_profile', 'execution_profile_sha256'):
                changed = {**record, field: 'wrong'}
                host.write_durable(out / 'host-admission.json', changed)
                with self.subTest(field=field), self.assertRaisesRegex(RuntimeError, 'binding drift'):
                    host.require_managed_host(out, repo=repo)
            host.write_durable(out / 'host-admission.json', record)
            with patch.object(host, 'require_managed_host', wraps=host.require_managed_host) as gate, \
                    patch.object(subprocess, 'call', return_value=0) as invoke:
                self.assertEqual(host.worker(repo, IDENTITY, evidence_relative=RELATIVE), 0)
            self.assertEqual(gate.call_count, 2)
            self.assertEqual(invoke.call_args.args[0], [sys.executable, '-B', '-X',
                'pycache_prefix=' + str(out / 'private-source-pycache'),
                str(repo / 'scripts/terminal_bench_pilot/run_autonomous_e2e.py'),
                '--execute', '--identity=' + IDENTITY, '--evidence-relative=' + RELATIVE])
            self.assertFalse((out / 'private-source-pycache').exists())

    def test_worker_refuses_existing_cache_file_or_directory_before_invoke(self):
        for kind in ('file', 'directory'):
            with self.subTest(kind=kind), tempfile.TemporaryDirectory() as directory, managed_os():
                repo = Path(directory).resolve()
                out, plan = fixture(repo)
                admit(repo, out, plan)
                prefix = out / 'private-source-pycache'
                if kind == 'file':
                    prefix.write_bytes(b'cached bytecode must not be reused')
                else:
                    prefix.mkdir()
                with patch.object(subprocess, 'call') as invoke:
                    self.assertEqual(host.worker(repo, IDENTITY, evidence_relative=RELATIVE), 1)
                invoke.assert_not_called()
                self.assertTrue((out / 'host-admission.json').exists())
                self.assertEqual(json.loads((out / 'host-exit.json').read_text())['error_type'], 'RuntimeError')

    @unittest.skipUnless(os.name == 'posix', 'dangling symlink without Windows privilege')
    def test_worker_refuses_dangling_cache_symlink_before_invoke(self):
        with tempfile.TemporaryDirectory() as directory, managed_os():
            repo = Path(directory).resolve()
            out, plan = fixture(repo)
            admit(repo, out, plan)
            prefix = out / 'private-source-pycache'
            prefix.symlink_to(out / 'nonexistent-bytecode')
            self.assertFalse(prefix.exists())
            with patch.object(subprocess, 'call') as invoke:
                self.assertEqual(host.worker(repo, IDENTITY, evidence_relative=RELATIVE), 1)
            invoke.assert_not_called()
            self.assertTrue(prefix.is_symlink())

    def test_worker_second_gate_blocks_source_drift_after_startup(self):
        with tempfile.TemporaryDirectory() as directory, managed_os():
            repo = Path(directory).resolve()
            out, plan = fixture(repo)
            admit(repo, out, plan)
            real_gate = host.require_managed_host
            calls = []
            def gate(*args, **kwargs):
                calls.append(1)
                if len(calls) == 2:
                    (repo / 'scripts/terminal_bench_pilot' / host.PROFILE_FILE).write_text('# drift')
                return real_gate(*args, **kwargs)
            with patch.object(host, 'require_managed_host', side_effect=gate), \
                    patch.object(subprocess, 'call') as invoke:
                self.assertEqual(host.worker(repo, IDENTITY, evidence_relative=RELATIVE), 1)
            invoke.assert_not_called()
            self.assertEqual(json.loads((out / 'host-exit.json').read_text())['error_type'], 'RuntimeError')
            self.assertTrue((out / 'host-admission.json').exists())

    def test_legacy_no_profile_remains_the_same_runner_and_admission_shape(self):
        with tempfile.TemporaryDirectory() as directory, managed_os():
            repo = Path(directory).resolve()
            out, plan = fixture(repo, profile=False)
            self.assertEqual(host.execution_binding(repo, out, plan), {'runner_sha256': plan['runner_sha256']})
            (out / 'private-source-pycache').mkdir()  # New profile gate is opt-in.
            python = repo / 'python'
            python.write_text('fixture')
            with patch.object(subprocess, 'run', return_value=subprocess.CompletedProcess([], 0)) as submit:
                record = host.launch(repo, IDENTITY, run_user='ordinary', python=python, evidence_relative=RELATIVE)
            command = submit.call_args.args[0]
            worker_index = command.index('--') + 1
            self.assertEqual(command[worker_index:worker_index + 3],
                             [str(python), '-B', str(Path(host.__file__).resolve())])
            self.assertNotIn('-X', command)
            record.pop('runner_sha256')  # Existing legacy host admission remains readable.
            host.write_durable(out / 'host-admission.json', record)
            host.require_managed_host(out)
            self.assertNotIn('execution_profile', record)
            with patch.object(subprocess, 'call', return_value=0) as invoke:
                self.assertEqual(host.worker(repo, IDENTITY, evidence_relative=RELATIVE), 0)
            self.assertEqual(invoke.call_args.args[0], [sys.executable, '-B',
                str(repo / 'scripts/terminal_bench_pilot/run_autonomous_e2e.py'),
                '--execute', '--identity=' + IDENTITY, '--evidence-relative=' + RELATIVE])


POWERSHELL = shutil.which('pwsh') or shutil.which('powershell')


def ps_quote(value):
    return "'" + str(value).replace("'", "''") + "'"


@unittest.skipUnless(os.name == 'nt' and POWERSHELL, 'real Windows launcher parser/mocked scheduler')
class WindowsProfileLauncherTests(unittest.TestCase):
    def test_retained_launcher_accepts_bound_extra_controller_inventory(self):
        with tempfile.TemporaryDirectory(prefix='retained-profile-host-') as directory:
            repo = Path(directory).resolve()
            out, plan = fixture(repo, profile_name=host.RETAINED_GLM_EXECUTION_PROFILE)
            result, witness = self.invoke(repo)
            self.assertEqual(result.returncode, 0, result.stdout + result.stderr + str(witness))
            self.assertEqual((witness['registered'], witness['started'], witness['wsl']), (1,1,0))
            admission = json.loads((self.launch_root(repo)/'windows-launch-admission.json').read_text())
            self.assertEqual(admission['execution_profile'], host.RETAINED_GLM_EXECUTION_PROFILE)
            self.assertEqual(admission['execution_profile_sha256'], plan['execution_profile_sha256'])

    def test_repaired_launcher_accepts_bound_extra_controller_inventory(self):
        with tempfile.TemporaryDirectory(prefix='retained-profile-host-') as directory:
            repo = Path(directory).resolve()
            out, plan = fixture(repo, profile_name=host.REPAIRED_GLM_EXECUTION_PROFILE)
            result, witness = self.invoke(repo)
            self.assertEqual(result.returncode, 0, result.stdout + result.stderr + str(witness))
            self.assertEqual((witness['registered'], witness['started'], witness['wsl']), (1,1,0))
            admission = json.loads((self.launch_root(repo)/'windows-launch-admission.json').read_text())
            self.assertEqual(admission['execution_profile'], host.REPAIRED_GLM_EXECUTION_PROFILE)
            self.assertEqual(admission['execution_profile_sha256'], plan['execution_profile_sha256'])

    def invoke(self, repo, *, worker=False):
        witness = repo / 'scheduler-witness.json'
        # Replace every external scheduler/WSL command before invoking the real
        # script, so even a broken guard cannot create a service or paid process.
        code = """
$global:probe = @{ registered = 0; started = 0; wsl = 0 }
function New-ScheduledTaskAction { param($Execute,$Argument,$WorkingDirectory); $global:probe.action = @{ execute=$Execute; argument=$Argument; cwd=$WorkingDirectory }; @{} }
function New-ScheduledTaskPrincipal { param($UserId,$LogonType,$RunLevel); @{} }
function New-ScheduledTaskSettingsSet { param($ExecutionTimeLimit,$MultipleInstances,[switch]$AllowStartIfOnBatteries,[switch]$DontStopIfGoingOnBatteries,[switch]$Hidden); $global:probe.multiple_instances=$MultipleInstances; @{} }
function Register-ScheduledTask { param($TaskName,$Action,$Principal,$Settings); $global:probe.registered++ }
function Start-ScheduledTask { param($TaskName); $global:probe.started++ }
function wsl.exe { $global:probe.wsl++; $global:LASTEXITCODE=0 }
try { & LAUNCHER -Identity IDENTITY -EvidenceRelative experiment-evidence WORKER }
catch { $global:probe.error=$_.Exception.Message; exit 1 }
finally { [IO.File]::WriteAllText(WITNESS, ($global:probe | ConvertTo-Json -Depth 8)) }
"""
        code = code.replace('LAUNCHER', ps_quote(repo / 'scripts/terminal_bench_pilot/launch_independent_e2e.ps1'))
        code = code.replace('IDENTITY', ps_quote(IDENTITY)).replace('WORKER', '-Worker' if worker else '')
        code = code.replace('WITNESS', ps_quote(witness))
        result = subprocess.run([POWERSHELL, '-NoLogo', '-NoProfile', '-NonInteractive', '-Command', code],
                                capture_output=True, text=True, timeout=30)
        return result, json.loads(witness.read_text(encoding='utf-8-sig'))

    def launch_root(self, repo):
        suffix = hashlib.sha256(IDENTITY.encode()).hexdigest()[:24]
        return repo / RELATIVE / ('windows-host-' + suffix)

    def test_luna_launcher_binds_whitelisted_module_and_rechecks_worker(self):
        with tempfile.TemporaryDirectory(prefix='tb164-profile-host-') as directory:
            repo = Path(directory).resolve()
            out, plan = fixture(repo, profile_name=host.LUNA_EXECUTION_PROFILE)
            result, witness = self.invoke(repo)
            self.assertEqual(result.returncode, 0, result.stdout + result.stderr + str(witness))
            self.assertEqual((witness['registered'], witness['started'], witness['wsl']), (1, 1, 0))
            admission = json.loads((self.launch_root(repo) / 'windows-launch-admission.json').read_text())
            self.assertEqual(admission['execution_profile'], host.LUNA_EXECUTION_PROFILE)
            self.assertEqual(admission['execution_profile_sha256'], plan['execution_profile_sha256'])
            self.assertEqual(admission['runner_sha256'], plan['runner_sha256'])
            self.assertIn('-Worker -Identity ' + IDENTITY, witness['action']['argument'])
            (out / 'controller/terminal_bench_pilot/luna_long_profile.py').write_text('# drift')
            result, witness = self.invoke(repo, worker=True)
            self.assertNotEqual(result.returncode, 0)
            self.assertEqual(witness['wsl'], 0)
            self.assertFalse((self.launch_root(repo) / 'windows-host-started.json').exists())

    def test_luna_launcher_rejects_profile_substitution_and_paths_before_reservation(self):
        for invalid in ('next_long_profile.py', '../untrusted_profile.py', 'missing_selector'):
            with self.subTest(invalid=invalid), tempfile.TemporaryDirectory(prefix='tb164-profile-host-') as directory:
                repo = Path(directory).resolve()
                out, plan = fixture(repo, profile_name=host.LUNA_EXECUTION_PROFILE)
                if invalid == 'missing_selector':
                    plan.pop('execution_profile')
                    plan.pop('execution_profile_sha256')
                else:
                    plan['controller_sha256'][invalid] = plan['execution_profile_sha256']
                save_plan(out, plan)
                result, witness = self.invoke(repo)
                self.assertNotEqual(result.returncode, 0, result.stdout + result.stderr + str(witness))
                self.assertEqual((witness['registered'], witness['started'], witness['wsl']), (0, 0, 0))
                self.assertFalse(self.launch_root(repo).exists())

    def test_profile_or_runner_drift_rejects_before_reservation_and_scheduler(self):
        for field in ('execution_profile', 'execution_profile_sha256', 'runner_sha256', 'frozen', 'current', 'selector_missing'):
            with self.subTest(field=field), tempfile.TemporaryDirectory(prefix='tb162-profile-host-') as directory:
                repo = Path(directory).resolve()
                out, plan = fixture(repo)
                if field == 'selector_missing':
                    plan.pop('execution_profile')
                elif field in ('current', 'frozen'):
                    path = (repo / 'scripts/terminal_bench_pilot' if field == 'current' else out / 'controller/terminal_bench_pilot') / host.PROFILE_FILE
                    path.write_text('# drift')
                else:
                    plan[field] = 'unknown' if field == 'execution_profile' else '0' * 64
                save_plan(out, plan)
                result, witness = self.invoke(repo)
                self.assertNotEqual(result.returncode, 0, result.stdout + result.stderr)
                self.assertEqual((witness['registered'], witness['started'], witness['wsl']), (0, 0, 0))
                self.assertFalse(self.launch_root(repo).exists())

    def test_profile_admission_and_task_argv_bind_plan_then_worker_blocks_drift(self):
        with tempfile.TemporaryDirectory(prefix='tb162-profile-host-') as directory:
            repo = Path(directory).resolve()
            out, plan = fixture(repo)
            result, witness = self.invoke(repo)
            self.assertEqual(result.returncode, 0, result.stdout + result.stderr + str(witness))
            self.assertEqual((witness['registered'], witness['started'], witness['wsl']), (1, 1, 0))
            self.assertEqual(witness['multiple_instances'], 'IgnoreNew')
            self.assertIn('-Worker -Identity ' + IDENTITY, witness['action']['argument'])
            self.assertNotIn('execution-profile', witness['action']['argument'])
            admission = json.loads((self.launch_root(repo) / 'windows-launch-admission.json').read_text())
            for field in ('execution_profile', 'execution_profile_sha256', 'runner_sha256'):
                self.assertEqual(admission[field], plan[field])
            self.assertEqual(admission['plan_sha256'], host.digest(out / 'plan.json'))
            self.assertFalse(admission['automatic_restart'])
            (repo / 'scripts/terminal_bench_pilot' / host.PROFILE_FILE).write_text('# drift')
            result, witness = self.invoke(repo, worker=True)
            self.assertNotEqual(result.returncode, 0)
            self.assertEqual(witness['wsl'], 0)
            self.assertFalse((self.launch_root(repo) / 'windows-host-started.json').exists())

    def test_legacy_launcher_does_not_add_profile_or_change_selection_argv(self):
        with tempfile.TemporaryDirectory(prefix='tb162-profile-host-') as directory:
            repo = Path(directory).resolve()
            fixture(repo, profile=False)
            result, witness = self.invoke(repo)
            self.assertEqual(result.returncode, 0, result.stdout + result.stderr + str(witness))
            admission = json.loads((self.launch_root(repo) / 'windows-launch-admission.json').read_text())
            self.assertNotIn('execution_profile', admission)
            self.assertNotIn('execution_profile_sha256', admission)
            self.assertIn('-Worker -Identity ' + IDENTITY, witness['action']['argument'])


if __name__ == '__main__':
    unittest.main()
