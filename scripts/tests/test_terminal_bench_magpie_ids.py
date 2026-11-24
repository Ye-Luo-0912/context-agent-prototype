"""Supplier-free Responses dialect tests; no real endpoint is contacted."""
import copy
import json
from pathlib import Path
import sys
import tempfile
import threading
import unittest
import urllib.error
import urllib.request
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from terminal_bench_pilot.credential_relay import CredentialRelay, _normalize_magpie_item_ids


def lines(events):
    return [line for event in events for line in
            (b'event: ' + event['type'].encode(),
             b'data: ' + json.dumps(event).encode(), b'')]


def fixture():
    item = dict(type='function_call', id='fc_1', call_id='call_1', name='fs_write', arguments='')
    done = {**item, 'arguments': '{"path":"result.txt","content":"ok"}'}
    return [dict(type='response.output_item.added', output_index=1, item=item),
            dict(type='response.function_call_arguments.delta', output_index=1,
                 item_id='fc_1', delta=done['arguments']),
            dict(type='response.function_call_arguments.done', output_index=1,
                 item_id='call_1', call_id='call_1', arguments=done['arguments']),
            dict(type='response.output_item.done', output_index=1, item=done),
            dict(type='response.completed', response=dict(output=[dict(type='reasoning', id='rs_0'), done],
                 usage=dict(input_tokens=12, output_tokens=3)))]


class MagpieItemIdTests(unittest.TestCase):
    def test_explicit_opt_in_requires_buffered_local_glm_and_durable_accounting(self):
        for change in [dict(), dict(model='gpt-6-luna'), dict(api_protocol='chat'),
                       dict(upstream='https://example.invalid/v1'), dict(repair_missing_tool_call_ids=True)]:
            with tempfile.TemporaryDirectory() as directory:
                options = dict(upstream='http://127.0.0.1:1/v1',credential='',
                    allow_unauthenticated_loopback=True,model='zcode/GLM-5.3-Flash',
                    upstream_model='zcode/GLM-5.3-Flash',api_protocol='responses',
                    api_safe_tool_names=True,normalize_magpie_tool_item_ids=True,
                    buffered_inference_only=True,upstream_total_timeout_secs=2,
                    attempt_ledger_path=Path(directory)/'ledger',retry_record_path=Path(directory)/'retry',
                    ledger_identity='synthetic')
                if change:
                    options['require_retry_authorization'] = True
                options.update(change)
                with self.subTest(change=change), self.assertRaises(ValueError):
                    CredentialRelay(**options)

    def test_relay_records_repairs_and_preserves_known_usage_when_identity_is_rejected(self):
        for conflict in [False, True]:
            events = fixture()
            if conflict:
                events[2]['item_id'] = 'unrelated'
            payload = b'\n'.join(lines(events)) + b'\n'

            class Provider(BaseHTTPRequestHandler):
                def log_message(self, *_):
                    pass

                def do_POST(self):
                    self.rfile.read(int(self.headers['Content-Length']))
                    self.send_response(200)
                    self.send_header('Content-Type','text/event-stream')
                    self.send_header('Content-Length',str(len(payload)))
                    self.end_headers()
                    self.wfile.write(payload)

            provider = ThreadingHTTPServer(('127.0.0.1',0), Provider)
            thread = threading.Thread(target=provider.serve_forever,daemon=True)
            thread.start()
            try:
                with tempfile.TemporaryDirectory() as directory:
                    root = Path(directory)
                    relay = CredentialRelay(upstream=f'http://127.0.0.1:{provider.server_port}/v1',
                        credential='',allow_unauthenticated_loopback=True,model='zcode/GLM-5.3-Flash',
                        upstream_model='zcode/GLM-5.3-Flash',api_protocol='responses',
                        api_safe_tool_names=True,normalize_magpie_tool_item_ids=True,
                        require_retry_authorization=True,buffered_inference_only=True,
                        upstream_total_timeout_secs=2,max_requests=1,max_output_tokens=16,
                        attempt_ledger_path=root/'ledger',retry_record_path=root/'retry',ledger_identity='synthetic')
                    try:
                        request = urllib.request.Request(relay.base_url+'/responses',data=json.dumps(dict(
                            model='zcode/GLM-5.3-Flash',stream=True,store=False,max_output_tokens=16,
                            input='synthetic',tools=[])).encode(),headers={'Authorization':'Bearer '+relay.token})
                        if conflict:
                            with self.assertRaises(urllib.error.HTTPError) as rejected:
                                urllib.request.urlopen(request,timeout=5)
                            self.assertEqual(rejected.exception.code,502)
                            self.assertNotEqual(rejected.exception.headers.get('X-Context-Agent-Retry-Authorized'),'true')
                        else:
                            with urllib.request.urlopen(request,timeout=5) as response:
                                body = response.read()
                            decoded = [json.loads(line[6:]) for line in body.splitlines() if line.startswith(b'data: ')]
                            self.assertEqual(decoded[2]['item_id'],'fc_1')
                        relay.close()
                        relay.save_receipt(root/'receipt')
                        receipt = json.loads((root/'receipt').read_text())
                        self.assertEqual(receipt['input_tokens_committed'],12)
                        self.assertEqual(receipt['output_tokens_committed'],3)
                        self.assertEqual(receipt['input_tokens_reserved'],0)
                        self.assertEqual(receipt['output_tokens_reserved'],0)
                        self.assertFalse(receipt['budget_unknown'])
                        self.assertEqual(receipt['active_calls_after_close'],0)
                        self.assertTrue(receipt['ledger_closed_recorded'])
                        self.assertEqual(receipt['attempts'][0]['state'],'completed')
                        self.assertEqual(receipt['attempts'][0].get('magpie_item_identity_conflict',False),conflict)
                    finally:
                        relay.close()
            finally:
                provider.shutdown(); provider.server_close(); thread.join(timeout=2)

    def test_only_recorded_call_reference_changes_and_ids_arguments_headers_survive(self):
        events = fixture()
        original = lines(events)
        result, count = _normalize_magpie_item_ids(original)
        self.assertEqual(count, 1)
        expected = copy.deepcopy(events)
        expected[2]['item_id'] = 'fc_1'
        decoded = [json.loads(line[6:]) for line in result if line.startswith(b'data: ')]
        self.assertEqual(decoded, expected)
        self.assertEqual([line for line in result if not line.startswith(b'data: ')],
                         [line for line in original if not line.startswith(b'data: ')])
        self.assertEqual(original, lines(events))

    def test_correct_two_namespace_events_are_byte_identical(self):
        events = fixture()
        events[2]['item_id'] = 'fc_1'
        original = lines(events)
        self.assertEqual(_normalize_magpie_item_ids(original), (original, 0))

    def test_call_only_reference_requires_the_exact_recorded_pair(self):
        events = fixture()
        del events[2]['item_id']
        result, count = _normalize_magpie_item_ids(lines(events))
        self.assertEqual(count, 1)
        self.assertEqual(json.loads(result[7][6:])['item_id'], 'fc_1')

    def test_unknown_missing_contradictory_and_cross_slot_identities_fail_closed(self):
        cases = []
        for field, value in [('item_id','unknown'), ('item_id',None), ('call_id','other'),
                             ('call_id',False), ('output_index',True), ('output_index',65536)]:
            events = fixture(); events[2][field] = value; cases.append(events)
        events = fixture(); del events[2]['item_id']; del events[2]['call_id']; cases.append(events)
        events = fixture(); events.pop(0); cases.append(events)
        for field in ['id','call_id','type']:
            events = fixture(); events[3]['item'][field] = 'contradiction'; cases.append(events)
        for field in ['id','call_id']:
            events = fixture()
            other = {**events[0]['item'], 'id':'fc_2', 'call_id':'call_2'}
            other[field] = events[0]['item'][field]
            events.insert(1, dict(type='response.output_item.added', output_index=2, item=other))
            cases.append(events)
        events = fixture()
        events.insert(1, dict(type='response.output_item.added', output_index=2,
                             item=dict(type='reasoning',id='call_1')))
        cases.append(events)
        for number, events in enumerate(cases):
            with self.subTest(case=number), self.assertRaisesRegex(ValueError, 'Magpie Responses identity'):
                _normalize_magpie_item_ids(lines(events))

    def test_identity_metadata_bound(self):
        events = [dict(type='response.output_item.added', output_index=i,
                       item=dict(type='reasoning', id=f'rs_{i}')) for i in range(513)]
        with self.assertRaisesRegex(ValueError, 'Magpie Responses identity'):
            _normalize_magpie_item_ids(lines(events))


if __name__ == '__main__':
    unittest.main()
