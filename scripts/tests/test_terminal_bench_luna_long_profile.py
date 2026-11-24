"""Luna fast-window profile is explicit and cannot redirect the prepared Sol profile."""
import json
from pathlib import Path
import shutil
import sys
import tempfile
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from terminal_bench_pilot import luna_long_profile as luna
from terminal_bench_pilot import next_long_profile as sol
from terminal_bench_pilot import run_autonomous_e2e as runner
from scripts.tests.test_terminal_bench_next_long_profile import profile_fixture


class LunaLongProfileTests(unittest.TestCase):
    def test_luna_high_priority_reaches_actual_runner_policy_config_and_relay(self):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            out, plan = profile_fixture(root, luna)
            facts = runner.preflight(out, root)
            self.assertEqual(facts['supplier_calls'], 0)
            expected = runner.expected_policy(root, plan)
            self.assertEqual(expected['model'], 'gpt-6-luna')
            self.assertEqual(expected['reasoning_effort'], 'high')
            self.assertEqual(expected['service_tier'], 'priority')
            self.assertEqual(expected['execution_profile'], luna.PROFILE)
            config = runner.make_config(out, out/'task/live-database-cutover',
                                        root/plan['binary_relative'], out/'grants.json')
            baseline = runner._legacy_make_config(out, out/'task/live-database-cutover',
                                                  root/plan['binary_relative'], out/'grants.json')
            self.assertEqual(config['tasks'], baseline['tasks'])
            self.assertEqual(config['verifier'], {'disable': False})
            self.assertEqual(config['environment'], baseline['environment'])
            self.assertEqual(config['agents'][0]['kwargs'], baseline['agents'][0]['kwargs'])
            env = config['agents'][0]['env']
            self.assertEqual((env['OPENAI_MODEL'], env['OPENAI_RESPONSES_REASONING_EFFORT'],
                              env['OPENAI_SERVICE_TIER']), ('gpt-6-luna', 'high', 'priority'))
            relay = runner.relay_options(plan, out, '127.0.0.1')
            self.assertEqual((relay['model'], relay['required_service_tier'], relay['upstream']),
                             ('gpt-6-luna', 'priority', 'http://127.0.0.1:8317/v1'))
            self.assertEqual((plan['max_decisions'], relay['max_requests'], relay['max_input_tokens_total'],
                relay['max_output_tokens_total'], plan['agent_wall_seconds'], plan['host_max_seconds']),
                (400, 460, 16000000, 3276800, 28800, 32400))
            self.assertFalse((out/'admission.json').exists())

    def test_registry_keeps_two_exact_independent_eleven_file_inventories(self):
        sol_files = runner.execution_controller_files({'execution_profile': sol.PROFILE})
        luna_files = runner.execution_controller_files({'execution_profile': luna.PROFILE})
        self.assertEqual(len(sol_files), 11)
        self.assertEqual(len(luna_files), 11)
        self.assertEqual(set(sol_files)-set(luna_files), {'next_long_profile.py'})
        self.assertEqual(set(luna_files)-set(sol_files), {'luna_long_profile.py'})
        self.assertEqual(sol.policy()['model'], 'gpt-6.1-sol')
        self.assertEqual(sol.policy()['service_tier'], 'default')
        for selector in ('../luna_long_profile.py', 'unknown', None):
            with self.assertRaises(ValueError):
                runner.execution_controller_files({'execution_profile': selector})

    def test_wrong_luna_model_tier_budget_route_restore_or_profile_file_is_rejected(self):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            out, plan = profile_fixture(root, luna)
            for changes in (
                {'model': 'gpt-6.1-sol'}, {'reasoning_effort': 'max'}, {'service_tier': 'default'},
                {'service_tier': 'fast'}, {'service_tier': 'auto'}, {'max_decisions': 401},
                {'max_attempts': 461}, {'input_cap': 16000001}, {'output_cap': 3276801},
                {'agent_wall_seconds': 28801}, {'host_max_seconds': 32401},
                {'gateway_profile': 'magpie'}, {'runtime_parent': 'closed'},
                {'quota_suspension_enabled': False}, {'execution_profile': sol.PROFILE},
                {'execution_profile_sha256': '0'*64},
            ):
                with self.subTest(changes=changes):
                    changed = {**plan, **changes}
                    (out/'plan.json').write_text(json.dumps(changed), encoding='utf-8')
                    with self.assertRaises((ValueError, RuntimeError)):
                        runner.preflight(out, root)
                    with self.assertRaises((ValueError, RuntimeError)):
                        runner.relay_options(changed, out, '127.0.0.1')
            frozen = out/'controller/terminal_bench_pilot/luna_long_profile.py'
            frozen.write_bytes(frozen.read_bytes()+b'\n# drift\n')
            with self.assertRaisesRegex(RuntimeError, 'frozen execution profile hash drift'):
                runner.relay_options(plan, out, '127.0.0.1')

    def test_luna_hash_is_verified_before_import_and_selector_cannot_be_removed(self):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            out, plan = profile_fixture(root, luna)
            with patch.object(runner.importlib, 'import_module', side_effect=AssertionError('unverified import')):
                with self.assertRaisesRegex(RuntimeError, 'current execution profile hash drift'):
                    runner.relay_options({**plan, 'execution_profile_sha256': '0'*64}, out, '127.0.0.1')
            del plan['execution_profile']
            with self.assertRaisesRegex(RuntimeError, 'orphaned execution profile'):
                runner.relay_options(plan, out, '127.0.0.1')

    def test_luna_preparation_automatically_pins_priority_and_copies_only_luna_module(self):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            scripts = root/'scripts/terminal_bench_pilot'
            scripts.mkdir(parents=True)
            source = root/'synthetic-source/live-database-cutover'
            source.mkdir(parents=True)
            instruction = source/'instruction.md'
            instruction.write_text('synthetic source; not original task\n', encoding='utf-8')
            lock = {'commit': '452bf305c6daa62fc59061d22133a7cbc7c1572e', 'task_tree_sha1': 'synthetic',
                    'files': {'instruction.md': {'sha256': runner.digest(instruction)}}}
            (source.parent/'source-lock.json').write_text(json.dumps(lock), encoding='utf-8')
            files = runner.execution_controller_files({'execution_profile': luna.PROFILE})
            for name in files+('launch_independent_e2e.ps1',):
                shutil.copy2(Path(runner.__file__).with_name(name), scripts/name)
            binary = root/'fixture-build/agent-tui'
            binary.parent.mkdir()
            binary.write_bytes(b'synthetic fixture; never execute')
            out = runner.prepare(root, 'tb164-autonomous-e2e-synthetic-luna-fixture',
                binary_relative='fixture-build/agent-tui', source_relative='synthetic-source',
                execution_profile=luna.PROFILE)
            plan = json.loads((out/'plan.json').read_text(encoding='utf-8'))
            self.assertEqual(plan['execution_profile'], luna.PROFILE)
            self.assertEqual(plan['service_tier'], 'priority')
            self.assertEqual(plan['execution_profile_sha256'], runner.digest(Path(luna.__file__)))
            self.assertEqual(set(plan['controller_sha256']), set(files))
            self.assertNotIn('next_long_profile.py', plan['controller_sha256'])
            self.assertFalse((out/'admission.json').exists())
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            for tier in ('default', 'fast', 'auto'):
                with self.assertRaises(ValueError):
                    runner.prepare(root, execution_profile=luna.PROFILE, service_tier=tier)
                self.assertEqual(list(root.iterdir()), [])


if __name__ == '__main__':
    unittest.main()
