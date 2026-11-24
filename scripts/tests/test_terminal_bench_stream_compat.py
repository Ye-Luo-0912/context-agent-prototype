"""Real loopback HTTP compatibility and bounded extended retry regressions."""
import json
from pathlib import Path
import sys
import unittest

sys.path[:0] = [str(Path(__file__).resolve().parents[1]), str(Path(__file__).resolve().parent)]
from terminal_bench_pilot import run_autonomous_e2e as runner
from terminal_bench_pilot.credential_relay import inspect_attempt_ledger
from test_terminal_bench_retry_gate import fixture, sse, FAILED, COMPLETED


class StreamCompatibilityTests(unittest.TestCase):
    def test_explicit_completed_legacy_terminal_preserves_tool_and_usage(self):
        event = {'type': 'response.done', 'response': {'status': 'completed',
            'usage': {'input_tokens': 3, 'output_tokens': 1},
            'output': [{'type': 'function_call', 'call_id': 'original',
                        'name': 'local_tool', 'arguments': '{"value":1}'}]}}
        with fixture([sse(event)]) as case:
            result = case.request()
            self.assertEqual(result.status, 200)
            returned = json.loads(next(x[6:] for x in result.body.splitlines() if x.startswith(b'data: ')))
            self.assertEqual(returned['type'], 'response.completed')
            self.assertEqual(returned['response'], event['response'])
            self.assertEqual(case.relay.input_tokens_committed, 3)
            self.assertEqual(case.relay.attempts[0]['normalized_terminal_alias'], 'response.done')

    def test_event_field_supplies_missing_type_and_classifies_transient_failure(self):
        failed = b'event: error\r\ndata: {"error":{"code":"request_timeout","type":"server_error"}}\r\n\r\n'
        completed = b'event: response.completed\ndata: {"response":{"usage":{"input_tokens":3,"output_tokens":1}}}\n\n'
        with fixture([failed, completed], max_requests=6, max_retryable_stream_retries=3) as case:
            first = case.request()
            self.assertEqual(first.status, 503)
            self.assertIsNotNone(first.retry_authorized)
            self.assertEqual(case.relay.attempts[0]['response_terminal_event'], 'error')
            self.assertEqual(case.request().status, 200)
            self.assertEqual(case.calls[0], case.calls[1])
            self.assertEqual(case.relay.output_tokens_reserved, 16)

    def test_ambiguous_or_failed_terminal_never_becomes_success(self):
        events = [
            {'type': 'response.done', 'response': {}},
            {'type': 'response.done', 'response': {'status': 'in_progress'}},
            {'type': 'response.done', 'response': {'status': 'incomplete'}},
            {'type': 'response.completed', 'response': {'status': 'failed'}},
            {'type': 'response.completed', 'response': {'error': {'code': 'invalid_api_key'}}},
        ]
        for event in events:
            with self.subTest(event=event), fixture([sse(event)]) as case:
                reply = case.request()
                self.assertNotEqual(reply.status, 200)
                self.assertNotIn(b'response.completed', reply.body)
                self.assertEqual(case.relay.input_tokens_committed, 0)
                self.assertEqual(case.relay.output_tokens_reserved, 16)

    def test_event_header_cannot_override_a_conflicting_payload(self):
        body = b'event: response.completed\ndata: {"type":"error","error":{"code":"invalid_api_key"}}\n\n'
        with fixture([body]) as case:
            reply = case.request()
            self.assertNotEqual(reply.status, 200)
            self.assertIsNone(reply.retry_authorized)

    def test_durable_diagnostics_separate_gateway_error_without_exporting_message(self):
        secret = 'synthetic-secret-must-never-be-logged'
        body = sse({'type': 'error', 'error': {'code': 'request_timeout',
                    'type': 'server_error', 'message': secret}})
        with fixture([body]) as case:
            self.assertEqual(case.request().status, 503)
            rows = [json.loads(x) for x in (Path(case.directory.name)/'attempts.jsonl').read_text().splitlines()]
            terminal = next(x['data'] for x in rows if x['kind'] == 'finished')
            self.assertEqual(terminal['stream_failure_boundary'], 'gateway_error_event')
            self.assertGreaterEqual(terminal['attempt_elapsed_ms'], 0)
            self.assertGreaterEqual(terminal['upstream_idle_at_finish_ms'], 0)
            self.assertEqual(terminal['state'], 'usage_unknown')
            self.assertNotIn(secret, json.dumps(rows))

    def test_v7_recovers_after_old_six_failure_boundary_without_refunding_unknown(self):
        policy = runner.fixed_policy()
        self.assertEqual((policy['max_stream_retries_per_request'], policy['max_consecutive_unknown_attempts']), (10, 11))
        self.assertEqual((policy['max_attempts'], policy['max_retryable_stream_retries'], policy['agent_wall_seconds']), (460, 60, 28800))
        with fixture([FAILED] * 7 + [COMPLETED], max_requests=460,
                max_retryable_stream_retries=60, max_stream_retries_per_request=10,
                max_consecutive_unknown_attempts=11, stream_retry_base_delay_seconds=2) as case:
            for delay in (2, 4, 8, 16, 32, 60, 60):
                reply = case.request()
                self.assertEqual((reply.status, reply.retry_after), (503, str(delay)))
            self.assertEqual(case.request().status, 200)
            self.assertTrue(all(x == case.calls[0] for x in case.calls))
            self.assertEqual(case.relay.output_tokens_reserved, 7 * 16)
            self.assertEqual(case.relay.retryable_stream_retries_used, 7)
            case.relay.close()
            ledger = inspect_attempt_ledger(Path(case.directory.name)/'attempts.jsonl')
            self.assertEqual(ledger['attempts_admitted'], 8)
            self.assertEqual(len(ledger['unresolved_attempts']), 7)

    def test_v7_still_stops_at_eleven_failed_attempts(self):
        with fixture([FAILED] * 12, max_requests=460,
                max_retryable_stream_retries=60, max_stream_retries_per_request=10,
                max_consecutive_unknown_attempts=11, stream_retry_base_delay_seconds=2) as case:
            for _ in range(10):
                self.assertEqual(case.request().status, 503)
            reply = case.request()
            self.assertEqual(reply.status, 423)
            self.assertIsNone(reply.retry_authorized)
            self.assertEqual(case.call_count(), 11)
            self.assertEqual(case.relay.attempts[-1]['retry_stop_reason'], 'retry_request_limit')
            self.assertEqual(case.relay.output_tokens_reserved, 11 * 16)


if __name__ == '__main__':
    unittest.main()
