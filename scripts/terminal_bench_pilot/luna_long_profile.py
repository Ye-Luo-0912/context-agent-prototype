"""Explicit authorized Luna/high/priority configuration for one original task.

No credentials, launch command, Task state, or automatic successor lives here.
The runner binds this exact module plus the ten common controller sources
before selecting it. Sol/high/default remains a separate profile.
"""
from __future__ import annotations

import copy
import json

from terminal_bench_pilot import run_autonomous_e2e as original

PROFILE = 'next-long-luna-high-priority-v1'
MODEL = 'gpt-6-luna'
REASONING = 'high'
SERVICE_TIER = 'priority'
UPSTREAM = 'http://127.0.0.1:8317/v1'


def policy():
    return {**original.fixed_policy(), 'model': MODEL,
            'reasoning_effort': REASONING, 'service_tier': SERVICE_TIER}


def validate_policy(plan):
    if any(type(plan.get(key)) is not type(value) or plan.get(key) != value
           for key, value in policy().items()):
        raise ValueError('luna long execution policy drift')
    if any(key in plan for key in (
            'continuation_parent', 'runtime_parent', 'candidate_bundle',
            'continuation_observations_sha256', 'quota_suspension_enabled',
            'quota_probe', 'quota_max_resumes')):
        raise ValueError('luna long profile requires a fresh original-task window')
    if 'execution_profile' in plan and plan['execution_profile'] != PROFILE:
        raise ValueError('luna long profile label drift')
    if plan.get('gateway_profile', 'cli-proxy-api') != 'cli-proxy-api' or any(
            key in plan for key in ('gateway_upstream', 'gateway_upstream_model')):
        raise ValueError('luna long profile requires the original 8317 route')


def relay_options(plan, out, gateway):
    validate_policy(plan)
    value = original._legacy_relay_options(plan, out, gateway)
    if (value['model'] != MODEL or value['upstream'] != UPSTREAM
            or value['upstream_model'] is not None or value['required_service_tier'] != SERVICE_TIER):
        raise ValueError('luna long relay route/model/tier drift')
    return value


def make_config(plan, out, task, binary, grants, gateway='DOCKER_GATEWAY_RESOLVED_AT_START'):
    validate_policy(plan)
    if json.loads((out/'plan.json').read_text(encoding='utf-8')) != plan:
        raise ValueError('luna long supplied plan differs from the frozen plan')
    baseline = original._legacy_make_config(out, task, binary, grants, gateway)
    value = copy.deepcopy(baseline)
    agent = value['agents'][0]
    agent['model_name'] = MODEL
    agent['env'].update(OPENAI_MODEL=MODEL,
                        OPENAI_RESPONSES_REASONING_EFFORT=REASONING,
                        OPENAI_SERVICE_TIER=SERVICE_TIER)
    restored = copy.deepcopy(value)
    restored['agents'][0]['model_name'] = baseline['agents'][0]['model_name']
    for name in ('OPENAI_MODEL', 'OPENAI_RESPONSES_REASONING_EFFORT', 'OPENAI_SERVICE_TIER'):
        restored['agents'][0]['env'][name] = baseline['agents'][0]['env'][name]
    if restored != baseline:
        raise ValueError('luna long override changed original execution boundaries')
    return value
