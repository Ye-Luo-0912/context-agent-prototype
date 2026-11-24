import asyncio
import http.client
import json
import os
from pathlib import Path
import sys
import tempfile
import threading
import time
import unittest
import urllib.error
import urllib.request
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from terminal_bench_pilot.credential_relay import (
    CredentialRelay, _repair_missing_tool_ids, _tool_alias, _sse_line_diagnostic,
    _request_shape_diagnostic, _BoundedSseLines, _rewrite_request_tools, inspect_attempt_ledger,
)
from terminal_bench_pilot.harbor_agent import ContextAgentTerminalBench, AdapterConfigurationError


class RelayTests(unittest.TestCase):
    def test_fresh_chat_context_can_continue_with_unknown_reservations_without_replay(self):
        self._fresh_chat_context_fixture(True)

    def test_default_chat_unknown_policy_still_stops_new_contexts(self):
        self._fresh_chat_context_fixture(False)

    def test_fresh_chat_does_not_release_unknown_budget_headroom(self):
        self._fresh_chat_context_fixture(True,True)

    def test_fresh_chat_transient_status_keeps_unknown_but_permanent_refusal_stays_closed(self):
        self._fresh_chat_context_fixture(True,False,503)
        self._fresh_chat_context_fixture(True,False,403)

    def _fresh_chat_context_fixture(self,enabled,budget_blocked=False,first_status=200):
        from terminal_bench_pilot.credential_relay import inspect_attempt_ledger
        received=[]
        class Provider(BaseHTTPRequestHandler):
            def log_message(self,*_):pass
            def do_POST(self):
                received.append(json.loads(self.rfile.read(int(self.headers['Content-Length']))))
                if len(received)==1:
                    body=b'data: {"choices":[{"index":0,"delta":{"role":"assistant"}}]}\n\n'
                else:
                    body=b'data: {"choices":[{"index":0,"delta":{"content":"ok"},"finish_reason":"stop"}],"usage":{"prompt_tokens":3,"completion_tokens":1,"prompt_cache_hit_tokens":0}}\n\ndata: [DONE]\n\n'
                self.send_response(first_status if len(received)==1 else 200);self.send_header('Content-Type','text/event-stream');self.send_header('Content-Length',str(len(body)));self.end_headers();self.wfile.write(body)
        provider=ThreadingHTTPServer(('127.0.0.1',0),Provider);threading.Thread(target=provider.serve_forever,daemon=True).start()
        relay=None
        try:
            with tempfile.TemporaryDirectory() as directory:
                ledger=Path(directory)/'ledger.jsonl'
                relay=CredentialRelay(upstream=f'http://127.0.0.1:{provider.server_port}/v1',credential='fixture-only',model='test',
                    api_protocol='chat',max_requests=4,max_output_tokens=16,max_input_tokens_total=8000 if budget_blocked else 50000,max_output_tokens_total=1000,
                    max_consecutive_unknown_attempts=3,allow_fresh_chat_decisions_after_unknown=enabled,
                    attempt_ledger_path=ledger,ledger_identity='fresh-chat-fixture')
                def post(message,**extra):
                    value=dict(model='test',stream=True,max_tokens=16,messages=[dict(role='user',content=message)],tools=[]);value.update(extra)
                    request=urllib.request.Request(relay.base_url+'/chat/completions',data=json.dumps(value).encode(),headers={'Authorization':'Bearer '+relay.token})
                    try:
                        with urllib.request.urlopen(request,timeout=5) as response:return response.status,response.read()
                    except urllib.error.HTTPError as error:return error.code,error.read()
                post('first');self.assertEqual(len(received),1)
                with relay.idle:self.assertTrue(relay.idle.wait_for(lambda:relay.active_calls==0,timeout=5))
                before=(relay.input_tokens_reserved,relay.output_tokens_reserved);self.assertGreater(before[0],0);self.assertEqual(before[1],16)
                self.assertEqual(post('first')[0],423)
                self.assertEqual(post('first',max_tokens=8)[0],423,'settings-only changes are not a fresh context')
                if enabled and first_status==403:
                    self.assertTrue(relay.cumulative_budget_snapshot()['admission_closed'])
                    self.assertEqual(post('fresh context')[0],423)
                    self.assertEqual(len(received),1)
                elif enabled and budget_blocked:
                    self.assertEqual(post('fresh context')[0],429)
                    self.assertEqual(len(received),1)
                    self.assertEqual((relay.input_tokens_reserved,relay.output_tokens_reserved),before)
                elif enabled:
                    self.assertEqual(post('fresh context',tools=[dict(type='web_search')])[0],400)
                    self.assertEqual(post('fresh context',store=True)[0],400)
                    self.assertFalse(relay.cumulative_budget_snapshot()['admission_closed'])
                    self.assertEqual(post('fresh context')[0],200)
                    with relay.idle:self.assertTrue(relay.idle.wait_for(lambda:relay.active_calls==0,timeout=5))
                    self.assertEqual(len(received),2);self.assertEqual((relay.input_tokens_reserved,relay.output_tokens_reserved),before)
                    self.assertEqual(relay.input_tokens_committed,3);self.assertTrue(relay.attempts[1]['fresh_decision_after_unknown'])
                    self.assertNotEqual(relay.attempts[0]['request_input_sha256'],relay.attempts[1]['request_input_sha256'])
                    self.assertEqual(relay.cumulative_budget_snapshot()['unknown_requests'],1)
                else:
                    self.assertEqual(post('fresh context')[0],423);self.assertEqual(len(received),1)
                relay.close();audit=inspect_attempt_ledger(ledger);self.assertIsNone(audit['ledger_error']);self.assertEqual(len(audit['unresolved_attempts']),1)
                self.assertEqual(audit['input_tokens_reserved'],before[0]);self.assertEqual(audit['output_tokens_reserved'],before[1])
        finally:
            if relay:relay.close()
            provider.shutdown();provider.server_close()

    def test_explicit_upstream_model_mapping_keeps_native_model_gate_and_ledger(self):
        received = []
        class Provider(BaseHTTPRequestHandler):
            def log_message(self, *_): pass
            def do_POST(self):
                received.append(json.loads(self.rfile.read(int(self.headers['Content-Length']))))
                body=b'data: {"type":"response.completed","response":{"usage":{"input_tokens":3,"output_tokens":1}}}\n\n'
                self.send_response(200);self.send_header('Content-Type','text/event-stream')
                self.send_header('Content-Length',str(len(body)));self.end_headers();self.wfile.write(body)
        provider=ThreadingHTTPServer(('127.0.0.1',0),Provider)
        threading.Thread(target=provider.serve_forever,daemon=True).start()
        relay=None
        try:
            with tempfile.TemporaryDirectory() as temp:
                relay=CredentialRelay(upstream=f'http://127.0.0.1:{provider.server_port}/v1',
                    credential='',allow_unauthenticated_loopback=True,model='gpt-6-luna',
                    upstream_model='codex/gpt-6-luna',api_protocol='responses',api_safe_tool_names=True,
                    require_retry_authorization=True,buffered_inference_only=True,upstream_total_timeout_secs=2,
                    max_requests=1,max_output_tokens=16,retry_record_path=Path(temp)/'retry.jsonl',
                    attempt_ledger_path=Path(temp)/'ledger.jsonl',ledger_identity='model-route-local')
                def request(model):
                    return urllib.request.Request(relay.base_url+'/responses',data=json.dumps({
                        'model':model,'stream':True,'store':False,'max_output_tokens':16,
                        'input':'unchanged synthetic input','tools':[]}).encode(),
                        headers={'Authorization':'Bearer '+relay.token})
                with self.assertRaises(urllib.error.HTTPError) as invalid:
                    urllib.request.urlopen(request('group/automatic'),timeout=5)
                self.assertEqual(invalid.exception.code,400);self.assertEqual(received,[])
                with urllib.request.urlopen(request('gpt-6-luna'),timeout=5) as response:
                    self.assertIn(b'response.completed',response.read())
                self.assertEqual(received[0]['model'],'codex/gpt-6-luna')
                self.assertEqual(received[0]['input'],'unchanged synthetic input')
                self.assertEqual(relay.input_tokens_committed,3)
                relay.close();relay.save_receipt(Path(temp)/'receipt.json')
                receipt=json.loads((Path(temp)/'receipt.json').read_text())
                self.assertEqual(receipt['logical_model'],'gpt-6-luna')
                self.assertEqual(receipt['upstream_model'],'codex/gpt-6-luna')
                opened=json.loads((Path(temp)/'ledger.jsonl').read_text().splitlines()[0])
                self.assertEqual(opened['data']['limits']['upstream_model'],'codex/gpt-6-luna')
        finally:
            if relay is not None:relay.close()
            provider.shutdown();provider.server_close()

    def test_upstream_model_mapping_requires_an_explicit_bounded_local_route(self):
        for value in ('', 'x'*129, 'bad\nmodel'):
            with self.assertRaises(ValueError):
                CredentialRelay(upstream='http://127.0.0.1:1/v1',credential='',
                    allow_unauthenticated_loopback=True,api_protocol='responses',
                    model='gpt-6-luna',upstream_model=value)
        with self.assertRaises(ValueError):
            CredentialRelay(upstream='https://example.invalid/v1',credential='synthetic',
                api_protocol='responses',model='gpt-6-luna',upstream_model='codex/gpt-6-luna')
        with self.assertRaises(ValueError):
            CredentialRelay(upstream='http://127.0.0.1:1/v1',credential='',
                allow_unauthenticated_loopback=True,api_protocol='chat',
                model='deepseek-v4-flash',upstream_model='opencode-go/deepseek-v4.1-flash')

    def test_chat_mapping_uses_the_pinned_loopback_model_and_preserves_usage(self):
        received = []

        class Provider(BaseHTTPRequestHandler):
            def log_message(self, *_):
                pass

            def do_POST(self):
                received.append((self.path, json.loads(self.rfile.read(int(self.headers['Content-Length'])))))
                usage = {"prompt_tokens": 3, "completion_tokens": 1,
                         "prompt_tokens_details": {"cached_tokens": 1}, "cost": 0,
                         "opencode": {"billing_source": "go", "allowance": 0.000003}}
                body = ("data: " + json.dumps({"choices": [], "usage": usage}) + "\n\ndata: [DONE]\n\n").encode()
                self.send_response(200)
                self.send_header("Content-Type", "text/event-stream")
                self.send_header("Content-Length", str(len(body)))
                self.end_headers()
                self.wfile.write(body)

        provider = ThreadingHTTPServer(("127.0.0.1", 0), Provider)
        threading.Thread(target=provider.serve_forever, daemon=True).start()
        try:
            with tempfile.TemporaryDirectory() as temp:
                ledger = Path(temp) / "attempts.jsonl"
                relay = CredentialRelay(
                    upstream=f"http://127.0.0.1:{provider.server_port}/v1", credential="",
                    allow_unauthenticated_loopback=True, api_protocol="chat", model="deepseek-v4-flash",
                    upstream_model="opencode-go/deepseek-v4.1-flash", max_requests=1,
                    max_output_tokens=16, attempt_ledger_path=ledger, ledger_identity="chat-pinning",
                )
                query = {"model": "deepseek-v4-flash", "messages": [{"role":"user","content":"fixture"}],
                         "stream": True, "max_tokens": 16}
                try:
                    request = urllib.request.Request(
                        relay.base_url + "/chat/completions", data=json.dumps(query).encode(),
                        headers={"Authorization": "Bearer " + relay.token},
                    )
                    with urllib.request.urlopen(request, timeout=5) as response:
                        self.assertIn(b'"allowance"', response.read())
                finally:
                    relay.close()
                self.assertEqual(received, [("/v1/chat/completions", {
                    **query, "model": "opencode-go/deepseek-v4.1-flash",
                })])
                self.assertEqual(relay.input_tokens_committed, 3)
                self.assertEqual(relay.cached_input_tokens_committed, 1)
                self.assertFalse(relay.budget_unknown)
        finally:
            provider.shutdown()
            provider.server_close()

    def _exercise_sse_bound(self, payload, *, max_sse_line_bytes=None, request_fields=None,
                            compact_reasoning=False):
        calls = []

        class Provider(BaseHTTPRequestHandler):
            def log_message(self, *_):
                pass

            def do_POST(self):
                calls.append(self.rfile.read(int(self.headers["Content-Length"])))
                self.send_response(200)
                self.send_header("Content-Type", "text/event-stream")
                self.send_header("Content-Length", str(len(payload)))
                self.end_headers()
                try:
                    self.wfile.write(payload)
                except (BrokenPipeError, ConnectionResetError):
                    pass  # Expected when the relay stops reading at a bound.

        provider = ThreadingHTTPServer(("127.0.0.1", 0), Provider)
        thread = threading.Thread(target=provider.serve_forever, daemon=True)
        thread.start()
        relay = None
        try:
            options = {} if max_sse_line_bytes is None else {"max_sse_line_bytes": max_sse_line_bytes}
            relay = CredentialRelay(upstream=f"http://127.0.0.1:{provider.server_port}/v1",
                credential="", model="gpt-6-luna", api_protocol="responses",
                api_safe_tool_names=True, allow_unauthenticated_loopback=True,
                discard_unrequested_encrypted_reasoning=compact_reasoning,
                max_requests=2, max_output_tokens=16, **options)

            def request():
                return urllib.request.Request(relay.base_url + "/responses",
                    data=json.dumps({"model": "gpt-6-luna", "stream": True,
                                     "max_output_tokens": 16, "input": "synthetic",
                                     **(request_fields or {})}).encode(),
                    headers={"Authorization": "Bearer " + relay.token})

            with urllib.request.urlopen(request(), timeout=5) as response:
                try:
                    body = response.read()
                except (ConnectionResetError,http.client.IncompleteRead):
                    # A refused malformed/oversized stream may reset TCP on
                    # Linux. It remains a failure only if the authoritative
                    # relay ledger has frozen the unknown reservation.
                    with relay.idle:
                        self.assertTrue(relay.idle.wait_for(lambda:relay.active_calls==0,timeout=5))
                    if not relay.budget_unknown:
                        raise
                    body = b''
            if relay.budget_unknown:
                with self.assertRaises(urllib.error.HTTPError) as blocked:
                    urllib.request.urlopen(request(), timeout=5)
                self.assertEqual(blocked.exception.code, 423)
                self.assertEqual(len(calls), 1)
                self.assertGreater(relay.input_tokens_reserved, 0)
                self.assertEqual(relay.output_tokens_reserved, 16)
            with tempfile.TemporaryDirectory() as directory:
                path = Path(directory, "receipt.json")
                relay.save_receipt(path)
                receipt = json.loads(path.read_text())
            return body, receipt
        finally:
            if relay is not None:
                relay.close()
            provider.shutdown()
            provider.server_close()
            thread.join()

    def test_large_sse_line_requires_explicit_bounded_opt_in(self):
        # Match the observed pending line size without claiming to reconstruct
        # the original response, which was deliberately never persisted.
        secret = "synthetic-response-text-do-not-save"
        event = {"type": "response.completed", "response": {
            "output": [{"type": "message", "content": [{"type": "output_text", "text": secret}]}],
            "usage": {"input_tokens": 3, "output_tokens": 1}}}
        line = b"data: " + json.dumps(event).encode()
        line += b" " * (1057511 - len(line))
        payload = line + b"\n\n"
        _, original = self._exercise_sse_bound(payload)
        self.assertTrue(original["budget_unknown"])
        self.assertEqual(original["attempts"][0]["local_error_code"], "sse_line_bytes_limit")
        body, configured = self._exercise_sse_bound(payload, max_sse_line_bytes=2 * 1024 * 1024)
        self.assertIn(secret.encode(), body)
        self.assertFalse(configured["budget_unknown"])
        self.assertEqual(configured["max_sse_line_bytes"], 2 * 1024 * 1024)
        self.assertEqual(configured["attempts"][0]["state"], "completed")
        self.assertEqual(configured["input_tokens_committed"], 3)
        self.assertEqual(configured["input_tokens_reserved"], 0)
        self.assertNotIn(secret, json.dumps(configured))

    def test_configured_line_and_aggregate_bounds_still_freeze(self):
        cap = 2 * 1024 * 1024
        for suffix in (b"\n\n", b""):
            with self.subTest(terminated=bool(suffix)):
                _, receipt = self._exercise_sse_bound(b":" + b"x" * cap + suffix,
                                                      max_sse_line_bytes=cap)
                self.assertEqual(receipt["attempts"][0]["local_error_code"], "sse_line_bytes_limit")
                self.assertTrue(receipt["budget_unknown"])
        _, receipt = self._exercise_sse_bound((b":" + b"x" * 16382 + b"\n") * 513,
                                              max_sse_line_bytes=cap)
        self.assertEqual(receipt["attempts"][0]["local_error_code"], "response_bytes_limit")
        self.assertTrue(receipt["budget_unknown"])

    def test_sse_line_configuration_has_a_finite_integer_bound(self):
        for invalid in (0, -1, True, 1.5, 8 * 1024 * 1024 + 1):
            with self.subTest(invalid=invalid), self.assertRaisesRegex(ValueError, "SSE line"):
                CredentialRelay(upstream="http://127.0.0.1:8317/v1", credential="", model="fixture",
                                allow_unauthenticated_loopback=True, max_sse_line_bytes=invalid)

    def test_oversized_opaque_reasoning_compacts_but_preserves_text_calls_and_usage(self):
        opaque = "synthetic-opaque-secret-" * 100000  # > the live 2 MiB cap
        reasoning = {"type": "reasoning", "id": "reason-1", "encrypted_content": opaque}
        tool = {"type": "function_call", "call_id": "call-1", "name": _tool_alias("fs.read"),
                "arguments": '{"path":"api/schema.py"}'}
        events = [
            {"type": "response.output_item.done", "output_index": 0, "item": reasoning},
            {"type": "response.output_text.delta", "output_index": 1, "delta": "final answer"},
            {"type": "response.output_item.done", "output_index": 2, "item": tool},
            {"type": "response.completed", "response": {"output": [reasoning, tool],
                "usage": {"input_tokens": 3, "output_tokens": 1},
                "access_programs": {"cyber": "standard"}}},
        ]
        payload = b"".join(b"data: " + json.dumps(e).encode() + b"\n\n" for e in events)
        cap = 2 * 1024 * 1024
        _, old = self._exercise_sse_bound(payload, max_sse_line_bytes=cap)
        self.assertTrue(old["budget_unknown"])
        body, fixed = self._exercise_sse_bound(payload, max_sse_line_bytes=cap, compact_reasoning=True,
            request_fields={"tools": [{"type": "function", "name": "fs.read", "parameters": {"type": "object"}}]})
        received = [json.loads(line[6:]) for line in body.splitlines() if line.startswith(b"data: ")]
        self.assertEqual(received[0]["item"], {"type": "reasoning", "id": "reason-1"})
        self.assertEqual(received[1], events[1])
        self.assertEqual(received[2]["item"], {**tool, "name": "fs.read"})
        self.assertEqual(received[3]["response"]["usage"], events[3]["response"]["usage"])
        self.assertEqual(received[3]["response"]["output"][0], received[0]["item"])
        attempt = fixed["attempts"][0]
        self.assertEqual(attempt["compacted_reasoning_events"], 2)
        self.assertEqual(attempt["discarded_unrequested_encrypted_bytes"], len(opaque) * 2)
        self.assertGreater(attempt["max_sse_line_bytes_seen"], cap)
        self.assertEqual(attempt["response_terminal_event"], "response.completed")
        self.assertEqual(attempt["observed_cyber_program"], "standard")
        self.assertFalse(fixed["budget_unknown"])
        self.assertEqual(fixed["input_tokens_reserved"], 0)
        self.assertNotIn("synthetic-opaque-secret", body.decode())
        self.assertNotIn("synthetic-opaque-secret", json.dumps(fixed))

    def test_reasoning_compaction_does_not_relax_other_fields_or_requested_reasoning(self):
        cap = 1024
        for item in (
            {"type": "message", "content": [{"text": "x" * 2048}]},
            {"type": "function_call", "arguments": "x" * 2048},
            {"type": "function_call", "encrypted_content": "x" * 2048},
            {"type": "reasoning", "encrypted_content": "x" * 2048, "summary": "y" * 2048},
        ):
            with self.subTest(item_type=item["type"]):
                payload = b'data: ' + json.dumps({"type": "response.output_item.done", "item": item}).encode() + b'\n\n'
                _, receipt = self._exercise_sse_bound(payload, max_sse_line_bytes=cap, compact_reasoning=True)
                self.assertTrue(receipt["budget_unknown"])
                self.assertEqual(receipt["attempts"][0]["local_error_code"], "sse_line_bytes_limit")
        payload = b'data: ' + json.dumps({"type": "response.output_item.done", "item": {
            "type": "reasoning", "encrypted_content": "x" * 2048}}).encode() + b'\n\n'
        _, requested = self._exercise_sse_bound(payload, max_sse_line_bytes=cap, compact_reasoning=True,
            request_fields={"include": ["reasoning.encrypted_content"]})
        self.assertTrue(requested["budget_unknown"])
        self.assertNotIn("compacted_reasoning_events", requested["attempts"][0])

    def test_reasoning_compaction_still_freezes_malformed_truncated_and_aggregate_limit(self):
        cap = 1024
        prefix = b'data: {"type":"response.output_item.done","item":{"type":"reasoning","encrypted_content":"'
        for payload, expected in (
            (prefix + b'x' * 2048 + b'" BROKEN}}\n\n', "malformed_sse_json"),
            (prefix + b'x' * 2048, "unterminated_sse_line"),
            (prefix + b'x' * (8 * 1024 * 1024) + b'"}}\n\n', "response_bytes_limit"),
        ):
            with self.subTest(expected=expected):
                _, receipt = self._exercise_sse_bound(payload, max_sse_line_bytes=cap, compact_reasoning=True)
                self.assertTrue(receipt["budget_unknown"])
                self.assertEqual(receipt["attempts"][0]["local_error_code"], expected)

    def test_reasoning_compaction_handles_every_byte_boundary_and_crlf(self):
        event = {"type": "response.output_item.done", "item": {"type": "reasoning", "encrypted_content": "x" * 2048}}
        payload = b'data: ' + json.dumps(event).encode() + b'\r\n\r\n'
        framer = _BoundedSseLines(1024, True, {})
        output = []
        for byte in payload:
            output.extend(framer.feed(bytes([byte])))
        framer.finish()
        self.assertEqual(json.loads(output[0][6:]), {"type": "response.output_item.done", "item": {"type": "reasoning"}})
        self.assertEqual(output[1], b'\r')

    def test_large_reasoning_event_records_sizes_without_content(self):
        secret = "synthetic-encrypted-content-must-not-be-saved-"
        encrypted = secret * 26000
        event = {"type": "response.output_item.done", "item": {
            "type": "reasoning", "encrypted_content": encrypted}}
        line = b"data: " + json.dumps(event).encode()
        terminal = b'data: {"type":"response.completed","response":{"usage":{"input_tokens":3,"output_tokens":1}}}\n\n'
        payload = line + b"\n\n" + terminal
        _, stopped = self._exercise_sse_bound(payload)
        observation = stopped["attempts"][0]["sse_line_limit_observation"]
        self.assertEqual(observation["json_state"], "not_parsed_at_limit")
        self.assertEqual(observation["event_type_hint"], "response.output_item.done")
        self.assertNotIn("known_string_field_sizes", observation)
        _, accepted = self._exercise_sse_bound(payload, max_sse_line_bytes=2 * 1024 * 1024)
        diagnostic = accepted["attempts"][0]["largest_sse_data_line"]
        self.assertEqual(diagnostic["line_bytes"], len(line))
        self.assertTrue(diagnostic["newline_terminated"])
        self.assertEqual(diagnostic["event_type"], "response.output_item.done")
        self.assertEqual(diagnostic["known_string_field_sizes"]["item.encrypted_content"], {
            "count": 1, "total_utf8_bytes": len(encrypted.encode()),
            "max_utf8_bytes": len(encrypted.encode())})
        self.assertFalse(accepted["budget_unknown"])
        self.assertNotIn(secret, json.dumps(accepted))
        self.assertNotIn(secret, json.dumps(stopped))

    def test_sse_diagnostics_do_not_treat_missing_separator_as_a_valid_event(self):
        payload = (b'data: {"type":"response.output_item.done","item":{}}'
                   b'data: {"type":"response.completed","response":{"usage":{"input_tokens":3,"output_tokens":1}}}\n\n')
        _, receipt = self._exercise_sse_bound(payload)
        attempt = receipt["attempts"][0]
        self.assertEqual(attempt["largest_sse_data_line"]["json_state"], "invalid_json")
        self.assertEqual(attempt["local_error_code"], "malformed_sse_json")
        self.assertTrue(receipt["budget_unknown"])

    def test_sse_diagnostic_types_and_fields_are_allowlisted_and_bounded(self):
        secret = "secret-provider-value"
        event = {"type": secret, secret: secret, "response": {"output": [
            {"encrypted_content": "中文", "arguments": secret,
             "content": [{"text": secret}] * 100}
        ] * 100}}
        diagnostic = _sse_line_diagnostic(b"data: " + json.dumps(event).encode(),
                                         newline_terminated=True)
        self.assertEqual(diagnostic["event_type"], "other_or_absent")
        self.assertTrue(diagnostic["field_scan_truncated"])
        self.assertEqual(diagnostic["known_string_field_sizes"][
            "response.output[].encrypted_content"]["max_utf8_bytes"], 6)
        self.assertLessEqual(sum(field["count"] for field in
                                diagnostic["known_string_field_sizes"].values()), 128)
        self.assertNotIn(secret, json.dumps(diagnostic))
        for terminated in (False, True):
            observation = _sse_line_diagnostic(
                b'data: {"type":"response.completed","response":',
                newline_terminated=terminated, parse_json=False)
            self.assertEqual(observation["newline_terminated"], terminated)
            self.assertEqual(observation["json_state"], "not_parsed_at_limit")
            self.assertNotIn("event_type", observation)
        nested = _sse_line_diagnostic(
            b'data: {"item":{"type":"response.completed"}}',
            newline_terminated=False, parse_json=False)
        self.assertNotIn("event_type_hint", nested)

    def test_finalization_request_shape_is_recorded_without_prompt_or_tool_values(self):
        secret = "private-prompt-and-tool-name"
        fields = {"tools": [], "tool_choice": "none", "store": False,
                  "reasoning": {"effort": "max"},
                  "include": ["reasoning.encrypted_content", secret], "input": secret}
        payload = b'data: {"type":"response.completed","response":{"usage":{"input_tokens":3,"output_tokens":1}}}\n\n'
        _, receipt = self._exercise_sse_bound(payload, request_fields=fields)
        self.assertEqual(receipt["attempts"][0]["request_shape"], {
            "tool_count": 0, "function_strict_false_count": 0,
            "function_strict_absent_count": 0, "tool_choice_kind": "none", "reasoning_effort": "max",
            "encrypted_reasoning_requested": True, "store": False})
        self.assertNotIn(secret, json.dumps(receipt))
        malformed = _request_shape_diagnostic({
            "tools": [{"name": secret}], "tool_choice": {"type": secret, "name": secret},
            "reasoning": {"effort": secret}, "store": secret, "include": {secret: secret}})
        self.assertEqual(malformed["tool_choice_kind"], "other_or_absent")
        self.assertEqual(malformed["reasoning_effort"], "other_or_absent")
        self.assertIsNone(malformed["store"])
        self.assertNotIn(secret, json.dumps(malformed))

    def test_single_file_edit_patch_schema_is_strictly_narrowed_on_responses_wire(self):
        received = []

        class Provider(BaseHTTPRequestHandler):
            def log_message(self, *_):
                pass

            def do_POST(self):
                received.append(json.loads(self.rfile.read(int(self.headers["Content-Length"]))))
                self.send_response(200)
                self.send_header("Content-Type", "text/event-stream")
                self.end_headers()
                self.wfile.write(
                    b'data: {"type":"response.completed","response":{"usage":'
                    b'{"input_tokens":3,"output_tokens":1}}}\n\n'
                )

        provider = ThreadingHTTPServer(("127.0.0.1", 0), Provider)
        thread = threading.Thread(target=provider.serve_forever, daemon=True)
        thread.start()
        relay = CredentialRelay(
            upstream=f"http://127.0.0.1:{provider.server_port}/v1",
            credential="", model="gpt-6-luna", api_protocol="responses",
            api_safe_tool_names=True, allow_unauthenticated_loopback=True,
            single_file_edit_patch=True,
            request_context_markers={"fixture_failure": "httpx.ConnectError"},
        )
        request_body = {
            "model": "gpt-6-luna", "stream": True,
            "max_output_tokens": 16, "input": "synthetic httpx.ConnectError",
            "tools": [{
                "type": "function", "name": "edit.patch",
                "description": "Patch files.",
                "parameters": {
                    "type": "object", "required": ["files"],
                    "additionalProperties": False,
                    "properties": {"files": {
                        "type": "array", "maxItems": 16,
                        "items": {"type": "object"},
                    }},
                },
            }, {
                "type": "function", "name": "fs.read",
                "description": "Read.",
                "parameters": {"type": "object", "properties": {}},
            }],
        }
        request = urllib.request.Request(
            relay.base_url + "/responses",
            data=json.dumps(request_body, separators=(",", ":")).encode(),
            headers={"Authorization": "Bearer " + relay.token,
                     "Content-Type": "application/json",
                     "Accept": "text/event-stream"},
        )
        try:
            with urllib.request.urlopen(request, timeout=5) as response:
                self.assertIn(b"response.completed", response.read())
            patch_schema = received[0]["tools"][0]
            self.assertEqual(patch_schema["name"], _tool_alias("edit.patch"))
            self.assertTrue(patch_schema["strict"])
            self.assertEqual(
                patch_schema["parameters"]["properties"]["files"]["maxItems"], 1,
            )
            self.assertNotIn("strict", received[0]["tools"][1])
            self.assertEqual(relay.attempts[0]["state"], "completed")
            self.assertEqual(relay.attempts[0]["context_marker_presence"], {"fixture_failure": True})
            self.assertNotIn("httpx.ConnectError", json.dumps(relay.attempts))
            request_body["input"] = "control without the failure"
            control = urllib.request.Request(relay.base_url + "/responses",
                data=json.dumps(request_body).encode(),
                headers={"Authorization": "Bearer " + relay.token, "Content-Type": "application/json"})
            with urllib.request.urlopen(control, timeout=5) as response:
                response.read()
            self.assertEqual(relay.attempts[1]["context_marker_presence"], {"fixture_failure": False})
        finally:
            relay.close()
            provider.shutdown()
            provider.server_close()
            thread.join()

    def test_native_responses_patch_wire_is_narrowed_and_round_trips(self):
        # The provider-openai request-builder regression verifies these exact
        # tools/input fields from canonical edit.patch/fs.read ToolSpec names.
        fixture = json.loads((Path(__file__).parent / "fixtures" /
                              "native_edit_patch_responses_wire.json").read_text())
        original_fixture = json.loads(json.dumps(fixture))
        received = []

        class Provider(BaseHTTPRequestHandler):
            def log_message(self, *_):
                pass

            def do_POST(self):
                body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
                received.append(body)
                self.send_response(200)
                self.send_header("Content-Type", "text/event-stream")
                self.end_headers()
                events = [
                    {"type": "response.output_item.done", "output_index": 0,
                     "item": {"type": "function_call", "id": "fc-patch",
                              "call_id": "call-patch", "name": body["tools"][0]["name"],
                              "arguments": '{"files":[{"path":"a.py"}]}'}},
                    {"type": "response.completed", "response": {"usage": {
                        "input_tokens": 3, "output_tokens": 1, "total_tokens": 4,
                    }}},
                ]
                for event in events:
                    self.wfile.write(b"data: " + json.dumps(event).encode() + b"\n\n")

        provider = ThreadingHTTPServer(("127.0.0.1", 0), Provider)
        thread = threading.Thread(target=provider.serve_forever, daemon=True)
        thread.start()
        relay = CredentialRelay(
            upstream=f"http://127.0.0.1:{provider.server_port}/v1",
            credential="", model="fixture", api_protocol="responses",
            api_safe_tool_names=True, allow_unauthenticated_loopback=True,
            single_file_edit_patch=True,
        )
        body = {**fixture, "model": "fixture", "stream": True, "store": False,
                "max_output_tokens": 16,
                "tool_choice": {"type": "function", "name": "edit_patch"}}
        try:
            with urllib.request.urlopen(urllib.request.Request(
                relay.base_url + "/responses", data=json.dumps(body).encode(),
                headers={"Authorization": "Bearer " + relay.token},
            ), timeout=5) as response:
                events = [json.loads(line[6:]) for line in response.read().splitlines()
                          if line.startswith(b"data: {")]
            sent = received[0]
            patch_tool = sent["tools"][0]
            self.assertEqual(patch_tool["parameters"]["properties"]["files"]["maxItems"], 1)
            self.assertEqual(patch_tool["parameters"]["properties"]["files"]["minItems"], 1)
            self.assertIs(patch_tool["strict"], True)
            self.assertNotIn("function", patch_tool)
            self.assertEqual(patch_tool["name"], _tool_alias("edit_patch"))
            self.assertEqual(sent["input"][0]["name"], patch_tool["name"])
            self.assertEqual(sent["tool_choice"]["name"], patch_tool["name"])
            # Native decodes its original wire name back to Core edit.patch;
            # the relay must not skip that layer by returning the Core name.
            self.assertEqual(events[0]["item"]["name"], "edit_patch")
            self.assertEqual(events[0]["item"]["call_id"], "call-patch")
            self.assertIs(sent["tools"][1]["strict"], False)
            self.assertEqual(sent["tools"][1]["parameters"], fixture["tools"][1]["parameters"])
            self.assertEqual(fixture, original_fixture)
            self.assertEqual(relay.attempts[0]["state"], "completed")
        finally:
            relay.close()
            provider.shutdown()
            provider.server_close()
            thread.join()

    def test_native_patch_schema_narrowing_is_opt_in_and_validates_shape(self):
        fixture_path = Path(__file__).parent / "fixtures" / "native_edit_patch_responses_wire.json"
        fixture = json.loads(fixture_path.read_text())
        wire, aliases = _rewrite_request_tools(fixture, api_protocol="responses")
        tool = json.loads(wire)["tools"][0]
        self.assertEqual(tool["parameters"]["properties"]["files"]["maxItems"], 16)
        self.assertIs(tool["strict"], False)
        self.assertEqual(aliases[tool["name"]], "edit_patch")
        for name in ("edit.patch", "edit_patch"):
            with self.subTest(name=name):
                malformed = json.loads(fixture_path.read_text())
                malformed["tools"][0]["name"] = name
                malformed["tools"][0]["parameters"]["properties"]["files"]["type"] = "object"
                with self.assertRaisesRegex(ValueError, "requires a files array schema"):
                    _rewrite_request_tools(malformed, api_protocol="responses",
                                           single_file_edit_patch=True)

    def test_responses_relay_forces_standard_cyber_program(self):
        received = []

        class Provider(BaseHTTPRequestHandler):
            def log_message(self, *_):
                pass

            def do_POST(self):
                received.append(json.loads(self.rfile.read(int(self.headers["Content-Length"]))))
                self.send_response(200)
                self.send_header("Content-Type", "text/event-stream")
                self.end_headers()
                self.wfile.write(
                    b'data: {"type":"response.completed","response":{"access_programs":'
                    b'{"cyber":"standard"},"usage":{"input_tokens":3,"output_tokens":1}}}\n\n'
                )

        provider = ThreadingHTTPServer(("127.0.0.1", 0), Provider)
        thread = threading.Thread(target=provider.serve_forever, daemon=True)
        thread.start()
        relay = CredentialRelay(
            upstream=f"http://127.0.0.1:{provider.server_port}/v1",
            credential="", model="gpt-6-luna", api_protocol="responses",
            max_requests=1, max_output_tokens=16,
            allow_unauthenticated_loopback=True,
            standard_cyber_safeguards=True,
        )
        body = json.dumps({
            "model": "gpt-6-luna", "stream": True,
            "max_output_tokens": 16, "input": "synthetic",
            "access_programs": {"cyber": "daybreak_blue", "other": "preserved"},
        }).encode()
        request = urllib.request.Request(
            relay.base_url + "/responses", data=body,
            headers={"Authorization": "Bearer " + relay.token,
                     "Content-Type": "application/json"},
        )
        try:
            with urllib.request.urlopen(request, timeout=5) as response:
                self.assertIn(b"response.completed", response.read())
            self.assertEqual(len(received), 1)
            self.assertEqual(received[0]["access_programs"], {
                "cyber": "standard", "other": "preserved",
            })
            self.assertEqual(relay.attempts[0]["state"], "completed")
            self.assertTrue(relay.attempts[0]["response_completed"])
            self.assertEqual(relay.attempts[0]["observed_cyber_program"], "standard")
        finally:
            relay.close()
            provider.shutdown()
            provider.server_close()
            thread.join()

    def test_response_failed_terminal_is_recorded_without_error_details(self):
        class Provider(BaseHTTPRequestHandler):
            def log_message(self, *_):
                pass

            def do_POST(self):
                self.rfile.read(int(self.headers["Content-Length"]))
                self.send_response(200)
                self.send_header("Content-Type", "text/event-stream")
                self.end_headers()
                event = {
                    "type": "response.failed",
                    "response": {
                        "status": "failed",
                        "error": {"message": "synthetic-detail-secret"},
                    },
                }
                self.wfile.write(b"data: " + json.dumps(event).encode() + b"\n\n")

        provider = ThreadingHTTPServer(("127.0.0.1", 0), Provider)
        thread = threading.Thread(target=provider.serve_forever, daemon=True)
        thread.start()
        relay = CredentialRelay(
            upstream=f"http://127.0.0.1:{provider.server_port}/v1",
            credential="", model="gpt-6-luna", api_protocol="responses",
            max_requests=1, max_output_tokens=16,
            allow_unauthenticated_loopback=True,
        )
        body = json.dumps({
            "model": "gpt-6-luna", "stream": True,
            "max_output_tokens": 16, "input": "synthetic",
        }).encode()
        request = urllib.request.Request(
            relay.base_url + "/responses", data=body,
            headers={"Authorization": "Bearer " + relay.token,
                     "Content-Type": "application/json",
                     "Accept": "text/event-stream"},
        )
        try:
            with urllib.request.urlopen(request, timeout=5) as response:
                self.assertIn(b"response.failed", response.read())
            attempt = relay.attempts[0]
            self.assertEqual(attempt["response_terminal_event"], "response.failed")
            self.assertFalse(attempt["response_completed"])
            self.assertEqual(attempt["state"], "usage_unknown")
            self.assertTrue(relay.budget_unknown)
            with tempfile.TemporaryDirectory() as temp_dir:
                receipt_path = Path(temp_dir) / "relay.json"
                relay.save_receipt(receipt_path)
                receipt_text = receipt_path.read_text(encoding="utf-8")
                saved_attempt = json.loads(receipt_text)["attempts"][0]
            self.assertEqual(saved_attempt["response_terminal_event"], "response.failed")
            self.assertFalse(saved_attempt["response_completed"])
            self.assertNotIn("synthetic-detail-secret", receipt_text)
        finally:
            relay.close()
            provider.shutdown()
            provider.server_close()
            thread.join()

    def test_receipt_marks_provider_call_still_active_at_close_as_usage_unknown(self):
        relay = CredentialRelay(
            upstream="https://provider.invalid/v1",
            credential="synthetic-account-secret",
            model="test-model",
            max_requests=1,
            max_output_tokens=8,
        )
        relay.attempts.append({
            "attempt": 1,
            "state": "unknown",
            "usage": None,
            "input_tokens_reservation": 100,
            "output_cap": 8,
        })
        relay.input_tokens_reserved = 100
        relay.output_tokens_reserved = 8
        with relay.lock:
            relay.active_calls = 1
        with tempfile.TemporaryDirectory() as directory:
            receipt_path = Path(directory) / "relay.json"
            try:
                relay.save_receipt(receipt_path)
                receipt = json.loads(receipt_path.read_text(encoding="utf-8"))
                self.assertTrue(receipt["budget_unknown"])
                self.assertTrue(receipt["non_retryable_unknown"])
                self.assertEqual(receipt["active_calls_after_close"], 1)
                self.assertEqual(receipt["attempts"][0]["state"], "usage_unknown")
                self.assertEqual(
                    receipt["attempts"][0]["local_error_code"], "active_call_at_close",
                )
                self.assertEqual(receipt["input_tokens_reserved"], 100)
                self.assertEqual(receipt["output_tokens_reserved"], 8)
            finally:
                with relay.lock:
                    relay.active_calls = 0
                relay.close()

    def test_anonymous_upstream_is_loopback_only_and_omits_authorization(self):
        received_auth = []

        class Provider(BaseHTTPRequestHandler):
            def log_message(self, *_):
                pass

            def do_POST(self):
                self.rfile.read(int(self.headers["Content-Length"]))
                received_auth.append(self.headers.get("Authorization"))
                self.send_response(200)
                self.send_header("Content-Type", "text/event-stream")
                self.end_headers()
                self.wfile.write(
                    b'data: {"type":"response.completed","response":{"usage":'
                    b'{"input_tokens":3,"output_tokens":1}}}\n\n'
                    b'data: [DONE]\n\n'
                )

        with self.assertRaisesRegex(ValueError, "anonymous upstream"):
            CredentialRelay(
                upstream="https://example.com/v1", credential="",
                model="gpt-6-luna", allow_unauthenticated_loopback=True,
            )
        provider = ThreadingHTTPServer(("127.0.0.1", 0), Provider)
        thread = threading.Thread(target=provider.serve_forever, daemon=True)
        thread.start()
        relay = CredentialRelay(
            upstream=f"http://127.0.0.1:{provider.server_port}/v1",
            credential="", model="gpt-6-luna", api_protocol="responses",
            max_requests=1, max_output_tokens=16,
            allow_unauthenticated_loopback=True,
        )
        try:
            request = urllib.request.Request(
                relay.base_url + "/responses",
                data=json.dumps({"model": "gpt-6-luna", "stream": True,
                                 "max_output_tokens": 16,
                                 "input": "synthetic"}).encode(),
                headers={"Authorization": "Bearer " + relay.token},
            )
            self.assertIn(b"[DONE]", urllib.request.urlopen(request).read())
            self.assertEqual(received_auth, [None])
            self.assertEqual(relay.attempts[0]["state"], "completed")
        finally:
            relay.close()
            provider.shutdown()
            provider.server_close()
            thread.join()

    def test_upstream_408_allows_one_exact_bounded_retry_and_retains_unknown_reservation(self):
        provider_calls = []

        class Provider(BaseHTTPRequestHandler):
            def log_message(self, *_):
                pass

            def do_POST(self):
                request_body = self.rfile.read(int(self.headers["Content-Length"]))
                provider_calls.append(request_body)
                if len(provider_calls) == 1:
                    self.send_response(408)
                    self.send_header("Content-Length", "0")
                    self.end_headers()
                    return
                self.send_response(200)
                self.send_header("Content-Type", "text/event-stream")
                payload = (
                    b'data: {"type":"response.completed","response":{"usage":'
                    b'{"input_tokens":7,"output_tokens":2}}}\n\n'
                )
                self.send_header("Content-Length", str(len(payload)))
                self.end_headers()
                self.wfile.write(payload)

        provider = ThreadingHTTPServer(("127.0.0.1", 0), Provider)
        thread = threading.Thread(target=provider.serve_forever, daemon=True)
        thread.start()
        relay = CredentialRelay(
            upstream=f"http://127.0.0.1:{provider.server_port}/v1",
            credential="", model="gpt-6-luna", api_protocol="responses",
            max_requests=3, max_output_tokens=16,
            max_input_tokens_total=50_000, max_output_tokens_total=64,
            allow_unauthenticated_loopback=True,
            max_retryable_408_retries=1,
        )
        request_body = json.dumps({
            "model": "gpt-6-luna", "stream": True,
            "max_output_tokens": 16, "input": "same bounded body",
        }, separators=(",", ":")).encode()

        def request(body):
            return urllib.request.Request(
                relay.base_url + "/responses", data=body,
                headers={"Authorization": "Bearer " + relay.token,
                         "Content-Type": "application/json",
                         "Accept": "text/event-stream"},
            )

        try:
            with self.assertRaises(urllib.error.HTTPError) as caught:
                urllib.request.urlopen(request(request_body))
            self.assertEqual(caught.exception.code, 503)
            self.assertEqual(
                caught.exception.headers.get("X-Relay-Stop-Reason"),
                "retryable_upstream_408",
            )
            self.assertEqual(relay.attempts[0]["state"], "unknown")
            self.assertEqual(relay.attempts[0]["upstream_status_code"], 408)
            self.assertTrue(relay.attempts[0]["retryable_upstream_408"])
            unknown_input_reservation = relay.input_tokens_reserved
            unknown_output_reservation = relay.output_tokens_reserved

            changed_body = request_body.replace(b"same bounded body", b"different body")
            with self.assertRaises(urllib.error.HTTPError) as mismatched:
                urllib.request.urlopen(request(changed_body), timeout=5)
            self.assertEqual(mismatched.exception.code, 423)
            self.assertEqual(
                mismatched.exception.headers.get("X-Relay-Stop-Reason"),
                "usage_unknown",
            )
            self.assertEqual(len(provider_calls), 1)

            with urllib.request.urlopen(request(request_body), timeout=5) as response:
                self.assertEqual(response.status, 200)
                self.assertIn(b"response.completed", response.read())
            self.assertEqual(relay.attempts[1]["state"], "completed")
            self.assertTrue(relay.attempts[1]["retry_of_unknown_408"])
            self.assertTrue(relay.budget_unknown)
            self.assertTrue(relay.retryable_408_recovered)
            self.assertFalse(relay.non_retryable_unknown)
            self.assertEqual(relay.input_tokens_reserved, unknown_input_reservation)
            self.assertEqual(relay.output_tokens_reserved, unknown_output_reservation)

            # One recovered 408 leaves its conservative reservation in place,
            # while an aggregate token/price budget can still admit new work.
            next_body = json.dumps({
                "model": "gpt-6-luna", "stream": True,
                "max_output_tokens": 16, "input": "next request",
            }, separators=(",", ":")).encode()
            with urllib.request.urlopen(request(next_body), timeout=5) as response:
                self.assertEqual(response.status, 200)
                self.assertIn(b"response.completed", response.read())
            self.assertEqual(len(provider_calls), 3)
            self.assertEqual(provider_calls[0], provider_calls[1])
            self.assertEqual(relay.attempts[2]["state"], "completed")
        finally:
            relay.close()
            provider.shutdown()
            provider.server_close()
            thread.join()

    def test_second_upstream_408_freezes_after_the_single_retry_credit(self):
        provider_calls = []

        class Provider(BaseHTTPRequestHandler):
            def log_message(self, *_):
                pass

            def do_POST(self):
                provider_calls.append(self.rfile.read(int(self.headers["Content-Length"])))
                self.send_response(408)
                self.send_header("Content-Length", "0")
                self.end_headers()

        provider = ThreadingHTTPServer(("127.0.0.1", 0), Provider)
        thread = threading.Thread(target=provider.serve_forever, daemon=True)
        thread.start()
        relay = CredentialRelay(
            upstream=f"http://127.0.0.1:{provider.server_port}/v1",
            credential="", model="gpt-6-luna", api_protocol="responses",
            max_requests=4, max_output_tokens=16,
            allow_unauthenticated_loopback=True,
            max_retryable_408_retries=1,
        )
        body = json.dumps({
            "model": "gpt-6-luna", "stream": True,
            "max_output_tokens": 16, "input": "bounded retry probe",
        }, separators=(",", ":")).encode()
        request = lambda: urllib.request.Request(
            relay.base_url + "/responses", data=body,
            headers={"Authorization": "Bearer " + relay.token,
                     "Content-Type": "application/json"},
        )
        try:
            with self.assertRaises(urllib.error.HTTPError) as first:
                urllib.request.urlopen(request())
            self.assertEqual(first.exception.code, 503)
            with self.assertRaises(urllib.error.HTTPError) as second:
                urllib.request.urlopen(request())
            self.assertEqual(second.exception.code, 423)
            self.assertEqual(
                second.exception.headers.get("X-Relay-Stop-Reason"), "usage_unknown",
            )
            self.assertEqual(provider_calls, [body, body])
            self.assertEqual(len(relay.attempts), 2)
            self.assertTrue(relay.non_retryable_unknown)
            self.assertTrue(relay.budget_unknown)
            with relay.idle:
                relay.idle.wait_for(lambda: relay.active_calls == 0, timeout=1)
            self.assertEqual(relay.active_calls, 0)
        finally:
            relay.close()
            provider.shutdown()
            provider.server_close()
            thread.join()

    def test_missing_usage_after_recovered_408_freezes_new_requests(self):
        upstream_bodies = []

        class Provider(BaseHTTPRequestHandler):
            def log_message(self, *_):
                pass

            def do_POST(self):
                upstream_bodies.append(self.rfile.read(int(self.headers["Content-Length"])))
                if len(upstream_bodies) == 1:
                    self.send_response(408)
                    self.send_header("Content-Length", "0")
                    self.end_headers()
                    return
                response = {"type": "response.completed", "response": {}}
                if len(upstream_bodies) == 2:
                    response["response"]["usage"] = {
                        "input_tokens": 7, "output_tokens": 2,
                    }
                payload = b"data: " + json.dumps(response).encode() + b"\n\n"
                self.send_response(200)
                self.send_header("Content-Type", "text/event-stream")
                self.send_header("Content-Length", str(len(payload)))
                self.end_headers()
                self.wfile.write(payload)

        provider = ThreadingHTTPServer(("127.0.0.1", 0), Provider)
        thread = threading.Thread(target=provider.serve_forever, daemon=True)
        thread.start()
        relay = CredentialRelay(
            upstream=f"http://127.0.0.1:{provider.server_port}/v1",
            credential="", model="gpt-6-luna", api_protocol="responses",
            max_requests=4, max_output_tokens=16,
            max_input_tokens_total=50_000, max_output_tokens_total=100,
            allow_unauthenticated_loopback=True,
            max_retryable_408_retries=1,
        )

        def request(message):
            body = json.dumps({
                "model": "gpt-6-luna", "stream": True,
                "max_output_tokens": 16, "input": message,
            }).encode()
            return urllib.request.Request(
                relay.base_url + "/responses", data=body,
                headers={"Authorization": "Bearer " + relay.token},
            )

        try:
            with self.assertRaises(urllib.error.HTTPError) as first:
                urllib.request.urlopen(request("first"), timeout=5)
            self.assertEqual(first.exception.code, 503)
            with urllib.request.urlopen(request("first"), timeout=5) as response:
                self.assertEqual(response.status, 200)
                response.read()
            self.assertTrue(relay.retryable_408_recovered)
            with urllib.request.urlopen(request("missing usage"), timeout=5) as response:
                self.assertEqual(response.status, 200)
                response.read()
            self.assertEqual(relay.attempts[2]["state"], "usage_unknown")
            self.assertTrue(relay.budget_unknown)
            with self.assertRaises(urllib.error.HTTPError) as next_call:
                urllib.request.urlopen(request("must stay local"), timeout=5)
            self.assertEqual(next_call.exception.code, 423)
            self.assertEqual(
                next_call.exception.headers.get("X-Relay-Stop-Reason"),
                "usage_unknown",
            )
            self.assertEqual(len(upstream_bodies), 3)
            self.assertEqual(len(relay.attempts), 3)
            self.assertTrue(relay.non_retryable_unknown)
            self.assertGreater(relay.input_tokens_reserved, 0)
            self.assertEqual(relay.output_tokens_reserved, 32)
        finally:
            relay.close()
            provider.shutdown()
            provider.server_close()
            thread.join()

    def test_malformed_sse_records_safe_category_and_freezes(self):
        provider_calls = []

        class Provider(BaseHTTPRequestHandler):
            def log_message(self, *_):
                pass

            def do_POST(self):
                provider_calls.append(self.rfile.read(int(self.headers["Content-Length"])))
                payload = b'data: {"type":"response.completed","secret":"not-json"\n\n'
                self.send_response(200)
                self.send_header("Content-Type", "text/event-stream")
                self.send_header("Content-Length", str(len(payload)))
                self.end_headers()
                self.wfile.write(payload)

        provider = ThreadingHTTPServer(("127.0.0.1", 0), Provider)
        thread = threading.Thread(target=provider.serve_forever, daemon=True)
        thread.start()
        relay = CredentialRelay(
            upstream=f"http://127.0.0.1:{provider.server_port}/v1",
            credential="", model="gpt-6-luna", api_protocol="responses",
            api_safe_tool_names=True, allow_unauthenticated_loopback=True,
            max_requests=2, max_output_tokens=16,
        )

        def request():
            return urllib.request.Request(
                relay.base_url + "/responses",
                data=json.dumps({"model": "gpt-6-luna", "stream": True,
                                 "max_output_tokens": 16, "input": "synthetic"}).encode(),
                headers={"Authorization": "Bearer " + relay.token},
            )

        try:
            with urllib.request.urlopen(request(), timeout=5) as response:
                self.assertEqual(response.status, 200)
                response.read()
            self.assertEqual(relay.attempts[0]["state"], "unknown")
            self.assertEqual(relay.attempts[0]["local_error_code"], "malformed_sse_json")
            self.assertGreater(relay.attempts[0]["response_bytes_seen"], 0)
            self.assertNotIn("not-json", json.dumps(relay.attempts[0]))
            with self.assertRaises(urllib.error.HTTPError) as blocked:
                urllib.request.urlopen(request(), timeout=5)
            self.assertEqual(blocked.exception.code, 423)
            self.assertEqual(len(provider_calls), 1)
        finally:
            relay.close()
            provider.shutdown()
            provider.server_close()
            thread.join()

    def test_responses_relay_round_trips_function_names_and_usage(self):
        received = []

        class Provider(BaseHTTPRequestHandler):
            def log_message(self, *_):
                pass

            def do_POST(self):
                request = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
                received.append((self.path, request))
                name = request["tools"][0]["name"]
                self.send_response(200)
                self.send_header("Content-Type", "text/event-stream")
                self.end_headers()
                events = [
                    {"type": "response.output_item.added", "output_index": 0,
                     "item": {"type": "function_call", "id": "fc-1",
                              "call_id": "call-1", "name": name, "arguments": ""}},
                    {"type": "response.function_call_arguments.delta", "output_index": 0,
                     "item_id": "fc-1", "delta": "{}"},
                    {"type": "response.function_call_arguments.done", "output_index": 0,
                     "item_id": "fc-1", "name": name, "arguments": "{}"},
                    {"type": "response.output_item.done", "output_index": 0,
                     "item": {"type": "function_call", "id": "fc-1",
                              "call_id": "call-1", "name": name, "arguments": "{}"}},
                    {"type": "response.completed", "response": {"usage": {
                        "input_tokens": 10, "output_tokens": 2, "total_tokens": 12,
                    }}},
                ]
                for event in events:
                    self.wfile.write(b"data: " + json.dumps(event).encode() + b"\n\n")

        provider = ThreadingHTTPServer(("127.0.0.1", 0), Provider)
        thread = threading.Thread(target=provider.serve_forever, daemon=True)
        thread.start()
        relay = CredentialRelay(
            upstream=f"http://127.0.0.1:{provider.server_port}/v1",
            credential="synthetic-account-secret", model="gpt-6-luna",
            max_requests=1, max_output_tokens=16,
            max_input_tokens_total=10_000, max_output_tokens_total=16,
            input_price_milli_usd_per_million=100,
            output_price_milli_usd_per_million=500,
            api_safe_tool_names=True, api_protocol="responses",
        )
        body = {
            "model": "gpt-6-luna", "stream": True,
            "max_output_tokens": 16, "reasoning": {"effort": "max"},
            "input": [
                {"type": "function_call", "call_id": "call-old",
                 "name": "fs.read", "arguments": "{}"},
                {"type": "function_call_output", "call_id": "call-old", "output": "ok"},
            ],
            "tools": [{"type": "function", "name": "fs.read",
                        "parameters": {"type": "object"}}],
        }
        try:
            response = urllib.request.urlopen(urllib.request.Request(
                relay.base_url + "/responses", data=json.dumps(body).encode(),
                headers={"Authorization": "Bearer " + relay.token},
            )).read()
            self.assertEqual(received[0][0], "/v1/responses")
            sent = received[0][1]
            alias = sent["tools"][0]["name"]
            self.assertTrue(alias.startswith("t_"))
            self.assertEqual(sent["input"][0]["name"], alias)
            self.assertEqual(sent["reasoning"], {"effort": "max"})
            events = [json.loads(line[6:]) for line in response.splitlines()
                      if line.startswith(b"data: {")]
            self.assertEqual(events[0]["item"]["name"], "fs.read")
            self.assertEqual(events[2]["name"], "fs.read")
            self.assertEqual(events[3]["item"]["call_id"], "call-1")
            self.assertEqual(relay.attempts[0]["state"], "completed")
            self.assertEqual(relay.attempts[0]["input_tokens"], 10)
            self.assertEqual(relay.attempts[0]["output_tokens"], 2)
        finally:
            relay.close()
            provider.shutdown()
            provider.server_close()
            thread.join()

    def test_responses_cached_input_uses_proxy_read_price_and_peak_miss_gate(self):
        class Provider(BaseHTTPRequestHandler):
            def log_message(self, *_):
                pass

            def do_POST(self):
                self.rfile.read(int(self.headers["Content-Length"]))
                self.send_response(200)
                self.send_header("Content-Type", "text/event-stream")
                self.end_headers()
                event = {
                    "type": "response.completed",
                    "response": {"usage": {
                        "input_tokens": 1_000,
                        "input_tokens_details": {"cached_tokens": 800},
                        "output_tokens": 200,
                    }},
                }
                self.wfile.write(
                    b"data: " + json.dumps(event).encode() + b"\n\n"
                    b"data: [DONE]\n\n"
                )

        provider = ThreadingHTTPServer(("127.0.0.1", 0), Provider)
        thread = threading.Thread(target=provider.serve_forever, daemon=True)
        thread.start()
        relay = CredentialRelay(
            upstream=f"http://127.0.0.1:{provider.server_port}/v1",
            credential="synthetic-account-secret", model="gpt-6-luna",
            max_requests=1, max_output_tokens=200,
            max_input_tokens_total=10_000, max_output_tokens_total=200,
            max_peak_miss_usd=1,
            input_price_milli_usd_per_million=400,
            cached_input_price_milli_usd_per_million=40,
            output_price_milli_usd_per_million=2_000,
            api_protocol="responses",
        )
        body = json.dumps({
            "model": "gpt-6-luna", "stream": True,
            "max_output_tokens": 200, "input": "synthetic usage probe",
        }).encode()
        try:
            response = urllib.request.urlopen(urllib.request.Request(
                relay.base_url + "/responses", data=body,
                headers={"Authorization": "Bearer " + relay.token},
            )).read()
            self.assertIn(b"[DONE]", response)
            self.assertEqual(relay.attempts[0]["state"], "completed")
            self.assertEqual(relay.attempts[0]["cached_input_tokens"], 800)
            self.assertEqual(relay.attempts[0]["estimated_cost_nano_usd"], 512_000)
            self.assertEqual(relay.attempts[0]["peak_miss_cost_nano_usd"], 800_000)
            with tempfile.TemporaryDirectory() as directory:
                receipt_path = Path(directory) / "receipt.json"
                relay.save_receipt(receipt_path)
                receipt = json.loads(receipt_path.read_text())
                self.assertEqual(receipt["estimated_cost_nano_usd"], 512_000)
                self.assertEqual(receipt["peak_miss_cost_nano_usd"], 800_000)
                self.assertEqual(receipt["cached_input_tokens_committed"], 800)
        finally:
            relay.close()
            provider.shutdown()
            provider.server_close()
            thread.join()

    def test_close_waits_for_an_admitted_response_to_settle_before_receipt(self):
        entered = threading.Event()

        class Provider(BaseHTTPRequestHandler):
            def log_message(self, *_):
                pass

            def do_POST(self):
                self.rfile.read(int(self.headers["Content-Length"]))
                entered.set()
                time.sleep(0.6)
                self.send_response(200)
                self.send_header("Content-Type", "text/event-stream")
                self.end_headers()
                self.wfile.write(
                    b'data: {"usage":{"prompt_tokens":7,"completion_tokens":2}}\n\n'
                    b'data: [DONE]\n\n'
                )

        provider = ThreadingHTTPServer(("127.0.0.1", 0), Provider)
        provider_thread = threading.Thread(target=provider.serve_forever, daemon=True)
        provider_thread.start()
        relay = CredentialRelay(
            upstream=f"http://127.0.0.1:{provider.server_port}",
            credential="synthetic-account-secret", model="test-model",
        )
        body = json.dumps({"model": "test-model", "stream": True,
                           "max_tokens": 8}).encode()

        def call():
            urllib.request.urlopen(urllib.request.Request(
                relay.base_url + "/chat/completions", data=body,
                headers={"Authorization": "Bearer " + relay.token},
            )).read()

        client_thread = threading.Thread(target=call)
        client_thread.start()
        try:
            self.assertTrue(entered.wait(2))
            relay.close()
            client_thread.join(timeout=2)
            self.assertFalse(client_thread.is_alive())
            self.assertEqual(relay.active_calls, 0)
            self.assertEqual(relay.attempts[0]["state"], "completed")
            self.assertEqual(relay.input_tokens_reserved, 0)
        finally:
            if not relay.closed:
                relay.close()
            provider.shutdown()
            provider.server_close()
            provider_thread.join()

    def test_provider_request_interval_paces_a_serial_trial(self):
        arrivals = []

        class Provider(BaseHTTPRequestHandler):
            def log_message(self, *_):
                pass

            def do_POST(self):
                arrivals.append(time.monotonic())
                self.rfile.read(int(self.headers["Content-Length"]))
                self.send_response(200)
                self.send_header("Content-Type", "text/event-stream")
                self.end_headers()
                self.wfile.write(
                    b'data: {"usage":{"prompt_tokens":1,"completion_tokens":1}}\n\n'
                    b'data: [DONE]\n\n'
                )

        provider = ThreadingHTTPServer(("127.0.0.1", 0), Provider)
        thread = threading.Thread(target=provider.serve_forever, daemon=True)
        thread.start()
        relay = CredentialRelay(
            upstream=f"http://127.0.0.1:{provider.server_port}",
            credential="synthetic-account-secret", model="test-model",
            max_requests=2, min_request_interval_ms=80,
        )
        record_ledger = relay._record_ledger

        def delayed_first_admission(kind, record):
            if kind == "admitted" and record["attempt"] == 1:
                time.sleep(0.12)
            return record_ledger(kind, record)

        relay._record_ledger = delayed_first_admission
        body = json.dumps({"model": "test-model", "stream": True,
                           "max_tokens": 1}).encode()
        request = urllib.request.Request(
            relay.base_url + "/chat/completions", data=body,
            headers={"Authorization": "Bearer " + relay.token},
        )
        try:
            urllib.request.urlopen(request).read()
            urllib.request.urlopen(request).read()
            self.assertEqual(len(arrivals), 2)
            self.assertGreaterEqual(arrivals[1] - arrivals[0], 0.06)
        finally:
            relay.close()
            provider.shutdown()
            provider.server_close()
            thread.join()

    def test_close_stops_admitted_request_waiting_for_provider_dispatch(self):
        with tempfile.TemporaryDirectory() as tmp:
            ledger = Path(tmp) / "attempts.jsonl"
            relay = CredentialRelay(
                upstream="http://127.0.0.1:1", credential="fixture-only", model="test-model",
                max_requests=1, min_request_interval_ms=60_000, attempt_ledger_path=ledger,
                ledger_identity="close-before-dispatch",
            )
            request = urllib.request.Request(
                relay.base_url + "/chat/completions",
                data=json.dumps({"model": "test-model", "stream": True, "max_tokens": 1}).encode(),
                headers={"Authorization": "Bearer " + relay.token},
            )
            waiting = threading.Event()
            outcomes = []
            original_wait = relay.upstream_pacing.wait

            def observe_wait(timeout):
                waiting.set()
                return original_wait(timeout)

            def send():
                try:
                    with urllib.request.urlopen(request, timeout=10) as response:
                        outcomes.append((response.status, None))
                except urllib.error.HTTPError as error:
                    with error:
                        outcomes.append((error.code, error.headers.get("X-Relay-Stop-Reason")))

            relay.next_upstream_at = time.monotonic() + 60
            sender = threading.Thread(target=send, daemon=True)
            try:
                with patch.object(relay.upstream_pacing, "wait", side_effect=observe_wait), \
                        patch("terminal_bench_pilot.credential_relay.urllib.request.OpenerDirector.open",
                              autospec=True, side_effect=urllib.request.OpenerDirector.open) as opener:
                    sender.start()
                    self.assertTrue(waiting.wait(5), "request did not reach dispatch wait")
                    relay.close()
                    sender.join(5)
                    self.assertEqual(outcomes, [(429, "closed")])
                    self.assertEqual(opener.call_count, 1, "only the client may open a connection")
                self.assertEqual(relay.active_calls, 0)
                self.assertEqual(relay.attempts[0]["local_error_code"], "closed_before_dispatch")
                self.assertEqual(relay.attempts[0]["state"], "usage_unknown")
                self.assertGreater(relay.input_tokens_reserved, 0)
                accounting = inspect_attempt_ledger(ledger)
                self.assertIsNone(accounting["ledger_error"])
                self.assertTrue(accounting["admission_closed"])
                self.assertEqual(len(accounting["unresolved_attempts"]), 1)
            finally:
                if not relay.closed:
                    relay.close()
                with relay.upstream_pacing:
                    relay.next_upstream_at = 0
                    relay.upstream_pacing.notify_all()
                if sender.ident is not None:
                    sender.join(5)

    def test_mimo_tool_aliases_round_trip_without_changing_text_or_core_names(self):
        received = []

        class Provider(BaseHTTPRequestHandler):
            def log_message(self, *_):
                pass

            def do_POST(self):
                received.append(json.loads(self.rfile.read(int(self.headers["Content-Length"]))))
                self.send_response(200)
                self.send_header("Content-Type", "text/event-stream")
                self.end_headers()
                self.wfile.write(
                    b'data: {"choices":[{"delta":{"content":"ok","tool_calls":null}}]}\n\n'
                )
                self.wfile.write(b'data: {"choices":[{"delta":null}]}\n\n')
                event = {"choices": [{"delta": {"tool_calls": [
                    {"index": 0, "id": "call-1", "type": "function",
                     "function": {"name": _tool_alias("fs.read"), "arguments": "{}"}},
                    {"index": 2, "type": "function",
                     "function": {"name": _tool_alias("fs.read"), "arguments": "{}"}},
                ]}}]}
                line = b"data: " + json.dumps(event).encode() + b"\n\n"
                self.wfile.write(line[:17])
                self.wfile.write(line[17:])
                self.wfile.write(
                    b'data: {"choices":null,"usage":{"prompt_tokens":10,"completion_tokens":2}}\n\n'
                    b'data: [DONE]\n\n'
                )

        provider = ThreadingHTTPServer(("127.0.0.1", 0), Provider)
        thread = threading.Thread(target=provider.serve_forever, daemon=True)
        thread.start()
        relay = CredentialRelay(
            upstream=f"http://127.0.0.1:{provider.server_port}",
            credential="synthetic-account-secret", model="mimo-v2.6-flash",
            max_peak_miss_usd=1, input_price_milli_usd_per_million=140,
            output_price_milli_usd_per_million=280, api_safe_tool_names=True,
            prefer_max_completion_tokens=True, omit_stream_options=True,
            repair_missing_tool_call_ids=True,
        )
        request = {
            "model": "mimo-v2.6-flash", "stream": True, "max_tokens": 8,
            "stream_options": {"include_usage": True},
            "tools": [{"type": "function", "function": {"name": "fs.read",
                        "parameters": {"type": "object"}}}],
            "messages": [
                {"role": "user", "content": "keep fs.read in user text"},
                {"role": "assistant", "content": "checking", "tool_calls": None},
                {"role": "assistant", "tool_calls": [{"type": "function",
                    "id": "old-call", "function": {"name": "fs.read", "arguments": "{}"}}]},
            ],
        }
        try:
            response = urllib.request.urlopen(urllib.request.Request(
                relay.base_url + "/chat/completions", data=json.dumps(request).encode(),
                headers={"Authorization": "Bearer " + relay.token},
            )).read()
            self.assertEqual(received[0]["tools"][0]["function"]["name"],
                             _tool_alias("fs.read"))
            self.assertEqual(received[0]["messages"][2]["tool_calls"][0]["function"]["name"],
                             _tool_alias("fs.read"))
            self.assertEqual(received[0]["messages"][0]["content"],
                             "keep fs.read in user text")
            self.assertEqual(received[0]["max_completion_tokens"], 8)
            self.assertNotIn("max_tokens", received[0])
            self.assertNotIn("stream_options", received[0])
            self.assertIn(b'"name":"fs.read"', response)
            self.assertNotIn(_tool_alias("fs.read").encode(), response)
            events = [json.loads(line[6:]) for line in response.splitlines()
                      if line.startswith(b"data: {")]
            self.assertEqual(events[0]["choices"][0]["delta"]["tool_calls"], [])
            self.assertEqual(events[1]["choices"][0]["delta"], {"tool_calls": []})
            self.assertEqual(
                events[2]["choices"][0]["delta"]["tool_calls"][0]["id"],
                "call-1",
            )
            generated = events[2]["choices"][0]["delta"]["tool_calls"][1]["id"]
            self.assertTrue(generated.startswith("call_relay_"))
            self.assertNotEqual(generated, "call-1")
            self.assertEqual(events[-1]["choices"], [])
            self.assertEqual(relay.attempts[0]["state"], "completed")
            self.assertEqual(relay.attempts[0]["repaired_tool_call_ids"], 1)
            with tempfile.TemporaryDirectory() as directory:
                path = Path(directory) / "receipt.json"
                relay.save_receipt(path)
                saved = json.loads(path.read_text())
                self.assertEqual(saved["estimated_cost_nano_usd"], 1960)
                self.assertNotIn("synthetic-account-secret", path.read_text())
        finally:
            relay.close()
            provider.shutdown()
            provider.server_close()
            thread.join()

    def test_later_provider_id_is_preserved_without_synthesis(self):
        lines = [
            b'data: {"choices":[{"index":0,"delta":{"tool_calls":[{"index":2,"function":{"name":"fs.read","arguments":"{}"}}]}}]}',
            b'data: {"choices":[{"index":0,"delta":{"tool_calls":[{"index":2,"id":"call-late"}]}}]}',
            b'data: [DONE]',
        ]
        rewritten, count = _repair_missing_tool_ids(lines)
        self.assertEqual(count, 0)
        self.assertNotIn(b"call_relay_", b"\n".join(rewritten))
        self.assertIn(b"call-late", rewritten[1])
        malformed = [
            b'data: {"choices":[{"index":0,"delta":{"tool_calls":[{"index":2,"id":""}]}}]}'
        ]
        rewritten, count = _repair_missing_tool_ids(malformed)
        self.assertEqual(count, 0)
        self.assertNotIn(b"call_relay_", rewritten[0])

    def test_tool_alias_rejects_names_that_cannot_fit_provider_limit(self):
        with self.assertRaisesRegex(ValueError, "64-character"):
            _tool_alias("x" * 100)

    def test_upstream_http_status_is_recorded_without_body_and_freezes_locally(self):
        calls = []

        class Provider(BaseHTTPRequestHandler):
            def log_message(self, *_):
                pass

            def do_POST(self):
                calls.append(1)
                self.rfile.read(int(self.headers["Content-Length"]))
                self.send_response(429)
                self.end_headers()
                self.wfile.write(b"synthetic-upstream-secret")

        provider = ThreadingHTTPServer(("127.0.0.1", 0), Provider)
        thread = threading.Thread(target=provider.serve_forever, daemon=True)
        thread.start()
        relay = CredentialRelay(
            upstream=f"http://127.0.0.1:{provider.server_port}",
            credential="synthetic-account-secret", model="test-model",
        )
        body = json.dumps({"model": "test-model", "max_tokens": 8,
                           "stream": True}).encode()
        req = urllib.request.Request(
            relay.base_url + "/chat/completions", data=body,
            headers={"Authorization": "Bearer " + relay.token},
        )
        try:
            with self.assertRaises(urllib.error.HTTPError) as caught:
                urllib.request.urlopen(req)
            self.assertEqual(caught.exception.code, 502)
            self.assertEqual(relay.attempts[0]["upstream_status_code"], 429)
            self.assertTrue(relay.budget_unknown)
            self.assertNotIn("synthetic-upstream-secret", json.dumps(relay.attempts))
            with self.assertRaises(urllib.error.HTTPError) as caught:
                urllib.request.urlopen(req)
            self.assertEqual(caught.exception.code, 423)
            self.assertEqual(
                caught.exception.headers.get("X-Relay-Stop-Reason"), "usage_unknown"
            )
            self.assertEqual(calls, [1])
        finally:
            relay.close()
            provider.shutdown()
            provider.server_close()
            thread.join()

    def test_peak_miss_cost_gate_rejects_before_upstream_and_after_overage(self):
        received = []

        class Provider(BaseHTTPRequestHandler):
            def log_message(self, *_):
                pass

            def do_POST(self):
                received.append(1)
                self.rfile.read(int(self.headers["Content-Length"]))
                self.send_response(200)
                self.send_header("Content-Type", "text/event-stream")
                self.end_headers()
                self.wfile.write(
                    b'data: {"usage":{"prompt_tokens":3400000,"completion_tokens":1}}\n\n'
                    b'data: [DONE]\n\n'
                )

        provider = ThreadingHTTPServer(("127.0.0.1", 0), Provider)
        thread = threading.Thread(target=provider.serve_forever, daemon=True)
        thread.start()
        relay = CredentialRelay(
            upstream=f"http://127.0.0.1:{provider.server_port}",
            credential="synthetic-account-secret", model="test-model",
            max_requests=4, max_output_tokens=1_000_000,
            max_peak_miss_usd=1,
        )

        def send(cap):
            body = json.dumps({"model": "test-model", "max_tokens": cap,
                               "stream": True}).encode()
            return urllib.request.urlopen(urllib.request.Request(
                relay.base_url + "/chat/completions", data=body,
                headers={"Authorization": "Bearer " + relay.token}
            )).read()

        try:
            with self.assertRaises(urllib.error.HTTPError) as caught:
                send(1_000_000)
            self.assertEqual(caught.exception.code, 429)
            self.assertEqual(
                caught.exception.headers.get("X-Relay-Stop-Reason"), "price_limit"
            )
            self.assertEqual(relay.rejections, {"price_limit": 1})
            self.assertEqual(received, [])
            self.assertIn(b"[DONE]", send(8))
            self.assertTrue(relay.budget_exceeded)
            with self.assertRaises(urllib.error.HTTPError) as caught:
                send(8)
            self.assertEqual(caught.exception.code, 429)
            self.assertEqual(received, [1])
        finally:
            relay.close()
            provider.shutdown()
            provider.server_close()
            thread.join()

    def test_aggregate_token_budget_reserves_and_fails_closed_on_unknown_usage(self):
        class Provider(BaseHTTPRequestHandler):
            def log_message(self, *_):
                pass

            def do_POST(self):
                self.rfile.read(int(self.headers["Content-Length"]))
                self.send_response(200)
                self.send_header("Content-Type", "text/event-stream")
                self.end_headers()
                self.wfile.write(b"data: {\"choices\":[]}\n\ndata: [DONE]\n\n")

        provider = ThreadingHTTPServer(("127.0.0.1", 0), Provider)
        thread = threading.Thread(target=provider.serve_forever, daemon=True)
        thread.start()
        relay = CredentialRelay(upstream=f"http://127.0.0.1:{provider.server_port}",
                                credential="synthetic-account-secret", model="test-model",
                                max_requests=4, max_input_tokens_total=10_000,
                                max_output_tokens_total=100)
        try:
            body = json.dumps({"model": "test-model", "max_tokens": 8,
                               "stream": True}).encode()
            req = urllib.request.Request(relay.base_url + "/chat/completions", data=body,
                headers={"Authorization": "Bearer " + relay.token})
            self.assertIn(b"[DONE]", urllib.request.urlopen(req).read())
            self.assertTrue(relay.budget_unknown)
            self.assertIsNone(relay.attempts[0]["response_terminal_event"])
            self.assertFalse(relay.attempts[0]["response_completed"])
            with self.assertRaises(urllib.error.HTTPError) as caught:
                urllib.request.urlopen(req)
            self.assertEqual(caught.exception.code, 423)
            self.assertEqual(
                caught.exception.headers.get("X-Relay-Stop-Reason"), "usage_unknown"
            )
            self.assertEqual(relay.rejections, {"usage_unknown": 1})
        finally:
            relay.close()
            provider.shutdown()
            provider.server_close()
            thread.join()

    def test_streaming_auth_bounds_and_no_upstream_redirect(self):
        received = []
        redirect = [False]

        class Provider(BaseHTTPRequestHandler):
            def log_message(self, *_):
                pass

            def do_POST(self):
                received.append(self.headers.get("Authorization"))
                self.rfile.read(int(self.headers["Content-Length"]))
                if redirect[0]:
                    self.send_response(307)
                    self.send_header("Location", f"http://127.0.0.1:{self.server.server_port}/redirect-target")
                    self.end_headers()
                    return
                self.send_response(200)
                self.send_header("Content-Type", "text/event-stream")
                self.end_headers()
                self.wfile.write(b'data: {"usage":{"prompt_tokens":7,"completion_tokens":2}}\n\ndata: [DONE]\n\n')

        provider = ThreadingHTTPServer(("127.0.0.1", 0), Provider)
        thread = threading.Thread(target=provider.serve_forever, daemon=True)
        thread.start()
        relay = CredentialRelay(upstream=f"http://127.0.0.1:{provider.server_port}",
                                credential="synthetic-account-secret", model="test-model",
                                max_requests=1, max_body_bytes=256, max_output_tokens=8)
        def request(token=None, model="test-model", cap=8, suffix="/chat/completions", **overrides):
            req = urllib.request.Request(relay.base_url + suffix,
                data=json.dumps({"model": model, "max_tokens": cap, "stream": True, **overrides}).encode(),
                headers={"Authorization": "Bearer " + (token or relay.token)})
            return urllib.request.urlopen(req).read()
        try:
            for kwargs, status in [({"token": "bad"}, 401), ({"model": "other"}, 400),
                                   ({"cap": 9}, 400), ({"suffix": "/other"}, 404),
                                   ({"n": 2}, 400), ({"best_of": 2}, 400), ({"stream": False}, 400)]:
                with self.assertRaises(urllib.error.HTTPError) as caught:
                    request(**kwargs)
                self.assertEqual(caught.exception.code, status)
            self.assertEqual(received, [])
            self.assertIn(b"[DONE]", request())
            with self.assertRaises(urllib.error.HTTPError) as caught:
                request()
            self.assertEqual(caught.exception.code, 429)
            self.assertEqual(received, ["Bearer synthetic-account-secret"])
            self.assertEqual(relay.attempts[0]["usage"]["prompt_tokens"], 7)
            self.assertNotIn("synthetic-account-secret", json.dumps(relay.attempts))
            relay.close()
            redirect[0] = True
            relay = CredentialRelay(upstream=f"http://127.0.0.1:{provider.server_port}",
                                    credential="synthetic-account-secret", model="test-model")
            with self.assertRaises(urllib.error.HTTPError) as caught:
                request()
            self.assertEqual(caught.exception.code, 502)
            self.assertEqual(len(received), 2)  # exactly one attempt, no redirected credential
            self.assertEqual(relay.attempts[0]["error_type"], "HTTPError")
            self.assertEqual(relay.attempts[0]["upstream_status_code"], 307)
        finally:
            relay.close()
            provider.shutdown()
            provider.server_close()
            thread.join()

    def test_adapter_only_forwards_trial_nonce(self):
        agent = ContextAgentTerminalBench(grant_file="/tmp/grants.json")
        captured = {}
        async def capture(environment, **kwargs):
            captured.update(kwargs)
        agent.exec_as_agent = capture
        with patch.dict(os.environ, {"OPENAI_API_KEY": "synthetic-account-secret",
                "OPENAI_BASE_URL": "https://account.invalid",
                "OPENAI_BUFFER_STREAM_FOR_RETRY": "1",
                "OPENAI_REQUEST_TIMEOUT_SECS": "600",
                "AGENT_DISABLE_SHELL_EXEC": "1",
                "TB_RELAY_BASE_URL": "http://127.0.0.1:1234/v1", "TB_RELAY_TOKEN": "trial-test"}):
            asyncio.run(agent.run("Implement the task", object()))
        self.assertEqual(captured["env"]["OPENAI_API_KEY"], "trial-test")
        self.assertEqual(captured["env"]["OPENAI_BUFFER_STREAM_FOR_RETRY"], "1")
        self.assertEqual(captured["env"]["OPENAI_REQUEST_TIMEOUT_SECS"], "600")
        self.assertEqual(captured["env"]["AGENT_DISABLE_SHELL_EXEC"], "1")
        self.assertNotIn("synthetic-account-secret", repr(captured))
        with self.assertRaises(AdapterConfigurationError):
            ContextAgentTerminalBench(grant_file="/tmp/g", extra_env={"OPENAI_API_KEY": "secret"})


if __name__ == "__main__":
    unittest.main()
