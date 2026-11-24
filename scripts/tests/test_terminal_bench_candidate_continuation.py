import hashlib
import asyncio
import json
from pathlib import Path
import sys
import tempfile
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from terminal_bench_pilot.harbor_agent import validate_restored_agent_files, AdapterConfigurationError
from terminal_bench_pilot.harbor_agent import ContextAgentTerminalBench, PilotAgentConfig
from terminal_bench_pilot.run_autonomous_e2e import continuation_policy
from terminal_bench_pilot.credential_relay import _AttemptLedger


class CandidateContinuationTests(unittest.TestCase):
    def closed_window(self, repo, identity, retry_reissues, **plan_changes):
        parent = repo/'target'/identity
        trial = parent/'jobs'/identity/'live-database-cutover__fixture'
        (trial/'agent/context-agent').mkdir(parents=True)
        count = retry_reissues + 1
        plan = dict(identity=identity, max_decisions=400, max_attempts=460,
            input_cap=16000000, output_cap=3276800, agent_wall_seconds=28800,
            max_retryable_stream_retries=459)
        plan.update(plan_changes)
        receipt = dict(relay_closed=True, active_calls_after_close=0,
            input_tokens_committed=0, cached_input_tokens_committed=0,
            output_tokens_committed=0, input_tokens_reserved=count*1000,
            output_tokens_reserved=count*16, attempts=[{}]*count,
            retryable_stream_retries_used=retry_reissues)
        (parent/'plan.json').write_text(json.dumps(plan))
        (parent/'provider-receipt.json').write_text(json.dumps(receipt))
        (trial/'result.json').write_text(json.dumps({'agent_execution': {
            'started_at':'2026-10-19T00:00:00Z', 'finished_at':'2026-10-19T00:01:00Z'}}))
        (trial/'agent/context-agent/events.jsonl').write_text(
            json.dumps({'event': {'type':'model_started'}})+'\n')
        ledger = _AttemptLedger(parent/'provider-attempt-ledger.jsonl', identity, {'max_requests':460})
        for attempt in range(1, count+1):
            ledger.append('admitted', dict(attempt=attempt, input_tokens_reservation=1000,
                output_tokens_reservation=16, retry_of_unknown_stream=attempt>1))
            ledger.append('finished', dict(attempt=attempt, state='usage_unknown'))
        ledger.append('closed', {'active_calls':0})
        return parent

    def test_legacy_continuation_cannot_reset_global_credits_or_ignore_an_ancestor_ledger(self):
        for child_retries, expected in [(10, 10), (30, 0)]:
            with self.subTest(child_retries=child_retries), tempfile.TemporaryDirectory() as directory:
                repo = Path(directory)
                ancestor_id = 'tb70-autonomous-e2e-ancestor-budget-fixture'
                ancestor = self.closed_window(repo, ancestor_id, 40)
                child_id = 'tb71-autonomous-e2e-parent-budget-fixture'
                child = self.closed_window(repo, child_id, child_retries,
                    max_attempts=419, max_decisions=399, input_cap=16000000-41000,
                    output_cap=3276800-41*16, agent_wall_seconds=28740,
                    max_retryable_stream_retries=419,
                    continuation_parent=ancestor_id,
                    parent_plan_sha256=hashlib.sha256((ancestor/'plan.json').read_bytes()).hexdigest(),
                    parent_receipt_sha256=hashlib.sha256((ancestor/'provider-receipt.json').read_bytes()).hexdigest())
                before = {str(path): path.read_bytes() for parent in (ancestor, child)
                    for path in parent.rglob('*') if path.is_file()}
                result = continuation_policy(repo, child_id)
                self.assertEqual(result['max_retryable_stream_retries'], expected)
                self.assertEqual(result['max_attempts'], 460-41-child_retries-1)
                self.assertEqual(result['max_decisions'], 398)
                self.assertEqual(result['input_cap'], 16000000-(41+child_retries+1)*1000)
                self.assertEqual(result['output_cap'], 3276800-(41+child_retries+1)*16)
                self.assertEqual(result['agent_wall_seconds'], 28680)
                self.assertEqual(result['parent_accounting_debit']['all_prior_stream_retry_reissues'], 40+child_retries)
                self.assertEqual(before, {path: Path(path).read_bytes() for path in before})
                (ancestor/'provider-attempt-ledger.jsonl').unlink()
                with self.assertRaisesRegex(RuntimeError, 'accounting'):
                    continuation_policy(repo, child_id)

    def bundle(self, root):
        (root/'files/api').mkdir(parents=True)
        raw=b'prior agent code\n'
        (root/'files/api/main.py').write_bytes(raw)
        manifest={'schema':'prior-agent-candidate.v1', 'files':{'api/main.py':{
            'bytes':len(raw),'sha256':hashlib.sha256(raw).hexdigest()}}}
        (root/'manifest.json').write_text(json.dumps(manifest),encoding='utf-8')
        return root/'manifest.json', manifest

    def test_exact_source_bytes_are_validated_and_never_import_state(self):
        with tempfile.TemporaryDirectory() as d:
            path, value=self.bundle(Path(d))
            rows=validate_restored_agent_files(path)
            self.assertEqual(rows[0][0],'api/main.py')
            self.assertEqual(rows[0][1].read_bytes(),b'prior agent code\n')
            value['files']={'state/authority.json':{'bytes':0,'sha256':'0'*64}}
            path.write_text(json.dumps(value),encoding='utf-8')
            with self.assertRaises(AdapterConfigurationError):validate_restored_agent_files(path)

    def test_drift_and_extra_files_are_refused_before_provisioning(self):
        with tempfile.TemporaryDirectory() as d:
            path,_=self.bundle(Path(d))
            (path.parent/'files/api/main.py').write_bytes(b'changed')
            with self.assertRaises(AdapterConfigurationError):validate_restored_agent_files(path)

    def test_install_provisions_prior_bytes_and_verifies_them_without_restarting_app(self):
        with tempfile.TemporaryDirectory() as d:
            root=Path(d); manifest,_=self.bundle(root)
            logs=root/'logs';logs.mkdir();uploads=[];commands=[]
            class Environment:
                async def upload_file(self, source, target):
                    uploads.append((Path(source).read_bytes(),target))
            agent=object.__new__(ContextAgentTerminalBench)
            agent.config=PilotAgentConfig(grant_file='/etc/grants.json',harness_profile='autonomous_e2e')
            agent.restored_agent_manifest=str(manifest);agent.logs_dir=logs
            async def execute(_environment, *, command):commands.append(command)
            agent.exec_as_agent=execute
            asyncio.run(agent.install(Environment()))
            self.assertEqual(uploads,[(b'prior agent code\n','/app/api/main.py')])
            self.assertIn('hashlib.sha256',commands[-1])
            result=json.loads((logs/'restored-agent-candidate.json').read_text())
            self.assertFalse(result['runtime_state_imported'])
            self.assertFalse(result['application_restarted'])
            self.assertFalse(result['judge_feedback_provided'])
            self.assertEqual(result['files']['api/main.py']['bytes'],17)
        with tempfile.TemporaryDirectory() as d:
            path,_=self.bundle(Path(d))
            (path.parent/'files/api/extra.py').write_bytes(b'extra')
            with self.assertRaises(AdapterConfigurationError):validate_restored_agent_files(path)

    def test_continuation_debits_usage_unknown_cost_attempts_and_actual_time(self):
        with tempfile.TemporaryDirectory() as d:
            repo=Path(d); identity='tb72-autonomous-e2e-parent-fixture'
            parent=repo/'target'/identity;trial=parent/'jobs'/identity/'live-database-cutover__fixture'
            (trial/'agent/context-agent').mkdir(parents=True)
            plan={'identity':identity,'max_decisions':400,'max_attempts':460,'input_cap':16000000,
                  'output_cap':3276800,'agent_wall_seconds':28800,'max_retryable_stream_retries':8}
            receipt={'relay_closed':True,'active_calls_after_close':0,'input_tokens_committed':8511088,
                     'input_tokens_reserved':142094,'output_tokens_committed':513090,
                     'output_tokens_reserved':24576,'attempts':[{}]*238,'retryable_stream_retries_used':0}
            (parent/'plan.json').write_text(json.dumps(plan),encoding='utf-8')
            (parent/'provider-receipt.json').write_text(json.dumps(receipt),encoding='utf-8')
            (trial/'result.json').write_text(json.dumps({'agent_execution':{
                'started_at':'2026-10-04T22:39:41.539030Z','finished_at':'2026-10-05T02:40:59.620702Z'}}),encoding='utf-8')
            (trial/'agent/context-agent/events.jsonl').write_text(
                (json.dumps({'event':{'type':'model_started'}})+'\n')*238,encoding='utf-8')
            before=(parent/'provider-receipt.json').read_bytes()
            ledger={k:receipt.get(k,0) for k in ('input_tokens_committed','output_tokens_committed',
                'cached_input_tokens_committed','input_tokens_reserved','output_tokens_reserved')}
            ledger.update(ledger_error=None,attempt_count_complete=True,attempts_admitted=238,
                stream_retry_reissues=0)
            with patch('terminal_bench_pilot.credential_relay.inspect_attempt_ledger',return_value=ledger):
                result=continuation_policy(repo,identity)
            with patch('terminal_bench_pilot.credential_relay.inspect_attempt_ledger',return_value=ledger | {'ledger_error':'corrupt'}):
                with self.assertRaises(RuntimeError):continuation_policy(repo,identity)
            self.assertEqual(result['max_decisions'],162)
            self.assertEqual(result['max_attempts'],222)
            self.assertEqual(result['input_cap'],7346818)
            self.assertEqual(result['output_cap'],2739134)
            self.assertEqual(result['agent_wall_seconds'],14321)
            self.assertFalse(result['original_runtime_resumed'])
            self.assertEqual(before,(parent/'provider-receipt.json').read_bytes())
            receipt['active_calls_after_close']=1
            (parent/'provider-receipt.json').write_text(json.dumps(receipt),encoding='utf-8')
            with self.assertRaises(RuntimeError):continuation_policy(repo,identity)


if __name__=='__main__': unittest.main()
