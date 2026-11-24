"""One frozen multi-step public checker for a continuous long campaign."""
import argparse
import hashlib
import json
from pathlib import Path
import subprocess
import sys

SCHEMA = 'agent.public-campaign-probe.v1'
STEPS = (
    ('mixed_replay', 'mixed_probe.py', ()),
    ('continuous_delete', 'delete_probe.py', ()),
    ('mysql_transport_recovery', 'fault_probe.py', ('--fault','mysql')),
    ('redis_coordination_recovery', 'fault_probe.py', ('--fault','redis')),
    ('continuous_update_insert', 'online_probe.py', ()),
)


def main():
    parser = argparse.ArgumentParser(); parser.add_argument('--step', type=int)
    args = parser.parse_args()
    step = args.step
    if step is None:
        step = json.loads(Path('/opt/context-agent/control/current-step.json').read_text())['step']
    if not 0 <= step < len(STEPS):
        raise ValueError('unknown fixed campaign step')
    name, module, extra = STEPS[step]; root = Path(__file__).resolve().parent
    # All helper bytes are frozen and independently pinned by the runner.
    manifest = json.loads((root/'campaign-manifest.json').read_text())
    for path, expected in manifest['helpers'].items():
        if hashlib.sha256((root/path).read_bytes()).hexdigest() != expected:
            raise RuntimeError('campaign checker dependency changed')
    child = subprocess.run([sys.executable, str(root/module), *extra], capture_output=True, text=True, timeout=115)
    try:
        observed = json.loads(child.stdout)
        if child.returncode not in (0,1) or type(observed.get('passed')) is not bool:
            raise ValueError('invalid fixed checker protocol')
    except (ValueError, TypeError):
        print(json.dumps({'schema':SCHEMA,'passed':False,'step':step,'step_name':name,
            'phase':'checker_infrastructure','error_type':'CheckerInfrastructureFailure',
            'candidate_sha256':hashlib.sha256(Path('/app/api/migration.py').read_bytes()).hexdigest(),
            'error_summary':(child.stderr or child.stdout)[-1800:]}),flush=True)
        return 78
    result = {'schema':SCHEMA, 'passed':observed['passed'], 'step':step, 'step_name':name,
        'candidate_sha256':observed['candidate_sha256'], 'phase':observed['phase'],
        'observation':observed, 'error_type':observed.get('error_type'), 'error_summary':observed.get('error_summary')}
    print(json.dumps(result,ensure_ascii=False),flush=True)
    return 0 if result['passed'] else 1


if __name__ == '__main__':
    raise SystemExit(main())
