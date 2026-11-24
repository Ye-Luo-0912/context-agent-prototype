"""Long campaign cadence must preserve the Runtime/permission boundaries."""
import json
from pathlib import Path
import re
import shlex
import sys
import tempfile
from types import SimpleNamespace
import unittest
from unittest.mock import patch

sys.path.insert(0,str(Path(__file__).resolve().parents[1]))
from terminal_bench_pilot.long_campaign import CampaignProgress, ContextAgentLongCampaign
from terminal_bench_pilot.harbor_agent import ContextAgentTerminalBench, AdapterConfigurationError


class ProgressTests(unittest.TestCase):
    def test_early_pass_is_not_long_duration_acceptance_and_edit_invalidates_prior_passes(self):
        state = CampaignProgress(2)
        state.observe('a',True); state.observe('a',True)
        self.assertFalse(state.ready(10,20)); self.assertTrue(state.ready(20,20))
        state.observe('b',False)
        self.assertFalse(any(state.validated)); self.assertFalse(state.ready(30,20))


class Environment:
    def __init__(self):
        self.turn = 0; self.probes = 0; self.denied = False
    async def exec(self, command, **kwargs):
        if 'compile(source' in command:
            self.probes += 1
            code = shlex.split(command)[2]
            step = int(re.search(r"'--step', '(\d+)'",code)[1])
            return SimpleNamespace(return_code=0,stderr='',stdout=json.dumps({'schema':'agent.public-campaign-probe.v1',
                'passed':True,'candidate_sha256':'a'*64,'step':step,'phase':'test'}))
        return SimpleNamespace(return_code=0,stderr='',stdout='')


class Agent(ContextAgentLongCampaign):
    async def _observation(self, env, offset):
        task = self.expected_task_id
        return {'model_started':env.turn,'bytes':env.turn,'events_sha256':'b'*64,
            'session_end':{'task_id':task,'task_id_at_start':task,'task_id_observed':True,'status':'completed',
                           'approval_denied':env.denied,'task_completed':False,'checkpoint_saved':True}}


class CampaignTests(unittest.IsolatedAsyncioTestCase):
    async def test_fixed_steps_advance_automatically_without_new_task_or_fresh_budget(self):
        async def model(agent, instruction, env, context):
            env.turn += 1; agent._last_segment_exit = 0
        with tempfile.TemporaryDirectory() as directory:
            env = Environment(); task = '51020c70-3428-4553-8dc8-46048c68ead6'
            agent = Agent(logs_dir=Path(directory),grant_file='/etc/g.json',harness_profile='migration_failure_regression',
                restore_latest=True,expected_task_id=task,probe_path='/opt/context-agent/verification/probe.py',
                probe_sha256='c'*64,minimum_seconds=0,interval_seconds=0,step_names=('first','second'),max_rounds=4)
            with patch.object(ContextAgentTerminalBench,'run',model):
                await agent.run('same original task',env)
            receipt = json.loads(Path(directory,'campaign-progress.json').read_text())
            self.assertEqual(receipt['model_decisions'],2)
            self.assertEqual(receipt['task_id'],task)
            self.assertEqual([r['step'] for r in receipt['segments']],[0,1])
            self.assertEqual(receipt['stop'],'all_fixed_steps_passed_after_long_duration_awaiting_operator')
            self.assertFalse(receipt['durable_task_completion'])

    async def test_core_denial_stops_without_independent_probe_or_next_model(self):
        async def model(agent, instruction, env, context):
            env.turn += 1; env.denied=True; agent._last_segment_exit=0
        with tempfile.TemporaryDirectory() as directory:
            env=Environment()
            agent=Agent(logs_dir=Path(directory),grant_file='/etc/g.json',harness_profile='migration_failure_regression',
                restore_latest=True,expected_task_id='51020c70-3428-4553-8dc8-46048c68ead6',
                probe_path='/opt/context-agent/verification/probe.py',probe_sha256='c'*64,
                minimum_seconds=0,interval_seconds=0,step_names=('first',),max_rounds=4)
            with patch.object(ContextAgentTerminalBench,'run',model), self.assertRaises(AdapterConfigurationError):
                await agent.run('same task',env)
            self.assertEqual(env.turn,1); self.assertEqual(env.probes,0)
            self.assertEqual(json.loads(Path(directory,'campaign-progress.json').read_text())['stop'],'failed_closed')


if __name__=='__main__': unittest.main()
