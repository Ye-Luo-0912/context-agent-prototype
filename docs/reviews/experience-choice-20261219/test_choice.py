"""Checks without network, credentials or a model."""
from tempfile import TemporaryDirectory
from unittest import TestCase,main
from unittest.mock import patch
from pathlib import Path
import route
from packing_cases import GOAL, SERIAL, ORIGINAL, ROWS, observe


class Evidence(TestCase):
    def test_serial_visibility_is_not_inferred_from_preview(self):
        self.assertNotIn(SERIAL,GOAL)
        self.assertTrue(all(SERIAL not in text for text in ROWS.values()))
        self.assertNotIn(SERIAL,ORIGINAL[:120])
        base={"input":[dict(role="user",content=ORIGINAL[:120])],"tools":[]}
        self.assertFalse(observe(base,"reuse")["serial_any"])
        base["input"].append(dict(type="function_call_output",output=ORIGINAL))
        info=observe(base,"reuse")
        self.assertTrue(info["fetch_full"] and info["serial_tool"])
        self.assertFalse(info["serial_text"] or info["full"])

    def test_route_swaps_or_duplicate_receipts_cannot_pass(self):
        rec=dict(state="reported",response=route.digest("answer"),request=None,
                 input=5,cached=0,output=0,price_upper=750)
        gateway=dict(response_id="answer",request_id="q",status="200",rejected="false",
            swapped="false",requested_model=route.MODEL,served_model=route.SERVED,
            provider=route.PROVIDER,endpoint="/v1/responses",input_tokens=5,output_tokens=0,
            cache_read_tokens=0,cache_write_tokens=0,cost_usd="0.000001",duration_ms=30)
        self.assertEqual(route.settle(rec,[gateway])["fresh"],5)
        with self.assertRaises(ValueError):
            route.settle(rec,[gateway,gateway])
        for overrides in (dict(swapped="true"),dict(served_model="other"),dict(provider="auto"),
                          dict(cache_read_tokens=1),dict(status="403")):
            with self.assertRaises(AssertionError):
                route.settle(rec,[dict(gateway,**overrides)])

    def test_ceiling_refuses_before_connection(self):
        with TemporaryDirectory() as tmp:
            relay=route.Pin(Path(tmp),route.BUDGET)
            with patch.object(route,"wire",return_value=b"q"),patch("route.http.client.HTTPConnection") as send:
                with self.assertRaises(RuntimeError):
                    relay.forward("ref",0,{})
                send.assert_not_called()
            self.assertFalse(relay.path.read_bytes())


if __name__=="__main__":
    main()
