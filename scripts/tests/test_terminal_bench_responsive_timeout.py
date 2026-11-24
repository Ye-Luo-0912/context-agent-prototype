"""Supplier-free socket behavior and durable retry for a shorter idle bound."""
import http.client
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
from pathlib import Path
import sys
import tempfile
import threading
import time
import unittest
from unittest.mock import patch
from urllib.parse import urlsplit

sys.path[:0] = [str(Path(__file__).resolve().parents[1]), str(Path(__file__).resolve().parent)]
from terminal_bench_pilot import run_autonomous_e2e as runner
from terminal_bench_pilot.credential_relay import CredentialRelay, _ManagedUpstreamResponse, inspect_attempt_ledger
from test_terminal_bench_autonomous_e2e import prepared_fixture

PROGRESS = b'data: {"type":"response.in_progress"}\n\n'
DONE = b'data: {"type":"response.completed","response":{"usage":{"input_tokens":3,"output_tokens":1}}}\n\n'


class ResponsiveTimeoutTests(unittest.TestCase):
    def test_plan_controls_the_real_relay_idle_bound_without_changing_total_or_retry_budget(self):
        policy = runner.fixed_policy()
        options = runner.relay_options(policy, Path('/fixture'), '127.0.0.1')
        self.assertEqual(policy['relay_upstream_idle_seconds'], 180)
        self.assertEqual(options['upstream_timeout_secs'], policy['relay_upstream_idle_seconds'])
        self.assertEqual(options['upstream_total_timeout_secs'], policy['relay_upstream_total_seconds'])
        self.assertEqual((options['upstream_total_timeout_secs'], policy['native_request_timeout_seconds']), (1800, 1860))
        self.assertEqual((policy['max_decisions'], options['max_requests'], policy['agent_wall_seconds']), (400, 460, 28800))
        self.assertEqual((options['max_retryable_stream_retries'], options['max_stream_retries_per_request'], options['max_consecutive_unknown_attempts']), (60, 10, 11))
        self.assertEqual((options['max_input_tokens_total'], options['max_output_tokens_total']), (16000000, 3276800))
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            out, _, _ = prepared_fixture(root)
            plan = json.loads((out/'plan.json').read_text())
            self.assertEqual(runner.preflight(out, root)['supplier_calls'], 0)
            plan['relay_upstream_idle_seconds'] = 1500
            (out/'plan.json').write_text(json.dumps(plan))
            with self.assertRaisesRegex(RuntimeError, 'policy drift'):
                runner.preflight(out, root)
            self.assertFalse((out/'admission.json').exists())

    def test_idle_bound_interrupts_silence_before_headers_and_after_partial_stream(self):
        for phase in ('headers', 'body'):
            released = threading.Event()
            class Provider(BaseHTTPRequestHandler):
                def log_message(self, *_): pass
                def do_POST(self):
                    self.rfile.read(int(self.headers['Content-Length']))
                    if phase == 'body':
                        self.send_response(200)
                        self.send_header('Content-Length', str(len(PROGRESS)+len(DONE)))
                        self.end_headers(); self.wfile.write(PROGRESS); self.wfile.flush()
                    released.wait(2)
            server = ThreadingHTTPServer(('127.0.0.1', 0), Provider)
            thread = threading.Thread(target=server.serve_forever, daemon=True); thread.start()
            started = time.monotonic()
            try:
                with self.subTest(phase=phase), self.assertRaises(TimeoutError):
                    with _ManagedUpstreamResponse(f'http://127.0.0.1:{server.server_port}/v1/responses', b'{}', {}, .15, 2) as response:
                        while response.read1(16384): pass
                self.assertLess(time.monotonic()-started, 1.0)
            finally:
                released.set(); server.shutdown(); server.server_close(); thread.join(timeout=3)

    def test_continuing_stream_can_last_longer_than_idle_window(self):
        chunks = [PROGRESS]*6+[DONE]
        class Provider(BaseHTTPRequestHandler):
            def log_message(self, *_): pass
            def do_POST(self):
                self.rfile.read(int(self.headers['Content-Length']))
                self.send_response(200); self.send_header('Content-Length', str(sum(map(len,chunks))))
                self.end_headers()
                for chunk in chunks:
                    self.wfile.write(chunk); self.wfile.flush(); time.sleep(.05)
        server = ThreadingHTTPServer(('127.0.0.1',0),Provider)
        thread = threading.Thread(target=server.serve_forever,daemon=True);thread.start()
        started=time.monotonic()
        try:
            data=[]
            with _ManagedUpstreamResponse(f'http://127.0.0.1:{server.server_port}/v1/responses',b'{}',{},.15,2) as response:
                while chunk:=response.read1(16384): data.append(chunk)
            self.assertEqual(b''.join(data),b''.join(chunks))
            self.assertGreater(time.monotonic()-started,.25)
        finally:server.shutdown();server.server_close();thread.join(timeout=3)

    def test_idle_failure_keeps_unknown_before_exact_body_retry_and_never_delivers_partial_output(self):
        calls=[]
        class Provider(BaseHTTPRequestHandler):
            def log_message(self,*_):pass
            def do_POST(self):
                calls.append(self.rfile.read(int(self.headers['Content-Length'])))
                body=PROGRESS+DONE if len(calls)==1 else DONE
                self.send_response(200);self.send_header('Content-Type','text/event-stream')
                self.send_header('Content-Length',str(len(body)));self.end_headers()
                if len(calls)==1:
                    self.wfile.write(PROGRESS);self.wfile.flush();time.sleep(.5)
                    try:self.wfile.write(DONE)
                    except OSError:pass
                else:self.wfile.write(DONE)
        server=ThreadingHTTPServer(('127.0.0.1',0),Provider)
        thread=threading.Thread(target=server.serve_forever,daemon=True);thread.start()
        actual_factory=_ManagedUpstreamResponse
        def scaled_factory(url,body,headers,idle,total):
            self.assertEqual((idle,total),(180,1800))
            return actual_factory(url,body,headers,.15,2)
        try:
            with tempfile.TemporaryDirectory() as folder, patch('terminal_bench_pilot.credential_relay._ManagedUpstreamResponse',side_effect=scaled_factory):
                root=Path(folder)
                relay=CredentialRelay(upstream=f'http://127.0.0.1:{server.server_port}/v1',credential='',model='fixture',
                    allow_unauthenticated_loopback=True,api_protocol='responses',api_safe_tool_names=True,
                    buffered_inference_only=True,require_retry_authorization=True,
                    upstream_timeout_secs=180,upstream_total_timeout_secs=1800,
                    max_requests=4,max_output_tokens=16,max_retryable_stream_retries=2,
                    max_stream_retries_per_request=5,max_consecutive_unknown_attempts=6,stream_retry_base_delay_seconds=2,
                    retry_record_path=root/'retry.jsonl',attempt_ledger_path=root/'ledger.jsonl',ledger_identity='responsive-timeout-fixture')
                def request():
                    target=urlsplit(relay.base_url);client=http.client.HTTPConnection(target.hostname,target.port,timeout=3)
                    body=json.dumps(dict(model='fixture',stream=True,store=False,tools=[dict(type='function',name='local_tool')],input='synthetic',max_output_tokens=16))
                    try:
                        client.request('POST','/v1/responses',body,{'Authorization':'Bearer '+relay.token})
                        response=client.getresponse();return response.status,response.getheader('X-Relay-Retry-Authorized'),response.getheader('Retry-After'),response.read()
                    finally:client.close()
                try:
                    status,marker,delay,body=request()
                    self.assertEqual((status,marker,body),(503,'buffered_function_inference_v1',b''))
                    rows=[json.loads(line)for line in(root/'ledger.jsonl').read_text().splitlines()]
                    self.assertEqual(rows[-1]['kind'],'finished')
                    self.assertEqual(rows[-1]['data']['state'],'usage_unknown')
                    self.assertTrue(rows[-1]['data']['retry_record_durable'])
                    self.assertEqual(relay.output_tokens_reserved,16)
                    time.sleep(int(delay))
                    self.assertEqual(request()[0],200)
                    self.assertEqual(calls[0],calls[1])
                    self.assertEqual(relay.output_tokens_reserved,16)
                    self.assertEqual(relay.retryable_stream_retries_used,1)
                finally:relay.close()
                ledger=inspect_attempt_ledger(root/'ledger.jsonl')
                self.assertIsNone(ledger['ledger_error'])
                self.assertTrue(ledger['admission_closed'])
                self.assertFalse(ledger['usage_complete'])
                self.assertEqual(ledger['attempts_admitted'],2)
                self.assertEqual(ledger['attempts_settled'],1)
        finally:server.shutdown();server.server_close();thread.join(timeout=3)


if __name__=='__main__':unittest.main()
