"""Read-only timing attribution for recorded Native events and relay receipts.

No provider access, candidate probes, or runtime control. Background process work
outside a tool call cannot be inferred from these records.
"""
import argparse
from collections import Counter, defaultdict
import json
from pathlib import Path
import statistics


def distribution(values):
    ordered = sorted(values)
    if not ordered:
        return {'count': 0, 'sum_seconds': 0}
    return dict(count=len(ordered), sum_seconds=sum(ordered),
                mean_seconds=statistics.mean(ordered), median_seconds=statistics.median(ordered),
                p95_seconds=ordered[int((len(ordered)-1)*.95)], max_seconds=ordered[-1])


def partition(intervals, start, end):
    """Attribute union time; simultaneous tools never double-count wall time."""
    points = defaultdict(Counter)
    points[start]; points[end]
    for left, right, kind in intervals:
        if left > right or left < start or right > end:
            raise ValueError('invalid timing interval')
        points[left][kind] += 1
        points[right][kind] -= 1
    active = Counter()
    totals = Counter()
    previous = start
    for moment in sorted(points):
        kinds = [kind for kind, count in active.items() if count > 0]
        label = 'overlap' if len(kinds) > 1 else kinds[0] if kinds else 'other'
        totals[label] += (moment-previous)/1000
        active.update(points[moment])
        previous = moment
    return dict(totals)


def analyze(rows, receipt):
    pending_model = None
    pending_tools = {}
    intervals = []
    durations = defaultdict(list)
    tools = defaultdict(list)
    no_dispatch = Counter()
    timestamps = []
    for row in rows:
        if 'timestamp_ms' not in row:
            continue
        at = row['timestamp_ms']
        if timestamps and at < timestamps[-1]:
            raise ValueError('event timestamps decreased')
        timestamps.append(at)
        event = row.get('event', {})
        kind = event.get('type')
        if kind == 'model_started':
            if pending_model is not None:
                raise ValueError('overlapping model starts')
            pending_model = at
        elif kind == 'model_used':
            if pending_model is None:
                raise ValueError('model finish without start')
            intervals.append((pending_model, at, 'model'))
            durations['model'].append((at-pending_model)/1000)
            pending_model = None
        elif kind == 'tool_started':
            call = event['call']
            if call['id'] in pending_tools:
                raise ValueError('duplicate pending tool')
            pending_tools[call['id']] = (at, call['name'])
        elif kind == 'tool_finished':
            output = event['output']
            started = pending_tools.pop(output['call_id'], None)
            if started is None:
                metadata = output.get('metadata')
                name = output.get('tool_name')
                if (not isinstance(metadata, dict) or metadata.get('executed') is not False
                        or not isinstance(name, str) or not name):
                    raise ValueError('tool finish without start or explicit no-dispatch evidence: '
                                     + str(output['call_id']))
                no_dispatch[name] += 1
                continue
            left, name = started
            intervals.append((left, at, 'tool'))
            tools[name].append((at-left)/1000)
    if pending_model is not None or pending_tools or not timestamps:
        raise ValueError('timing analysis needs a settled event stream')
    attempts = receipt['attempts']
    return dict(schema='recorded-window-timing.v1', source='recorded_events_and_receipt_only',
                event_span_seconds=(timestamps[-1]-timestamps[0])/1000,
                wall_seconds=partition(intervals, timestamps[0], timestamps[-1]),
                model=distribution(durations['model']), tools={name:distribution(times) for name,times in tools.items()},
                no_dispatch_count=sum(no_dispatch.values()), no_dispatch_by_tool=dict(no_dispatch),
                upstream=distribution([a['attempt_elapsed_ms']/1000 for a in attempts]),
                upstream_headers=distribution([(a['response_headers_at_ms']-a['admitted_at_ms'])/1000
                                               for a in attempts if 'response_headers_at_ms' in a]),
                upstream_after_headers=distribution([(a['finished_at_ms']-a['response_headers_at_ms'])/1000
                                                     for a in attempts if 'response_headers_at_ms' in a]),
                supplier_inference_calls_by_analyzer=0,
                limits=['Model time includes gateway, network and upstream processing; these cannot be separated here.',
                        'Tool time measures foreground invocation/poll waits, not all background process CPU time.',
                        'Other time includes context preparation, journaling, scheduling and event boundaries.',
                        'Explicit executed=false results without a start have no tool interval; their bookkeeping remains in other time.',
                        'Provider reasoning_tokens and subscription billing do not follow from elapsed time.'])


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--events', type=Path, required=True)
    parser.add_argument('--receipt', type=Path, required=True)
    parser.add_argument('--output', type=Path, required=True)
    args = parser.parse_args()
    rows = [json.loads(line) for line in args.events.read_text(encoding='utf-8').splitlines()]
    result = analyze(rows, json.loads(args.receipt.read_text(encoding='utf-8')))
    with args.output.open('x', encoding='utf-8') as stream:
        json.dump(result, stream, indent=2)
        stream.write('\n')
    print(json.dumps(result['wall_seconds']))


if __name__ == '__main__':
    main()
