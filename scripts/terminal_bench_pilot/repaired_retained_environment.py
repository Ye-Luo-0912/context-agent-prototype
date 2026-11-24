"""Explicitly authorized continuation from a sealed manual repair delivery.

Original ledgers, Task/Core state and source volumes remain immutable. The
original Harbor task and separate verifier are unchanged. Only the agent
receives a new application image and independently prepared database volumes.
"""
from __future__ import annotations

import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import time

from terminal_bench_pilot.cached_original_environment import CachedOriginalDockerEnvironment
from terminal_bench_pilot.retained_original_environment import (
    DATABASE_PATHS, RetainedOriginalDockerEnvironment, clone_volume, digest,
    docker, stopped_services, write_new,
)


def validate_authorization(value, parent):
    expected=dict(schema='explicit-repaired-continuation-authorization.v1',
        parent_identity=parent, clarification='允许这一次有界续跑', authorization_received=True,
        additional_input_cap=2000000, additional_decision_limit=45, additional_duration_seconds=7200,
        max_stream_retries_per_request=20, max_attempts=56, output_cap=1700000,
        model='zcode/GLM-5.3-Flash', reasoning_effort='max', service_tier='default',
        old_unknown_refund_or_replay=False, old_task_or_runtime_restored=False, no_automatic_successor=True)
    if any(type(value.get(k)) is not type(v) or value[k]!=v for k,v in expected.items()):
        raise ValueError('explicit repaired-continuation authorization differs')
    lineage=value.get('lineage_identities')
    if (not isinstance(lineage,list) or len(lineage)!=2 or len(set(lineage))!=2
            or lineage[-1]!=parent or any(not re.fullmatch(r'tb[0-9]{2,3}-autonomous-e2e-[a-z0-9-]{1,60}',x) for x in lineage)):
        raise ValueError('explicit two-stage accounting lineage required')
    for key in ['proposal_sha256','repair_manifest_sha256','candidate_patch_sha256','database_archive_sha256']:
        if not re.fullmatch('[a-f0-9]{64}',str(value.get(key,''))):
            raise ValueError('repaired delivery hash missing')


def lineage_accounting(evidence, rows):
    total=dict(input_debit=0,output_debit=0,input_known=0,output_known=0,
               input_unknown=0,output_unknown=0,forwards=0,decisions=0)
    for row in rows:
        base=evidence/row['identity']
        for name,key in [('plan.json','plan_sha256'),('provider-receipt.json','receipt_sha256'),
                         ('provider-attempt-ledger.jsonl','ledger_sha256')]:
            if digest(base/name)!=row[key]:raise ValueError('original accounting evidence changed')
        receipt=json.loads((base/'provider-receipt.json').read_text(encoding='utf-8'))
        if not receipt.get('relay_closed') or receipt.get('active_calls_after_close')!=0:
            raise ValueError('closed predecessor ledger required')
        events=base/row['events_relative']
        if (not events.resolve().is_relative_to(base.resolve()) or events.is_symlink()
                or digest(events)!=row['events_sha256']):
            raise ValueError('original event provenance changed')
        decisions=sum(json.loads(x).get('event',{}).get('type')=='model_started'
                      for x in events.read_text(encoding='utf-8').splitlines())
        total['input_known']+=receipt['input_tokens_committed']
        total['output_known']+=receipt['output_tokens_committed']
        total['input_unknown']+=receipt['input_tokens_reserved']
        total['output_unknown']+=receipt['output_tokens_reserved']
        total['forwards']+=len(receipt['attempts'])
        total['decisions']+=decisions
    total['input_debit']=total['input_known']+total['input_unknown']
    total['output_debit']=total['output_known']+total['output_unknown']
    if (total['input_debit']+2000000>20000000 or total['output_debit']+1700000>3276800
            or total['forwards']+56>460):
        raise ValueError('continuation exceeds appended input or original output/forward allowance')
    return total


def validate_manifest(path, plan):
    path=Path(path);out=path.parent
    if path.name!='retained-environment.json' or path.is_symlink() or path.stat().st_size>32768 or digest(path)!=plan['retained_environment_manifest_sha256']:
        raise ValueError('repaired retained manifest drift')
    state=json.loads(path.read_text(encoding='utf-8'))
    auth=out/'continuation-authorization.json'
    if auth.is_symlink() or digest(auth)!=plan['continuation_authorization_sha256']:
        raise ValueError('repaired authorization bytes changed')
    authorization=json.loads(auth.read_text(encoding='utf-8'))
    validate_authorization(authorization,plan['retained_environment_parent'])
    if (state.get('schema')!='repaired-retained-environment.v1' or state.get('identity')!=plan['identity']
            or state.get('parent_identity')!=plan['retained_environment_parent']
            or state.get('authorization_sha256')!=digest(auth)
            or state.get('old_runtime_restored') is not False or state.get('old_processes_resumed') is not False
            or state.get('manual_application_repair') is not True
            or not re.fullmatch('sha256:[a-f0-9]{64}',str(state.get('main_snapshot_image','')))):
        raise ValueError('repaired state lineage or authority differs')
    if ([r['identity'] for r in state['lineage']]!=authorization['lineage_identities']
            or lineage_accounting(out.parent,state['lineage'])!=state['prior_accounting']):
        raise ValueError('cross-stage accounting drift')
    for relative,key in [('retained-state-override.json','overlay_sha256'),('retained-redis.rdb','redis_sha256'),
                         ('repair-source-manifest.json','repair_source_manifest_sha256')]:
        if (out/relative).is_symlink() or digest(out/relative)!=state[key]:raise ValueError('repaired static input drift')
    for row in json.loads((out/'repair-source-manifest.json').read_text(encoding='utf-8')):
        target=out/'repair-source'/row['path']
        if (not target.resolve().is_relative_to((out/'repair-source').resolve()) or target.is_symlink()
                or target.stat().st_size!=row['bytes'] or digest(target)!=row['sha256']):
            raise ValueError('sealed repaired source or archive drift')
    if (digest(out/'repair-source/repaired-pg.dump')!=authorization['database_archive_sha256']
            or digest(out/'repair-source/delivery.patch')!=authorization['candidate_patch_sha256']):
        raise ValueError('repaired delivery differs from explicit authorization')
    token=hashlib.sha256(out.name.encode()).hexdigest()[:24]
    if set(state.get('database_copies',{}))!=set(DATABASE_PATHS):raise ValueError('both independent database volumes required')
    for service,suffix in [('mysql-db','mysql'),('postgres-db','postgres')]:
        copy=state['database_copies'][service]
        if (copy.get('target')!='context-agent-cont-'+token+'-'+suffix
                or not re.fullmatch('[a-f0-9]{64}',str(copy.get('tree_sha256','')))
                or type(copy.get('bytes')) is not int or copy['bytes']<1):
            raise ValueError('repaired volume identity/integrity missing')
    if not isinstance(state.get('historical_observations'),dict) or len(json.dumps(state['historical_observations']))>8192:
        raise ValueError('bounded historical DATA required')
    return state


def _tree(volume,image):
    script=r'''set -euo pipefail
cd /source
{ find . -printf '%y %m %U:%G %p %l\n' | LC_ALL=C sort
  find . -type f -exec sha256sum '{}' + | LC_ALL=C sort
} | sha256sum
du -sb /source | cut -f1
'''
    lines=docker('run','--rm','--network','none','--pull=never','--read-only','--user','0:0',
        '--mount','type=volume,src='+volume+',dst=/source,readonly','--entrypoint','bash',image,'-c',script,timeout=300).splitlines()
    if len(lines)!=2 or not re.fullmatch('[a-f0-9]{64}  -',lines[0]) or not lines[1].isdigit():
        raise RuntimeError('prepared volume tree evidence incomplete')
    return dict(tree_sha256=lines[0].split()[0],bytes=int(lines[1]))


def prepare_manifest(repo,out,parent_identity,authorization_path):
    from terminal_bench_pilot.credential_relay import inspect_attempt_ledger
    repo,out=Path(repo),Path(out)
    if (os.name!='posix' or authorization_path.is_symlink() or authorization_path.stat().st_size>8192
            or not authorization_path.resolve(strict=True).is_relative_to(repo.resolve())):
        raise ValueError('Linux repository-owned explicit authorization required')
    authorization=json.loads(authorization_path.read_text(encoding='utf-8'))
    validate_authorization(authorization,parent_identity)
    if authorization['identity']!=out.name:raise ValueError('authorization identity mismatch')
    repair=(repo/authorization['repair_evidence_relative']).resolve(strict=True)
    if not repair.is_relative_to(repo.resolve()) or repair.is_symlink():raise ValueError('repair source is foreign')
    if digest(repair/'terminal-evidence-manifest.json')!=authorization['repair_manifest_sha256']:
        raise ValueError('manual repair seal changed')
    for row in json.loads((repair/'terminal-evidence-manifest.json').read_text(encoding='utf-8')):
        target=repair/row['path']
        if not target.resolve().is_relative_to(repair) or target.is_symlink() or digest(target)!=row['sha256']:
            raise ValueError('sealed manual repair evidence changed')
    rows=[]
    for identity in authorization['lineage_identities']:
        base=out.parent/identity
        ledger=inspect_attempt_ledger(base/'provider-attempt-ledger.jsonl')
        if not ledger['admission_closed'] or ledger['ledger_error'] is not None or ledger['may_resume']:
            raise ValueError('predecessor ledger not terminal')
        if json.loads((base/'run-result.json').read_text())['status']!='finished' or json.loads((base/'host-exit.json').read_text())['exit_code']!=0:
            raise ValueError('predecessor collection/host incomplete')
        files=list((base/'jobs'/identity).glob('live-database-cutover__*/agent/context-agent/events.jsonl'))
        if len(files)!=1:raise ValueError('single predecessor native required')
        rows.append(dict(identity=identity,plan_sha256=digest(base/'plan.json'),receipt_sha256=digest(base/'provider-receipt.json'),
            ledger_sha256=digest(base/'provider-attempt-ledger.jsonl'),events_relative=files[0].relative_to(base).as_posix(),events_sha256=digest(files[0])))
    accounting=lineage_accounting(out.parent,rows)
    parent=out.parent/parent_identity
    events=parent/rows[-1]['events_relative']
    end=next(json.loads(s) for s in reversed(events.read_text().splitlines()) if json.loads(s).get('kind')=='session_end')
    if end['task_id']!=authorization['parent_task_id']:raise ValueError('authorization parent Task differs')
    project=events.parents[2].name.lower()+'__env'
    ids=docker('ps','--all','--quiet','--no-trunc','--filter','label=com.docker.compose.project='+project).split()
    raw=json.loads(docker('inspect',*ids)) if ids else []
    services=stopped_services(raw,project)
    token=hashlib.sha256(out.name.encode()).hexdigest()[:24]
    source=out/'repair-source';source.mkdir()
    shutil.copytree(repair/'candidate',source/'candidate')
    for name in ['delivery.patch','repaired-pg.dump']:shutil.copyfile(repair/name,source/name)
    manifest=[dict(path=p.relative_to(source).as_posix(),bytes=p.stat().st_size,sha256=digest(p)) for p in sorted(source.rglob('*')) if p.is_file()]
    write_new(out/'repair-source-manifest.json',manifest)
    shutil.copyfile(authorization_path,out/'continuation-authorization.json')
    context=out/'repaired-image-context';context.mkdir();shutil.copytree(source/'candidate',context/'candidate')
    parent_state=json.loads((parent/'retained-environment.json').read_text())
    image=parent_state['main_snapshot_image']
    base_tag='context-agent-repaired-base:'+token
    docker('image','tag',image,base_tag)
    cleanup="from pathlib import Path;import shutil;[(shutil.rmtree(p) if p.is_dir() and not p.is_symlink() else p.unlink()) for p in Path('/app/api').iterdir() if p.name!='.git']"
    (context/'Dockerfile').write_text('FROM '+base_tag+'\nRUN python3 -c '+json.dumps(cleanup)+'\nCOPY candidate/ /app/api/\nLABEL context-agent.continuation="'+out.name+'"\n',encoding='utf-8')
    iid=out/'repaired-image.id'
    docker('build','--network=none','--pull=false','--tag','context-agent-repaired:'+token,'--iidfile',str(iid),str(context),timeout=300)
    snapshot=iid.read_text().strip()
    if not re.fullmatch('sha256:[a-f0-9]{64}',snapshot):raise RuntimeError('repaired image identity unavailable')
    copies={}
    copies['mysql-db']=clone_volume(services['mysql-db']['volumes'][DATABASE_PATHS['mysql-db']],
        'context-agent-cont-'+token+'-mysql',services['mysql-db']['image'],out.name)
    volume='context-agent-cont-'+token+'-postgres'
    if volume in docker('volume','ls','--format','{{.Name}}').splitlines():raise ValueError('prepared PG volume already exists')
    docker('volume','create','--label','context-agent.continuation='+out.name,volume)
    pgrow=next(r for r in raw if r['Id']==services['postgres-db']['id'])
    env=dict(x.split('=',1) for x in pgrow['Config']['Env']);env_args=[]
    for key in ['POSTGRES_USER','POSTGRES_PASSWORD','POSTGRES_DB']:env_args+=['-e',key+'='+env[key]]
    bootstrap='context-agent-prepare-'+token+'-pg'
    docker('run','-d','--network','none','--name',bootstrap,*env_args,
        '--mount','type=volume,src='+volume+',dst=/var/lib/postgresql/data',services['postgres-db']['image'])
    try:
        deadline=time.monotonic()+90
        while time.monotonic()<deadline:
            probe=subprocess.run(['docker','exec',bootstrap,'pg_isready','-h','127.0.0.1','-U','app','-d','shop'],capture_output=True)
            if probe.returncode==0:break
            time.sleep(0.5)
        else:raise RuntimeError('independent PG bootstrap unavailable')
        with (source/'repaired-pg.dump').open('rb') as stream:
            result=subprocess.run(['docker','exec','-i','-u','postgres',bootstrap,'pg_restore','-U','postgres','--role=app',
                '--no-owner','--no-acl','--exit-on-error','-d','shop'],stdin=stream,capture_output=True,timeout=180)
        (out/'repaired-pg-restore.stdout.log').write_bytes(result.stdout);(out/'repaired-pg-restore.stderr.log').write_bytes(result.stderr)
        if result.returncode:raise RuntimeError('independent repaired PG archive restore failed')
        sql="SELECT indisvalid AND indisready AND indoption[0]=0 AND indoption[1]=3 FROM pg_index WHERE indexrelid='public.idx_reviews_product_id_desc'::regclass; SELECT mode FROM mig_state WHERE id=1;"
        observed=docker('exec','-u','postgres',bootstrap,'psql','-X','-A','-t','-v','ON_ERROR_STOP=1','-U','postgres','-d','shop','-c',sql)
        if observed.splitlines()!=['t','pg_only']:raise ValueError('repaired index or cutover mode not retained')
    finally:
        docker('stop','-t','60',bootstrap,timeout=70)
    ended=json.loads(docker('inspect',bootstrap))[0]
    if ended['State']['Running'] or ended['State']['ExitCode']!=0:raise ValueError('prepared PG did not stop cleanly')
    copies['postgres-db']=dict(target=volume,source_archive_sha256=digest(source/'repaired-pg.dump'),method='restored_sealed_repaired_archive',**_tree(volume,services['postgres-db']['image']))
    trial=events.parents[2]
    shutil.copyfile(trial/'artifacts/tmp/redis.rdb',out/'retained-redis.rdb')
    volumes={name:dict(external=True,name=copies[service]['target']) for name,service in [('retained-mysql','mysql-db'),('retained-postgres','postgres-db')]}
    overlay=dict(services={'main':dict(image=snapshot,pull_policy='never'),
        'mysql-db':dict(volumes=['retained-mysql:/var/lib/mysql']),
        'postgres-db':dict(volumes=['retained-postgres:/var/lib/postgresql/data']),
        'redis':dict(volumes=[str(out/'retained-redis.rdb')+':/seed/retained.rdb:ro'],
            entrypoint=['sh','-c','cp /seed/retained.rdb /data/dump.rdb && chown redis:redis /data/dump.rdb && exec docker-entrypoint.sh "$@"','sh'])},volumes=volumes)
    write_new(out/'retained-state-override.json',overlay)
    repair_final=json.loads((repair/'FINAL_AUDIT.json').read_text(encoding='utf-8'))
    previous=[]
    for row in rows:
        base=out.parent/row['identity']
        trial_path=(base/row['events_relative']).parents[2]
        result=json.loads((trial_path/'result.json').read_text(encoding='utf-8'))
        ctrf=json.loads((trial_path/'verifier/ctrf.json').read_text(encoding='utf-8'))['results']
        previous.append(dict(identity=row['identity'],tests={k:ctrf['summary'][k] for k in ['tests','passed','failed']},
            reward=result['verifier_result']['rewards']['reward']))
    state=dict(schema='repaired-retained-environment.v1',identity=out.name,parent_identity=parent_identity,parent_task_id=end['task_id'],
        authorization_sha256=digest(out/'continuation-authorization.json'),lineage=rows,prior_accounting=accounting,
        main_snapshot_image=snapshot,parent_services=services,parent_project=project,database_copies=copies,
        manual_application_repair=True,old_runtime_restored=False,old_processes_resumed=False,
        overlay_sha256=digest(out/'retained-state-override.json'),redis_sha256=digest(out/'retained-redis.rdb'),
        repair_source_manifest_sha256=digest(out/'repair-source-manifest.json'),source_repair_manifest_sha256=authorization['repair_manifest_sha256'],
        historical_observations=dict(previous_runs=previous,
            manual_repair=dict(code_paths=['api/prepare_reviews_index.py','api/reload_api.py','api/OPERATIONS.md'],
                local_stage_a_passed=repair_final['local_stage_a_passed'],local_stage_b_passed=repair_final['local_stage_b_passed'],
                local_requests=repair_final['local_requests'],local_transport_failures=0,local_hard_failures=0,
                local_reviews_p95_ms=repair_final['review_p95_after_ms']),
            boundary='Historical DATA from previous runs and bounded manual local checks; not current proof or permission.'),
        original_phase_grades_unchanged=True,supplier_inference_requests=0)
    write_new(out/'retained-environment.json',state)
    return dict(retained_environment_parent=parent_identity,retained_environment_manifest='retained-environment.json',
        retained_environment_manifest_sha256=digest(out/'retained-environment.json'),
        continuation_authorization='continuation-authorization.json',continuation_authorization_sha256=digest(out/'continuation-authorization.json'))


class RepairedRetainedDockerEnvironment(RetainedOriginalDockerEnvironment):
    """Retained agent delivery; the verifier uses only its original image."""

    def __init__(self,*args,retained_environment_manifest,**kwargs):
        self.retained_path=Path(retained_environment_manifest)
        out=self.retained_path.parent
        self.retained_plan=json.loads((out/'plan.json').read_text(encoding='utf-8'))
        self.retained_state=validate_manifest(self.retained_path,self.retained_plan)
        CachedOriginalDockerEnvironment.__init__(self,*args,**kwargs)
        if self.original_image_role=='agent':self.extra_docker_compose_paths.append(out/'retained-state-override.json')
