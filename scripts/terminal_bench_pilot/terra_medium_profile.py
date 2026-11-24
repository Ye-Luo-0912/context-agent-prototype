"""Fresh Terra/medium/priority window with Runtime-owned bounded continuation."""
from __future__ import annotations

import copy
import json

from terminal_bench_pilot import run_autonomous_e2e as original

PROFILE = 'bounded-long-terra-medium-priority-v1'
MODEL = 'gpt-6.1-terra'
REASONING = 'medium'
SERVICE_TIER = 'priority'
UPSTREAM = 'http://127.0.0.1:8317/v1'


def policy():
    return {**original.fixed_policy(), 'model': MODEL, 'reasoning_effort': REASONING,
            'service_tier': SERVICE_TIER, 'native_autonomous_execution': True,
            'quality_scope': 'bounded_autonomy_original_task_original_judge'}


def validate_policy(plan):
    if any(type(plan.get(key)) is not type(value) or plan.get(key) != value
           for key, value in policy().items()):
        raise ValueError('bounded long execution policy drift')
    if any(key in plan for key in ('continuation_parent', 'runtime_parent', 'candidate_bundle',
            'continuation_observations_sha256', 'quota_suspension_enabled', 'quota_probe', 'quota_max_resumes')):
        raise ValueError('bounded long profile requires a fresh original-task window')
    if 'execution_profile' in plan and plan['execution_profile'] != PROFILE:
        raise ValueError('bounded long profile label drift')
    if plan.get('gateway_profile', 'cli-proxy-api') != 'cli-proxy-api' or any(
            key in plan for key in ('gateway_upstream', 'gateway_upstream_model')):
        raise ValueError('bounded long profile requires the original 8317 route')


def relay_options(plan, out, gateway):
    validate_policy(plan)
    value = original._legacy_relay_options(plan, out, gateway)
    # The legacy builder pins Luna. Bind the selected logical model before
    # constructing the relay that must admit the Native's Terra requests.
    value['model'] = MODEL
    if (value['model'] != MODEL or value['upstream'] != UPSTREAM
            or value['upstream_model'] is not None or value['required_service_tier'] != SERVICE_TIER):
        raise ValueError('bounded long relay route/model/tier drift')
    return value


def make_config(plan, out, task, binary, grants, gateway='DOCKER_GATEWAY_RESOLVED_AT_START'):
    validate_policy(plan)
    if json.loads((out/'plan.json').read_text(encoding='utf-8')) != plan:
        raise ValueError('bounded long supplied plan differs from the frozen plan')
    baseline = original._legacy_make_config(out, task, binary, grants, gateway)
    value = copy.deepcopy(baseline)
    agent = value['agents'][0]
    agent['model_name'] = MODEL
    agent['env'].update(OPENAI_MODEL=MODEL, OPENAI_RESPONSES_REASONING_EFFORT=REASONING,
                        OPENAI_SERVICE_TIER=SERVICE_TIER)
    if agent['kwargs'].get('native_autonomous_execution') is not True:
        raise ValueError('bounded profile did not reach the Native adapter')
    restored = copy.deepcopy(value)
    restored['agents'][0]['model_name'] = baseline['agents'][0]['model_name']
    for name in ('OPENAI_MODEL', 'OPENAI_RESPONSES_REASONING_EFFORT', 'OPENAI_SERVICE_TIER'):
        restored['agents'][0]['env'][name] = baseline['agents'][0]['env'][name]
    if restored != baseline:
        raise ValueError('bounded long override changed original execution boundaries')
    return value
