import sys
from pathlib import Path
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from terminal_bench_pilot.analyze_timing import analyze, partition


class TimingTests(unittest.TestCase):
    def test_concurrent_tools_count_union_and_cross_kind_overlap(self):
        result = partition([(100, 500, 'tool'), (200, 600, 'tool'), (550, 900, 'model')], 0, 1000)
        self.assertAlmostEqual(sum(result.values()), 1)
        self.assertAlmostEqual(result['tool'], .45)
        self.assertAlmostEqual(result['model'], .3)
        self.assertAlmostEqual(result['overlap'], .05)
        self.assertAlmostEqual(result['other'], .2)

    def test_unfinished_model_is_not_zero_elapsed(self):
        with self.assertRaisesRegex(ValueError, 'settled'):
            analyze([dict(timestamp_ms=1, event=dict(type='model_started'))], dict(attempts=[]))

    def test_missing_start_and_backwards_time_rejected(self):
        with self.assertRaisesRegex(ValueError, 'without start'):
            analyze([dict(timestamp_ms=1, event=dict(type='model_used'))], dict(attempts=[]))
        with self.assertRaisesRegex(ValueError, 'decreased'):
            analyze([dict(timestamp_ms=2), dict(timestamp_ms=1)], dict(attempts=[]))

    def test_explicit_no_dispatch_results_are_counted_without_tool_intervals(self):
        rows = [dict(timestamp_ms=0, event=dict(type='model_started')),
                dict(timestamp_ms=100, event=dict(type='model_used'))]
        for number, metadata in enumerate([
                dict(executed=False, negative_fact_reused=True, failure_class='path_not_found'),
                dict(executed=False, verification_pass_reused=True),
                dict(executed=False, failure_class='schema_mismatch')], 1):
            rows.append(dict(timestamp_ms=100+number,
                event=dict(type='tool_finished', output=dict(call_id=str(number),
                    tool_name='fs.read' if number == 1 else 'verify.run', metadata=metadata))))
        rows.append(dict(timestamp_ms=200))
        result = analyze(rows, dict(attempts=[]))
        self.assertEqual(result['no_dispatch_count'], 3)
        self.assertEqual(result['no_dispatch_by_tool'], {'fs.read': 1, 'verify.run': 2})
        self.assertEqual(result['tools'], {})
        self.assertAlmostEqual(result['wall_seconds']['model'], .1)
        self.assertAlmostEqual(result['wall_seconds']['other'], .1)

    def test_unmatched_or_ambiguous_execution_is_not_silently_zero_time(self):
        for metadata in [{}, dict(executed=True), dict(executed=None), dict(executed=0)]:
            with self.subTest(metadata=metadata), self.assertRaisesRegex(ValueError, 'tool finish without start'):
                analyze([dict(timestamp_ms=1,event=dict(type='tool_finished',
                    output=dict(call_id='unknown',tool_name='process.run',metadata=metadata)))],dict(attempts=[]))


if __name__ == '__main__':
    unittest.main()
