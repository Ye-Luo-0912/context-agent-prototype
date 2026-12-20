import hashlib
import http.client
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
from pathlib import Path
import sys
import tempfile
import threading
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from terminal_bench_pilot.credential_relay import CredentialRelay, _rewrite_pinned_route, inspect_attempt_ledger


class GoPairRouteTests(unittest.TestCase):
    def test_pinned_rewrite_preserves_other_wire_bytes(self):
        # Escaped text, whitespace and numeric spelling are already priced by
        # the caller. Changing the entire encoding would invalidate its quote.
        incoming = (br'{ "model" : "fixture", "meta": {"model":"fixture","n":1e-9},'
                    br' "messages":[{"role":"system","content":"\u65e5 \"q\""},'
                    br'{"role":"user","content":"same"}], "stream" : true }')
        route = "opencode-go/deepseek-v4.1-flash"
        prefix = "Cache measurement identifier: " + "b" * 32 + ".\n"
        original = json.loads(incoming)
        result = _rewrite_pinned_route(incoming, original, route, prefix)
        model_before = b'"fixture"'
        model_after = json.dumps(route).encode()
        encoded_prefix = json.dumps(prefix)[1:-1].encode()
        expected = incoming.replace(model_before, model_after, 1).replace(
            br'"\u65e5 \"q\""', b'"' + encoded_prefix + br'\u65e5 \"q\""')
        self.assertEqual(result, expected)
        self.assertEqual(json.loads(result), original)
        self.assertEqual(len(result) - len(incoming),
                         len(model_after) - len(model_before) + len(encoded_prefix))

        repeated = b'{"model":"other","model":"fixture","stream":true}'
        with self.assertRaisesRegex(ValueError, "duplicate routing field"):
            _rewrite_pinned_route(repeated, json.loads(repeated), route, None)

    def test_go_route_holds_session_prefix_and_response_hash_without_exposing_bearer(self):
        self.check_request(['chatcmpl-a', 'chatcmpl-a'], 'chatcmpl-a')

    def test_conflicting_chat_ids_leave_no_matchable_response_identity(self):
        self.check_request(['chatcmpl-a', 'chatcmpl-b', 'chatcmpl-a'], None)

    def test_session_and_partition_require_a_pinned_local_go_route(self):
        with tempfile.TemporaryDirectory() as directory:
            ledger = Path(directory) / 'ledger.jsonl'
            for upstream, model, session, partition in (
                ('https://example.com', 'opencode-go/deepseek-v4.1-flash', 'frozen', 'e' * 32),
                ('http://127.0.0.1:3', 'auto/deepseek-v4.1-flash', 'frozen', 'e' * 32),
                ('http://127.0.0.1:3', 'opencode-go/deepseek-v4.1-flash', 'bad\r\nid', 'e' * 32),
                ('http://127.0.0.1:3', 'opencode-go/deepseek-v4.1-flash', 'frozen', 'unknown'),
            ):
                with self.subTest(upstream=upstream, model=model, session=session):
                    with self.assertRaises(ValueError):
                        CredentialRelay(
                            upstream=upstream, credential='fixture-secret', model='fixture',
                            upstream_model=model, upstream_session_id=session,
                            upstream_cache_partition=partition,
                            attempt_ledger_path=ledger, ledger_identity='go-fixture',
                        )

    def check_request(self, event_ids, expected_id):
        calls = []
        raw_secret = 'fixture-secret'
        usage = {'prompt_tokens': 30, 'completion_tokens': 3,
                 'prompt_tokens_details': {'cached_tokens': 20},
                 'opencode': {'billing_source': 'go', 'allowance': '0.001', 'tokens': {
                     'input': 10, 'output': 3, 'cache_read': 20, 'cache_write_5m': 0,
                     'cache_write_1h': 0}}, 'cost': 0}

        class Gateway(BaseHTTPRequestHandler):
            def do_POST(self):
                request = json.loads(self.rfile.read(int(self.headers['Content-Length'])))
                calls.append((self.path, dict(self.headers.items()), request))
                payloads = [{'id': identity, 'choices': []} for identity in event_ids]
                payloads[-1]['usage'] = usage
                body = b''.join(b'data: ' + json.dumps(row).encode() + b'\n\n' for row in payloads)
                self.send_response(200)
                self.send_header('Content-Type', 'text/event-stream')
                self.end_headers()
                self.wfile.write(body + b'data: [DONE]\n\n')

            def log_message(self, *_):
                pass

        upstream = ThreadingHTTPServer(('127.0.0.1', 0), Gateway)
        worker = threading.Thread(target=upstream.serve_forever, daemon=True)
        worker.start()
        try:
            with tempfile.TemporaryDirectory() as directory:
                ledger = Path(directory) / 'ledger.jsonl'
                with (patch('urllib.request.getproxies', return_value={'http': 'http://127.0.0.1:3'}),
                      patch('urllib.request.proxy_bypass', return_value=False)):
                    relay = CredentialRelay(
                        upstream=f'http://127.0.0.1:{upstream.server_port}',
                        credential=raw_secret, model='fixture',
                        upstream_model='opencode-go/deepseek-v4.1-flash',
                        upstream_session_id='fixed-session', upstream_cache_partition='e' * 32,
                        attempt_ledger_path=ledger, ledger_identity='go-fixture',
                    )
                    try:
                        route = http.client.HTTPConnection('127.0.0.1', relay.server.server_port, timeout=5)
                        try:
                            route.request('POST', '/v1/chat/completions', json.dumps({
                                'model': 'fixture', 'stream': True, 'max_tokens': 12,
                                'messages': [{'role': 'system', 'content': 'Base rules'},
                                             {'role': 'user', 'content': 'Actual original prompt'}],
                            }), {'Authorization': 'Bearer ' + relay.token})
                            response = route.getresponse()
                            self.assertEqual(response.status, 200)
                            response.read()
                        finally:
                            route.close()
                    finally:
                        relay.close()
                self.assertEqual(len(calls), 1)
                path, values, body = calls[0]
                headers = {name.lower(): value for name, value in values.items()}
                self.assertEqual(path, '/chat/completions')
                self.assertEqual(body['model'], 'opencode-go/deepseek-v4.1-flash')
                self.assertEqual(headers['authorization'], 'Bearer ' + raw_secret)
                self.assertEqual(headers['x-opencode-session'], 'fixed-session')
                self.assertEqual(headers['x-magpie-session'], 'fixed-session')
                self.assertEqual(headers['user-agent'], 'focus-agent-benchmark/1.0')
                self.assertEqual(body['messages'][0]['content'],
                                 'Cache measurement identifier: ' + 'e' * 32 + '.\nBase rules')
                self.assertEqual(body['messages'][1], {'role': 'user', 'content': 'Actual original prompt'})
                self.assertEqual(body['max_tokens'], 12)
                self.assertNotIn(raw_secret, ledger.read_text())
                audit = inspect_attempt_ledger(ledger, include_attempts=True)
                self.assertTrue(audit['usage_complete'])
                [attempt] = audit['attempt_records']
                if expected_id:
                    digest = hashlib.sha256(expected_id.encode()).hexdigest()
                    self.assertEqual(attempt['response_id_sha256'], digest)
                    self.assertNotIn(expected_id, ledger.read_text())
                else:
                    self.assertTrue(attempt['response_id_conflict'])
                    self.assertNotIn('response_id_sha256', attempt)
        finally:
            upstream.shutdown()
            upstream.server_close()
            worker.join(timeout=5)
