import asyncio
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import sys
import shlex
import tempfile
from types import SimpleNamespace
import unittest
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / 'scripts'))
from terminal_bench_pilot import harbor_agent as adapter

FLAG = 'OPENAI_REQUIRE_RELAY_RETRY_AUTHORIZATION'
SYNTHETIC_CREDENTIAL = 'private-fixture-credential-value'
EVENT_BYTES = (json.dumps({'schema': 'fixture.v1', 'seq': 11,
    'credential': SYNTHETIC_CREDENTIAL}, separators=(',', ':')) + '\n').encode()
CHECKPOINT_BYTES = b'{"fixture":true,"payload":"opaque-11","authority":"none"}\n'


class ArtifactCaptureTests(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory()
        self.addCleanup(self.temporary.cleanup)
        self.root = Path(self.temporary.name)
        self.trial = self.root / 'out/jobs/local-job/trial-fixture'
        self.logs = self.trial / 'agent'
        self.logs.mkdir(parents=True)
        self.private = self.root / 'out/private-runtime-evidence'

    def write_native_evidence(self):
        source = self.logs / 'context-agent'
        (source / 'state').mkdir(parents=True, exist_ok=True)
        (source / 'events.jsonl').write_bytes(EVENT_BYTES)
        (source / 'state/checkpoint.json').write_bytes(CHECKPOINT_BYTES)
        return source

    def agent(self, **kwargs):
        return adapter.ContextAgentTerminalBench(logs_dir=self.logs,
            grant_file='/checked-fixture-grants.json', harness_profile='autonomous_e2e', **kwargs)

    def invoke(self, agent, *, fail=False, use_sdk=False):
        self.command_env = None
        owner = self
        class Environment:
            async def exec(self, **kwargs):
                owner.command_env = dict(kwargs['env'])
                source = owner.write_native_evidence()
                parts = shlex.split(kwargs.get('command', ''))
                if 'python3' in parts:
                    index = parts.index('python3')
                    token = parts[index + 5]
                    directory = source / 'native-diagnostics' / token
                    directory.mkdir(parents=True)
                    (directory / 'command-exit.json').write_text(json.dumps({
                        'schema':'native-command-exit.v1', 'token':token,
                        'return_code':1 if fail else 0, 'drains_complete':True,
                        'errors':[], 'streams':{'stdout':{},'stderr':{}}}))
                    if use_sdk:
                        (directory / 'stderr.log').write_text(SYNTHETIC_CREDENTIAL)
                return SimpleNamespace(return_code=1 if fail else 0, stdout='', stderr='')
        environment = Environment()
        if not use_sdk:
            async def fake_exec(environment, command, env):
                result = await environment.exec(env=env, command=command)
                if result.return_code:
                    raise RuntimeError('synthetic native failure')
                return result
            agent.exec_as_agent = fake_exec
        with patch.dict(os.environ, {'TB_RELAY_BASE_URL':'http://127.0.0.1:1/v1',
                'TB_RELAY_TOKEN':'trial-public-fixture', FLAG:'1'}):
            return asyncio.run(agent.run('synthetic public instruction', environment))

    def test_policy_bit_is_strict_kwarg_and_never_sdk_extra_env(self):
        for value in ('1', 1, None):
            with self.subTest(value=value):
                with self.assertRaisesRegex(adapter.AdapterConfigurationError, 'boolean'):
                    self.agent(strict_retry_gate=value)
        with self.assertRaisesRegex(adapter.AdapterConfigurationError, 'strict_retry_gate kwarg'):
            self.agent(extra_env={FLAG:'1'})
        agent = self.agent(strict_retry_gate=True)
        self.invoke(agent)
        self.assertEqual(self.command_env[FLAG], '1')
        self.assertNotIn(FLAG, agent._extra_env)
        self.assertNotIn(FLAG, adapter.PROVIDER_ENV_KEYS)
        plain = self.agent()
        self.invoke(plain)
        self.assertNotIn(FLAG, self.command_env, 'a host env must not silently enable the gate')

    def test_native_return_captures_exact_bytes_without_restore_or_quiescence_claim(self):
        agent = self.agent(strict_retry_gate=True, private_runtime_evidence_dir=self.private)
        self.invoke(agent)
        status = agent.private_runtime_capture_status
        destination = self.private / self.trial.name
        self.assertEqual(status['status'], 'CAPTURED')
        self.assertFalse(status['may_restore'])
        self.assertFalse(status['source_quiescence_proven'])
        for name, expected in (('events.jsonl', EVENT_BYTES), ('state/checkpoint.json', CHECKPOINT_BYTES)):
            self.assertEqual((destination / name).read_bytes(), expected)
            entry = next(x for x in status['files'] if x['path'] == name)
            self.assertEqual(entry['sha256'], hashlib.sha256(expected).hexdigest())
            self.assertEqual(entry['bytes'], len(expected))
        self.assertEqual(json.loads((destination / 'capture-manifest.json').read_text())['status'], 'CAPTURED')
        exported = json.loads((self.logs / 'private-runtime-capture-status.json').read_text())
        self.assertEqual(exported['file_count'], 3)
        self.assertNotIn('files', exported)
        self.assertNotIn(SYNTHETIC_CREDENTIAL, json.dumps(status))

    def test_capture_failure_does_not_replace_the_native_exception(self):
        agent = self.agent(private_runtime_evidence_dir=self.trial / 'unsafe-private')
        with self.assertRaisesRegex(RuntimeError, 'synthetic native failure'):
            self.invoke(agent, fail=True)
        self.assertEqual(agent.private_runtime_capture_status['status'], 'FAILED')
        self.assertEqual(agent.private_runtime_capture_status['failures'][0]['code'], 'capture_path_overlap')
        self.assertFalse((self.trial / 'unsafe-private').exists())
        self.assertEqual(json.loads((self.logs / 'private-runtime-capture-status.json').read_text())['status'], 'FAILED')

    def test_failed_native_execution_still_captures_its_existing_bytes(self):
        agent = self.agent(private_runtime_evidence_dir=self.private)
        with self.assertRaisesRegex(RuntimeError, 'synthetic native failure'):
            self.invoke(agent, fail=True)
        self.assertEqual(agent.private_runtime_capture_status['status'], 'CAPTURED')
        self.assertEqual((self.private / self.trial.name / 'events.jsonl').read_bytes(), EVENT_BYTES)

    def test_existing_private_trial_is_refused_without_overwriting_or_deleting(self):
        source = self.write_native_evidence()
        first = adapter.capture_private_runtime_evidence(self.logs, self.private)
        self.assertEqual(first['status'], 'CAPTURED')
        sentinel = self.private / self.trial.name / 'sentinel'
        sentinel.write_bytes(b'preserve-existing-evidence')
        before = (self.private / self.trial.name / 'capture-manifest.json').read_bytes()
        (source / 'events.jsonl').write_bytes(b'new attempt refused')
        second = adapter.capture_private_runtime_evidence(self.logs, self.private)
        self.assertEqual(second['status'], 'FAILED')
        self.assertEqual(second['failures'][0]['code'], 'capture_destination_exists')
        self.assertEqual(sentinel.read_bytes(), b'preserve-existing-evidence')
        self.assertEqual((self.private / self.trial.name / 'capture-manifest.json').read_bytes(), before)
        self.assertEqual((self.private / self.trial.name / 'events.jsonl').read_bytes(), EVENT_BYTES)

    def test_jobs_destination_and_symbolic_input_are_refused(self):
        self.write_native_evidence()
        bad = self.root / 'out/jobs/private'
        result = adapter.capture_private_runtime_evidence(self.logs, bad)
        self.assertEqual(result['status'], 'FAILED')
        self.assertEqual(result['failures'][0]['code'], 'capture_destination_inside_jobs')
        self.assertFalse(bad.exists())
        link = self.logs / 'context-agent/linked.json'
        try:
            link.symlink_to(self.logs / 'context-agent/events.jsonl')
        except OSError:
            self.skipTest('symlink creation unavailable on this host')
        result = adapter.capture_private_runtime_evidence(self.logs, self.private)
        self.assertEqual(result['status'], 'FAILED')
        self.assertEqual(result['failures'][0]['code'], 'linked_capture_input')
        self.assertTrue((self.private / self.trial.name / 'capture-manifest.json').exists())
        self.assertEqual((self.logs / 'context-agent/events.jsonl').read_bytes(), EVENT_BYTES)

    def test_missing_source_or_bound_failure_is_explicit_in_fresh_manifest(self):
        result = adapter.capture_private_runtime_evidence(self.logs, self.private)
        self.assertEqual(result['status'], 'FAILED')
        self.assertEqual(result['failures'][0]['code'], 'capture_source_missing_or_linked')
        self.assertEqual(json.loads((self.private / self.trial.name / 'capture-manifest.json').read_text())['status'], 'FAILED')
        self.write_native_evidence()
        other = self.root / 'out/second-private-evidence'
        with patch.object(adapter, 'PRIVATE_EVIDENCE_MAX_FILE_BYTES', 1):
            result = adapter.capture_private_runtime_evidence(self.logs, other)
        self.assertEqual(result['status'], 'FAILED')
        self.assertEqual(result['failures'][0]['code'], 'capture_file_limit')

    def test_enumeration_is_bounded_even_for_empty_directories(self):
        source = self.write_native_evidence()
        for index in range(3):
            (source / ('empty-' + str(index))).mkdir()
        with patch.object(adapter, 'PRIVATE_EVIDENCE_MAX_ENTRIES', 2):
            result = adapter.capture_private_runtime_evidence(self.logs, self.private)
        self.assertEqual(result['status'], 'FAILED')
        self.assertEqual(result['failures'][0]['code'], 'capture_enumeration_limit')
        self.assertTrue((self.private / self.trial.name / 'capture-manifest.json').exists())

    def test_destination_reservation_race_never_writes_an_existing_directory(self):
        self.write_native_evidence()
        destination = self.private / self.trial.name
        mkdir = Path.mkdir
        def race(path, *args, **kwargs):
            if path == destination:
                mkdir(path, *args, **kwargs)
                (path / 'foreign-sentinel').write_bytes(b'not-owned-by-capture')
                raise FileExistsError('synthetic directory reservation race')
            return mkdir(path, *args, **kwargs)
        with patch.object(Path, 'mkdir', race):
            result = adapter.capture_private_runtime_evidence(self.logs, self.private)
        self.assertEqual(result['status'], 'FAILED')
        self.assertEqual(result['failures'][0]['code'], 'capture_destination_exists')
        self.assertEqual((destination / 'foreign-sentinel').read_bytes(), b'not-owned-by-capture')
        self.assertFalse((destination / 'capture-manifest.json').exists())

    def test_source_change_keeps_partial_evidence_and_reports_failed_verification(self):
        source = self.write_native_evidence()
        native_read = os.read
        changed = False
        def change_after_read(fd, size):
            nonlocal changed
            data = native_read(fd, size)
            if data and not changed:
                changed = True
                (source / 'events.jsonl').write_bytes(EVENT_BYTES + b'changed-during-capture')
            return data
        with patch.object(adapter.os, 'read', change_after_read):
            result = adapter.capture_private_runtime_evidence(self.logs, self.private)
        self.assertEqual(result['status'], 'FAILED')
        self.assertEqual(result['failures'][0]['code'], 'capture_source_changed')
        copied = self.private / self.trial.name / 'events.jsonl'
        self.assertTrue(copied.exists())
        entry = next(x for x in result['files'] if x['path'] == 'events.jsonl')
        self.assertTrue(entry['partial'])
        self.assertFalse(entry['source_verified'])
        self.assertEqual(entry['bytes'], copied.stat().st_size)
        self.assertEqual(entry['sha256'], hashlib.sha256(copied.read_bytes()).hexdigest())

    @unittest.skipUnless(os.name == 'posix', 'native command drain regression uses Linux shell')
    def test_cancelled_exec_waits_for_native_exit_tail_before_private_capture(self):
        source = self.write_native_evidence()
        agent = self.agent(private_runtime_evidence_dir=self.private,
                           jsonl_out=str(source / 'events.jsonl'))
        script = ('import pathlib,time; time.sleep(0.15); '
                  f'p=pathlib.Path({str(source / "events.jsonl")!r}); '
                  'p.write_bytes(p.read_bytes()+b"exit-tail\\n"); '
                  'print("native-final-output")')
        command = shlex.quote(sys.executable) + ' -B -c ' + shlex.quote(script)

        async def scenario():
            children = []
            async def execute(_environment, command, env):
                child = await asyncio.create_subprocess_shell(command,
                    stdout=asyncio.subprocess.PIPE, stderr=asyncio.subprocess.PIPE,
                    env={**os.environ, **env})
                children.append(child)
                stdout, stderr = await child.communicate()
                return SimpleNamespace(return_code=child.returncode,
                    stdout=stdout.decode(), stderr=stderr.decode())
            agent.exec_as_agent = execute
            try:
                with patch.object(adapter, 'build_prompt_pipeline', return_value=command), \
                     patch.dict(os.environ, {'TB_RELAY_BASE_URL':'http://127.0.0.1:1/v1',
                                            'TB_RELAY_TOKEN':'trial-fixture'}):
                    with self.assertRaises(asyncio.TimeoutError):
                        await asyncio.wait_for(agent.run('fixture', None), timeout=0.05)
            finally:
                for child in children:
                    await asyncio.wait_for(child.wait(), timeout=3)
        asyncio.run(scenario())
        self.assertEqual((self.private / self.trial.name / 'events.jsonl').read_bytes(),
                         EVENT_BYTES + b'exit-tail\n')
        self.assertEqual(agent.private_runtime_capture_status['status'], 'CAPTURED')
        self.assertTrue(agent.private_runtime_capture_status['command_exit_observed'])
        self.assertFalse(agent.private_runtime_capture_status['source_quiescence_proven'])

    def test_missing_exit_record_is_bounded_failed_capture_with_existing_bytes_preserved(self):
        self.write_native_evidence()
        async def scenario():
            with patch.object(adapter, 'NATIVE_EXIT_CAPTURE_GRACE_SECS', 0.01):
                return await adapter._observe_native_exit(self.logs, 'absent')
        observed = asyncio.run(scenario())
        self.assertFalse(observed)
        result = adapter.capture_private_runtime_evidence(self.logs, self.private,
                                                         command_exit_observed=observed)
        self.assertEqual(result['status'], 'FAILED')
        self.assertEqual(result['failures'][0]['code'], 'native_command_exit_not_observed')
        self.assertFalse(result['may_restore'])
        self.assertEqual((self.private / self.trial.name / 'events.jsonl').read_bytes(), EVENT_BYTES)

    @unittest.skipUnless(os.name == 'posix', 'native active-writer regression uses Linux shell')
    def test_cancelled_exec_with_writer_beyond_grace_keeps_failed_evidence_immutable(self):
        source = self.write_native_evidence()
        agent = self.agent(private_runtime_evidence_dir=self.private,
                           jsonl_out=str(source / 'events.jsonl'))
        script = ('import os,pathlib,time; '
                  f'p=pathlib.Path({str(source / "events.jsonl")!r}); '
                  'os.write(2,b"diagnostic-before-exit\\n"); '
                  '[(time.sleep(0.025),p.open("ab").write(b"still-running\\n")) for _ in range(16)]')
        command = shlex.quote(sys.executable) + ' -B -c ' + shlex.quote(script)
        async def scenario():
            children = []
            async def execute(_environment, command, env):
                child = await asyncio.create_subprocess_shell(command,
                    stdout=asyncio.subprocess.PIPE, stderr=asyncio.subprocess.PIPE,
                    env={**os.environ, **env})
                children.append(child)
                await child.communicate()
            agent.exec_as_agent = execute
            try:
                with patch.object(adapter, 'build_prompt_pipeline', return_value=command), \
                     patch.object(adapter, 'NATIVE_EXIT_CAPTURE_GRACE_SECS', 0.05), \
                     patch.dict(os.environ, {'TB_RELAY_BASE_URL':'http://127.0.0.1:1/v1',
                                            'TB_RELAY_TOKEN':'trial-fixture'}):
                    with self.assertRaises(asyncio.TimeoutError):
                        await asyncio.wait_for(agent.run('fixture', None), timeout=0.1)
                result = agent.private_runtime_capture_status
                self.assertEqual(result['status'], 'FAILED')
                self.assertFalse(result['command_exit_observed'])
                self.assertFalse(result['may_restore'])
                manifest = self.private / self.trial.name / 'capture-manifest.json'
                failed_bytes = manifest.read_bytes()
            finally:
                for child in children:
                    await asyncio.wait_for(child.wait(), timeout=3)
            self.assertEqual(manifest.read_bytes(), failed_bytes,
                             'later native exit must not rewrite failed evidence')
            stderr = list((source / 'native-diagnostics').glob('*/stderr.log'))
            self.assertEqual(len(stderr), 1)
            self.assertIn(b'diagnostic-before-exit', stderr[0].read_bytes())
        asyncio.run(scenario())

    def test_incomplete_or_failed_drain_record_does_not_open_capture_gate(self):
        source = self.write_native_evidence()
        directory = source / 'native-diagnostics' / 'fixture'
        directory.mkdir(parents=True)
        marker = directory / 'command-exit.json'
        bad_records = [[], {'schema':'native-command-exit.v1', 'token':'fixture',
            'return_code':0,'drains_complete':True,
            'errors':[{'stream':'stderr','error_type':'OSError'}],
            'streams':{'stdout':{},'stderr':{}}}]
        async def scenario():
            for record in bad_records:
                marker.write_text(json.dumps(record))
                with patch.object(adapter, 'NATIVE_EXIT_CAPTURE_GRACE_SECS', 0.01):
                    self.assertFalse(await adapter._observe_native_exit(self.logs, 'fixture'))
        asyncio.run(scenario())

    @unittest.skipUnless(os.name == 'posix', 'bounded native drain uses Linux shell')
    def test_native_output_is_drained_beyond_retention_limit_with_separate_tail(self):
        import subprocess
        source = self.write_native_evidence()
        token = 'bounded-output-fixture'
        script = ('import os; os.write(1,b"A"*200000); os.write(2,b"B"*200000); '
                  'os.write(1,b"stdout-final"); os.write(2,b"stderr-final"); raise SystemExit(7)')
        command = shlex.quote(sys.executable) + ' -B -c ' + shlex.quote(script)
        with patch.object(adapter, 'NATIVE_DIAGNOSTIC_SEGMENT_BYTES', 1024):
            wrapped = adapter._diagnostic_command(command, str(source / 'events.jsonl'), token)
        result = subprocess.run(['/bin/bash', '-c', wrapped], capture_output=True, timeout=5)
        self.assertEqual(result.returncode, 7)
        self.assertEqual(result.stdout, b'')
        self.assertEqual(result.stderr, b'')
        directory = source / 'native-diagnostics' / token
        record = json.loads((directory / 'command-exit.json').read_text())
        self.assertEqual(record['return_code'], 7)
        self.assertEqual(record['errors'], [])
        for name in ('stdout', 'stderr'):
            self.assertTrue(record['streams'][name]['truncated'])
            self.assertEqual(record['streams'][name]['observed_bytes'], 200012)
            self.assertLessEqual((directory / (name + '.log')).stat().st_size, 1024)
            tail = (directory / (name + '.tail.log')).read_bytes()
            self.assertLessEqual(len(tail), 1024)
            self.assertTrue(tail.endswith((name + '-final').encode()))
        first = (directory / 'command-exit.json').read_bytes()
        # Reusing even the diagnostic identity must not overwrite old output.
        result = subprocess.run(['/bin/bash', '-c', wrapped], capture_output=True, timeout=5)
        self.assertNotEqual(result.returncode, 0)
        self.assertEqual((directory / 'command-exit.json').read_bytes(), first)

    def test_later_write_to_an_already_copied_file_is_not_verified(self):
        source = self.write_native_evidence()
        native_read = os.read
        def change_earlier_file(fd, size):
            data = native_read(fd, size)
            if data == CHECKPOINT_BYTES:
                (source / 'events.jsonl').write_bytes(EVENT_BYTES + b'late-write')
            return data
        with patch.object(adapter.os, 'read', change_earlier_file):
            result = adapter.capture_private_runtime_evidence(self.logs, self.private)
        self.assertEqual(result['status'], 'FAILED')
        self.assertEqual(result['failures'][0]['code'], 'capture_source_changed')

    @unittest.skipUnless(importlib.util.find_spec('harbor') is not None, 'real SDK lifecycle requires Linux Harbor')
    def test_real_sdk_exec_env_and_credential_scrub_leave_private_bytes_unchanged(self):
        from harbor.trial.trial import Trial
        agent = self.agent(strict_retry_gate=True,
            private_runtime_evidence_dir=self.private,
            extra_env={'SYNTHETIC_SECRET_TOKEN':SYNTHETIC_CREDENTIAL})
        self.invoke(agent, use_sdk=True)
        self.assertEqual(self.command_env[FLAG], '1')
        self.assertNotIn(FLAG, agent.extra_env)
        self.assertEqual(agent.extra_env['SYNTHETIC_SECRET_TOKEN'], SYNTHETIC_CREDENTIAL)
        fixture = SimpleNamespace(agent=agent,
            task=SimpleNamespace(config=SimpleNamespace(verifier=SimpleNamespace(env={}))),
            config=SimpleNamespace(verifier=SimpleNamespace(env={})), user_agent=None,
            paths=SimpleNamespace(trial_dir=self.trial), logger=SimpleNamespace(debug=lambda *_a, **_k: None))
        Trial._scrub_jobs_dir(fixture)
        exported = (self.logs / 'context-agent/events.jsonl').read_bytes()
        self.assertNotIn(SYNTHETIC_CREDENTIAL.encode(), exported)
        self.assertIn(b'[REDACTED]', exported)
        self.assertEqual(json.loads(exported)['seq'], 11, 'public numeric values remain valid JSON')
        destination = self.private / self.trial.name
        self.assertEqual((destination / 'events.jsonl').read_bytes(), EVENT_BYTES)
        self.assertEqual((destination / 'state/checkpoint.json').read_bytes(), CHECKPOINT_BYTES)
        ordinary_stderr = next((self.logs / 'context-agent/native-diagnostics').glob('*/stderr.log'))
        private_stderr = next((destination / 'native-diagnostics').glob('*/stderr.log'))
        self.assertNotIn(SYNTHETIC_CREDENTIAL, ordinary_stderr.read_text())
        self.assertEqual(private_stderr.read_text(), SYNTHETIC_CREDENTIAL)


class OwnedNativeStopTests(unittest.IsolatedAsyncioTestCase):
    @unittest.skipUnless(os.name == 'posix','owned process group uses Linux signals')
    async def test_stop_request_waits_for_real_child_exit_and_preserves_exit_tail(self):
        await self.exercise(False)

    @unittest.skipUnless(os.name == 'posix','owned process group uses Linux signals')
    async def test_unresponsive_owned_child_is_bounded_without_a_graceful_ack_claim(self):
        await self.exercise(True)

    async def exercise(self,forced):
        from terminal_bench_pilot.quota_suspension import read_control_json
        with tempfile.TemporaryDirectory()as tmp:
            logs=Path(tmp)/'logs';source=logs/'context-agent';source.mkdir(parents=True)
            script=('import signal,time; from pathlib import Path; '
                +('signal.signal(signal.SIGTERM,signal.SIG_IGN); 'if forced else
                  'signal.signal(signal.SIGTERM,lambda *_: (print("real-exit-tail",flush=True),exit(3))); ')
                +'print("ready",flush=True); time.sleep(15)')
            command=shlex.quote(sys.executable)+' -u -B -c '+shlex.quote(script)
            with patch.object(adapter,'NATIVE_OWNED_STOP_GRACE_SECS',.2 if forced else 2):
                wrapped=adapter._diagnostic_command(command,str(source/'events.jsonl'),'owned-stop-fixture')
            child=await asyncio.create_subprocess_exec('/bin/bash','-c',wrapped,
                stdout=asyncio.subprocess.PIPE,stderr=asyncio.subprocess.PIPE)
            execution=asyncio.create_task(child.communicate())
            directory=source/'native-diagnostics/owned-stop-fixture'
            try:
                for _ in range(200):
                    try:
                        if b'ready'in(directory/'stdout.log').read_bytes():break
                    except FileNotFoundError:pass
                    await asyncio.sleep(.01)
                else:self.fail('owned child did not start')
                self.assertTrue(await adapter._request_native_stop(logs,'owned-stop-fixture',execution))
                self.assertTrue(await asyncio.wait_for(adapter._observe_native_exit(logs,'owned-stop-fixture'),5))
                await asyncio.wait_for(execution,2)
                record=await read_control_json(directory/'command-exit.json')
                self.assertTrue(record['stop_requested'])
                self.assertEqual(record['forced_stop'],forced)
                self.assertTrue(record['drains_complete'])
                self.assertFalse(record['may_restore'])
                if not forced:self.assertIn(b'real-exit-tail',(directory/'stdout.tail.log').read_bytes())
            finally:
                if child.returncode is None:child.kill()
                await child.wait()
                if not execution.done():execution.cancel()


if __name__ == '__main__':
    unittest.main()
