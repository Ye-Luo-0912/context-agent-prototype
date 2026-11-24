"""Fragmentation must not turn bounded function arguments into unknown usage."""
import json
import hashlib
from contextlib import contextmanager
from pathlib import Path
import sys
import threading
import tempfile
import tracemalloc
import unittest
import urllib.error
import urllib.request
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from terminal_bench_pilot.credential_relay import CredentialRelay, _tool_alias, _ResponsesSseBuffer, _BoundedSseLines


def event_bytes(event):
    return (b'event: '+event['type'].encode()+b'\n' + b'data: '
            +json.dumps(event,ensure_ascii=False,separators=(',',':')).encode()+b'\n\n')


def fragmented_call(*, complete=True, tool_name='fs.write', obfuscation=False):
    # Standard typed deltas; no padding, body echo or synthetic huge field.
    item='fc_'+('a'*48)
    response_id='resp_'+('b'*48)
    arguments=json.dumps({'path':'fragmentation-fixture.txt','content':'x'*32672},separators=(',',':'))
    events=[{'type':'response.created','response':{'id':response_id}},
            {'type':'response.output_item.added','output_index':0,
             'item':{'type':'function_call','id':item,'call_id':'call_fixture',
                     'name':_tool_alias(tool_name),'arguments':''}}]
    events.extend({'type':'response.function_call_arguments.delta','item_id':item,
                   'response_id':response_id,'output_index':0,'sequence_number':i+2,'delta':ch,
                   **({'obfuscation':f'{i:016x}'} if obfuscation else {})}
                  for i,ch in enumerate(arguments))
    events.extend([{'type':'response.function_call_arguments.done','item_id':item,
                   'output_index':0,'sequence_number':len(arguments)+2,'arguments':arguments},
                  {'type':'response.output_item.done','output_index':0,
                   'item':{'type':'function_call','id':item,'call_id':'call_fixture',
                           'name':_tool_alias(tool_name),'arguments':arguments}}])
    if complete:
        events.append({'type':'response.completed','response':{'id':response_id,'output':[],
                       'usage':{'input_tokens':3,'output_tokens':8192}}})
    payload=b''.join(map(event_bytes,events))
    assert len(payload)>8*1024*1024
    return payload,arguments


@contextmanager
def local_relay(payload, *, max_requests=1, sse_storage_policy="strict_line",
                max_sse_line_bytes=1024*1024):
    calls=[]
    class Provider(BaseHTTPRequestHandler):
        def log_message(self,*_):pass
        def do_POST(self):
            request=json.loads(self.rfile.read(int(self.headers['Content-Length'])))
            calls.append(request)
            body=payload(request) if callable(payload) else payload
            self.send_response(200)
            self.send_header('Content-Type','text/event-stream')
            self.send_header('Content-Length',str(len(body)))
            self.end_headers()
            try:self.wfile.write(body)
            except (BrokenPipeError,ConnectionResetError):pass
    server=ThreadingHTTPServer(('127.0.0.1',0),Provider)
    thread=threading.Thread(target=server.serve_forever,daemon=True);thread.start()
    relay=None
    with tempfile.TemporaryDirectory() as directory:
        try:
            relay=CredentialRelay(upstream=f'http://127.0.0.1:{server.server_port}/v1',
                 credential='',allow_unauthenticated_loopback=True,model='fixture',api_protocol='responses',
                 api_safe_tool_names=True,require_retry_authorization=True,buffered_inference_only=True,
                 sse_storage_policy=sse_storage_policy,max_sse_line_bytes=max_sse_line_bytes,
                 max_requests=max_requests,max_body_bytes=9*1024*1024,max_output_tokens=16384,max_reported_output_tokens_per_request=24576,
                 upstream_timeout_secs=30,upstream_total_timeout_secs=20,
                 retry_record_path=Path(directory)/'retry.jsonl',attempt_ledger_path=Path(directory)/'ledger.jsonl',
                 ledger_identity='fragmentation-fixture')
            yield relay,calls
        finally:
            if relay is not None:relay.close()
            server.shutdown();server.server_close();thread.join()


def fixture_request(relay, **fields):
    return urllib.request.Request(relay.base_url+'/responses',
        data=json.dumps({'model':'fixture','stream':True,'store':False,
            'max_output_tokens':16384,'input':'synthetic fragmentation fixture',
            'tools':[{'type':'function','name':'fs.write','parameters':{'type':'object'}}],
            **fields}).encode(),
        headers={'Authorization':'Bearer '+relay.token})


class WireBudgetTests(unittest.TestCase):
    def test_large_escaped_event_preserves_required_values_and_next_request_without_new_quota(self):
        opaque = '\U0001f680' * 750_000
        item = {'type':'reasoning','id':'rs_escaped_envelope','encrypted_content':opaque,
                'summary':[], 'vendor_metadata':{'boolean':True,'integer':1,'float':1.0}}
        public = {'type':'function_call','id':'fc_kept','call_id':'call_kept',
                  'name':_tool_alias('fs.write'),'arguments':json.dumps({'path':'fixture.txt','content':'公开原始值'})}
        done = {'type':'response.output_item.done','output_index':0,'item':item}
        terminal = {'type':'response.completed','response':{'output':[item,public],
                    'usage':{'input_tokens':3,'output_tokens':7}}}
        encoded = lambda event: b'data: '+json.dumps(event,ensure_ascii=True).encode()+b'\n\n'
        payload = encoded(done) + encoded(terminal)
        self.assertGreater(len(encoded(done)),8*1024*1024)
        seen = [0]
        def provider(request):
            seen[0] += 1
            if seen[0] == 1: return payload
            return event_bytes({'type':'response.completed','response':{
                'output':[],'usage':{'input_tokens':3,'output_tokens':7}}})
        with local_relay(provider,max_requests=2,sse_storage_policy='response_envelope') as (relay,calls):
            with urllib.request.urlopen(fixture_request(relay,include=['reasoning.encrypted_content']),timeout=30) as response:
                events=[json.loads(line[6:]) for line in response.read().splitlines() if line.startswith(b'data: ')]
            retained=events[-1]['response']['output']
            self.assertEqual(retained[0],item)
            self.assertEqual(retained[1],dict(public,name='fs.write'))
            self.assertIs(type(retained[0]['vendor_metadata']['boolean']),bool)
            self.assertIs(type(retained[0]['vendor_metadata']['integer']),int)
            self.assertIs(type(retained[0]['vendor_metadata']['float']),float)
            with urllib.request.urlopen(fixture_request(relay,input=retained,include=['reasoning.encrypted_content']),timeout=30) as response:
                response.read()
            self.assertEqual(hashlib.sha256(calls[1]['input'][0]['encrypted_content'].encode()).digest(),hashlib.sha256(opaque.encode()).digest())
            self.assertEqual([row['state'] for row in relay.attempts],['completed','completed'])
            self.assertGreater(relay.attempts[0]['canonicalized_large_events'],0)
            self.assertEqual(relay.output_tokens_reserved,0)
            self.assertFalse(relay.non_retryable_unknown)
            self.assertEqual(len(calls),2)

    def large_reasoning_response(self, *, terminal=True):
        item={'type':'reasoning','id':'rs_fixture','summary':[],
              'encrypted_content':'opaque-fixture-'+('x'*(2*1024*1024+32768))}
        events=[{'type':'response.output_item.done','output_index':0,'item':item}]
        if terminal:
            events.append({'type':'response.completed','response':{
                'output':[item], 'usage':{'input_tokens':3,'output_tokens':8192}}})
        return b''.join(map(event_bytes,events)),item

    def test_response_envelope_preserves_requested_reasoning_above_legacy_two_mib(self):
        payload,item=self.large_reasoning_response()
        for policy,accepted in [('strict_line',False),('response_envelope',True)]:
            with self.subTest(policy=policy):
                with local_relay(payload,sse_storage_policy=policy,max_sse_line_bytes=2*1024*1024) as (relay,calls):
                    request=fixture_request(relay,include=['reasoning.encrypted_content'])
                    if not accepted:
                        with self.assertRaises(urllib.error.HTTPError):
                            urllib.request.urlopen(request,timeout=20)
                        self.assertEqual(relay.attempts[0]['local_error_code'],'sse_line_bytes_limit')
                        self.assertEqual(relay.output_tokens_reserved,24576)
                    else:
                        with urllib.request.urlopen(request,timeout=20) as response:body=response.read()
                        events=[json.loads(line[6:]) for line in body.splitlines() if line.startswith(b'data: ')]
                        restored=events[-1]['response']['output'][0]['encrypted_content']
                        self.assertEqual(hashlib.sha256(restored.encode()).digest(),
                                         hashlib.sha256(item['encrypted_content'].encode()).digest())
                        self.assertEqual(relay.attempts[0]['state'],'completed')
                        self.assertEqual(relay.attempts[0]['sse_effective_event_limit_bytes'],32*1024*1024)
                        self.assertGreater(relay.attempts[0]['max_sse_line_bytes_seen'],2*1024*1024)
                        self.assertEqual(relay.output_tokens_reserved,0)
                        self.assertEqual(relay.output_tokens_committed,8192)
                        self.assertFalse(relay.non_retryable_unknown)
                        self.assertNotIn('discarded_unrequested_encrypted_bytes',relay.attempts[0])
                    self.assertEqual(len(calls),1)

    def test_response_envelope_preserves_large_arguments_and_unicode_text(self):
        arguments=json.dumps({'content':'界😀\\\"' * 190000},ensure_ascii=False)
        item={'type':'function_call','id':'fc_fixture','call_id':'call_fixture',
              'name':_tool_alias('fs.write'),'arguments':arguments}
        event={'type':'response.completed','response':{'output':[item],
              'usage':{'input_tokens':3,'output_tokens':8192}}}
        payload=event_bytes(event)
        self.assertGreater(len(payload),2*1024*1024)
        with local_relay(payload,sse_storage_policy='response_envelope',max_sse_line_bytes=2*1024*1024) as (relay,calls):
            with urllib.request.urlopen(fixture_request(relay),timeout=20) as response:body=response.read()
            actual=json.loads(next(line[6:] for line in body.splitlines() if line.startswith(b'data: ')))
            call=actual['response']['output'][0]
            self.assertEqual(call['name'],'fs.write')
            self.assertEqual(call['call_id'],'call_fixture')
            self.assertEqual(hashlib.sha256(call['arguments'].encode()).digest(),
                             hashlib.sha256(arguments.encode()).digest())
            self.assertEqual(relay.attempts[0]['state'],'completed')
            self.assertEqual(len(calls),1)

    def test_large_response_missing_terminal_keeps_unknown_and_blocks_new_forward(self):
        payload,_=self.large_reasoning_response(terminal=False)
        with local_relay(payload,max_requests=2,sse_storage_policy='response_envelope') as (relay,calls):
            with self.assertRaises(urllib.error.HTTPError):
                urllib.request.urlopen(fixture_request(relay,include=['reasoning.encrypted_content']),timeout=20)
            self.assertEqual(relay.attempts[0]['local_error_code'],'responses_terminal_missing')
            self.assertEqual(relay.attempts[0]['forwarded_response_bytes'],0)
            self.assertEqual(relay.output_tokens_reserved,24576)
            with self.assertRaises(urllib.error.HTTPError) as blocked:
                urllib.request.urlopen(fixture_request(relay),timeout=20)
            self.assertEqual(blocked.exception.code,423)
            self.assertEqual(len(calls),1)

    def test_response_envelope_unfinished_and_aggregate_storage_limits_remain_finite(self):
        oversized=b'data: {"type":"response.completed","padding":"'+b'x'*(32*1024*1024)
        malformed=b'data: {"type":"response.completed","padding":"'+b'x'*(2*1024*1024+1024)+b'\n\n'
        for payload,code in [(oversized,'sse_line_bytes_limit'),(malformed,'malformed_sse_json')]:
            with self.subTest(code=code):
                with local_relay(payload,sse_storage_policy='response_envelope') as (relay,calls):
                    with self.assertRaises(urllib.error.HTTPError):
                        urllib.request.urlopen(fixture_request(relay),timeout=20)
                    self.assertEqual(relay.attempts[0]['local_error_code'],code)
                    self.assertTrue(relay.non_retryable_unknown)
                    self.assertEqual(relay.output_tokens_reserved,24576)
                    self.assertEqual(relay.attempts[0]['forwarded_response_bytes'],0)
        # Identical done/terminal snapshots are one retained logical item.
        item={'type':'reasoning','id':'rs_fixture','encrypted_content':'x'*(4*1024*1024)}
        payload=b''.join(map(event_bytes,[
            {'type':'response.output_item.done','output_index':0,'item':item},
            {'type':'response.completed','response':{'output':[item],
             'usage':{'input_tokens':3,'output_tokens':8192}}}]))
        with local_relay(payload,sse_storage_policy='response_envelope') as (relay,calls):
            with urllib.request.urlopen(fixture_request(relay,include=['reasoning.encrypted_content']),timeout=20) as response:
                body=response.read()
            terminal=json.loads(next(line[6:] for line in body.splitlines() if line.startswith(b'data: ')))
            self.assertEqual(hashlib.sha256(terminal['response']['output'][0]['encrypted_content'].encode()).digest(),
                             hashlib.sha256(item['encrypted_content'].encode()).digest())
            self.assertEqual(relay.attempts[0]['deduplicated_reasoning_snapshots'],1)
            self.assertEqual(relay.attempts[0]['state'],'completed')
        # Transport remains finite even when each individual frame fits.
        distinct=[dict(item,id=f'rs_distinct_{i}',encrypted_content=str(i)*(8*1024*1024-2048)) for i in range(5)]
        payload=b''.join(event_bytes({'type':'response.output_item.done','output_index':i,'item':value})
            for i,value in enumerate(distinct))
        payload+=event_bytes({'type':'response.completed','response':{'output':[],
            'usage':{'input_tokens':3,'output_tokens':8192}}})
        with local_relay(payload,sse_storage_policy='response_envelope') as (relay,calls):
            with self.assertRaises(urllib.error.HTTPError):
                urllib.request.urlopen(fixture_request(relay,include=['reasoning.encrypted_content']),timeout=20)
            self.assertEqual(relay.attempts[0]['local_error_code'],'rewritten_response_bytes_limit')
            self.assertTrue(relay.non_retryable_unknown)
            self.assertEqual(relay.attempts[0]['forwarded_response_bytes'],0)

    def test_response_envelope_cannot_enable_unbuffered_or_foreign_protocol(self):
        for options in ({},{'api_protocol':'chat'},{'sse_storage_policy':'unbounded'}):
            with self.subTest(options=options):
                args={'upstream':'http://127.0.0.1:1/v1','credential':'','model':'fixture',
                      'allow_unauthenticated_loopback':True,'sse_storage_policy':'response_envelope'}
                with self.assertRaises(ValueError):CredentialRelay(**(args|options))

    def test_identical_reasoning_snapshots_do_not_drop_public_calls_or_headers(self):
        item={'type':'reasoning','id':'rs_shared','encrypted_content':'opaque-'+'x'*2048,
              'summary':[{'type':'summary_text','text':'public summary 界'}]}
        call={'type':'function_call','id':'fc_one','call_id':'call_one','name':'fs.write','arguments':'{"content":"界\\n"}'}
        events=[{'type':'response.output_item.done','output_index':0,'item':item},
                {'type':'response.output_item.done','output_index':1,'item':call},
                {'type':'response.completed','response':{'output':[item,call],
                    'usage':{'input_tokens':3,'output_tokens':7}}}]
        actual,record=self.compact(events,response_cap=4000)
        self.assertEqual(actual,[events[1],events[2]])
        self.assertEqual(record['deduplicated_reasoning_snapshots'],1)
        # Routing/reconnection headers make an event independently observable.
        record={};buffer=_ResponsesSseBuffer(record,8192)
        for line in [b'id: independent-snapshot',*event_bytes(events[0]).splitlines()]:buffer.append(line)
        for line in event_bytes(events[2]).splitlines():buffer.append(line)
        lines=buffer.finish()
        self.assertIn(b'id: independent-snapshot',lines)
        self.assertNotIn('deduplicated_reasoning_snapshots',record)

    def test_changed_reasoning_identity_value_or_unknown_metadata_is_not_deduplicated(self):
        item={'type':'reasoning','id':'rs_one','encrypted_content':'opaque-abc'}
        done={'type':'response.output_item.done','output_index':0,'item':item}
        for first,other in [(done,dict(item,id='rs_two')),
                            (done,dict(item,encrypted_content='opaque-def')),
                            (dict(done,output_index=1),item),
                            (dict(done,vendor_metadata={'keep':True}),item)]:
            terminal={'type':'response.completed','response':{'output':[other],
                'usage':{'input_tokens':3,'output_tokens':7}}}
            actual,record=self.compact([first,terminal])
            self.assertEqual(actual,[first,terminal])
            self.assertNotIn('deduplicated_reasoning_snapshots',record)

    def test_delta_padding_is_omitted_but_nondelta_or_unknown_fields_are_preserved(self):
        item={'type':'reasoning','id':'rs_padding','encrypted_content':'required-opaque'}
        event={'type':'response.output_text.delta','output_index':0,'delta':'public text',
               'obfuscation':'x'*200000}
        terminal={'type':'response.completed','response':{'output':[item],
            'usage':{'input_tokens':3,'output_tokens':7}}}
        actual,record=self.compact([event,terminal],response_cap=1024)
        self.assertEqual(actual,[{k:v for k,v in event.items() if k!='obfuscation'},terminal])
        self.assertEqual(record['omitted_transport_obfuscation_bytes'],200000)
        self.assertEqual(actual[-1]['response']['output'][0]['encrypted_content'],'required-opaque')
        unknown={'type':'response.output_item.done','output_index':0,'item':item,'obfuscation':'opaque-vendor-extra'}
        unchanged,record=self.compact([unknown])
        self.assertEqual(unchanged,[unknown])
        self.assertNotIn('omitted_transport_obfuscation_fields',record)
        unchanged,record=self.compact([unknown,terminal])
        self.assertEqual(unchanged,[unknown,terminal])
        self.assertNotIn('deduplicated_reasoning_snapshots',record)

    def test_unknown_nested_json_types_do_not_make_snapshots_identical(self):
        item={'type':'reasoning','id':'rs_typed','encrypted_content':'opaque-abc'}
        for before,after in [(True,1),(1,1.0),([{'value':False}],[{'value':0}])]:
            first={'type':'response.output_item.done','output_index':0,
                   'item':dict(item,vendor_metadata=before)}
            terminal={'type':'response.completed','response':{
                'output':[dict(item,vendor_metadata=after)],
                'usage':{'input_tokens':3,'output_tokens':7}}}
            unchanged,record=self.compact([first,terminal])
            self.assertEqual(len(unchanged),2)
            self.assertIs(type(unchanged[0]['item']['vendor_metadata']),type(before))
            self.assertIs(type(unchanged[1]['response']['output'][0]['vendor_metadata']),type(after))
            self.assertNotIn('deduplicated_reasoning_snapshots',record)

    def test_wire_overhead_above_eight_mib_remains_lossless_with_finite_transport_envelope(self):
        items=[{'type':'reasoning','id':f'rs_metadata_{i}','summary':[]} for i in range(3)]
        events=[{'type':'response.output_item.done','output_index':i,'item':item,
                 'vendor_metadata':'x'*(3*1024*1024)} for i,item in enumerate(items)]
        terminal={'type':'response.completed','response':{'output':items,'usage':{'input_tokens':3,'output_tokens':7}}}
        payload=b''.join(map(event_bytes,events+[terminal]))
        self.assertGreater(len(payload),8*1024*1024)
        with local_relay(payload,sse_storage_policy='response_envelope') as (relay,calls):
            with urllib.request.urlopen(fixture_request(relay),timeout=30) as response:
                actual=[json.loads(x[6:]) for x in response.read().splitlines() if x.startswith(b'data: ')]
            self.assertEqual(actual,events+[terminal])
            self.assertEqual(relay.attempts[0]['state'],'completed')
            self.assertEqual(relay.attempts[0]['sse_effective_event_limit_bytes'],32*1024*1024)
            self.assertEqual(relay.max_buffered_response_bytes,32*1024*1024)

    def test_multiple_done_versions_never_hide_conflicts_or_change_native_last_snapshot(self):
        first={'type':'reasoning','id':'rs_versioned','encrypted_content':'first-value'}
        second=dict(first,encrypted_content='second-value')
        events=[{'type':'response.output_item.done','output_index':0,'item':first},
                {'type':'response.output_item.done','output_index':0,'item':second},
                {'type':'response.completed','response':{'output':[second],
                    'usage':{'input_tokens':3,'output_tokens':7}}}]
        actual,record=self.compact(events)
        self.assertEqual(actual,events)
        self.assertNotIn('deduplicated_reasoning_snapshots',record)

    def test_large_snapshot_survives_real_relay_and_next_actual_http_request(self):
        item={'type':'reasoning','id':'rs_next_request','encrypted_content':'x'*(4*1024*1024)}
        first=b''.join(map(event_bytes,[
            {'type':'response.output_item.done','output_index':0,'item':item},
            {'type':'response.completed','response':{'output':[item],
                'usage':{'input_tokens':3,'output_tokens':8192}}}]))
        count=[0]
        def provider(request):
            count[0]+=1
            if count[0]==1:return first
            return event_bytes({'type':'response.completed','response':{
                'output':[],'usage':{'input_tokens':3,'output_tokens':7}}})
        with local_relay(provider,max_requests=2,sse_storage_policy='response_envelope') as (relay,calls):
            with urllib.request.urlopen(fixture_request(relay,include=['reasoning.encrypted_content']),timeout=20) as response:
                received=[json.loads(x[6:]) for x in response.read().splitlines() if x.startswith(b'data: ')]
            carrier=received[-1]['response']['output'][0]
            with urllib.request.urlopen(fixture_request(relay,input=[carrier],include=['reasoning.encrypted_content']),timeout=20) as response:
                response.read()
            self.assertEqual(len(calls),2)
            self.assertEqual(hashlib.sha256(calls[1]['input'][0]['encrypted_content'].encode()).digest(),
                             hashlib.sha256(item['encrypted_content'].encode()).digest())
            self.assertTrue(all(r['state']=='completed' for r in relay.attempts))
            self.assertEqual(relay.input_tokens_reserved,0)

    def compact(self, events, *, cap=1024*1024, response_cap=8*1024*1024):
        record={}
        buffer=_ResponsesSseBuffer(record,cap,response_cap)
        for event in events:
            for line in event_bytes(event).splitlines():buffer.append(line)
        lines=buffer.finish()
        return [json.loads(line[6:]) for line in lines if line.startswith(b'data: ')],record

    def delta(self, text, seq, index=0, **extra):
        return {'type':'response.function_call_arguments.delta','output_index':index,
                'item_id':f'item-{index}','sequence_number':seq,'delta':text,**extra}

    def test_unicode_escapes_and_sequence_order_are_lossless(self):
        parts=['界','😀','\\','\n','\x00','"','x']*3000
        events=[self.delta(part,i) for i,part in enumerate(parts)]
        actual,record=self.compact(events)
        self.assertEqual(''.join(x['delta'] for x in actual),''.join(parts))
        self.assertEqual(actual[-1]['sequence_number'],len(parts)-1)
        self.assertEqual([x['sequence_number'] for x in actual],sorted(x['sequence_number'] for x in actual))
        self.assertLess(len(actual),len(events))
        self.assertEqual(record['sse_delta_field_sizes']['response.function_call_arguments.delta']['total_utf8_bytes'],len(''.join(parts).encode()))

    def test_text_summary_and_refusal_deltas_preserve_routing_and_text(self):
        for kind in ['response.output_text.delta','response.reasoning_summary_text.delta','response.refusal.delta']:
            with self.subTest(kind=kind):
                events=[{'type':kind,'output_index':0,'content_index':0,'sequence_number':i,
                         'item_id':'message','delta':part} for i,part in enumerate(['界','\\','😀']*1000)]
                actual,_=self.compact(events)
                self.assertEqual(''.join(e['delta'] for e in actual),'界\\😀'*1000)
                self.assertTrue(all(e['content_index']==0 and e['item_id']=='message' for e in actual))

    def test_interleaved_identity_and_extra_metadata_are_not_reordered(self):
        events=[self.delta('a',1,0),self.delta('b',2,1),self.delta('c',3,0),
                self.delta('d',4,0,custom={'phase':1}),self.delta('e',5,0,custom={'phase':2})]
        actual,_=self.compact(events)
        self.assertEqual(actual,events)

    def test_missing_or_nonincreasing_sequence_preserves_events(self):
        a=self.delta('a',2);b=self.delta('b',2);c=self.delta('c',1)
        d=self.delta('d',3);del d['sequence_number']
        actual,_=self.compact([a,b,c,d])
        self.assertEqual(actual,[a,b,c,d])

    def test_id_retry_comment_and_unknown_event_fields_are_preserved(self):
        record={};buffer=_ResponsesSseBuffer(record,1024)
        first=self.delta('a',1);second=self.delta('b',2)
        for line in event_bytes(first).splitlines():buffer.append(line)
        buffer.append(b'id: reconnect-marker')
        buffer.append(b'retry: 1000')
        buffer.append(b': heartbeat')
        buffer.append(b'data: '+json.dumps(second).encode());buffer.append(b'')
        buffer.append(b'event: vendor.event');buffer.append(b'data: {"type":"vendor.event","value":"keep"}');buffer.append(b'')
        lines=buffer.finish()
        self.assertIn(b'id: reconnect-marker',lines)
        self.assertIn(b'retry: 1000',lines)
        self.assertIn(b': heartbeat',lines)
        actual=[json.loads(x[6:]) for x in lines if x.startswith(b'data: ')]
        self.assertEqual(actual,[first,second,{'type':'vendor.event','value':'keep'}])

    def test_zero_length_delta_flood_uses_bounded_memory(self):
        record={};buffer=_ResponsesSseBuffer(record,1024*1024)
        tracemalloc.start()
        try:
            for i in range(40000):
                for line in event_bytes(self.delta('',i)).splitlines():buffer.append(line)
            _,peak=tracemalloc.get_traced_memory()
            self.assertLess(peak,512*1024)
        finally:tracemalloc.stop()
        actual=[json.loads(x[6:]) for x in buffer.finish() if x.startswith(b'data: ')]
        self.assertEqual(actual[0]['delta'],'')
        self.assertEqual(actual[0]['sequence_number'],39999)
        self.assertEqual(record['coalesced_delta_events'],39999)

    def test_real_retained_content_limit_still_rejects(self):
        with self.assertRaisesRegex(ValueError,'rewritten response bound exceeded'):
            self.compact([self.delta('x'*1000,1)],response_cap=512)

    def test_non_string_obfuscation_and_unknown_metadata_stay_distinct(self):
        events=[self.delta('a',1,obfuscation={'vendor':1}),
                self.delta('b',2,obfuscation={'vendor':2}),
                self.delta('c',3,custom_padding='one'),self.delta('d',4,custom_padding='two')]
        actual,_=self.compact(events)
        self.assertEqual(actual,events)

    def test_sequence_and_metadata_overhead_cannot_create_oversized_merged_line(self):
        events=[self.delta('\x00',10**80+i,tag='x'*320) for i in range(150)]
        self.assertTrue(all(len(event_bytes(e).splitlines()[1])<=1024 for e in events))
        actual,_=self.compact(events,cap=1024)
        self.assertEqual(''.join(e['delta'] for e in actual),'\x00'*150)
        self.assertTrue(all(len(event_bytes(e).splitlines()[1])<=1024 for e in actual))
        self.assertEqual(actual[-1]['sequence_number'],10**80+149)

    def test_opaque_reasoning_unfinished_line_stays_bounded_without_wire_cap(self):
        framer=_BoundedSseLines(1024,True,{})
        prefix=b'data: {"type":"response.output_item.done","item":{"type":"reasoning","encrypted_content":"'
        with self.assertRaisesRegex(ValueError,'SSE line bound exceeded'):
            for chunk in [prefix]+[b'x'*16384]*513:list(framer.feed(chunk))
        self.assertLessEqual(len(framer.pending),8*1024*1024+16384)

    def test_fragmented_arguments_over_eight_mib_settle_without_replay(self):
        payload,arguments=fragmented_call()
        with local_relay(payload) as (relay,calls):
            with urllib.request.urlopen(fixture_request(relay),timeout=20) as response:body=response.read()
            parsed=[json.loads(line[6:]) for line in body.splitlines() if line.startswith(b'data: ')]
            delta=''.join(e['delta'] for e in parsed if e['type']=='response.function_call_arguments.delta')
            self.assertEqual(delta,arguments)
            self.assertEqual(parsed[-1]['type'],'response.completed')
            self.assertEqual(relay.attempts[0]['state'],'completed')
            self.assertFalse(relay.budget_unknown)
            self.assertEqual(relay.input_tokens_reserved,0)
            self.assertEqual(relay.output_tokens_reserved,0)
            self.assertEqual(relay.output_tokens_committed,8192)
            self.assertEqual(len(calls),1)
            self.assertLess(len(body),256*1024)
            self.assertGreater(relay.attempts[0]['response_bytes_seen'],8*1024*1024)
            self.assertGreater(relay.attempts[0]['coalesced_delta_events'],32000)
            self.assertEqual(relay.attempts[0]['sse_delta_field_sizes']['response.function_call_arguments.delta']['total_utf8_bytes'],len(arguments.encode()))
            with tempfile.TemporaryDirectory() as directory:
                receipt=Path(directory)/'receipt.json'
                relay.save_receipt(receipt)
                text=receipt.read_text()
                self.assertNotIn('fragmentation-fixture.txt',text)
                self.assertNotIn('x'*100,text)
                self.assertNotIn('fc_'+'a'*48,text)

    def test_large_fragmented_stream_without_terminal_remains_unknown_and_blocks_followup(self):
        payload,_=fragmented_call(complete=False)
        with local_relay(payload,max_requests=2) as (relay,calls):
            with self.assertRaises(urllib.error.HTTPError) as failed:
                urllib.request.urlopen(fixture_request(relay),timeout=20)
            # This fixture grants no stream retries. The v5 admission policy
            # returns its explicit terminal stop, rather than an unqualified 502.
            self.assertEqual(failed.exception.code,423)
            self.assertEqual(failed.exception.headers['X-Relay-Stop-Reason'], 'retry_run_limit')
            self.assertEqual(relay.attempts[0]['local_error_code'],'responses_terminal_missing')
            self.assertEqual(relay.attempts[0]['forwarded_response_bytes'],0)
            self.assertTrue(relay.budget_unknown)
            self.assertTrue(relay.non_retryable_unknown)
            self.assertGreater(relay.input_tokens_reserved,0)
            self.assertEqual(relay.output_tokens_reserved,24576)
            self.assertGreater(relay.attempts[0]['response_bytes_seen'],8*1024*1024)
            with self.assertRaises(urllib.error.HTTPError) as blocked:
                urllib.request.urlopen(fixture_request(relay),timeout=5)
            self.assertEqual(blocked.exception.code,423)
            self.assertEqual(len(calls),1)

    def test_random_string_obfuscation_over_eight_mib_does_not_block_coalescing(self):
        payload,arguments=fragmented_call(obfuscation=True)
        with local_relay(payload) as (relay,calls):
            with urllib.request.urlopen(fixture_request(relay),timeout=20) as response:body=response.read()
            parsed=[json.loads(line[6:]) for line in body.splitlines() if line.startswith(b'data: ')]
            deltas=[e for e in parsed if e['type']=='response.function_call_arguments.delta']
            self.assertEqual(''.join(e['delta'] for e in deltas),arguments)
            self.assertNotIn('obfuscation',deltas[-1])
            self.assertEqual(relay.attempts[0]['state'],'completed')
            self.assertFalse(relay.budget_unknown)
            self.assertEqual(len(calls),1)
            self.assertGreater(relay.attempts[0]['coalesced_delta_events'],32000)
            self.assertEqual(relay.attempts[0]['sse_delta_obfuscation_fields']['count'],len(arguments))


if __name__=='__main__':unittest.main()
