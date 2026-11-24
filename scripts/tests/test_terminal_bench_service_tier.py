"""Local HTTP proof of tier pinning, accounting, and honest response metadata."""
import http.client
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
from pathlib import Path
import sys
import tempfile
import threading
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from terminal_bench_pilot.credential_relay import CredentialRelay, inspect_attempt_ledger
from terminal_bench_pilot import run_autonomous_e2e as runner
from terminal_bench_pilot.harbor_agent import PROVIDER_ENV_KEYS


class ServiceTierTests(unittest.TestCase):
    def test_full_run_plan_agent_environment_and_relay_pin_share_the_same_explicit_tier(self):
        self.assertIn('OPENAI_SERVICE_TIER', PROVIDER_ENV_KEYS)
        self.assertEqual(runner.service_tier_policy(None), {})
        with self.assertRaises(ValueError): runner.service_tier_policy('1.5')
        baseline = runner.fixed_policy()
        for tier in ('default', 'fast', 'priority'):
            policy = runner.expected_policy(Path('/unused'), {'service_tier': tier})
            self.assertEqual({key:policy[key] for key in baseline},baseline)
            self.assertEqual(policy['service_tier'],tier)
            options=runner.relay_options(policy,Path('/fixture'),'127.0.0.1')
            self.assertEqual(options['required_service_tier'],tier)
            self.assertEqual(options['max_requests'],460)
            with tempfile.TemporaryDirectory() as folder:
                out=Path(folder)
                (out/'plan.json').write_text(json.dumps({**baseline,'service_tier':tier}))
                (out/'source-lock.json').write_text(json.dumps({'files':{}}))
                config=runner.make_config(out,out/'task',out/'agent-tui',out/'grants.json')
                self.assertEqual(config['agents'][0]['env']['OPENAI_SERVICE_TIER'],tier)
        self.assertIsNone(runner.relay_options(baseline,Path('/fixture'),'127.0.0.1')['required_service_tier'])

    def test_pinned_tier_is_forwarded_unchanged_and_actual_tier_is_not_inferred(self):
        calls=[]
        class Provider(BaseHTTPRequestHandler):
            def log_message(self,*_): pass
            def do_POST(self):
                calls.append(json.loads(self.rfile.read(int(self.headers['Content-Length']))))
                actual=({'service_tier':'default'}, {}, {'service_tier':'priority'})[len(calls)-1]
                response={'usage':{'input_tokens':3,'output_tokens':1},**actual}
                body=b'data: '+json.dumps({'type':'response.completed','response':response}).encode()+b'\n\n'
                self.send_response(200);self.send_header('Content-Type','text/event-stream')
                self.send_header('Content-Length',str(len(body)));self.end_headers();self.wfile.write(body)
        server=ThreadingHTTPServer(('127.0.0.1',0),Provider)
        thread=threading.Thread(target=server.serve_forever,daemon=True);thread.start()
        try:
            with tempfile.TemporaryDirectory() as folder:
                out=Path(folder)
                relay=CredentialRelay(upstream=f'http://127.0.0.1:{server.server_port}/v1',
                    credential='',model='fixture',allow_unauthenticated_loopback=True,api_protocol='responses',
                    required_service_tier='priority',max_requests=3,max_output_tokens=16,
                    attempt_ledger_path=out/'ledger.jsonl',ledger_identity='service-tier-fixture')
                try:
                    def request(tier):
                        body={'model':'fixture','stream':True,'store':False,'input':[], 'max_output_tokens':16}
                        if tier is not None:body['service_tier']=tier
                        connection=http.client.HTTPConnection('127.0.0.1',relay.server.server_port,timeout=5)
                        try:
                            connection.request('POST','/v1/responses',json.dumps(body),
                                {'Authorization':'Bearer '+relay.token,'Content-Type':'application/json'})
                            response=connection.getresponse();response.read();return response.status
                        finally:connection.close()
                    for bad in (None,'fast','default'):
                        self.assertEqual(request(bad),400)
                    self.assertEqual(calls,[])
                    for _ in range(3): self.assertEqual(request('priority'),200)
                finally: relay.close()
                relay.save_receipt(out/'receipt.json')
                receipt=json.loads((out/'receipt.json').read_text())
                self.assertEqual(receipt['required_service_tier'],'priority')
                self.assertEqual(len(calls),3)
                self.assertTrue(all(c['service_tier']=='priority' and c['max_output_tokens']==16 for c in calls))
                self.assertEqual([r.get('reported_service_tier') for r in relay.attempts],['default',None,'priority'])
                self.assertTrue(all(r['request_shape']['requested_service_tier']=='priority' for r in relay.attempts))
                self.assertEqual(json.loads((out/'ledger.jsonl').read_text().splitlines()[0])['data']['limits']['required_service_tier'],'priority')
                self.assertTrue(inspect_attempt_ledger(out/'ledger.jsonl')['usage_complete'])
        finally:server.shutdown();server.server_close();thread.join(timeout=3)


if __name__=='__main__':unittest.main()
