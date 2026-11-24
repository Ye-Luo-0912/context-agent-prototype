"""New bounded allowance, repaired data provenance and closed lineage fences."""
import copy
import hashlib
import json
from pathlib import Path
import tempfile
import unittest

from scripts.tests.test_terminal_bench_next_long_profile import profile_fixture
from terminal_bench_pilot import run_autonomous_e2e as runner
from terminal_bench_pilot import magpie_glm_repaired_profile as profile
from terminal_bench_pilot import repaired_retained_environment as retained


def fixture(root):
    out,plan=profile_fixture(root,profile)
    identities=['tb997-autonomous-e2e-lineage-fixture','tb998-autonomous-e2e-lineage-fixture']
    rows=[]
    for identity in identities:
        base=out.parent/identity;base.mkdir()
        (base/'plan.json').write_text('{}')
        receipt=dict(relay_closed=True,active_calls_after_close=0,input_tokens_committed=10,
            output_tokens_committed=20,input_tokens_reserved=2,output_tokens_reserved=3,attempts=[{}])
        (base/'provider-receipt.json').write_text(json.dumps(receipt))
        (base/'provider-attempt-ledger.jsonl').write_text('synthetic ledger bytes; never replayed')
        (base/'events.jsonl').write_text(json.dumps(dict(event=dict(type='model_started')))+'\n')
        rows.append(dict(identity=identity,plan_sha256=retained.digest(base/'plan.json'),
            receipt_sha256=retained.digest(base/'provider-receipt.json'),ledger_sha256=retained.digest(base/'provider-attempt-ledger.jsonl'),
            events_relative='events.jsonl',events_sha256=retained.digest(base/'events.jsonl')))
    auth=dict(schema='explicit-repaired-continuation-authorization.v1',parent_identity=identities[-1],
        clarification='允许这一次有界续跑',authorization_received=True,additional_input_cap=2000000,
        additional_decision_limit=45,additional_duration_seconds=7200,max_stream_retries_per_request=20,
        max_attempts=56,output_cap=1700000,model=profile.MODEL,reasoning_effort='max',service_tier='default',
        old_unknown_refund_or_replay=False,old_task_or_runtime_restored=False,no_automatic_successor=True,
        lineage_identities=identities,proposal_sha256='a'*64,repair_manifest_sha256='b'*64)
    source=out/'repair-source';(source/'candidate').mkdir(parents=True)
    for relative,body in [('candidate/main.py',b'# fixture'),('delivery.patch',b'fixture-patch'),('repaired-pg.dump',b'fixture-archive')]:
        (source/relative).write_bytes(body)
    auth.update(candidate_patch_sha256=retained.digest(source/'delivery.patch'),database_archive_sha256=retained.digest(source/'repaired-pg.dump'))
    (out/'continuation-authorization.json').write_text(json.dumps(auth),encoding='utf-8')
    manifest=[dict(path=p.relative_to(source).as_posix(),bytes=p.stat().st_size,sha256=retained.digest(p)) for p in sorted(source.rglob('*')) if p.is_file()]
    (out/'repair-source-manifest.json').write_text(json.dumps(manifest))
    (out/'retained-state-override.json').write_text('{}');(out/'retained-redis.rdb').write_bytes(b'fixture-redis')
    token=hashlib.sha256(out.name.encode()).hexdigest()[:24]
    state=dict(schema='repaired-retained-environment.v1',identity=out.name,parent_identity=identities[-1],
        authorization_sha256=retained.digest(out/'continuation-authorization.json'),lineage=rows,
        prior_accounting=retained.lineage_accounting(out.parent,rows),manual_application_repair=True,
        old_runtime_restored=False,old_processes_resumed=False,main_snapshot_image='sha256:'+'c'*64,
        database_copies={k:dict(target='context-agent-cont-'+token+'-'+v,bytes=12,tree_sha256='d'*64)
            for k,v in [('mysql-db','mysql'),('postgres-db','postgres')]},
        historical_observations=dict(scope='historical DATA only, not current proof'),
        overlay_sha256=retained.digest(out/'retained-state-override.json'),redis_sha256=retained.digest(out/'retained-redis.rdb'),
        repair_source_manifest_sha256=retained.digest(out/'repair-source-manifest.json'))
    (out/'retained-environment.json').write_text(json.dumps(state))
    plan.update(retained_environment_parent=identities[-1],retained_environment_manifest='retained-environment.json',
        retained_environment_manifest_sha256=retained.digest(out/'retained-environment.json'),
        continuation_authorization='continuation-authorization.json',continuation_authorization_sha256=retained.digest(out/'continuation-authorization.json'))
    (out/'plan.json').write_text(json.dumps(plan))
    return out,plan,state,auth


class RepairedContinuationTests(unittest.TestCase):
    def test_real_builders_bind_remaining_allowance_without_restoring_authority(self):
        with tempfile.TemporaryDirectory() as directory:
            root=Path(directory);out,plan,state,_=fixture(root)
            facts=runner.preflight(out,root)
            self.assertFalse(facts['provider_contacted'])
            config=runner.make_config(out,out/'task/live-database-cutover',root/plan['binary_relative'],out/'grants.json')
            agent=config['agents'][0]
            self.assertEqual(agent['kwargs']['max_rounds'],45)
            self.assertEqual(agent['kwargs']['transport_attempt_limit'],56)
            self.assertFalse(agent['kwargs']['restore_latest'])
            self.assertIn('repaired_retained_environment',config['environment']['import_path'])
            self.assertIn('historical-observations',agent['kwargs']['task_goal'])
            self.assertNotIn('restored_runtime_manifest',agent['kwargs'])
            options=runner.relay_options(plan,out,'127.0.0.1')
            for key,value in [('max_requests',56),('max_input_tokens_total',2000000),('max_output_tokens_total',1700000),
                              ('max_stream_retries_per_request',20),('max_output_tokens',65536)]:
                self.assertEqual(options[key],value)
            self.assertEqual(state['prior_accounting']['input_unknown'],4)
            self.assertEqual(state['prior_accounting']['output_unknown'],6)

    def test_budget_route_and_expired_native_restore_drift_refused(self):
        with tempfile.TemporaryDirectory() as directory:
            out,plan,_,_=fixture(Path(directory))
            for change in [dict(max_attempts=57),dict(max_decisions=46),dict(input_cap=2000001),dict(output_cap=1800000),
                           dict(agent_wall_seconds=7201),dict(model='other'),dict(service_tier='priority'),
                           dict(runtime_parent='closed'),dict(continuation_parent='closed')]:
                with self.subTest(change=change),self.assertRaises(ValueError):
                    profile.relay_options({**plan,**change},out,'127.0.0.1')

    def test_only_this_new_explicit_budget_reply_is_accepted(self):
        with tempfile.TemporaryDirectory() as directory:
            _,_,_,auth=fixture(Path(directory))
            retained.validate_authorization(auth,auth['parent_identity'])
            for change in [dict(authorization_received=False),dict(clarification='允许有界追加并续跑'),
                           dict(additional_decision_limit=46),dict(output_cap=1700001),dict(max_attempts=57),
                           dict(old_task_or_runtime_restored=True)]:
                with self.subTest(change=change),self.assertRaises(ValueError):
                    retained.validate_authorization({**auth,**change},auth['parent_identity'])

    def test_repaired_files_archive_lineage_and_overlay_cannot_drift(self):
        with tempfile.TemporaryDirectory() as directory:
            out,plan,state,_=fixture(Path(directory))
            files=[out/'repair-source/candidate/main.py',out/'repair-source/repaired-pg.dump',out/'retained-state-override.json',
                   out.parent/state['lineage'][0]['identity']/'provider-receipt.json']
            for path in files:
                before=path.read_bytes();path.write_bytes(before+b' ')
                with self.subTest(path=str(path)),self.assertRaises(ValueError):
                    retained.validate_manifest(out/'retained-environment.json',plan)
                path.write_bytes(before)

    def test_unknown_reservations_cannot_be_dropped_to_mint_original_headroom(self):
        with tempfile.TemporaryDirectory() as directory:
            out,_,state,_=fixture(Path(directory))
            rows=copy.deepcopy(state['lineage'])
            path=out.parent/rows[0]['identity']/'provider-receipt.json'
            value=json.loads(path.read_text());value['output_tokens_reserved']=1700000
            path.write_text(json.dumps(value));rows[0]['receipt_sha256']=retained.digest(path)
            with self.assertRaisesRegex(ValueError,'allowance'):retained.lineage_accounting(out.parent,rows)


if __name__=='__main__':unittest.main()
