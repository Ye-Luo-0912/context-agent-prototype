"""Supplier-free tests for a live Native quota wait, never a cold restart."""
import asyncio
import contextlib
import hashlib
import json
import os
from pathlib import Path
import sys
import tempfile
import threading
import time
import types
import unittest
import urllib.error
import urllib.request
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from unittest.mock import patch, AsyncMock

sys.path.insert(0,str(Path(__file__).resolve().parents[1]))
from terminal_bench_pilot.quota_suspension import (quota_reset_from_error,QuotaController,
    atomic_json,read_json,prepare_quota_probe,CliProxyQuotaProbe)
from terminal_bench_pilot.credential_relay import CredentialRelay,inspect_attempt_ledger
from terminal_bench_pilot.harbor_agent import ContextAgentTerminalBench,AdapterConfigurationError
from terminal_bench_pilot import run_autonomous_e2e as runner

FP='a'*64

def after_reset(reset):
    # The loopback call can cross the second boundary under a busy runner.
    # Never move the synthetic authorization clock behind its actual GET.
    return max(reset+2,int(time.time()*1000)+1)

def grants():
    return [dict(id='exec-python',risk='ProcessExecution',target={'exec_argv_prefix':['python3']},
        constraint={'max_runs':3},expires_at_ms=9999999999999)]

def fixture(test):
    temporary=tempfile.TemporaryDirectory()
    test.addCleanup(temporary.cleanup)
    root=Path(temporary.name)
    calls=[]
    reset=int(time.time())+1
    class Provider(BaseHTTPRequestHandler):
        def log_message(self,*_): pass
        def do_POST(self):
            calls.append(self.rfile.read(int(self.headers['Content-Length'])))
            if len(calls)==1:
                code,ctype=429,'application/json'
                body=json.dumps({'error':{'type':'usage_limit_reached','resets_at':reset}}).encode()
            else:
                code,ctype=200,'text/event-stream'
                body=b'data: {"type":"response.completed","response":{"usage":{"input_tokens":3,"output_tokens":1}}}\n\n'
            self.send_response(code)
            self.send_header('Content-Type',ctype)
            self.send_header('Content-Length',str(len(body)))
            self.end_headers()
            self.wfile.write(body)
    server=ThreadingHTTPServer(('127.0.0.1',0),Provider)
    threading.Thread(target=server.serve_forever,daemon=True).start()
    test.addCleanup(lambda:(server.shutdown(),server.server_close()))
    relay=CredentialRelay(upstream=f'http://127.0.0.1:{server.server_port}/v1',credential='',model='fixture',
        allow_unauthenticated_loopback=True,api_protocol='responses',api_safe_tool_names=True,
        buffered_inference_only=True,require_retry_authorization=True,upstream_total_timeout_secs=2,
        max_requests=6,max_output_tokens=16,max_input_tokens_total=100000,max_output_tokens_total=1000,
        max_retryable_stream_retries=3,max_stream_retries_per_request=5,max_consecutive_unknown_attempts=6,
        attempt_ledger_path=root/'ledger.jsonl',retry_record_path=root/'retry.jsonl',ledger_identity='quota-fixture',
        quota_suspension=True,quota_account_fingerprint=FP)
    relay.quota_deadline_ms=reset*1000+10000
    test.addCleanup(relay.close)
    body=json.dumps(dict(model='fixture',input='same immutable Native frame',tools=[],store=False,stream=True,max_output_tokens=16)).encode()
    def ask(payload=body):
        request=urllib.request.Request(relay.base_url+'/responses',data=payload,
            headers={'Authorization':'Bearer '+relay.token,'Content-Type':'application/json'})
        with urllib.request.urlopen(request,timeout=3) as response:return response.read()
    def poll(token):
        request=urllib.request.Request(relay.base_url+'/quota-status?token='+token,
            headers={'Authorization':'Bearer '+relay.token})
        with urllib.request.urlopen(request,timeout=3) as response:return json.load(response)
    return root,relay,calls,ask,poll,reset*1000

def paused(test):
    root,relay,calls,ask,poll,reset=fixture(test)
    with test.assertRaises(urllib.error.HTTPError) as failure: ask()
    token=failure.exception.headers['X-Relay-Quota-Token']
    test.assertEqual(failure.exception.headers['X-Relay-Quota-Wait'],'buffered_function_quota_v1')
    failure.exception.close()
    test.assertEqual(poll(token)['phase'],'waiting')
    return root,relay,calls,ask,poll,reset,token

class QuotaProtocolTests(unittest.TestCase):
    def test_only_structured_resettable_quota_can_suspend(self):
        event={'error':{'type':'usage_limit_reached','resets_at':1002}}
        self.assertEqual(quota_reset_from_error(429,event,now_ms=1000000),1002000)
        for status,value in [(503,event),(429,{'error':{'type':'insufficient_quota','resets_at':1002}}),
                (429,{'error':{'message':'usage_limit_reached resets_at1002'}}),
                (429,{'error':{'type':'usage_limit_reached','resets_at':True}}),
                (429,{'error':{'type':'usage_limit_reached','resets_at':'1002'}}),
                (429,{'error':{'type':'usage_limit_reached','resets_at':999999999999}})]:
            self.assertIsNone(quota_reset_from_error(status,value,now_ms=1000000))

    def test_wait_blocks_forwarding_then_exact_body_retry_charges_original_credit(self):
        root,relay,calls,ask,poll,reset,token=paused(self)
        reserved=(relay.input_tokens_reserved,relay.output_tokens_reserved)
        observation=dict(allowed=True,account_fingerprint=FP,observed_at_ms=reset+1)
        self.assertFalse(relay.authorize_quota_retry(1,observation,now_ms=reset-1))
        self.assertTrue(relay.authorize_quota_retry(1,observation,now_ms=after_reset(reset)))
        self.assertFalse(relay.authorize_quota_retry(1,observation,now_ms=reset+3))
        self.assertEqual(poll(token)['phase'],'ready')
        with self.assertRaises(urllib.error.HTTPError) as rejected:
            ask(json.dumps(dict(model='fixture',input='changed',tools=[],store=False,stream=True,max_output_tokens=16)).encode())
        rejected.exception.close()
        self.assertEqual(len(calls),1)
        ask()
        self.assertEqual(calls[0],calls[1])
        self.assertEqual(relay.logical_request_count,1)
        self.assertEqual(relay.retryable_stream_retries_used,1)
        self.assertEqual(relay.attempts[1]['stream_retry_chain_index'],1)
        self.assertEqual((relay.input_tokens_reserved,relay.output_tokens_reserved),reserved)
        relay.close()
        audit=inspect_attempt_ledger(root/'ledger.jsonl')
        self.assertIsNone(audit['ledger_error'])
        self.assertEqual(audit['quota_resumes'],1)
        self.assertEqual(len(audit['unresolved_attempts']),1)
        self.assertEqual(audit['stream_retry_reissues'],1)
        self.assertFalse(audit['may_resume'])
        receipt=root/'receipt.json'
        relay.save_receipt(receipt)
        self.assertNotIn(token,receipt.read_text())

    def test_wrong_account_unready_stale_and_closed_cannot_release(self):
        _,relay,calls,_,_,reset,_=paused(self)
        for value in [dict(allowed=False,account_fingerprint=FP,observed_at_ms=reset+1),
                dict(allowed=True,account_fingerprint='b'*64,observed_at_ms=reset+1),
                dict(allowed=True,account_fingerprint=FP,observed_at_ms=reset-1)]:
            self.assertFalse(relay.authorize_quota_retry(1,value,now_ms=reset+2))
        relay.close()
        self.assertFalse(relay.authorize_quota_retry(1,dict(allowed=True,account_fingerprint=FP,observed_at_ms=reset+1),now_ms=reset+2))
        self.assertEqual(len(calls),1)

    def test_retry_budget_and_unrelated_unknown_are_never_reset(self):
        _,relay,calls,_,_,reset,_=paused(self)
        observation=dict(allowed=True,account_fingerprint=FP,observed_at_ms=reset+1)
        relay.non_retryable_unknown=True
        self.assertFalse(relay.authorize_quota_retry(1,observation,now_ms=after_reset(reset)))
        relay.non_retryable_unknown=False
        relay.retryable_stream_retries_used=3
        self.assertFalse(relay.authorize_quota_retry(1,observation,now_ms=after_reset(reset)))
        self.assertEqual(relay.retry_admission_stop_reason,'retry_run_limit')
        self.assertEqual(len(calls),1)

    def test_accounting_write_failure_fences_without_a_forward(self):
        _,relay,calls,_,_,reset,_=paused(self)
        with patch.object(relay.attempt_ledger,'append',side_effect=OSError('fixture disk error')):
            self.assertFalse(relay.authorize_quota_retry(1,dict(allowed=True,account_fingerprint=FP,observed_at_ms=reset+1),now_ms=after_reset(reset)))
        self.assertTrue(relay.ledger_write_failed)
        self.assertEqual(len(calls),1)

    def test_deleted_retry_evidence_is_not_recreated_to_authorize_quota_retry(self):
        root,relay,calls,_,_,reset,_=paused(self)
        (root/'retry.jsonl').unlink()
        self.assertFalse(relay.authorize_quota_retry(1,dict(allowed=True,account_fingerprint=FP,observed_at_ms=reset+1),now_ms=after_reset(reset)))
        self.assertFalse((root/'retry.jsonl').exists())
        self.assertEqual(len(calls),1)

class ControllerTests(unittest.TestCase):
    def test_ready_requires_continuity_checked_after_the_metadata_get(self):
        root,relay,calls,_,_,reset,_=paused(self)
        clock=[max(reset+1,int(time.time()*1000)+1)]
        first_clock=clock[0]
        probes=[]
        def probe():
            probes.append(clock[0]);clock[0]+=5
            return dict(allowed=True,account_fingerprint=FP,observed_at_ms=clock[0])
        controller=QuotaController(relay,root/'control',identity='quota-fixture',grants=grants(),max_rounds=3,
            deadline_ms=reset+10000,probe=probe,probe_interval=.001,clock=lambda:clock[0])
        self.addCleanup(controller.close)
        def heartbeat(checked):
            atomic_json(root/'control/native.json',dict(schema='warm-quota-native.v1',identity='quota-fixture',
                native_alive=True,environment_fingerprint='c'*64,observed_at_ms=clock[0],continuity_checked_at_ms=checked))
        heartbeat(reset)
        controller.tick()
        self.assertEqual(probes,[first_clock])
        for _ in range(3):controller.tick()
        self.assertEqual(relay.quota_resume_count,0)
        self.assertEqual(read_json(root/'control/state.json')['verify_after_ms'],clock[0])
        heartbeat(clock[0])
        controller.tick()
        self.assertEqual(relay.quota_resume_count,1)
        self.assertEqual(len(calls),1)

    def test_expired_deadline_does_not_probe_or_renew(self):
        root,relay,calls,_,_,reset,_=paused(self)
        probes=[]
        controller=QuotaController(relay,root/'control',identity='quota-fixture',grants=grants(),max_rounds=3,
            deadline_ms=reset-1,probe=lambda:probes.append(True),clock=lambda:reset)
        self.addCleanup(controller.close)
        controller.tick()
        self.assertEqual(read_json(root/'control/state.json')['reason'],'quota_deadline')
        self.assertEqual(probes,[])
        self.assertEqual(len(calls),1)

class PersistentAdapterTests(unittest.IsolatedAsyncioTestCase):
    async def exercise(self,mode='resume'):
        root,relay,calls,ask,poll,reset=fixture(self)
        logs=root/'agent';logs.mkdir()
        ready=[False]
        controller=QuotaController(relay,root/'control',identity='quota-fixture',grants=grants(),max_rounds=4,
            deadline_ms=reset+10000,probe_interval=.001,
            probe=lambda:dict(allowed=ready[0],account_fingerprint=FP,observed_at_ms=int(time.time()*1000)))
        self.addCleanup(controller.close)
        waiting=asyncio.Event()
        owner=self
        class Environment:
            started='unchanged'
            count=7
            failures=1
            finalized=False
            async def snapshot_quota_continuity(self):return dict(id='same-live-environment',started=self.started)
        environment=Environment()
        class Agent(ContextAgentTerminalBench):
            def __init__(self):
                super().__init__(logs_dir=logs,quota_control_dir=root/'control',harness_profile='autonomous_e2e',
                    grant_file='/etc/context-agent/grants.json',state_dir='/logs/agent/context-agent/state',
                    jsonl_out='/logs/agent/context-agent/events.jsonl',max_rounds=4,timeout_secs=10,
                    strict_retry_gate=True,transport_attempt_limit=6)
                self.executions=0
            async def _execute_model_command(self,env,command,provider_env):
                self.executions+=1
                owner.assertIs(env,environment)
                owner.assertNotIn('--restore=',command)
                with owner.assertRaises(urllib.error.HTTPError) as failed:ask()
                token=failed.exception.headers['X-Relay-Quota-Token'];failed.exception.close()
                waiting.set()
                async def service():
                    while True:environment.count+=1;await asyncio.sleep(.01)
                background=asyncio.create_task(service())
                try:
                    while True:
                        state=poll(token)
                        if state['phase']=='ready':break
                        if state['phase']=='stopped':raise RuntimeError('quota wait stopped')
                        await asyncio.sleep(.02)
                    owner.assertFalse(environment.finalized)
                    ask()
                finally:
                    background.cancel()
                    with contextlib.suppress(asyncio.CancelledError):await background
        agent=Agent()
        # This fixture simulates the exec API, not an OS supervisor. Real
        # process exit is verified separately with the actual diagnostic wrapper.
        from terminal_bench_pilot import harbor_agent as adapter
        exit_patch=patch.object(adapter,'_observe_native_exit',new=AsyncMock(return_value=False))
        exit_patch.start()
        self.addCleanup(exit_patch.stop)
        provider_patch=patch.dict(os.environ,{'TB_RELAY_BASE_URL':relay.base_url,'TB_RELAY_TOKEN':relay.token})
        provider_patch.start()
        task=asyncio.create_task(agent.run('original official requirements',environment))
        async def ticks():
            while not task.done():controller.tick();await asyncio.sleep(.01)
        ticker=asyncio.create_task(ticks())
        try:
            await asyncio.wait_for(waiting.wait(),3)
            await asyncio.sleep(.05)
            self.assertGreater(environment.count,7)
            self.assertFalse(environment.finalized)
            if mode=='cancel':
                task.cancel()
                with self.assertRaises(asyncio.CancelledError):await task
            else:
                if mode=='changed':environment.started='restarted'
                ready[0]=True
                if mode=='resume':await asyncio.wait_for(task,5)
                else:
                    with self.assertRaises(AdapterConfigurationError):await asyncio.wait_for(task,5)
            self.assertEqual(agent.executions,1)
            self.assertEqual(environment.failures,1)
            self.assertFalse(environment.finalized)
            self.assertEqual(len(calls),2 if mode=='resume' else 1)
        finally:
            if not task.done():task.cancel()
            with contextlib.suppress(asyncio.CancelledError,Exception):await task
            ticker.cancel()
            with contextlib.suppress(asyncio.CancelledError):await ticker
            provider_patch.stop()

    async def test_native_and_its_background_service_are_not_restarted(self):await self.exercise()
    async def test_cancel_wait_has_no_later_inference(self):await self.exercise('cancel')
    async def test_restarted_environment_cannot_release_the_wait(self):await self.exercise('changed')


class ControlReadTests(unittest.IsolatedAsyncioTestCase):
    async def test_transient_lookup_recovers_actual_state_without_a_cached_fallback(self):
        from terminal_bench_pilot import quota_suspension as q
        with tempfile.TemporaryDirectory() as tmp:
            path=Path(tmp)/'state.json';atomic_json(path,{'identity':'original','generation':7})
            real=q.read_json;calls=[]
            def lookup(p,**kwargs):
                calls.append(True)
                if len(calls)<=2:raise FileNotFoundError(2,'transient lookup')
                return real(p,**kwargs)
            with patch.object(q,'read_json',side_effect=lookup):
                self.assertEqual(await q.read_control_json(path),{'identity':'original','generation':7})
            self.assertEqual(len(calls),3)

    async def test_missing_lookup_is_bounded_and_cancellable(self):
        from terminal_bench_pilot import quota_suspension as q
        with patch.object(q,'read_json',side_effect=FileNotFoundError(2,'missing'))as called:
            before=time.monotonic()
            with self.assertRaises(FileNotFoundError):await q.read_control_json(Path('fixture-missing'))
            self.assertEqual(called.call_count,5)
            self.assertLess(time.monotonic()-before,1)
            waiting=asyncio.create_task(q.read_control_json(Path('fixture-missing')))
            await asyncio.sleep(.005);waiting.cancel()
            with self.assertRaises(asyncio.CancelledError):await waiting

    async def test_invalid_content_is_not_retried_or_replaced_with_old_state(self):
        from terminal_bench_pilot import quota_suspension as q
        with patch.object(q,'read_json',side_effect=ValueError('invalid identity or content'))as called:
            with self.assertRaises(ValueError):await q.read_control_json(Path('unsafe'))
            self.assertEqual(called.call_count,1)

    async def test_idle_publication_does_not_replace_state_every_tick(self):
        root,relay,_,_,_,reset=fixture(self)
        controller=QuotaController(relay,root/'control',identity='quota-fixture',grants=grants(),
            max_rounds=3,deadline_ms=reset+10000,probe=lambda:None)
        self.addCleanup(controller.close)
        before=(root/'control/state.json').read_bytes()
        from terminal_bench_pilot import quota_suspension as q
        with patch.object(q,'atomic_json',wraps=q.atomic_json)as written:
            controller.tick();controller.tick()
            self.assertEqual(written.call_count,0)
        self.assertEqual((root/'control/state.json').read_bytes(),before)

    async def test_native_stopping_fences_idle_admission_without_waiting_for_quota(self):
        root,relay,_,_,_,reset=fixture(self)
        controller=QuotaController(relay,root/'control',identity='quota-fixture',grants=grants(),
            max_rounds=3,deadline_ms=reset+10000,probe=lambda:None)
        self.addCleanup(controller.close)
        now=int(time.time()*1000)
        atomic_json(root/'control/native.json',dict(schema='warm-quota-native.v1',identity='quota-fixture',
            environment_fingerprint='a'*64,observed_at_ms=now,continuity_checked_at_ms=now,
            native_alive=None,stop_requested=True,native_exit_observed=False))
        controller.tick()
        self.assertEqual(relay.quota_status()['stop_reason'],'quota_native_unavailable')
        self.assertEqual(read_json(root/'control/state.json')['phase'],'stopped')
        self.assertEqual(len(relay.attempts),0)

class ProbePolicyTests(unittest.TestCase):
    def test_management_redirect_is_rejected_before_forwarding_credential(self):
        from terminal_bench_pilot.quota_suspension import _NoQuotaRedirect
        visited=[]
        class Redirect(BaseHTTPRequestHandler):
            def log_message(self,*_):pass
            def do_GET(self):
                visited.append(self.path)
                self.send_response(302)
                self.send_header('Location','/must-not-forward')
                self.send_header('Content-Length','0')
                self.end_headers()
        server=ThreadingHTTPServer(('127.0.0.1',0),Redirect)
        thread=threading.Thread(target=server.serve_forever,daemon=True);thread.start()
        opener=urllib.request.build_opener(urllib.request.ProxyHandler({}),_NoQuotaRedirect())
        try:
            request=urllib.request.Request('http://127.0.0.1:'+str(server.server_port)+'/auth-files',
                headers={'Authorization':'Bearer synthetic-management-secret'})
            with self.assertRaises(urllib.error.HTTPError):
                opener.open(request,timeout=2)
            self.assertEqual(visited,['/auth-files'])
        finally:
            server.shutdown();server.server_close();thread.join(2)

    def test_probe_config_is_explicit_and_never_exports_the_secret(self):
        with tempfile.TemporaryDirectory() as temporary:
            path=Path(temporary)/'manager.toml'
            path.write_text('management-secret-key="synthetic-management-secret"\n')
            fp=hashlib.sha256(b'fixture-account').hexdigest()
            policy=prepare_quota_probe(str(path),fp)
            self.assertNotIn('synthetic-management-secret',json.dumps(policy))
            self.assertEqual(runner.quota_policy(),{})
            self.assertTrue(runner.quota_policy(str(path),fp)['quota_suspension_enabled'])
            with self.assertRaises(ValueError):runner.quota_policy(str(path),None)
            path.write_text('management-secret-key="changed-synthetic-secret"\n')
            with self.assertRaises(ValueError):runner.quota_policy(prepared=policy)

    def test_probe_uses_only_pinned_read_only_usage_and_rejects_account_ambiguity(self):
        with tempfile.TemporaryDirectory() as temporary:
            path=Path(temporary)/'manager.toml';path.write_text('management-secret-key="synthetic-management-secret"\n')
            fp=hashlib.sha256(b'fixture-account').hexdigest()
            probe=CliProxyQuotaProbe(prepare_quota_probe(str(path),fp))
            calls=[]
            accounts=[{'provider':'codex','auth_index':'fixture-account','disabled':False}]
            class Response:
                status=200
                def __init__(self,value):self.raw=json.dumps(value).encode()
                def read(self,n):return self.raw[:n]
                def __enter__(self):return self
                def __exit__(self,*_):pass
            class Opener:
                def open(self,request,timeout):
                    calls.append(request)
                    if request.full_url.endswith('/auth-files'):return Response({'files':accounts})
                    return Response({'status_code':200,'body':json.dumps({'rate_limit':{'allowed':True,'limit_reached':False}})})
            probe.opener=Opener()
            observed=probe()
            self.assertTrue(observed['allowed'])
            self.assertNotIn('synthetic-management-secret',json.dumps(observed))
            self.assertEqual([r.get_method() for r in calls],['GET','POST'])
            routed=json.loads(calls[1].data)
            self.assertEqual(routed['method'],'GET')
            self.assertEqual(routed['header']['Authorization'],'Bearer $TOKEN$')
            accounts.append({'provider':'codex','auth_index':'another-account','disabled':False})
            calls.clear()
            with self.assertRaises(ValueError):probe()
            self.assertEqual(len(calls),1)

    def test_production_config_adds_only_host_control_not_model_prompt_or_budgets(self):
        import test_terminal_bench_autonomous_e2e as fixture_module
        from terminal_bench_pilot import quota_suspension
        with tempfile.TemporaryDirectory() as temporary:
            root=Path(temporary)
            out,task,_=fixture_module.prepared_fixture(root)
            binary=root/runner.BINARY_RELATIVE
            baseline=runner.make_config(out,task,binary,out/'grants.json',gateway='172.17.0.1')
            source=out/'controller/terminal_bench_pilot/quota_suspension.py'
            source.write_bytes(Path(quota_suspension.__file__).read_bytes())
            config=root/'manager.toml';config.write_text('management-secret-key="synthetic-management-secret"\n')
            policy=runner.quota_policy(str(config),FP)
            plan=json.loads((out/'plan.json').read_text());plan.update(policy)
            plan['controller_sha256']['quota_suspension.py']=runner.digest(source)
            (out/'plan.json').write_text(json.dumps(plan))
            current=runner.make_config(out,task,binary,out/'grants.json',gateway='172.17.0.1')
            self.assertEqual(current['agents'][0]['kwargs'].pop('quota_control_dir'),str(out/'quota-control'))
            self.assertEqual(current,baseline)
            self.assertEqual(runner.expected_policy(root,plan)['quota_probe'],policy['quota_probe'])
            options=runner.relay_options(plan,out,'172.17.0.1')
            self.assertTrue(options['quota_suspension'])
            self.assertEqual(options['max_requests'],460)
            self.assertEqual(options['max_retryable_stream_retries'],60)
            self.assertNotIn('synthetic-management-secret',json.dumps(plan))

class EnvironmentMetadataTests(unittest.IsolatedAsyncioTestCase):
    async def test_continuity_checks_metadata_identity_not_application_endpoints(self):
        from terminal_bench_pilot.cached_original_environment import CachedOriginalDockerEnvironment
        services=['main','customer','mysql-db','postgres-db','redis']
        rows=[]
        for i,name in enumerate(services):
            rows.append(dict(Id=str(i+1)*64,Image='sha256:'+str(i+1)*64,
                Config={'Labels':{'com.docker.compose.project':'live-database-cutover__fixture__env','com.docker.compose.service':name}},
                State={'Running':True,'Paused':False,'Restarting':False,'StartedAt':'fixed'},
                NetworkSettings={'Networks':{'fixture':{'NetworkID':'network-fixed'}}}))
        target=types.SimpleNamespace(original_image_role='agent',session_id='live-database-cutover__fixture__env')
        with patch('terminal_bench_pilot.cached_original_environment.subprocess.check_output',side_effect=[
                '\n'.join(r['Id'] for r in rows),json.dumps(rows)]) as called:
            observed=await CachedOriginalDockerEnvironment.snapshot_quota_continuity(target)
        self.assertEqual(set(observed['services']),set(services))
        self.assertEqual(called.call_args_list[0].args[0][1],'ps')
        self.assertEqual(called.call_args_list[1].args[0][1],'inspect')
        rows[0]['State']['Running']=False
        with patch('terminal_bench_pilot.cached_original_environment.subprocess.check_output',side_effect=[
                '\n'.join(r['Id'] for r in rows),json.dumps(rows)]):
            with self.assertRaises(ValueError):await CachedOriginalDockerEnvironment.snapshot_quota_continuity(target)

if __name__=='__main__':unittest.main()
