"""Actual HTTP qualification and durable permission for normal failures."""
import http.client
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
from pathlib import Path
import sys
import tempfile
import threading
import time
import unittest
from urllib.parse import urlsplit

sys.path.insert(0,str(Path(__file__).resolve().parents[1]))
from terminal_bench_pilot.credential_relay import CredentialRelay, inspect_attempt_ledger, _ManagedUpstreamResponse, _UpstreamDeadlineExceeded

DONE=b'data: '+json.dumps({'type':'response.completed','response':{'usage':{
    'input_tokens':3,'output_tokens':1}}}).encode()+b'\n\n'
PROGRESS=b'data: {"type":"response.in_progress"}\n\n'


class RetryHTTPTests(unittest.TestCase):
    def test_tb154_parameter_rejections_are_sanitized_durable_and_never_retryable(self):
        secret = 'synthetic-account-secret'
        for status, param, hint, message in (
            (400, 'prompt_cache_options.mode', 'prompt_cache_options.mode', secret),
            (422, 'input[123].content[4].prompt_cache_breakpoint',
                'input[].content[].prompt_cache_breakpoint', secret),
            (400, secret, 'other_or_absent', secret),
            (400, None, 'prompt_cache_options', 'prompt_cache_options is not supported on this model.'),
            (422, None, 'prompt_cache_breakpoint', "Unknown parameter: 'prompt_cache_breakpoint'."),
            (400, None, 'other_or_absent', 'prompt_cache_options is not supported on this model: '+secret),
        ):
            def check(relay, root, calls, request):
                self.assertIsNone(request()[1])
                self.assertEqual(request()[0], 423)
                self.assertEqual(len(calls), 1)
                self.assertEqual(relay.output_tokens_reserved, 16)
                self.assertEqual(relay.retryable_stream_retries_used, 0)
                relay.save_snapshot(root/'receipt.json')
                rows = [json.loads(line) for line in (root/'attempts.jsonl').read_text().splitlines()]
                terminal = next(row['data'] for row in rows if row['kind'] == 'finished')
                self.assertEqual(terminal['upstream_error_param_hint'], hint)
                self.assertEqual(terminal['state'], 'usage_unknown')
                for path in ('attempts.jsonl', 'retry.jsonl', 'receipt.json'):
                    self.assertNotIn(secret, (root/path).read_text())
            # A misleading transient code must not turn a 400/422 into permission.
            body = json.dumps({'error': {'code': 'rate_limit_exceeded',
                'message': message, 'param': param}}).encode()
            with self.subTest(status=status, param=param):
                self.exercise(status, body, check)

    def test_total_deadline_interrupts_continuous_unfinished_headers(self):
        released=threading.Event()
        class Provider(BaseHTTPRequestHandler):
            def log_message(self,*_): pass
            def do_POST(self):
                self.rfile.read(int(self.headers['Content-Length']))
                try:
                    self.wfile.write(b'HTTP/1.1 200 OK\r\nX-Continuous: ')
                    self.wfile.flush()
                    for _ in range(75):
                        self.wfile.write(b'x'); self.wfile.flush()
                        if released.wait(.02): break
                except OSError: pass
        server=ThreadingHTTPServer(('127.0.0.1',0),Provider)
        thread=threading.Thread(target=server.serve_forever,daemon=True); thread.start()
        began=time.monotonic()
        try:
            with self.assertRaises(_UpstreamDeadlineExceeded):
                _ManagedUpstreamResponse(f'http://127.0.0.1:{server.server_port}/v1/responses',
                    b'{}',{'Content-Type':'application/json'},30,.2)
            self.assertLess(time.monotonic()-began,1.0)
        finally:
            released.set(); server.shutdown(); server.server_close(); thread.join(timeout=3)

    def exercise(self, first_status, first_body, check):
        with tempfile.TemporaryDirectory() as folder:
            root=Path(folder); calls=[]
            class Provider(BaseHTTPRequestHandler):
                def log_message(self,*_): pass
                def do_POST(self):
                    calls.append(self.rfile.read(int(self.headers['Content-Length'])))
                    status,body=(first_status,first_body) if len(calls)==1 else (200,DONE)
                    self.send_response(status)
                    self.send_header('Content-Type','text/event-stream')
                    self.send_header('Content-Length',str(len(body)))
                    self.end_headers(); self.wfile.write(body)
            server=ThreadingHTTPServer(('127.0.0.1',0),Provider)
            thread=threading.Thread(target=server.serve_forever,daemon=True); thread.start()
            relay=CredentialRelay(upstream=f'http://127.0.0.1:{server.server_port}/v1',
                credential='',model='fixture',allow_unauthenticated_loopback=True,api_protocol='responses',
                api_safe_tool_names=True,buffered_inference_only=True,require_retry_authorization=True,
                upstream_total_timeout_secs=2,max_retryable_stream_retries=2,max_requests=4,max_output_tokens=16,
                retry_record_path=root/'retry.jsonl',attempt_ledger_path=root/'attempts.jsonl',
                ledger_identity='retry-http-fixture')
            def request():
                target=urlsplit(relay.base_url); connection=http.client.HTTPConnection(target.hostname,target.port,timeout=3)
                try:
                    body=json.dumps({'model':'fixture','stream':True,'store':False,
                        'tools':[{'type':'function','name':'local_tool'}],
                        'input':'synthetic','max_output_tokens':16})
                    connection.request('POST','/v1/responses',body=body,
                        headers={'Authorization':'Bearer '+relay.token})
                    response=connection.getresponse()
                    result=(response.status,response.getheader('X-Relay-Retry-Authorized'),response.read())
                    response.close(); return result
                finally: connection.close()
            try:
                check(relay,root,calls,request)
            finally:
                relay.close(); server.shutdown(); server.server_close(); thread.join(timeout=3)

    def test_normal_http_failures_receive_durable_bounded_same_body_permission(self):
        for status in (408,500,502,503,504):
            def check(relay,root,calls,request):
                code,marker,body=request()
                self.assertEqual(code,503)
                self.assertEqual(marker,'buffered_function_inference_v1')
                self.assertEqual(body,b'')
                rows=[json.loads(l) for l in (root/'attempts.jsonl').read_text().splitlines()]
                self.assertEqual(rows[-1]['kind'],'finished')
                self.assertEqual(rows[-1]['data']['state'],'usage_unknown')
                self.assertTrue(rows[-1]['data']['retry_record_durable'])
                self.assertEqual(len((root/'retry.jsonl').read_text().splitlines()),1)
                self.assertEqual(request()[0],200)
                self.assertEqual(calls[0],calls[1])
                self.assertEqual(relay.retryable_stream_retries_used,1)
                self.assertEqual(relay.output_tokens_reserved,16)
                self.assertTrue(relay.budget_unknown)
            with self.subTest(status=status): self.exercise(status,b'{}',check)

    def test_only_explicit_rate_limit_429_receives_permission_not_quota_or_auth(self):
        for status,code,permitted in ((429,'rate_limit_exceeded',True),
            (429,'insufficient_quota',False),(429,'usage_limit_reached',False),
            (401,'invalid_api_key',False),(403,'model_not_found',False)):
            secret='PRIVATE_ERROR_BODY'
            def check(relay,root,calls,request):
                status_seen,marker,_=request()
                if permitted:
                    self.assertEqual(status_seen,503)
                    self.assertEqual(marker,'buffered_function_inference_v1')
                    self.assertEqual(request()[0],200)
                else:
                    self.assertIsNone(marker)
                    self.assertEqual(request()[0],423)
                    self.assertEqual(len(calls),1)
                self.assertNotIn(secret,(root/'retry.jsonl').read_text())
                self.assertNotIn(secret,(root/'attempts.jsonl').read_text())
            payload=json.dumps({'error':{'code':code,'message':secret}}).encode()
            with self.subTest(status=status,code=code): self.exercise(status,payload,check)

    def test_clean_eof_without_terminal_can_retry_only_without_delivery(self):
        def check(relay,root,calls,request):
            code,marker,body=request()
            self.assertEqual((code,marker,body),(503,'buffered_function_inference_v1',b''))
            self.assertEqual(request()[0],200)
            evidence=inspect_attempt_ledger(root/'attempts.jsonl')
            self.assertFalse(evidence['usage_complete'])
            self.assertEqual(evidence['attempts_settled'],1)
            self.assertEqual(evidence['output_tokens_reserved'],16)
        self.exercise(200,PROGRESS,check)

    def test_malformed_wire_never_receives_permission_or_leaks_partial_output(self):
        def check(relay,root,calls,request):
            code,marker,body=request()
            self.assertIsNone(marker)
            self.assertEqual(body,b'')
            self.assertEqual(request()[0],423)
            self.assertEqual(len(calls),1)
            self.assertTrue(relay.non_retryable_unknown)
        self.exercise(200,b'data: not-json\n\n',check)

    def test_ambiguous_rate_error_shape_is_fenced_without_permission(self):
        for payload in (b'[]',b'null',b'"rate limit text"'):
            def check(relay,root,calls,request):
                self.assertIsNone(request()[1])
                self.assertEqual(request()[0],423)
                self.assertEqual(len(calls),1)
                self.assertTrue(relay.non_retryable_unknown)
            with self.subTest(payload=payload): self.exercise(429,payload,check)


if __name__=='__main__': unittest.main()
