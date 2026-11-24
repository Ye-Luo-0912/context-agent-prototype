"""Magpie GLM keeps its provider-qualified route and original trial bounds."""
from pathlib import Path
import json
import shutil
import tempfile
import unittest

from scripts.tests.test_terminal_bench_next_long_profile import profile_fixture
from terminal_bench_pilot import run_autonomous_e2e as runner, independent_host as host
from terminal_bench_pilot import magpie_glm_max_profile as profile


class MagpieGlmMaxProfileTests(unittest.TestCase):
    def test_native_and_production_relay_select_glm_max(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            out, plan = profile_fixture(root, profile)
            self.assertTrue(runner.preflight(out, root)['relay_configuration_validated'])
            config = runner.make_config(out, out/'task/live-database-cutover', root/plan['binary_relative'], out/'grants.json', '127.0.0.1')
            agent = config['agents'][0]
            self.assertEqual(agent['model_name'], 'zcode/GLM-5.3-Flash')
            self.assertEqual(agent['env']['OPENAI_MODEL'], 'zcode/GLM-5.3-Flash')
            self.assertEqual(agent['env']['OPENAI_RESPONSES_REASONING_EFFORT'], 'max')
            self.assertEqual(agent['env']['OPENAI_SERVICE_TIER'], 'default')
            self.assertEqual(agent['env']['OPENAI_MAX_OUTPUT_TOKENS'],'65536')
            self.assertEqual(agent['env']['OPENAI_CONTEXT_WINDOW'],'131072')
            self.assertEqual(plan['estimated_input_budget'],45875)
            self.assertEqual(plan['send_budget_window'],111411)
            options = runner.relay_options(plan, out, '127.0.0.1')
            self.assertEqual(options['model'], 'zcode/GLM-5.3-Flash')
            self.assertEqual(options['upstream_model'], 'zcode/GLM-5.3-Flash')
            self.assertEqual(options['upstream'], 'http://127.0.0.1:3425/v1')
            self.assertEqual(options['required_service_tier'], 'default')
            self.assertEqual(options['responses_tool_item_id_policy'], 'recorded_call_id_alias')
            self.assertNotIn('normalize_magpie_tool_item_ids', options)
            self.assertEqual(options['max_output_tokens'],65536)
            self.assertEqual(options['max_reported_output_tokens_per_request'],98304)
            self.assertEqual(options['max_reported_total_tokens_per_request'],131072)
            self.assertEqual([plan[k] for k in ['max_decisions','max_attempts','input_cap','output_cap','agent_wall_seconds','host_max_seconds']], [400,460,16000000,3276800,28800,32400])
            self.assertEqual(host.EXECUTION_PROFILE_FILES[profile.PROFILE], 'magpie_glm_max_profile.py')

    def test_route_model_effort_and_caps_cannot_downgrade(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            out, plan = profile_fixture(root, profile)
            for change in [{'gateway_profile':'cli-proxy-api'}, {'gateway_upstream_model':'codex/gpt-6-luna'}, {'model':'gpt-6-luna'}, {'reasoning_effort':'high'}, {'service_tier':'priority'}, {'normalize_magpie_tool_item_ids':True}, {'responses_tool_item_id_policy':'strict'}, {'per_request_requested_output_tokens':16384}, {'context_window':65536}, {'per_request_output_usage_limit':24576}, {'max_decisions':401}, {'runtime_parent':'closed'}]:
                (out/'plan.json').write_text(json.dumps({**plan, **change}), encoding='utf-8')
                with self.subTest(change=change), self.assertRaises((ValueError, RuntimeError)):
                    runner.preflight(out, root)

    def test_actual_prepare_retains_glm_instead_of_legacy_magpie_codex_mapping(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            existing, _ = profile_fixture(root, profile)
            source = root/'original-source'
            source.mkdir()
            shutil.copytree(existing/'task/live-database-cutover', source/'live-database-cutover')
            lock = json.loads((existing/'source-lock.json').read_text())
            lock['task_tree_sha1'] = '0'*40
            (source/'source-lock.json').write_text(json.dumps(lock))
            scripts = root/'scripts/terminal_bench_pilot'
            scripts.mkdir(parents=True)
            for file in Path(runner.__file__).parent.glob('*.py'):
                shutil.copy2(file, scripts/file.name)
            shutil.copy2(Path(runner.__file__).with_name('launch_independent_e2e.ps1'), scripts/'launch_independent_e2e.ps1')
            out = runner.prepare(root, 'tb999-autonomous-e2e-magpie-glm-local', binary_relative='fixture-build/agent-tui', source_relative='original-source', execution_profile=profile.PROFILE, gateway_profile='magpie', service_tier='default')
            plan = json.loads((out/'plan.json').read_text())
            self.assertEqual(plan['gateway_upstream_model'], 'zcode/GLM-5.3-Flash')
            self.assertEqual(plan['model'], 'zcode/GLM-5.3-Flash')
            self.assertTrue(runner.preflight(out, root)['relay_configuration_validated'])
            self.assertFalse((out/'admission.json').exists())

    def test_wrong_gateway_refuses_before_identity_reservation(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            identity = 'tb999-autonomous-e2e-wrong-route-local'
            with self.assertRaises(ValueError):
                runner.prepare(root, identity, execution_profile=profile.PROFILE, gateway_profile='cli-proxy-api')
            self.assertFalse((root/'target'/identity).exists())


if __name__ == '__main__':
    unittest.main()
