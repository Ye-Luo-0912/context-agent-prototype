"""The next Terra window binds medium reasoning without relaxing its limits."""
from pathlib import Path
import json
import tempfile
import unittest

from scripts.tests.test_terminal_bench_next_long_profile import profile_fixture
from terminal_bench_pilot import run_autonomous_e2e as runner, independent_host as host
from terminal_bench_pilot import terra_medium_profile as profile


class TerraMediumProfileTests(unittest.TestCase):
    def test_medium_reaches_native_env_and_production_relay(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            out, plan = profile_fixture(root, profile)
            facts = runner.preflight(out, root)
            self.assertTrue(facts['relay_configuration_validated'])
            config = runner.make_config(out, out/'task/live-database-cutover', root/plan['binary_relative'], out/'grants.json', '127.0.0.1')
            agent = config['agents'][0]
            self.assertEqual(agent['model_name'], 'gpt-6.1-terra')
            self.assertEqual(agent['env']['OPENAI_RESPONSES_REASONING_EFFORT'], 'medium')
            self.assertEqual(agent['env']['OPENAI_SERVICE_TIER'], 'priority')
            options = runner.relay_options(plan, out, '127.0.0.1')
            self.assertEqual(options['model'], 'gpt-6.1-terra')
            self.assertEqual(options['required_service_tier'], 'priority')
            self.assertEqual([plan[k] for k in ['max_decisions','max_attempts','input_cap','output_cap','agent_wall_seconds','host_max_seconds']], [400,460,16000000,3276800,28800,32400])
            self.assertEqual(host.EXECUTION_PROFILE_FILES[profile.PROFILE], 'terra_medium_profile.py')
            launcher = (Path(__file__).resolve().parents[1]/'terminal_bench_pilot/launch_independent_e2e.ps1').read_text(encoding='utf-8')
            self.assertIn("'bounded-long-terra-medium-priority-v1' = 'terra_medium_profile.py'", launcher)

    def test_reasoning_and_budget_cannot_drift_from_medium_window(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            out, plan = profile_fixture(root, profile)
            for change in [{'reasoning_effort':'high'}, {'reasoning_effort':'low'}, {'max_decisions':401}, {'model':'gpt-6-luna'}, {'runtime_parent':'finished'}]:
                altered = {**plan, **change}
                (out/'plan.json').write_text(json.dumps(altered), encoding='utf-8')
                with self.subTest(change=change), self.assertRaises((ValueError, RuntimeError)):
                    runner.preflight(out, root)

    def test_delegated_input_stays_bound_and_readonly(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            out, plan = profile_fixture(root, profile)
            replies = out/'user-replies.json'
            replies.write_text(json.dumps({'schema':'delegated-user-replies.v1','origin':'user_delegated_simulation','replies':['Continue within the existing task and Core grants.']}), encoding='utf-8')
            plan.update(user_input_simulation='preconfigured_user_delegated',simulated_user_replies={'path':'user-replies.json','sha256':runner.digest(replies),'count':1})
            (out/'plan.json').write_text(json.dumps(plan), encoding='utf-8')
            runner.preflight(out, root)
            config = runner.make_config(out, out/'task/live-database-cutover', root/plan['binary_relative'], out/'grants.json', '127.0.0.1')
            self.assertEqual(config['agents'][0]['env']['OPENAI_RESPONSES_REASONING_EFFORT'], 'medium')
            self.assertEqual(config['agents'][0]['kwargs']['simulated_user_reply_file'], '/etc/context-agent/user-replies.json')
            self.assertTrue(config['environment']['mounts'][-1]['read_only'])


if __name__ == '__main__':
    unittest.main()
