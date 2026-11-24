"""Actual HTTP regressions for the TB67 client-deadline/relay race.

The fixture is loopback-only and never executes a tool or calls a supplier.
Only the client's total deadline is shortened; the fake upstream continues
HTTP 200 SSE progress until the test releases its terminal response.
"""
from __future__ import annotations

from contextlib import contextmanager
from dataclasses import dataclass
import http.client
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
from pathlib import Path
import socket
import struct
import sys
import tempfile
import threading
import time
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from terminal_bench_pilot.credential_relay import CredentialRelay, inspect_attempt_ledger


def sse(value):
    return b'data: ' + json.dumps(value, separators=(',', ':')).encode() + b'\n\n'


PROGRESS = sse({'type': 'response.in_progress', 'response': {'status': 'in_progress'}})
COMPLETED = sse({'type': 'response.completed', 'response': {
    'usage': {'input_tokens': 3, 'output_tokens': 1}}})
FAILED = sse({'type': 'error', 'code': 'request_timeout', 'message':
    'stream disconnected before completion: stream closed before response.completed'})
OVERLOADED = sse({'type': 'error', 'code': 'server_is_overloaded', 'message':
    'Our servers are currently overloaded. Please try again later.'})
FUNCTION_OUTPUT = sse({'type': 'response.output_item.added', 'item': {
    'type': 'function_call', 'call_id': 'call_fixture', 'name': 'local_tool',
    'arguments': '{}'}})


@dataclass
class Reply:
    status: int | None
    body: bytes
    timed_out: bool
    reason: str | None
    retry_authorized: str | None
    retry_after: str | None = None


class HttpFixture:
    def __init__(self, scripts, **relay_options):
        self.scripts = scripts
        self.release = threading.Event()
        self.calls = []
        self.call_condition = threading.Condition()
        self.handlers_finished = 0
        self.handler_condition = threading.Condition()
        self.client_requests = 0
        self.directory = tempfile.TemporaryDirectory()
        fixture = self

        class Provider(BaseHTTPRequestHandler):
            protocol_version = 'HTTP/1.1'

            def log_message(self, *_):
                pass

            def do_POST(self):
                body = self.rfile.read(int(self.headers['Content-Length']))
                with fixture.call_condition:
                    fixture.calls.append(body)
                    number = len(fixture.calls)
                    fixture.call_condition.notify_all()
                script = fixture.scripts[min(number - 1, len(fixture.scripts) - 1)]
                status, script = script if isinstance(script, tuple) else (200, script)
                self.send_response(status)
                self.send_header('Content-Type', 'text/event-stream')
                self.send_header('Transfer-Encoding', 'chunked')
                self.send_header('Connection', 'close')
                self.end_headers()
                self.close_connection = True

                def chunk(payload):
                    self.wfile.write(f'{len(payload):x}\r\n'.encode() + payload + b'\r\n')
                    self.wfile.flush()

                try:
                    if script == 'held-completion':
                        deadline = time.monotonic() + 5
                        while not fixture.release.is_set() and time.monotonic() < deadline:
                            chunk(PROGRESS)
                            fixture.release.wait(.02)
                        chunk(COMPLETED)
                    else:
                        chunk(script)
                    self.wfile.write(b'0\r\n\r\n')
                    self.wfile.flush()
                except (BrokenPipeError, ConnectionResetError, ConnectionAbortedError):
                    # The old relay aborts the upstream read after a caller
                    # disconnect. That is evidence under test, not a fixture
                    # retry or another fake-provider inference.
                    pass

        self.server = ThreadingHTTPServer(('127.0.0.1', 0), Provider)
        self.server.daemon_threads = True
        self.server_thread = threading.Thread(
            target=self.server.serve_forever, kwargs={'poll_interval': .02}, daemon=True)
        options = {
            'upstream': f'http://127.0.0.1:{self.server.server_port}/v1',
            'credential': '', 'model': 'fixture', 'api_protocol': 'responses',
            'allow_unauthenticated_loopback': True,
            'api_safe_tool_names': True,
            # This existing path really buffers response frames; it is not
            # merely a caller-supplied statement that streaming is harmless.
            'repair_missing_tool_call_ids': True,
            'buffered_inference_only': True,
            'require_retry_authorization': True,
            'upstream_total_timeout_secs': 1,
            'max_requests': 6, 'max_output_tokens': 16,
            'max_retryable_stream_retries': 2,
            'retry_record_path': Path(self.directory.name) / 'retry.jsonl',
            'attempt_ledger_path': Path(self.directory.name) / 'attempts.jsonl',
            'ledger_identity': 'relay-retry-gate-fixture',
        }
        options.update(relay_options)
        try:
            self.relay = CredentialRelay(**options)
        except BaseException:
            self.server.server_close()
            self.directory.cleanup()
            raise
        self.server_thread.start()
        handler_class = self.relay.server.RequestHandlerClass
        original_finish = handler_class.finish

        def observed_finish(handler):
            try:
                return original_finish(handler)
            finally:
                with fixture.handler_condition:
                    fixture.handlers_finished += 1
                    fixture.handler_condition.notify_all()

        # Observe the real HTTP handler's lifecycle without replacing any
        # admission, provider read, journal or response-delivery operation.
        handler_class.finish = observed_finish

    def call_count(self):
        with self.call_condition:
            return len(self.calls)

    def wait_calls(self, count):
        with self.call_condition:
            return self.call_condition.wait_for(lambda: len(self.calls) >= count, timeout=2)

    def wait_idle(self):
        with self.relay.idle:
            return self.relay.idle.wait_for(lambda: self.relay.active_calls == 0, timeout=3)

    def wait_handlers(self, count):
        with self.handler_condition:
            return self.handler_condition.wait_for(
                lambda: self.handlers_finished >= count, timeout=3)

    def request(self, *, input='synthetic', total_deadline=2, **change):
        value = {'model': 'fixture', 'stream': True, 'store': False,
            'background': False, 'max_output_tokens': 16, 'input': input,
            'tools': [{'type': 'function', 'name': 'local_tool'}]}
        value.update(change)
        body = json.dumps(value, separators=(',', ':')).encode()
        connection = http.client.HTTPConnection(
            self.relay.server.server_address[0], self.relay.server.server_port,
            timeout=total_deadline)
        deadline = time.monotonic() + total_deadline
        status, payload, reason, retry_authorized = None, bytearray(), None, None
        retry_after = None
        response = None
        wire_socket = None
        timed_out = False
        try:
            self.client_requests += 1
            connection.request('POST', '/v1/responses', body=body,
                headers={'Authorization': 'Bearer ' + self.relay.token,
                    'Content-Type': 'application/json'})
            wire_socket = connection.sock
            response = connection.getresponse()
            status = response.status
            reason = response.getheader('X-Relay-Stop-Reason')
            retry_authorized = response.getheader('X-Relay-Retry-Authorized')
            retry_after = response.getheader('Retry-After')
            while time.monotonic() < deadline:
                part = response.read1(16384)
                if not part:
                    return Reply(status, bytes(payload), False, reason, retry_authorized, retry_after)
                payload.extend(part)
            timed_out = True
            return Reply(status, bytes(payload), True, reason, retry_authorized, retry_after)
        except (TimeoutError, socket.timeout):
            timed_out = True
            return Reply(status, bytes(payload), True, reason, retry_authorized, retry_after)
        finally:
            if timed_out and wire_socket is not None:
                # Make a timed-out real caller definitively stop accepting
                # output, instead of relying on delayed FIN/GC behaviour.
                try:
                    wire_socket.setsockopt(socket.SOL_SOCKET, socket.SO_LINGER,
                        struct.pack('hh' if sys.platform == 'win32' else 'ii', 1, 0))
                except OSError:
                    pass
            if response is not None:
                response.close()
            connection.close()

    def close(self):
        self.release.set()
        self.wait_idle()
        self.wait_handlers(self.client_requests)
        self.relay.close()
        self.server.shutdown()
        self.server.server_close()
        self.server_thread.join(timeout=2)
        self.directory.cleanup()


@contextmanager
def fixture(scripts, **options):
    value = HttpFixture(scripts, **options)
    try:
        yield value
    finally:
        value.close()


class RetryGateTests(unittest.TestCase):
    def test_retry_cooldown_requires_a_bounded_integer(self):
        for value in (-1, True, 1.5, 61):
            with self.subTest(value=value), self.assertRaises(ValueError):
                CredentialRelay(upstream='http://127.0.0.1:1/v1', credential='', model='fixture',
                    allow_unauthenticated_loopback=True, stream_retry_base_delay_seconds=value)

    def test_outage_recovery_passes_three_failed_attempts_then_settles_without_refund(self):
        with fixture([FAILED] * 3 + [COMPLETED], max_requests=12,
                max_retryable_stream_retries=60, max_stream_retries_per_request=5,
                max_consecutive_unknown_attempts=6, stream_retry_base_delay_seconds=2) as case:
            for delay in (2, 4, 8):
                reply = case.request()
                self.assertEqual((reply.status, reply.body, reply.retry_after), (503, b'', str(delay)))
                self.assertIsNotNone(reply.retry_authorized)
            self.assertEqual(case.request().status, 200)
            self.assertEqual(case.call_count(), 4)
            self.assertEqual(case.relay.retryable_stream_retries_used, 3)
            self.assertEqual(case.relay.output_tokens_reserved, 48)
            self.assertEqual(case.relay.consecutive_unknown_attempts, 0)
            rows = [json.loads(line) for line in (Path(case.directory.name) / 'retry.jsonl').read_text().splitlines()]
            self.assertEqual([r['retry_after_seconds'] for r in rows], [2, 4, 8])
            case.relay.close()
            ledger = inspect_attempt_ledger(Path(case.directory.name) / 'attempts.jsonl')
            self.assertEqual(ledger['limits']['stream_retry_base_delay_seconds'], 2)
            self.assertEqual(ledger['attempts_admitted'], 4)
            self.assertEqual(len(ledger['unresolved_attempts']), 3)
            self.assertEqual(ledger['output_tokens_reserved'], 48)

    def test_outage_recovery_still_stops_after_five_retries_and_keeps_every_unknown(self):
        with fixture([FAILED], max_requests=20, max_retryable_stream_retries=60,
                max_stream_retries_per_request=5, max_consecutive_unknown_attempts=6,
                stream_retry_base_delay_seconds=2) as case:
            for delay in (2, 4, 8, 16, 32):
                reply = case.request()
                self.assertEqual(reply.retry_after, str(delay))
                self.assertIsNotNone(reply.retry_authorized)
            final = case.request()
            self.assertEqual((final.status, final.reason, final.retry_authorized),
                (423, 'retry_request_limit', None))
            self.assertEqual(case.request().status, 423)
            self.assertEqual(case.call_count(), 6)
            self.assertEqual(case.relay.output_tokens_reserved, 96)
            self.assertEqual(case.relay.retryable_stream_retries_used, 5)
            path = Path(case.directory.name) / 'snapshot.json'
            case.relay.save_snapshot(path)
            self.assertEqual(json.loads(path.read_text())['stream_retry_base_delay_seconds'], 2)

    def test_outage_recovery_preserves_output_headroom_before_using_extra_retries(self):
        with fixture([FAILED], max_requests=20, max_retryable_stream_retries=60,
                max_stream_retries_per_request=5, max_consecutive_unknown_attempts=6,
                max_output_tokens_total=48, stream_retry_base_delay_seconds=2) as case:
            self.assertIsNotNone(case.request().retry_authorized)
            stopped = case.request()
            self.assertEqual((stopped.status, stopped.reason), (423, 'retry_output_headroom'))
            self.assertEqual(case.call_count(), 2)
            self.assertEqual(case.relay.output_tokens_reserved, 32)

    def test_outage_cooldown_never_shortens_overload_wait_or_exceeds_native_delay_cap(self):
        for base, expected in ((2, [5, 5, 8]), (60, [60, 60, 60])):
            with self.subTest(base=base), fixture([OVERLOADED], max_requests=12,
                    max_retryable_stream_retries=60, max_stream_retries_per_request=5,
                    max_consecutive_unknown_attempts=6, stream_retry_base_delay_seconds=base) as case:
                for delay in expected:
                    self.assertEqual(case.request().retry_after, str(delay))

    def test_outage_cooldown_does_not_authorize_permanent_errors(self):
        permanent = sse({'type': 'response.failed', 'response': {'error': {
            'code': 'invalid_api_key', 'type': 'authentication_error', 'message': 'fixture'}}})
        with fixture([permanent], max_requests=12, max_retryable_stream_retries=60,
                max_stream_retries_per_request=5, max_consecutive_unknown_attempts=6,
                stream_retry_base_delay_seconds=2) as case:
            reply = case.request()
            self.assertIsNone(reply.retry_authorized)
            self.assertIsNone(reply.retry_after)
            self.assertEqual(case.request().status, 423)
            self.assertEqual(case.call_count(), 1)

    def test_retry_outage_and_headroom_limits_require_bounded_positive_integers(self):
        for key, values in [('max_consecutive_unknown_attempts', [0, True, 1.5, 10001]),
                            ('retry_headroom_requests', [0, True, 1.5, 17])]:
            for value in values:
                with self.subTest(key=key, value=value), self.assertRaises(ValueError):
                    CredentialRelay(upstream='http://127.0.0.1:1/v1', credential='', model='fixture',
                        allow_unauthenticated_loopback=True, **{key: value})

    def test_default_request_ceiling_and_durable_breaker_keep_all_failed_reservations(self):
        with fixture([FAILED], max_requests=460, max_retryable_stream_retries=60) as case:
            for _ in range(2):
                self.assertIsNotNone(case.request().retry_authorized)
            stopped = case.request()
            self.assertEqual((stopped.status, stopped.reason, stopped.retry_authorized),
                (423, 'retry_request_limit', None))
            self.assertEqual(case.call_count(), 3)
            # Changing the payload cannot reset a failed logical request.
            self.assertEqual(case.request(input='different').reason, 'retry_request_limit')
            self.assertEqual(case.call_count(), 3)
            root = Path(case.directory.name)
            rows = [json.loads(line) for line in (root / 'retry.jsonl').read_text().splitlines()]
            self.assertEqual(len(rows), 3)
            self.assertEqual(rows[-1]['retry_stop_reason'], 'retry_request_limit')
            self.assertFalse(rows[-1]['retryable_unknown_stream'])
            self.assertEqual([row['logical_request_index'] for row in rows], [1, 1, 1])
            case.relay.close()
            recovered = inspect_attempt_ledger(root / 'attempts.jsonl')
            self.assertTrue(recovered['attempt_count_complete'])
            self.assertFalse(recovered['usage_complete'])
            self.assertEqual(recovered['attempts_admitted'], 3)
            self.assertEqual(recovered['output_tokens_reserved'], 48)
            self.assertEqual(recovered['input_tokens_reserved'], case.relay.input_tokens_reserved)
            self.assertEqual(recovered['limits']['max_stream_retries_per_request'], 2)
            self.assertEqual(recovered['unresolved_attempts'][-1]['retry_stop_reason'], 'retry_request_limit')
            path = root / 'receipt.json'
            case.relay.save_receipt(path)
            receipt = json.loads(path.read_text())
            self.assertEqual(receipt['retry_admission_stop_reason'], 'retry_request_limit')

    def test_settled_recovery_resets_request_and_streak_but_never_refunds_old_unknowns(self):
        with fixture([FAILED, COMPLETED, FAILED, COMPLETED], max_requests=8,
                     max_retryable_stream_retries=3) as case:
            self.assertIsNotNone(case.request().retry_authorized)
            held = case.relay.input_tokens_reserved
            self.assertEqual(case.request().status, 200)
            self.assertEqual(case.relay.consecutive_unknown_attempts, 0)
            self.assertIsNotNone(case.request(input='new request').retry_authorized)
            self.assertEqual(case.request(input='new request').status, 200)
            self.assertGreater(case.relay.input_tokens_reserved, held)
            self.assertEqual(case.relay.output_tokens_reserved, 32)
            self.assertEqual(case.relay.retryable_stream_retries_used, 2)
            self.assertEqual([row['logical_request_index'] for row in case.relay.attempts], [1, 1, 2, 2])
            self.assertEqual([row['stream_retry_chain_index'] for row in case.relay.attempts], [0, 1, 0, 1])
            self.assertEqual([row['consecutive_unknown_attempts'] for row in case.relay.attempts], [1, 0, 1, 0])

    def test_run_retry_credits_do_not_reset_after_a_successful_logical_request(self):
        with fixture([FAILED, COMPLETED, FAILED], max_requests=10,
                     max_retryable_stream_retries=1) as case:
            self.assertIsNotNone(case.request().retry_authorized)
            self.assertEqual(case.request().status, 200)
            stopped = case.request(input='second logical request')
            self.assertEqual(stopped.reason, 'retry_run_limit')
            self.assertIsNone(stopped.retry_authorized)
            self.assertEqual(case.relay.retryable_stream_retries_used, 1)
            self.assertEqual(case.relay.output_tokens_reserved, 32)
            self.assertEqual(case.call_count(), 3)

    def test_zero_remaining_retry_credit_allows_initial_inference_but_never_a_reissue(self):
        with fixture([COMPLETED, FAILED], max_requests=10, max_retryable_stream_retries=0) as case:
            self.assertEqual(case.request().status, 200)
            stopped = case.request(input='next decision')
            self.assertEqual(stopped.reason, 'retry_run_limit')
            self.assertIsNone(stopped.retry_authorized)
            self.assertEqual(case.request(input='next decision').status, 423)
            self.assertEqual(case.call_count(), 2)
            self.assertEqual(case.relay.retryable_stream_retries_used, 0)
            self.assertEqual(case.relay.output_tokens_reserved, 16)

    def test_input_and_attempt_pressure_stop_before_spending_next_request_headroom(self):
        for options, reason in [({'max_input_tokens_total': 8192}, 'retry_input_headroom'),
                                ({'max_requests': 2}, 'retry_attempt_headroom')]:
            with self.subTest(reason=reason), fixture([FAILED], **options) as case:
                stopped = case.request()
                self.assertEqual(stopped.reason, reason)
                self.assertIsNone(stopped.retry_authorized)
                self.assertEqual(case.call_count(), 1)
                self.assertGreater(case.relay.input_tokens_reserved, 0)
                self.assertEqual(case.relay.output_tokens_reserved, 16)

    def test_http_rate_limit_and_server_errors_cannot_bypass_logical_retry_ceiling_with_usage(self):
        for status, code in [(429, 'rate_limit_exceeded'), (500, 'server_error')]:
            error = json.dumps({'error': {'code': code},
                'usage': {'input_tokens': 1, 'output_tokens': 0}}).encode()
            with self.subTest(status=status), fixture([(status, error)], max_requests=20,
                    max_retryable_stream_retries=10) as case:
                for _ in range(2):
                    self.assertIsNotNone(case.request().retry_authorized)
                stopped = case.request()
                self.assertEqual(stopped.reason, 'retry_request_limit')
                self.assertIsNone(stopped.retry_authorized)
                self.assertEqual(case.call_count(), 3)
                self.assertEqual(case.relay.output_tokens_reserved, 48)

    def test_unknown_breaker_stops_outage_even_with_large_request_and_run_allowances(self):
        with fixture([FAILED] * 9 + [COMPLETED], max_requests=12,
                     max_retryable_stream_retries=11,
                     max_stream_retries_per_request=11) as case:
            for _ in range(2):
                reply = case.request()
                self.assertEqual(reply.status, 503)
                self.assertIsNotNone(reply.retry_authorized)
            reply = case.request()
            self.assertEqual(reply.status, 423)
            self.assertEqual(reply.reason, 'retry_unknown_streak_limit')
            self.assertIsNone(reply.retry_authorized)
            self.assertEqual(case.call_count(), 3)
            self.assertEqual(len(set(case.calls)), 1)
            self.assertEqual(case.relay.retryable_stream_retries_used, 2)
            self.assertEqual(case.relay.output_tokens_reserved, 3 * 16)
            self.assertTrue(case.relay.non_retryable_unknown)
            self.assertTrue(case.relay.budget_unknown)

    def test_retry_preserves_one_future_request_before_unknowns_fill_output_budget(self):
        with fixture([FAILED], max_requests=12, max_output_tokens_total=48,
                     max_retryable_stream_retries=11,
                     max_stream_retries_per_request=11) as case:
            self.assertIsNotNone(case.request().retry_authorized)
            final = case.request()
            self.assertEqual(final.status, 423)
            self.assertEqual(final.reason, 'retry_output_headroom')
            self.assertIsNone(final.retry_authorized)
            self.assertEqual(case.call_count(), 2)
            self.assertEqual(case.relay.output_tokens_reserved, 32)

    def test_missing_overload_code_can_use_exact_known_message_but_other_unknowns_cannot(self):
        for code, message, expected in [
            (None, 'Our servers are currently overloaded. Please try again later.', True),
            ('unrecognized_error', 'Our servers are currently overloaded. Please try again later.', False),
            (None, 'something failed, please retry', False),
        ]:
            with self.subTest(code=code, message=message), fixture([
                    sse({'type':'error','code':code,'message':message}), COMPLETED]) as case:
                first = case.request()
                self.assertEqual(first.retry_authorized is not None, expected)
                if expected:
                    self.assertEqual(first.status, 503)
                    self.assertIn(b'response.completed', case.request().body)
                    self.assertEqual(case.call_count(), 2)
                else:
                    self.assertEqual(case.request().status, 423)
                    self.assertEqual(case.call_count(), 1)

    def test_overload_wording_never_reclassifies_auth_quota_or_request_errors(self):
        for code in ['invalid_api_key','insufficient_quota','invalid_request_error',
                     'context_length_exceeded','model_not_found','project_spend_limit_exceeded',
                     'organization_spend_limit_exceeded','organization_usage_limit_exceeded']:
            with self.subTest(code=code), fixture([sse({'type':'error', 'code':code,
                    'message':'Our servers are currently overloaded. Please try again later.'})]) as case:
                self.assertIsNone(case.request().retry_authorized)
                self.assertEqual(case.request().status, 423)
                self.assertEqual(case.call_count(), 1)
        with fixture([sse({'type':'error','error':{'type':'insufficient_quota',
                'message':'Our servers are currently overloaded. Please try again later.'}})]) as case:
            self.assertIsNone(case.request().retry_authorized)
            self.assertEqual(case.request().status, 423)

    def test_overload_retry_is_bounded_and_does_not_deliver_buffered_tool_proposals(self):
        with fixture([FUNCTION_OUTPUT + OVERLOADED]) as case:
            for _ in range(2):
                reply=case.request()
                self.assertEqual(reply.status,503)
                self.assertNotIn(b'call_fixture',reply.body)
                self.assertIsNotNone(reply.retry_authorized)
            self.assertIsNone(case.request().retry_authorized)
            self.assertEqual(case.request().status,423)
            self.assertEqual(case.call_count(),3)
            self.assertEqual(case.relay.retryable_stream_retries_used,2)
            self.assertEqual(case.relay.output_tokens_reserved,48)
            self.assertTrue(case.relay.non_retryable_unknown)

    def test_overload_cannot_authorize_hosted_or_stateful_inference(self):
        for change in [{'store':True},{'background':True},{'previous_response_id':'resp_old'},
                       {'tools':[{'type':'web_search'}]}]:
            with self.subTest(change=change), fixture([OVERLOADED]) as case:
                first=case.request(**change)
                self.assertIsNone(first.retry_authorized)
                self.assertEqual(first.status,400)
                self.assertEqual(case.request(**change).status,400)
                self.assertEqual(case.call_count(),0,
                    'unsafe inference must be rejected before any upstream request')

    def test_overloaded_stream_error_is_durable_and_recovers_with_unknown_cost_retained(self):
        with fixture([PROGRESS + OVERLOADED, COMPLETED]) as case:
            first = case.request()
            self.assertEqual(first.status, 503)
            self.assertEqual(first.retry_authorized, 'buffered_function_inference_v1')
            self.assertTrue(case.wait_idle())
            failed = case.relay.attempts[0]
            self.assertEqual(failed['upstream_error_code_hint'], 'server_is_overloaded')
            self.assertEqual(failed['upstream_error_message_class'], 'server_overloaded')
            self.assertEqual(failed['forwarded_response_bytes'], 0)
            self.assertTrue(failed['retry_record_durable'])
            ledger = [json.loads(line) for line in
                (Path(case.directory.name) / 'attempts.jsonl').read_text().splitlines()]
            self.assertEqual(ledger[-1]['kind'], 'finished')
            self.assertTrue(ledger[-1]['data']['retry_record_durable'])
            held_input = case.relay.input_tokens_reserved
            second = case.request()
            self.assertIn(b'response.completed', second.body)
            self.assertEqual(case.calls[0], case.calls[1])
            self.assertEqual(case.relay.retryable_stream_retries_used, 1)
            self.assertEqual(case.relay.input_tokens_reserved, held_input)
            self.assertEqual(case.relay.output_tokens_reserved, 16)
            self.assertTrue(case.relay.budget_unknown)
            self.assertFalse(case.relay.non_retryable_unknown)

    def test_same_body_deadline_resend_cannot_duplicate_active_inference(self):
        with fixture(['held-completion']) as case:
            first = case.request(total_deadline=.1)
            self.assertTrue(first.timed_out)
            self.assertTrue(case.wait_calls(1))
            with case.relay.lock:
                self.assertEqual(case.relay.active_calls, 1)
                self.assertFalse(case.relay.budget_unknown)
            second = case.request(total_deadline=.1)
            self.assertEqual(case.call_count(), 1,
                'client deadline resend started a second inference before the first settled')
            self.assertEqual(second.status, 423)
            self.assertEqual(second.reason, 'request_in_flight')
            self.assertIsNone(second.retry_authorized)
            self.assertEqual(len(case.relay.attempts), 1)

    def test_different_body_is_not_admitted_while_original_inference_is_active(self):
        with fixture(['held-completion']) as case:
            self.assertTrue(case.request(total_deadline=.1).timed_out)
            self.assertTrue(case.wait_calls(1))
            reply = case.request(input='different decision', total_deadline=.1)
            self.assertEqual(case.call_count(), 1)
            self.assertEqual(reply.status, 423)
            self.assertEqual(reply.reason, 'request_in_flight')
            self.assertIsNone(reply.retry_authorized)

    def test_late_completed_usage_is_accounted_after_client_deadline(self):
        with fixture(['held-completion']) as case:
            self.assertTrue(case.request(total_deadline=.1).timed_out)
            self.assertTrue(case.wait_calls(1))
            case.release.set()
            self.assertTrue(case.wait_idle())
            self.assertTrue(case.wait_handlers(1))
            with case.relay.lock:
                self.assertEqual(case.relay.attempts[0]['state'], 'completed')
                self.assertEqual(case.relay.input_tokens_committed, 3)
                self.assertEqual(case.relay.output_tokens_committed, 1)
                self.assertEqual(case.relay.input_tokens_reserved, 0)
                self.assertEqual(case.relay.output_tokens_reserved, 0)
                self.assertTrue(case.relay.attempts[0]['delivery_failed'])
            self.assertEqual(case.call_count(), 1)

    def test_delivered_function_output_never_grants_unknown_retry(self):
        with fixture([FUNCTION_OUTPUT + FAILED], repair_missing_tool_call_ids=False,
                buffered_inference_only=False, max_retryable_stream_retries=0,
                require_retry_authorization=False) as case:
            first = case.request()
            self.assertIn(b'call_fixture', first.body)
            self.assertTrue(case.wait_idle())
            second = case.request()
            self.assertEqual(second.status, 423)
            self.assertIsNone(second.retry_authorized)
            self.assertEqual(case.call_count(), 1)
            self.assertTrue(case.relay.non_retryable_unknown)
            self.assertEqual(case.relay.output_tokens_reserved, 16)

    def test_retry_journal_write_failure_preserves_reservation_and_fences_reissue(self):
        with fixture([FAILED]) as case:
            def fail_record(_):
                raise OSError('fixture durable journal write failed')
            case.relay._record_retry_evidence = fail_record
            case.request()
            self.assertTrue(case.wait_idle())
            held_input = case.relay.input_tokens_reserved
            self.assertGreater(held_input, 0)
            self.assertTrue(case.relay.retry_record_write_failed)
            self.assertTrue(case.relay.non_retryable_unknown)
            second = case.request()
            self.assertEqual(second.status, 423)
            self.assertIsNone(second.retry_authorized)
            self.assertEqual(case.call_count(), 1)
            self.assertEqual(case.relay.input_tokens_reserved, held_input)
            self.assertEqual(case.relay.output_tokens_reserved, 16)

    def test_durable_qualified_retry_keeps_unknown_cost_in_next_budget_admission(self):
        full_output = sse({'type': 'response.completed', 'response': {
            'usage': {'input_tokens': 3, 'output_tokens': 16}}})
        with fixture([FAILED, full_output], max_output_tokens_total=48) as case:
            first = case.request()
            self.assertTrue(case.wait_idle())
            held_input = case.relay.input_tokens_reserved
            self.assertTrue(case.relay.attempts[0]['retry_record_durable'])
            self.assertEqual(first.status, 503)
            self.assertEqual(first.retry_authorized, 'buffered_function_inference_v1')
            journal = [json.loads(line) for line in case.relay.retry_record_path.read_text().splitlines()]
            ledger_path = Path(case.directory.name) / 'attempts.jsonl'
            ledger = [json.loads(line) for line in ledger_path.read_text().splitlines()]
            admission = next(row for row in ledger if row['kind'] == 'admitted')
            terminal = next(row for row in ledger if row['kind'] == 'finished')
            self.assertEqual(journal[0]['attempt'], admission['data']['attempt'])
            self.assertEqual(admission['data']['request_sha256'], case.relay.attempts[0]['request_sha256'])
            self.assertTrue(terminal['data']['retry_record_durable'])
            self.assertIn(b'response.completed', case.request().body)
            self.assertTrue(case.wait_idle())
            self.assertEqual(case.calls[0], case.calls[1])
            self.assertEqual(case.relay.input_tokens_reserved, held_input)
            self.assertEqual(case.relay.output_tokens_reserved, 16)
            self.assertTrue(case.relay.budget_unknown)
            self.assertEqual(case.request(input='next decision').status, 200)
            next_reply = case.request(input='over budget decision')
            self.assertEqual(next_reply.reason, 'output_limit')
            self.assertEqual(case.call_count(), 3)

    def test_total_deadline_cuts_off_continuous_progress_and_authorizes_only_durable_retry(self):
        with fixture(['held-completion'], upstream_total_timeout_secs=.2) as case:
            reply = case.request()
            self.assertEqual(reply.status, 503)
            self.assertEqual(reply.retry_authorized, 'buffered_function_inference_v1')
            self.assertNotIn(b'response.in_progress', reply.body)
            self.assertTrue(case.wait_idle())
            self.assertEqual(case.call_count(), 1)
            self.assertTrue(case.relay.attempts[0]['retry_record_durable'])
            self.assertTrue(case.relay.budget_unknown)
            self.assertEqual(case.relay.output_tokens_reserved, 16)
            self.assertGreater(case.relay.input_tokens_reserved, 0)

    def test_trusted_buffer_never_delivers_partial_function_output_before_failure(self):
        with fixture([FUNCTION_OUTPUT + FAILED]) as case:
            reply = case.request()
            self.assertEqual(reply.status, 503)
            self.assertEqual(reply.retry_authorized, 'buffered_function_inference_v1')
            self.assertNotIn(b'call_fixture', reply.body)
            self.assertTrue(case.wait_idle())
            self.assertEqual(case.relay.output_tokens_reserved, 16)

    def test_terminal_ledger_failure_cannot_issue_retry_authorization(self):
        with fixture([FAILED]) as case:
            original_append = case.relay.attempt_ledger.append

            def fail_terminal(kind, data):
                if kind == 'finished':
                    raise OSError('fixture terminal ledger fsync failed')
                return original_append(kind, data)

            case.relay.attempt_ledger.append = fail_terminal
            first = case.request()
            self.assertIsNone(first.retry_authorized)
            self.assertTrue(case.wait_idle())
            self.assertTrue(case.relay.ledger_write_failed)
            self.assertTrue(case.relay.non_retryable_unknown)
            self.assertEqual(case.relay.output_tokens_reserved, 16)
            self.assertGreater(case.relay.input_tokens_reserved, 0)
            next_reply = case.request()
            self.assertEqual(next_reply.status, 423)
            self.assertIsNone(next_reply.retry_authorized)
            self.assertEqual(case.call_count(), 1)

    def test_server_state_or_hosted_tool_shape_is_rejected_before_any_forward(self):
        for change in ({'store': True}, {'background': True},
                {'previous_response_id': 'prior_fixture'},
                {'tools': [{'type': 'web_search'}]}):
            with self.subTest(change=change), fixture([FAILED]) as case:
                first = case.request(**change)
                self.assertEqual(first.status, 400)
                self.assertEqual(first.reason, 'unsafe_inference_boundary')
                self.assertIsNone(first.retry_authorized)
                self.assertTrue(case.wait_idle())
                self.assertFalse(case.relay.budget_unknown)
                self.assertEqual(case.relay.attempts, [])
                self.assertEqual(case.relay.input_tokens_reserved, 0)
                self.assertEqual(case.relay.output_tokens_reserved, 0)
                next_reply = case.request(**change)
                self.assertEqual(next_reply.status, 400)
                self.assertIsNone(next_reply.retry_authorized)
                self.assertEqual(case.call_count(), 0)


if __name__ == '__main__':
    unittest.main()
