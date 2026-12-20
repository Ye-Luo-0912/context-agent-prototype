"""Offline accounting checks. No project access."""
import json
from pathlib import Path
from tempfile import TemporaryDirectory
import unittest

from metered import MAX_OUT, LIMIT, Relay, price, parse_stream, wire_tools

USAGE = dict(input_tokens=1000, output_tokens=20, total_tokens=1020,
             input_tokens_details={"cached_tokens": 512},
             output_tokens_details={"reasoning_tokens": 12})


class TestRelay(unittest.TestCase):
    def test_conditional_is_scoped_and_native_schema_is_untouched(self):
        condition = [{"if": {"properties": {"op": {"enum": ["inspect", "load", "unload"]}},
                             "required": ["op"]}, "then": {"required": ["name"]}}]
        params = {"allOf": condition, "properties": {"name": {"description": "Name."}}}
        tools = [{"name": "capability_manage", "parameters": params}]
        adjusted = wire_tools(tools)[0]["parameters"]
        self.assertNotIn("allOf", adjusted)
        self.assertIn("inspect, load and unload", adjusted["properties"]["name"]["description"])
        self.assertEqual(params["allOf"], condition)
        self.assertEqual(params["properties"]["name"]["description"], "Name.")
        tools[0]["name"] = "other"
        with self.assertRaises(ValueError):
            wire_tools(tools)

    def test_unreported_writes_are_bounded(self):
        p = price(USAGE)
        self.assertIsNone(p["written"])
        self.assertEqual(p["low"], 49088)
        self.assertEqual(p["high"], 58848)

    def test_reported_writes_do_not_overlap(self):
        fields = {"cached_tokens": 512, "cache_write_tokens": 320}
        p = price({**USAGE, "input_tokens_details": fields})
        self.assertEqual(p["low"], 55488)
        self.assertEqual(p["low"], p["high"])
        with self.assertRaises(ValueError):
            price({**USAGE, "input_tokens_details": {**fields, "cache_write_tokens": 500}})

    def test_partial_or_duplicate_usage(self):
        body = b'data: {"type":"response.in_progress"}\n\n'
        done = b"data: " + json.dumps({"type": "response.completed", "response": {
            "usage": USAGE, "model": "test"}}).encode() + b"\n\n"
        for malformed in [body, b"", body + done + done]:
            with self.assertRaises(ValueError):
                parse_stream(malformed)
        self.assertEqual(parse_stream(body + done)["cached"], 512)

    def test_denial_precedes_transport_and_unknown_stops(self):
        relay = Relay.__new__(Relay)
        relay.blocked, relay.seen, relay.used = False, set(), LIMIT
        relay.model, relay.headers = "test", {}
        q = dict(model="test", input=[], tools=[], max_output_tokens=MAX_OUT, stream=True,
                 store=False, reasoning={"effort": "low"})
        with self.assertRaisesRegex(RuntimeError, "budget"):
            relay.request("t", 0, q, "abc")
        self.assertEqual(len(relay.seen), 0)
        relay.used = 0

        class Broken:
            def open(self, *args, **kwargs):
                raise TimeoutError()

        relay.http = Broken()
        with TemporaryDirectory() as tmp:
            relay.journal = Path(tmp) / "ledger.jsonl"
            with self.assertRaisesRegex(RuntimeError, "unsettled"):
                relay.request("t", 0, q, "abc")
            with self.assertRaisesRegex(RuntimeError, "guard"):
                relay.request("t", 1, q, "abc")
            self.assertEqual(len(relay.seen), 1)
            self.assertEqual([json.loads(s)["stage"] for s in relay.journal.read_text().splitlines()],
                             ["reserved", "unknown"])


if __name__ == "__main__":
    unittest.main()
