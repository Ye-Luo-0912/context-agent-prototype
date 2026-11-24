"""Bounded reported counters explain incomplete output without settling unknown usage."""
import json
from pathlib import Path
import sys
import unittest

sys.path[:0]=[str(Path(__file__).resolve().parents[1]),str(Path(__file__).resolve().parent)]
from test_terminal_bench_retry_gate import fixture,sse


class IncompleteUsageSnapshotTests(unittest.TestCase):
    def exercise(self,usage,expected,state):
        event=dict(type='response.incomplete',response=dict(status='incomplete',
            incomplete_details=dict(reason='max_output_tokens'),usage=usage))
        with fixture([sse(event)]) as case:
            reply=case.request()
            self.assertEqual(reply.status,502)
            self.assertIsNone(reply.retry_authorized)
            self.assertEqual(reply.body,b'')
            self.assertTrue(case.wait_idle())
            case.relay.close();root=Path(case.directory.name);case.relay.save_receipt(root/'receipt.json')
            receipt=json.loads((root/'receipt.json').read_text())
            ledger=[json.loads(l) for l in (root/'attempts.jsonl').read_text().splitlines()]
            terminal=next(r['data'] for r in ledger if r['kind']=='finished')
            for record in [receipt['attempts'][0],terminal]:
                self.assertEqual(record['response_incomplete_reported_usage'],expected)
                self.assertEqual(record['response_incomplete_usage_state'],state)
                self.assertEqual(record['state'],'usage_unknown')
            self.assertEqual(receipt['output_tokens_reserved'],16)
            self.assertGreater(receipt['input_tokens_reserved'],0)
            self.assertEqual(receipt['input_tokens_committed'],0)
            self.assertEqual(receipt['output_tokens_committed'],0)
            self.assertEqual(receipt['retryable_stream_retries_used'],0)
            self.assertEqual(case.call_count(),1)
            self.assertNotIn('synthetic-secret',json.dumps(receipt)+json.dumps(ledger))

    def test_reported_counts_survive_receipt_and_ledger_as_diagnostics_only(self):
        self.exercise(dict(input_tokens=12,output_tokens=7,total_tokens=19,
            input_tokens_details=dict(cached_tokens=5,private='synthetic-secret'),
            output_tokens_details=dict(reasoning_tokens=6,private='synthetic-secret'),private='synthetic-secret'),
            dict(input_tokens=12,output_tokens=7,total_tokens=19,cached_input_tokens=5,reasoning_tokens=6),'observed')

    def test_absent_partial_and_zero_counts_remain_distinct(self):
        for value,counts,state in [(None,{},'absent'),({}, {},'partial'),
            ({'input_tokens':12},{'input_tokens':12},'partial'),
            ({'input_tokens':0,'output_tokens':0},{'input_tokens':0,'output_tokens':0},'observed')]:
            with self.subTest(value=value):self.exercise(value,counts,state)

    def test_invalid_types_and_range_never_copy_raw_values(self):
        for value in ['synthetic-secret',False,-1,2**64,1.5,['synthetic-secret']]:
            with self.subTest(value=value):
                self.exercise(dict(input_tokens=12,output_tokens=value),{'input_tokens':12},'invalid')

    def test_conflicting_counters_are_visible_and_marked_invalid(self):
        cases=[(dict(input_tokens=12,output_tokens=7,total_tokens=1),dict(input_tokens=12,output_tokens=7,total_tokens=1)),
            (dict(input_tokens=12,output_tokens=7,input_tokens_details=dict(cached_tokens=13)),dict(input_tokens=12,output_tokens=7,cached_input_tokens=13)),
            (dict(input_tokens=12,output_tokens=7,output_tokens_details=dict(reasoning_tokens=8)),dict(input_tokens=12,output_tokens=7,reasoning_tokens=8)),
            (dict(input_tokens=12,output_tokens=7,input_tokens_details='synthetic-secret'),dict(input_tokens=12,output_tokens=7))]
        for value,counts in cases:
            with self.subTest(value=value):self.exercise(value,counts,'invalid')


if __name__=='__main__':unittest.main()
