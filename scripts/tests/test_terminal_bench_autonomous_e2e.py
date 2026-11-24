import json
from pathlib import Path
import shlex
import sys
import tempfile
import time
import types
import unittest
from concurrent.futures import ThreadPoolExecutor
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import threading
import urllib.request
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / 'scripts'))
from terminal_bench_pilot.harbor_agent import PilotAgentConfig, build_prompt_pipeline, build_agent_argv
from terminal_bench_pilot.passive_observer import PassiveEventObserver
from terminal_bench_pilot import run_autonomous_e2e as runner
from terminal_bench_pilot.credential_relay import CredentialRelay


def prepared_fixture(root, binary_relative=None):
    out = root / 'target' / runner.IDENTITY
    task = out / 'task/live-database-cutover'
    task.mkdir(parents=True)
    instruction = task / 'instruction.md'
    instruction.write_text('original task\n')
    lock = {'commit': '452bf305c6daa62fc59061d22133a7cbc7c1572e',
            'files': {'instruction.md': {'sha256': runner.digest(instruction)}}}
    binary_relative = binary_relative or runner.BINARY_RELATIVE
    binary = root / binary_relative
    binary.parent.mkdir(parents=True)
    binary.write_bytes(b'offline test binary')
    grant = out / 'grants.json'
    grant.write_text(json.dumps([{'expires_at_ms': int((time.time() + 36000) * 1000)}]))
    controller = out / 'controller/terminal_bench_pilot'
    controller.mkdir(parents=True)
    adapter = controller / 'harbor_agent.py'
    adapter.write_text('# frozen adapter\n')
    plan = {'identity': out.name, 'source_files': lock['files'],
            'binary_relative':binary_relative,
            'binary_sha256': runner.digest(binary), 'grant_sha256': runner.digest(grant),
            'runner_sha256': runner.digest(Path(runner.__file__)),
            'controller_sha256': {'harbor_agent.py': runner.digest(adapter)}}
    plan.update(runner.fixed_policy())
    (out / 'source-lock.json').write_text(json.dumps(lock))
    overlay=out/'environment-cache-override.yaml'
    overlay.write_text(runner.cached_compose_text(),encoding='utf-8')
    plan['cached_compose_sha256']=runner.digest(overlay)
    (out / 'plan.json').write_text(json.dumps(plan))
    return out, task, lock


class AutonomousE2ETests(unittest.TestCase):
    def test_original_gateway_and_v7_recovery_reach_production_relay_options(self):
        policy = runner.fixed_policy()
        options = runner.relay_options(policy, Path('/fixture'), '127.0.0.1')
        self.assertEqual(options['upstream'], 'http://127.0.0.1:8317/v1')
        self.assertIsNone(options['upstream_model'])
        self.assertEqual(options['model'], 'gpt-6-luna')
        self.assertEqual((options['max_stream_retries_per_request'],
            options['max_consecutive_unknown_attempts'], options['stream_retry_base_delay_seconds']), (10, 11, 2))
        self.assertTrue(options['require_retry_authorization'])
        self.assertEqual(options['max_requests'], 460)
        self.assertEqual(options['max_retryable_stream_retries'], 60)
        self.assertEqual(options['max_input_tokens_total'], 16000000)
        self.assertEqual(options['max_output_tokens_total'], 3276800)
        self.assertEqual(options['retry_record_path'], Path('/fixture/provider-retry-evidence.jsonl'))
        self.assertEqual(options['attempt_ledger_path'], Path('/fixture/provider-attempt-ledger.jsonl'))

    def test_magpie_profile_changes_only_gateway_routing_and_requires_a_fresh_window(self):
        legacy = runner.fixed_policy()
        self.assertEqual(runner.gateway_policy('cli-proxy-api'), {})
        route = runner.gateway_policy('magpie')
        self.assertEqual(route, {'gateway_profile': 'magpie',
            'gateway_upstream': 'http://127.0.0.1:3425/v1',
            'gateway_upstream_model': 'codex/gpt-6-luna'})
        expected = runner.expected_policy(Path('/unused'), route)
        self.assertEqual({k: expected[k] for k in legacy}, legacy)
        for field in ('continuation_parent', 'runtime_parent'):
            with self.assertRaisesRegex(ValueError, 'fresh'):
                runner.expected_policy(Path('/unused'), {**route, field: 'not-replayed'})
        with self.assertRaises(ValueError): runner.gateway_policy('unknown')
        for field in ('gateway_upstream', 'gateway_upstream_model'):
            with self.assertRaisesRegex(ValueError, 'explicit'):
                runner.expected_policy(Path('/unused'), {field:'unapproved-route'})

    def test_magpie_gateway_fields_are_checked_before_provider_admission(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory);out, _, _ = prepared_fixture(root)
            plan = json.loads((out/'plan.json').read_text())
            plan.update(runner.gateway_policy('magpie'))
            (out/'plan.json').write_text(json.dumps(plan))
            self.assertEqual(runner.preflight(out, root)['supplier_calls'], 0)
            for key, value in (('gateway_upstream', 'http://127.0.0.1:8317/v1'),
                               ('gateway_upstream_model', 'group/automatic')):
                modified = {**plan, key: value}
                (out/'plan.json').write_text(json.dumps(modified))
                with self.assertRaisesRegex(RuntimeError, 'policy drift'):
                    runner.preflight(out, root)
            self.assertFalse((out/'admission.json').exists())

    def test_full_request_logging_is_explicit_and_pinned_to_private_state(self):
        with tempfile.TemporaryDirectory() as directory:
            out = Path(directory)
            (out / 'source-lock.json').write_text(json.dumps({'files': {}}))
            config = runner.make_config(out, out / 'task', Path('/binary'), Path('/grants'))
            self.assertNotIn('AGENT_DEBUG_MODEL_REQUEST_DIR', config['agents'][0]['env'])
            (out / 'plan.json').write_text(json.dumps({**runner.fixed_policy(), 'debug_model_requests': True}))
            config = runner.make_config(out, out / 'task', Path('/binary'), Path('/grants'))
            self.assertEqual(config['agents'][0]['env']['AGENT_DEBUG_MODEL_REQUEST_DIR'],
                             '/logs/agent/context-agent/state/debug/model-requests')
            self.assertEqual(config['agents'][0]['kwargs']['max_rounds'], 400)
            self.assertFalse(config['agents'][0]['kwargs']['restore_latest'])

    def test_transient_retry_allowances_protect_original_decisions_and_bound_each_request(self):
        policy = runner.fixed_policy()
        self.assertEqual(policy['max_attempts'], 460)
        self.assertEqual(policy['max_retryable_stream_retries'], policy['max_attempts'] - policy['max_decisions'])
        self.assertEqual(policy['max_stream_retries_per_request'], 10)
        self.assertEqual(policy['max_consecutive_unknown_attempts'], 11)
        self.assertEqual(policy['stream_retry_base_delay_seconds'], 2)
        self.assertEqual(policy['transient_stream_error_policy'], 'bounded_request_retry_cooldown_v7')
        self.assertEqual(policy['retry_headroom_requests'], 1)
        self.assertEqual(policy['input_cap'], 16000000)
        self.assertEqual(policy['output_cap'], 3276800)
        with tempfile.TemporaryDirectory() as directory:
            out = Path(directory)
            (out/'source-lock.json').write_text(json.dumps({'files': {}}))
            config = runner.make_config(out, out/'task', Path('/binary'), Path('/grants'))
            self.assertEqual(config['agents'][0]['kwargs']['transport_attempt_limit'], policy['max_attempts'])
            self.assertNotIn('OPENAI_RETRY_ATTEMPT_LIMIT', config['agents'][0]['env'])

    def test_fresh_original_config_preserves_agent_without_restoring_candidate(self):
        with tempfile.TemporaryDirectory() as directory:
            out = Path(directory)
            (out / 'source-lock.json').write_text(json.dumps({'files': {}}))
            config = runner.make_config(out, out / 'task', Path('/binary'), Path('/grants'))
            self.assertIs(config['environment']['delete'], False)
            self.assertIs(config['environment']['kwargs']['preserve_agent_environment'], True)
            self.assertNotIn('restored_agent_manifest', config['agents'][0]['kwargs'])
            self.assertIs(config['agents'][0]['kwargs']['restore_latest'], False)
            self.assertIs(runner.fixed_policy()['preserve_agent_environment'], True)

    def test_executable_config_preserves_typed_public_policy_and_credential_redaction(self):
        masked={'agents':[{'kwargs':{'strict_retry_gate':True},'env':{
            'SYNTHETIC_SECRET_KEY':'****','OPENAI_REQUEST_TIMEOUT_SECS':'1860'}}]}
        model=types.SimpleNamespace(model_dump_json=lambda **_:json.dumps(masked))
        result=json.loads(runner.executable_config_json(model))
        self.assertTrue(result['agents'][0]['kwargs']['strict_retry_gate'])
        self.assertNotIn('OPENAI_REQUIRE_RELAY_RETRY_AUTHORIZATION',result['agents'][0]['env'])
        self.assertEqual(result['agents'][0]['env']['SYNTHETIC_SECRET_KEY'],'****')
        self.assertEqual(result['agents'][0]['env']['OPENAI_REQUEST_TIMEOUT_SECS'],'1860')

    def test_sensitive_env_policy_is_refused_instead_of_unredacted(self):
        masked={'agents':[{'kwargs':{'strict_retry_gate':True},'env':{
            'OPENAI_REQUIRE_RELAY_RETRY_AUTHORIZATION':'****'}}]}
        model=types.SimpleNamespace(model_dump_json=lambda **_:json.dumps(masked))
        with self.assertRaisesRegex(RuntimeError,'must not enter SDK secret env'):
            runner.executable_config_json(model)

    @unittest.skipUnless(__import__('importlib').util.find_spec('harbor') is not None,
        'real Harbor EnvVar serialization requires Linux runtime')
    def test_real_harbor_executable_flag_survives_secret_name_roundtrip(self):
        from harbor.models.job.config import JobConfig
        with tempfile.TemporaryDirectory() as directory:
            out=Path(directory); (out/'source-lock.json').write_text(json.dumps({'files':{}}))
            config=runner.make_config(out,out/'task',Path('/binary'),Path('/grants'),'172.17.0.1')
            validated=JobConfig.model_validate(config)
            serialized=json.loads(validated.model_dump_json())
            self.assertNotIn('OPENAI_REQUIRE_RELAY_RETRY_AUTHORIZATION',serialized['agents'][0]['env'])
            restored=JobConfig.model_validate_json(runner.executable_config_json(validated))
            self.assertIs(restored.agents[0].kwargs['strict_retry_gate'],True)
            self.assertEqual(restored.agents[0].kwargs['transport_attempt_limit'],460)
            self.assertNotIn('OPENAI_RETRY_ATTEMPT_LIMIT',restored.agents[0].env)

    def test_corrupted_ended_trial_is_terminal_collection_error_without_grade_or_rewrite(self):
        from terminal_bench_pilot.outcome import summarize_trial
        with tempfile.TemporaryDirectory() as directory:
            out=Path(directory)/'run'
            trial=out/'jobs'/out.name/'live-database-cutover__trial'
            trial.mkdir(parents=True)
            raw=b'{"agent_result":{"n_input_tokens":[REDACTED]4853333}}'
            path=trial/'result.json';path.write_bytes(raw)
            result={'status':'running','harbor_exit':0,'official_grade':None}
            with self.assertRaises(runner.TrialCollectionError):
                runner.collect_ended_trials(out,result,summarize_trial)
            self.assertEqual(result['status'],'ended_with_collection_error')
            self.assertIsNone(result['official_grade'])
            self.assertEqual(result['trial_collection_errors'],[{
                'trial':trial.name,'error_type':'JSONDecodeError'}])
            self.assertEqual(path.read_bytes(),raw)
            self.assertNotIn('[REDACTED]',json.dumps(result))

    def test_ended_collection_uses_original_grade_and_handles_missing_result(self):
        from terminal_bench_pilot.outcome import summarize_trial
        with tempfile.TemporaryDirectory() as directory:
            out=Path(directory)/'run'
            result={'status':'running','official_grade':None}
            runner.collect_ended_trials(out,result,summarize_trial)
            self.assertEqual(result['status'],'ended_without_trial_result')
            trial=out/'jobs'/out.name/'live-database-cutover__trial'
            trial.mkdir(parents=True)
            (trial/'result.json').write_text(json.dumps({'verifier_result':{'rewards':{'reward':0}}}))
            runner.collect_ended_trials(out,result,summarize_trial)
            self.assertEqual(result['status'],'finished')
            self.assertEqual(result['official_grade'],[{'reward':0}])
    def test_selected_binary_is_frozen_and_does_not_fall_back_to_previous_build(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            selected = 'target-debian12-agent-schema-host/x86_64-unknown-linux-gnu/debug/agent-tui'
            out, _, _ = prepared_fixture(root, binary_relative=selected)
            old = root / runner.BINARY_RELATIVE
            old.parent.mkdir(parents=True)
            old.write_bytes(b'old immutable ELF fixture')
            self.assertEqual(runner.binary_path(root, selected), (root / selected).resolve())
            runner.preflight(out, root)
            (root / selected).write_bytes(b'changed new ELF')
            with patch('terminal_bench_pilot.credential_relay.CredentialRelay') as relay:
                with self.assertRaisesRegex(RuntimeError, 'binary/grant drift'):
                    runner.run(root, out)
                relay.assert_not_called()
            self.assertEqual(old.read_bytes(), b'old immutable ELF fixture')

    def test_execution_policy_drift_is_rejected_before_provider_creation(self):
        for key, value in [('max_attempts', 1), ('max_decisions', True),
                           ('protocol', 'different protocol'), ('restore_prior_task', True)]:
            with self.subTest(key=key), tempfile.TemporaryDirectory() as directory:
                root = Path(directory)
                out, _, _ = prepared_fixture(root)
                path = out / 'plan.json'
                plan = json.loads(path.read_text())
                plan[key] = value
                path.write_text(json.dumps(plan))
                with patch('terminal_bench_pilot.credential_relay.CredentialRelay') as relay:
                    with self.assertRaisesRegex(RuntimeError, 'execution policy drift'):
                        runner.run(root, out)
                    relay.assert_not_called()

    def test_binary_selection_rejects_absolute_traversal_and_non_binary_paths(self):
        with tempfile.TemporaryDirectory() as directory:
            for invalid in ('../agent-tui', '/tmp/agent-tui', 'C:/temp/agent-tui',
                            'target\\agent-tui', 'target/secret.json'):
                with self.subTest(path=invalid), self.assertRaises(ValueError):
                    runner.binary_path(Path(directory), invalid)

    def test_compose_image_override_drift_is_refused_before_provider_admission(self):
        with tempfile.TemporaryDirectory() as directory:
            root=Path(directory)
            out,_,_=prepared_fixture(root)
            overlay=out/'environment-cache-override.yaml'
            overlay.write_text(overlay.read_text().replace('pull_policy: never','pull_policy: always'))
            with patch('terminal_bench_pilot.credential_relay.CredentialRelay') as relay:
                with self.assertRaisesRegex(RuntimeError,'Compose drift'):
                    runner.run(root,out)
                relay.assert_not_called()

    def test_observer_keeps_typed_time_and_counts_attempts_without_inventing_mutation(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            events = root/'job/task__trial/agent/context-agent/events.jsonl'
            events.parent.mkdir(parents=True)
            rows = [
                {'timestamp_ms':100,'event':{'type':'model_started'}},
                {'timestamp_ms':200,'event':{'type':'tool_started','call':{
                    'name':'fs.write','arguments':{'content':'private body'}}}},
                {'timestamp_ms':220,'event':{'type':'tool_finished','output':{
                    'ok':False,'summary':'pretend success','metadata':{'_runtime':{
                        'failure_class':'permission_denied'}}}}},
                {'timestamp_ms':230,'event':{'type':'context_prepared',
                    'diagnostics':{'resident_bytes':700}}},
                {'kind':'session_end','task_completed':False},
            ]
            events.write_text(''.join(json.dumps(row)+'\n' for row in rows))
            state = PassiveEventObserver(root/'job',root/'snapshot.json').poll()['trials']['task__trial']
            self.assertEqual(state['last_timestamp_ms'],230)
            self.assertEqual(state['first_write_attempt_at_ms'],200)
            self.assertEqual(state['write_attempts'],1)
            self.assertEqual(state['tool_failure_classes'],{'permission_denied':1})
            self.assertEqual(state['peak_resident_bytes'],700)
            self.assertFalse(state['session_end']['task_completed'])
            self.assertNotIn('private body',json.dumps(state))

    def test_generic_task_tool_demand_is_not_a_probe_or_execution_grant(self):
        from dataclasses import replace
        config=PilotAgentConfig(grant_file='/etc/grants.json',harness_profile='autonomous_e2e',
            required_task_tools=('process.run','process.session'))
        argv=build_agent_argv(config)
        self.assertIn('--task-require-tool=process.run',argv)
        self.assertIn('--task-require-tool=process.session',argv)
        restored=build_agent_argv(replace(config,restore_latest=True))
        self.assertFalse(any(value.startswith('--task-require-tool=') for value in restored))
        self.assertNotIn('/opt/context-agent/verification',build_prompt_pipeline('original task',config))

    def test_live_snapshot_is_passive_and_next_request_can_be_admitted(self):
        received, release = threading.Event(), threading.Event()
        provider_calls = []
        class Provider(BaseHTTPRequestHandler):
            def log_message(self, *_): pass
            def do_POST(self):
                provider_calls.append(self.rfile.read(int(self.headers['Content-Length'])))
                received.set()
                release.wait(5)
                event = {'type': 'response.completed', 'response': {
                    'status': 'completed', 'usage': {'input_tokens': 4, 'output_tokens': 2}}}
                payload = b'data: ' + json.dumps(event).encode() + b'\n\n'
                self.send_response(200)
                self.send_header('Content-Type', 'text/event-stream')
                self.send_header('Content-Length', str(len(payload)))
                self.end_headers()
                self.wfile.write(payload)
        server = ThreadingHTTPServer(('127.0.0.1', 0), Provider)
        thread = threading.Thread(target=server.serve_forever, daemon=True)
        thread.start()
        relay = CredentialRelay(upstream=f'http://127.0.0.1:{server.server_port}/v1',
            credential='', model='gpt-6-luna', api_protocol='responses',
            allow_unauthenticated_loopback=True, max_requests=2, max_output_tokens=16)
        def request():
            req = urllib.request.Request(relay.base_url + '/responses',
                data=json.dumps({'model': 'gpt-6-luna', 'stream': True,
                                 'max_output_tokens': 16, 'input': 'synthetic local regression'}).encode(),
                headers={'Authorization': 'Bearer ' + relay.token})
            with urllib.request.urlopen(req, timeout=5) as response:
                return response.read()
        try:
            with tempfile.TemporaryDirectory() as directory, ThreadPoolExecutor(max_workers=1) as pool:
                future = pool.submit(request)
                try:
                    self.assertTrue(received.wait(3), 'request never reached local fake provider')
                    for _ in range(3):
                        receipt_path = Path(directory) / 'snapshot.json'
                        # Before the fix this exercises the exact old polling
                        # path, which finalizes the active request and poisons
                        # admission even after the response later completes.
                        getattr(relay, 'save_snapshot', relay.save_receipt)(receipt_path)
                        snapshot = json.loads(receipt_path.read_text())
                        self.assertFalse(snapshot['budget_unknown'], 'observation froze an in-flight call')
                        self.assertEqual(snapshot['receipt_mode'], 'snapshot')
                        self.assertEqual(snapshot['active_calls'], 1)
                        self.assertFalse(snapshot['budget_unknown'])
                        self.assertEqual(snapshot['attempts'][0]['state'], 'unknown')
                    self.assertFalse(relay.budget_unknown)
                    self.assertFalse(relay.non_retryable_unknown)
                finally:
                    release.set()
                    future.result(timeout=5)
                with relay.idle:
                    self.assertTrue(relay.idle.wait_for(lambda: relay.active_calls == 0, timeout=2))
                self.assertIn(b'response.completed', request())
                with relay.idle:
                    self.assertTrue(relay.idle.wait_for(lambda: relay.active_calls == 0, timeout=2))
                self.assertEqual(len(provider_calls), 2)
                self.assertEqual([item['state'] for item in relay.attempts], ['completed', 'completed'])
                self.assertTrue(all('active_at_close' not in item for item in relay.attempts))
                self.assertEqual(relay.input_tokens_committed, 8)
                self.assertEqual(relay.input_tokens_reserved, 0)
                self.assertFalse(relay.budget_unknown)
                relay.budget_unknown = relay.non_retryable_unknown = True
                relay.save_snapshot(receipt_path)
                self.assertTrue(json.loads(receipt_path.read_text())['budget_unknown'])
                self.assertTrue(relay.non_retryable_unknown, 'observation must not clear a prior fence')
        finally:
            release.set()
            relay.close()
            server.shutdown()
            server.server_close()
            thread.join(timeout=3)

    def test_original_instruction_is_data_and_no_diagnostic_hint_is_injected(self):
        original = "Original 'task'; $(never_execute)\n保持原要求"
        config = PilotAgentConfig(grant_file='/etc/grants.json',
            harness_profile='autonomous_e2e', single_file_edit_patches=True)
        command = build_prompt_pipeline(original, config)
        prompt = shlex.split(command)[2]
        self.assertTrue(prompt.endswith(original))
        for forbidden in ('read-probe', '/opt/context-agent/verification',
                          'idx_items_order', '23505', 'startup PASS', 'queue p95'):
            self.assertNotIn(forbidden, prompt)
        for allowed in ('api/', 'python3', 'pytest', 'curl', 'OperatorClosureOnly'):
            self.assertIn(allowed, prompt)
        self.assertNotIn('--restore=latest', build_agent_argv(config))
        self.assertNotIn('--task-require-tool=process.run', build_agent_argv(config))

    def test_original_verifier_and_ordinary_agent_with_only_two_input_mounts(self):
        with tempfile.TemporaryDirectory() as directory:
            out=Path(directory)
            (out/'source-lock.json').write_text(json.dumps({'files':{}}))
            config = runner.make_config(out, out / 'original-task', Path('/binary'), Path('/grants'), '172.17.0.1')
        agent = config['agents'][0]
        self.assertEqual(agent['import_path'], 'terminal_bench_pilot.harbor_agent:ContextAgentTerminalBench')
        self.assertFalse(agent['kwargs']['restore_latest'])
        self.assertFalse(agent['kwargs']['require_probe_surface'])
        self.assertFalse(config['verifier']['disable'])
        self.assertEqual(config['retry']['max_retries'], 0)
        self.assertEqual(config['n_attempts'], 1)
        self.assertEqual(agent['override_timeout_sec'], 28800)
        self.assertEqual(len(config['environment']['mounts']), 2)
        self.assertTrue(all(mount['read_only'] for mount in config['environment']['mounts']))
        self.assertEqual(config['environment']['import_path'],
            'terminal_bench_pilot.cached_original_environment:CachedOriginalDockerEnvironment')
        self.assertEqual(len(config['environment']['extra_docker_compose']),1)
        self.assertEqual(config['environment']['kwargs']['agent_image_id'],runner.TASK_IMAGE_SHA)
        self.assertEqual(config['environment']['kwargs']['verifier_image_id'],runner.VERIFIER_IMAGE_SHA)
        self.assertNotIn('OPENAI_REQUIRE_RELAY_RETRY_AUTHORIZATION',agent['env'])
        self.assertIs(agent['kwargs']['strict_retry_gate'],True)
        self.assertEqual(Path(agent['kwargs']['private_runtime_evidence_dir']).name,'private-runtime-evidence')
        self.assertEqual(agent['env']['OPENAI_REQUEST_TIMEOUT_SECS'],'1860')
        for forbidden in ('probe.py', 'read-probe', 'candidate', 'override_cpus', 'override_memory_mb'):
            self.assertNotIn(forbidden, json.dumps(config))

    def test_source_mutation_and_extra_candidate_are_rejected(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            out, task, lock = prepared_fixture(root)
            runner.verify_source(task, lock)
            extra = task / 'external_probe.py'
            extra.write_text('do not admit')
            with self.assertRaisesRegex(RuntimeError, 'unexpected task files'):
                runner.verify_source(task, lock)
            extra.unlink()
            (task / 'instruction.md').write_text('changed requirements')
            with self.assertRaisesRegex(RuntimeError, 'source drift'):
                runner.verify_source(task, lock)

    def test_frozen_controller_change_blocks_before_provider_creation(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            out, _, _ = prepared_fixture(root)
            (out / 'controller/terminal_bench_pilot/harbor_agent.py').write_text('# different controller')
            with patch('terminal_bench_pilot.credential_relay.CredentialRelay') as relay:
                with self.assertRaisesRegex(RuntimeError, 'controller drift'):
                    runner.run(root, out)
                relay.assert_not_called()

    def test_missing_runtime_or_admitted_identity_does_not_create_relay(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            out, _, _ = prepared_fixture(root)
            (out / 'admission.json').write_text('{}')
            with patch.object(runner.shutil, 'which', return_value=None), \
                 patch.object(runner.importlib.util, 'find_spec', return_value=None), \
                 patch('terminal_bench_pilot.credential_relay.CredentialRelay') as relay:
                facts = runner.preflight(out, root)
                self.assertEqual(facts['supplier_calls'], 0)
                self.assertIn('identity_already_admitted; replay_refused', facts['blockers'])
                with self.assertRaisesRegex(RuntimeError, 'no provider admitted'):
                    runner.run(root, out)
                relay.assert_not_called()

    def test_observer_handles_partial_append_once_and_stores_no_tool_bodies(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            events = root / 'job/task__trial/agent/context-agent/events.jsonl'
            events.parent.mkdir(parents=True)
            snapshot = root / 'observation.json'
            observer = PassiveEventObserver(root / 'job', snapshot)
            call = {'seq': 1, 'event': {'type': 'tool_started',
                    'call': {'name': 'process.run', 'arguments': {'argv': ['python3', 'SECRET_TOOL_BODY']}}}}
            partial = json.dumps(call).encode()
            events.write_bytes(partial[:32])
            self.assertEqual(observer.poll()['trials']['task__trial']['event_counts'], {})
            with events.open('ab') as stream:
                stream.write(partial[32:] + b'\n')
            observer.poll()
            observer.poll()
            with events.open('ab') as stream:
                stream.write(partial + b'\n')
                stream.write((json.dumps({'event': {'type': 'context_prepared',
                    'diagnostics': {'focus_task_id': 'task-one', 'approx_active_tokens': 500}}}) + '\n').encode())
                stream.write((json.dumps({'event': {'type': 'model_used', 'input_tokens': 900}}) + '\n').encode())
            facts = observer.poll()['trials']['task__trial']
            self.assertEqual(facts['event_counts']['tool_started'], 2)
            self.assertEqual(facts['repeated_tool_arguments'], 1)
            self.assertEqual(facts['last_context_diagnostics']['approx_active_tokens'], 500)
            self.assertEqual(facts['peak_model_input_tokens'], 900)
            self.assertNotIn('SECRET_TOOL_BODY', snapshot.read_text())

    def test_observer_reports_evidence_gaps_and_identity_drift_without_control(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            events = root / 'job/task__trial/agent/context-agent/events.jsonl'
            events.parent.mkdir(parents=True)
            observer = PassiveEventObserver(root / 'job', root / 'observation.json')
            events.write_bytes(b'invalid\n' + b'x' * (2 * 1024 * 1024 + 3) + b'\n')
            first = observer.poll()
            self.assertEqual(first['application_probes_run'], 0)
            self.assertEqual(first['control_messages_sent'], 0)
            self.assertEqual(first['trials']['task__trial']['oversized_lines'], 1)
            self.assertEqual(first['trials']['task__trial']['malformed_lines'], 1)
            with events.open('a') as stream:
                for task_id in ('task-one', 'task-two'):
                    stream.write(json.dumps({'kind': 'session_end', 'task_id': task_id,
                                            'task_completed': False}) + '\n')
            facts = observer.poll()['trials']['task__trial']
            self.assertTrue(facts['identity_drift_observed'])
            self.assertFalse(facts['session_end']['task_completed'])
            events.write_text('')
            self.assertEqual(observer.poll()['trials']['task__trial']['stream_resets'], 1)

    def test_observation_io_failure_does_not_close_relay_before_harbor_exit(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            out, _, _ = prepared_fixture(root)
            class Process:
                pid = 123
                returncode = 0
                polls = 0
                def poll(self):
                    self.polls += 1
                    return None if self.polls < 3 else 0
            child = Process()
            class Relay:
                base_url = 'http://172.17.0.1:1234/v1'
                token = 'trial-test'
                attempts = []
                def __init__(self, **kwargs): pass
                def save_receipt(self, path): path.write_text('{}')
                def save_snapshot(self, path): path.write_text('{}')
                def close(self):
                    if child.polls < 3:
                        raise AssertionError('observation interrupted a live child')
            model = types.SimpleNamespace(model_dump_json=lambda **kwargs: json.dumps({
                'agents':[{'kwargs':{'strict_retry_gate':True},'env':{}}]}))
            modules = {'harbor.models.job.config': types.SimpleNamespace(
                JobConfig=types.SimpleNamespace(model_validate=lambda config: model))}
            inspect_results = [runner.TASK_IMAGE_SHA, runner.VERIFIER_IMAGE_SHA,
                               *['sha256:'+image.rsplit('@sha256:',1)[1] for image in runner.CACHED_IMAGE_REFS.values()],
                               '[{"IPAM":{"Config":[{"Gateway":"172.17.0.1"}]}}]']
            with patch.dict(sys.modules, modules), \
                 patch.object(runner, 'preflight', return_value={'blockers': []}), \
                 patch.object(runner.subprocess, 'check_output', side_effect=inspect_results), \
                 patch.object(runner.subprocess, 'run', return_value=types.SimpleNamespace(returncode=0, stdout='--state-dir=')), \
                 patch.object(runner.subprocess, 'Popen', return_value=child), \
                 patch.object(runner.time, 'sleep'), \
                 patch('terminal_bench_pilot.independent_host.require_managed_host'), \
                 patch('terminal_bench_pilot.network_reservation.reserve_networks'), \
                 patch('terminal_bench_pilot.network_reservation.finish_networks', return_value={}), \
                 patch('terminal_bench_pilot.credential_relay.CredentialRelay', Relay), \
                 patch.object(PassiveEventObserver, 'poll', side_effect=OSError('synthetic disk error')):
                runner.run(root, out)
            result = json.loads((out / 'run-result.json').read_text())
            self.assertEqual(result['supplier_calls'], 0)
            self.assertEqual(result['harbor_exit'], 0)
            self.assertEqual(result['status'], 'ended_without_trial_result')
            self.assertIn('OSError', result['observation_errors'])


if __name__ == '__main__':
    unittest.main()
