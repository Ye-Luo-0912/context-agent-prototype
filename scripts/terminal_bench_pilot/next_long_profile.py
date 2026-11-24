"""Supplier-free preparation for the next original long-task window.

This module has no prepare/execute/launch command. It reuses the current
original-task configuration and changes only model/reasoning/tier. The HTTP
capture contacts a newly created loopback fixture, never the configured 8317
provider. A capture is neither a paid identity nor native model-quality proof.
"""
from __future__ import annotations

import argparse
import copy
import http.client
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
from pathlib import Path
import sys
import tempfile
import threading

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from terminal_bench_pilot import run_autonomous_e2e as original

SCHEMA = 'next-original-long-task-profile.v1'
PROFILE = 'next-long-6.1-sol-high-default-v1'
MODEL = 'gpt-6.1-sol'
REASONING = 'high'
SERVICE_TIER = 'default'
UPSTREAM = 'http://127.0.0.1:8317/v1'
OVERRIDES = {'model': MODEL, 'reasoning_effort': REASONING, 'service_tier': SERVICE_TIER}


def policy():
    """Full original window, with explicit user-selected model settings."""
    return {**original.fixed_policy(), **OVERRIDES}


def validate_policy(plan):
    expected = policy()
    if any(type(plan.get(key)) is not type(value) or plan.get(key) != value
           for key, value in expected.items()):
        raise ValueError('next-long execution policy drift')
    if any(key in plan for key in (
            'continuation_parent', 'runtime_parent', 'candidate_bundle',
            'continuation_observations_sha256', 'quota_suspension_enabled',
            'quota_probe', 'quota_max_resumes')):
        raise ValueError('next-long profile requires a fresh original-task window')
    if 'execution_profile' in plan and plan['execution_profile'] != PROFILE:
        raise ValueError('next-long profile label drift')
    if plan.get('gateway_profile', 'cli-proxy-api') != 'cli-proxy-api' or any(
            key in plan for key in ('gateway_upstream', 'gateway_upstream_model')):
        raise ValueError('next-long profile requires the original 8317 route')


def relay_options(plan, out, gateway):
    validate_policy(plan)
    options = original._legacy_relay_options(plan, out, gateway)
    # The original relay builder hardcodes the old logical model.
    options['model'] = MODEL
    if (options['upstream'] != UPSTREAM or options['upstream_model'] is not None
            or options['required_service_tier'] != SERVICE_TIER):
        raise ValueError('next-long relay route/tier drift')
    return options


def make_config(plan, out, task, binary, grants, gateway='DOCKER_GATEWAY_RESOLVED_AT_START'):
    """Preserve original task/judge/grants/budgets, applying three exact overrides.

    The public runner selects this builder only after validating both current
    and frozen profile hashes. The supplier-free capture can also call it with
    an explicitly synthetic plan that creates no paid identity.
    """
    validate_policy(plan)
    recorded = json.loads((out / 'plan.json').read_text(encoding='utf-8'))
    if recorded != plan:
        raise ValueError('next-long supplied plan differs from the captured plan')
    baseline = original._legacy_make_config(out, task, binary, grants, gateway)
    result = copy.deepcopy(baseline)
    agent = result['agents'][0]
    agent['model_name'] = MODEL
    agent['env'].update(OPENAI_MODEL=MODEL,
                        OPENAI_RESPONSES_REASONING_EFFORT=REASONING,
                        OPENAI_SERVICE_TIER=SERVICE_TIER)
    # Removing our three substitutions must reconstruct the exact original
    # builder result. No verifier, task, grants, recovery, or budget mutation.
    restored = copy.deepcopy(result)
    restored['agents'][0]['model_name'] = baseline['agents'][0]['model_name']
    for key in ('OPENAI_MODEL', 'OPENAI_RESPONSES_REASONING_EFFORT', 'OPENAI_SERVICE_TIER'):
        restored['agents'][0]['env'][key] = baseline['agents'][0]['env'][key]
    if restored != baseline:
        raise ValueError('next-long override changed original execution boundaries')
    return result


def plan_spec():
    value = policy()
    return {
        'schema': SCHEMA,
        'execution_profile': PROFILE,
        'status': 'supplier_free_profile_only_not_admitted',
        'paid_identity': None,
        'supplier_calls': 0,
        'task': 'live-database-cutover',
        'original_task_commit': '452bf305c6daa62fc59061d22133a7cbc7c1572e',
        'upstream': UPSTREAM,
        'configuration': value,
        'overrides_from_original': OVERRIDES,
        'model_change_is_context_comparison_confounder': True,
        'permission_template': {
            'authority': 'Core; this specification grants nothing',
            'workspace_write_prefixes': ['api', 'migrate_archive', 'entrypoint.sh', 'migrate.py', '_verify.py'],
            'workspace_write_max_content_bytes': 524288,
            'process_argv_prefixes': ['python3', 'pytest', 'ls', 'curl', 'env'],
            'process_max_runs': 1600,
            'expiration': 'fresh preparation time plus nine hours; never renew silently',
        },
        'freeze_before_paid_admission': [
            'fresh identity and concrete authorized full-window scope',
            'source manifest, exact source bytes and Linux ELF SHA256',
            'original task source lock, original instructions, original judge and image IDs',
            'all controller and profile hashes, host/launcher hashes and selected entry point',
            'final policy, Harbor config, native argv/environment and relay options hashes',
            'Core grant bytes/hash/expiry, independent-host cgroup and no-restart policy',
            'preflight image ABI/schema and fresh original service environment',
            'durable pre-forward ledger, retained unknown reservations and retry headroom',
        ],
        'profile_wiring': 'runner prepare-only selection; plan and controller hash binding; execution selects from frozen plan',
        'remaining_launch_checks': [
            'independent host and Windows launcher bind the prepared profile and runner hashes',
            'real Native final-wire fixture capture and original source/image/ABI/environment preflight',
            'explicit concrete full-window paid launch scope',
        ],
        'launch_scope': 'one full original-task paid window needs a concrete explicit launch instruction; no automatic successor',
        'ready_when': 'TB161 default Simple local/live gates sealed; profile-bound host/preflight and original environment free checks pass',
        'earliest_window': 'immediately after those gates, without another micro-optimization round',
        'claim_limits': [
            'fixture capture does not execute the Linux native agent or prove model quality',
            'original reference prices are historical user reference values, not current-model invoice prices',
            'ordinary final or host exit is not persistent Task completion',
            'cached input and prefix stability do not prove provider billing causality',
        ],
    }


def _json_options(options):
    # Credential is intentionally empty; never serialize a relay bearer token.
    return {key: str(value) if isinstance(value, Path) else value
            for key, value in options.items() if key != 'credential'}


def capture():
    """Use production builders and a real relay against only a local fixture."""
    # Pure policy/preflight imports must not preload executable controllers.
    from terminal_bench_pilot.credential_relay import CredentialRelay, inspect_attempt_ledger
    from terminal_bench_pilot.harbor_agent import PilotAgentConfig, build_agent_argv
    received = []

    class Fixture(BaseHTTPRequestHandler):
        def log_message(self, *_):
            pass

        def do_POST(self):
            body = json.loads(self.rfile.read(int(self.headers['Content-Length'])))
            received.append({'path': self.path, 'body': body})
            response = {'id': 'supplier-free-capture', 'status': 'completed',
                        'service_tier': 'default', 'output': [],
                        'usage': {'input_tokens': 5, 'output_tokens': 1}}
            payload = b'data: ' + json.dumps({'type': 'response.completed', 'response': response}).encode() + b'\n\n'
            self.send_response(200)
            self.send_header('Content-Type', 'text/event-stream')
            self.send_header('Content-Length', str(len(payload)))
            self.end_headers()
            self.wfile.write(payload)

    server = ThreadingHTTPServer(('127.0.0.1', 0), Fixture)
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    thread.start()
    try:
        with tempfile.TemporaryDirectory(prefix='next-long-supplier-free-') as directory:
            out = Path(directory)
            plan = policy()
            (out / 'plan.json').write_text(json.dumps(plan), encoding='utf-8')
            (out / 'source-lock.json').write_text('{"files":{}}', encoding='utf-8')
            config = make_config(plan, out, out / 'task/live-database-cutover',
                                 out / 'agent-tui', out / 'grants.json')
            options = relay_options(plan, out, '127.0.0.1')
            production_options = _json_options(options)
            options['upstream'] = f'http://127.0.0.1:{server.server_port}/v1'
            # TemporaryDirectory suffixes can contain underscores, which are
            # intentionally invalid production ledger identities. This fixed
            # fixture label remains isolated by its fresh temporary directory.
            options['ledger_identity'] = 'supplier-free-next-long-capture'
            # Only the freshly allocated fixture origin can be contacted.
            relay = CredentialRelay(**options)
            try:
                env = config['agents'][0]['env']
                request = {'model': env['OPENAI_MODEL'], 'stream': True, 'store': False,
                           'reasoning': {'effort': env['OPENAI_RESPONSES_REASONING_EFFORT']},
                           'service_tier': env['OPENAI_SERVICE_TIER'],
                           'max_output_tokens': int(env['OPENAI_MAX_OUTPUT_TOKENS']),
                           'input': [{'role': 'user', 'content': 'supplier-free configuration capture'}]}
                def send(body):
                    connection = http.client.HTTPConnection('127.0.0.1', relay.server.server_port, timeout=10)
                    try:
                        connection.request('POST', '/v1/responses', json.dumps(body),
                                           {'Authorization': 'Bearer ' + relay.token,
                                            'Content-Type': 'application/json'})
                        response = connection.getresponse()
                        response.read()
                        return response.status
                    finally:
                        connection.close()
                rejected = {tier: send({**request, 'service_tier': tier})
                            for tier in ('fast', 'priority', 'auto')}
                rejected['historical_model'] = send({**request, 'model': 'gpt-6-luna'})
                if any(code != 400 for code in rejected.values()) or received:
                    raise RuntimeError('wrong model/tier reached the fixture')
                status = send(request)
            finally:
                relay.close()
            ledger = inspect_attempt_ledger(out / 'provider-attempt-ledger.jsonl')
            if status != 200 or len(received) != 1 or not ledger['usage_complete']:
                raise RuntimeError('supplier-free final-wire capture failed')
            wire = received[0]['body']
            if (wire['model'] != MODEL or wire['reasoning']['effort'] != REASONING
                    or wire['service_tier'] != SERVICE_TIER):
                raise RuntimeError('final-wire model/reasoning/tier drift')
            kwargs = config['agents'][0]['kwargs']
            native = PilotAgentConfig(context=kwargs['context'], task_goal=kwargs['task_goal'],
                max_rounds=kwargs['max_rounds'], timeout_secs=kwargs['timeout_secs'],
                grant_file=kwargs['grant_file'], state_dir=kwargs['state_dir'],
                jsonl_out=kwargs['jsonl_out'], harness_profile=kwargs['harness_profile'],
                single_file_edit_patches=kwargs['single_file_edit_patches'],
                required_task_tools=tuple(kwargs['required_task_tools']))
            def normalize(value):
                if isinstance(value, dict):
                    return {key: normalize(child) for key, child in value.items()}
                if isinstance(value, list):
                    return [normalize(child) for child in value]
                return value.replace(str(out), '<SUPPLIER_FREE_TEMP>') if isinstance(value, str) else value
            return normalize({
                'schema': SCHEMA, 'supplier_calls': 0, 'provider_contacted': False,
                'paid_identity_created': False, 'native_agent_executed': False,
                'harbor_config_constructed_with_fixture_source_manifest': True,
                'native_argv': build_agent_argv(native), 'native_environment': env,
                'harbor_config': config, 'production_relay_options': production_options,
                'fixture_only_override': 'upstream changed to newly allocated loopback fixture',
                'fixture_http_status': status, 'pre_forward_rejections': rejected,
                'final_fixture_upstream_request': received[0],
                'fixture_ledger': {'attempts_admitted': ledger['attempts_admitted'],
                    'usage_complete': ledger['usage_complete'],
                    'input_tokens_committed': ledger['input_tokens_committed'],
                    'output_tokens_committed': ledger['output_tokens_committed']},
                'configuration_boundaries_preserved': True,
            })
    finally:
        server.shutdown()
        server.server_close()
        thread.join(timeout=3)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--capture', action='store_true', help='run a supplier-free loopback HTTP capture')
    parser.add_argument('--output', type=Path, required=True, help='new reviewable JSON file, never a paid run directory')
    args = parser.parse_args()
    value = {'spec': plan_spec(), 'capture': capture() if args.capture else None,
             'profile_sha256': original.digest(Path(__file__)),
             'original_runner_sha256': original.digest(Path(original.__file__))}
    # Exclusive creation prevents re-labeling a previous review/capture.
    with args.output.open('x', encoding='utf-8', newline='\n') as stream:
        json.dump(value, stream, indent=2, ensure_ascii=False)
        stream.write('\n')
    print(json.dumps({'schema': SCHEMA, 'supplier_calls': 0, 'output': str(args.output),
                      'capture_passed': args.capture, 'paid_identity_created': False}))


if __name__ == '__main__':
    main()
