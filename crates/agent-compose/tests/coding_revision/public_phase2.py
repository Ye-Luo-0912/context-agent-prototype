import json
import unittest
from rollup.parse import parse_events
from rollup.report import summarize


class PublicTests(unittest.TestCase):
    def test_canonical_duplicate(self):
        rows = parse_events(['\ufeff' + json.dumps({"id": "a", "service": " ＡＰＩ ", "latency_ms": 7}),
                             json.dumps({"id": "a", "service": "api", "latency_ms": 7, "ignored": True})])
        self.assertEqual(rows, [{"id": "a", "service": "api", "latency_ms": 7}])

    def test_nearest_rank_boundary(self):
        events = [{"id": str(i), "service": "api", "latency_ms": i} for i in range(1, 21)]
        self.assertEqual(summarize(events), {"event_count": 20, "services": {"api": {"count": 20, "total_ms": 210, "p95_ms": 19}}})

    def test_bad_inputs(self):
        for bad in [True, -1, 1_000_001, 2.0, "3", None]:
            with self.subTest(bad=bad), self.assertRaises(ValueError):
                parse_events([json.dumps({"id": "a", "service": "api", "latency_ms": bad})])
        for line in ['[]', 'null', '{"id":"a","service":"  ","latency_ms":1}']:
            with self.subTest(line=line), self.assertRaises(ValueError):
                parse_events([line])

    def test_empty(self):
        self.assertEqual(summarize(parse_events(['\ufeff\n', '\n'])), {"event_count": 0, "services": {}})

    def test_quoted_unicode_is_data(self):
        for value in ['api\u0085worker', 'api\u2028worker', 'api\u2029worker']:
            row = {"id": "a", "service": value, "latency_ms": 7, "ignored": "\ufeff"}
            self.assertEqual(parse_events([json.dumps(row, ensure_ascii=False)]),
                             [{"id": "a", "service": value, "latency_ms": 7}])

    def test_double_bom_prefix_rejected(self):
        with self.assertRaises(ValueError):
            parse_events(['\ufeff\ufeff' + json.dumps({"id": "a", "service": "api", "latency_ms": 7})])
