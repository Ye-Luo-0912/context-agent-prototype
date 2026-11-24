"""Bounded new allowance, retained data integrity and old authority fences."""
import copy
import hashlib
import json
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

from scripts.tests.test_terminal_bench_next_long_profile import profile_fixture
from terminal_bench_pilot import run_autonomous_e2e as runner, independent_host as host
from terminal_bench_pilot import magpie_glm_continuation_profile as profile
from terminal_bench_pilot import retained_original_environment as retained


def authorization(parent):
    return dict(parent_identity=parent, clarification='允许有界追加并续跑',
        additional_input_cap=2000000, additional_decision_limit=45,
        additional_duration_seconds=7200, max_stream_retries_per_request=20,
        model=profile.MODEL, reasoning_effort='max', service_tier='default')


def fixture(root):
    out, plan = profile_fixture(root, profile)
    parent = out.parent / 'tb999-autonomous-e2e-parent-fixture'
    parent.mkdir()
    (parent / 'plan.json').write_text('{}')
    (parent / 'provider-receipt.json').write_text('{}')
    (out / 'continuation-authorization.json').write_text(json.dumps(authorization(parent.name)), encoding='utf-8')
    (out / 'retained-redis.rdb').write_bytes(b'fixture-rdb-not-executed')
    (out / 'retained-state-override.json').write_text('{}')
    token = hashlib.sha256(out.name.encode()).hexdigest()[:24]
    manifest = dict(schema='retained-original-environment.v1', identity=out.name,
        parent_identity=parent.name, parent_plan_sha256=retained.digest(parent / 'plan.json'),
        parent_receipt_sha256=retained.digest(parent / 'provider-receipt.json'),
        authorization_sha256=retained.digest(out / 'continuation-authorization.json'),
        old_runtime_restored=False, old_processes_resumed=False,
        main_snapshot_image='sha256:' + '1' * 64,
        database_copies={service: dict(target='context-agent-cont-' + token + '-' + suffix,
            tree_sha256='2' * 64, bytes=12) for service, suffix in [('mysql-db','mysql'),('postgres-db','postgres')]},
        historical_observations=dict(original_tests=dict(passed=1, tests=2), failures=[]),
        overlay_sha256=retained.digest(out / 'retained-state-override.json'),
        redis_sha256=retained.digest(out / 'retained-redis.rdb'))
    (out / 'retained-environment.json').write_text(json.dumps(manifest), encoding='utf-8')
    plan.update(retained_environment_parent=parent.name, retained_environment_manifest='retained-environment.json',
        retained_environment_manifest_sha256=retained.digest(out / 'retained-environment.json'),
        continuation_authorization='continuation-authorization.json',
        continuation_authorization_sha256=retained.digest(out / 'continuation-authorization.json'))
    (out / 'plan.json').write_text(json.dumps(plan), encoding='utf-8')
    return out, plan, manifest


class RetainedContinuationTests(unittest.TestCase):
    def test_production_builders_bind_new_budget_retry_ceiling_and_retained_role(self):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            out, plan, _ = fixture(root)
            facts = runner.preflight(out, root)
            self.assertFalse(facts['provider_contacted'])
            config = runner.make_config(out, out/'task/live-database-cutover', root/plan['binary_relative'], out/'grants.json')
            agent = config['agents'][0]
            self.assertEqual(agent['kwargs']['max_rounds'],45)
            self.assertEqual(agent['kwargs']['timeout_secs'],7200)
            self.assertEqual(agent['override_timeout_sec'],7200)
            self.assertEqual(agent['model_name'],profile.MODEL)
            self.assertFalse(agent['kwargs']['restore_latest'])
            history = agent['kwargs']['task_goal'].split('<historical-observations>\n')[1].split('\n</historical-observations>')[0]
            self.assertEqual(json.loads(history)['original_tests'],dict(passed=1,tests=2))
            self.assertNotIn('restored_runtime_manifest',agent['kwargs'])
            self.assertIn('retained_original_environment',config['environment']['import_path'])
            self.assertFalse(config['verifier']['disable'])
            options = runner.relay_options(plan,out,'127.0.0.1')
            self.assertEqual(options['max_input_tokens_total'],2000000)
            self.assertEqual(options['max_output_tokens_total'],1900000)
            self.assertEqual(options['max_requests'],101)
            self.assertEqual(options['max_stream_retries_per_request'],20)
            self.assertEqual(options['max_consecutive_unknown_attempts'],21)
            self.assertEqual(options['max_retryable_stream_retries'],57)
            self.assertEqual(options['max_output_tokens'],65536)
            self.assertIn('retained_original_environment.py',runner.execution_controller_files(plan))
            self.assertEqual(host.EXECUTION_PROFILE_FILES[profile.PROFILE],'magpie_glm_continuation_profile.py')

    def test_profile_rejects_budget_model_and_old_native_restore_drift(self):
        with tempfile.TemporaryDirectory() as folder:
            out, plan, _ = fixture(Path(folder))
            for change in [dict(max_decisions=46),dict(input_cap=2000001),dict(agent_wall_seconds=7201),
                    dict(host_max_seconds=32400),dict(max_stream_retries_per_request=21),
                    dict(model='other'),dict(reasoning_effort='high'),dict(runtime_parent='closed'),
                    dict(continuation_parent='closed')]:
                with self.subTest(change=change),self.assertRaises(ValueError):
                    profile.relay_options({**plan,**change},out,'127.0.0.1')

    def test_manifest_accounting_overlay_redis_and_authorization_cannot_drift(self):
        with tempfile.TemporaryDirectory() as folder:
            out, plan, _ = fixture(Path(folder))
            for name in ['retained-state-override.json','retained-redis.rdb','continuation-authorization.json']:
                p=out/name;before=p.read_bytes();p.write_bytes(before+b' ')
                with self.subTest(name=name),self.assertRaises(ValueError):
                    retained.validate_manifest(out/'retained-environment.json',plan)
                p.write_bytes(before)
            parent=out.parent/plan['retained_environment_parent']
            (parent/'provider-receipt.json').write_text('{"changed":true}')
            with self.assertRaises(ValueError):retained.validate_manifest(out/'retained-environment.json',plan)

    def test_authorization_rejects_silent_extra_credit(self):
        valid=authorization('parent')
        retained.validate_authorization(valid,'parent')
        for change in [dict(additional_input_cap=2000001),dict(additional_decision_limit=46),
                dict(additional_duration_seconds=7201),dict(clarification='unknown'),dict(parent_identity='other')]:
            with self.subTest(change=change),self.assertRaises(ValueError):
                retained.validate_authorization({**valid,**change},'parent')

    def test_stopped_complete_services_require_clean_database_exit(self):
        rows=[]
        for index,name in enumerate(retained.SERVICES):
            mounts=[]
            if name in retained.DATABASE_PATHS:
                mounts=[dict(Type='volume',Destination=retained.DATABASE_PATHS[name],Name='fixture-'+name)]
            rows.append(dict(Id=str(index+1)*64,Image='sha256:'+'a'*64,
                Config=dict(Labels={'com.docker.compose.project':'fixture','com.docker.compose.service':name}),
                State=dict(Running=False,Status='exited',ExitCode=0),Mounts=mounts))
        self.assertEqual(set(retained.stopped_services(rows,'fixture')),set(retained.SERVICES))
        for mutate in ['running','database_failed','foreign','missing']:
            values=copy.deepcopy(rows)
            if mutate=='running':values[0]['State']['Running']=True
            elif mutate=='database_failed':values[1]['State']['ExitCode']=137
            elif mutate=='foreign':values[0]['Config']['Labels']['com.docker.compose.project']='other'
            else:values.pop()
            with self.subTest(mutate=mutate),self.assertRaises(ValueError):
                retained.stopped_services(values,'fixture')

    def test_volume_copy_never_adopts_existing_destination_or_ignores_inventory_failure(self):
        target='context-agent-cont-'+'a'*24+'-mysql'
        with patch.object(retained,'docker',return_value=target) as call:
            with self.assertRaises(ValueError):retained.clone_volume('source',target,'image','identity')
            self.assertEqual(call.call_count,1)
        with patch.object(retained,'docker',side_effect=RuntimeError('inventory unavailable')) as call:
            with self.assertRaises(RuntimeError):retained.clone_volume('source',target,'image','identity')
            self.assertEqual(call.call_count,1)


if __name__=='__main__':unittest.main()
