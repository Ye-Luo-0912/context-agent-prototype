"""Fresh Magpie GLM-5.3-Flash/max/default window with Runtime-owned bounded continuation."""
from __future__ import annotations

import copy
import json

from terminal_bench_pilot import run_autonomous_e2e as original

PROFILE = 'bounded-long-magpie-glm53flash-max-default-v3'
MODEL = 'zcode/GLM-5.3-Flash'
REASONING = 'max'
SERVICE_TIER = 'default'
UPSTREAM = 'http://127.0.0.1:3425/v1'
GATEWAY_PROFILE = 'magpie'


def policy():
    return {**original.fixed_policy(),
            **original.request_budget_policy(context_window=131072, requested_output_tokens=65536,
                reported_output_limit=98304, reported_total_limit=131072, input_margin_percent=30),
            'model': MODEL, 'reasoning_effort': REASONING,
            'service_tier': SERVICE_TIER, 'native_autonomous_execution': True,
            'quality_scope': 'bounded_autonomy_original_task_original_judge',
            'responses_tool_item_id_policy': 'recorded_call_id_alias',
            'gateway_profile':GATEWAY_PROFILE,'gateway_upstream':UPSTREAM,'gateway_upstream_model':MODEL}


def validate_policy(plan):
    if any(type(plan.get(key)) is not type(value) or plan.get(key) != value
           for key, value in policy().items()):
        raise ValueError('bounded long execution policy drift')
    if any(key in plan for key in ('continuation_parent', 'runtime_parent', 'candidate_bundle',
            'continuation_observations_sha256', 'quota_suspension_enabled', 'quota_probe', 'quota_max_resumes')):
        raise ValueError('bounded long profile requires a fresh original-task window')
    if 'normalize_magpie_tool_item_ids' in plan:
        raise ValueError('generic reference policy profile rejects the legacy model-specific selector')
    if 'execution_profile' in plan and plan['execution_profile'] != PROFILE:
        raise ValueError('bounded long profile label drift')
    if (plan.get('gateway_profile') != GATEWAY_PROFILE or plan.get('gateway_upstream') != UPSTREAM
            or plan.get('gateway_upstream_model') != MODEL):
        raise ValueError('Magpie GLM profile requires its pinned provider-qualified route')


def relay_options(plan, out, gateway):
    validate_policy(plan)
    value = original._legacy_relay_options(plan, out, gateway)
    # The legacy builder pins Luna. Bind the selected logical model before
    # constructing the relay that must admit the Native's GLM requests.
    value['model'] = MODEL
    value['responses_tool_item_id_policy'] = 'recorded_call_id_alias'
    if (value['model'] != MODEL or value['upstream'] != UPSTREAM
            or value['upstream_model'] != MODEL or value['required_service_tier'] != SERVICE_TIER):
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
