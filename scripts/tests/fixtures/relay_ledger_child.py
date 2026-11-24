"""Synthetic local relay for abrupt-process-loss tests; no vendor access."""
import argparse
import json
from pathlib import Path
import sys
import time

sys.path.insert(0, str(Path(__file__).resolve().parents[2]))
from terminal_bench_pilot.credential_relay import CredentialRelay

parser = argparse.ArgumentParser()
parser.add_argument('--upstream', required=True)
parser.add_argument('--ledger', type=Path, required=True)
parser.add_argument('--ready', type=Path, required=True)
args = parser.parse_args()
relay = CredentialRelay(upstream=args.upstream, credential='', model='fixture',
    api_protocol='responses', allow_unauthenticated_loopback=True,
    max_requests=2, max_output_tokens=16, attempt_ledger_path=args.ledger,
    ledger_identity='host-loss-fixture')
relay.token = 'trial-public-local-fixture'
args.ready.write_text(json.dumps({'base_url': relay.base_url}))
while True:
    time.sleep(1)
