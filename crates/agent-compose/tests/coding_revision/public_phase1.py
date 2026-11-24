import json
import unittest
from rollup.parse import parse_events
from rollup.report import summarize


class PublicTests(unittest.TestCase):
    def test_rollup(self):
        rows = parse_events([json.dumps({"id": str(i), "service": "api", "latency_ms": i}) for i in range(3)])
        result = summarize(rows)
        self.assertEqual(result["event_count"], 3)
        self.assertEqual(result["services"]["api"]["count"], 3)
        self.assertEqual(result["services"]["api"]["total_ms"], 3)

    def test_empty(self):
        self.assertEqual(summarize(parse_events(["\n", " "])), {"event_count": 0, "services": {}})

    def test_duplicates(self):
        line = '{"id":"a","service":"api","latency_ms":5}'
        self.assertEqual(len(parse_events([line, line])), 1)
        with self.assertRaises(ValueError):
            parse_events([line, line.replace(':5', ':6')])

    def test_boolean_is_not_latency(self):
        with self.assertRaises(ValueError):
            parse_events(['{"id":"a","service":"api","latency_ms":true}'])
