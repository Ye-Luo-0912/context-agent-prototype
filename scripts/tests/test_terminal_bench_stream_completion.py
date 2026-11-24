import json
from pathlib import Path
import sys
import unittest
import tempfile
import threading
import urllib.request
import urllib.error
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from concurrent.futures import ThreadPoolExecutor

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import test_terminal_bench_relay as _relay_tests
from terminal_bench_pilot.credential_relay import CredentialRelay


class StreamCompletionTests(unittest.TestCase):
    _exercise_sse_bound = _relay_tests.RelayTests._exercise_sse_bound

    def test_failure_terminal_cannot_be_overwritten_by_later_success(self):
        success = {'type': 'response.completed', 'response': {
            'usage': {'input_tokens': 3, 'output_tokens': 1}}}
        for failure in (
            {'type': 'error', 'code': 'request_timeout', 'message': 'synthetic failure'},
            {'type': 'response.failed', 'response': {'error': {'code': 'server_error'}}},
            {'type': 'response.incomplete', 'response': {'incomplete_details': {'reason': 'max_output_tokens'}}},
        ):
            with self.subTest(kind=failure['type']):
                wire = b''.join(b'data: ' + json.dumps(e).encode() + b'\n\n'
                                for e in (failure, success))
                _, receipt = self._exercise_sse_bound(wire)
                self.assertEqual(receipt['attempts'][0]['state'], 'usage_unknown')
                self.assertEqual(receipt['attempts'][0]['response_terminal_event'], failure['type'])
                self.assertEqual(receipt['input_tokens_committed'], 0)

    def test_failure_terminal_releases_active_call_before_upstream_eof(self):
        release = threading.Event()

        class Provider(BaseHTTPRequestHandler):
            protocol_version = 'HTTP/1.1'
            def log_message(self, *_): pass
            def do_POST(self):
                self.rfile.read(int(self.headers['Content-Length']))
                payload = b'data: {"type":"error","code":"request_timeout","message":"synthetic"}\n\n'
                self.send_response(200)
                self.send_header('Content-Type', 'text/event-stream')
                self.send_header('Transfer-Encoding', 'chunked')
                self.end_headers()
                self.wfile.write(f'{len(payload):x}\r\n'.encode()+payload+b'\r\n')
                self.wfile.flush()
                release.wait(5)
                try:
                    self.wfile.write(b'0\r\n\r\n'); self.wfile.flush()
                except (BrokenPipeError, ConnectionResetError): pass

        server = ThreadingHTTPServer(('127.0.0.1', 0), Provider)
        threading.Thread(target=server.serve_forever, daemon=True).start()
        relay = CredentialRelay(upstream=f'http://127.0.0.1:{server.server_port}/v1',
            credential='', model='fixture', api_protocol='responses', api_safe_tool_names=True,
            allow_unauthenticated_loopback=True, max_requests=1, max_output_tokens=16)
        def call():
            request = urllib.request.Request(relay.base_url+'/responses',
                data=json.dumps({'model':'fixture','stream':True,'max_output_tokens':16,'input':'synthetic'}).encode(),
                headers={'Authorization':'Bearer '+relay.token})
            with urllib.request.urlopen(request, timeout=6) as response: return response.read()
        try:
            with ThreadPoolExecutor(max_workers=1) as pool:
                future = pool.submit(call)
                try:
                    future.result(timeout=2)
                    self.assertEqual(relay.active_calls, 0)
                    self.assertEqual(relay.attempts[0]['state'], 'usage_unknown')
                    self.assertFalse(release.is_set())
                finally: release.set()
        finally:
            release.set(); relay.close(); server.shutdown(); server.server_close()

    def test_eof_with_progress_usage_never_settles_as_completed(self):
        event = {'type': 'response.in_progress', 'response': {
            'usage': {'input_tokens': 3, 'output_tokens': 1}}}
        _, receipt = self._exercise_sse_bound(b'data: ' + json.dumps(event).encode() + b'\n\n')
        self.assertTrue(receipt['budget_unknown'])
        self.assertEqual(receipt['input_tokens_committed'], 0)
        self.assertEqual(receipt['attempts'][0]['local_error_code'], 'responses_terminal_missing')

    def test_terminal_line_without_event_separator_keeps_unknown(self):
        event = {'type': 'response.completed', 'response': {
            'usage': {'input_tokens': 3, 'output_tokens': 1}}}
        _, receipt = self._exercise_sse_bound(b'data: ' + json.dumps(event).encode() + b'\n')
        self.assertTrue(receipt['budget_unknown'])
        self.assertEqual(receipt['input_tokens_committed'], 0)
        self.assertEqual(receipt['attempts'][0]['local_error_code'], 'unterminated_sse_event')

    def test_short_unterminated_tail_is_classified_without_leaking_text(self):
        secret = 'synthetic-tail-do-not-export'
        _, receipt = self._exercise_sse_bound(b'data: {"type":"response.completed","text":"' + secret.encode())
        self.assertTrue(receipt['budget_unknown'])
        attempt = receipt['attempts'][0]
        self.assertEqual(attempt['local_error_code'], 'unterminated_sse_line')
        self.assertGreater(attempt['eof_pending_line_bytes'], 0)
        self.assertNotIn(secret, json.dumps(receipt))

    def test_output_usage_above_request_limit_is_known_and_fences_later_admission(self):
        event = {'type': 'response.completed', 'response': {
            'usage': {'input_tokens': 3, 'output_tokens': 17}}}
        _, receipt = self._exercise_sse_bound(b'data: ' + json.dumps(event).encode() + b'\n\n')
        self.assertFalse(receipt['budget_unknown'])
        self.assertTrue(receipt['budget_exceeded'])
        self.assertEqual(receipt['output_tokens_committed'], 17)
        self.assertEqual(receipt['attempts'][0]['state'], 'completed')
        self.assertTrue(receipt['attempts'][0]['reported_output_limit_exceeded'])

    def test_multiline_completed_event_round_trips_and_settles(self):
        payload = b'data: {"type":"response.completed",\n' \
                  b'data: "response":{"usage":{"input_tokens":3,"output_tokens":1}}}\n\n'
        body, receipt = self._exercise_sse_bound(payload)
        self.assertIn(b'response.completed', body)
        self.assertFalse(receipt['budget_unknown'])
        self.assertEqual(receipt['input_tokens_committed'], 3)

    def test_measured_limits_and_larger_output_reservation_reject_before_second_upstream(self):
        cases = [
            ({'input_tokens':3,'output_tokens':17}, {}, 'budget_exceeded'),
            ({'input_tokens':3,'output_tokens':17},
             {'max_reported_output_tokens_per_request':24,'max_output_tokens_total':32}, 'output_limit'),
            ({'input_tokens':50,'output_tokens':10}, {'max_reported_total_tokens_per_request':32}, 'budget_exceeded'),
        ]
        for usage, options, reason in cases:
            with self.subTest(usage=usage, options=options):
                calls = []
                class Provider(BaseHTTPRequestHandler):
                    def log_message(self, *_): pass
                    def do_POST(self):
                        calls.append(self.rfile.read(int(self.headers['Content-Length'])))
                        payload=b'data: '+json.dumps({'type':'response.completed','response':{'usage':usage}}).encode()+b'\n\n'
                        self.send_response(200); self.send_header('Content-Length',str(len(payload))); self.end_headers(); self.wfile.write(payload)
                server=ThreadingHTTPServer(('127.0.0.1',0),Provider)
                thread=threading.Thread(target=server.serve_forever,daemon=True);thread.start()
                relay=CredentialRelay(upstream=f'http://127.0.0.1:{server.server_port}/v1',credential='',model='fixture',
                    api_protocol='responses',allow_unauthenticated_loopback=True,max_requests=2,max_output_tokens=16,**options)
                request=lambda: urllib.request.Request(relay.base_url+'/responses',
                    data=json.dumps({'model':'fixture','stream':True,'max_output_tokens':16,'input':'synthetic'}).encode(),
                    headers={'Authorization':'Bearer '+relay.token})
                try:
                    with urllib.request.urlopen(request(),timeout=5) as response: response.read()
                    with relay.idle: self.assertTrue(relay.idle.wait_for(lambda:relay.active_calls==0,timeout=2))
                    with self.assertRaises(urllib.error.HTTPError) as blocked: urllib.request.urlopen(request(),timeout=5)
                    self.assertEqual(blocked.exception.code,429)
                    self.assertEqual(blocked.exception.headers.get('X-Relay-Stop-Reason'),reason)
                    self.assertEqual(len(calls),1)
                    self.assertFalse(relay.budget_unknown)
                    self.assertEqual(relay.output_tokens_reserved,0)
                    self.assertEqual(relay.attempts[0]['output_tokens_reservation'],options.get('max_reported_output_tokens_per_request',16))
                finally:
                    relay.close();server.shutdown();server.server_close();thread.join()

    def test_completed_event_settles_without_waiting_for_upstream_socket_close(self):
        release=threading.Event()
        class Provider(BaseHTTPRequestHandler):
            protocol_version='HTTP/1.1'
            def log_message(self,*_): pass
            def do_POST(self):
                self.rfile.read(int(self.headers['Content-Length']))
                payload=b'data: {"type":"response.completed","response":{"usage":{"input_tokens":3,"output_tokens":1}}}\n\n'
                self.send_response(200);self.send_header('Content-Type','text/event-stream');self.send_header('Transfer-Encoding','chunked');self.end_headers()
                self.wfile.write(f'{len(payload):x}\r\n'.encode()+payload+b'\r\n');self.wfile.flush()
                release.wait(5)
                try: self.wfile.write(b'0\r\n\r\n');self.wfile.flush()
                except (BrokenPipeError,ConnectionResetError): pass
        server=ThreadingHTTPServer(('127.0.0.1',0),Provider)
        thread=threading.Thread(target=server.serve_forever,daemon=True);thread.start()
        relay=CredentialRelay(upstream=f'http://127.0.0.1:{server.server_port}/v1',credential='',model='fixture',
            api_protocol='responses',api_safe_tool_names=True,allow_unauthenticated_loopback=True,max_requests=1,max_output_tokens=16)
        def call():
            request=urllib.request.Request(relay.base_url+'/responses',
                data=json.dumps({'model':'fixture','stream':True,'max_output_tokens':16,'input':'synthetic'}).encode(),
                headers={'Authorization':'Bearer '+relay.token})
            with urllib.request.urlopen(request,timeout=5) as response:return response.read()
        try:
            with ThreadPoolExecutor(max_workers=1) as pool:
                future=pool.submit(call)
                try:
                    self.assertIn(b'response.completed',future.result(timeout=2))
                    with relay.idle:self.assertTrue(relay.idle.wait_for(lambda:relay.active_calls==0,timeout=2))
                    self.assertFalse(relay.budget_unknown)
                    self.assertEqual(relay.attempts[0]['stream_end_reason'],'terminal_event')
                    self.assertEqual(relay.input_tokens_committed,3)
                finally:release.set()
        finally:
            release.set();relay.close();server.shutdown();server.server_close();thread.join()


if __name__ == '__main__':
    unittest.main()
