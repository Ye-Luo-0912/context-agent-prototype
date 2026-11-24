"""Next-run Terra selection is bound across preparation and both host owners."""
from pathlib import Path
import json
import tempfile
import threading
import unittest
import urllib.request
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from unittest.mock import patch

from scripts.tests.test_terminal_bench_next_long_profile import profile_fixture
from terminal_bench_pilot import independent_host as host
from terminal_bench_pilot import run_autonomous_e2e as runner
from terminal_bench_pilot import terra_long_profile as profile
from terminal_bench_pilot.credential_relay import CredentialRelay


class TerraLongProfileTests(unittest.TestCase):
    def test_relay_builder_matches_the_model_sent_by_native(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            out, plan = profile_fixture(root, profile)
            options = runner.relay_options(plan, out, '127.0.0.1')
            self.assertEqual(options['model'], 'gpt-6.1-terra')
            self.assertEqual(options['upstream'], profile.UPSTREAM)
            self.assertIsNone(options['upstream_model'])
            self.assertEqual(options['required_service_tier'], 'priority')
            self.assertFalse((out/'provider-attempt-ledger.jsonl').exists())

    def test_preflight_rejects_bad_relay_configuration_before_admission(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            out, _ = profile_fixture(root, profile)
            with patch.object(runner, 'relay_options', side_effect=ValueError('invalid relay fixture')):
                with self.assertRaisesRegex(ValueError, 'invalid relay fixture'):
                    runner.preflight(out, root)
            self.assertFalse((out/'admission.json').exists())
            self.assertFalse((out/'provider-attempt-ledger.jsonl').exists())

    def test_production_relay_forwards_terra_to_local_upstream_and_closes_ledger(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            out, plan = profile_fixture(root, profile)
            options = runner.relay_options(plan, out, '127.0.0.1')
            received = []
            class Provider(BaseHTTPRequestHandler):
                def log_message(self, *_):
                    pass
                def do_POST(self):
                    received.append(json.loads(self.rfile.read(int(self.headers['Content-Length']))))
                    body = b'data: {"type":"response.completed","response":{"service_tier":"priority","usage":{"input_tokens":3,"output_tokens":1}}}\n\n'
                    self.send_response(200)
                    self.send_header('Content-Type', 'text/event-stream')
                    self.send_header('Content-Length', str(len(body)))
                    self.end_headers()
                    self.wfile.write(body)
            provider = ThreadingHTTPServer(('127.0.0.1', 0), Provider)
            thread = threading.Thread(target=provider.serve_forever, daemon=True)
            thread.start()
            relay = None
            try:
                # Only the upstream destination is substituted with a local
                # fixture; all production relay model/budget options remain.
                options['upstream'] = f'http://127.0.0.1:{provider.server_port}/v1'
                relay = CredentialRelay(**options)
                request = urllib.request.Request(relay.base_url+'/responses', data=json.dumps({
                    'model':'gpt-6.1-terra','service_tier':'priority','stream':True,'store':False,
                    'max_output_tokens':16,'input':'unchanged local fixture','tools':[]}).encode(),
                    headers={'Authorization':'Bearer '+relay.token,'Content-Type':'application/json'})
                with urllib.request.build_opener(urllib.request.ProxyHandler({})).open(request, timeout=5) as response:
                    self.assertIn(b'response.completed', response.read())
                self.assertEqual(len(received), 1)
                self.assertEqual(received[0]['model'], 'gpt-6.1-terra')
                self.assertEqual(received[0]['service_tier'], 'priority')
                relay.close()
                receipt_path = out/'provider-receipt.json'
                relay.save_receipt(receipt_path)
                receipt = json.loads(receipt_path.read_text(encoding='utf-8'))
                self.assertTrue(receipt['relay_closed'])
                self.assertEqual(receipt['active_calls'], 0)
                self.assertEqual(len(receipt['attempts']), 1)
                self.assertEqual(receipt['attempts'][0]['state'], 'completed')
            finally:
                if relay is not None:
                    relay.close()
                provider.shutdown()
                provider.server_close()
                thread.join(timeout=3)

    def test_delegated_reply_reaches_terra_adapter_with_readonly_hash_binding(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            out, plan = profile_fixture(root, profile)
            replies = out/'user-replies.json'
            replies.write_text(json.dumps({'schema':'delegated-user-replies.v1','origin':'user_delegated_simulation','replies':['Continue this same authorized task.']}), encoding='utf-8')
            plan.update(user_input_simulation='preconfigured_user_delegated', simulated_user_replies={'path':'user-replies.json','sha256':runner.digest(replies),'count':1})
            (out/'plan.json').write_text(json.dumps(plan), encoding='utf-8')
            runner.preflight(out, root)
            config = runner.make_config(out, out/'task/live-database-cutover', root/plan['binary_relative'], out/'grants.json', '127.0.0.1')
            self.assertEqual(config['agents'][0]['kwargs']['simulated_user_reply_file'], '/etc/context-agent/user-replies.json')
            self.assertTrue(config['environment']['mounts'][-1]['read_only'])

    def test_terra_model_reaches_native_env_with_original_bounds(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            out, plan = profile_fixture(root, profile)
            runner.preflight(out, root)
            config = runner.make_config(out, out/'task/live-database-cutover', root/plan['binary_relative'], out/'grants.json', '127.0.0.1')
            agent = config['agents'][0]
            self.assertEqual(agent['model_name'], 'gpt-6.1-terra')
            self.assertEqual(agent['env']['OPENAI_MODEL'], 'gpt-6.1-terra')
            self.assertEqual(agent['env']['OPENAI_RESPONSES_REASONING_EFFORT'], 'high')
            self.assertEqual(agent['env']['OPENAI_SERVICE_TIER'], 'priority')
            self.assertTrue(agent['kwargs']['native_autonomous_execution'])
            self.assertEqual([plan[k] for k in ['max_decisions','max_attempts','input_cap','output_cap','agent_wall_seconds','host_max_seconds']], [400,460,16000000,3276800,28800,32400])
            self.assertEqual(runner.EXECUTION_PROFILE_FILES[profile.PROFILE], 'terra_long_profile.py')
            self.assertEqual(host.EXECUTION_PROFILE_FILES[profile.PROFILE], 'terra_long_profile.py')
            launcher = (Path(__file__).resolve().parents[1]/'terminal_bench_pilot/launch_independent_e2e.ps1').read_text(encoding='utf-8')
            self.assertIn("'bounded-long-terra-high-priority-v1' = 'terra_long_profile.py'", launcher)

    def test_model_downgrade_or_imported_closed_run_is_refused(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            out, plan = profile_fixture(root, profile)
            for change in [{'model':'gpt-6-luna'}, {'model':'gpt-6.1-sol'}, {'native_autonomous_execution':False}, {'max_decisions':401}, {'runtime_parent':'closed'}]:
                altered = {**plan, **change}
                (out/'plan.json').write_text(json.dumps(altered), encoding='utf-8')
                with self.subTest(change=change), self.assertRaises((ValueError, RuntimeError)):
                    runner.preflight(out, root)


if __name__ == '__main__':
    unittest.main()
