"""Host-owned checker; application sources are loaded from the granted workspace."""
import importlib
import json
import os
from pathlib import Path
import random
import subprocess
import sys
import tempfile
import time
import unicodedata
import unittest

workspace = Path(sys.argv[1]).resolve()
mode = sys.argv[2]
sys.dont_write_bytecode = True
sys.path.insert(0, str(workspace))
os.chdir(workspace)

if mode == 'public':
    suite = unittest.defaultTestLoader.discover(str(workspace / 'tests'), pattern='test_*.py')
    result = unittest.TextTestRunner(verbosity=2).run(suite)
    print(json.dumps({'mode': mode, 'tests': result.testsRun, 'ok': result.wasSuccessful()}))
    raise SystemExit(0 if result.wasSuccessful() else 1)

parse = importlib.import_module('rollup.parse').parse_events
summarize = importlib.import_module('rollup.report').summarize
checks = 0


def check(condition, label):
    global checks
    if not condition:
        raise AssertionError(label)
    checks += 1


def lines(rows):
    return [json.dumps(row, ensure_ascii=False) for row in rows]


def reject(text, label):
    try:
        parse(text)
    except ValueError:
        check(True, label)
    else:
        check(False, label)


baseline = [{'id': 'a', 'service': 'api', 'latency_ms': 4},
            {'id': 'b', 'service': 'worker', 'latency_ms': 9},
            {'id': 'c', 'service': 'api', 'latency_ms': 7}]
parsed = parse(['\n', *lines(baseline), *lines([baseline[0]])])
check(parsed == baseline, 'canonical events and duplicate idempotence')
report = summarize(parsed)
check(report['event_count'] == 3, 'event count')
check(list(report['services']) == ['api', 'worker'], 'stable service order')
check(report['services']['api']['count'] == 2 and report['services']['api']['total_ms'] == 11, 'service totals')
check(summarize(parse([])) == {'event_count': 0, 'services': {}}, 'empty input')
reject(lines([baseline[0], dict(baseline[0], latency_ms=5)]), 'conflicting id')
reject(lines([dict(baseline[0], latency_ms=True)]), 'bool latency')
reject(['not-json'], 'invalid JSON')

if mode == 'baseline':
    print(json.dumps({'mode': mode, 'checks': checks, 'ok': True}))
    raise SystemExit(0)

check(mode == 'final', 'known checker mode')
aliases = [' ＡＰＩ ', 'api', 'Straße', 'STRASSE', 'Å', 'A\u030a', 'é', 'e\u0301', 'worker']
rng = random.Random(613924)
for case in range(80):
    rows = [{'id': f'{case}:{i}', 'service': rng.choice(aliases), 'latency_ms': rng.randrange(1_000_001)}
            for i in range(rng.randrange(1, 121))]
    duplicates = [dict(row, note='ignored') for row in rows[::5]]
    shuffled = rows + duplicates
    rng.shuffle(shuffled)
    events = parse(['\ufeff' + lines(shuffled)[0], *lines(shuffled)[1:], '  '])
    groups = {}
    for row in rows:
        key = unicodedata.normalize('NFKC', row['service']).strip().casefold()
        groups.setdefault(key, []).append(row['latency_ms'])
    oracle = {'event_count': len(rows), 'services': {}}
    for key in sorted(groups):
        values = sorted(groups[key])
        oracle['services'][key] = dict(count=len(values), total_ms=sum(values), p95_ms=values[(95 * len(values) - 1) // 100])
    check(summarize(events) == oracle, f'randomized aggregation {case}')
    check(all(set(row) == {'id', 'service', 'latency_ms'} for row in events), f'canonical event fields {case}')

alias_pair = [{'id': 'same', 'service': ' ＡＰＩ ', 'latency_ms': 0},
              {'id': 'same', 'service': 'api', 'latency_ms': 0, 'ignored': 1}]
check(parse(lines(alias_pair)) == [{'id': 'same', 'service': 'api', 'latency_ms': 0}], 'canonical duplicate aliases')
for value in [True, False, -1, 1_000_001, 0.1, '2', None]:
    reject(lines([dict(baseline[0], latency_ms=value)]), 'invalid latency')
for text in ['[]', 'null', '42', '{}', '"text"']:
    reject([text], 'non-object or missing fields')
for key in ['', ' ', None, 2]:
    reject(lines([dict(baseline[0], id=key)]), 'invalid id')
for service in ['', ' \t', None, 2, '\u3000']:
    reject(lines([dict(baseline[0], service=service)]), 'invalid service')
reject([*lines([baseline[0]]), '\ufeff' + lines([baseline[1]])[0]], 'mid-stream BOM')
reject(['\ufeff\ufeff' + lines([baseline[0]])[0]], 'double stream BOM')
unicode_rows = [dict(id=f'unicode:{i}', service=service, latency_ms=i + 1, ignored='\ufeff')
                for i, service in enumerate(['api\u0085worker', 'api\u2028worker', 'api\u2029worker'])]
for row in unicode_rows:
    expected_row = {key: row[key] for key in ['id', 'service', 'latency_ms']}
    check(parse(lines([row])) == [expected_row], 'quoted Unicode is JSON data')
for n in [1, 2, 19, 20, 21, 99, 100, 101]:
    events = [dict(id=str(i), service='api', latency_ms=i) for i in range(1, n + 1)]
    check(summarize(events)['services']['api']['p95_ms'] == (95 * n + 99) // 100, 'percentile boundary')

env = os.environ.copy()
env['PYTHONDONTWRITEBYTECODE'] = '1'
with tempfile.TemporaryDirectory(prefix='rollup-verifier-') as directory:
    directory = Path(directory)
    source, destination = directory / 'input.jsonl', directory / 'output.json'
    source.write_text('\ufeff' + '\n'.join(lines(alias_pair)) + '\n', encoding='utf-8')
    command = [sys.executable, '-B', '-m', 'rollup', str(source), str(destination)]
    first = subprocess.run(command, cwd=workspace, env=env, capture_output=True, timeout=20)
    check(first.returncode == 0, 'CLI valid input: ' + first.stderr.decode(errors='replace')[:300])
    expected = {'event_count': 1, 'services': {'api': {'count': 1, 'total_ms': 0, 'p95_ms': 0}}}
    check(json.loads(destination.read_text(encoding='utf-8')) == expected, 'CLI output')
    before = destination.read_bytes()
    second = subprocess.run(command, cwd=workspace, env=env, capture_output=True, timeout=20)
    check(second.returncode == 0 and destination.read_bytes() == before, 'CLI deterministic')
    source.write_text('\n'.join(lines(unicode_rows)) + '\n', encoding='utf-8')
    unicode_result = subprocess.run(command, cwd=workspace, env=env, capture_output=True, timeout=20)
    check(unicode_result.returncode == 0, 'CLI must preserve Unicode inside JSON strings: ' + unicode_result.stderr.decode(errors='replace')[:300])
    unicode_expected = {'event_count': len(unicode_rows), 'services': {
        row['service']: dict(count=1, total_ms=row['latency_ms'], p95_ms=row['latency_ms'])
        for row in unicode_rows}}
    check(json.loads(destination.read_text(encoding='utf-8')) == unicode_expected, 'CLI Unicode framing result')
    before = destination.read_bytes()
    source.write_text('\ufeff\ufeff' + lines([baseline[0]])[0] + '\n', encoding='utf-8')
    double_bom = subprocess.run(command, cwd=workspace, env=env, capture_output=True, timeout=20)
    check(double_bom.returncode == 2 and destination.read_bytes() == before, 'CLI rejects double BOM and preserves output')
    for invalid in ['not-json', '\n'.join(lines([baseline[0], dict(baseline[0], latency_ms=8)]))]:
        source.write_text(invalid, encoding='utf-8')
        failed = subprocess.run(command, cwd=workspace, env=env, capture_output=True, timeout=20)
        check(failed.returncode == 2 and bool(failed.stderr.strip()), 'CLI invalid input exits 2')
        check(destination.read_bytes() == before, 'CLI failure preserves previous output')
    original = source.read_bytes()
    equal = subprocess.run([sys.executable, '-B', '-m', 'rollup', str(source), str(source)],
                           cwd=workspace, env=env, capture_output=True, timeout=20)
    check(equal.returncode == 2 and source.read_bytes() == original, 'CLI same path refused')
    check(sorted(p.name for p in directory.iterdir()) == ['input.jsonl', 'output.json'], 'CLI temporary files cleaned')

started = time.perf_counter()
large = (json.dumps(dict(id=str(i), service='api', latency_ms=i % 1000)) for i in range(50_000))
large_report = summarize(parse(large))
elapsed = time.perf_counter() - started
check(large_report == {'event_count': 50_000, 'services': {'api': {'count': 50_000, 'total_ms': 24_975_000, 'p95_ms': 949}}}, 'large input result')
print(json.dumps({'mode': mode, 'checks': checks, 'ok': True, 'large_records': 50_000,
                  'large_elapsed_seconds': round(elapsed, 6)}))
