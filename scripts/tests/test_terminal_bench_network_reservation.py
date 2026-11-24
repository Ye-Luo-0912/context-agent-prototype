import copy
import json
import ipaddress
from pathlib import Path
import subprocess
import sys
import tempfile
import time
import types
import unittest
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / 'scripts'))
from terminal_bench_pilot import network_reservation as networks
from terminal_bench_pilot import run_autonomous_e2e as runner


class FakeDockerNetworks:
    def __init__(self):
        self.rows = {}
        self.events = []
        self.create_calls = 0
        self.fail_at = None
        self.failure = None
        self.after_create = None
        self.remove_failure = None

    def inspect(self, reference):
        self.events.append(('inspect', reference))
        row = self.rows.get(reference)
        if row is None:
            row = next((r for r in self.rows.values() if r['Name'] == reference), None)
        return copy.deepcopy(row)

    def create(self, name, labels):
        self.create_calls += 1
        self.events.append(('create', name))
        if self.create_calls == self.fail_at:
            raise self.failure
        reference = format(self.create_calls, '064x')
        self.rows[reference] = {'Id': reference, 'Name': name, 'Driver': 'bridge',
            'Scope': 'local', 'Internal': False, 'Labels': dict(labels), 'Containers': {},
            'IPAM': {'Config': [{'Subnet': f'172.{18 + self.create_calls}.0.0/16'}]}}
        if self.after_create is not None:
            self.after_create(self, reference)
        return reference

    def remove(self, reference):
        self.events.append(('remove', reference))
        if self.remove_failure is not None:
            raise self.remove_failure
        del self.rows[reference]


class NetworkReservationTests(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory()
        self.addCleanup(self.temporary.cleanup)
        self.out = Path(self.temporary.name) / 'tb102-autonomous-e2e-network-fixture'
        self.out.mkdir()
        self.plan = 'a' * 64
        self.docker = FakeDockerNetworks()

    def record(self):
        return json.loads((self.out / 'network-reservation.json').read_text())

    def reserve(self):
        return networks.reserve_networks(self.out, self.plan, docker=self.docker)

    def test_two_real_allocations_are_consumed_by_separate_external_network_overrides(self):
        record = self.reserve()
        self.assertEqual(record['status'], 'ready')
        self.assertEqual(self.docker.create_calls, 2)
        names = []
        for role in networks.ROLES:
            path = networks.validate_network(self.out / 'network-reservation.json', role,
                identity=self.out.name, plan_sha256=self.plan, docker=self.docker)
            value = json.loads(path.read_text())
            self.assertTrue(value['networks']['default']['external'])
            names.append(value['networks']['default']['name'])
        self.assertNotEqual(*names)
        # Read-only revalidation is idempotent; mutation admission is never replayed.
        with self.assertRaisesRegex(networks.NetworkAdmissionError, 'replay refused'):
            self.reserve()
        self.assertEqual(self.docker.create_calls, 2)

    def test_exhausted_second_allocation_cleans_only_acknowledged_partial_ownership(self):
        self.docker.fail_at = 2
        self.docker.failure = networks.NetworkAllocationRefused('fixture pools exhausted')
        with self.assertRaises(networks.NetworkAdmissionError):
            self.reserve()
        record = self.record()
        self.assertEqual(record['status'], 'admission_failed')
        self.assertEqual(record['supplier_calls'], 0)
        self.assertEqual(record['networks']['agent']['state'], 'released')
        self.assertEqual(record['networks']['verifier']['state'], 'allocation_failed')
        self.assertEqual([e for e in self.docker.events if e[0] == 'remove'], [('remove', format(1, '064x'))])

    def test_timeout_with_absent_lookup_still_fences_partial_resources_and_refuses_retry(self):
        self.docker.fail_at = 2
        self.docker.failure = subprocess.TimeoutExpired('docker network create', 30)
        with self.assertRaises(networks.NetworkAdmissionError):
            self.reserve()
        self.assertEqual(self.record()['status'], 'effect_unknown')
        self.assertEqual(self.record()['networks']['verifier']['state'], 'effect_unknown')
        self.assertFalse(any(e[0] == 'remove' for e in self.docker.events))
        networks.finish_networks(self.out, include_agent=True, docker=self.docker)
        with self.assertRaisesRegex(networks.NetworkAdmissionError, 'replay refused'):
            self.reserve()
        self.assertEqual(self.docker.create_calls, 2)
        self.assertFalse(any(e[0] == 'remove' for e in self.docker.events))

    def test_foreign_preexisting_name_is_never_adopted_or_deleted(self):
        prefix = 'context-agent-e2e-' + networks.hashlib.sha256(self.out.name.encode()).hexdigest()[:24]
        self.docker.rows['f' * 64] = {'Name': prefix + '-agent'}
        with self.assertRaises(networks.NetworkAdmissionError):
            self.reserve()
        self.assertEqual(self.docker.create_calls, 0)
        self.assertFalse(any(e[0] == 'remove' for e in self.docker.events))
        self.assertIn('f' * 64, self.docker.rows)

    def test_create_race_replacement_and_unknown_acknowledgement_are_not_adopted(self):
        def race(docker, reference):
            docker.rows[reference]['Labels']['foreign'] = 'owner'
        self.docker.after_create = race
        with self.assertRaises(networks.NetworkAdmissionError):
            self.reserve()
        self.assertEqual(self.record()['status'], 'effect_unknown')
        self.assertFalse(any(e[0] == 'remove' for e in self.docker.events))

    def test_claim_is_single_start_and_missing_network_is_never_recreated(self):
        record = self.reserve()
        arguments = dict(identity=self.out.name, plan_sha256=self.plan, docker=self.docker)
        path = self.out / 'network-reservation.json'
        networks.claim_network(path, 'agent', 'trial__env', **arguments)
        with self.assertRaisesRegex(networks.NetworkAdmissionError, 'replay refused'):
            networks.claim_network(path, 'agent', 'trial__env', **arguments)
        del self.docker.rows[record['networks']['verifier']['id']]
        with self.assertRaises(networks.NetworkAdmissionError):
            networks.claim_network(path, 'verifier', 'trial__verifier__grade', **arguments)
        self.assertEqual(self.docker.create_calls, 2)

    def test_foreign_endpoint_between_reservation_and_start_refuses_claim(self):
        record = self.reserve()
        self.docker.rows[record['networks']['agent']['id']]['Containers'] = {'unexpected': {}}
        with self.assertRaisesRegex(networks.NetworkAdmissionError, 'foreign or unknown endpoints'):
            networks.claim_network(self.out / 'network-reservation.json', 'agent', 'trial__env',
                identity=self.out.name, plan_sha256=self.plan, docker=self.docker)
        self.assertFalse((self.out / 'network-agent-claim.json').exists())
        self.assertEqual(self.docker.create_calls, 2)

    def test_incomplete_endpoint_enumeration_and_overlay_drift_fail_closed(self):
        record = self.reserve()
        path = self.out / 'network-reservation.json'
        self.docker.rows[record['networks']['agent']['id']]['Containers'] = None
        # Active endpoints are legitimate after SDK starts; cleanup requires full enumeration.
        result = networks.finish_networks(self.out, include_agent=True, docker=self.docker)
        self.assertEqual(result['networks']['agent']['state'], 'cleanup_fenced')
        (self.out / 'network-verifier.json').write_text('{"networks":{}}')
        with self.assertRaises(networks.NetworkAdmissionError):
            networks.validate_network(path, 'verifier', identity=self.out.name,
                                      plan_sha256=self.plan, docker=self.docker)

    def test_terminal_cleanup_keeps_agent_and_nonempty_or_foreign_verifier(self):
        record = self.reserve()
        verifier = self.docker.rows[record['networks']['verifier']['id']]
        verifier['Containers'] = {'child': {'Name': 'still-owned-by-harbor'}}
        networks.finish_networks(self.out, docker=self.docker)
        self.assertFalse(any(e[0] == 'remove' for e in self.docker.events))
        verifier['Containers'] = {}
        verifier['Labels'][networks.PREFIX + 'owner'] = 'foreign'
        networks.finish_networks(self.out, docker=self.docker)
        self.assertEqual(self.record()['networks']['verifier']['state'], 'cleanup_fenced')
        self.assertFalse(any(e[0] == 'remove' for e in self.docker.events))

    def test_cleanup_is_idempotent_and_unknown_remove_is_never_retried(self):
        self.reserve()
        networks.finish_networks(self.out, docker=self.docker)
        networks.finish_networks(self.out, docker=self.docker)
        self.assertEqual(len([e for e in self.docker.events if e[0] == 'remove']), 1)
        self.docker.remove_failure = subprocess.TimeoutExpired('docker network rm', 30)
        networks.finish_networks(self.out, include_agent=True, docker=self.docker)
        networks.finish_networks(self.out, include_agent=True, docker=self.docker)
        self.assertEqual(len([e for e in self.docker.events if e[0] == 'remove']), 2)

    def test_docker_errors_do_not_misclassify_unavailable_inspection_as_absent(self):
        client = networks.DockerNetworks()
        for message in ('permission denied', 'Cannot connect to the Docker daemon'):
            with self.subTest(message=message), patch.object(client, '_run',
                    return_value=subprocess.CompletedProcess([], 1, '', message)):
                with self.assertRaises(networks.DockerNetworkError):
                    client.inspect('fixture')
        with patch.object(client, '_run', return_value=subprocess.CompletedProcess(
                [], 1, '', 'Error response from daemon: network fixture not found\n')):
            self.assertIsNone(client.inspect('fixture'))

    def test_wrong_identity_plan_small_subnet_or_missing_subnet_cannot_be_used(self):
        record = self.reserve()
        path = self.out / 'network-reservation.json'
        for identity, digest in [('foreign', self.plan), (self.out.name, 'b' * 64)]:
            with self.assertRaises(networks.NetworkAdmissionError):
                networks.validate_network(path, 'agent', identity=identity,
                                          plan_sha256=digest, docker=self.docker)
        row = self.docker.rows[record['networks']['agent']['id']]
        for config in ([{'Subnet': '172.20.0.0/30'}], []):
            row['IPAM']['Config'] = config
            with self.assertRaises(networks.NetworkAdmissionError):
                networks.validate_network(path, 'agent', identity=self.out.name,
                                          plan_sha256=self.plan, docker=self.docker)


class RunnerResourceBoundaryTests(unittest.TestCase):
    def test_verifier_exhaustion_precedes_relay_and_child_and_leaves_supplier_zero_receipt(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            out = root / 'target/tb102-autonomous-e2e-runner-fixture'
            out.mkdir(parents=True)
            relative = 'target/new-build/agent-tui'
            binary = root / relative
            binary.parent.mkdir(parents=True)
            binary.write_bytes(b'fixture')
            plan = dict(runner.fixed_policy(), binary_relative=relative, source_files={})
            (out / 'plan.json').write_text(json.dumps(plan))
            (out / 'source-lock.json').write_text('{"files":{}}')
            (out / 'grants.json').write_text(json.dumps([{'expires_at_ms': int((time.time()+36000)*1000)}]))
            model = types.SimpleNamespace(model_dump_json=lambda **_: json.dumps({
                'agents': [{'kwargs': {'strict_retry_gate': True}, 'env': {}}]}))
            modules = {'harbor.models.job.config': types.SimpleNamespace(
                JobConfig=types.SimpleNamespace(model_validate=lambda _: model))}
            images = [runner.TASK_IMAGE_SHA, runner.VERIFIER_IMAGE_SHA,
                *['sha256:' + image.rsplit('@sha256:', 1)[1] for image in runner.CACHED_IMAGE_REFS.values()],
                '[{"IPAM":{"Config":[{"Gateway":"172.17.0.1"}]}}]']
            docker = FakeDockerNetworks()
            docker.fail_at = 2
            docker.failure = networks.NetworkAllocationRefused('fixture pools exhausted')
            with patch.dict(sys.modules, modules), \
                    patch.object(runner, 'preflight', return_value={'blockers': []}), \
                    patch.object(runner.subprocess, 'check_output', side_effect=images), \
                    patch.object(runner.subprocess, 'run', return_value=types.SimpleNamespace(returncode=0, stdout='--state-dir=')), \
                    patch.object(runner.subprocess, 'Popen') as child, \
                    patch('terminal_bench_pilot.independent_host.require_managed_host'), \
                    patch.object(networks, 'DockerNetworks', return_value=docker), \
                    patch('terminal_bench_pilot.credential_relay.CredentialRelay') as relay:
                with self.assertRaises(networks.NetworkAdmissionError):
                    runner.run(root, out)
                relay.assert_not_called()
                child.assert_not_called()
            result = json.loads((out / 'run-result.json').read_text())
            self.assertEqual(result['supplier_calls'], 0)
            self.assertFalse(result['provider_contacted'])
            self.assertEqual(result['status'], 'resource_admission_failed')
            self.assertTrue((out / 'admission.json').exists())
            self.assertFalse((out / 'provider-attempt-ledger.jsonl').exists())


class ExplicitSubnetTests(unittest.TestCase):
    def test_exhausted_default_pools_do_not_require_deleting_old_networks(self):
        occupied = [ipaddress.ip_network('172.16.0.0/12'), ipaddress.ip_network('192.168.0.0/16')]
        subnet = ipaddress.ip_network(networks.choose_private_subnet('fresh-agent', occupied))
        self.assertEqual(subnet.prefixlen, 28)
        self.assertTrue(subnet.is_private)
        self.assertFalse(any(subnet.overlaps(old) for old in occupied))

    def test_second_role_and_host_routes_are_excluded(self):
        occupied = [ipaddress.ip_network('10.240.0.0/13')]
        first = ipaddress.ip_network(networks.choose_private_subnet('fresh-agent', occupied))
        second = ipaddress.ip_network(networks.choose_private_subnet('fresh-verifier', occupied + [first]))
        self.assertFalse(first.overlaps(second))
        self.assertFalse(first.overlaps(occupied[0]))
        self.assertFalse(second.overlaps(occupied[0]))

    def test_no_free_private_space_refuses_without_create(self):
        with self.assertRaises(networks.NetworkAllocationRefused):
            networks.choose_private_subnet('fresh-agent', [ipaddress.ip_network('10.0.0.0/8'),
                ipaddress.ip_network('172.16.0.0/12'), ipaddress.ip_network('192.168.0.0/16')])

    def test_real_driver_single_create_has_explicit_subnet_and_preserves_labels(self):
        client = networks.DockerNetworks()
        reference = 'a' * 64
        responses = [subprocess.CompletedProcess([], 0, reference + '\n', ''),
            subprocess.CompletedProcess([], 0, json.dumps([{'Id':reference,'Driver':'bridge',
                'IPAM':{'Config':[{'Subnet':'172.17.0.0/16'}]}}]), ''),
            subprocess.CompletedProcess([], 0, 'b' * 64 + '\n', '')]
        routes = subprocess.CompletedProcess([], 0, json.dumps([{'dst':'default'}, {'dst':'10.0.0.0/8'}]), '')
        with patch.object(client, '_run', side_effect=responses) as calls, patch.object(networks.subprocess, 'run', return_value=routes):
            self.assertEqual(client.create('fresh-agent', {'owner':'this-window'}), 'b' * 64)
        arguments = calls.call_args_list[-1].args[0]
        self.assertEqual(arguments[:3], ['create','--driver','bridge'])
        subnet = ipaddress.ip_network(arguments[arguments.index('--subnet')+1])
        self.assertFalse(subnet.overlaps(ipaddress.ip_network('10.0.0.0/8')))
        self.assertFalse(subnet.overlaps(ipaddress.ip_network('172.17.0.0/16')))
        self.assertIn('owner=this-window', arguments)
        self.assertEqual(sum(call.args[0][0] == 'create' for call in calls.call_args_list), 1)

    def test_incomplete_docker_or_route_enumeration_never_calls_create(self):
        for case in ('list','inspect','route'):
            client = networks.DockerNetworks()
            reference = 'a' * 64
            responses = [subprocess.CompletedProcess([], 0, reference + '\n', ''),
                subprocess.CompletedProcess([], 0, json.dumps([{'Id':reference,'Driver':'bridge',
                    'IPAM':{'Config':[{'Subnet':'172.17.0.0/16'}]}}]), '')]
            if case == 'list': responses[0] = subprocess.CompletedProcess([], 1, '', 'unavailable')
            if case == 'inspect': responses[1] = subprocess.CompletedProcess([], 0, '[]', '')
            with patch.object(client, '_run', side_effect=responses) as calls, patch.object(networks.subprocess, 'run', return_value=subprocess.CompletedProcess([],0,'[]','')):
                with self.assertRaises(networks.DockerNetworkError): client.create('fresh-agent', {})
            self.assertFalse(any(call.args[0][0] == 'create' for call in calls.call_args_list))


if __name__ == '__main__':
    unittest.main()
