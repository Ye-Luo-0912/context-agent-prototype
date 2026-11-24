"""The next launch profile must preserve boundaries and reject old paid settings."""
import copy
import builtins
import json
import os
from pathlib import Path
import py_compile
import shutil
import subprocess
import sys
import tempfile
import time
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from terminal_bench_pilot import next_long_profile as profile
from terminal_bench_pilot import run_autonomous_e2e as original


def profile_fixture(root, selected_profile=profile):
    """Synthetic bytes in a temporary directory, not an admitted paid identity."""
    out = root/'target/supplier-free-next-profile-fixture'
    task = out/'task/live-database-cutover'
    task.mkdir(parents=True)
    instruction = task/'instruction.md'
    instruction.write_text('synthetic original-task fixture\n', encoding='utf-8')
    lock = {'commit': '452bf305c6daa62fc59061d22133a7cbc7c1572e',
            'files': {'instruction.md': {'sha256': original.digest(instruction)}}}
    binary_relative = 'fixture-build/agent-tui'
    binary = root/binary_relative
    binary.parent.mkdir()
    binary.write_bytes(b'supplier-free fixture, not an ELF')
    grants = out/'grants.json'
    grants.write_text(json.dumps([{'expires_at_ms': int((time.time()+36000)*1000)}]))
    controller = out/'controller/terminal_bench_pilot'
    controller.mkdir(parents=True)
    files = original.execution_controller_files({'execution_profile': selected_profile.PROFILE})
    for name in files:
        shutil.copy2(Path(original.__file__).with_name(name), controller/name)
    hashes = {name: original.digest(controller/name) for name in files}
    profile_hash = hashes[original.EXECUTION_PROFILE_FILES[selected_profile.PROFILE]]
    overlay = out/'environment-cache-override.yaml'
    overlay.write_text(original.cached_compose_text(), encoding='utf-8')
    plan = {**selected_profile.policy(), 'identity': out.name, 'source_files': lock['files'],
            'binary_relative': binary_relative, 'binary_sha256': original.digest(binary),
            'grant_sha256': original.digest(grants), 'runner_sha256': original.digest(Path(original.__file__)),
            'cached_compose_sha256': original.digest(overlay),
            'execution_profile': selected_profile.PROFILE, 'execution_profile_sha256': profile_hash,
            'controller_sha256': hashes}
    (out/'plan.json').write_text(json.dumps(plan), encoding='utf-8')
    (out/'source-lock.json').write_text(json.dumps(lock), encoding='utf-8')
    return out, plan


class NextLongProfileTests(unittest.TestCase):
    def test_only_model_reasoning_and_explicit_default_policy_change(self):
        baseline = original.fixed_policy()
        policy = profile.policy()
        for key in baseline:
            if key not in ('model', 'reasoning_effort'):
                self.assertEqual(policy[key], baseline[key], key)
        self.assertEqual(policy['model'], 'gpt-6.1-sol')
        self.assertEqual(policy['reasoning_effort'], 'high')
        self.assertEqual(policy['service_tier'], 'default')
        self.assertEqual(original.fixed_policy(), baseline)
        options = profile.relay_options(policy, Path('/fixture'), '127.0.0.1')
        self.assertEqual(options['upstream'], 'http://127.0.0.1:8317/v1')
        self.assertIsNone(options['upstream_model'])
        self.assertEqual(options['model'], 'gpt-6.1-sol')
        self.assertEqual(options['required_service_tier'], 'default')
        self.assertEqual(options['max_requests'], 460)
        self.assertEqual(options['max_input_tokens_total'], 16000000)
        self.assertEqual(options['max_output_tokens_total'], 3276800)

    def test_drift_old_model_tier_route_resume_and_budget_are_rejected(self):
        for changes in (
            {'model': 'gpt-6-luna'}, {'reasoning_effort': 'max'},
            {'service_tier': 'priority'}, {'service_tier': 'fast'},
            {'service_tier': 'auto'}, {'gateway_profile': 'magpie'},
            {'gateway_upstream': 'http://127.0.0.1:8317/v1'},
            {'continuation_parent': 'old'}, {'runtime_parent': 'old'},
            {'quota_suspension_enabled': False}, {'quota_probe': {}}, {'quota_max_resumes': 0},
            {'max_attempts': 461}, {'max_decisions': 401}, {'agent_wall_seconds': 28801},
            {'external_failure_feedback': True}, {'restore_prior_task': True},
        ):
            with self.subTest(changes=changes), self.assertRaises(ValueError):
                profile.relay_options({**profile.policy(), **changes}, Path('/fixture'), '127.0.0.1')

    def test_runner_preflight_config_and_relay_select_profile_from_frozen_plan(self):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            out, plan = profile_fixture(root)
            facts = original.preflight(out, root)
            self.assertEqual(facts['supplier_calls'], 0)
            self.assertFalse(facts['provider_contacted'])
            expected = original.expected_policy(root, plan)
            self.assertEqual(expected['model'], 'gpt-6.1-sol')
            self.assertEqual(expected['execution_profile_sha256'], plan['execution_profile_sha256'])
            config = original.make_config(out, out/'task/live-database-cutover',
                                          root/plan['binary_relative'], out/'grants.json')
            self.assertEqual(config['agents'][0]['model_name'], 'gpt-6.1-sol')
            self.assertEqual(config['agents'][0]['env']['OPENAI_RESPONSES_REASONING_EFFORT'], 'high')
            self.assertEqual(config['agents'][0]['env']['OPENAI_SERVICE_TIER'], 'default')
            options = original.relay_options(plan, out, '127.0.0.1')
            self.assertEqual(options['model'], 'gpt-6.1-sol')
            self.assertEqual(options['upstream'], 'http://127.0.0.1:8317/v1')
            self.assertIsNone(options['upstream_model'])
            self.assertEqual(options['required_service_tier'], 'default')
            self.assertFalse((out/'admission.json').exists())

    def test_production_builders_reject_wrong_plan_policy_before_any_relay_is_built(self):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            out, plan = profile_fixture(root)
            for changes in (
                {'model': 'gpt-6-luna'}, {'reasoning_effort': 'max'}, {'service_tier': 'priority'},
                {'max_decisions': 401}, {'max_attempts': 461}, {'input_cap': 16000001},
                {'output_cap': 3276801}, {'agent_wall_seconds': 28801}, {'host_max_seconds': 32401},
                {'gateway_profile': 'magpie'}, {'gateway_upstream': profile.UPSTREAM},
                {'runtime_parent': 'closed-old-task'}, {'quota_probe': {}},
                {'execution_profile': 'unknown'}, {'execution_profile_sha256': '0'*64},
            ):
                with self.subTest(changes=changes):
                    changed = {**plan, **changes}
                    (out/'plan.json').write_text(json.dumps(changed), encoding='utf-8')
                    with self.assertRaises((ValueError, RuntimeError)):
                        original.preflight(out, root)
                    with self.assertRaises((ValueError, RuntimeError)):
                        original.make_config(out, out/'task/live-database-cutover',
                                             root/plan['binary_relative'], out/'grants.json')
                    with self.assertRaises((ValueError, RuntimeError)):
                        original.relay_options(changed, out, '127.0.0.1')

    def test_frozen_current_or_orphaned_profile_hash_drift_is_rejected(self):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            out, plan = profile_fixture(root)
            frozen = out/'controller/terminal_bench_pilot/next_long_profile.py'
            original_bytes = frozen.read_bytes()
            frozen.write_bytes(original_bytes+b'\n# drift\n')
            with self.assertRaisesRegex(RuntimeError, 'frozen execution profile hash drift'):
                original.preflight(out, root)
            with self.assertRaisesRegex(RuntimeError, 'frozen execution profile hash drift'):
                original.relay_options(plan, out, '127.0.0.1')
            frozen.write_bytes(original_bytes)
            real_digest = original.digest
            current = Path(original.__file__).with_name('next_long_profile.py').resolve()
            def changed_current_digest(path):
                return '0'*64 if Path(path).resolve() == current else real_digest(path)
            with patch.object(original, 'digest', side_effect=changed_current_digest):
                with self.assertRaisesRegex(RuntimeError, 'current execution profile hash drift'):
                    original.preflight(out, root)
            for removed in ('execution_profile', 'execution_profile_sha256'):
                changed = {key: value for key, value in plan.items() if key != removed}
                with self.assertRaisesRegex(RuntimeError, 'profile'):
                    original.relay_options(changed, out, '127.0.0.1')

    def test_profile_bytes_are_checked_before_import_and_cached_foreign_origin_is_rejected(self):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            out, plan = profile_fixture(root)
            actual_import = builtins.__import__
            def prohibit_profile_import(name, globals=None, locals=None, fromlist=(), level=0):
                if name == 'terminal_bench_pilot' and 'next_long_profile' in (fromlist or ()):
                    raise AssertionError('unverified profile was imported')
                return actual_import(name, globals, locals, fromlist, level)
            actual_module_import = original.importlib.import_module
            def prohibit_profile_module_import(name, package=None):
                if name == 'terminal_bench_pilot.next_long_profile':
                    raise AssertionError('unverified profile was imported')
                return actual_module_import(name, package)
            bad = {**plan, 'execution_profile_sha256': '0'*64}
            with patch('builtins.__import__', side_effect=prohibit_profile_import), \
                    patch.object(original.importlib, 'import_module', side_effect=prohibit_profile_module_import):
                with self.assertRaisesRegex(RuntimeError, 'current execution profile hash drift'):
                    original.relay_options(bad, out, '127.0.0.1')
                frozen = out/'controller/terminal_bench_pilot/next_long_profile.py'
                frozen.write_bytes(frozen.read_bytes()+b'\n# synthetic drift\n')
                with self.assertRaisesRegex(RuntimeError, 'frozen execution profile hash drift'):
                    original.relay_options(plan, out, '127.0.0.1')
            shutil.copy2(Path(profile.__file__), frozen)
            package = sys.modules['terminal_bench_pilot']
            with patch.object(package, '__path__', [str(out/'foreign')]):
                with patch('builtins.__import__', side_effect=prohibit_profile_import), \
                        patch.object(original.importlib, 'import_module', side_effect=prohibit_profile_module_import):
                    with self.assertRaisesRegex(RuntimeError, 'package path drift'):
                        original.relay_options(plan, out, '127.0.0.1')
            with patch.object(profile, '__file__', str(out/'foreign-next-long.py')):
                with self.assertRaisesRegex(RuntimeError, 'module origin drift'):
                    original.relay_options(plan, out, '127.0.0.1')

    def test_new_profile_requires_the_complete_exact_controller_inventory_and_frozen_bytes(self):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            out, plan = profile_fixture(root)
            for name in original.PROFILE_CONTROLLER_FILES:
                with self.subTest(missing=name):
                    changed = copy.deepcopy(plan)
                    del changed['controller_sha256'][name]
                    with self.assertRaisesRegex(RuntimeError, 'controller|profile'):
                        original.relay_options(changed, out, '127.0.0.1')
                frozen = out/'controller/terminal_bench_pilot'/name
                before = frozen.read_bytes()
                frozen.write_bytes(before+b'\n# synthetic controller drift\n')
                with self.subTest(drift=name), self.assertRaisesRegex(RuntimeError, 'source drift|hash drift'):
                    original.relay_options(plan, out, '127.0.0.1')
                frozen.write_bytes(before)
            changed = copy.deepcopy(plan)
            changed['controller_sha256']['foreign-extra.py'] = '0'*64
            with self.assertRaisesRegex(RuntimeError, 'inventory drift'):
                original.relay_options(changed, out, '127.0.0.1')
            actual_digest = original.digest
            selected = Path(original.__file__).with_name('outcome.py').resolve()
            def changed_digest(path):
                return '0'*64 if Path(path).resolve() == selected else actual_digest(path)
            with patch.object(original, 'digest', side_effect=changed_digest):
                with self.assertRaisesRegex(RuntimeError, 'current execution controller source drift: outcome.py'):
                    original.relay_options(plan, out, '127.0.0.1')

    def test_fresh_process_rejects_foreign_cached_controller_despite_prepended_frozen_path(self):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            out, _ = profile_fixture(root)
            script = """import json,sys,types
from pathlib import Path
sys.path.insert(0,sys.argv[1])
from terminal_bench_pilot import run_autonomous_e2e as runner
out=Path(sys.argv[2]); plan=json.loads((out/'plan.json').read_text())
sys.path.insert(0,str(out/'controller'))
fake=types.ModuleType('terminal_bench_pilot.credential_relay')
fake.__file__=str(out/'foreign/credential_relay.py')
sys.modules[fake.__name__]=fake
try: runner.relay_options(plan,out,'127.0.0.1')
except RuntimeError as failure:
    assert 'module origin drift' in str(failure), str(failure)
    print('foreign cached controller rejected before factory')
else: raise AssertionError('foreign cached controller was accepted')
"""
            result = subprocess.run([sys.executable, '-B', '-c', script,
                str(Path(original.__file__).resolve().parents[1]), str(out)], capture_output=True, text=True)
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertIn('rejected before factory', result.stdout)

    def test_source_isolation_blocks_existing_pyc_that_B_alone_would_read(self):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            probe = root/'probe'
            probe.mkdir()
            source = probe/'cache_probe.py'
            source.write_text("VALUE = 'poison!'\n", encoding='utf-8')
            py_compile.compile(str(source), doraise=True)
            metadata = source.stat()
            source.write_text("VALUE = 'trusted'\n", encoding='utf-8')
            os.utime(source, ns=(metadata.st_atime_ns, metadata.st_mtime_ns))
            script = 'import sys;sys.path.insert(0,sys.argv[1]);import cache_probe;print(cache_probe.VALUE)'
            legacy = subprocess.run([sys.executable, '-B', '-c', script, str(probe)], capture_output=True, text=True)
            self.assertEqual(legacy.returncode, 0, legacy.stderr)
            self.assertEqual(legacy.stdout.strip(), 'poison!')
            out = root/'isolated-fixture'
            out.mkdir()
            prefix = out/'private-source-pycache'
            isolated_script = """import sys
from pathlib import Path
sys.path.insert(0,sys.argv[1])
from terminal_bench_pilot import run_autonomous_e2e as runner
runner._require_profile_source_isolation(Path(sys.argv[2]))
sys.path.insert(0,sys.argv[3]);import cache_probe;print(cache_probe.VALUE)
"""
            args = ['-c', isolated_script, str(Path(original.__file__).resolve().parents[1]), str(out), str(probe)]
            denied = subprocess.run([sys.executable, '-B', *args], capture_output=True, text=True)
            self.assertNotEqual(denied.returncode, 0)
            self.assertIn('source-only Python isolation required', denied.stderr)
            accepted = subprocess.run([sys.executable, '-B', '-X', 'pycache_prefix='+str(prefix), *args],
                                      capture_output=True, text=True)
            self.assertEqual(accepted.returncode, 0, accepted.stderr)
            self.assertEqual(accepted.stdout.strip(), 'trusted')
            self.assertFalse(prefix.exists())
            prefix.mkdir()
            denied_existing = subprocess.run([sys.executable, '-B', '-X', 'pycache_prefix='+str(prefix), *args],
                                             capture_output=True, text=True)
            self.assertNotEqual(denied_existing.returncode, 0)
            self.assertIn('source-only Python isolation required', denied_existing.stderr)

    def test_prepare_invalid_profile_inputs_fail_before_creating_any_directory(self):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            for changes in (
                {'execution_profile': 'unknown'}, {'service_tier': 'priority'},
                {'service_tier': 'fast'}, {'gateway_profile': 'magpie'},
                {'continuation_parent': 'closed'}, {'candidate_bundle': '/unused'},
                {'runtime_parent': 'closed'}, {'continuation_observations': '/unused'},
                {'quota_management_config': '/unused'}, {'quota_account_fingerprint': 'unused'},
            ):
                with self.subTest(changes=changes), self.assertRaises(ValueError):
                    original.prepare(root, 'supplier-free-not-a-paid-id',
                                     **{'execution_profile': profile.PROFILE, **changes})
                self.assertEqual(list(root.iterdir()), [])

    def test_execution_profile_cli_selection_is_preparation_only(self):
        result = subprocess.run([sys.executable, '-B', original.__file__,
                                 '--execution-profile='+profile.PROFILE], capture_output=True, text=True)
        self.assertEqual(result.returncode, 2)
        self.assertIn('only during fresh preparation', result.stderr)

    def test_synthetic_preparation_freezes_new_profile_and_legacy_plan_stays_absent(self):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            scripts = root/'scripts/terminal_bench_pilot'
            scripts.mkdir(parents=True)
            source = root/'synthetic-source/live-database-cutover'
            source.mkdir(parents=True)
            instruction = source/'instruction.md'
            instruction.write_text('synthetic original-task source only\n', encoding='utf-8')
            lock = {'commit': '452bf305c6daa62fc59061d22133a7cbc7c1572e', 'task_tree_sha1': 'synthetic',
                    'files': {'instruction.md': {'sha256': original.digest(instruction)}}}
            (source.parent/'source-lock.json').write_text(json.dumps(lock), encoding='utf-8')
            for name in ('__init__.py', 'harbor_agent.py', 'credential_relay.py', 'outcome.py',
                         'passive_observer.py', 'independent_host.py', 'cached_original_environment.py',
                         'network_reservation.py', 'evidence_paths.py', 'quota_suspension.py',
                         'launch_independent_e2e.ps1', 'next_long_profile.py'):
                shutil.copy2(Path(original.__file__).with_name(name), scripts/name)
            binary = root/'fixture-build/agent-tui'
            binary.parent.mkdir()
            binary.write_bytes(b'synthetic executable fixture, never run')
            for selected, identity in ((profile.PROFILE, 'tb162-autonomous-e2e-synthetic-profile-fixture'),
                                       (None, 'tb162-autonomous-e2e-synthetic-legacy-fixture')):
                out = original.prepare(root, identity, binary_relative='fixture-build/agent-tui',
                                       source_relative='synthetic-source', execution_profile=selected)
                plan = json.loads((out/'plan.json').read_text(encoding='utf-8'))
                if selected:
                    self.assertEqual(plan['execution_profile'], profile.PROFILE)
                    self.assertEqual(plan['execution_profile_sha256'], original.digest(Path(profile.__file__)))
                    self.assertEqual(plan['controller_sha256']['next_long_profile.py'], plan['execution_profile_sha256'])
                    self.assertEqual(plan['service_tier'], 'default')
                    preview = json.loads((out/'harbor-config-preview.json').read_text())
                    self.assertEqual(preview['agents'][0]['model_name'], 'gpt-6.1-sol')
                else:
                    self.assertNotIn('execution_profile', plan)
                    self.assertNotIn('execution_profile_sha256', plan)
                    self.assertNotIn('next_long_profile.py', plan['controller_sha256'])
                    self.assertEqual(plan['model'], 'gpt-6-luna')
                    self.assertNotIn('service_tier', plan)
                self.assertFalse((out/'admission.json').exists())

    def test_original_task_judge_grants_and_bounds_unchanged_in_final_config(self):
        with tempfile.TemporaryDirectory() as folder:
            out = Path(folder)
            plan = profile.policy()
            (out / 'plan.json').write_text(json.dumps(plan), encoding='utf-8')
            (out / 'source-lock.json').write_text('{"files":{"instruction.md":{"sha256":"fixture"}}}', encoding='utf-8')
            args = (out, out / 'task/live-database-cutover', out / 'agent-tui', out / 'grants.json')
            old = original.make_config(*args)
            actual = profile.make_config(plan, *args)
            self.assertEqual(actual['tasks'], old['tasks'])
            self.assertEqual(actual['verifier'], {'disable': False})
            self.assertEqual(actual['environment'], old['environment'])
            self.assertEqual(actual['agents'][0]['kwargs'], old['agents'][0]['kwargs'])
            self.assertEqual(actual['agents'][0]['override_timeout_sec'], 28800)
            self.assertEqual(actual['agents'][0]['env']['OPENAI_MODEL'], 'gpt-6.1-sol')
            self.assertEqual(actual['agents'][0]['env']['OPENAI_SERVICE_TIER'], 'default')
            self.assertEqual(actual['agents'][0]['env']['OPENAI_RESPONSES_REASONING_EFFORT'], 'high')
            bad = copy.deepcopy(plan)
            bad['unfrozen_field'] = True
            with self.assertRaisesRegex(ValueError, 'differs'):
                profile.make_config(bad, *args)

    def test_real_relay_capture_rejects_fast_priority_auto_and_historical_model_before_forward(self):
        result = profile.capture()
        self.assertEqual(result['supplier_calls'], 0)
        self.assertFalse(result['paid_identity_created'])
        self.assertFalse(result['native_agent_executed'])
        self.assertEqual(result['pre_forward_rejections'],
                         {'fast': 400, 'priority': 400, 'auto': 400, 'historical_model': 400})
        body = result['final_fixture_upstream_request']['body']
        self.assertEqual(body['model'], 'gpt-6.1-sol')
        self.assertEqual(body['reasoning'], {'effort': 'high'})
        self.assertEqual(body['service_tier'], 'default')
        self.assertEqual(body['max_output_tokens'], 16384)
        self.assertEqual(result['fixture_ledger']['attempts_admitted'], 1)
        self.assertTrue(result['fixture_ledger']['usage_complete'])
        self.assertIn('--context=dynamic', result['native_argv'])
        self.assertIn('--max-rounds=400', result['native_argv'])
        self.assertFalse(any(arg.startswith('--restore=') for arg in result['native_argv']))


if __name__ == '__main__':
    unittest.main()
