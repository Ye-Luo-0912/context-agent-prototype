"""Bounded host quota waits. These facts never replace Runtime/Core authority.

Only a live, explicitly configured harness may use this module. A closed
ledger/checkpoint export is not permission to resume a paid experiment.
"""
from __future__ import annotations

import hashlib
import asyncio
import errno
import json
import os
from pathlib import Path
import re
import stat
import time
import tomllib
import urllib.error
import urllib.request
import uuid

MAX_CONTROL_BYTES = 262144


def bounded_bytes(path, cap):
    path = Path(path)
    if path.is_symlink():
        raise ValueError('linked runtime artifact')
    with path.open('rb') as stream:
        raw = stream.read(cap+1)
    if len(raw) > cap:
        raise ValueError('runtime artifact exceeds bound')
    return raw


def quota_reset_from_error(status, value, *, now_ms=None):
    """Accept typed quota reset metadata, never hints extracted from prose."""
    now_ms = int(time.time() * 1000) if now_ms is None else now_ms
    if status != 429 or not isinstance(value, dict):
        return None
    error = value.get('error')
    if not isinstance(error, dict) or not any(error.get(k) == 'usage_limit_reached' for k in ('code', 'type')):
        return None
    if error.get('code') not in {None,'','usage_limit_reached'} or error.get('type') not in {
            None,'','usage_limit_reached','rate_limit_error'}:
        return None
    reset = error.get('resets_at')
    if type(reset) is not int or not now_ms - 60000 <= reset * 1000 <= now_ms + 86400000:
        return None
    return reset * 1000




def read_json(path, *, cap=MAX_CONTROL_BYTES):
    path = Path(path)
    flags = os.O_RDONLY | getattr(os, 'O_NOFOLLOW', 0)
    if path.is_symlink() or getattr(path, 'is_junction', lambda: False)():
        raise ValueError('linked control input')
    fd = os.open(path, flags)
    with os.fdopen(fd, 'rb') as stream:
        info = os.fstat(stream.fileno())
        if not stat.S_ISREG(info.st_mode) or info.st_size > cap:
            raise ValueError('unbounded control input')
        raw = stream.read(cap + 1)
    if len(raw) > cap:
        raise ValueError('control input grew beyond bound')
    return json.loads(raw)


async def read_control_json(path, *, cap=MAX_CONTROL_BYTES):
    """Bounded, cancellable lookup retry for atomic replacement on host mounts.

    Retry only transient OS lookup/sharing failures. Invalid data, unsafe
    paths and identity changes never become a cached or synthesized state.
    """
    delays = (0.02, 0.04, 0.08, 0.16)
    for attempt in range(len(delays) + 1):
        try:
            return read_json(path, cap=cap)
        except OSError as error:
            if error.errno not in {errno.ENOENT, errno.EACCES, errno.EBUSY, errno.EAGAIN} or attempt == len(delays):
                raise
            await asyncio.sleep(delays[attempt])


def read_host_control_json(path):
    """The host tick has no event loop; bound lookup/sharing retries to300ms."""
    delays=(0.02,0.04,0.08,0.16)
    for attempt in range(len(delays)+1):
        try:
            return read_json(path)
        except OSError as error:
            if error.errno not in {errno.ENOENT,errno.EACCES,errno.EBUSY,errno.EAGAIN} or attempt==len(delays):
                raise
            time.sleep(delays[attempt])


def atomic_json(path, value):
    path = Path(path)
    raw = json.dumps(value, ensure_ascii=False, sort_keys=True, separators=(',', ':')).encode() + b'\n'
    if len(raw) > MAX_CONTROL_BYTES or path.is_symlink():
        raise ValueError('invalid control output')
    temporary = path.with_name(path.name + '.' + uuid.uuid4().hex + '.tmp')
    fd = os.open(temporary, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
    try:
        with os.fdopen(fd, 'wb') as stream:
            stream.write(raw)
            stream.flush()
            os.fsync(stream.fileno())
        os.replace(temporary, path)
        if os.name == 'posix':
            directory = os.open(path.parent, os.O_RDONLY | os.O_DIRECTORY)
            try:
                os.fsync(directory)
            finally:
                os.close(directory)
    finally:
        if temporary.exists():
            temporary.unlink()


def local_host_path(value):
    """Resolve a host-selected Windows path when its frozen plan runs in WSL."""
    if not isinstance(value, str) or not value or len(value) > 1024:
        raise ValueError('invalid quota configuration path')
    if os.name != 'nt' and (match := re.fullmatch(r'([A-Za-z]):[/\\](.+)', value)):
        return Path('/mnt') / match[1].lower() / match[2].replace('\\', '/')
    path = Path(value)
    if not path.is_absolute():
        raise ValueError('quota configuration path must be absolute')
    return path


def prepare_quota_probe(path, account_fingerprint):
    if not isinstance(account_fingerprint, str) or not re.fullmatch('[0-9a-f]{64}', account_fingerprint):
        raise ValueError('quota wait requires an explicit account fingerprint')
    path = local_host_path(str(path))
    if path.is_symlink() or not path.is_file() or path.stat().st_size > 262144:
        raise ValueError('unsafe quota configuration')
    raw = bounded_bytes(path,262144)
    config = tomllib.loads(raw.decode('utf-8-sig'))
    if not isinstance(config.get('management-secret-key'), str) or not config['management-secret-key']:
        raise ValueError('quota management credential is missing')
    # The credential is never put in a plan, receipt, candidate environment or logs.
    return dict(schema='cli-proxy-quota-probe.v1', config_path=str(path),
                config_sha256=hashlib.sha256(raw).hexdigest(), account_fingerprint=account_fingerprint)


class _NoQuotaRedirect(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, request, response, code, message, headers, new_url):
        # Management credentials must remain on the pinned local origin.
        return None


class CliProxyQuotaProbe:
    """Pinned-account, read-only usage GET; never an inference or account switch."""
    def __init__(self, policy):
        if (not isinstance(policy,dict) or set(policy) != {'schema','config_path','config_sha256','account_fingerprint'}
                or policy.get('schema') != 'cli-proxy-quota-probe.v1'):
            raise ValueError('unsupported quota observation source')
        self.policy = dict(policy)
        self.path = local_host_path(policy['config_path'])
        self.fingerprint = policy['account_fingerprint']
        self.opener = urllib.request.build_opener(urllib.request.ProxyHandler({}), _NoQuotaRedirect())

    def __call__(self):
        checked = prepare_quota_probe(self.path, self.fingerprint)
        if checked['config_sha256'] != self.policy['config_sha256']:
            raise ValueError('quota configuration changed')
        secret = tomllib.loads(self.path.read_text(encoding='utf-8-sig'))['management-secret-key']

        def request(route, body=None):
            headers = {'Authorization': 'Bearer ' + secret}
            data = None
            if body is not None:
                headers['Content-Type'] = 'application/json'
                data = json.dumps(body).encode()
            req = urllib.request.Request('http://127.0.0.1:8317/v0/management/' + route, data=data, headers=headers)
            with self.opener.open(req, timeout=10) as response:
                raw = response.read(262145)
                if response.status != 200 or len(raw) > 262144:
                    raise ValueError('invalid quota observation response')
                return json.loads(raw)

        auth = request('auth-files')
        candidates = [x for x in auth.get('files', []) if x.get('provider') == 'codex' and not x.get('disabled')]
        if len(candidates) != 1:
            raise ValueError('quota account affinity is ambiguous')
        selected = candidates[0]
        if (not selected.get('auth_index') or hashlib.sha256(str(selected['auth_index']).encode()).hexdigest() != self.fingerprint):
            raise ValueError('quota account affinity changed')
        result = request('api-call', dict(auth_index=selected['auth_index'], method='GET',
            url='https://chatgpt.com/backend-api/wham/usage',
            header={'Authorization': 'Bearer $TOKEN$', 'Accept': 'application/json'}))
        if result.get('status_code') != 200 or not isinstance(result.get('body'), str) or len(result['body']) > 131072:
            raise ValueError('upstream quota observation unavailable')
        rate = json.loads(result['body']).get('rate_limit') or {}
        return dict(account_fingerprint=self.fingerprint, observed_at_ms=int(time.time() * 1000),
                    allowed=rate.get('allowed') is True and rate.get('limit_reached') is False)




class QuotaController:
    """Observe quota while the SAME Native/Runtime and workload stay alive."""
    def __init__(self, relay, directory, *, identity, grants, max_rounds, deadline_ms,
                 probe, probe_interval=60, max_resumes=8, clock=None):
        self.relay, self.directory, self.identity = relay, Path(directory), identity
        self.clock = clock or (lambda: int(time.time()*1000))
        self.probe, self.probe_interval_ms = probe, max(1,int(probe_interval*1000))
        self.deadline_ms = min(deadline_ms,min(g['expires_at_ms'] for g in grants))
        self.relay.quota_deadline_ms = self.deadline_ms
        self.max_rounds, self.max_resumes = max_rounds, max_resumes
        self.last_probe = None
        self.ready_observation = None
        self.expected_environment = None
        self.directory.mkdir(mode=0o700,exist_ok=False)
        atomic_json(self.directory/'config.json',dict(schema='warm-quota-control.v1',identity=identity,
            max_rounds=max_rounds,deadline_ms=self.deadline_ms,max_resumes=max_resumes))
        from terminal_bench_pilot.credential_relay import _AttemptLedger
        self.lifecycle = _AttemptLedger(self.directory/'lifecycle.jsonl',identity,
            dict(max_requests=relay.max_requests,role='quota_lifecycle_observation_only'))
        self._last_transition = None
        self._publish('idle')

    def _publish(self, phase, **fields):
        status = self.relay.quota_status()
        value=dict(schema='warm-quota-state.v1',identity=self.identity,phase=phase,
            observed_at_ms=self.clock(),last_attempt=status['attempts'],
            remaining_attempts=status['remaining_attempts'],**fields)
        transition={k:v for k,v in value.items() if k!='observed_at_ms'}
        try:
            if transition!=self._last_transition:
                if self.lifecycle.sequence>=4096: raise OSError('quota lifecycle evidence bound exceeded')
                self.lifecycle.append('quota_state',transition)
                atomic_json(self.directory/'state.json',value)
                self._last_transition=transition
        except (OSError,ValueError):
            self.relay.fence_quota_control_failure()
            raise

    def _heartbeat(self):
        path=self.directory/'native.json'
        if not path.exists(): return None
        value=read_host_control_json(path)
        if (value.get('schema')!='warm-quota-native.v1' or value.get('identity')!=self.identity
                or not isinstance(value.get('environment_fingerprint'),str)
                or not re.fullmatch('[0-9a-f]{64}',value['environment_fingerprint'])
                or type(value.get('observed_at_ms')) is not int
                or type(value.get('continuity_checked_at_ms')) is not int):
            raise ValueError('invalid Native continuity observation')
        if self.expected_environment is None:
            self.expected_environment=value['environment_fingerprint']
        if value['environment_fingerprint']!=self.expected_environment:
            raise ValueError('original environment identity changed')
        return value

    def tick(self):
        now=self.clock()
        status=self.relay.quota_status()
        pause=status['wait']
        try:
            heartbeat=self._heartbeat()
        except (OSError,ValueError,TypeError):
            self.relay.fence_quota_control_failure()
            self._publish('stopped',reason='quota_native_observation_invalid')
            return
        if status['closed'] or status['ledger_failed'] or status['control_failed']:
            self._publish('stopped',reason='relay_closed_or_accounting_failed')
            return
        if status.get('stop_reason'):
            self._publish('stopped',reason=status['stop_reason'])
            return
        if heartbeat is not None and heartbeat.get('stop_requested') is True:
            self.relay.stop_quota_wait('quota_native_unavailable')
            self._publish('stopped',reason='quota_native_unavailable')
            return
        if not pause or pause['state']!='waiting':
            self._publish('idle')
            return
        attempt=pause['attempt']
        if now>=self.deadline_ms or pause['reset_at_ms']>=self.deadline_ms:
            self.relay.stop_quota_wait('quota_deadline')
            self._publish('stopped',reason='quota_deadline',attempt=attempt)
            return
        if self.relay.quota_resume_count>=self.max_resumes:
            self.relay.stop_quota_wait('quota_resume_cap')
            self._publish('stopped',reason='quota_resume_cap',attempt=attempt)
            return
        if heartbeat is not None and heartbeat.get('native_alive') is not True:
            self.relay.stop_quota_wait('quota_native_unavailable')
            self._publish('stopped',reason='quota_native_unavailable',attempt=attempt)
            return
        if (heartbeat is None or not 0<=now-heartbeat['observed_at_ms']<=30000
                or not 0<=now-pause.get('client_poll_at_ms',0)<=30000):
            self._publish('waiting',reason='confirming_native_continuity',attempt=attempt)
            return
        if self.ready_observation is not None:
            if self.ready_observation['attempt']!=attempt or now-self.ready_observation['observed_at_ms']>60000:
                self.ready_observation=None
            elif heartbeat['continuity_checked_at_ms']>=self.ready_observation['observed_at_ms']:
                if self.relay.authorize_quota_retry(attempt,self.ready_observation,now_ms=now):
                    self._publish('retry_authorized',attempt=attempt)
                else:
                    self.relay.stop_quota_wait('quota_retry_not_admitted')
                    self._publish('stopped',reason='quota_retry_not_admitted',attempt=attempt)
                return
            else:
                self._publish('waiting',reason='confirming_native_continuity',attempt=attempt,
                    verify_after_ms=self.ready_observation['observed_at_ms'])
                return
        if now<pause['reset_at_ms'] or (self.last_probe is not None and now-self.last_probe<self.probe_interval_ms):
            self._publish('waiting',attempt=attempt,reset_at_ms=pause['reset_at_ms'])
            return
        self.last_probe=now
        try:
            observed=self.probe()
        except Exception:
            self._publish('waiting',reason='quota_observation_unavailable',attempt=attempt)
            return
        if not isinstance(observed,dict) or observed.get('account_fingerprint')!=self.relay.quota_account_fingerprint:
            self.relay.stop_quota_wait('quota_account_changed')
            self._publish('stopped',reason='quota_account_changed',attempt=attempt)
            return
        if (observed.get('allowed') is True and type(observed.get('observed_at_ms')) is int
                and pause['reset_at_ms']<=observed['observed_at_ms']<=self.clock()<self.deadline_ms):
            self.ready_observation=dict(observed,attempt=attempt)
        self._publish('waiting',reason='confirming_native_continuity' if self.ready_observation else 'quota_unavailable',
            attempt=attempt,verify_after_ms=self.ready_observation['observed_at_ms'] if self.ready_observation else 0)

    def close(self):
        self._publish('closed')

