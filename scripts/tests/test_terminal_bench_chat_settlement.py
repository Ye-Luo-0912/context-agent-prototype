"""A new Chat decision must await the prior stream's accounting boundary."""
import http.client
import json
from pathlib import Path
import sys
import tempfile
import threading
import time
import unittest
import urllib.error
import urllib.request
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from terminal_bench_pilot.credential_relay import CredentialRelay, inspect_attempt_ledger


class ChatSettlementTests(unittest.TestCase):
    def exercise(self, release_before_timeout):
        terminal_sent = threading.Event()
        release = threading.Event()
        received = []

        class Provider(BaseHTTPRequestHandler):
            def log_message(self, *_):
                pass

            def do_POST(self):
                received.append(json.loads(self.rfile.read(int(self.headers["Content-Length"]))))
                number = len(received)
                body = (b'data: {"choices":[{"index":0,"delta":{"role":"assistant"}}]}\n\n'
                        if number == 1 else
                        b'data: {"choices":[{"index":0,"delta":{"content":"ok"},"finish_reason":"stop"}],"usage":{"prompt_tokens":3,"completion_tokens":1,"prompt_cache_hit_tokens":0}}\n\ndata: [DONE]\n\n')
                self.send_response(200)
                self.send_header("Content-Type", "text/event-stream")
                # The meaningful terminal is delivered before the connection's
                # trailing bytes. It is not the relay's settled-ledger boundary.
                self.send_header("Content-Length", str(len(body) + (2 if number == 2 else 0)))
                self.end_headers()
                self.wfile.write(body)
                self.wfile.flush()
                if number == 2:
                    terminal_sent.set()
                    release.wait(10)
                    self.wfile.write(b"\n\n")
                    self.wfile.flush()

        provider = ThreadingHTTPServer(("127.0.0.1", 0), Provider)
        provider.daemon_threads = True
        threading.Thread(target=provider.serve_forever, daemon=True).start()
        relay = None
        pending = None
        timer = None
        response = None
        client = None
        try:
            with tempfile.TemporaryDirectory() as directory:
                ledger = Path(directory) / "ledger.jsonl"
                relay = CredentialRelay(
                    upstream=f"http://127.0.0.1:{provider.server_port}/v1",
                    credential="fixture", model="test", api_protocol="chat",
                    max_requests=4, max_output_tokens=16,
                    max_input_tokens_total=50000, max_output_tokens_total=1000,
                    allow_fresh_chat_decisions_after_unknown=True,
                    max_consecutive_unknown_attempts=3,
                    attempt_ledger_path=ledger, ledger_identity="chat-settlement-fixture",
                )

                def body(message):
                    return json.dumps(dict(model="test", stream=True, max_tokens=16,
                                           messages=[dict(role="user", content=message)], tools=[])).encode()

                def post(message):
                    request = urllib.request.Request(relay.base_url + "/chat/completions", data=body(message),
                                                     headers={"Authorization": "Bearer " + relay.token})
                    try:
                        with urllib.request.urlopen(request, timeout=6) as reply:
                            return reply.status, reply.read()
                    except urllib.error.HTTPError as error:
                        return error.code, error.read()

                post("unknown first decision")
                with relay.idle:
                    self.assertTrue(relay.idle.wait_for(lambda: relay.active_calls == 0, timeout=5))
                retained = (relay.input_tokens_reserved, relay.output_tokens_reserved)
                self.assertGreater(retained[0], 0)
                self.assertEqual(retained[1], 16)
                port = int(relay.base_url.split(":")[-1].split("/")[0])
                client = http.client.HTTPConnection("127.0.0.1", port, timeout=6)
                client.request("POST", "/v1/chat/completions", body("known second decision"),
                               {"Authorization": "Bearer " + relay.token})
                response = client.getresponse()
                while b"[DONE]" not in response.readline():
                    pass
                self.assertTrue(terminal_sent.wait(2))
                self.assertEqual(relay.active_calls, 1)
                result = []
                pending = threading.Thread(target=lambda: result.append(post("new third decision")))
                pending.start()
                if release_before_timeout:
                    timer = threading.Timer(0.25, release.set)
                    timer.start()
                pending.join(timeout=5)
                self.assertFalse(pending.is_alive(), "admission wait must remain bounded")
                self.assertEqual(result[0][0], 200 if release_before_timeout else 423)
                if not release_before_timeout:
                    self.assertEqual(len(received), 2)
                    self.assertEqual(len(relay.attempts), 2, "waiting must not reserve a third request")
                release.set()
                response.read()
                with relay.idle:
                    self.assertTrue(relay.idle.wait_for(lambda: relay.active_calls == 0, timeout=5))
                self.assertEqual((relay.input_tokens_reserved, relay.output_tokens_reserved), retained)
                self.assertEqual(len(received), 3 if release_before_timeout else 2)
                if release_before_timeout:
                    self.assertLessEqual(relay.attempts[1]["finished_at_ms"], relay.attempts[2]["admitted_at_ms"])
                    self.assertEqual(post("unknown first decision")[0], 423, "old unknown is never replayed")
                relay.close()
                audit = inspect_attempt_ledger(ledger)
                self.assertIsNone(audit["ledger_error"])
                self.assertEqual(len(audit["unresolved_attempts"]), 1)
                self.assertEqual(audit["input_tokens_committed"], 6 if release_before_timeout else 3)
                self.assertEqual(audit["input_tokens_reserved"], retained[0])
        finally:
            release.set()
            if timer:
                timer.join(timeout=2)
            if pending:
                pending.join(timeout=7)
            if response:
                response.close()
            if client:
                client.close()
            if relay:
                relay.close()
            provider.shutdown()
            provider.server_close()

    def test_next_fresh_chat_waits_for_previous_settlement_without_refunding_unknown(self):
        self.exercise(True)

    def test_unsettled_chat_wait_is_bounded_and_never_reserves_another_request(self):
        self.exercise(False)


if __name__ == "__main__":
    unittest.main()
