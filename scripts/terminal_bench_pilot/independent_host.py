"""One fresh benchmark host owned by systemd, independent of the WSL client.

The service never restarts. Host identity is process/accounting evidence, not
Runtime TaskId or Core authority. No credentials or request bodies are saved.
Run the launcher as WSL root; the service runs as the specified ordinary user.
"""
from __future__ import annotations

import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import time

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from terminal_bench_pilot.evidence_paths import run_directory


HOST_SECONDS = 32400  # Original eight-hour agent plus setup/collection margin.
EXECUTION_PROFILE = 'next-long-6.1-sol-high-default-v1'
PROFILE_FILE = 'next_long_profile.py'
LUNA_EXECUTION_PROFILE = 'next-long-luna-high-priority-v1'
BOUNDED_EXECUTION_PROFILE = 'bounded-long-luna-high-priority-v1'
TERRA_EXECUTION_PROFILE = 'bounded-long-terra-high-priority-v1'
TERRA_MEDIUM_EXECUTION_PROFILE = 'bounded-long-terra-medium-priority-v1'
MAGPIE_GLM_EXECUTION_PROFILE = 'bounded-long-magpie-glm53flash-low-default-v1'
MAGPIE_GLM_MAX_EXECUTION_PROFILE = 'bounded-long-magpie-glm53flash-max-default-v3'
RETAINED_GLM_EXECUTION_PROFILE = 'bounded-retained-magpie-glm53flash-max-v1'
REPAIRED_GLM_EXECUTION_PROFILE = 'bounded-repaired-magpie-glm53flash-max-v1'
EXECUTION_PROFILE_FILES = {
    EXECUTION_PROFILE: PROFILE_FILE,
    LUNA_EXECUTION_PROFILE: 'luna_long_profile.py',
    BOUNDED_EXECUTION_PROFILE: 'bounded_long_profile.py',
    TERRA_EXECUTION_PROFILE: 'terra_long_profile.py',
    TERRA_MEDIUM_EXECUTION_PROFILE: 'terra_medium_profile.py',
    MAGPIE_GLM_EXECUTION_PROFILE: 'magpie_glm_profile.py',
    MAGPIE_GLM_MAX_EXECUTION_PROFILE: 'magpie_glm_max_profile.py',
    RETAINED_GLM_EXECUTION_PROFILE: 'magpie_glm_continuation_profile.py',
    REPAIRED_GLM_EXECUTION_PROFILE: 'magpie_glm_repaired_profile.py',
}
COMMON_PROFILE_CONTROLLERS = (
    '__init__.py', 'harbor_agent.py', 'credential_relay.py', 'outcome.py', 'passive_observer.py',
    'independent_host.py', 'cached_original_environment.py', 'network_reservation.py',
    'evidence_paths.py', 'quota_suspension.py',
)


def digest(path):
    return hashlib.sha256(Path(path).read_bytes()).hexdigest()


def write_durable(path, value, *, exclusive=False):
    path = Path(path)
    temporary = path if exclusive else path.with_suffix(path.suffix + '.tmp')
    with temporary.open('x' if exclusive else 'w', encoding='utf-8') as stream:
        json.dump(value, stream, separators=(',', ':'))
        stream.write('\n')
        stream.flush()
        os.fsync(stream.fileno())
    if not exclusive:
        temporary.replace(path)
    if os.name == 'posix':
        fd = os.open(path.parent, os.O_RDONLY | os.O_DIRECTORY)
        try:
            os.fsync(fd)
        finally:
            os.close(fd)


def unit_name(identity):
    return 'context-agent-e2e-' + hashlib.sha256(identity.encode()).hexdigest()[:24] + '.service'


def execution_binding(repo, out, plan):
    """Verify selected executable bytes without importing a profile/controller."""
    repo, out = Path(repo), Path(out)
    runner_sha = plan.get('runner_sha256')
    if (not isinstance(runner_sha, str) or not re.fullmatch(r'[a-f0-9]{64}', runner_sha)
            or runner_sha != digest(repo / 'scripts/terminal_bench_pilot/run_autonomous_e2e.py')):
        raise RuntimeError('prepared runner drift; no provider admitted')
    binding = {'runner_sha256': runner_sha}
    controllers = plan.get('controller_sha256', {})
    if not isinstance(controllers, dict):
        raise RuntimeError('execution profile controller binding is invalid')
    if 'execution_profile' not in plan:
        if ('execution_profile_sha256' in plan
                or any(name in controllers for name in EXECUTION_PROFILE_FILES.values())):
            raise RuntimeError('execution profile selector is missing; downgrade refused')
        return binding
    profile_name = plan['execution_profile']
    profile_file = EXECUTION_PROFILE_FILES.get(profile_name) if isinstance(profile_name, str) else None
    profile_sha = plan.get('execution_profile_sha256')
    if (profile_file is None
            or not isinstance(profile_sha, str) or not re.fullmatch(r'[a-f0-9]{64}', profile_sha)
            or controllers.get(profile_file) != profile_sha):
        raise RuntimeError('unrecognized execution profile or profile hash drift')
    extra = {'retained_original_environment.py'} if profile_name == RETAINED_GLM_EXECUTION_PROFILE else set()
    if profile_name == REPAIRED_GLM_EXECUTION_PROFILE:
        extra = {'retained_original_environment.py', 'repaired_retained_environment.py'}
    if set(controllers) != {*COMMON_PROFILE_CONTROLLERS, *extra, profile_file}:
        raise RuntimeError('execution profile controller inventory drift')
    try:
        current = digest(repo / 'scripts/terminal_bench_pilot' / profile_file)
        frozen = digest(out / 'controller/terminal_bench_pilot' / profile_file)
    except OSError:
        raise RuntimeError('execution profile bytes unavailable; no provider admitted') from None
    if profile_sha != current or profile_sha != frozen:
        raise RuntimeError('execution profile current/frozen hash drift; no provider admitted')
    binding.update(execution_profile=profile_name, execution_profile_sha256=profile_sha)
    return binding


def require_managed_host(out, *, repo=None):
    """Refuse direct --execute and stale/foreign host admission before relay."""
    admission = json.loads((out / 'host-admission.json').read_text())
    unit = unit_name(out.name)
    if (admission['identity'] != out.name or admission['unit'] != unit
            or admission['plan_sha256'] != digest(out / 'plan.json')
            or admission['host_sha256'] != digest(__file__)
            or os.getuid() != admission['uid']
            or ('/' + unit) not in Path('/proc/self/cgroup').read_text().splitlines()[0]):
        raise RuntimeError('independent host identity/cgroup drift; no provider admitted')
    plan = json.loads((out / 'plan.json').read_text())
    relative = plan.get('evidence_relative', 'target')
    if repo is None:
        if not isinstance(relative, str):
            raise RuntimeError('independent host evidence location drift')
        # Frozen controllers live below the run, so __file__ is not the repo.
        repo = out.parents[len(relative.split('/'))]
    repo = Path(repo).resolve(strict=True)
    if run_directory(repo, out.name, relative, must_exist=True) != out.resolve():
        raise RuntimeError('independent host evidence location drift')
    binding = execution_binding(repo, out, plan)
    if any(admission.get(key) != value for key, value in binding.items()
           if key != 'runner_sha256' or key in admission or 'execution_profile' in binding):
        raise RuntimeError('independent host execution binding drift; no provider admitted')
    if 'execution_profile' not in binding and any(
            key in admission for key in ('execution_profile', 'execution_profile_sha256')):
        raise RuntimeError('independent host execution profile downgrade refused')


def launch(repo, identity, *, run_user, python, fixture=False, evidence_relative='target'):
    import pwd

    if os.geteuid() != 0 or Path('/proc/1/comm').read_text().strip() != 'systemd':
        raise RuntimeError('launch requires WSL system manager; no subprocess fallback')
    pattern = r'host-lifecycle-local-[a-z0-9-]{1,48}' if fixture else r'tb[0-9]{2,3}-autonomous-e2e-[a-z0-9-]{1,60}'
    if not re.fullmatch(pattern, identity):
        raise ValueError('invalid fresh host identity')
    repo = Path(repo).resolve(strict=True)
    out = run_directory(repo, identity, evidence_relative)
    if fixture:
        out.parent.mkdir(parents=True, exist_ok=True)
        out.mkdir(exist_ok=False)
    run_directory(repo, identity, evidence_relative, must_exist=True)
    user = pwd.getpwnam(run_user)
    if user.pw_uid == 0:
        raise ValueError('benchmark service must run as an ordinary user')
    # Keep the venv entry-point path: resolving its symlink to /usr/bin/python
    # would discard pyvenv.cfg and lose Harbor's installed dependencies.
    python = Path(python).absolute()
    if not python.is_file() or not os.access(python, os.X_OK):
        raise ValueError('host Python entry point is unavailable')
    if fixture:
        os.chown(out, user.pw_uid, user.pw_gid)
    binding = {}
    if not fixture:
        plan = json.loads((out / 'plan.json').read_text())
        if (plan['identity'] != identity or plan['host_sha256'] != digest(__file__)
                or plan.get('evidence_relative','target') != evidence_relative
                or plan['runner_sha256'] != digest(repo / 'scripts/terminal_bench_pilot/run_autonomous_e2e.py')
                or plan['windows_launcher_sha256'] != digest(repo / 'scripts/terminal_bench_pilot/launch_independent_e2e.ps1')
                or plan['host_max_seconds'] != (10800 if plan.get('execution_profile') in (RETAINED_GLM_EXECUTION_PROFILE, REPAIRED_GLM_EXECUTION_PROFILE) else HOST_SECONDS)):
            raise RuntimeError('prepared host/runner drift; prepare a fresh identity')
        binding = execution_binding(repo, out, plan)
        if any((out / name).exists() for name in ('admission.json', 'jobs', 'run-result.json')):
            raise RuntimeError('identity already admitted; replay refused')
    worker_python_args = [str(python), '-B']
    if binding.get('execution_profile') in EXECUTION_PROFILE_FILES:
        cache_prefix = out / 'private-source-pycache'
        if cache_prefix.exists() or cache_prefix.is_symlink():
            raise RuntimeError('execution profile bytecode cache prefix is not fresh')
        worker_python_args += ['-X', 'pycache_prefix=' + str(cache_prefix)]
    unit = unit_name(identity)
    record = {'identity': identity, 'unit': unit, 'uid': user.pw_uid,
        'host_sha256': digest(__file__), 'fixture': fixture, 'restart': 'no',
        'evidence_relative': evidence_relative,
        'plan_sha256': None if fixture else digest(out / 'plan.json'),
        'host_max_seconds': 60 if fixture else plan['host_max_seconds'],
        'admitted_at_ms': int(time.time() * 1000), **binding}
    # Reservation survives lost systemd-run acknowledgment. No automatic rerun.
    write_durable(out / 'host-admission.json', record, exclusive=True)
    command = ['systemd-run', '--quiet', '--unit=' + unit, '--service-type=exec',
        '--uid=' + run_user, '--gid=' + str(user.pw_gid),
        '--property=Restart=no', '--property=RuntimeMaxSec=' + str(record['host_max_seconds']),
        '--property=TimeoutStopSec=700', '--property=KillMode=control-group',
        '--property=NoNewPrivileges=yes', '--working-directory=' + str(repo),
        '--property=StandardOutput=append:' + str(out / 'host-console.log'),
        '--property=StandardError=append:' + str(out / 'host-stderr.log'),
        '--setenv=DOCKER_CONFIG=' + str(out / 'docker-public-config'),
        '--setenv=COLUMNS=160', '--setenv=LINES=40',
        '--', *worker_python_args, str(Path(__file__).resolve()), '--worker',
        '--identity=' + identity, '--repo=' + str(repo), '--evidence-relative=' + evidence_relative]
    if fixture:
        command.append('--local-fixture')
    result = subprocess.run(command, capture_output=True, timeout=30)
    write_durable(out / 'host-launch-result.json', {'unit': unit,
        'systemd_run_exit': result.returncode, 'accepted': result.returncode == 0,
        'observed_at_ms': int(time.time() * 1000)})
    if result.returncode:
        raise RuntimeError('system manager refused launch; admission retained, no retry')
    return record


def worker(repo, identity, *, fixture=False, evidence_relative='target'):
    pattern = r'host-lifecycle-local-[a-z0-9-]{1,48}' if fixture else r'tb[0-9]{2,3}-autonomous-e2e-[a-z0-9-]{1,60}'
    if not re.fullmatch(pattern, identity):
        raise ValueError('invalid worker identity')
    out = run_directory(repo, identity, evidence_relative, must_exist=True)
    if fixture:
        admission = json.loads((out / 'host-admission.json').read_text())
        if (not admission['fixture'] or admission['uid'] != os.getuid()
                or admission['unit'] != unit_name(identity)
                or ('/' + admission['unit']) not in Path('/proc/self/cgroup').read_text()):
            raise RuntimeError('fixture is not owned by the system manager')
    else:
        require_managed_host(out, repo=repo)
    write_durable(out / 'host-started.json', {'identity': identity,
        'pid': os.getpid(), 'ppid': os.getppid(), 'uid': os.getuid(),
        'cgroup': Path('/proc/self/cgroup').read_text().strip(),
        'started_at_ms': int(time.time() * 1000)}, exclusive=True)
    code = 1
    error_type = None
    try:
        if fixture:
            for index in range(40):
                write_durable(out / 'fixture-current.json', {'index': index,
                    'at_ms': int(time.time() * 1000), 'supplier_calls': 0})
                time.sleep(.5)
            code = 0
        else:
            # Recheck after startup evidence, immediately before invoking the
            # same runner whose plan selects the frozen execution profile.
            require_managed_host(out, repo=repo)
            python_args = [sys.executable, '-B']
            plan = json.loads((out / 'plan.json').read_text())
            if plan.get('execution_profile') in EXECUTION_PROFILE_FILES:
                cache_prefix = out / 'private-source-pycache'
                if cache_prefix.exists() or cache_prefix.is_symlink():
                    raise RuntimeError('execution profile bytecode cache prefix is not fresh')
                # -B prevents writes; a fresh explicit prefix prevents Python
                # from reading same-size/timestamp cached controller bytecode.
                python_args += ['-X', 'pycache_prefix=' + str(cache_prefix)]
            code = subprocess.call([*python_args,
                str(repo / 'scripts/terminal_bench_pilot/run_autonomous_e2e.py'),
                '--execute', '--identity=' + identity, '--evidence-relative=' + evidence_relative], cwd=repo)
    except Exception as failure:
        error_type = type(failure).__name__
    finally:
        write_durable(out / 'host-exit.json', {'identity': identity, 'exit_code': code,
            'error_type': error_type, 'finished_at_ms': int(time.time() * 1000),
            'official_grade_source': 'original Harbor trial result; host exit is not a grade'})
        write_durable(out / 'exit-code.txt', code)
    return code


def wait_for_host(repo, record):
    """Keep the WSL client alive until this one service has actually ended.

    WSL can shut down despite a running systemd service. On Windows this
    waiter must itself belong to Task Scheduler, not a Codex subprocess.
    """
    out = run_directory(repo, record['identity'], record.get('evidence_relative','target'),must_exist=True)
    deadline = time.monotonic() + record['host_max_seconds'] + 730
    while time.monotonic() < deadline:
        exit_path = out / 'host-exit.json'
        if exit_path.exists():
            result = json.loads(exit_path.read_text())
            if result['identity'] != record['identity']:
                raise RuntimeError('host exit identity drift')
            return result['exit_code']
        state = subprocess.run(['systemctl', 'show', record['unit'],
            '--property=ActiveState', '--property=LoadState'],
            capture_output=True, text=True, timeout=10)
        if (state.returncode or 'ActiveState=failed' in state.stdout
                or 'ActiveState=inactive' in state.stdout or 'LoadState=not-found' in state.stdout):
            write_durable(out / 'host-wait-result.json', {'identity': record['identity'],
                'status': 'ended_without_host_exit', 'requires_review': True,
                'observed_at_ms': int(time.time() * 1000)})
            return 2
        time.sleep(1)
    write_durable(out / 'host-wait-result.json', {'identity': record['identity'],
        'status': 'host_wait_deadline', 'requires_review': True})
    return 2


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--identity', required=True)
    parser.add_argument('--repo', type=Path, default=Path(__file__).resolve().parents[2])
    parser.add_argument('--run-user', default='ye_luo')
    parser.add_argument('--python', default='/home/ye_luo/.venvs/harbor-0.23.0/bin/python')
    parser.add_argument('--local-fixture', action='store_true')
    parser.add_argument('--worker', action='store_true')
    parser.add_argument('--wait', action='store_true')
    parser.add_argument('--evidence-relative', default='target')
    args = parser.parse_args()
    if args.worker:
        return worker(args.repo.resolve(), args.identity, fixture=args.local_fixture,evidence_relative=args.evidence_relative)
    record = launch(args.repo, args.identity, run_user=args.run_user,
        python=args.python, fixture=args.local_fixture,evidence_relative=args.evidence_relative)
    print(json.dumps(record), flush=True)
    return wait_for_host(args.repo, record) if args.wait else 0


if __name__ == '__main__':
    sys.exit(main())
