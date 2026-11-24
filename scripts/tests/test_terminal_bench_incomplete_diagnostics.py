"""Explicit incomplete diagnostics never authorize replay or partial tool execution."""
import http.client
import json
from pathlib import Path
import sys
import unittest
from unittest.mock import patch

sys.path[:0] = [str(Path(__file__).resolve().parents[1]), str(Path(__file__).resolve().parent)]
from test_terminal_bench_retry_gate import fixture, sse


def request(case, **changes):
    value = dict(model=case.relay.model,stream=True,store=False,max_output_tokens=16,input='synthetic',
                 tools=[dict(type='function',name='local_tool')])
    value.update(changes)
    connection = http.client.HTTPConnection(*case.relay.server.server_address,timeout=3)
    case.client_requests += 1
    try:
        connection.request('POST','/v1/responses',body=json.dumps(value).encode(),
                           headers={'Authorization':'Bearer '+case.relay.token,'Content-Type':'application/json'})
        response = connection.getresponse()
        return response.status,dict(response.getheaders()),response.read()
    finally:
        connection.close()


class IncompleteDiagnosticsTests(unittest.TestCase):
    def test_diagnostics_are_independent_of_model_and_gateway_profile(self):
        event=dict(type='response.incomplete',response=dict(incomplete_details=dict(reason='max_output_tokens')))
        for model in ['model-a','another-provider/model-b']:
            with self.subTest(model=model),fixture([sse(event)],model=model) as case:
                self.assertEqual(request(case)[1].get('X-Relay-Incomplete-Reason'),'max_output_tokens')
                self.assertEqual(json.loads(case.calls[0])['model'],model)
                self.assertEqual(case.relay.output_tokens_reserved,16)

    def test_failed_durable_terminal_write_never_exports_incomplete_header(self):
        event=dict(type='response.incomplete',response=dict(incomplete_details=dict(reason='max_output_tokens')))
        with fixture([sse(event)]) as case:
            original=case.relay.attempt_ledger.append
            def append(kind,data):
                if kind=='finished':raise OSError('synthetic durability failure')
                return original(kind,data)
            with patch.object(case.relay.attempt_ledger,'append',side_effect=append):
                _,headers,_=request(case)
            self.assertEqual(headers.get('X-Relay-Stop-Reason'),'ledger_write_failed')
            self.assertNotIn('X-Relay-Incomplete-Reason',headers)
            self.assertNotIn('X-Relay-Retry-Authorized',headers)
            self.assertEqual(case.call_count(),1)
            self.assertEqual(case.relay.output_tokens_reserved,16)

    def test_recognized_reasons_survive_http_receipt_and_durable_ledger_without_retry(self):
        for reason in ['max_output_tokens','content_filter','max_messages','steered']:
            item = dict(type='function_call',id='fc_partial',call_id='call_partial',name='local_tool',arguments='{}')
            partial = sse(dict(type='response.output_item.done',output_index=0,item=item))
            terminal = dict(type='response.incomplete',response=dict(status='incomplete',
                incomplete_details=dict(reason=reason),error=dict(code='request_timeout')))
            with self.subTest(reason=reason),fixture([partial+sse(terminal)]) as case:
                status,headers,body=request(case)
                self.assertEqual(status,502)
                self.assertEqual(headers.get('X-Relay-Stop-Reason'),'usage_unknown')
                self.assertEqual(headers.get('X-Relay-Incomplete-Reason'),reason)
                self.assertNotIn('X-Relay-Retry-Authorized',headers)
                self.assertEqual(body,b'')
                self.assertTrue(case.wait_idle())
                first_reserved=(case.relay.input_tokens_reserved,case.relay.output_tokens_reserved)
                self.assertEqual(first_reserved[1],16)
                self.assertEqual(request(case,input='different follow-up')[0],423)
                self.assertEqual(case.call_count(),1)
                self.assertEqual((case.relay.input_tokens_reserved,case.relay.output_tokens_reserved),first_reserved)
                self.assertEqual(case.relay.retryable_stream_retries_used,0)
                self.assertEqual(case.relay.max_output_tokens,16)
                root=Path(case.directory.name)
                case.relay.save_snapshot(root/'receipt.json')
                receipt=json.loads((root/'receipt.json').read_text())
                ledger=[json.loads(x) for x in (root/'attempts.jsonl').read_text().splitlines()]
                terminal=next(x['data'] for x in ledger if x['kind']=='finished')
                for record in (receipt['attempts'][0],terminal):
                    self.assertEqual(record['response_incomplete_reason'],reason)
                    self.assertEqual(record['response_incomplete_reason_state'],'recognized')
                    self.assertEqual(record['state'],'usage_unknown')

    def test_missing_invalid_and_unrecognized_reasons_are_safe_and_not_guessed(self):
        secret='private-reason-do-not-log'
        cases=[({},'missing'),({'incomplete_details':None},'null'),
               ({'incomplete_details':[]},'invalid'),({'incomplete_details':{}},'missing'),
               ({'incomplete_details':{'reason':None}},'null'),
               ({'incomplete_details':{'reason':False}},'invalid'),
               ({'incomplete_details':{'reason':[secret]}},'invalid'),
               ({'incomplete_details':{'reason':secret}},'unrecognized'),
               ({'incomplete_details':{'reason':'max_output_tokens '+secret}},'unrecognized'),
               ({'status':'completed','incomplete_details':{'reason':'max_output_tokens'}},'conflicting_status')]
        for fields,state in cases:
            event=dict(type='response.incomplete',response={**fields,'message':secret,'reason':'max_output_tokens'})
            with self.subTest(state=state,fields=fields),fixture([sse(event)]) as case:
                _,headers,_=request(case)
                self.assertNotIn('X-Relay-Incomplete-Reason',headers)
                self.assertNotIn('X-Relay-Retry-Authorized',headers)
                self.assertTrue(case.wait_idle())
                record=case.relay.attempts[0]
                self.assertEqual(record['response_incomplete_reason'],'other_or_absent')
                self.assertEqual(record['response_incomplete_reason_state'],state)
                case.relay.save_snapshot(Path(case.directory.name)/'receipt.json')
                for file in ['receipt.json','attempts.jsonl','retry.jsonl']:
                    self.assertNotIn(secret,(Path(case.directory.name)/file).read_text())

    def test_legacy_terminal_alias_and_sse_type_fallback_preserve_reason(self):
        body=sse(dict(type='response.done',response=dict(status='incomplete',
            incomplete_details=dict(reason='max_output_tokens'))))
        fallback=b'event: response.incomplete\ndata: {"response":{"incomplete_details":{"reason":"max_output_tokens"}}}\n\n'
        for payload in [body,fallback]:
            with self.subTest(payload=payload),fixture([payload]) as case:
                self.assertEqual(request(case)[1].get('X-Relay-Incomplete-Reason'),'max_output_tokens')

    def test_progress_details_do_not_create_terminal_reason_or_retry_authority(self):
        progress=sse(dict(type='response.in_progress',response=dict(
            incomplete_details=dict(reason='max_output_tokens'))))
        with fixture([progress]) as case:
            _,headers,_=request(case)
            self.assertNotIn('X-Relay-Incomplete-Reason',headers)
            self.assertNotIn('response_incomplete_reason',case.relay.attempts[0])

    def test_usage_presence_diagnostic_does_not_release_uncertain_reservations(self):
        for usage in [None,dict(input_tokens=3,output_tokens=1),dict(input_tokens=-1), 'invalid']:
            terminal=dict(type='response.incomplete',response=dict(usage=usage,
                incomplete_details=dict(reason='max_output_tokens')))
            with self.subTest(usage=usage),fixture([sse(terminal)]) as case:
                status,headers,_=request(case)
                self.assertEqual(status,502)
                record=case.relay.attempts[0]
                self.assertEqual(record['response_incomplete_usage_present'],isinstance(usage,dict))
                self.assertEqual(case.relay.input_tokens_committed,0)
                self.assertEqual(case.relay.output_tokens_committed,0)
                self.assertEqual(case.relay.output_tokens_reserved,16)
                self.assertNotIn('X-Relay-Retry-Authorized',headers)


if __name__=='__main__':unittest.main()
