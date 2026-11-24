import hashlib,json,tempfile,unittest,asyncio
from pathlib import Path
import sys
sys.path.insert(0,str(Path(__file__).resolve().parents[1]))
from terminal_bench_pilot.harbor_agent import validate_restored_runtime_state,AdapterConfigurationError
from terminal_bench_pilot.harbor_agent import validate_restored_workspace_source,validate_continuation_observations
from terminal_bench_pilot.harbor_agent import ContextAgentTerminalBench,PilotAgentConfig
from terminal_bench_pilot.run_autonomous_e2e import build_same_task_workspace_source

class RuntimeContinuationTests(unittest.TestCase):
    def bundle(self,root):
        state=root/'state';(state/'checkpoints').mkdir(parents=True);(state/'authority').mkdir()
        payload=json.dumps({'current_task_id':'task-fixture','run_metadata':{'run_id':'run-fixture'},'terminal_commit':False}).encode()
        header={'payload_bytes':len(payload),'checksum':hashlib.sha256(payload).hexdigest()}
        (state/'checkpoints/final.json').write_bytes(json.dumps(header).encode()+b'\n'+payload+b'\n')
        for name in ('operations','process-effects','workspace-effects'):(state/'authority'/f'{name}.jsonl').write_bytes(b'')
        files={p.relative_to(root).as_posix():{'bytes':p.stat().st_size,'sha256':hashlib.sha256(p.read_bytes()).hexdigest()} for p in state.rglob('*') if p.is_file()}
        value={'schema':'operator-selected-runtime-state.v1','automatic_replay':False,'task_id':'task-fixture','source_run_id':'run-fixture','checkpoint':'state/checkpoints/final.json','files':files}
        path=root/'manifest.json';path.write_text(json.dumps(value));return path,value
    def test_complete_envelope_is_only_integrity_checked_not_core_authority(self):
        with tempfile.TemporaryDirectory() as directory:
            path,value=self.bundle(Path(directory));self.assertEqual(validate_restored_runtime_state(path)['task_id'],'task-fixture')
            self.assertNotIn('core_restore_accepted',value)
    def test_foreign_task_and_corrupt_state_are_refused(self):
        with tempfile.TemporaryDirectory() as directory:
            path,value=self.bundle(Path(directory));value['task_id']='foreign';path.write_text(json.dumps(value))
            with self.assertRaises(AdapterConfigurationError):validate_restored_runtime_state(path)
            value['task_id']='task-fixture';path.write_text(json.dumps(value))
            (path.parent/'state/authority/operations.jsonl').write_bytes(b'changed')
            with self.assertRaises(AdapterConfigurationError):validate_restored_runtime_state(path)
    def test_path_escape_unlisted_file_and_automatic_replay_are_refused(self):
        for scenario in ('escape','extra','replay'):
            with tempfile.TemporaryDirectory() as directory:
                path,value=self.bundle(Path(directory))
                if scenario=='escape':value['files']['state/../../outside']={'bytes':0,'sha256':'0'*64}
                elif scenario=='extra':(path.parent/'state/unlisted').write_bytes(b'x')
                else:value['automatic_replay']=True
                path.write_text(json.dumps(value))
                with self.assertRaises(AdapterConfigurationError):validate_restored_runtime_state(path)

    def workspace_bundle(self,root):
        runtime,value=self.bundle(root/'runtime')
        original=root/'original';original.mkdir()
        (original/'main.py').write_bytes(b'original\n')
        (original/'obsolete.py').write_bytes(b'delete\n')
        patch=root/'agent.patch'
        patch.write_bytes(('diff --git a/main.py b/main.py\n--- a/main.py\n+++ b/main.py\n'
            '@@ -1 +1 @@\n-original\n+agent\n'
            'diff --git a/obsolete.py b/obsolete.py\ndeleted file mode 100644\n'
            '--- a/obsolete.py\n+++ /dev/null\n@@ -1 +0,0 @@\n-delete\n').encode())
        value['source_patch_sha256']=hashlib.sha256(patch.read_bytes()).hexdigest()
        runtime.write_text(json.dumps(value))
        manifest=build_same_task_workspace_source(original,patch,runtime,root/'workspace')
        return runtime,value,manifest

    def test_same_task_workspace_source_keeps_exact_agent_bytes_and_bound_deletions(self):
        with tempfile.TemporaryDirectory() as directory:
            runtime,value,manifest=self.workspace_bundle(Path(directory))
            source,rows=validate_restored_workspace_source(manifest,runtime)
            self.assertEqual(source['task_id'],value['task_id'])
            self.assertEqual(rows[0][1].read_bytes(),b'agent\n')
            self.assertEqual(set(source['deleted_files']),{'api/obsolete.py'})
            self.assertEqual(source['deleted_files']['api/obsolete.py']['sha256'],
                             hashlib.sha256(b'delete\n').hexdigest())
            self.assertFalse(source['automatic_replay'])
            self.assertNotIn('core_restore_accepted',source)
            self.assertTrue((manifest.parent/'materialization-git-metadata').is_dir())
            self.assertFalse((manifest.parent/'files/api/.git').exists())

    def test_source_checkpoint_binding_and_candidate_drift_are_refused(self):
        for scenario in ('task','run','checkpoint','runtime_manifest','source_bytes','patch_binding','delete_escape'):
            with self.subTest(scenario=scenario),tempfile.TemporaryDirectory() as directory:
                runtime,value,manifest=self.workspace_bundle(Path(directory))
                source=json.loads(manifest.read_text())
                if scenario=='task':source['task_id']='foreign'
                elif scenario=='run':source['source_run_id']='foreign'
                elif scenario=='checkpoint':source['checkpoint_sha256']='0'*64
                elif scenario=='runtime_manifest':source['runtime_manifest_sha256']='0'*64
                elif scenario=='source_bytes':(manifest.parent/'files/api/main.py').write_text('human fix\n')
                elif scenario=='patch_binding':source['source_patch_sha256']='0'*64
                elif scenario=='delete_escape':source['deleted_files']['api/../../state/checkpoints/final.json']={'bytes':0,'sha256':'0'*64}
                manifest.write_text(json.dumps(source))
                with self.assertRaises(AdapterConfigurationError):
                    validate_restored_workspace_source(manifest,runtime)

    def test_public_historical_observations_do_not_bind_foreign_tasks_or_unbounded_data(self):
        with tempfile.TemporaryDirectory() as directory:
            runtime,value,manifest=self.workspace_bundle(Path(directory))
            path=Path(directory)/'observations.json'
            observations={'schema':'public-continuation-observations.v1','task_id':value['task_id'],
                'source_run_id':value['source_run_id'],'historical':True,
                'facts':['Previous materialized app failed its health check.'],'source_sha256':'a'*64}
            path.write_text(json.dumps(observations))
            self.assertTrue(validate_continuation_observations(path,value)['historical'])
            observations['task_id']='foreign';path.write_text(json.dumps(observations))
            with self.assertRaises(AdapterConfigurationError):validate_continuation_observations(path,value)

            observations['task_id']=value['task_id'];observations['facts']=['x'*513]
            path.write_text(json.dumps(observations))
            with self.assertRaises(AdapterConfigurationError):validate_continuation_observations(path,value)

    def test_install_keeps_source_restore_distinct_from_core_and_app_execution(self):
        with tempfile.TemporaryDirectory() as directory:
            root=Path(directory);runtime,value,manifest=self.workspace_bundle(root)
            logs=root/'logs';logs.mkdir();uploads=[];commands=[]
            class Environment:
                async def upload_file(self,source,target):uploads.append((Path(source).read_bytes(),target))
                async def upload_dir(self,source,target):uploads.append(('runtime',target))
            agent=object.__new__(ContextAgentTerminalBench)
            agent.config=PilotAgentConfig(grant_file='/etc/grants.json',harness_profile='autonomous_e2e',restore_latest=True)
            agent.restored_agent_manifest=None;agent.restored_runtime_manifest=str(runtime)
            agent.restored_workspace_manifest=str(manifest);agent.logs_dir=logs
            async def execute(_environment,*,command):commands.append(command)
            agent.exec_as_agent=execute
            asyncio.run(agent.install(Environment()))
            self.assertIn((b'agent\n','/app/api/main.py'),uploads)
            self.assertIn(('runtime',agent.config.state_dir),uploads)
            record=json.loads((logs/'restored-agent-candidate.json').read_text())
            self.assertTrue(record['same_task_source_bridge'])
            self.assertFalse(record['core_restore_accepted'])
            self.assertFalse(record['application_restarted'])
            self.assertFalse(record['judge_feedback_provided'])
            deletion=next(command for command in commands if 'p.unlink()' in command)
            self.assertIn('hashlib.sha256',deletion)
            self.assertIn('is_relative_to',deletion)

    def test_large_runtime_inventory_is_uploaded_not_embedded_in_exec_argv(self):
        with tempfile.TemporaryDirectory() as directory:
            root=Path(directory);runtime,value=self.bundle(root/'runtime')
            artifacts=runtime.parent/'state/artifacts';artifacts.mkdir()
            for index in range(1200):
                path=artifacts/(str(index).zfill(5)+'-'+'x'*70+'.txt')
                path.write_bytes(b'')
                value['files'][path.relative_to(runtime.parent).as_posix()]={
                    'bytes':0,'sha256':hashlib.sha256(b'').hexdigest()}
            runtime.write_text(json.dumps(value))
            self.assertGreater(runtime.stat().st_size,131072)
            logs=root/'logs';logs.mkdir();uploads=[];commands=[]
            class Environment:
                async def upload_file(self,source,target):uploads.append((Path(source),target))
                async def upload_dir(self,source,target):pass
            agent=object.__new__(ContextAgentTerminalBench)
            agent.config=PilotAgentConfig(grant_file='/etc/grants.json',harness_profile='autonomous_e2e',restore_latest=True)
            agent.restored_agent_manifest=None;agent.restored_runtime_manifest=str(runtime)
            agent.logs_dir=logs
            async def execute(_environment,*,command):commands.append(command)
            agent.exec_as_agent=execute
            asyncio.run(agent.install(Environment()))
            self.assertIn((runtime,'/tmp/context-agent-run/runtime-restore-manifest.json'),uploads)
            self.assertTrue(all(len(command.encode())<4096 for command in commands))
            verify=next(command for command in commands if 'json.loads(raw)' in command)
            self.assertIn(hashlib.sha256(runtime.read_bytes()).hexdigest(),verify)
            self.assertNotIn('x'*70,verify)
if __name__=='__main__':unittest.main()
