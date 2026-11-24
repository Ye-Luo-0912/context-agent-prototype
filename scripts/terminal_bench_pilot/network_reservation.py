"""Reserve both original Harbor networks before any provider is admitted.

Reservations allocate real default bridge subnets instead of counting free
slots. Harbor consumes them as external default networks and keeps all of its
container, policy, artifact and verifier lifecycle. No existing network is
adopted, pruned or recreated. An unacknowledged Docker mutation is fenced.
"""
from __future__ import annotations

import hashlib
import ipaddress
import json
from pathlib import Path
import re
import subprocess
import uuid

from terminal_bench_pilot.independent_host import write_durable


SCHEMA = 'original-harbor-network-reservation.v1'
ROLES = ('agent', 'verifier')
PREFIX = 'context-agent.e2e.'


def choose_private_subnet(name, occupied):
    """A bounded private /28, independent of the exhausted daemon default pool."""
    seed = int(hashlib.sha256(name.encode()).hexdigest()[:8], 16)
    for text in ('10.240.0.0/12', '172.16.0.0/16', '192.168.0.0/16'):
        pool = ipaddress.ip_network(text)
        count = pool.num_addresses // 16
        for offset in range(min(count, 4096)):
            candidate = ipaddress.ip_network((int(pool.network_address) + ((seed + offset) % count) * 16, 28))
            if not any(candidate.overlaps(other) for other in occupied):
                return str(candidate)
    raise NetworkAllocationRefused('no non-overlapping private subnet available')


class NetworkAdmissionError(RuntimeError):
    """Admission failed; the persisted reservation is evidence, not replay authority."""


class DockerNetworkError(RuntimeError):
    pass


class NetworkAllocationRefused(DockerNetworkError):
    """The daemon explicitly refused subnet allocation before creating a network."""


class DockerNetworks:
    """Bounded Docker CLI operations; error messages never include task/env data."""
    def _run(self, arguments):
        return subprocess.run(['docker', 'network', *arguments], capture_output=True,
                              text=True, timeout=30, check=False)

    def inspect(self, reference):
        result = self._run(['inspect', reference])
        if result.returncode:
            # A daemon/socket/permission error does not prove absence.
            if re.fullmatch(r'(?:Error response from daemon: )?network '
                            + re.escape(reference) + r' not found\s*', result.stderr):
                return None
            raise DockerNetworkError('network inspection unavailable')
        rows = json.loads(result.stdout)
        if not isinstance(rows, list) or len(rows) != 1 or not isinstance(rows[0], dict):
            raise DockerNetworkError('network inspection incomplete')
        return rows[0]

    def create(self, name, labels):
        # Enumerate every existing Docker subnet and host IPv4 route before a
        # single create. Never prune old evidence or change daemon settings.
        inventory = self._run(['ls', '--no-trunc', '--quiet'])
        if inventory.returncode or not inventory.stdout.strip():
            raise DockerNetworkError('network inventory unavailable')
        references = inventory.stdout.split()
        if not all(re.fullmatch('[a-f0-9]{64}', reference) for reference in references):
            raise DockerNetworkError('network inventory incomplete')
        inspected = self._run(['inspect', *references])
        if inspected.returncode:
            raise DockerNetworkError('network subnet enumeration unavailable')
        rows = json.loads(inspected.stdout)
        if not isinstance(rows, list) or len(rows) != len(references) or {row.get('Id') for row in rows} != set(references):
            raise DockerNetworkError('network subnet enumeration incomplete')
        occupied = []
        for row in rows:
            configs = row.get('IPAM', {}).get('Config')
            if row.get('Driver') == 'bridge' and not configs:
                raise DockerNetworkError('bridge subnet enumeration incomplete')
            for config in configs or []:
                network = ipaddress.ip_network(config['Subnet'], strict=False)
                if network.version == 4:
                    occupied.append(network)
        routes = subprocess.run(['ip', '-j', '-4', 'route', 'show', 'table', 'all'],
                                capture_output=True, text=True, timeout=30, check=False)
        if routes.returncode:
            raise DockerNetworkError('host route enumeration unavailable')
        route_rows = json.loads(routes.stdout)
        if not isinstance(route_rows, list) or not route_rows or any(not isinstance(row, dict) or 'dst' not in row for row in route_rows):
            raise DockerNetworkError('host route enumeration incomplete')
        for row in route_rows:
            if row['dst'] not in ('default', '0.0.0.0/0'):
                occupied.append(ipaddress.ip_network(row['dst'], strict=False))
        subnet = choose_private_subnet(name, occupied)
        arguments = ['create', '--driver', 'bridge', '--subnet', subnet]
        for key, value in sorted(labels.items()):
            arguments.extend(['--label', key + '=' + value])
        result = self._run([*arguments, name])
        if result.returncode:
            if ('all predefined address pools have been fully subnetted' in result.stderr
                    or 'could not find an available, non-overlapping IPv4 address pool' in result.stderr):
                raise NetworkAllocationRefused('network address pools exhausted')
            raise DockerNetworkError('network allocation refused')
        reference = result.stdout.strip()
        if not re.fullmatch('[a-f0-9]{64}', reference):
            raise DockerNetworkError('network allocation acknowledgement incomplete')
        return reference

    def remove(self, reference):
        result = self._run(['rm', reference])
        if result.returncode or result.stdout.strip() != reference:
            raise DockerNetworkError('network removal acknowledgement incomplete')


def _labels(record, role):
    return {PREFIX + 'identity': record['identity'], PREFIX + 'plan': record['plan_sha256'],
            PREFIX + 'owner': record['owner'], PREFIX + 'role': role}


def _owned(row, record, role):
    expected = record['networks'][role]
    if (not isinstance(row, dict) or row.get('Id') != expected.get('id')
            or row.get('Name') != expected['name'] or row.get('Driver') != 'bridge'
            or row.get('Scope') != 'local' or row.get('Internal') is not False
            or row.get('Labels') != _labels(record, role)):
        raise NetworkAdmissionError('reserved network identity/configuration drift')
    configs = row.get('IPAM', {}).get('Config')
    if not isinstance(configs, list) or not configs or not configs[0].get('Subnet'):
        raise NetworkAdmissionError('reserved network has no allocated subnet')
    # Original agent has five services plus Harbor's possible policy sidecar.
    # Reserve a subnet with room for all endpoints and gateway/broadcast.
    subnet = ipaddress.ip_network(configs[0]['Subnet'])
    if subnet.version != 4 or subnet.num_addresses < 16:
        raise NetworkAdmissionError('reserved network subnet cannot hold original services')


def _overlay(name):
    return json.dumps({'networks': {'default': {'external': True, 'name': name}}},
                      sort_keys=True, separators=(',', ':')) + '\n'


def _load(path, identity=None, plan_sha256=None):
    path = Path(path)
    if path.is_symlink() or path.name != 'network-reservation.json':
        raise NetworkAdmissionError('invalid network reservation path')
    record = json.loads(path.read_text(encoding='utf-8'))
    if (record.get('schema') != SCHEMA or record.get('identity') != path.parent.name
            or (identity is not None and record.get('identity') != identity)
            or (plan_sha256 is not None and record.get('plan_sha256') != plan_sha256)
            or not re.fullmatch('[a-f0-9]{32}', record.get('owner', ''))
            or not re.fullmatch('[a-f0-9]{64}', record.get('plan_sha256', ''))
            or set(record.get('networks', {})) != set(ROLES)):
        raise NetworkAdmissionError('network reservation identity drift')
    for role in ROLES:
        expected = 'context-agent-e2e-' + hashlib.sha256(record['identity'].encode()).hexdigest()[:24] + '-' + role
        if record['networks'][role].get('name') != expected:
            raise NetworkAdmissionError('network reservation role/name drift')
        reference = record['networks'][role].get('id')
        if reference is not None and not re.fullmatch('[a-f0-9]{64}', reference):
            raise NetworkAdmissionError('network reservation ID drift')
    return record


def _release(path, record, docker, *, include_agent):
    """Remove only acknowledged, unchanged, endpoint-free networks by exact ID."""
    for role in ROLES:
        network = record['networks'][role]
        if role == 'agent' and not include_agent:
            continue
        if network['state'] != 'reserved':
            continue
        try:
            row = docker.inspect(network['id'])
            _owned(row, record, role)
            if not isinstance(row.get('Containers'), dict):
                raise NetworkAdmissionError('reserved network endpoint enumeration incomplete')
            if row['Containers']:
                network['cleanup'] = 'retained_has_endpoints'
                write_durable(path, record)
                continue
            network['state'] = 'remove_intent'
            write_durable(path, record)
            docker.remove(network['id'])
            network['state'] = 'released'
        except Exception:
            # No retries after an unacknowledged removal or foreign replacement.
            network['state'] = 'cleanup_fenced'
            network['cleanup'] = 'retained_or_removal_unknown'
        write_durable(path, record)


def reserve_networks(out, plan_sha256, *, docker=None):
    """Single admission only. Existing intent always refuses mutation replay."""
    out = Path(out)
    if not re.fullmatch(r'tb[0-9]{2,3}-autonomous-e2e-[a-z0-9-]{1,60}', out.name):
        raise NetworkAdmissionError('invalid resource admission identity')
    if not re.fullmatch('[a-f0-9]{64}', plan_sha256):
        raise NetworkAdmissionError('invalid resource admission plan')
    docker = docker or DockerNetworks()
    prefix = 'context-agent-e2e-' + hashlib.sha256(out.name.encode()).hexdigest()[:24]
    path = out / 'network-reservation.json'
    record = {'schema': SCHEMA, 'identity': out.name, 'plan_sha256': plan_sha256,
              'owner': uuid.uuid4().hex, 'status': 'admitting', 'supplier_calls': 0,
              'networks': {role: {'name': prefix + '-' + role, 'state': 'not_started'}
                           for role in ROLES}}
    try:
        write_durable(path, record, exclusive=True)
    except FileExistsError as failure:
        raise NetworkAdmissionError('resource admission already attempted; replay refused') from failure
    try:
        for role in ROLES:
            network = record['networks'][role]
            # Pre-existing or foreign names are never adopted or removed.
            if docker.inspect(network['name']) is not None:
                raise NetworkAdmissionError('resource admission name already exists')
            network['state'] = 'create_intent'
            write_durable(path, record)
            try:
                network['id'] = docker.create(network['name'], _labels(record, role))
                row = docker.inspect(network['id'])
                _owned(row, record, role)
                if not isinstance(row.get('Containers'), dict) or row['Containers']:
                    raise NetworkAdmissionError('new reservation has unknown/foreign endpoints')
            except Exception as failure:
                # A failed CLI can have committed its side effect. Only an
                # explicit daemon allocation refusal plus acknowledged absence
                # proves this intent failed. Timeout followed by a lookup is
                # insufficient: the daemon may still commit after that lookup.
                try:
                    absent = (isinstance(failure, NetworkAllocationRefused)
                              and docker.inspect(network['name']) is None)
                except Exception:
                    absent = False
                network['state'] = 'allocation_failed' if absent else 'effect_unknown'
                raise
            network['state'] = 'reserved'
            write_durable(path, record)
            write_durable(out / ('network-' + role + '.json'), json.loads(_overlay(network['name'])), exclusive=True)
        record['status'] = 'ready'
        write_durable(path, record)
        return record
    except Exception as failure:
        record['status'] = ('effect_unknown' if any(n['state'] in ('create_intent', 'effect_unknown')
                            for n in record['networks'].values()) else 'admission_failed')
        record['error_type'] = type(failure).__name__
        write_durable(path, record)
        if record['status'] != 'effect_unknown':
            _release(path, record, docker, include_agent=True)
        raise NetworkAdmissionError('network resource admission failed; no provider admitted') from failure


def validate_network(path, role, *, identity, plan_sha256, docker=None):
    if role not in ROLES:
        raise NetworkAdmissionError('unknown reserved network role')
    path = Path(path)
    record = _load(path, identity, plan_sha256)
    if record.get('status') != 'ready' or record['networks'][role].get('state') != 'reserved':
        raise NetworkAdmissionError('network resource admission is not ready')
    docker = docker or DockerNetworks()
    _owned(docker.inspect(record['networks'][role]['id']), record, role)
    overlay = path.parent / ('network-' + role + '.json')
    if overlay.is_symlink() or json.loads(overlay.read_text(encoding='utf-8')) != json.loads(_overlay(record['networks'][role]['name'])):
        raise NetworkAdmissionError('reserved network Compose override drift')
    return overlay


def claim_network(path, role, session_id, *, identity, plan_sha256, docker=None):
    """One SDK start per role; historical claims never authorize recreation."""
    overlay = validate_network(path, role, identity=identity, plan_sha256=plan_sha256, docker=docker)
    record = _load(path, identity, plan_sha256)
    row = (docker or DockerNetworks()).inspect(record['networks'][role]['id'])
    _owned(row, record, role)
    if not isinstance(row.get('Containers'), dict) or row['Containers']:
        raise NetworkAdmissionError('reserved network acquired foreign or unknown endpoints before start')
    try:
        write_durable(Path(path).parent / ('network-' + role + '-claim.json'),
                      {'identity': identity, 'role': role, 'session_id': session_id}, exclusive=True)
    except FileExistsError as failure:
        raise NetworkAdmissionError('reserved network start already claimed; replay refused') from failure
    return overlay


def finish_networks(out, *, include_agent=False, docker=None):
    """Harbor owns teardown; release empty verifier reservation after it exits."""
    path = Path(out) / 'network-reservation.json'
    record = _load(path)
    if record['status'] == 'effect_unknown':
        return record
    _release(path, record, docker or DockerNetworks(), include_agent=include_agent)
    return record
