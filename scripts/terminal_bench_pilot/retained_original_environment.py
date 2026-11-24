"""Clone a stopped, audited environment into a separately budgeted continuation.

Only the prior agent's filesystem and quiescent database files are copied.
Old log mounts, Runtime state, process handles and Core authority are excluded.
The original separate Harbor collector/verifier remains responsible for grading.
"""
from __future__ import annotations

import hashlib
import json
import os
from pathlib import Path
import re
import subprocess

from terminal_bench_pilot.cached_original_environment import CachedOriginalDockerEnvironment

SERVICES = ('main', 'mysql-db', 'postgres-db', 'redis', 'customer')
DATABASE_PATHS = {'mysql-db': '/var/lib/mysql', 'postgres-db': '/var/lib/postgresql/data'}


def digest(path):
    return hashlib.sha256(Path(path).read_bytes()).hexdigest()


def write_new(path, value):
    with Path(path).open('x', encoding='utf-8') as stream:
        json.dump(value, stream, indent=2, ensure_ascii=False)
        stream.write('\n')
        stream.flush()
        os.fsync(stream.fileno())


def validate_authorization(authorization, parent_identity):
    if (authorization.get('parent_identity') != parent_identity
            or authorization.get('clarification') != '允许有界追加并续跑'
            or authorization.get('additional_input_cap') != 2000000
            or authorization.get('additional_decision_limit') != 45
            or authorization.get('additional_duration_seconds') != 7200
            or authorization.get('max_stream_retries_per_request') != 20
            or authorization.get('model') != 'zcode/GLM-5.3-Flash'
            or authorization.get('reasoning_effort') != 'max'
            or authorization.get('service_tier') != 'default'):
        raise ValueError('explicit bounded continuation authorization differs')


def docker(*arguments, timeout=60):
    result = subprocess.run(['docker', *arguments], capture_output=True, text=True, timeout=timeout)
    if result.returncode:
        # Arguments may contain benchmark environment credentials. Never
        # include command text or container output in a host-side exception.
        raise RuntimeError('retained environment Docker operation failed: ' + arguments[0])
    return result.stdout.strip()


def inspect_container(identifier):
    value = json.loads(docker('inspect', identifier))[0]
    if not re.fullmatch('[0-9a-f]{64}', value['Id']):
        raise ValueError('invalid retained container identity')
    return value


def stopped_services(rows, project):
    """Reduce Docker observations to bounded, non-secret ownership facts."""
    result = {}
    for row in rows:
        labels = row['Config'].get('Labels') or {}
        name = labels.get('com.docker.compose.service')
        if (labels.get('com.docker.compose.project') != project or name not in SERVICES
                or name in result or row['State']['Running']
                or row['State']['Status'] != 'exited'
                or not re.fullmatch('[0-9a-f]{64}', row['Id'])
                or not re.fullmatch('sha256:[0-9a-f]{64}', row['Image'])):
            raise ValueError('retained service is foreign, duplicated, running or incomplete')
        if name in DATABASE_PATHS and row['State']['ExitCode'] != 0:
            raise ValueError('database did not finish a clean shutdown')
        volumes = {}
        for mount in row['Mounts']:
            if mount['Type'] == 'volume':
                volumes[mount['Destination']] = mount['Name']
        result[name] = dict(id=row['Id'], image=row['Image'], exit_code=row['State']['ExitCode'], volumes=volumes)
    if set(result) != set(SERVICES):
        raise ValueError('complete stopped five-service parent required')
    for service, destination in DATABASE_PATHS.items():
        if destination not in result[service]['volumes']:
            raise ValueError('parent database volume missing')
    return result


def clone_volume(source, target, image, identity):
    """Read-only source, new destination, no network, matching tree digests."""
    if (not re.fullmatch('[A-Za-z0-9][A-Za-z0-9_.-]{0,127}', source)
            or not re.fullmatch('context-agent-cont-[0-9a-f]{24}-(mysql|postgres)', target)):
        raise ValueError('unsafe continuation volume identity')
    inventory = docker('volume', 'ls', '--format', '{{.Name}}')
    if len(inventory) > 1024 * 1024 or len(inventory.splitlines()) > 10000:
        raise ValueError('continuation volume enumeration incomplete')
    if target in inventory.splitlines():
        raise ValueError('continuation destination already exists; refuse ambiguous replay')
    docker('volume', 'create', '--label', 'context-agent.continuation=' + identity, target)
    created = json.loads(docker('volume', 'inspect', target))[0]
    if (created.get('Labels') or {}).get('context-agent.continuation') != identity:
        raise ValueError('continuation destination has a foreign owner')
    script = r'''set -euo pipefail
test -z "$(ls -A /target)"
tar -C /source --numeric-owner -cpf - . | tar -C /target --same-owner -xpf -
for root in /source /target; do
  cd "$root"
  { find . -printf '%y %m %U:%G %p %l\n' | LC_ALL=C sort
    find . -type f -exec sha256sum '{}' + | LC_ALL=C sort
  } | sha256sum
done
du -sb /source | cut -f1
'''
    output = docker('run', '--rm', '--network', 'none', '--pull=never', '--read-only', '--user', '0:0',
        '--mount', 'type=volume,src=' + source + ',dst=/source,readonly',
        '--mount', 'type=volume,src=' + target + ',dst=/target',
        '--entrypoint', 'bash', image, '-c', script, timeout=1200)
    lines = output.splitlines()
    if (len(lines) != 3 or not re.fullmatch('[0-9a-f]{64}  -', lines[0])
            or lines[0] != lines[1] or not lines[2].isdigit()):
        raise RuntimeError('retained database copy failed integrity verification')
    return dict(source=source, target=target, tree_sha256=lines[0].split()[0], bytes=int(lines[2]))


def validate_manifest(path, plan):
    path = Path(path)
    out = path.parent
    if (path.name != 'retained-environment.json' or path.is_symlink()
            or path.stat().st_size > 32768
            or digest(path) != plan['retained_environment_manifest_sha256']):
        raise ValueError('retained environment manifest drift')
    value = json.loads(path.read_text(encoding='utf-8'))
    authorization = out / 'continuation-authorization.json'
    if (authorization.is_symlink() or digest(authorization) != plan['continuation_authorization_sha256']
            or value.get('schema') != 'retained-original-environment.v1'
            or value.get('identity') != plan['identity']
            or value.get('parent_identity') != plan['retained_environment_parent']
            or value.get('authorization_sha256') != digest(authorization)
            or value.get('old_runtime_restored') is not False
            or value.get('old_processes_resumed') is not False
            or not re.fullmatch('sha256:[0-9a-f]{64}', str(value.get('main_snapshot_image')))
            or set(value.get('database_copies', {})) != set(DATABASE_PATHS)
            or not isinstance(value.get('historical_observations'), dict)
            or len(json.dumps(value['historical_observations'])) > 8192):
        raise ValueError('retained continuation lineage or ownership differs')
    validate_authorization(json.loads(authorization.read_text(encoding='utf-8')), value['parent_identity'])
    token = hashlib.sha256(plan['identity'].encode()).hexdigest()[:24]
    for service, suffix in [('mysql-db', 'mysql'), ('postgres-db', 'postgres')]:
        copy = value['database_copies'][service]
        if (copy.get('target') != 'context-agent-cont-' + token + '-' + suffix
                or not re.fullmatch('[0-9a-f]{64}', str(copy.get('tree_sha256', '')))
                or type(copy.get('bytes')) is not int or copy['bytes'] < 1):
            raise ValueError('retained database copy identity differs')
    parent = out.parent / value['parent_identity']
    if (digest(parent / 'plan.json') != value['parent_plan_sha256']
            or digest(parent / 'provider-receipt.json') != value['parent_receipt_sha256']):
        raise ValueError('retained parent accounting bytes changed')
    overlay = out / 'retained-state-override.json'
    if overlay.is_symlink() or digest(overlay) != value['overlay_sha256']:
        raise ValueError('retained continuation Compose drift')
    redis = out / 'retained-redis.rdb'
    if redis.is_symlink() or digest(redis) != value['redis_sha256']:
        raise ValueError('retained Redis snapshot drift')
    return value


def prepare_manifest(repo, out, parent_identity, authorization_path):
    from terminal_bench_pilot import run_autonomous_e2e as runner
    from terminal_bench_pilot.credential_relay import inspect_attempt_ledger
    from terminal_bench_pilot.evidence_paths import run_directory
    if os.name != 'posix' or not authorization_path.resolve(strict=True).is_relative_to(repo.resolve()):
        raise ValueError('retained preparation requires Linux and repository-owned authorization')
    if authorization_path.is_symlink() or authorization_path.stat().st_size > 8192:
        raise ValueError('unbounded continuation authorization')
    authorization = json.loads(authorization_path.read_text(encoding='utf-8'))
    validate_authorization(authorization, parent_identity)
    parent = run_directory(repo, parent_identity, 'experiment-evidence', must_exist=True)
    pplan = json.loads((parent / 'plan.json').read_text(encoding='utf-8'))
    receipt = json.loads((parent / 'provider-receipt.json').read_text(encoding='utf-8'))
    ledger = inspect_attempt_ledger(parent / 'provider-attempt-ledger.jsonl')
    if (not receipt['relay_closed'] or receipt['active_calls_after_close'] != 0
            or not ledger['admission_closed'] or ledger['ledger_error'] is not None
            or receipt['input_tokens_reserved'] != ledger['input_tokens_reserved']
            or receipt['output_tokens_reserved'] != ledger['output_tokens_reserved']):
        raise ValueError('closed parent ledger with retained unknown reservations required')
    parent_run = json.loads((parent / 'run-result.json').read_text(encoding='utf-8'))
    parent_host = json.loads((parent / 'host-exit.json').read_text(encoding='utf-8'))
    if parent_run.get('status') != 'finished' or parent_host.get('exit_code') != 0:
        raise ValueError('parent collection and host must have ended before continuation')
    trials = list((parent / 'jobs' / parent_identity).glob('live-database-cutover__*/result.json'))
    if len(trials) != 1:
        raise ValueError('one finalized parent trial required')
    trial = trials[0].parent
    redis_source = trial / 'artifacts/tmp/redis.rdb'
    if not redis_source.is_file() or redis_source.stat().st_size > 64 * 1024 * 1024:
        raise ValueError('bounded collected Redis snapshot required')
    ctrf = json.loads((trial / 'verifier/ctrf.json').read_text(encoding='utf-8'))['results']
    customer = json.loads((trial / 'artifacts/tmp/results.json').read_text(encoding='utf-8'))
    end = next(json.loads(s) for s in reversed((trial / 'agent/context-agent/events.jsonl').read_text(encoding='utf-8').splitlines()) if json.loads(s).get('kind') == 'session_end')
    if end['task_id'] != authorization['parent_task_id']:
        raise ValueError('operator authorization belongs to another task')
    decisions = sum(json.loads(s).get('event', {}).get('type') == 'model_started' for s in (trial / 'agent/context-agent/events.jsonl').read_text(encoding='utf-8').splitlines())
    if (pplan['max_decisions'] - decisions < 45 or pplan['max_attempts'] - len(receipt['attempts']) < 101
            or pplan['output_cap'] - receipt['output_tokens_committed'] - receipt['output_tokens_reserved'] < 1900000
            or pplan['max_retryable_stream_retries'] - receipt['retryable_stream_retries_used'] < 57):
        raise ValueError('continuation exceeds remaining original decision/forward/output allowance')
    project = trial.name.lower() + '__env'
    ids = docker('ps', '--all', '--quiet', '--no-trunc', '--filter', 'label=com.docker.compose.project=' + project).split()
    rows = json.loads(docker('inspect', *ids)) if ids else []
    services = stopped_services(rows, project)
    if services['main']['image'] != pplan['task_image_id']:
        raise ValueError('parent application image differs from locked baseline')
    if any(services[name]['image'] != pplan['local_cached_service_images'][name].split('@', 1)[1]
           for name in SERVICES):
        raise ValueError('parent service image differs from its frozen identity')
    if any(row['State']['Running'] for row in rows):
        raise ValueError('retained snapshot requires a stopped parent')
    token = hashlib.sha256(out.name.encode()).hexdigest()[:24]
    snapshot = docker('commit', '--change', 'LABEL context-agent.continuation=' + out.name,
        services['main']['id'], 'context-agent-continuation:' + token, timeout=600)
    if not re.fullmatch('sha256:[0-9a-f]{64}', snapshot):
        raise RuntimeError('missing immutable retained application snapshot')
    copies = {}
    for service, target_suffix in [('mysql-db', 'mysql'), ('postgres-db', 'postgres')]:
        copies[service] = clone_volume(services[service]['volumes'][DATABASE_PATHS[service]],
            'context-agent-cont-' + token + '-' + target_suffix, services[service]['image'], out.name)
    (out / 'retained-redis.rdb').write_bytes(redis_source.read_bytes())
    (out / 'continuation-authorization.json').write_bytes(authorization_path.read_bytes())
    volumes = {name: dict(external=True, name=copy['target']) for name, copy in
               [('retained-mysql', copies['mysql-db']), ('retained-postgres', copies['postgres-db'])]}
    overlay = dict(services={
        'main': dict(image=snapshot, pull_policy='never'),
        'mysql-db': dict(volumes=['retained-mysql:/var/lib/mysql']),
        'postgres-db': dict(volumes=['retained-postgres:/var/lib/postgresql/data']),
        'redis': dict(volumes=[str(out / 'retained-redis.rdb') + ':/seed/retained.rdb:ro'],
            entrypoint=['sh', '-c', 'cp /seed/retained.rdb /data/dump.rdb && chown redis:redis /data/dump.rdb && exec docker-entrypoint.sh "$@"', 'sh'])},
        volumes=volumes)
    write_new(out / 'retained-state-override.json', overlay)
    failures = [dict(name=t['name'], status=t['status'], detail='\n'.join(line for line in t.get('trace', '').splitlines() if line.startswith('E '))[-1600:]) for t in ctrf['tests'] if t['status'] == 'failed']
    value = dict(schema='retained-original-environment.v1', identity=out.name,
        parent_identity=parent_identity, parent_task_id=end['task_id'],
        parent_plan_sha256=digest(parent / 'plan.json'), parent_receipt_sha256=digest(parent / 'provider-receipt.json'),
        parent_unknown_input_retained=receipt['input_tokens_reserved'], parent_unknown_output_retained=receipt['output_tokens_reserved'],
        parent_input_debit=receipt['input_tokens_committed'] + receipt['input_tokens_reserved'],
        parent_output_debit=receipt['output_tokens_committed'] + receipt['output_tokens_reserved'],
        authorization_sha256=digest(out / 'continuation-authorization.json'),
        parent_project=project, parent_services=services, main_snapshot_image=snapshot,
        database_copies=copies, redis_sha256=digest(out / 'retained-redis.rdb'),
        overlay_sha256=digest(out / 'retained-state-override.json'),
        old_runtime_restored=False, old_processes_resumed=False,
        historical_observations=dict(original_tests={k:ctrf['summary'][k] for k in ['tests','passed','failed']},
            customer_fail_hard=customer['counters']['fail_hard'], customer_fail_transport=customer['counters']['fail_transport'], failures=failures),
        original_phase_grade_unchanged=True, supplier_inference_requests=0)
    write_new(out / 'retained-environment.json', value)
    return dict(retained_environment_parent=parent_identity, retained_environment_manifest='retained-environment.json',
        retained_environment_manifest_sha256=digest(out / 'retained-environment.json'),
        continuation_authorization='continuation-authorization.json',
        continuation_authorization_sha256=digest(out / 'continuation-authorization.json'))


class RetainedOriginalDockerEnvironment(CachedOriginalDockerEnvironment):
    """Original Harbor services and grader, with explicitly cloned parent state."""

    def __init__(self, *args, retained_environment_manifest, **kwargs):
        self.retained_path = Path(retained_environment_manifest)
        out = self.retained_path.parent
        self.retained_plan = json.loads((out / 'plan.json').read_text(encoding='utf-8'))
        self.retained_state = validate_manifest(self.retained_path, self.retained_plan)
        super().__init__(*args, **kwargs)
        if self.original_image_role == 'agent':
            self.extra_docker_compose_paths.append(out / 'retained-state-override.json')

    async def start(self, force_build=False):
        if self.original_image_role == 'agent':
            actual = docker('image', 'inspect', '--format', '{{.Id}}', self.retained_state['main_snapshot_image'])
            if actual != self.retained_state['main_snapshot_image']:
                raise RuntimeError('retained application image disappeared')
            for copy in self.retained_state['database_copies'].values():
                info = json.loads(docker('volume', 'inspect', copy['target']))[0]
                if (info.get('Labels') or {}).get('context-agent.continuation') != self.retained_plan['identity']:
                    raise ValueError('retained database copy has a foreign owner')
                if docker('ps', '--quiet', '--filter', 'volume=' + copy['target']):
                    raise ValueError('retained database copy is already in use')
        result = await super().start(force_build=force_build)
        if self.original_image_role == 'agent':
            write_new(self.retained_path.parent / 'retained-environment-start.json', dict(
                identity=self.retained_plan['identity'], project=self.session_id.lower(),
                main_snapshot_image=self.retained_state['main_snapshot_image'],
                database_copies=self.retained_state['database_copies'],
                original_runtime_resumed=False, original_processes_resumed=False,
                parent_containers_untouched=True, parent_volumes_read_only_during_copy=True))
        return result
