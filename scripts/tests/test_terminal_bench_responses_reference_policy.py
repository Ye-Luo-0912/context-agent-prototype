"""Generic, explicitly selected Responses item-reference compatibility."""
import copy
import json
from pathlib import Path
import sys
import tempfile
import unittest

sys.path[:0]=[str(Path(__file__).resolve().parents[1]),str(Path(__file__).resolve().parent)]
from terminal_bench_pilot.credential_relay import CredentialRelay
from test_terminal_bench_retry_gate import fixture as http_fixture
from test_terminal_bench_magpie_ids import fixture as events_fixture


def payload(events):return b''.join(b'data: '+json.dumps(e).encode()+b'\n\n' for e in events)


class ResponsesReferencePolicyTests(unittest.TestCase):
    def test_explicit_policy_applies_to_distinct_models_and_preserves_configured_routing(self):
        for model,upstream_model in [('generic-a','provider-a/route'),('provider-b/logical','provider-b/route')]:
            with self.subTest(model=model),http_fixture([payload(events_fixture())],model=model,upstream_model=upstream_model,
                repair_missing_tool_call_ids=False,responses_tool_item_id_policy='recorded_call_id_alias') as case:
                reply=case.request(model=model)
                self.assertEqual(reply.status,200)
                events=[json.loads(l[6:]) for l in reply.body.splitlines() if l.startswith(b'data: ')]
                self.assertEqual(events[2]['item_id'],'fc_1')
                self.assertEqual(events[2]['call_id'],'call_1')
                self.assertEqual(events[2]['arguments'],events_fixture()[2]['arguments'])
                self.assertEqual(json.loads(case.calls[0])['model'],upstream_model)
                root=Path(case.directory.name);case.relay.close();case.relay.save_receipt(root/'receipt.json')
                receipt=json.loads((root/'receipt.json').read_text())
                ledger=[json.loads(l) for l in (root/'attempts.jsonl').read_text().splitlines()]
                self.assertEqual(receipt['responses_tool_item_id_policy'],'recorded_call_id_alias')
                self.assertFalse(receipt['normalize_magpie_tool_item_ids'])
                self.assertEqual(receipt['attempts'][0]['normalized_response_tool_item_ids'],1)
                self.assertEqual(ledger[0]['data']['limits']['responses_tool_item_id_policy'],'recorded_call_id_alias')
                terminal=next(x['data'] for x in ledger if x['kind']=='finished')
                self.assertEqual(terminal['normalized_response_tool_item_ids'],1)
                self.assertEqual(terminal['state'],'completed')
                self.assertEqual((receipt['input_tokens_committed'],receipt['output_tokens_committed']),(12,3))
                self.assertEqual((receipt['input_tokens_reserved'],receipt['output_tokens_reserved']),(0,0))

    def test_default_and_explicit_strict_never_enable_from_model_name_or_stream_shape(self):
        for options in [{},{'responses_tool_item_id_policy':'strict'}]:
            with self.subTest(options=options),http_fixture([payload(events_fixture())],repair_missing_tool_call_ids=False,**options) as case:
                reply=case.request()
                self.assertEqual(reply.status,200)
                events=[json.loads(l[6:]) for l in reply.body.splitlines() if l.startswith(b'data: ')]
                self.assertEqual(events[2]['item_id'],'call_1')
                self.assertEqual(case.relay.responses_tool_item_id_policy,'strict')
                self.assertNotIn('normalized_response_tool_item_ids',case.relay.attempts[0])

    def test_unknown_cross_slot_and_contradictory_references_still_fail_with_known_usage(self):
        for kind in ['unknown','cross_slot','changed_snapshot']:
            events=copy.deepcopy(events_fixture())
            if kind=='unknown':events[2]['item_id']='unknown'
            elif kind=='changed_snapshot':events[3]['item']['call_id']='changed'
            else:
                other={**events[0]['item'],'id':'fc_2'}
                events.insert(1,dict(type='response.output_item.added',output_index=2,item=other))
            with self.subTest(kind=kind),http_fixture([payload(events)],repair_missing_tool_call_ids=False,
                responses_tool_item_id_policy='recorded_call_id_alias') as case:
                reply=case.request()
                self.assertEqual(reply.status,502)
                self.assertIsNone(reply.retry_authorized)
                self.assertEqual(reply.reason,'responses_tool_item_identity_conflict')
                self.assertEqual(reply.body,b'')
                self.assertTrue(case.wait_idle())
                self.assertTrue(case.relay.attempts[0]['response_tool_item_identity_conflict'])
                self.assertFalse(case.relay.budget_unknown)
                self.assertEqual((case.relay.input_tokens_committed,case.relay.output_tokens_committed),(12,3))

    def test_invalid_or_unsafe_policy_is_rejected_before_opening_a_ledger(self):
        for change in [{'responses_tool_item_id_policy':True},{'responses_tool_item_id_policy':'auto'},
            {'responses_tool_item_id_policy':[]},{'require_retry_authorization':False},
            {'repair_missing_tool_call_ids':True},{'api_protocol':'chat'},
            {'normalize_magpie_tool_item_ids':True,'responses_tool_item_id_policy':'strict',
             'model':'zcode/GLM-5.3-Flash','upstream_model':'zcode/GLM-5.3-Flash'}]:
            with self.subTest(change=change),tempfile.TemporaryDirectory() as directory:
                root=Path(directory)
                options=dict(upstream='http://127.0.0.1:1/v1',credential='',model='generic-model',
                    allow_unauthenticated_loopback=True,api_protocol='responses',api_safe_tool_names=True,
                    require_retry_authorization=True,buffered_inference_only=True,upstream_total_timeout_secs=2,
                    retry_record_path=root/'retry',attempt_ledger_path=root/'ledger',ledger_identity='local-policy',
                    responses_tool_item_id_policy='recorded_call_id_alias')
                options.update(change)
                with self.assertRaises(ValueError):CredentialRelay(**options)
                self.assertFalse((root/'ledger').exists())


if __name__=='__main__':unittest.main()
