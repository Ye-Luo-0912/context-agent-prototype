import json
import http.client
from pathlib import Path
import subprocess
import sys
import tempfile
import threading
import time
import unittest
import urllib.error
import urllib.request
from concurrent.futures import ThreadPoolExecutor
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.parse import urlsplit

SCRIPTS = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(SCRIPTS))
from terminal_bench_pilot.credential_relay import CredentialRelay, cache_usage_observation, inspect_attempt_ledger
from product_trial import route_totals


COMPLETED = b'data: ' + json.dumps({'type': 'response.completed', 'response': {
    'usage': {'input_tokens': 3, 'output_tokens': 2,
        'input_tokens_details': {'cached_tokens': 1},
        'opencode': {'billing_source': 'go', 'allowance': '0.0042'},
        'cost': 0.008}}}).encode() + b'\n\n'
FAILED = b'data: ' + json.dumps({'type': 'error', 'code': 'request_timeout',
    'message': 'stream disconnected before completion: stream closed before response.completed'}).encode() + b'\n\n'


def request(base_url, token, prompt='PRIVATE_SYNTHETIC_PROMPT'):
    req = urllib.request.Request(base_url + '/responses',
        data=json.dumps({'model': 'fixture', 'stream': True, 'store': False,
            'max_output_tokens': 16, 'input': prompt,
            'tools': [{'type': 'function', 'name': 'local_tool'}]}).encode(),
        headers={'Authorization': 'Bearer ' + token})
    with urllib.request.urlopen(req, timeout=5) as response:
        return response.read()


class AttemptLedgerTests(unittest.TestCase):
    def budget_status(self, relay, token=None, wire_reservation=False):
        headers = {'Authorization': 'Bearer ' + (relay.token if token is None else token)}
        if wire_reservation:
            headers['x-focus-input-reservation'] = 'body-bytes-v1'
        request = urllib.request.Request(relay.base_url + '/budget-status',
            headers=headers)
        with urllib.request.urlopen(request, timeout=5) as response:
            self.assertEqual(response.headers['Cache-Control'], 'no-store')
            return json.loads(response.read())

    def test_cumulative_budget_status_is_authenticated_read_only_and_does_not_double_count_cache(self):
        def check(relay, root, calls, admitted, call):
            call()
            ledger_before = (root / 'ledger.jsonl').read_bytes()
            with self.assertRaises(urllib.error.HTTPError) as denied:
                self.budget_status(relay, 'not-the-window-token')
            self.assertEqual(denied.exception.code, 401)
            first = self.budget_status(relay)
            second = self.budget_status(relay)
            self.assertEqual(first, second)
            self.assertNotIn('input_reservation_overhead_bytes', first)
            sized = self.budget_status(relay, wire_reservation=True)
            self.assertEqual(sized.pop('input_reservation_overhead_bytes'), 4096)
            self.assertEqual(sized, first)
            self.assertEqual(first['input_committed'], 3)
            self.assertEqual(first['output_committed'], 2)
            self.assertEqual(first['input_reserved'], 0)
            self.assertEqual(first['unknown_requests'], 0)
            self.assertEqual(first['requests_used'], 1)
            self.assertEqual(first['input_limit'], 10000)
            self.assertEqual(first['output_limit'], 100)
            self.assertEqual(len(first['scope']), 32)
            self.assertEqual((root / 'ledger.jsonl').read_bytes(), ledger_before)
            self.assertEqual(len(calls), 1)
            self.assertNotIn('PRIVATE_SYNTHETIC_PROMPT', json.dumps(first))
            self.assertNotIn(relay.token, json.dumps(first))
            request(relay.base_url,relay.token,prompt='x')
            with relay.idle:
                self.assertTrue(relay.idle.wait_for(lambda:relay.active_calls==0,timeout=3))
            smaller=self.budget_status(relay)
            self.assertLess(relay.attempts[-1]['input_tokens_reservation'],first['observed_input_reservation_peak'])
            self.assertEqual(smaller['observed_input_reservation_peak'],first['observed_input_reservation_peak'])
        self.exercise(check, max_input_tokens_total=10000, max_output_tokens_total=100)

    def test_only_byte_preserving_route_rewrites_can_quote_the_reservation(self):
        def check_unbounded(relay, root, calls, admitted, call):
            value = self.budget_status(relay, wire_reservation=True)
            self.assertNotIn('input_reservation_overhead_bytes', value)
        self.exercise(check_unbounded, max_input_tokens_total=10000, api_safe_tool_names=True)

        def check_bounded_model_route(relay, root, calls, admitted, call):
            value = self.budget_status(relay, wire_reservation=True)
            overhead = value.get('input_reservation_overhead_bytes')
            self.assertIsInstance(overhead, int)
            self.assertEqual(overhead, 4096 + len("rewritten") - len(relay.model))
            call()
            with relay.idle:
                self.assertTrue(relay.idle.wait_for(lambda: relay.active_calls == 0, timeout=3))
            # Reported overhead stays constant across snapshots and strictly bounds
            # the rewritten reservation relative to incoming wire bytes.
            after = self.budget_status(relay, wire_reservation=True)
            self.assertEqual(after.get('input_reservation_overhead_bytes'), overhead)
            self.assertGreater(relay.attempts[-1]['input_tokens_reservation'], 0)
        self.exercise(check_bounded_model_route, max_input_tokens_total=10000, upstream_model='rewritten')

    def test_cumulative_budget_status_keeps_unknown_reservations_and_ledger_failure_is_unavailable(self):
        def check(relay, root, calls, admitted, call):
            call()
            before = (root / 'ledger.jsonl').read_bytes()
            value = self.budget_status(relay)
            self.assertEqual(value['unknown_requests'], 1)
            self.assertGreater(value['unknown_input_reserved'], 0)
            self.assertEqual(value['input_reserved'], value['unknown_input_reserved'])
            self.assertEqual(value['output_reserved'], value['unknown_output_reserved'])
            self.assertTrue(value['admission_closed'])
            self.assertEqual(self.budget_status(relay), value)
            self.assertEqual((root / 'ledger.jsonl').read_bytes(), before)
            self.assertEqual(len(calls), 1)
            with relay.lock:
                relay.ledger_write_failed = True
            with self.assertRaises(urllib.error.HTTPError) as failed:
                self.budget_status(relay)
            self.assertEqual(failed.exception.code, 503)
        self.exercise(check, payloads=[FAILED], max_input_tokens_total=10000, max_output_tokens_total=100)

    def exercise(self, check, *, payloads=None, **options):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            calls = []
            admitted = []
            class Provider(BaseHTTPRequestHandler):
                def log_message(self, *_): pass
                def do_POST(self):
                    calls.append(self.rfile.read(int(self.headers['Content-Length'])))
                    # The provider observes durable admission before forwarding.
                    admitted.append(inspect_attempt_ledger(root / 'ledger.jsonl'))
                    choices = payloads or [COMPLETED]
                    payload = choices[min(len(calls) - 1, len(choices) - 1)]
                    self.send_response(200)
                    self.send_header('Content-Type', 'text/event-stream')
                    self.send_header('Content-Length', str(len(payload)))
                    self.end_headers()
                    self.wfile.write(payload)
            server = ThreadingHTTPServer(('127.0.0.1', 0), Provider)
            thread = threading.Thread(target=server.serve_forever, daemon=True)
            thread.start()
            relay = CredentialRelay(upstream=f'http://127.0.0.1:{server.server_port}/v1',
                credential='', model='fixture', api_protocol='responses',
                allow_unauthenticated_loopback=True, max_requests=3, max_output_tokens=16,
                attempt_ledger_path=root / 'ledger.jsonl', ledger_identity='host-ledger-fixture',
                **({'retry_record_path': root / 'retry.jsonl'} if options.get('max_retryable_stream_retries') else {}),
                **options)
            def call():
                value = request(relay.base_url, relay.token)
                with relay.idle:
                    self.assertTrue(relay.idle.wait_for(lambda: relay.active_calls == 0, timeout=3))
                return value
            try:
                check(relay, root, calls, admitted, call)
            finally:
                relay.close()
                server.shutdown()
                server.server_close()
                thread.join(timeout=3)

    def test_durable_admission_and_settlement_survive_without_snapshot_and_have_no_secrets(self):
        def check(relay, root, calls, admitted, call):
            call()
            self.assertEqual(admitted[0]['attempts_admitted'], 1)
            self.assertEqual(admitted[0]['output_tokens_reserved'], 16)
            self.assertFalse(admitted[0]['may_resume'])
            relay.close()
            state = inspect_attempt_ledger(root / 'ledger.jsonl', include_attempts=True)
            self.assertTrue(state['usage_complete'])
            self.assertEqual(state['input_tokens_committed'], 3)
            self.assertEqual(state['cached_input_tokens_committed'], 1)
            self.assertEqual(state['output_tokens_committed'], 2)
            self.assertEqual(state['input_tokens_reserved'], 0)
            self.assertFalse(state['may_resume'])
            totals = route_totals({'attempts': state['attempt_records']})
            self.assertEqual(totals['go']['allowance'], '0.0042')
            self.assertEqual(totals['go']['cash'], '0.008')
            self.assertEqual(totals['go']['cache_hits'], 1)
            content = (root / 'ledger.jsonl').read_text()
            for private in ('PRIVATE_SYNTHETIC_PROMPT', relay.token, 'local_tool', 'Authorization'):
                self.assertNotIn(private, content)
            self.assertFalse((root / 'snapshot.json').exists())
            with self.assertRaises(FileExistsError):
                CredentialRelay(upstream='http://127.0.0.1:1/v1', credential='', model='fixture',
                    allow_unauthenticated_loopback=True, attempt_ledger_path=root / 'ledger.jsonl',
                    ledger_identity='host-ledger-fixture')
        self.exercise(check)

    def test_cache_write_and_ttl_are_durable_and_filter_inconsistent_hit_samples(self):
        def payload(write=None, ttl=None):
            details = {"cached_tokens": 1}
            if write is not None:
                details["cache_write_tokens"] = write
            if ttl is not None:
                details["cache_write_tokens_details"] = dict(zip(("ttl_30m_tokens", "ttl_12h_tokens"), ttl))
            usage = {"input_tokens": 3, "output_tokens": 2, "input_tokens_details": details, "cost": "0"}
            return b"data: " + json.dumps({"type": "response.completed", "response": {"usage": usage}}).encode() + b"\n\n"

        def check(relay, root, calls, admitted, call):
            for _ in range(3):
                call()
            relay.close()
            state = inspect_attempt_ledger(root / "ledger.jsonl", include_attempts=True)
            self.assertTrue(state["usage_complete"], state)
            rows = state["attempt_records"]
            self.assertEqual([row["cache_write"]["reported_tokens"] for row in rows], [None, 0, 2])
            self.assertEqual(rows[2]["cache_write"]["ttl_tokens"], {"ttl_30m_tokens": 1, "ttl_12h_tokens": 1})
            self.assertEqual([row["cache_cost_estimate_state"] for row in rows],
                             ["write_unreported", "complete", "write_price_unconfigured"])
            totals = route_totals({"attempts": rows})["other"]
            self.assertEqual((totals["cache_basis"], totals["cache_hits"]), (9, 3))
            self.assertEqual((totals["cache_write_unknown"], totals["cache_write_reported"]), (1, 2))
            self.assertEqual(totals["cache_write_tokens"], 2)
            self.assertEqual(totals["cache_write_ttl_12h_tokens"], 1)
            relay.save_receipt(root / "snapshot.json")
            wire = json.loads((root / "snapshot.json").read_bytes())
            self.assertEqual(route_totals(wire)["other"], totals)
            self.assertIsNotNone(wire["attempts"][1]["estimated_cost_with_cache_writes_nano_usd"])
            self.assertIsNone(wire["estimated_cost_with_cache_writes_nano_usd"])

        self.exercise(check, payloads=[payload(), payload(0, (0, 0)), payload(2, (1, 1))])

        def check_invalid(relay, root, calls, admitted, call):
            call()
            call()
            relay.close()
            state = inspect_attempt_ledger(root / "ledger.jsonl", include_attempts=True)
            self.assertTrue(state["usage_complete"], state)
            rows = state["attempt_records"]
            self.assertEqual([row["cache_write"]["issues"] for row in rows],
                             [["cache_read_write_partition"], ["cache_write_ttl_total"]])
            self.assertEqual([row["cache_read"]["state"] for row in rows], ["invalid", "invalid"])
            totals = route_totals({"attempts": rows})["other"]
            self.assertNotIn("cache_basis", totals)
            self.assertEqual(totals["cache_invalid"], 2)
            self.assertEqual((totals["input"], totals["output"], totals["cash_receipts"]), (6, 4, 2))
            relay.save_receipt(root / "snapshot.json")
            wire = json.loads((root / "snapshot.json").read_bytes())
            self.assertEqual(route_totals(wire)["other"], totals)
            self.assertIsNone(wire["estimated_cost_with_cache_writes_nano_usd"])

        self.exercise(check_invalid, payloads=[payload(3, (2, 1)), payload(2, (1, 0))])

    def test_go_cache_writes_use_gateway_ttl_buckets_in_durable_settlement(self):
        def payload(tokens):
            usage = {"input_tokens": 3, "output_tokens": 2,
                     "opencode": {"billing_source": "go", "tokens": tokens}}
            return b"data: " + json.dumps({"type": "response.completed", "response": {"usage": usage}}).encode() + b"\n\n"

        def check(relay, root, calls, admitted, call):
            for _ in range(3):
                call()
            relay.close()
            state = inspect_attempt_ledger(root / "ledger.jsonl", include_attempts=True)
            self.assertTrue(state["usage_complete"], state)
            rows = state["attempt_records"]
            self.assertEqual([row["cache_read"]["tokens"] for row in rows], [1, 1, 1])
            self.assertEqual([row["cache_write"]["reported_tokens"] for row in rows], [0, 2, None])
            self.assertEqual([row["cache_write"]["ttl_tokens"] for row in rows], [
                {"ttl_5m_tokens": 0, "ttl_1h_tokens": 0},
                {"ttl_5m_tokens": 1, "ttl_1h_tokens": 1},
                {"ttl_5m_tokens": 1},
            ])
            self.assertEqual([row["cache_cost_estimate_state"] for row in rows],
                             ["complete", "write_price_unconfigured", "write_unreported"])
            totals = route_totals({"attempts": rows})["go"]
            self.assertEqual((totals["cache_basis"], totals["cache_hits"]), (9, 3))
            self.assertEqual((totals["cache_write_reported"], totals["cache_write_unknown"]), (2, 1))
            self.assertEqual((totals["cache_write_ttl_5m_tokens"], totals["cache_write_ttl_1h_tokens"]), (1, 1))
            relay.save_receipt(root / "snapshot.json")
            wire = json.loads((root / "snapshot.json").read_bytes())
            self.assertEqual(route_totals(wire)["go"], totals)

        self.exercise(check, payloads=[
            payload({"input": 2, "cache_read": 1, "cache_write_5m": 0, "cache_write_1h": 0}),
            payload({"input": 0, "cache_read": 1, "cache_write_5m": 1, "cache_write_1h": 1}),
            payload({"input": 1, "cache_read": 1, "cache_write_5m": 1}),
        ])

    def test_go_cache_observation_rejects_inconsistency_without_claiming_other_routes(self):
        tokens = {"input": 1, "cache_read": 1, "cache_write_5m": 1, "cache_write_1h": 0}
        usage = {"prompt_tokens_details": {"cached_tokens": 1},
                 "opencode": {"billing_source": "go", "tokens": tokens}}
        read, write = cache_usage_observation(usage, 3)
        self.assertEqual((read["state"], read["tokens"]), ("observed", 1))
        self.assertEqual((write["state"], write["reported_tokens"]), ("observed", 1))

        for altered, issues in [
            ({"cache_write_5m": True}, ["ttl_5m_tokens"]),
            ({"input": 2}, ["cache_read_write_partition"]),
            ({"input": "1"}, ["opencode.tokens.input"]),
        ]:
            with self.subTest(altered=altered):
                read, write = cache_usage_observation(
                    {**usage, "opencode": {"billing_source": "go", "tokens": {**tokens, **altered}}}, 3)
                self.assertEqual((read["state"], write["state"]), ("invalid", "invalid"))
                self.assertEqual(write["issues"], issues)
        read, write = cache_usage_observation({**usage, "opencode": {"billing_source": "go", "tokens": []}}, 3)
        self.assertEqual((read["state"], write["state"], write["issues"]),
                         ("invalid", "invalid", ["opencode.tokens"]))

        read, write = cache_usage_observation(
            {**usage, "prompt_tokens_details": {"cached_tokens": 1, "cache_write_tokens": 0}}, 3)
        self.assertEqual((read["state"], write["state"]), ("invalid", "conflict"))
        read, write = cache_usage_observation({**usage, "prompt_tokens_details": {"cached_tokens": 2}}, 3)
        self.assertEqual((read["state"], write["state"]), ("conflict", "observed"))

        read, write = cache_usage_observation({**usage, "opencode": {"billing_source": "free", "tokens": tokens}}, 3)
        self.assertEqual((read["state"], write["state"], write["ttl_tokens"]), ("observed", "unknown", {}))

    def test_admission_write_failure_prevents_all_upstream_contact(self):
        def check(relay, root, calls, admitted, call):
            def fail(kind, data): raise OSError('local injected write failure')
            relay.attempt_ledger.append = fail
            for _ in range(2):
                with self.assertRaises(urllib.error.HTTPError) as blocked:
                    call()
                self.assertEqual(blocked.exception.code, 423)
                self.assertEqual(blocked.exception.headers['X-Relay-Stop-Reason'], 'ledger_write_failed')
                blocked.exception.close()
            self.assertEqual(calls, [])
            self.assertEqual(relay.attempts, [])
            self.assertTrue(relay.ledger_write_failed)
        self.exercise(check)

    def test_settlement_write_failure_retains_reservation_and_fences_next_call(self):
        def check(relay, root, calls, admitted, call):
            append = relay.attempt_ledger.append
            def fail_settlement(kind, data):
                if kind in ('finished', 'closed'):
                    raise OSError('local injected settlement failure')
                return append(kind, data)
            relay.attempt_ledger.append = fail_settlement
            call()
            with self.assertRaises(urllib.error.HTTPError) as blocked: call()
            blocked.exception.close()
            self.assertEqual(len(calls), 1)
            self.assertEqual(relay.input_tokens_committed, 0)
            self.assertEqual(relay.output_tokens_reserved, 16)
            state = inspect_attempt_ledger(root / 'ledger.jsonl')
            self.assertEqual(state['attempts_settled'], 0)
            self.assertEqual(state['output_tokens_reserved'], 16)
            self.assertTrue(state['requires_review'])
        self.exercise(check)

    def test_lost_or_truncated_journal_cannot_be_recreated_by_next_admission(self):
        for mutation in ('remove', 'truncate'):
            def check(relay, root, calls, admitted, call):
                path = root / 'ledger.jsonl'
                if mutation == 'remove':
                    path.unlink()
                else:
                    path.write_bytes(b'')
                with self.assertRaises(urllib.error.HTTPError) as blocked: call()
                blocked.exception.close()
                self.assertEqual(calls, [])
                self.assertTrue(relay.ledger_write_failed)
                if mutation == 'remove':
                    self.assertFalse(path.exists())
                else:
                    self.assertEqual(path.read_bytes(), b'')
            with self.subTest(mutation=mutation):
                self.exercise(check)

    def test_recorded_inference_retry_keeps_first_unknown_in_durable_accounting(self):
        def check(relay, root, calls, admitted, call):
            call()
            call()
            self.assertEqual(calls[0], calls[1])
            relay.close()
            state = inspect_attempt_ledger(root / 'ledger.jsonl')
            self.assertEqual(state['attempts_admitted'], 2)
            self.assertEqual(state['attempts_settled'], 1)
            self.assertEqual(state['output_tokens_reserved'], 16)
            self.assertFalse(state['usage_complete'])
            self.assertTrue(state['unresolved_attempts'][0]['retry_record_durable'])
        self.exercise(check, payloads=[FAILED, COMPLETED],
            max_retryable_stream_retries=2, buffered_inference_only=True)

    def test_torn_tail_or_changed_settlement_never_reports_complete_usage(self):
        def check(relay, root, calls, admitted, call):
            call()
            relay.close()
            path = root / 'ledger.jsonl'
            original = path.read_bytes()
            path.write_bytes(original + b'{"partial":')
            self.assertTrue(inspect_attempt_ledger(path)['requires_review'])
            self.assertFalse(inspect_attempt_ledger(path)['usage_complete'])
            path.write_bytes(original.replace(b'"input_tokens":3', b'"input_tokens":0'))
            state = inspect_attempt_ledger(path)
            self.assertIsNotNone(state['ledger_error'])
            self.assertEqual(state['attempts_settled'], 0)
            self.assertEqual(state['output_tokens_reserved'], 16)
        self.exercise(check)

    def test_real_process_loss_during_stream_preserves_admission_without_final_receipt(self):
        received, release = threading.Event(), threading.Event()
        class Provider(BaseHTTPRequestHandler):
            def log_message(self, *_): pass
            def do_POST(self):
                self.rfile.read(int(self.headers['Content-Length']))
                self.send_response(200)
                self.send_header('Content-Type', 'text/event-stream')
                self.end_headers()
                self.wfile.write(b'data: {"type":"response.created"}\n\n')
                self.wfile.flush()
                received.set()
                release.wait(8)
        server = ThreadingHTTPServer(('127.0.0.1', 0), Provider)
        thread = threading.Thread(target=server.serve_forever, daemon=True)
        thread.start()
        child = None
        try:
            with tempfile.TemporaryDirectory() as directory, ThreadPoolExecutor(max_workers=1) as pool:
                root = Path(directory)
                ledger, ready = root / 'ledger.jsonl', root / 'ready.json'
                child = subprocess.Popen([sys.executable, '-B',
                    str(SCRIPTS / 'tests/fixtures/relay_ledger_child.py'),
                    '--upstream', f'http://127.0.0.1:{server.server_port}/v1',
                    '--ledger', str(ledger), '--ready', str(ready)],
                    stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
                deadline = time.monotonic() + 5
                while not ready.exists() and time.monotonic() < deadline:
                    time.sleep(.02)
                base_url = json.loads(ready.read_text())['base_url']
                def abrupt_client():
                    # Own the connection explicitly across the intentional
                    # process kill, including failure before response headers.
                    target = urlsplit(base_url)
                    connection = http.client.HTTPConnection(target.hostname, target.port, timeout=5)
                    try:
                        connection.request('POST', '/v1/responses',
                            body=json.dumps({'model': 'fixture', 'stream': True,
                                'max_output_tokens': 16, 'input': 'synthetic crash boundary'}),
                            headers={'Authorization': 'Bearer trial-public-local-fixture'})
                        response = connection.getresponse()
                        try:
                            return response.read()
                        finally:
                            response.close()
                    finally:
                        connection.close()
                future = pool.submit(abrupt_client)
                self.assertTrue(received.wait(3))
                child.kill()
                child.wait(timeout=5)
                release.set()
                try:
                    future.result(timeout=5)
                except (OSError, urllib.error.URLError):
                    pass
                state = inspect_attempt_ledger(ledger)
                self.assertEqual(state['attempts_admitted'], 1)
                self.assertEqual(state['attempts_settled'], 0)
                self.assertEqual(state['output_tokens_reserved'], 16)
                self.assertGreater(state['input_tokens_reserved'], 4096)
                self.assertTrue(state['requires_review'])
                self.assertFalse(state['may_resume'])
                self.assertFalse(state['usage_complete'])
                self.assertFalse((root / 'provider-receipt.json').exists())
        finally:
            release.set()
            if child is not None and child.poll() is None:
                child.kill()
                child.wait(timeout=5)
            server.shutdown()
            server.server_close()
            thread.join(timeout=3)


if __name__ == '__main__':
    unittest.main()
