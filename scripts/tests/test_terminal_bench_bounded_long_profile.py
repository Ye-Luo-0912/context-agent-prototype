"""Bounded Native execution reaches the original-task launcher without paid calls."""
from dataclasses import replace
import json
import importlib.util
from pathlib import Path
import sys
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT/'scripts'))
from terminal_bench_pilot import bounded_long_profile as profile
from terminal_bench_pilot import harbor_agent, run_autonomous_e2e as runner
from terminal_bench_pilot.outcome import summarize_trial
from scripts.tests.test_terminal_bench_next_long_profile import profile_fixture


class BoundedLongProfileTests(unittest.TestCase):
    def test_cumulative_budget_feedback_reaches_native_without_changing_budget(self):
        with tempfile.TemporaryDirectory() as directory:
            root=Path(directory)
            out,plan=profile_fixture(root,profile)
            plan['cumulative_budget_feedback']=True
            (out/'plan.json').write_text(json.dumps(plan))
            runner.preflight(out,root)
            config=runner.make_config(out,out/'task/live-database-cutover',root/plan['binary_relative'],out/'grants.json','127.0.0.1')
            self.assertEqual(config['agents'][0]['env']['OPENAI_CUMULATIVE_BUDGET_FEEDBACK'],'1')
            self.assertEqual((plan['max_attempts'],plan['input_cap'],plan['output_cap']),(460,16000000,3276800))
            bad={**plan,'cumulative_budget_feedback':'true'}
            with self.assertRaises(ValueError):
                runner.expected_policy(root,bad)
            plan.pop('cumulative_budget_feedback')
            (out/'plan.json').write_text(json.dumps(plan))
            legacy=runner.make_config(out,out/'task/live-database-cutover',root/plan['binary_relative'],out/'grants.json','127.0.0.1')
            self.assertNotIn('OPENAI_CUMULATIVE_BUDGET_FEEDBACK',legacy['agents'][0]['env'])

    def test_delegated_user_inputs_are_bound_readonly_and_reach_native_adapter(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            out, plan = profile_fixture(root, profile)
            replies = out/'user-replies.json'
            replies.write_text(json.dumps({'schema':'delegated-user-replies.v1','origin':'user_delegated_simulation',
                'replies':['Continue the existing task within the supplied grants.']}),encoding='utf-8')
            plan.update(user_input_simulation='preconfigured_user_delegated',simulated_user_replies={
                'path':'user-replies.json','sha256':runner.digest(replies),'count':1})
            (out/'plan.json').write_text(json.dumps(plan))
            runner.preflight(out, root)
            config=runner.make_config(out,out/'task/live-database-cutover',root/plan['binary_relative'],out/'grants.json','127.0.0.1')
            kwargs=config['agents'][0]['kwargs']
            self.assertEqual(kwargs['simulated_user_reply_file'],'/etc/context-agent/user-replies.json')
            mount=config['environment']['mounts'][-1]
            self.assertEqual((mount['source'],mount['read_only']),(str(replies),True))
            adapter=harbor_agent.PilotAgentConfig(grant_file='/etc/grants.json',harness_profile='autonomous_e2e',
                native_autonomous_execution=True,simulated_user_reply_file=kwargs['simulated_user_reply_file'])
            self.assertIn('--user-replies=/etc/context-agent/user-replies.json',harbor_agent.build_agent_argv(adapter))
            with self.assertRaises(harbor_agent.AdapterConfigurationError):
                harbor_agent.build_agent_argv(replace(adapter,native_autonomous_execution=False))
            for change in [{'count':2},{'count':True},{'sha256':'0'*64},{'path':'../other.json'}]:
                bad={**plan,'simulated_user_replies':{**plan['simulated_user_replies'],**change}}
                with self.subTest(change=change),self.assertRaises(ValueError):
                    runner.simulated_reply_policy(bad,out)
            replies.write_text('{"approve_all":true}')
            with self.assertRaises(ValueError):runner.preflight(out,root)

    def test_outcome_preserves_typed_stop_and_simulated_input_counts(self):
        with tempfile.TemporaryDirectory() as directory:
            root=Path(directory);logs=root/'agent/context-agent';logs.mkdir(parents=True)
            row={'kind':'session_end','status':'completed','exit':0,'task_completed':False,
                 'autonomous_stop_reason':'model_ready_for_review','simulated_user_inputs':{
                     'origin':'user_delegated_simulation','configured':1,'applied':1}}
            (logs/'events.jsonl').write_text(json.dumps(row)+'\n')
            outcome=summarize_trial(root)
            self.assertEqual(outcome['runtime']['autonomous_stop_reason'],'model_ready_for_review')
            self.assertEqual(outcome['runtime']['simulated_user_inputs']['applied'],1)
            self.assertEqual(outcome['grading_status'],'NO_GRADE')

    def test_bound_profile_preserves_budget_task_judge_and_reaches_native_flag(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            out, plan = profile_fixture(root, profile)
            facts = runner.preflight(out, root)
            self.assertEqual(facts['supplier_calls'], 0)
            config = runner.make_config(out, out/'task/live-database-cutover', root/plan['binary_relative'], out/'grants.json', '127.0.0.1')
            kwargs = config['agents'][0]['kwargs']
            self.assertIs(kwargs['native_autonomous_execution'], True)
            adapter = harbor_agent.PilotAgentConfig(grant_file='/etc/grants.json',
                harness_profile='autonomous_e2e', native_autonomous_execution=kwargs['native_autonomous_execution'],
                max_rounds=kwargs['max_rounds'], timeout_secs=kwargs['timeout_secs'])
            argv = harbor_agent.build_agent_argv(adapter)
            self.assertIn('--autonomous', argv)
            self.assertIn('--max-rounds=400', argv)
            self.assertIn('--timeout-secs=28800', argv)
            self.assertEqual(config['verifier'], {'disable': False})
            self.assertEqual(config['tasks'], [{'path':str(out/'task/live-database-cutover')}])
            self.assertEqual((plan['max_attempts'], plan['input_cap'], plan['output_cap']), (460, 16000000, 3276800))
            options = runner.relay_options(plan, out, '127.0.0.1')
            self.assertEqual((options['model'], options['required_service_tier'], options['upstream']),
                             ('gpt-6-luna', 'priority', 'http://127.0.0.1:8317/v1'))
            self.assertIn('only source changes under /app/api are transferred', harbor_agent.build_prompt_pipeline('original instruction', adapter))
            self.assertFalse((out/'admission.json').exists())

    def test_profile_cannot_downgrade_mode_or_import_closed_runtime(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            out, original = profile_fixture(root, profile)
            changes = [dict(native_autonomous_execution=False), dict(native_autonomous_execution='true'),
                       dict(runtime_parent='closed'), dict(continuation_parent='closed'),
                       dict(max_decisions=401), dict(service_tier='default'), dict(reasoning_effort='max')]
            for change in changes:
                plan = {**original, **change}
                (out/'plan.json').write_text(json.dumps(plan))
                with self.subTest(change=change), self.assertRaises((ValueError, RuntimeError)):
                    runner.preflight(out, root)
            plan = {key:value for key,value in original.items() if key != 'native_autonomous_execution'}
            with self.assertRaises(ValueError):
                runner.expected_policy(root, plan)
            plan = {key:value for key,value in original.items() if key != 'execution_profile'}
            with self.assertRaises((ValueError, RuntimeError)):
                runner.expected_policy(root, plan)

    def test_legacy_mode_keeps_one_turn_and_cold_or_unbounded_mode_is_refused(self):
        base = harbor_agent.PilotAgentConfig(grant_file='/etc/grants.json', harness_profile='autonomous_e2e')
        self.assertNotIn('--autonomous', harbor_agent.build_agent_argv(base))
        self.assertNotIn('Delivery boundary:', harbor_agent.build_prompt_pipeline('original', base))
        selected = replace(base, native_autonomous_execution=True)
        for config in [replace(selected, restore_latest=True), replace(selected, demo=True),
                       replace(selected, harness_profile='live_cutover'), replace(selected, native_autonomous_execution='true'),
                       replace(selected, max_rounds=10001), replace(selected, timeout_secs=86401)]:
            with self.subTest(config=config), self.assertRaises(harbor_agent.AdapterConfigurationError):
                harbor_agent.build_agent_argv(config)

    @unittest.skipUnless(importlib.util.find_spec('harbor') is not None, 'Harbor SDK is installed in the Linux test runtime')
    def test_harbor_sdk_roundtrip_and_actual_adapter_constructor_keep_mode(self):
        from harbor.models.job.config import JobConfig
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            out, plan = profile_fixture(root, profile)
            config = runner.make_config(out, out/'task/live-database-cutover', root/plan['binary_relative'], out/'grants.json', '127.0.0.1')
            restored = JobConfig.model_validate_json(runner.executable_config_json(JobConfig.model_validate(config)))
            self.assertIs(restored.agents[0].kwargs['native_autonomous_execution'], True)
            adapter = harbor_agent.ContextAgentTerminalBench(logs_dir=root/'adapter-logs', **restored.agents[0].kwargs)
            self.assertIs(adapter.config.native_autonomous_execution, True)
            self.assertIn('--autonomous', harbor_agent.build_agent_argv(adapter.config))


if __name__ == '__main__':
    unittest.main()
