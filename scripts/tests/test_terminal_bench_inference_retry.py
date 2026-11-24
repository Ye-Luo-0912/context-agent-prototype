import json
from pathlib import Path
import sys
import threading
import tempfile
import unittest
import urllib.error
import urllib.request
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from terminal_bench_pilot.credential_relay import CredentialRelay


def event(value):
    return b'data: ' + json.dumps(value).encode() + b'\n\n'


DISCONNECTED = event({'type': 'error', 'code': 'request_timeout', 'message':
    'stream disconnected before completion: stream closed before response.completed'})
COMPLETED = event({'type': 'response.completed', 'response': {
    'usage': {'input_tokens': 3, 'output_tokens': 1}}})


class InferenceRetryTests(unittest.TestCase):
    def test_failed_terminal_discards_trailing_success_before_durable_retry(self):
        def exercise(relay, calls, request):
            with self.assertRaises(urllib.error.HTTPError) as failed:
                request()
            self.assertEqual(failed.exception.code, 503)
            self.assertEqual(failed.exception.headers['X-Relay-Retry-Authorized'],
                             'buffered_function_inference_v1')
            self.assertEqual(failed.exception.read(), b'')
            self.assertEqual(relay.attempts[0]['state'], 'usage_unknown')
            self.assertEqual(relay.attempts[0]['local_error_code'], 'responses_terminal_failed')
            self.assertEqual(relay.input_tokens_committed, 0)
            reserved = relay.input_tokens_reserved
            self.assertGreater(reserved, 0)
            request()
            self.assertEqual(len(calls), 2)
            self.assertEqual(relay.input_tokens_reserved, reserved)
            self.assertEqual(relay.input_tokens_committed, 3)
            self.assertEqual([row['state'] for row in relay.attempts], ['usage_unknown', 'completed'])
        with tempfile.TemporaryDirectory() as temp:
            self.run_case([DISCONNECTED+COMPLETED, COMPLETED], exercise,
                max_input_tokens_total=100000, max_output_tokens_total=1000,
                api_safe_tool_names=True, upstream_total_timeout_secs=2,
                require_retry_authorization=True, attempt_ledger_path=Path(temp)/'ledger.jsonl',
                ledger_identity='failed-terminal-local')

    def test_known_output_over_reservation_keeps_actual_usage_and_allows_next_within_run_budget(self):
        payload=event({'type':'response.completed','response':{'usage':{'input_tokens':3,'output_tokens':27}}})
        def exercise(relay,calls,request):
            request();request()
            self.assertEqual(len(calls),2)
            self.assertEqual(relay.output_tokens_committed,54)
            self.assertEqual(relay.output_tokens_reserved,0)
            self.assertFalse(relay.budget_exceeded)
            self.assertTrue(all(row['reported_output_limit_exceeded'] for row in relay.attempts))
        # run_case owns the journal path, so explicit ledger configuration is
        # provided by the exercise-specific fixture below.
        with tempfile.TemporaryDirectory() as temp:
            self.run_case([payload],exercise,max_input_tokens_total=1000000,max_output_tokens_total=1000,
                max_reported_output_tokens_per_request=24,reported_usage_policy='aggregate_budget',
                api_safe_tool_names=True,upstream_total_timeout_secs=2,
                require_retry_authorization=True,attempt_ledger_path=Path(temp)/'ledger.jsonl',ledger_identity='known-overrun-local')

    def test_aggregate_usage_policy_requires_durable_finite_budget(self):
        with self.assertRaises(ValueError):
            CredentialRelay(upstream='http://127.0.0.1:1/v1',credential='',model='fixture',reported_usage_policy='aggregate_budget')

    def test_aggregate_mode_still_blocks_next_admission_at_real_total_budget(self):
        for output,hard_exceeded in ((27,False),(50,True)):
            payload=event({'type':'response.completed','response':{'usage':{'input_tokens':3,'output_tokens':output}}})
            def exercise(relay,calls,request):
                request()
                with self.assertRaises(urllib.error.HTTPError):request()
                self.assertEqual(len(calls),1)
                self.assertEqual(relay.output_tokens_committed,output)
                self.assertEqual(relay.budget_exceeded,hard_exceeded)
            with tempfile.TemporaryDirectory() as temp:
                self.run_case([payload],exercise,max_input_tokens_total=1000000,max_output_tokens_total=45,
                    max_reported_output_tokens_per_request=24,reported_usage_policy='aggregate_budget',api_safe_tool_names=True,
                    upstream_total_timeout_secs=2,require_retry_authorization=True,
                    attempt_ledger_path=Path(temp)/'ledger.jsonl',ledger_identity='aggregate-hard-bound-local')

    def run_case(self, payloads, exercise, **options):
        calls = []

        class Provider(BaseHTTPRequestHandler):
            def log_message(self, *_):
                pass

            def do_POST(self):
                calls.append(self.rfile.read(int(self.headers['Content-Length'])))
                payload = payloads[min(len(calls) - 1, len(payloads) - 1)]
                headers = {}
                if isinstance(payload, tuple) and len(payload)==3:
                    status,headers,payload=payload
                else:
                    status, payload = payload if isinstance(payload, tuple) else (200, payload)
                self.send_response(status)
                self.send_header('Content-Type', 'text/event-stream')
                self.send_header('Content-Length', str(len(payload)))
                for key,value in headers.items():self.send_header(key,value)
                self.end_headers()
                self.wfile.write(payload)

        server = ThreadingHTTPServer(('127.0.0.1', 0), Provider)
        thread = threading.Thread(target=server.serve_forever, daemon=True)
        thread.start()
        relay = None
        directory = tempfile.TemporaryDirectory()
        try:
            relay = CredentialRelay(upstream=f'http://127.0.0.1:{server.server_port}/v1',
                credential='', model='fixture', api_protocol='responses',
                allow_unauthenticated_loopback=True, max_requests=6, max_output_tokens=16,
                max_retryable_stream_retries=2, buffered_inference_only=True,
                retry_record_path=Path(directory.name) / 'retry-evidence.jsonl', **options)

            def request(**change):
                value = {'model': 'fixture', 'stream': True, 'store': False,
                    'max_output_tokens': 16, 'input': 'synthetic',
                    'tools': [{'type': 'function', 'name': 'local_tool'}]}
                value.update(change)
                req = urllib.request.Request(relay.base_url + '/responses',
                    data=json.dumps(value).encode(), headers={'Authorization': 'Bearer ' + relay.token})
                with urllib.request.urlopen(req, timeout=5) as response:
                    result = response.read()
                with relay.idle:
                    self.assertTrue(relay.idle.wait_for(lambda: relay.active_calls == 0, timeout=2))
                return result

            exercise(relay, calls, request)
        finally:
            if relay is not None:
                relay.close()
            server.shutdown()
            server.server_close()
            thread.join(timeout=3)
            directory.cleanup()

    def test_retry_after_is_forwarded_and_durable_without_logging_http_error_text(self):
        payload=json.dumps({'error':{'code':'internal_server_error','type':'server_error',
            'message':'synthetic-private-overload-detail'}}).encode()
        def exercise(relay,calls,request):
            with self.assertRaises(urllib.error.HTTPError) as first:request()
            self.assertEqual(first.exception.code,503)
            self.assertEqual(first.exception.headers.get('Retry-After'),'60')
            self.assertEqual(relay.attempts[0]['retry_after_seconds'],60)
            journal=[json.loads(l) for l in relay.retry_record_path.read_text().splitlines()]
            self.assertEqual(journal[0]['retry_after_seconds'],60)
            self.assertNotIn('synthetic-private',json.dumps(relay.attempts))
            self.assertIn(b'response.completed',request())
        with tempfile.TemporaryDirectory(prefix='retry-after-') as directory:
            self.assertEqual(Path(directory).resolve().parent,Path(tempfile.gettempdir()).resolve())
            self.run_case([(503,{'Retry-After':'60'},payload),COMPLETED],exercise,
                require_retry_authorization=True,upstream_total_timeout_secs=2,api_safe_tool_names=True,
                attempt_ledger_path=Path(directory)/'attempts.jsonl',ledger_identity='retry-delay-fixture')

    def test_permanent_account_error_cannot_be_retried_even_inside_http_503(self):
        payload = json.dumps({'error': {'code': 'insufficient_quota', 'type': 'server_error',
                                      'message': 'synthetic permanent rejection'}}).encode()
        def exercise(relay, calls, request):
            with self.assertRaises(urllib.error.HTTPError) as first:
                request()
            self.assertIsNone(first.exception.headers.get('x-relay-retry-authorized'))
            with self.assertRaises(urllib.error.HTTPError) as next_call:
                request()
            self.assertEqual(next_call.exception.code, 423)
            self.assertEqual(len(calls), 1)
            self.assertTrue(relay.non_retryable_unknown)
        with tempfile.TemporaryDirectory() as directory:
            self.run_case([(503, payload)], exercise, require_retry_authorization=True,
                          upstream_total_timeout_secs=2, api_safe_tool_names=True,
                          attempt_ledger_path=Path(directory)/'attempts.jsonl',
                          ledger_identity='permanent-http-error')

    def test_same_inference_retry_recovers_without_clearing_unknown_reservation(self):
        def exercise(relay, calls, request):
            request()
            self.assertTrue(relay.budget_unknown)
            self.assertFalse(relay.non_retryable_unknown)
            retained_input = relay.input_tokens_reserved
            self.assertIn(b'response.completed', request())
            self.assertEqual(calls[0], calls[1])
            self.assertEqual(relay.input_tokens_reserved, retained_input)
            self.assertEqual(relay.output_tokens_reserved, 16)
            self.assertEqual(relay.attempts[0]['state'], 'usage_unknown')
            self.assertTrue(relay.attempts[1]['retry_of_unknown_stream'])
            self.assertEqual(relay.retryable_stream_retries_used, 1)
            self.assertTrue(relay.retryable_stream_recovered)
            journal = [json.loads(line) for line in relay.retry_record_path.read_text().splitlines()]
            self.assertEqual(journal[0]['upstream_error_code_hint'], 'request_timeout')
            self.assertEqual(journal[0]['state'], 'usage_unknown')
            self.assertTrue(relay.attempts[0]['retry_record_durable'])
            request(input='next independent decision')
            self.assertEqual(len(calls), 3)
            self.assertTrue(relay.budget_unknown)
        self.run_case([DISCONNECTED, COMPLETED], exercise)

    def test_pre_response_408_and_5xx_are_recorded_before_retry_but_429_is_fenced(self):
        for status in [408, 500, 502, 503, 504, 429]:
            def exercise(relay, calls, request):
                with self.assertRaises(urllib.error.HTTPError) as first:
                    request()
                self.assertEqual(first.exception.code, 423 if status==408 and not relay.max_retryable_stream_retries else 502 if status==429 else 503)
                if status==429:
                    with self.assertRaises(urllib.error.HTTPError):request()
                    self.assertEqual(len(calls),1)
                else:
                    self.assertTrue(relay.attempts[0]['retry_record_durable'])
                    self.assertIn(b'response.completed',request())
                    self.assertEqual(calls[0],calls[1])
                    self.assertTrue(relay.budget_unknown)
                    self.assertEqual(relay.output_tokens_reserved,16)
            with self.subTest(status=status):
                self.run_case([(status,b'{}'),COMPLETED],exercise)

    def test_three_same_failures_fence_the_fourth_request(self):
        def exercise(relay, calls, request):
            for _ in range(3):
                request()
            with self.assertRaises(urllib.error.HTTPError) as blocked:
                request()
            self.assertEqual(blocked.exception.code, 423)
            self.assertEqual(len(calls), 3)
            self.assertTrue(relay.non_retryable_unknown)
            self.assertEqual(relay.retryable_stream_retries_used, 2)
            self.assertEqual(relay.output_tokens_reserved, 48)
        self.run_case([DISCONNECTED], exercise)

    def test_pending_retry_refuses_a_different_request(self):
        def exercise(relay, calls, request):
            request()
            with self.assertRaises(urllib.error.HTTPError) as blocked:
                request(input='changed request')
            self.assertEqual(blocked.exception.code, 423)
            self.assertEqual(len(calls), 1)
        self.run_case([DISCONNECTED], exercise)

    def test_retry_record_write_failure_stops_before_another_upstream_request(self):
        def exercise(relay, calls, request):
            def fail_record(_record):
                raise OSError('synthetic journal failure')
            relay._record_retry_evidence = fail_record
            request()
            with self.assertRaises(urllib.error.HTTPError):
                request()
            self.assertEqual(len(calls), 1)
            self.assertTrue(relay.non_retryable_unknown)
            self.assertTrue(relay.retry_record_write_failed)
        self.run_case([DISCONNECTED], exercise)

    def test_held_unknown_reservation_still_limits_future_admission(self):
        def exercise(relay, calls, request):
            request()
            request()
            request(input='protected next decision')
            with self.assertRaises(urllib.error.HTTPError) as blocked:
                request(input='new decision')
            self.assertEqual(blocked.exception.headers.get('X-Relay-Stop-Reason'), 'output_limit')
            self.assertEqual(len(calls), 3)
            self.assertEqual(relay.output_tokens_reserved, 16)
        full_output = event({'type': 'response.completed', 'response': {
            'usage': {'input_tokens': 3, 'output_tokens': 16}}})
        self.run_case([DISCONNECTED, full_output], exercise, max_output_tokens_total=48)

    def test_auth_error_never_becomes_retryable_and_error_text_is_not_logged(self):
        secret = 'synthetic-secret-do-not-export'
        payload = event({'type': 'error', 'error': {'code': 'invalid_api_key',
            'message': 'stream disconnected before completion ' + secret}})
        def exercise(relay, calls, request):
            request()
            with self.assertRaises(urllib.error.HTTPError):
                request()
            self.assertEqual(len(calls), 1)
            self.assertNotIn(secret, json.dumps(relay.attempts))
            self.assertEqual(relay.attempts[0]['upstream_error_code_hint'], 'invalid_api_key')
        self.run_case([payload], exercise)

    def test_hosted_tools_and_server_state_requests_do_not_qualify(self):
        for change in [{'tools': [{'type': 'web_search'}]}, {'store': True}, {'background': True}]:
            def exercise(relay, calls, request):
                request(**change)
                with self.assertRaises(urllib.error.HTTPError):
                    request(**change)
                self.assertEqual(len(calls), 1)
            with self.subTest(change=change):
                self.run_case([DISCONNECTED], exercise)

    def test_retry_policy_requires_the_trusted_buffering_boundary(self):
        with self.assertRaisesRegex(ValueError, 'buffered'):
            CredentialRelay(upstream='http://127.0.0.1:1/v1', credential='', model='fixture',
                api_protocol='responses', allow_unauthenticated_loopback=True,
                max_retryable_stream_retries=1)


if __name__ == '__main__':
    unittest.main()
