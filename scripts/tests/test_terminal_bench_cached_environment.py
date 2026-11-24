import asyncio
from copy import deepcopy
import hashlib
import importlib.util
from pathlib import Path
import subprocess
import sys
import tempfile
import tomllib
import unittest
from unittest.mock import AsyncMock, patch

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / 'scripts'))
from terminal_bench_pilot import cached_original_environment as cached


class FixtureConfiguration:
    """Only the model operations used by the supplier-free selector."""
    def __init__(self, value):
        self.value = deepcopy(value)
        self.value.setdefault('docker_image', None)

    @classmethod
    def model_validate(cls, value):
        return cls(value)

    def model_dump(self, **_kwargs):
        return deepcopy(self.value)

    def model_copy(self, *, deep, update):
        assert deep
        value = self.model_dump()
        value.update(update)
        return type(self)(value)

    @property
    def docker_image(self):
        return self.value['docker_image']


class CachedOriginalEnvironmentTests(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory()
        self.addCleanup(self.temporary.cleanup)
        self.root = Path(self.temporary.name) / 'target/tb99-autonomous-e2e-local/task/live-database-cutover'
        (self.root / 'environment').mkdir(parents=True)
        (self.root / 'tests').mkdir()
        (self.root / 'task.toml').write_text(
            '[environment]\nbuild_timeout_sec=1800.0\ncpus=16\nmemory_mb=16384\nstorage_mb=20480\n'
            '[verifier.environment]\nbuild_timeout_sec=1800.0\ncpus=16\nmemory_mb=16384\nstorage_mb=40960\n')
        (self.root / 'environment/Dockerfile').write_text('FROM fixture-original-agent\n')
        (self.root / 'environment/docker-compose.yaml').write_text('services:\n  mysql-db:\n    build: ./mysql\n')
        (self.root / 'tests/Dockerfile').write_text('FROM fixture-original-verifier\n')
        self.manifest = {p.relative_to(self.root).as_posix(): {
            'sha256': hashlib.sha256(p.read_bytes()).hexdigest(), 'bytes': p.stat().st_size}
            for p in self.root.rglob('*') if p.is_file()}
        self.document = tomllib.loads((self.root / 'task.toml').read_text())

    def arguments(self, role='agent', configuration_class=FixtureConfiguration):
        directory = self.root / ('environment' if role == 'agent' else 'tests')
        section = self.document['environment'] if role == 'agent' else self.document['verifier']['environment']
        return dict(environment_dir=directory, environment_name='live-database-cutover',
            session_id='live-database-cutover__fixture__' + ('env' if role == 'agent' else 'verifier__grade'),
            task_env_config=configuration_class.model_validate(section), original_task_root=self.root,
            original_source_files=self.manifest, agent_image_id=cached.AGENT_IMAGE_ID,
            verifier_image_id=cached.VERIFIER_IMAGE_ID)

    def test_both_roles_copy_only_image_and_keep_original_configuration(self):
        for role, expected in (('agent', cached.AGENT_IMAGE_ID), ('verifier', cached.VERIFIER_IMAGE_ID)):
            with self.subTest(role=role):
                arguments = self.arguments(role)
                original = arguments['task_env_config']
                before = original.model_dump()
                selected_role, copy = cached.select_original_configuration(**arguments)
                self.assertEqual(selected_role, role)
                self.assertEqual(copy.docker_image, expected)
                self.assertEqual(original.model_dump(), before)
                after = copy.model_dump()
                after['docker_image'] = None
                self.assertEqual(after, before)

    def test_explicit_non_target_store_preserves_both_roles_and_rejects_wrong_root(self):
        original=self.root
        destination=Path(self.temporary.name)/'experiment-evidence'/original.parent.parent.name
        destination.parent.mkdir()
        original.parent.parent.rename(destination)
        self.root=destination/'task/live-database-cutover'
        for role in ('agent','verifier'):
            arguments=self.arguments(role)
            with self.assertRaisesRegex(ValueError,'isolated trial'):
                cached.select_original_configuration(**arguments)
            arguments['original_evidence_root']=destination.parent
            selected,copied=cached.select_original_configuration(**arguments)
            self.assertEqual(selected,role)
            arguments['original_evidence_root']=Path(self.temporary.name)
            with self.assertRaisesRegex(ValueError,'isolated trial'):
                cached.select_original_configuration(**arguments)

    def test_unknown_directory_and_mismatched_sdk_role_are_refused(self):
        arguments = self.arguments()
        arguments['environment_dir'] = self.root
        with self.assertRaisesRegex(ValueError, 'unknown.*role'):
            cached.select_original_configuration(**arguments)
        arguments = self.arguments()
        arguments['session_id'] = 'live-database-cutover__fixture__verifier__grade'
        with self.assertRaisesRegex(ValueError, 'role/session'):
            cached.select_original_configuration(**arguments)

    def test_original_mutation_and_extra_input_are_refused(self):
        path = self.root / 'tests/Dockerfile'
        original = path.read_bytes()
        path.write_bytes(original + b'RUN hidden-candidate\n')
        with self.assertRaisesRegex(ValueError, 'source drift'):
            cached.select_original_configuration(**self.arguments())
        path.write_bytes(original)
        (self.root / 'extra-candidate.py').write_text('do not admit')
        with self.assertRaisesRegex(ValueError, 'unexpected'):
            cached.select_original_configuration(**self.arguments())

    def test_resource_or_existing_image_drift_is_refused(self):
        for field, value in (('cpus', 1), ('memory_mb', 1024), ('docker_image', 'unrelated:latest')):
            with self.subTest(field=field):
                arguments = self.arguments()
                arguments['task_env_config'] = arguments['task_env_config'].model_copy(deep=True, update={field: value})
                with self.assertRaisesRegex(ValueError, 'drift'):
                    cached.select_original_configuration(**arguments)
        arguments = self.arguments()
        arguments['resource_overrides'] = {'override_cpus': 16}
        with self.assertRaisesRegex(ValueError, 'override refused'):
            cached.select_original_configuration(**arguments)

    def test_changed_locked_image_or_manifest_escape_is_refused(self):
        arguments = self.arguments()
        arguments['verifier_image_id'] = 'sha256:' + '0' * 64
        with self.assertRaisesRegex(ValueError, 'image identity drift'):
            cached.select_original_configuration(**arguments)
        arguments = self.arguments()
        arguments['original_source_files'] = dict(self.manifest, **{'../external': {'sha256': '0' * 64}})
        with self.assertRaisesRegex(ValueError, 'path escaped'):
            cached.select_original_configuration(**arguments)

    def test_force_build_rejected_before_parent_start(self):
        instance = cached.CachedOriginalDockerEnvironment.__new__(cached.CachedOriginalDockerEnvironment)
        with self.assertRaisesRegex(ValueError, 'forbid force_build'):
            asyncio.run(instance.start(True))

    @unittest.skipUnless(importlib.util.find_spec('harbor') is not None, 'real Harbor constructor requires Linux runtime')
    def test_real_harbor_constructs_both_original_roles_without_changing_sdk_parameters(self):
        from harbor.models.task.config import EnvironmentConfig, NetworkMode, NetworkPolicy
        from harbor.models.trial.paths import TrialPaths
        for role in ('agent', 'verifier'):
            with self.subTest(role=role):
                arguments = self.arguments(role, EnvironmentConfig)
                expected = cached.AGENT_IMAGE_ID if role == 'agent' else cached.VERIFIER_IMAGE_ID
                original = arguments['task_env_config']
                before = original.model_dump(mode='json')
                network = NetworkPolicy(network_mode=NetworkMode.PUBLIC)
                paths = TrialPaths(trial_dir=Path(self.temporary.name) / ('trial-' + role))
                inspected = subprocess.CompletedProcess([], 0, expected + '\n', '')
                with patch.object(cached.subprocess, 'run', return_value=inspected) as inspect:
                    instance = cached.CachedOriginalDockerEnvironment(**arguments,
                        trial_paths=paths, network_policy=network, mounts=[], extra_docker_compose=[])
                self.assertEqual(instance.task_env_config.docker_image, expected)
                self.assertEqual(instance.network_policy, network)
                self.assertEqual(instance.session_id, arguments['session_id'])
                self.assertEqual(instance.environment_dir, arguments['environment_dir'])
                self.assertEqual(instance._mounts, [])
                self.assertEqual(instance.extra_docker_compose_paths, [])
                self.assertEqual(original.model_dump(mode='json'), before)
                self.assertEqual(inspect.call_args.args[0],
                    ['docker', 'image', 'inspect', '--format', '{{.Id}}', expected])
                self.assertEqual(inspect.call_count, 1)

    @unittest.skipUnless(importlib.util.find_spec('harbor') is not None, 'real Harbor constructor requires Linux runtime')
    def test_missing_cached_image_is_refused_without_parent_initialization(self):
        from harbor.models.task.config import EnvironmentConfig
        from harbor.models.trial.paths import TrialPaths
        arguments = self.arguments(configuration_class=EnvironmentConfig)
        with patch.object(cached.subprocess, 'run', return_value=subprocess.CompletedProcess([], 1, '', '')):
            with self.assertRaisesRegex(RuntimeError, 'unavailable locally'):
                cached.CachedOriginalDockerEnvironment(**arguments,
                    trial_paths=TrialPaths(trial_dir=Path(self.temporary.name) / 'trial'))

    @unittest.skipUnless(importlib.util.find_spec('harbor') is not None, 'real Harbor start requires Linux runtime')
    def test_real_sdk_prebuilt_start_uses_original_lifecycle_without_build_or_pull_command(self):
        from harbor.models.task.config import EnvironmentConfig, NetworkMode, NetworkPolicy
        from harbor.models.trial.paths import TrialPaths
        for role in ('agent', 'verifier'):
            with self.subTest(role=role):
                arguments = self.arguments(role, EnvironmentConfig)
                expected = cached.AGENT_IMAGE_ID if role == 'agent' else cached.VERIFIER_IMAGE_ID
                inspected = subprocess.CompletedProcess([], 0, expected + '\n', '')
                with patch.object(cached.subprocess, 'run', return_value=inspected):
                    instance = cached.CachedOriginalDockerEnvironment(**arguments,
                        trial_paths=TrialPaths(trial_dir=Path(self.temporary.name) / ('started-' + role)),
                        network_policy=NetworkPolicy(network_mode=NetworkMode.PUBLIC),
                        mounts=[], extra_docker_compose=[])
                try:
                    with patch.object(instance, '_validate_daemon_mode'), \
                            patch.object(instance, '_validate_image_os', new=AsyncMock()) as os_check, \
                            patch.object(instance, '_run_docker_compose_command', new=AsyncMock()) as compose, \
                            patch.object(instance, 'ensure_dirs', new=AsyncMock()) as directories, \
                            patch.object(instance, '_upload_environment_dir_after_start', new=AsyncMock()) as transfer:
                        asyncio.run(instance.start(False))
                    self.assertTrue(instance._use_prebuilt)
                    self.assertEqual([call.args[0] for call in compose.await_args_list],
                        [['down', '--remove-orphans'], ['up', '--detach', '--wait']])
                    os_check.assert_awaited_once_with(expected)
                    directories.assert_awaited_once()
                    transfer.assert_awaited_once()
                    self.assertIn(instance._DOCKER_COMPOSE_PREBUILT_PATH, instance._docker_compose_paths)
                    self.assertNotIn(instance._DOCKER_COMPOSE_BUILD_PATH, instance._docker_compose_paths)
                finally:
                    # Only the SDK's temporary configuration files were made;
                    # no container, service or model endpoint was contacted.
                    instance._cleanup_mounts_compose_file()
                    instance._cleanup_resources_compose_file()
                    instance._cleanup_env_compose_file()

    @unittest.skipUnless(importlib.util.find_spec('harbor') is not None, 'real Harbor SDK required')
    def test_preserved_agent_stops_but_separate_verifier_keeps_sdk_teardown(self):
        from harbor.models.task.config import EnvironmentConfig, NetworkMode, NetworkPolicy
        from harbor.models.trial.paths import TrialPaths
        for role, preserve, delete, expected_command in [
            ('agent', True, False, ['stop']),
            ('agent', True, True, ['stop']),
            ('agent', False, False, ['down']),
            ('verifier', True, False, ['down']),
            ('verifier', True, True, ['down', '--rmi', 'local', '--volumes', '--remove-orphans']),
        ]:
            with self.subTest(role=role, preserve=preserve, delete=delete):
                arguments = self.arguments(role, EnvironmentConfig)
                image = cached.AGENT_IMAGE_ID if role == 'agent' else cached.VERIFIER_IMAGE_ID
                inspected = subprocess.CompletedProcess([], 0, image + '\n', '')
                with patch.object(cached.subprocess, 'run', return_value=inspected):
                    instance = cached.CachedOriginalDockerEnvironment(**arguments,
                        preserve_agent_environment=preserve,
                        trial_paths=TrialPaths(trial_dir=Path(self.temporary.name) / 'stopped'),
                        network_policy=NetworkPolicy(network_mode=NetworkMode.PUBLIC),
                        mounts=[], extra_docker_compose=[])
                with patch.object(instance, 'prepare_logs_for_host', new=AsyncMock()) as logs, \
                        patch.object(instance, '_run_docker_compose_command', new=AsyncMock()) as compose:
                    asyncio.run(instance.stop(delete))
                logs.assert_awaited_once()
                compose.assert_awaited_once_with(expected_command)
                self.assertEqual(instance._keep_containers, preserve and role == 'agent')

    @unittest.skipUnless(importlib.util.find_spec('harbor') is not None, 'real Harbor SDK required')
    def test_preservation_policy_rejects_untyped_or_global_override(self):
        from harbor.models.task.config import EnvironmentConfig
        from harbor.models.trial.paths import TrialPaths
        arguments = self.arguments(configuration_class=EnvironmentConfig)
        paths = TrialPaths(trial_dir=Path(self.temporary.name) / 'refused')
        for invalid in ['true', 1, None]:
            with self.subTest(invalid=invalid), self.assertRaisesRegex(ValueError, 'boolean'):
                cached.CachedOriginalDockerEnvironment(**arguments,
                    trial_paths=paths, preserve_agent_environment=invalid)
        inspected = subprocess.CompletedProcess([], 0, cached.AGENT_IMAGE_ID + '\n', '')
        with patch.object(cached.subprocess, 'run', return_value=inspected):
            with self.assertRaisesRegex(ValueError, 'role-scoped'):
                cached.CachedOriginalDockerEnvironment(**arguments, trial_paths=paths, keep_containers=True)

    @unittest.skipUnless(importlib.util.find_spec('harbor') is not None, 'real Harbor SDK required')
    def test_both_sdk_roles_consume_reserved_default_network_and_claim_before_compose_start(self):
        from harbor.models.task.config import EnvironmentConfig, NetworkMode, NetworkPolicy
        from harbor.models.trial.paths import TrialPaths
        out = self.root.parent.parent
        (out / 'plan.json').write_text('{}')
        reservation = out / 'network-reservation.json'
        reservation.write_text('{}')
        for role in ('agent', 'verifier'):
            with self.subTest(role=role):
                arguments = self.arguments(role, EnvironmentConfig)
                image = cached.AGENT_IMAGE_ID if role == 'agent' else cached.VERIFIER_IMAGE_ID
                overlay = out / ('network-' + role + '.json')
                overlay.write_text('{"networks":{"default":{"external":true,"name":"reserved-' + role + '"}}}')
                with patch.object(cached.subprocess, 'run', return_value=subprocess.CompletedProcess([], 0, image + '\n', '')), \
                        patch('terminal_bench_pilot.network_reservation.validate_network', return_value=overlay) as validate:
                    instance = cached.CachedOriginalDockerEnvironment(**arguments,
                        network_reservation_path=reservation,
                        trial_paths=TrialPaths(trial_dir=Path(self.temporary.name) / ('reserved-' + role)),
                        network_policy=NetworkPolicy(network_mode=NetworkMode.PUBLIC),
                        mounts=[], extra_docker_compose=[])
                self.assertEqual(instance.extra_docker_compose_paths, [overlay])
                validate.assert_called_once_with(reservation, role, identity=out.name,
                                                plan_sha256=cached._digest(out / 'plan.json'))
                order = []
                async def compose(command, **_kwargs):
                    order.append(command[0])
                    self.assertIn(overlay, instance._docker_compose_paths)
                try:
                    with patch('terminal_bench_pilot.network_reservation.claim_network',
                               side_effect=lambda *_args, **_kwargs: order.append('claim')) as claim, \
                            patch.object(instance, '_validate_daemon_mode'), \
                            patch.object(instance, '_validate_image_os', new=AsyncMock()), \
                            patch.object(instance, '_run_docker_compose_command', side_effect=compose), \
                            patch.object(instance, 'ensure_dirs', new=AsyncMock()), \
                            patch.object(instance, '_upload_environment_dir_after_start', new=AsyncMock()):
                        asyncio.run(instance.start(False))
                    self.assertEqual(order, ['claim', 'down', 'up'])
                    self.assertEqual(claim.call_args.args, (reservation, role, arguments['session_id']))
                finally:
                    instance._cleanup_mounts_compose_file()
                    instance._cleanup_resources_compose_file()
                    instance._cleanup_env_compose_file()


if __name__ == '__main__':
    unittest.main()
