"""Select locked original images through Harbor's public environment hook.

The original task and its separate verifier remain unchanged. This adapter
only supplies ``docker_image`` on a deep copy of Harbor's task environment
configuration. Task identity, permissions, runtime state, commands, resource
limits, network policy, mounts and artifact transfer stay with their owners.
"""
from __future__ import annotations

import hashlib
import asyncio
import json
import importlib.util
from pathlib import Path, PurePosixPath
import re
import subprocess
import tomllib


AGENT_IMAGE_ID = 'sha256:dbd2997e95d6bdde237f94cefb8cdc45ef5c7bbd44ecde02052a6dffcde14054'
VERIFIER_IMAGE_ID = 'sha256:ef8c2eb446624c3e8a37f8487771b5b6dbe853e4b42cac856ef1f518b3a214ac'
_REQUIRED_INPUTS = frozenset({
    'task.toml', 'environment/docker-compose.yaml',
    'environment/Dockerfile', 'tests/Dockerfile',
})
_RESOURCE_OVERRIDE_KEYS = (
    'override_cpus', 'override_memory_mb', 'override_storage_mb',
    'override_gpus', 'override_tpu',
)

if importlib.util.find_spec('harbor') is not None:
    from harbor.environments.docker.docker import DockerEnvironment as _DockerEnvironment
else:
    # Supplier-free validators remain importable on Windows without Harbor.
    # Construction never silently falls back to an unmanaged environment.
    _DockerEnvironment = object


def _digest(path):
    result = hashlib.sha256()
    with path.open('rb') as stream:
        while chunk := stream.read(1024 * 1024):
            result.update(chunk)
    return result.hexdigest()


def _verify_original_inputs(root, source_files):
    if (not isinstance(source_files, dict) or not 4 <= len(source_files) <= 128
            or not _REQUIRED_INPUTS.issubset(source_files)):
        raise ValueError('locked original manifest is missing or unbounded')
    if any(path.is_symlink() for path in root.rglob('*')):
        raise ValueError('linked original input refused')
    for name, record in source_files.items():
        if not isinstance(name, str) or len(name) > 240 or '\\' in name:
            raise ValueError('invalid original manifest path')
        relative = PurePosixPath(name)
        if (relative.is_absolute() or not relative.parts or '..' in relative.parts
                or ':' in relative.parts[0] or relative.as_posix() != name):
            raise ValueError('original manifest path escaped task')
        if (not isinstance(record, dict) or not isinstance(record.get('sha256'), str)
                or not re.fullmatch(r'[a-f0-9]{64}', record['sha256'])):
            raise ValueError('invalid original manifest digest')
        path = root / relative
        if not path.is_file() or _digest(path) != record['sha256']:
            raise ValueError('locked original source drift')
        if 'bytes' in record and (type(record['bytes']) is not int
                                 or path.stat().st_size != record['bytes']):
            raise ValueError('locked original source size drift')
    actual = {p.relative_to(root).as_posix() for p in root.rglob('*') if p.is_file()}
    if actual != set(source_files):
        raise ValueError('unexpected original task inputs')


def select_original_configuration(*, environment_dir, environment_name, session_id,
        task_env_config, original_task_root, original_source_files,
        agent_image_id, verifier_image_id, resource_overrides=None,
        original_evidence_root=None):
    """Validate typed configuration and return ``(role, copied_config)``.

    The exact source directory establishes the role; the SDK session handle
    is only a consistency check and cannot authorize execution or recovery.
    """
    root_input = Path(original_task_root).absolute()
    root = root_input.resolve(strict=True)
    evidence_input = Path(original_evidence_root).absolute() if original_evidence_root is not None else root.parent.parent.parent
    evidence = evidence_input.resolve(strict=True)
    if (evidence_input.is_symlink() or evidence != root.parent.parent.parent
            or (original_evidence_root is None and evidence.name != 'target')
            or any(p.is_symlink() for p in root_input.parents)
            or root_input.is_symlink() or root.name != 'live-database-cutover'
            or root.parent.name != 'task'
            or not re.fullmatch(r'tb[0-9]{2,3}-autonomous-e2e-[a-z0-9-]{1,60}',
                                root.parent.parent.name)):
        raise ValueError('original task root is not a fresh isolated trial')
    if (agent_image_id != AGENT_IMAGE_ID or verifier_image_id != VERIFIER_IMAGE_ID):
        raise ValueError('locked original image identity drift')
    if environment_name != 'live-database-cutover':
        raise ValueError('original environment identity drift')
    directory_input = Path(environment_dir).absolute()
    directory = directory_input.resolve(strict=True)
    if directory_input.is_symlink():
        raise ValueError('linked original environment refused')
    if directory == root / 'environment':
        role, image = 'agent', agent_image_id
        valid_session = re.fullmatch(r'live-database-cutover__[A-Za-z0-9_-]{1,80}__env', session_id)
    elif directory == root / 'tests':
        role, image = 'verifier', verifier_image_id
        valid_session = re.fullmatch(
            r'live-database-cutover__[A-Za-z0-9_-]{1,80}__verifier__[A-Za-z0-9_-]{1,32}', session_id)
    else:
        raise ValueError('unknown original environment role')
    if not valid_session:
        raise ValueError('original environment role/session mismatch')
    if any(value is not None for value in (resource_overrides or {}).values()):
        raise ValueError('original resource override refused')
    _verify_original_inputs(root, original_source_files)
    document = tomllib.loads((root / 'task.toml').read_text(encoding='utf-8'))
    section = document['environment'] if role == 'agent' else document['verifier']['environment']
    original = type(task_env_config).model_validate(section)
    expected = original.model_dump(mode='json')
    actual = task_env_config.model_dump(mode='json')
    if actual.get('docker_image') not in (None, image):
        raise ValueError('existing environment image drift')
    # No other task field may be rewritten by this transport/cache adapter.
    actual['docker_image'] = expected.get('docker_image')
    if actual != expected:
        raise ValueError('original environment configuration/resource drift')
    copied = task_env_config.model_copy(deep=True, update={'docker_image': image})
    return role, copied


class CachedOriginalDockerEnvironment(_DockerEnvironment):
    """Original Harbor Docker semantics with a locked local image selection."""

    def __init__(self, environment_dir, environment_name, session_id, trial_paths,
            task_env_config, *, original_task_root, original_source_files,
            agent_image_id, verifier_image_id, preserve_agent_environment=False,
            network_reservation_path=None, original_evidence_root=None, **kwargs):
        if _DockerEnvironment is object:
            raise RuntimeError('Harbor Docker runtime is required; no fallback')
        if type(preserve_agent_environment) is not bool:
            raise ValueError('environment preservation must be a boolean')
        role, copied = select_original_configuration(
            environment_dir=environment_dir, environment_name=environment_name,
            session_id=session_id, task_env_config=task_env_config,
            original_task_root=original_task_root, original_source_files=original_source_files,
            agent_image_id=agent_image_id, verifier_image_id=verifier_image_id,
            original_evidence_root=original_evidence_root,
            resource_overrides={key: kwargs.get(key) for key in _RESOURCE_OVERRIDE_KEYS})
        image = copied.docker_image
        # The SDK prebuilt branch has no explicit pull. Refuse a missing local
        # image before Compose's default missing-image pull can be reached.
        inspected = subprocess.run(['docker', 'image', 'inspect', '--format', '{{.Id}}', image],
            capture_output=True, text=True, timeout=10, check=False)
        if inspected.returncode or inspected.stdout.strip() != image:
            raise RuntimeError('locked original image is unavailable locally')
        self.original_image_role = role
        self.original_image_id = image
        # Harbor delete=False still invokes compose down. Its public
        # keep_containers option invokes stop and retains containers/network
        # and volumes. Select it only for the original agent role; the
        # separate verifier follows its existing teardown policy.
        self.preserve_agent_environment = preserve_agent_environment and role == 'agent'
        if kwargs.pop('keep_containers', False):
            raise ValueError('use the explicit role-scoped preservation policy')
        super().__init__(environment_dir=environment_dir, environment_name=environment_name,
            session_id=session_id, trial_paths=trial_paths, task_env_config=copied,
            keep_containers=self.preserve_agent_environment, **kwargs)
        self.network_reservation_path = None
        if network_reservation_path is not None:
            from terminal_bench_pilot.network_reservation import validate_network
            root = Path(original_task_root).resolve(strict=True)
            out = root.parent.parent
            path = Path(network_reservation_path)
            if path.is_symlink() or path.resolve(strict=True) != out / 'network-reservation.json':
                raise ValueError('reserved network path escaped isolated identity')
            self.network_reservation_path = path
            self.network_reservation_plan = _digest(out / 'plan.json')
            overlay = validate_network(path, role, identity=out.name,
                                       plan_sha256=self.network_reservation_plan)
            # Harbor drops the agent's extra Compose files for its separate
            # verifier. Attach this role-specific external default after the
            # public constructor so both lifecycles consume their own reservation.
            self.extra_docker_compose_paths.append(overlay)

    async def start(self, force_build: bool):
        if force_build is not False:
            raise ValueError('locked original images forbid force_build')
        if self.network_reservation_path is not None:
            from terminal_bench_pilot.network_reservation import claim_network
            claim_network(self.network_reservation_path, self.original_image_role, self.session_id,
                          identity=self.network_reservation_path.parent.name,
                          plan_sha256=self.network_reservation_plan)
        return await super().start(force_build=False)

    async def snapshot_quota_continuity(self):
        """Read Docker identity/start metadata only; never probe or restart an app."""
        if self.original_image_role != 'agent' or not re.fullmatch(
                r'live-database-cutover__[A-Za-z0-9_-]{1,80}__env', self.session_id):
            raise ValueError('quota continuity requires the original live agent environment')
        project = self.session_id.lower()

        def inspect():
            identifiers = subprocess.check_output(['docker','ps','--all','--quiet','--no-trunc',
                '--filter','label=com.docker.compose.project='+project], text=True, timeout=10).split()
            if len(identifiers) != 5 or any(not re.fullmatch('[0-9a-f]{64}', x) for x in identifiers):
                raise ValueError('original service set is not preserved')
            rows = json.loads(subprocess.check_output(['docker','inspect',*identifiers], text=True, timeout=10))
            services = {}
            for row in rows:
                labels = row['Config']['Labels']
                name = labels.get('com.docker.compose.service')
                state = row['State']
                if (labels.get('com.docker.compose.project') != project or name in services
                        or not state['Running'] or state.get('Paused') or state.get('Restarting')):
                    raise ValueError('original service is stopped, paused or replaced')
                services[name] = dict(id=row['Id'], image=row['Image'], started_at=state['StartedAt'],
                    networks={key:value['NetworkID'] for key,value in row['NetworkSettings']['Networks'].items()})
            if set(services) != {'main','customer','mysql-db','postgres-db','redis'}:
                raise ValueError('original service identity differs')
            return dict(schema='warm-environment-continuity.v1', project=project, services=services)

        return await asyncio.to_thread(inspect)
