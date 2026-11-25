"""Fresh original-task Harbor trial: no external probes or failure coaching.

Preparation is supplier-free and works on Windows. Execution requires the
existing Linux Harbor/Docker runtime. Official collection and separate grading
are delegated unchanged to Harbor after one ordinary autonomous agent run.
"""
from __future__ import annotations
import argparse
import datetime
import hashlib
import importlib.util
import json
import math
import os
from pathlib import Path
from pathlib import PurePosixPath
import re
import shutil
import subprocess
import sys
import time

# Keep direct CLI preparation and the managed worker on the same package
# import path. It is repository-owned, never taken from a task payload.
sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from terminal_bench_pilot.evidence_paths import owned_directory, run_directory


TASK_IMAGE = 'harborframework/terminal-bench:live-database-cutover-environment-5997c5b486ffe2b0'
TASK_IMAGE_SHA = 'sha256:dbd2997e95d6bdde237f94cefb8cdc45ef5c7bbd44ecde02052a6dffcde14054'
VERIFIER_IMAGE = 'harborframework/terminal-bench:live-database-cutover-verifier-414377563ab8198b'
VERIFIER_IMAGE_SHA = 'sha256:ef8c2eb446624c3e8a37f8487771b5b6dbe853e4b42cac856ef1f518b3a214ac'
IDENTITY = 'tb69-autonomous-e2e-optimized-400-20261003'
PROTOCOL = 'TB69_AUTONOMOUS_E2E_OPTIMIZED_400_20261003'
IDENTITY_PATTERN = r'tb[0-9]{2,3}-autonomous-e2e-[a-z0-9-]{1,60}'
BINARY_RELATIVE = 'target-debian12-agent-task-isolation-20261003/x86_64-unknown-linux-gnu/debug/agent-tui'
NEXT_EXECUTION_PROFILE = 'next-long-6.1-sol-high-default-v1'
LUNA_EXECUTION_PROFILE = 'next-long-luna-high-priority-v1'
BOUNDED_EXECUTION_PROFILE = 'bounded-long-luna-high-priority-v1'
TERRA_EXECUTION_PROFILE = 'bounded-long-terra-high-priority-v1'
TERRA_MEDIUM_EXECUTION_PROFILE = 'bounded-long-terra-medium-priority-v1'
MAGPIE_GLM_EXECUTION_PROFILE = 'bounded-long-magpie-glm53flash-low-default-v1'
MAGPIE_GLM_MAX_EXECUTION_PROFILE = 'bounded-long-magpie-glm53flash-max-default-v3'
RETAINED_GLM_EXECUTION_PROFILE = 'bounded-retained-magpie-glm53flash-max-v1'
REPAIRED_GLM_EXECUTION_PROFILE = 'bounded-repaired-magpie-glm53flash-max-v1'
AUTONOMOUS_EXECUTION_PROFILES = frozenset((BOUNDED_EXECUTION_PROFILE, TERRA_EXECUTION_PROFILE, TERRA_MEDIUM_EXECUTION_PROFILE, MAGPIE_GLM_EXECUTION_PROFILE, MAGPIE_GLM_MAX_EXECUTION_PROFILE, RETAINED_GLM_EXECUTION_PROFILE, REPAIRED_GLM_EXECUTION_PROFILE))
EXECUTION_PROFILE_FILES = {
    NEXT_EXECUTION_PROFILE: 'next_long_profile.py',
    LUNA_EXECUTION_PROFILE: 'luna_long_profile.py',
    BOUNDED_EXECUTION_PROFILE: 'bounded_long_profile.py',
    TERRA_EXECUTION_PROFILE: 'terra_long_profile.py',
    TERRA_MEDIUM_EXECUTION_PROFILE: 'terra_medium_profile.py',
    MAGPIE_GLM_EXECUTION_PROFILE: 'magpie_glm_profile.py',
    MAGPIE_GLM_MAX_EXECUTION_PROFILE: 'magpie_glm_max_profile.py',
    RETAINED_GLM_EXECUTION_PROFILE: 'magpie_glm_continuation_profile.py',
    REPAIRED_GLM_EXECUTION_PROFILE: 'magpie_glm_repaired_profile.py',
}
PROFILE_CONTROLLER_FILES = (
    '__init__.py', 'harbor_agent.py', 'credential_relay.py', 'outcome.py', 'passive_observer.py',
    'independent_host.py', 'cached_original_environment.py', 'network_reservation.py',
    'evidence_paths.py', 'quota_suspension.py', 'next_long_profile.py')
CACHED_IMAGE_REFS = {
    'main':'harborframework/terminal-bench@'+TASK_IMAGE_SHA,
    'mysql-db':'live-database-cutover__eqxhqxg__env-mysql-db@sha256:d891e369a21f2c0f54ecaea012123bc8dfdad77ea20b7fce1aee6c708f608bde',
    'postgres-db':'live-database-cutover__eqxhqxg__env-postgres-db@sha256:0cdda6e57d8d7b81973e00264b06b38fe3234b7c0f3cb3f0389f691891ce4e7a',
    'customer':'live-database-cutover__eqxhqxg__env-customer@sha256:1b727c68e903401912f6d3d0abdda91acea53c83d5726c74af8777dfaaa40d2a',
    'redis':'redis@sha256:858f009f9709ce576febc734aa78b8f6d624b82571f9ddb6bda4377c833b3499',
}


def cached_compose_text():
    lines=['services:']
    for service,image in CACHED_IMAGE_REFS.items():
        lines.append('  '+service+':')
        if service!='redis': lines.append('    build: !reset null')
        lines.extend(('    image: '+image,'    pull_policy: never'))
    return '\n'.join(lines)+'\n'


def binary_path(repo, relative):
    """Portable explicit build selection; never redirect a prepared identity."""
    if not isinstance(relative, str) or len(relative) > 240 or '\\' in relative:
        raise ValueError('binary must be a bounded repository-relative POSIX path')
    path = PurePosixPath(relative)
    if path.is_absolute() or '..' in path.parts or not path.parts or ':' in path.parts[0] or path.name != 'agent-tui':
        raise ValueError('binary path escaped the workspace or is not agent-tui')
    root = repo.resolve()
    binary = root / path
    if binary.is_symlink() or not binary.resolve(strict=True).is_relative_to(root):
        raise ValueError('linked/outside binary refused')
    return binary.resolve(strict=True)


def request_budget_policy(*, context_window, requested_output_tokens,
                          reported_output_limit, reported_total_limit, input_margin_percent):
    """Pure, model-independent request limits for an explicitly chosen plan.

    Output includes reasoning. This constructs declarations, never raises an
    active limit, retries inference or changes the lifetime token allowance.
    The input calculation matches Native's budgeted_context_window.
    """
    values=(context_window, requested_output_tokens, reported_output_limit,
            reported_total_limit, input_margin_percent)
    if any(type(value) is not int for value in values):
        raise ValueError('request budget values must be integers')
    if not (1024 <= context_window <= 2**64-1
            and 1 <= requested_output_tokens <= min(2**32-1, context_window-1)
            and requested_output_tokens <= reported_output_limit <= reported_total_limit <= 2**64-1
            and 0 <= input_margin_percent <= 50):
        raise ValueError('invalid request output/context/usage budget bounds')
    input_budget=(context_window-requested_output_tokens)*(100-input_margin_percent)//100
    if input_budget <= 0:
        raise ValueError('request budget leaves no usable input headroom')
    return dict(context_window=context_window,
        per_request_requested_output_tokens=requested_output_tokens,
        per_request_output_usage_limit=reported_output_limit,
        per_request_reported_total_limit=reported_total_limit,
        input_budget_margin_percent=input_margin_percent,
        send_budget_window=requested_output_tokens+input_budget,
        estimated_input_budget=input_budget)


def request_budget_from_plan(plan):
    try:
        budget=request_budget_policy(context_window=plan['context_window'],
            requested_output_tokens=plan['per_request_requested_output_tokens'],
            reported_output_limit=plan['per_request_output_usage_limit'],
            reported_total_limit=plan['per_request_reported_total_limit'],
            input_margin_percent=plan['input_budget_margin_percent'])
    except KeyError:
        raise ValueError('request budget declaration is incomplete') from None
    if any(type(plan.get(key)) is not type(value) or plan.get(key)!=value for key,value in budget.items()):
        raise ValueError('derived request budget metadata differs from declared limits')
    if (type(plan.get('output_cap')) is not int
            or plan['output_cap'] < budget['per_request_output_usage_limit']):
        raise ValueError('request output reservation exceeds the lifetime output budget')
    return budget


def fixed_policy():
    attempt_budget = 460
    decision_budget = 400
    return {'protocol':PROTOCOL,'model':'gpt-6-luna','api_protocol':'responses','reasoning_effort':'max',
        'max_decisions':decision_budget,'max_attempts':attempt_budget,'input_cap':16000000,'output_cap':3276800,
        'max_output_limit_regenerations':8,
        **request_budget_policy(context_window=65536,requested_output_tokens=16384,
            reported_output_limit=24576,reported_total_limit=65536,input_margin_percent=30),
        'reported_usage_policy':'aggregate_budget','max_request_body_bytes':9*1024*1024,
        'retry_requires_reported_usage':False,'buffered_inference_only':True,
        'max_retryable_stream_retries':attempt_budget-decision_budget,'max_stream_retries_per_request':10,
        'max_consecutive_unknown_attempts':11,'retry_headroom_requests':1,
        'stream_retry_base_delay_seconds':2,
        'transient_stream_error_policy':'bounded_request_retry_cooldown_v7',
        'retry_record_required_before_reissue':True,'unknown_usage_reservations_retained':True,
        'responses_function_strict':False,'agent_wall_seconds':28800,
        'maintenance_calls':0,'external_application_probe':False,'external_failure_feedback':False,
        'sse_storage_policy':'response_envelope',
        'human_candidate_installed':False,'restore_prior_task':False,
        'original_verifier_only_after_agent_exit':True,'official_original_package':True,
        'host_max_seconds':32400,'host_restart':'no','windows_host_owner':'TaskScheduler',
        'attempt_ledger_before_forward':True,'ledger_recovery_is_evidence_only':True,
        'task_image_id':TASK_IMAGE_SHA,'verifier_image_id':VERIFIER_IMAGE_SHA,
        'input_reference_milli_usd_per_million':400,'cached_input_reference_milli_usd_per_million':40,
        'output_reference_milli_usd_per_million':2000,
        'pricing_basis':'user_supplied_reference_not_plus_invoice',
        'cached_original_environment':True,'local_cached_service_images':CACHED_IMAGE_REFS.copy(),
        'preserve_agent_environment':True,'agent_environment_stop_policy':'harbor_keep_containers',
        'require_relay_retry_authorization':True,'relay_serial_admission':True,
        'relay_buffers_complete_response':True,'relay_upstream_idle_seconds':180,
        'relay_upstream_total_seconds':1800,'native_request_timeout_seconds':1860,
        'runtime_workspace_mode':'original_app_in_fresh_harbor_trial',
        'task_workspace_binding_opt_in':False,
        'original_collect_path_preserved':'/app/api',
        'quality_scope':'paging_context_pressure_gc_range_exposure_decision_recovery',
        'task_isolation_acceptance':'separate_zero_supplier_behavior_validation'}


def gateway_policy(profile='cli-proxy-api'):
    """Host-selected route; native model, prompts, grants and budgets stay fixed."""
    if profile == 'cli-proxy-api':
        return {}
    if profile == 'magpie':
        return {'gateway_profile':'magpie',
            'gateway_upstream':'http://127.0.0.1:3425/v1',
            'gateway_upstream_model':'codex/gpt-6-luna'}
    raise ValueError('unsupported fixed gateway profile')


def quota_policy(config_path=None, account_fingerprint=None, *, prepared=None):
    """Explicit host opt-in; secret material never enters a frozen plan."""
    from terminal_bench_pilot.quota_suspension import prepare_quota_probe
    if prepared is not None:
        if not isinstance(prepared,dict) or set(prepared) != {'schema','config_path','config_sha256','account_fingerprint'}:
            raise ValueError('invalid prepared quota observation source')
        checked = prepare_quota_probe(prepared['config_path'], prepared['account_fingerprint'])
        if checked['schema'] != prepared.get('schema') or checked['config_sha256'] != prepared.get('config_sha256'):
            raise ValueError('prepared quota observation source drift')
        probe = dict(prepared)
    elif config_path is None and account_fingerprint is None:
        return {}
    else:
        if config_path is None or account_fingerprint is None:
            raise ValueError('quota suspension needs both management config and account fingerprint')
        probe = prepare_quota_probe(str(config_path), account_fingerprint)
    return dict(quota_suspension_enabled=True, quota_probe=probe, quota_max_resumes=8)


def service_tier_policy(tier):
    if tier is None:
        return {}
    if tier not in ('default', 'fast', 'priority'):
        raise ValueError('service tier must be default, fast, or priority')
    return {'service_tier': tier}


def execution_controller_files(plan):
    """Only host-owned registry entries select executable controller files."""
    name = plan.get('execution_profile')
    if name not in EXECUTION_PROFILE_FILES:
        raise ValueError('unsupported execution profile; no provider admitted')
    extra = ('retained_original_environment.py',) if name == RETAINED_GLM_EXECUTION_PROFILE else ()
    if name == REPAIRED_GLM_EXECUTION_PROFILE:
        extra = ('retained_original_environment.py', 'repaired_retained_environment.py')
    return PROFILE_CONTROLLER_FILES[:-1]+extra+(EXECUTION_PROFILE_FILES[name],)


def _profile_controller_sources(plan, out=None):
    """New-profile execution uses verified current sources, not a sys.path claim."""
    hashes = plan.get('controller_sha256')
    files = execution_controller_files(plan)
    if not isinstance(hashes, dict) or set(hashes) != set(files):
        raise RuntimeError('execution profile controller inventory drift; no provider admitted')
    current_root = Path(__file__).parent
    for name in files:
        current = current_root/name
        expected = hashes[name]
        if (not isinstance(expected, str) or re.fullmatch(r'[0-9a-f]{64}', expected) is None
                or current.is_symlink() or not current.is_file() or digest(current) != expected):
            raise RuntimeError('current execution controller source drift: '+name+'; no provider admitted')
        if out is not None:
            frozen = out/'controller/terminal_bench_pilot'/name
            if frozen.is_symlink() or not frozen.is_file() or digest(frozen) != expected:
                raise RuntimeError('frozen execution controller source drift: '+name+'; no provider admitted')
    if plan.get('runner_sha256') != digest(Path(__file__)):
        raise RuntimeError('execution profile runner source drift; no provider admitted')


def _profile_module_origins(plan):
    root = Path(__file__).parent
    package = sys.modules.get('terminal_bench_pilot')
    if package is not None:
        paths = getattr(package, '__path__', ())
        if len(paths) != 1 or Path(paths[0]).resolve() != root.resolve():
            raise RuntimeError('execution controller package path drift; no provider admitted')
    expected = {'terminal_bench_pilot': root/'__init__.py',
        **{'terminal_bench_pilot.'+name[:-3]: root/name
           for name in execution_controller_files(plan) if name != '__init__.py'},
        'terminal_bench_pilot.run_autonomous_e2e': Path(__file__)}
    for name, path in expected.items():
        module = sys.modules.get(name)
        if module is not None and (
                not isinstance(getattr(module, '__file__', None), str)
                or Path(module.__file__).resolve() != path.resolve()):
            raise RuntimeError('execution controller module origin drift: '+name+'; no provider admitted')


def _require_profile_source_isolation(out):
    """-B alone reads existing pyc files: the managed worker also needs -X."""
    raw_prefix = out/'private-source-pycache'
    prefix = raw_prefix.resolve()
    configured = sys._xoptions.get('pycache_prefix')
    if (not isinstance(configured, str) or Path(configured).resolve() != prefix
            or not isinstance(sys.pycache_prefix, str) or Path(sys.pycache_prefix).resolve() != prefix
            or not sys.flags.dont_write_bytecode or raw_prefix.exists() or raw_prefix.is_symlink()):
        raise RuntimeError('new-profile source-only Python isolation required; no provider admitted')


def _recheck_profile_execution(plan, out, *, import_controllers=False):
    if 'execution_profile' not in plan:
        return
    _require_profile_source_isolation(out)
    _execution_profile(plan, out)
    if import_controllers:
        for name in execution_controller_files(plan):
            module = 'terminal_bench_pilot' if name == '__init__.py' else 'terminal_bench_pilot.'+name[:-3]
            importlib.import_module(module)
    _profile_controller_sources(plan, out)
    _profile_module_origins(plan)


def _execution_profile(plan, out=None):
    """Resolve an explicit frozen profile; absent fields retain legacy policy.

    A profile label or a copied controller is not sufficient: both the current
    implementation and the frozen bytes must match the prepared hash before
    any execution builder can select the new route.
    """
    hashes = plan.get('controller_sha256') or {}
    if ('native_autonomous_execution' in plan
            and (plan.get('execution_profile') not in AUTONOMOUS_EXECUTION_PROFILES
                 or plan['native_autonomous_execution'] is not True)):
        raise ValueError('native autonomous execution requires its explicitly bound profile')
    if plan.get('execution_profile') in AUTONOMOUS_EXECUTION_PROFILES and plan.get('native_autonomous_execution') is not True:
        raise ValueError('bounded execution profile cannot drop native autonomous execution')
    if ('cumulative_budget_feedback' in plan
            and (type(plan['cumulative_budget_feedback']) is not bool
                 or (plan['cumulative_budget_feedback'] and plan.get('native_autonomous_execution') is not True))):
        raise ValueError('cumulative budget feedback requires an explicitly bound Native profile')
    if 'execution_profile' not in plan:
        if 'execution_profile_sha256' in plan or any(name in hashes for name in EXECUTION_PROFILE_FILES.values()):
            raise RuntimeError('orphaned execution profile hash/controller; no provider admitted')
        return None
    if plan['execution_profile'] not in EXECUTION_PROFILE_FILES:
        raise ValueError('unsupported execution profile; no provider admitted')
    filename = EXECUTION_PROFILE_FILES[plan['execution_profile']]
    current = Path(__file__).with_name(filename)
    expected = plan.get('execution_profile_sha256')
    if (not isinstance(expected, str) or re.fullmatch(r'[0-9a-f]{64}', expected) is None
            or current.is_symlink() or not current.is_file()
            or digest(current) != expected or hashes.get(filename) != expected):
        raise RuntimeError('current execution profile hash drift; no provider admitted')
    if out is not None:
        frozen = out/'controller/terminal_bench_pilot'/filename
        if frozen.is_symlink() or not frozen.is_file() or digest(frozen) != expected:
            raise RuntimeError('frozen execution profile hash drift; no provider admitted')
    _profile_controller_sources(plan, out)
    _profile_module_origins(plan)
    # Validate disk bytes before importing a new executable profile. An
    # already-cached module must also originate at the expected current path.
    selected_profile = importlib.import_module('terminal_bench_pilot.'+filename[:-3])
    if Path(selected_profile.__file__).resolve() != current.resolve():
        raise RuntimeError('execution profile module origin drift; no provider admitted')
    _profile_module_origins(plan)
    return selected_profile


def relay_options(plan, out, gateway):
    profile = _execution_profile(plan, out)
    if profile is not None:
        return profile.relay_options(plan, out, gateway)
    return _legacy_relay_options(plan, out, gateway)


def _legacy_relay_options(plan, out, gateway):
    """Trusted host wiring, used only after the prepared plan passes preflight."""
    budget=request_budget_from_plan(plan)
    return dict(upstream=plan.get('gateway_upstream','http://127.0.0.1:8317/v1'),
        upstream_model=plan.get('gateway_upstream_model'),credential='',model='gpt-6-luna',bind=gateway,
        required_service_tier=service_tier_policy(plan.get('service_tier')).get('service_tier'),
        allow_unauthenticated_loopback=True,api_protocol='responses',api_safe_tool_names=True,standard_cyber_safeguards=True,
        single_file_edit_patch=True,discard_unrequested_encrypted_reasoning=True,max_sse_line_bytes=2097152,
        sse_storage_policy=plan['sse_storage_policy'],
        quota_suspension=plan.get('quota_suspension_enabled',False),
        quota_account_fingerprint=(plan.get('quota_probe') or {}).get('account_fingerprint'),
        max_requests=plan['max_attempts'],max_output_tokens=budget['per_request_requested_output_tokens'],
        max_input_tokens_total=plan['input_cap'],max_output_tokens_total=plan['output_cap'],
        max_reported_output_tokens_per_request=budget['per_request_output_usage_limit'],
        max_reported_total_tokens_per_request=budget['per_request_reported_total_limit'],
        reported_usage_policy=plan['reported_usage_policy'],max_body_bytes=plan['max_request_body_bytes'],
        upstream_timeout_secs=plan['relay_upstream_idle_seconds'],
        upstream_total_timeout_secs=plan['relay_upstream_total_seconds'],
        require_retry_authorization=True,max_retryable_408_retries=0,
        max_retryable_stream_retries=plan['max_retryable_stream_retries'],buffered_inference_only=True,
        max_stream_retries_per_request=plan['max_stream_retries_per_request'],
        max_output_limit_regenerations=plan.get('max_output_limit_regenerations',0),
        max_consecutive_unknown_attempts=plan['max_consecutive_unknown_attempts'],
        retry_headroom_requests=plan['retry_headroom_requests'],
        stream_retry_base_delay_seconds=plan['stream_retry_base_delay_seconds'],
        retry_record_path=out/'provider-retry-evidence.jsonl',
        attempt_ledger_path=out/'provider-attempt-ledger.jsonl',ledger_identity=out.name,
        input_price_milli_usd_per_million=plan['input_reference_milli_usd_per_million'],
        cached_input_price_milli_usd_per_million=plan['cached_input_reference_milli_usd_per_million'],
        output_price_milli_usd_per_million=plan['output_reference_milli_usd_per_million'])


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def _closed_parent_accounting(repo, parent_identity):
    if not isinstance(parent_identity, str) or not re.fullmatch(IDENTITY_PATTERN, parent_identity):
        raise ValueError('invalid continuation parent identity')
    parent = repo / 'target' / parent_identity
    if parent.is_symlink() or not parent.is_dir():
        raise RuntimeError('continuation parent is missing or linked')
    plan = json.loads((parent/'plan.json').read_text(encoding='utf-8'))
    receipt = json.loads((parent/'provider-receipt.json').read_text(encoding='utf-8'))
    if plan.get('identity') != parent_identity:
        raise RuntimeError('continuation parent identity differs')
    if not receipt.get('relay_closed') or receipt.get('active_calls_after_close') != 0:
        raise RuntimeError('parent provider has not closed')
    from terminal_bench_pilot.credential_relay import inspect_attempt_ledger
    ledger = inspect_attempt_ledger(parent/'provider-attempt-ledger.jsonl')
    if (ledger['ledger_error'] or not ledger['attempt_count_complete']
            or ledger['attempts_admitted'] != len(receipt['attempts'])
            or type(receipt.get('retryable_stream_retries_used')) is not int
            or ledger['stream_retry_reissues'] != receipt['retryable_stream_retries_used']
            or any(ledger[k] != receipt.get(k, 0) for k in (
                'input_tokens_committed', 'output_tokens_committed', 'cached_input_tokens_committed',
                'input_tokens_reserved', 'output_tokens_reserved'))):
        raise RuntimeError('parent durable accounting differs or is incomplete')
    return parent, plan, receipt, ledger


def _prior_stream_retry_reissues(repo, parent_identity, accounting):
    # Follow exact recorded links, not a caller's aggregate claim. Missing old
    # receipts/ledgers prevent new admission; they never become zero usage.
    seen, used = set(), 0
    while True:
        if parent_identity in seen or len(seen) >= 64:
            raise RuntimeError('continuation accounting ancestry is cyclic or too deep')
        seen.add(parent_identity)
        parent, plan, _receipt, ledger = accounting
        used += ledger['stream_retry_reissues']
        links = {value for key in ('continuation_parent', 'runtime_parent')
            if (value := plan.get(key)) is not None}
        if not links:
            return used
        if len(links) != 1:
            raise RuntimeError('continuation accounting ancestry differs')
        parent_identity = links.pop()
        accounting = _closed_parent_accounting(repo, parent_identity)
        ancestor = accounting[0]
        if (plan.get('parent_plan_sha256') != digest(ancestor/'plan.json')
                or plan.get('parent_receipt_sha256') != digest(ancestor/'provider-receipt.json')):
            raise RuntimeError('continuation accounting ancestor hash differs')


def continuation_policy(repo, parent_identity):
    """Fresh candidate continuation debits all prior known and unknown use."""
    accounting = _closed_parent_accounting(repo, parent_identity)
    parent, plan, receipt, _ledger = accounting
    prior_retry_reissues = _prior_stream_retry_reissues(repo, parent_identity, accounting)
    trials = list((parent/'jobs'/parent_identity).glob('live-database-cutover__*/result.json'))
    if len(trials) != 1:
        raise RuntimeError('one complete parent trial is required')
    result = json.loads(trials[0].read_text(encoding='utf-8'))
    interval = result['agent_execution']
    spent = math.ceil((datetime.datetime.fromisoformat(interval['finished_at'])
                      - datetime.datetime.fromisoformat(interval['started_at'])).total_seconds())
    events = trials[0].parent/'agent/context-agent/events.jsonl'
    decisions = sum(json.loads(line).get('event',{}).get('type') == 'model_started'
                    for line in events.read_text(encoding='utf-8').splitlines())
    debit_input = receipt['input_tokens_committed'] + receipt['input_tokens_reserved']
    debit_output = receipt['output_tokens_committed'] + receipt['output_tokens_reserved']
    values = {'max_decisions':plan['max_decisions']-decisions,
              'max_attempts':plan['max_attempts']-len(receipt['attempts']),
              'input_cap':plan['input_cap']-debit_input,
              'output_cap':plan['output_cap']-debit_output,
              'agent_wall_seconds':plan['agent_wall_seconds']-spent,
              'max_retryable_stream_retries':min(
                    plan['max_retryable_stream_retries'] - receipt['retryable_stream_retries_used'],
                    max(0, fixed_policy()['max_retryable_stream_retries'] - prior_retry_reissues))}
    if any(type(v) is not int or v <= 0 for k,v in values.items() if k!='max_retryable_stream_retries'):
        raise RuntimeError('continuation has no remaining original budget')
    if not 0 <= values['max_retryable_stream_retries'] <= fixed_policy()['max_retryable_stream_retries']:
        raise RuntimeError('invalid remaining retry allowance')
    return values | {'continuation_parent':parent_identity,
        'parent_plan_sha256':digest(parent/'plan.json'),
        'parent_receipt_sha256':digest(parent/'provider-receipt.json'),
        'parent_accounting_debit':{'decisions':decisions,'local_attempts':len(receipt['attempts']),
            'input_including_unknown':debit_input,'output_including_unknown':debit_output,
            'unknown_input_retained':receipt['input_tokens_reserved'],
            'unknown_output_retained':receipt['output_tokens_reserved'],
            'all_prior_stream_retry_reissues':prior_retry_reissues,
            'agent_execution_seconds_debited':spent},
        'prior_agent_candidate_restored':True,'original_runtime_resumed':False,
        'original_database_or_process_state_resumed':False,
        'preserve_continuation_environment':True}


def expected_policy(repo, plan):
    user_input = simulated_reply_policy(plan)
    execution_profile = _execution_profile(plan)
    if execution_profile is not None:
        execution_profile.validate_policy(plan)
        return {**execution_profile.policy(), **user_input,
            'execution_profile': plan['execution_profile'],
            'execution_profile_sha256': plan['execution_profile_sha256']}
    value = fixed_policy()
    value.update(service_tier_policy(plan.get('service_tier')))
    profile = plan.get('gateway_profile', 'cli-proxy-api')
    if profile == 'cli-proxy-api' and any(
            key in plan for key in ('gateway_upstream', 'gateway_upstream_model')):
        raise ValueError('route fields require an explicit supported gateway profile')
    if profile != 'cli-proxy-api' and (plan.get('continuation_parent') or plan.get('runtime_parent')):
        raise ValueError('gateway selection requires a fresh non-continuation window')
    value.update(gateway_policy(profile))
    if plan.get('quota_suspension_enabled'):
        if profile != 'cli-proxy-api' or plan.get('continuation_parent') or plan.get('runtime_parent'):
            raise ValueError('quota suspension requires a fresh live original-route trial')
        from terminal_bench_pilot import quota_suspension
        if digest(Path(quota_suspension.__file__)) != plan['controller_sha256'].get('quota_suspension.py'):
            raise RuntimeError('quota controller source differs from the frozen executable')
        value.update(quota_policy(prepared=plan['quota_probe']))
    elif any(key in plan for key in ('quota_probe','quota_max_resumes')):
        raise ValueError('quota policy requires explicit suspension opt-in')
    if plan.get('continuation_parent'):
        value.update(continuation_policy(repo,plan['continuation_parent']))
    if plan.get('runtime_parent'):
        value.update(runtime_continuation_policy(repo,plan['runtime_parent']))
    if plan.get('continuation_observations_sha256'):
        value.update(external_failure_feedback=True,
                     quality_scope='same_task_with_public_historical_observations')
    return value


def read_simulated_replies(path):
    """Bounded user-delegated input data, never Core grants or judge feedback."""
    path = Path(path)
    if path.is_symlink() or not path.is_file() or path.stat().st_size > 256*1024:
        raise ValueError('simulated user replies require a bounded ordinary file')
    with path.open('rb') as stream:
        raw = stream.read(256*1024+1)
    if len(raw)>256*1024:
        raise ValueError('simulated user replies exceed the read cap')
    try:
        document = json.loads(raw.decode('utf-8'))
    except (ValueError, UnicodeError):
        raise ValueError('invalid simulated user reply document') from None
    if (not isinstance(document,dict) or set(document)!= {'schema','origin','replies'}
            or document['schema']!='delegated-user-replies.v1' or document['origin']!='user_delegated_simulation'
            or not isinstance(document['replies'],list) or not 1<=len(document['replies'])<=8
            or any(not isinstance(text,str) or not text.strip() or len(text.encode('utf-8'))>64*1024 for text in document['replies'])
            or sum(len(text.encode('utf-8')) for text in document['replies'])>256*1024):
        raise ValueError('simulated user reply schema/origin/size is invalid')
    return raw, document


def simulated_reply_policy(plan, out=None):
    metadata = plan.get('simulated_user_replies')
    if metadata is None:
        if 'user_input_simulation' in plan or (out is not None and (out/'user-replies.json').exists()):
            raise ValueError('orphan simulated user replies; explicit policy required')
        return {}
    if (plan.get('execution_profile') not in AUTONOMOUS_EXECUTION_PROFILES
            or plan.get('native_autonomous_execution') is not True
            or plan.get('user_input_simulation')!='preconfigured_user_delegated'
            or any(key in plan for key in ('runtime_parent','continuation_parent','candidate_bundle'))
            or not isinstance(metadata,dict) or set(metadata)!= {'path','sha256','count'}
            or metadata['path']!='user-replies.json' or not isinstance(metadata['sha256'],str)
            or re.fullmatch('[a-f0-9]{64}',metadata['sha256']) is None
            or type(metadata['count']) is not int or not 1<=metadata['count']<=8):
        raise ValueError('simulated user replies require their explicit fresh bounded policy')
    if out is not None:
        raw, document = read_simulated_replies(out/'user-replies.json')
        if hashlib.sha256(raw).hexdigest()!=metadata['sha256'] or len(document['replies'])!=metadata['count']:
            raise ValueError('simulated user reply bytes/count drift')
    return {'user_input_simulation':'preconfigured_user_delegated','simulated_user_replies':metadata}


def runtime_continuation_policy(repo, parent_identity):
    # Receipt/ledger debits and original allowance are reused, never refunded.
    value=continuation_policy(repo,parent_identity)
    parent=repo/'target'/parent_identity
    trial=next((parent/'jobs'/parent_identity).glob('live-database-cutover__*/result.json')).parent
    rows=[json.loads(line) for line in (trial/'agent/context-agent/events.jsonl').read_text().splitlines()]
    end=next(row for row in reversed(rows) if row.get('kind')=='session_end')
    if not end.get('checkpoint_saved') or not end.get('event_drain_complete') or end.get('task_completed'):
        raise RuntimeError('an ended active task with a complete checkpoint is required')
    checkpoint=trial/'agent/context-agent/state/checkpoints'/end['checkpoint_artifact']
    data=checkpoint.read_bytes().splitlines();header,payload=map(json.loads,data)
    if len(data)!=2 or len(data[1])!=header['payload_bytes'] or hashlib.sha256(data[1]).hexdigest()!=header['checksum']:
        raise RuntimeError('complete source checkpoint integrity differs')
    if payload['current_task_id']!=end['task_id'] or payload['terminal_commit']:
        raise RuntimeError('source task identity or completion differs')
    records=[json.loads(line)['record'] for line in (trial/'agent/context-agent/state/authority/process-effects.jsonl').read_text().splitlines()]
    live={}
    for record in records:
        transition=record['transition']
        if transition['kind']=='spawned':live[transition['pid']]=record
        elif transition['kind']=='exited':live.pop(transition['pid'],None)
    if live:raise RuntimeError('source native effects are not settled; do not replay')
    patch=trial/'artifacts/tmp/agent.patch'
    if not patch.is_file() or patch.is_symlink() or patch.stat().st_size>2*1024*1024:
        raise RuntimeError('bounded original collected API patch required')
    value.pop('continuation_parent')
    value.update(runtime_parent=parent_identity,runtime_restore_requested=True,
        original_runtime_resumed=False,prior_agent_candidate_restored=bool(patch.stat().st_size),
        runtime_workspace_source_required=bool(patch.stat().st_size),
        parent_collected_patch_sha256=digest(patch),
        restore_prior_task=True,
        prior_checkpoint_sha256=digest(checkpoint),expected_task_id=end['task_id'],source_run_id=payload['run_metadata']['run_id'],
        environment_recreated_after_collection=True)
    return value


def build_same_task_workspace_source(original_api, collected_patch, runtime_manifest, destination):
    """Materialize exactly the prior agent's collected patch on pristine source.

    This is source transfer, never an application repair or a verifier replay.
    Git refuses unsafe paths; no hooks are run and the source bundle omits Git
    metadata. Explicit deleted files bind to their original pristine hashes.
    """
    from terminal_bench_pilot.harbor_agent import validate_restored_workspace_source
    runtime=json.loads(runtime_manifest.read_text(encoding='utf-8'))
    if digest(collected_patch)!=runtime.get('source_patch_sha256'):
        raise RuntimeError('collected source patch does not bind to runtime continuation')
    if any(path.is_symlink() for path in original_api.rglob('*')):
        raise RuntimeError('linked pristine API source refused')
    destination.mkdir(exist_ok=False)
    materialized=destination/'files/api'
    shutil.copytree(original_api,materialized,ignore=shutil.ignore_patterns('.git','__pycache__','*.pyc'))
    before={path.relative_to(materialized).as_posix():{'bytes':path.stat().st_size,'sha256':digest(path)}
            for path in materialized.rglob('*') if path.is_file()}
    git_env = os.environ.copy()
    initialized=subprocess.run(['git','init','-q'],cwd=materialized,capture_output=True,env=git_env)
    if initialized.returncode:raise RuntimeError('isolated source repository init failed')
    checked=subprocess.run(['git','-c','core.hooksPath=/dev/null','-c','core.autocrlf=false',
                            'apply','--check','-'],input=collected_patch.read_bytes(),
                           cwd=materialized,capture_output=True,env=git_env)
    if checked.returncode:raise RuntimeError('collected agent patch does not apply to pristine source')
    applied=subprocess.run(['git','-c','core.hooksPath=/dev/null','-c','core.autocrlf=false',
                            'apply','-'],input=collected_patch.read_bytes(),
                           cwd=materialized,capture_output=True,env=git_env)
    if applied.returncode:raise RuntimeError('collected source patch materialization failed')
    if any(path.is_symlink() for path in materialized.rglob('*')):
        raise RuntimeError('linked materialized source refused')
    # Move only our newly initialized metadata outside the transferable tree.
    # No recursive removal of unknown files or parent runtime resources.
    source_git=materialized/'.git';target_git=destination/'materialization-git-metadata'
    boundary=destination.resolve(strict=True)
    if (source_git.is_symlink() or not source_git.resolve(strict=True).is_relative_to(boundary)
            or not target_git.resolve().is_relative_to(boundary)):
        raise RuntimeError('source metadata move escaped its staging directory')
    source_git.rename(target_git)
    files={'api/'+path.relative_to(materialized).as_posix():{'bytes':path.stat().st_size,'sha256':digest(path)}
           for path in materialized.rglob('*') if path.is_file()}
    if any(path.is_symlink() for path in materialized.rglob('*')):
        raise RuntimeError('linked materialized source refused')
    deleted={'api/'+name:record for name,record in before.items() if 'api/'+name not in files}
    value={'schema':'same-task-workspace-source.v1','automatic_replay':False,
           'task_id':runtime['task_id'],'source_run_id':runtime['source_run_id'],
           'runtime_manifest_sha256':digest(runtime_manifest),
           'checkpoint_sha256':digest(runtime_manifest.parent/runtime['checkpoint']),
           'source_patch_sha256':digest(collected_patch),'files':files,'deleted_files':deleted}
    manifest=destination/'manifest.json';manifest.write_text(json.dumps(value,indent=2)+'\n',encoding='utf-8')
    validate_restored_workspace_source(manifest,runtime_manifest)
    return manifest


def executable_config_json(validated):
    """Keep public policy in typed kwargs, outside SDK secret discovery.

    Restoring an AUTH-named env value after serialization is insufficient:
    Harbor also scrubs matching values from artifacts at trial teardown.
    Normal credential serialization stays enabled.
    """
    value=json.loads(validated.model_dump_json(indent=2))
    agents=value.get('agents')
    if not isinstance(agents,list) or len(agents)!=1:
        raise RuntimeError('one autonomous agent configuration is required')
    agent=agents[0]
    if (agent.get('kwargs') or {}).get('strict_retry_gate') is not True:
        raise RuntimeError('strict retry policy must use the typed public kwarg')
    if 'OPENAI_REQUIRE_RELAY_RETRY_AUTHORIZATION' in (agent.get('env') or {}):
        raise RuntimeError('public retry policy must not enter SDK secret env')
    return json.dumps(value,indent=2)+'\n'


class TrialCollectionError(RuntimeError):
    """The exited job's artifacts could not be read without altering them."""


def collect_ended_trials(out, result, summarize):
    """Record a terminal collection failure without guessing an official grade."""
    result['trials']=[]
    failures=[]
    for path in (out/'jobs'/out.name).glob('live-database-cutover__*/result.json'):
        try:
            result['trials'].append(summarize(path.parent))
        except Exception as failure:
            failures.append({'trial':path.parent.name,'error_type':type(failure).__name__})
    if failures:
        result['status']='ended_with_collection_error'
        result['trial_collection_errors']=failures
        result['official_grade']=None
        raise TrialCollectionError('ended trial artifact collection failed; raw evidence retained')
    result['official_grade']=[trial['rewards'] for trial in result['trials']]
    result['status']=(
        'ended_without_trial_result' if not result['trials'] else
        'finished' if all(trial['grading_status']=='GRADED' for trial in result['trials'])
        else 'ended_without_grade')


def verify_source(task, source_lock):
    if any(path.is_symlink() for path in task.rglob('*')):
        raise RuntimeError('linked task input refused')
    for name, expected in source_lock['files'].items():
        path=task/name
        if path.is_symlink() or not path.is_file() or digest(path)!=expected['sha256']:
            raise RuntimeError('original task source drift: '+name)
    actual={p.relative_to(task).as_posix() for p in task.rglob('*') if p.is_file()}
    if actual!=set(source_lock['files']):
        raise RuntimeError('unexpected task files: candidate/probe injection refused')
    if source_lock['commit']!='452bf305c6daa62fc59061d22133a7cbc7c1572e':
        raise RuntimeError('unlocked task source')


def make_config(out, task, binary, grants, gateway='DOCKER_GATEWAY_RESOLVED_AT_START'):
    plan_path = out/'plan.json'
    if plan_path.is_file():
        plan = json.loads(plan_path.read_text(encoding='utf-8'))
        profile = _execution_profile(plan, out)
        if profile is not None:
            return profile.make_config(plan, out, task, binary, grants, gateway)
    return _legacy_make_config(out, task, binary, grants, gateway)


def _legacy_make_config(out, task, binary, grants, gateway='DOCKER_GATEWAY_RESOLVED_AT_START'):
    source_lock=json.loads((out/'source-lock.json').read_text())
    plan_path=out/'plan.json'
    has_plan=plan_path.is_file()
    plan=json.loads(plan_path.read_text(encoding='utf-8')) if has_plan else fixed_policy()
    budget=request_budget_from_plan(plan)
    value = {'job_name':out.name,'jobs_dir':str(out/'jobs'),'n_attempts':1,'n_concurrent_trials':1,
        'retry':{'max_retries':0},'verifier':{'disable':False},'tasks':[{'path':str(task)}],
        'environment':{'type':'docker',
            'import_path':'terminal_bench_pilot.cached_original_environment:CachedOriginalDockerEnvironment',
            'kwargs':{'original_task_root':str(task),'original_source_files':source_lock['files'],
                'original_evidence_root':str(out.parent),
                'agent_image_id':TASK_IMAGE_SHA,'verifier_image_id':VERIFIER_IMAGE_SHA,
                'preserve_agent_environment':True,
                'network_reservation_path':str(out/'network-reservation.json')},
            'extra_docker_compose':[str(out/'environment-cache-override.yaml')],
            'delete':False,'force_build':False,'mounts':[
            {'type':'bind','source':str(binary),'target':'/opt/context-agent/bin/agent-tui','read_only':True},
            {'type':'bind','source':str(grants),'target':'/etc/context-agent/grants.json','read_only':True}]},
        'agents':[{'import_path':'terminal_bench_pilot.harbor_agent:ContextAgentTerminalBench',
            'model_name':'gpt-6-luna','override_timeout_sec':28800,'extra_allowed_hosts':[gateway],
            'kwargs':{'context':'dynamic','harness_profile':'autonomous_e2e','max_rounds':400,'timeout_secs':28800,
                'strict_retry_gate':True,'transport_attempt_limit':fixed_policy()['max_attempts'],
                'private_runtime_evidence_dir':str(out/'private-runtime-evidence'),
                'task_goal':'Solve the original task. Independently verify every requirement, including performance at the existing data scale and fresh startup. Repair observed failures and recheck before reporting the actual result.',
                'grant_file':'/etc/context-agent/grants.json','state_dir':'/logs/agent/context-agent/state',
                'jsonl_out':'/logs/agent/context-agent/events.jsonl','restore_latest':False,'require_probe_surface':False,
                'single_file_edit_patches':True,'required_task_tools':['process.run','process.session']},
            'env':{'OPENAI_MODEL':'gpt-6-luna','OPENAI_API_PROTOCOL':'responses','OPENAI_RESPONSES_REASONING_EFFORT':'max',
                'OPENAI_CONTEXT_WINDOW':str(budget['context_window']),
                'OPENAI_MAX_OUTPUT_TOKENS':str(budget['per_request_requested_output_tokens']),
                'OPENAI_INPUT_BUDGET_MARGIN_PERCENT':str(budget['input_budget_margin_percent']),
                'OPENAI_REQUEST_TIMEOUT_SECS':'1860',
                'OPENAI_BUFFER_STREAM_FOR_RETRY':'1','OPENAI_RETRY_REQUIRE_USAGE':'0',
                'OPENAI_RETRY_METRICS_FILE':'/logs/agent/context-agent/retry.jsonl','AGENT_DISABLE_SHELL_EXEC':'1'}}]}
    if has_plan:
        if plan.get('service_tier') is not None:
            value['agents'][0]['env']['OPENAI_SERVICE_TIER'] = service_tier_policy(plan['service_tier'])['service_tier']
        if plan.get('quota_suspension_enabled'):
            value['agents'][0]['kwargs']['quota_control_dir'] = str(out/'quota-control')
        if plan.get('debug_model_requests', False):
            value['agents'][0]['env']['AGENT_DEBUG_MODEL_REQUEST_DIR'] = '/logs/agent/context-agent/state/debug/model-requests'
        if plan.get('native_autonomous_execution') is True:
            value['agents'][0]['kwargs']['native_autonomous_execution'] = True
        if plan.get('cumulative_budget_feedback') is True:
            value['agents'][0]['env']['OPENAI_CUMULATIVE_BUDGET_FEEDBACK'] = '1'
        if simulated_reply_policy(plan,out):
            value['agents'][0]['kwargs']['simulated_user_reply_file'] = '/etc/context-agent/user-replies.json'
            value['environment']['mounts'].append({'type':'bind','source':str(out/'user-replies.json'),
                'target':'/etc/context-agent/user-replies.json','read_only':True})
        if plan.get('continuation_parent'):
            value['environment']['delete'] = False
            agent = value['agents'][0]
            agent['override_timeout_sec'] = plan['agent_wall_seconds']
            agent['kwargs'].update(max_rounds=plan['max_decisions'],timeout_secs=plan['agent_wall_seconds'],
                transport_attempt_limit=plan['max_attempts'],
                restored_agent_manifest=str(out/'candidate/manifest.json'),
                task_goal='Continue the original task from the restored prior-agent source in this fresh environment. Independently verify and complete every original requirement. Runtime, process and database state were not resumed.')
        if plan.get('runtime_parent'):
            agent=value['agents'][0];agent['override_timeout_sec']=plan['agent_wall_seconds']
            agent['kwargs'].update(max_rounds=plan['max_decisions'],timeout_secs=plan['agent_wall_seconds'],transport_attempt_limit=plan['max_attempts'],
                restore_latest=True,required_task_tools=[],restored_runtime_manifest=str(out/'runtime-state/manifest.json'))
            if plan.get('runtime_workspace_source_required'):
                agent['kwargs']['restored_workspace_manifest']=str(out/'workspace-source/manifest.json')
            if plan.get('continuation_observations_sha256'):
                agent['kwargs']['continuation_observations_file']=str(out/'continuation-observations.json')
    return value


def prepare(repo, identity=IDENTITY, *, binary_relative=BINARY_RELATIVE,
            continuation_parent=None, candidate_bundle=None, runtime_parent=None, debug_model_requests=False,
            continuation_observations=None, evidence_relative='target',
            source_relative='target/e2e-source-20261002', gateway_profile='cli-proxy-api',
            quota_management_config=None, quota_account_fingerprint=None, service_tier=None,
            execution_profile=None, simulated_user_replies_file=None,
            retained_environment_parent=None, continuation_authorization_file=None):
    retained = execution_profile in (RETAINED_GLM_EXECUTION_PROFILE, REPAIRED_GLM_EXECUTION_PROFILE)
    if retained != (retained_environment_parent is not None and continuation_authorization_file is not None):
        raise ValueError('retained continuation requires its explicit profile, parent and authorization')
    if not retained and (retained_environment_parent is not None or continuation_authorization_file is not None):
        raise ValueError('retained continuation fields require the selected bounded profile')
    reply_input = None
    if simulated_user_replies_file is not None:
        path = Path(simulated_user_replies_file)
        if execution_profile not in AUTONOMOUS_EXECUTION_PROFILES or not path.resolve(strict=True).is_relative_to(repo.resolve()):
            raise ValueError('simulated user replies require a repository-owned input and fresh bounded profile')
        reply_input = read_simulated_replies(path)
    selected_profile = None
    if execution_profile is not None:
        if execution_profile not in EXECUTION_PROFILE_FILES:
            raise ValueError('unsupported execution profile')
        if any(value is not None for value in (continuation_parent, candidate_bundle,
                runtime_parent, continuation_observations, quota_management_config, quota_account_fingerprint)):
            raise ValueError('next-long execution profile requires a fresh non-quota window')
        filename = EXECUTION_PROFILE_FILES[execution_profile]
        selected_profile = importlib.import_module('terminal_bench_pilot.'+filename[:-3])
        expected_gateway = getattr(selected_profile, 'GATEWAY_PROFILE', 'cli-proxy-api')
        if gateway_profile != expected_gateway or service_tier not in (None, selected_profile.SERVICE_TIER):
            raise ValueError('execution profile requires its pinned route and tier')
        service_tier = selected_profile.SERVICE_TIER
    tier = service_tier_policy(service_tier)
    route = gateway_policy(gateway_profile)
    if selected_profile is not None:
        # Trusted profile constants select a provider-qualified model; do not
        # overwrite them with the legacy Magpie Codex default route.
        route = {key:value for key,value in selected_profile.policy().items() if key.startswith('gateway_')}
    quota = quota_policy(quota_management_config, quota_account_fingerprint)
    if quota and (gateway_profile != 'cli-proxy-api' or continuation_parent is not None or runtime_parent is not None):
        raise ValueError('quota suspension cannot reconstruct a closed benchmark environment')
    if route and (continuation_parent is not None or runtime_parent is not None):
        raise ValueError('gateway selection requires a fresh non-continuation window')
    if runtime_parent is not None and (continuation_parent is not None or candidate_bundle is not None):
        raise ValueError('runtime and candidate continuations cannot be combined')
    if continuation_observations is not None and runtime_parent is None:
        raise ValueError('historical observations require explicit same-task continuation')
    if not re.fullmatch(IDENTITY_PATTERN, identity):
        raise ValueError('invalid isolated identity')
    out=run_directory(repo,identity,evidence_relative)
    out.parent.mkdir(parents=True,exist_ok=True)
    out.mkdir(exist_ok=False)
    source=owned_directory(repo,source_relative)
    source_lock=json.loads((source/'source-lock.json').read_text())
    task=out/'task/live-database-cutover'; shutil.copytree(source/'live-database-cutover',task)
    verify_source(task,source_lock)
    controller=out/'controller/terminal_bench_pilot'; controller.mkdir(parents=True)
    for name in ('__init__.py','harbor_agent.py','credential_relay.py','outcome.py','passive_observer.py',
                 'independent_host.py','cached_original_environment.py','network_reservation.py','evidence_paths.py',
                 'quota_suspension.py'):
        shutil.copy2(repo/'scripts/terminal_bench_pilot'/name,controller/name)
    if selected_profile is not None:
        filename = EXECUTION_PROFILE_FILES[execution_profile]
        shutil.copy2(repo/'scripts/terminal_bench_pilot'/filename, controller/filename)
        if retained:
            shutil.copy2(repo/'scripts/terminal_bench_pilot/retained_original_environment.py', controller/'retained_original_environment.py')
        if execution_profile == REPAIRED_GLM_EXECUTION_PROFILE:
            shutil.copy2(repo/'scripts/terminal_bench_pilot/repaired_retained_environment.py', controller/'repaired_retained_environment.py')
    overlay=out/'environment-cache-override.yaml'; overlay.write_text(cached_compose_text(),encoding='utf-8')
    binary=binary_path(repo,binary_relative)
    expiry=int((time.time()+(3 if retained else 9)*3600)*1000)
    scopes=('api','migrate_archive','entrypoint.sh','migrate.py','_verify.py')
    grants=[{'id':'e2e-write-'+str(i),'risk':'WorkspaceWrite','target':{'workspace_path_prefix':p},
             'constraint':{'max_content_bytes':524288},'expires_at_ms':expiry} for i,p in enumerate(scopes)]
    grants += [{'id':'e2e-exec-'+p,'risk':'ProcessExecution','target':{'exec_argv_prefix':[p]},
                'constraint':{'max_runs':1600},'expires_at_ms':expiry} for p in ('python3','pytest','ls','curl','env')]
    grant=out/'grants.json'; grant.write_text(json.dumps(grants,indent=2)+'\n')
    plan={'protocol':PROTOCOL,'identity':identity,'task_commit':source_lock['commit'],
        'task_tree_sha1':source_lock['task_tree_sha1'],'source_files':source_lock['files'],
        'binary_relative':binary_relative,'binary_sha256':digest(binary),'grant_sha256':digest(grant),'grant_expiration_ms':expiry,
        'runner_sha256':digest(Path(__file__)),
        'host_sha256':digest(repo/'scripts/terminal_bench_pilot/independent_host.py'),
        'windows_launcher_sha256':digest(repo/'scripts/terminal_bench_pilot/launch_independent_e2e.ps1'),
        'cached_compose_sha256':digest(overlay),
        'host_max_seconds':32400,'host_restart':'no','windows_host_owner':'TaskScheduler',
        'attempt_ledger_before_forward':True,'ledger_recovery_is_evidence_only':True,
        'controller_sha256':{p.name:digest(p) for p in controller.iterdir() if p.is_file()},
        'max_decisions':400,'max_attempts':460,'input_cap':16000000,'output_cap':3276800,
        'retry_requires_reported_usage':False,'buffered_inference_only':True,
        'retry_record_required_before_reissue':True,'unknown_usage_reservations_retained':True,
        'responses_function_strict':False,
        'agent_wall_seconds':28800,'maintenance_calls':0,
        'external_application_probe':False,'external_failure_feedback':False,'human_candidate_installed':False,
        'restore_prior_task':False,'original_verifier_only_after_agent_exit':True,'official_original_package':True,
        'observer':'read-only typed event tail and provider accounting; no control messages to agent',
        'task_image_id':TASK_IMAGE_SHA,'verifier_image_id':VERIFIER_IMAGE_SHA}
    plan.update(fixed_policy())
    if selected_profile is not None:
        plan.update(selected_profile.policy())
        plan.update(execution_profile=execution_profile,
                    execution_profile_sha256=digest(repo/'scripts/terminal_bench_pilot'/EXECUTION_PROFILE_FILES[execution_profile]))
    plan.update(tier)
    plan.update(route)
    plan.update(quota)
    if plan.get('native_autonomous_execution') is True:
        plan['cumulative_budget_feedback'] = True
    plan['evidence_relative'] = evidence_relative
    plan['debug_model_requests'] = bool(debug_model_requests)
    if retained:
        if execution_profile == REPAIRED_GLM_EXECUTION_PROFILE:
            from terminal_bench_pilot.repaired_retained_environment import prepare_manifest
        else:
            from terminal_bench_pilot.retained_original_environment import prepare_manifest
        plan.update(prepare_manifest(repo, out, retained_environment_parent, Path(continuation_authorization_file)))
    if reply_input is not None:
        raw, document = reply_input
        (out/'user-replies.json').write_bytes(raw)
        plan.update(user_input_simulation='preconfigured_user_delegated',simulated_user_replies={
            'path':'user-replies.json','sha256':hashlib.sha256(raw).hexdigest(),'count':len(document['replies'])})
    if continuation_parent is not None:
        if candidate_bundle is None:
            raise ValueError('continuation needs an explicit prior-agent bundle')
        from terminal_bench_pilot.harbor_agent import validate_restored_agent_files
        validate_restored_agent_files(Path(candidate_bundle)/'manifest.json')
        shutil.copytree(candidate_bundle,out/'candidate')
        plan.update(continuation_policy(repo,continuation_parent))
        plan['restored_agent_manifest_sha256']=digest(out/'candidate/manifest.json')
    if runtime_parent is not None:
        plan.update(runtime_continuation_policy(repo,runtime_parent))
        parent=repo/'target'/runtime_parent
        trial=next((parent/'jobs'/runtime_parent).glob('live-database-cutover__*/result.json')).parent
        state=trial/'agent/context-agent/state'
        if any(path.is_symlink() for path in state.rglob('*')):raise RuntimeError('linked source runtime state refused')
        shutil.copytree(state,out/'runtime-state/state')
        files={path.relative_to(out/'runtime-state').as_posix():{'bytes':path.stat().st_size,'sha256':digest(path)}
            for path in (out/'runtime-state/state').rglob('*') if path.is_file()}
        selected=next(json.loads(line) for line in reversed((trial/'agent/context-agent/events.jsonl').read_text().splitlines()) if json.loads(line).get('kind')=='session_end')
        manifest={'schema':'operator-selected-runtime-state.v1','automatic_replay':False,'task_id':plan['expected_task_id'],'source_run_id':plan['source_run_id'],
            'checkpoint':'state/checkpoints/'+selected['checkpoint_artifact'],'files':files,'parent_identity':runtime_parent,'core_restore_accepted':False,
            'capture_is_not_restore_authority':True,'environment_recreated':True,'database_or_process_state_restored':False}
        manifest['source_patch_sha256']=plan['parent_collected_patch_sha256']
        (out/'runtime-state/manifest.json').write_text(json.dumps(manifest,indent=2)+'\n')
        from terminal_bench_pilot.harbor_agent import validate_restored_runtime_state
        validate_restored_runtime_state(out/'runtime-state/manifest.json')
        plan['restored_runtime_manifest_sha256']=digest(out/'runtime-state/manifest.json')
        if plan['runtime_workspace_source_required']:
            source_manifest=build_same_task_workspace_source(task/'environment/api',trial/'artifacts/tmp/agent.patch',
                out/'runtime-state/manifest.json',out/'workspace-source')
            plan['restored_workspace_manifest_sha256']=digest(source_manifest)
        if continuation_observations is not None:
            from terminal_bench_pilot.harbor_agent import validate_continuation_observations
            validate_continuation_observations(Path(continuation_observations),manifest)
            shutil.copy2(continuation_observations,out/'continuation-observations.json')
            plan.update(continuation_observations_sha256=digest(out/'continuation-observations.json'),
                external_failure_feedback=True,quality_scope='same_task_with_public_historical_observations')
    (out/'plan.json').write_text(json.dumps(plan,indent=2)+'\n')
    (out/'source-lock.json').write_text(json.dumps(source_lock,indent=2)+'\n')
    (out/'harbor-config-preview.json').write_text(json.dumps(make_config(out,task,binary,grant),indent=2)+'\n')
    (out/'docker-public-config').mkdir()
    (out/'docker-public-config/config.json').write_text('{"auths":{}}\n',encoding='utf-8')
    preflight(out, repo)
    return out


def preflight(out, repo):
    plan=json.loads((out/'plan.json').read_text()); source_lock=json.loads((out/'source-lock.json').read_text())
    if 'evidence_relative' in plan and run_directory(repo,plan['identity'],plan['evidence_relative'],must_exist=True) != out:
        raise RuntimeError('prepared evidence location drift')
    if plan['identity']!=out.name or plan['source_files']!=source_lock['files']:
        raise RuntimeError('prepared task identity/manifest drift')
    verify_source(out/'task/live-database-cutover',source_lock)
    binary=binary_path(repo,plan.get('binary_relative',BINARY_RELATIVE))
    blockers=[]; facts={'supplier_calls':0,'provider_contacted':False}
    if digest(binary)!=plan['binary_sha256'] or digest(out/'grants.json')!=plan['grant_sha256']:
        raise RuntimeError('prepared binary/grant drift')
    if digest(Path(__file__))!=plan['runner_sha256']:
        raise RuntimeError('prepared runner drift; prepare a fresh identity instead')
    _execution_profile(plan, out)
    simulated_reply_policy(plan, out)
    # The executable policy is fixed for this one original-task window. A
    # changed JSON label must never advertise different bounds from execution.
    if any(type(plan.get(key)) is not type(value) or plan.get(key)!=value
           for key,value in expected_policy(repo,plan).items()):
        raise RuntimeError('prepared execution policy drift; no provider admitted')
    budget=request_budget_from_plan(plan)
    options=relay_options(plan,out,'127.0.0.1')
    config=make_config(out,out/'task/live-database-cutover',binary,out/'grants.json','127.0.0.1')
    native_env=config['agents'][0]['env']
    expected_env={'OPENAI_CONTEXT_WINDOW':str(budget['context_window']),
        'OPENAI_MAX_OUTPUT_TOKENS':str(budget['per_request_requested_output_tokens']),
        'OPENAI_INPUT_BUDGET_MARGIN_PERCENT':str(budget['input_budget_margin_percent'])}
    expected_relay={'max_output_tokens':budget['per_request_requested_output_tokens'],
        'max_reported_output_tokens_per_request':budget['per_request_output_usage_limit'],
        'max_reported_total_tokens_per_request':budget['per_request_reported_total_limit'],
        'max_input_tokens_total':plan['input_cap'],'max_output_tokens_total':plan['output_cap']}
    if (any(native_env.get(key)!=value for key,value in expected_env.items())
            or any(type(options.get(key)) is not type(value) or options.get(key)!=value
                   for key,value in expected_relay.items())):
        raise RuntimeError('Native/relay request budget differs from the frozen plan; no provider admitted')
    facts['request_budget_validated']=True
    if plan.get('execution_profile') is not None:
        # Pure configuration only: validate the production relay path during
        # preparation, before host/network admission or relay construction.
        # A Native environment model alone does not prove the relay agrees.
        if options['model'] != plan['model']:
            raise RuntimeError('relay logical model differs from prepared Native model')
        facts['relay_configuration_validated'] = True
    if plan.get('continuation_parent'):
        from terminal_bench_pilot.harbor_agent import validate_restored_agent_files
        if digest(out/'candidate/manifest.json') != plan['restored_agent_manifest_sha256']:
            raise RuntimeError('restored candidate manifest drift')
        validate_restored_agent_files(out/'candidate/manifest.json')
    if plan.get('runtime_parent'):
        from terminal_bench_pilot.harbor_agent import validate_restored_runtime_state
        if digest(out/'runtime-state/manifest.json')!=plan['restored_runtime_manifest_sha256']:raise RuntimeError('runtime manifest drift')
        validate_restored_runtime_state(out/'runtime-state/manifest.json')
        if plan.get('runtime_workspace_source_required'):
            from terminal_bench_pilot.harbor_agent import validate_restored_workspace_source
            if digest(out/'workspace-source/manifest.json')!=plan['restored_workspace_manifest_sha256']:
                raise RuntimeError('same-task source manifest drift')
            validate_restored_workspace_source(out/'workspace-source/manifest.json',out/'runtime-state/manifest.json')
        if plan.get('continuation_observations_sha256'):
            from terminal_bench_pilot.harbor_agent import validate_continuation_observations
            if digest(out/'continuation-observations.json')!=plan['continuation_observations_sha256']:
                raise RuntimeError('public continuation observations drift')
            validate_continuation_observations(out/'continuation-observations.json',
                validate_restored_runtime_state(out/'runtime-state/manifest.json'))
    overlay=out/'environment-cache-override.yaml'
    if (digest(overlay)!=plan['cached_compose_sha256']
            or overlay.read_text(encoding='utf-8')!=cached_compose_text()):
        raise RuntimeError('prepared original-image Compose drift; no provider admitted')
    for name,sha in plan['controller_sha256'].items():
        if digest(out/'controller/terminal_bench_pilot'/name)!=sha:
            raise RuntimeError('frozen controller drift')
    if any(row['expires_at_ms']<=int((time.time()+plan['agent_wall_seconds'])*1000)
           for row in json.loads((out/'grants.json').read_text())):
        blockers.append('grant_expires_before_full_window; prepare_fresh_identity_no_silent_renewal')
    if ((out/'admission.json').exists() or (out/'jobs').exists() or (out/'run-result.json').exists()
            or (out/'network-reservation.json').exists()):
        blockers.append('identity_already_admitted; replay_refused')
    if os.name=='nt': blockers.append('linux_harbor_runtime_required; Windows Docker CLI/Harbor unavailable')
    if not shutil.which('docker'): blockers.append('docker_cli_unavailable')
    if importlib.util.find_spec('harbor') is None: blockers.append('harbor_python_runtime_unavailable')
    facts.update(status='NOT_READY' if blockers else 'LOCAL_CAPABILITIES_PRESENT_PENDING_IMAGE_ABI_AND_SCHEMA',blockers=blockers,
                 source_files_verified=len(source_lock['files']),binary_sha256=plan['binary_sha256'],no_probe_injection=True)
    (out/'preflight.json').write_text(json.dumps(facts,indent=2)+'\n')
    return facts


def run(repo, out):
    plan=json.loads((out/'plan.json').read_text())
    if 'execution_profile' in plan:
        _require_profile_source_isolation(out)
    facts=preflight(out,repo)
    if facts['blockers']: raise RuntimeError('E2E runtime unavailable; no provider admitted')
    from harbor.models.job.config import JobConfig
    if 'execution_profile' in plan:
        # Bind actual current modules and their source bytes. A package already
        # cached in sys.modules is not redirected by prepending another path.
        _recheck_profile_execution(plan, out, import_controllers=True)
    else:
        sys.path.insert(0,str(out/'controller'))
    from terminal_bench_pilot.credential_relay import CredentialRelay
    from terminal_bench_pilot.outcome import summarize_trial
    from terminal_bench_pilot.passive_observer import PassiveEventObserver
    from terminal_bench_pilot.independent_host import require_managed_host, write_durable
    from terminal_bench_pilot.network_reservation import reserve_networks, finish_networks
    from terminal_bench_pilot.quota_suspension import QuotaController, CliProxyQuotaProbe
    plan=json.loads((out/'plan.json').read_text())
    if plan.get('execution_profile') is not None:
        require_managed_host(out, repo=repo)
    else:
        require_managed_host(out)
    if any(r['expires_at_ms']<=int((time.time()+plan['agent_wall_seconds'])*1000) for r in json.loads((out/'grants.json').read_text())):
        raise RuntimeError('grant expires before full window; do not silently renew')
    for image,expected in ((TASK_IMAGE,TASK_IMAGE_SHA),(VERIFIER_IMAGE,VERIFIER_IMAGE_SHA)):
        actual=subprocess.check_output(['docker','image','inspect','--format','{{.Id}}',image],text=True).strip()
        if actual!=expected: raise RuntimeError('locked benchmark image differs')
    for image in CACHED_IMAGE_REFS.values():
        actual=subprocess.check_output(['docker','image','inspect','--format','{{.Id}}',image],text=True).strip()
        if actual!='sha256:'+image.rsplit('@sha256:',1)[1]:
            raise RuntimeError('locked original service image unavailable or different')
    binary=binary_path(repo,plan.get('binary_relative',BINARY_RELATIVE))
    startup=subprocess.run(['docker','run','--rm','--network','none','--pull=never','--read-only','-v',
        f'{binary}:/opt/context-agent/bin/agent-tui:ro','--entrypoint','/opt/context-agent/bin/agent-tui',TASK_IMAGE_SHA,'--help'],
        capture_output=True,text=True,timeout=30)
    if startup.returncode or '--state-dir=' not in startup.stdout: raise RuntimeError('current ELF ABI/CLI startup failed')
    if plan.get('native_autonomous_execution') is True and '--autonomous' not in startup.stdout:
        raise RuntimeError('Native ELF lacks bounded autonomous execution; no provider admitted')
    if plan.get('cumulative_budget_feedback') is True and 'cumulative-budget-feedback-v1' not in startup.stdout:
        raise RuntimeError('Native ELF lacks cumulative budget feedback; no provider admitted')
    if plan.get('simulated_user_replies') is not None and '--user-replies=' not in startup.stdout:
        raise RuntimeError('Native ELF lacks delegated user input; no provider admitted')
    if plan.get('quota_suspension_enabled') and not all(
            marker in startup.stdout for marker in ('relay-quota-wait-v1','headless-owned-stop-v1')):
        raise RuntimeError('Native ELF lacks owned-stop quota protocol; no provider admitted')
    if plan.get('service_tier') is not None and 'service-tier-v1' not in startup.stdout:
        raise RuntimeError('Native ELF lacks explicit service tier support; no provider admitted')
    gateway=json.loads(subprocess.check_output(['docker','network','inspect','bridge'],text=True))[0]['IPAM']['Config'][0]['Gateway']
    config=make_config(out,out/'task/live-database-cutover',binary,out/'grants.json',gateway)
    validated=JobConfig.model_validate(config)
    config_path=out/'harbor-config.json'; config_path.write_text(executable_config_json(validated),encoding='utf-8')
    quota_probe = None
    if plan.get('quota_suspension_enabled'):
        quota_probe = CliProxyQuotaProbe(plan['quota_probe'])
        try:
            observed = quota_probe()
        except Exception:
            raise RuntimeError('read-only quota/account preflight unavailable; no inference admitted') from None
        write_durable(out/('quota-pre-admission-'+str(time.time_ns())+'.json'),observed,exclusive=True)
        if observed.get('allowed') is not True:
            raise RuntimeError('quota unavailable before admission; no inference issued')
    # Exclusive admission also fences a second launcher before its first
    # request, including when the earlier process never produced a result.
    write_durable(out/'admission.json', {'identity':out.name,'admitted_at_ms':int(time.time()*1000),
        'pid':os.getpid(),'plan_sha256':digest(out/'plan.json')}, exclusive=True)
    try:
        _recheck_profile_execution(plan, out)
        reserve_networks(out,digest(out/'plan.json'))
    except Exception as failure:
        write_durable(out/'run-result.json', {'identity':out.name,'supplier_calls':0,
            'provider_contacted':False,'official_grade':None,'status':'resource_admission_failed',
            'error_type':type(failure).__name__,'resource_evidence':'network-reservation.json'})
        raise
    quota_controller = None
    relay = None
    try:
        _recheck_profile_execution(plan, out)
        relay=CredentialRelay(**relay_options(plan,out,gateway))
        if plan.get('quota_suspension_enabled'):
            grants=json.loads((out/'grants.json').read_text())
            quota_controller=QuotaController(relay,out/'quota-control',identity=out.name,grants=grants,
                max_rounds=plan['max_decisions'],deadline_ms=int(time.time()*1000)+plan['agent_wall_seconds']*1000,
                max_resumes=plan['quota_max_resumes'],probe=quota_probe)
    except Exception:
        if relay is not None:
            relay.close()
            relay.save_receipt(out/'provider-receipt.json')
        finish_networks(out,include_agent=True)
        raise
    env={key:value for key,value in os.environ.items() if not key.startswith((
        'OPENAI_','TB_RELAY_','DEEPSEEK_','ANTHROPIC_','MAINTENANCE_',
        'AZURE_OPENAI_','GOOGLE_','GEMINI_','MIMO_','XIAOMI_'))}
    env.update(PYTHONPATH=str(out/'controller'),TB_RELAY_BASE_URL=relay.base_url,TB_RELAY_TOKEN=relay.token)
    if 'execution_profile' in plan:
        # Harbor is a fresh interpreter importing the byte-identical frozen
        # controller. Keep old environment/site pyc files out of that process.
        env.update(PYTHONPYCACHEPREFIX=str((out/'private-source-pycache').resolve()),
                   PYTHONDONTWRITEBYTECODE='1')
    observer=PassiveEventObserver(out/'jobs'/out.name,out/'observation-current.json')
    result={'identity':out.name,'supplier_calls':0,'official_grade':None,
            'status':'startup_failed','observation_errors':[],
            'pricing_basis':plan['pricing_basis'],'plus_invoice_verified':False}
    if plan.get('continuation_parent'):
        result['continuation_parent']=plan['continuation_parent']
        result['parent_accounting_debit']=plan['parent_accounting_debit']
        result['original_runtime_resumed']=False
    if plan.get('runtime_parent'):
        result['runtime_parent']=plan['runtime_parent']
        result['parent_accounting_debit']=plan['parent_accounting_debit']
        result['expected_restored_task_id']=plan['expected_task_id']
        result['runtime_restore_requested']=True
        result['database_or_process_state_resumed']=False
    process=None
    try:
        _recheck_profile_execution(plan, out)
        with (out/'console.log').open('w') as console:
            process=subprocess.Popen([str(Path(sys.executable).with_name('harbor')),'run','--config',str(config_path)],
                cwd=repo,env=env,stdout=console,stderr=subprocess.STDOUT)
        result['harbor_pid']=process.pid
        result['status']='running'
        # Observation only: do not inject advice, invoke validators or restart a
        # successful/failing agent segment. Harbor owns task timeout and grader.
        while process.poll() is None:
            observations=[lambda:relay.save_snapshot(out/'provider-current.json'),observer.poll]
            if quota_controller is not None: observations.insert(0,quota_controller.tick)
            for observe in observations:
                try:
                    observe()
                except Exception as failure:
                    # Derivative observation failure must not close the relay
                    # or interrupt an in-flight provider request.
                    label=type(failure).__name__
                    if label not in result['observation_errors']:
                        result['observation_errors'].append(label)
            time.sleep(10)
        result['harbor_exit']=process.returncode
        collect_ended_trials(out,result,summarize_trial)
        try:
            result['observation']=observer.poll()
        except Exception as failure:
            result['observation_errors'].append(type(failure).__name__)
    finally:
        if process is not None and process.poll() is None:
            # Do not create an unknown simply to make a host-side observation
            # exception return sooner. Harbor still owns the task deadline.
            process.wait()
        if result['status']=='running':
            result['status']='ended_without_collection'
            if process is not None:
                result['harbor_exit']=process.returncode
        if quota_controller is not None:
            try:
                quota_controller.close()
            except Exception as failure:
                result['quota_control_cleanup_error'] = type(failure).__name__
        relay.close(); relay.save_receipt(out/'provider-receipt.json')
        result['supplier_calls']=len(relay.attempts)
        try:
            result['network_resources']=finish_networks(out)
        except Exception as failure:
            result['network_resource_cleanup_error']=type(failure).__name__
        result['source_unchanged']=all(digest(out/'task/live-database-cutover'/name)==v['sha256'] for name,v in plan['source_files'].items())
        (out/'run-result.json').write_text(json.dumps(result,indent=2)+'\n')


def main():
    parser=argparse.ArgumentParser(description=__doc__); parser.add_argument('--prepare',action='store_true')
    parser.add_argument('--execute',action='store_true'); parser.add_argument('--identity',default=IDENTITY)
    parser.add_argument('--binary-relative',default=None)
    parser.add_argument('--continuation-parent',default=None)
    parser.add_argument('--candidate-bundle',default=None)
    parser.add_argument('--runtime-parent',default=None)
    parser.add_argument('--continuation-observations',default=None)
    parser.add_argument('--debug-model-requests',action='store_true')
    parser.add_argument('--evidence-relative',default='target')
    parser.add_argument('--source-relative',default='target/e2e-source-20261002')
    parser.add_argument('--gateway-profile',choices=('cli-proxy-api','magpie'),default=None)
    parser.add_argument('--quota-management-config',default=None)
    parser.add_argument('--quota-account-fingerprint',default=None)
    parser.add_argument('--service-tier',choices=('default','fast','priority'),default=None)
    parser.add_argument('--execution-profile', choices=tuple(EXECUTION_PROFILE_FILES), default=None)
    parser.add_argument('--simulated-user-replies-file', default=None)
    parser.add_argument('--retained-environment-parent', default=None)
    parser.add_argument('--continuation-authorization-file', default=None)
    args=parser.parse_args()
    if not re.fullmatch(IDENTITY_PATTERN, args.identity):
        parser.error('invalid isolated identity')
    repo=Path(__file__).resolve().parents[2]; out=run_directory(repo,args.identity,args.evidence_relative)
    if args.binary_relative is not None and not args.prepare:
        parser.error('binary selection is allowed only during fresh preparation')
    if args.debug_model_requests and not args.prepare:
        parser.error('request logging selection is allowed only during fresh preparation')
    if args.gateway_profile is not None and not args.prepare:
        parser.error('gateway selection is allowed only during fresh preparation')
    if args.service_tier is not None and not args.prepare:
        parser.error('service tier selection is allowed only during fresh preparation')
    if args.execution_profile is not None and not args.prepare:
        parser.error('execution profile selection is allowed only during fresh preparation')
    if args.simulated_user_replies_file is not None and not args.prepare:
        parser.error('simulated user input is selected only during fresh preparation')
    if (args.retained_environment_parent is not None or args.continuation_authorization_file is not None) and not args.prepare:
        parser.error('retained state and authorization are selected only during preparation')
    if (args.quota_management_config is not None or args.quota_account_fingerprint is not None) and not args.prepare:
        parser.error('quota suspension source is allowed only during fresh preparation')
    if (args.continuation_parent is not None or args.candidate_bundle is not None or args.runtime_parent is not None) and not args.prepare:
        parser.error('continuation inputs are allowed only during fresh preparation')
    if args.prepare: out=prepare(repo,args.identity,binary_relative=args.binary_relative or BINARY_RELATIVE,
        continuation_parent=args.continuation_parent,candidate_bundle=args.candidate_bundle,
        runtime_parent=args.runtime_parent,
        continuation_observations=args.continuation_observations,
        debug_model_requests=args.debug_model_requests,evidence_relative=args.evidence_relative,
        source_relative=args.source_relative,gateway_profile=args.gateway_profile or 'cli-proxy-api',
        quota_management_config=args.quota_management_config,quota_account_fingerprint=args.quota_account_fingerprint,
        service_tier=args.service_tier,execution_profile=args.execution_profile,
        simulated_user_replies_file=args.simulated_user_replies_file,
        retained_environment_parent=args.retained_environment_parent,
        continuation_authorization_file=args.continuation_authorization_file)
    elif not out.exists(): raise RuntimeError('prepare the concrete isolated identity first')
    if args.execute: run(repo,out)
    else: print(json.dumps(preflight(out,repo),indent=2))


if __name__=='__main__': main()
