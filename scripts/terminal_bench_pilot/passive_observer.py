"""Read collected headless events without any agent or application control port.

Repeated argument digests flag review candidates; they do not prove wasted work.
Runtime session facts, provider settlement and official grading stay separate.
"""
from __future__ import annotations

from collections import Counter
import hashlib
import json
from pathlib import Path
import time


class PassiveEventObserver:
    def __init__(self, job_root: Path, output: Path):
        self.job_root = job_root
        self.output = output
        self.offsets: dict[Path, int] = {}
        self.trials: dict[str, dict] = {}
        self.calls: dict[str, Counter] = {}

    def _state(self, trial: str) -> dict:
        return self.trials.setdefault(trial, {
            'event_counts': {}, 'task_ids': [], 'repeated_tool_arguments': 0,
            'tool_failures': 0, 'peak_model_input_tokens': 0,
            'last_context_diagnostics': {}, 'session_end': None,
            'malformed_lines': 0, 'oversized_lines': 0, 'stream_resets': 0,
            'first_model_started_at_ms': None, 'first_write_attempt_at_ms': None,
            'write_attempts': 0, 'peak_resident_bytes': 0,
            'tool_call_counts': {}, 'tool_failure_classes': {},
        })

    def _consume(self, trial: str, row: dict) -> None:
        state = self._state(trial)
        event = row.get('event')
        if not isinstance(event, dict):
            event = {}
        kind = event.get('type', row.get('kind', 'untyped'))
        if not isinstance(kind, str):
            kind = 'untyped'
        state['event_counts'][kind] = state['event_counts'].get(kind, 0) + 1
        timestamp = row.get('timestamp_ms')
        # session_end has no event timestamp. It must not erase the last
        # typed progress time and make a settled run look like an evidence gap.
        if type(timestamp) is int:
            state['last_timestamp_ms'] = timestamp
        if kind == 'model_started' and state['first_model_started_at_ms'] is None:
            state['first_model_started_at_ms'] = timestamp
        diagnostics = event.get('diagnostics') or (event.get('report') or {}).get('diagnostics')
        if kind in ('context_prepared', 'context_maintained', 'context_gc') and isinstance(diagnostics, dict):
            state['last_context_diagnostics'] = {
                key: value for key, value in diagnostics.items()
                if isinstance(value, (int, bool))
            }
            resident = diagnostics.get('resident_bytes')
            if type(resident) is int:
                state['peak_resident_bytes'] = max(state['peak_resident_bytes'], resident)
            task_id = diagnostics.get('focus_task_id')
            if isinstance(task_id, str) and task_id not in state['task_ids']:
                state['task_ids'].append(task_id)
        if kind == 'model_used' and type(event.get('input_tokens')) is int:
            state['peak_model_input_tokens'] = max(state['peak_model_input_tokens'], event['input_tokens'])
        if kind == 'tool_started':
            call = event.get('call') or {}
            name = call.get('name')
            known = {'process.run', 'process.session', 'fs.list', 'fs.read', 'fs.write',
                'edit.patch', 'capability.manage', 'artifact.read', 'task.manage',
                'task.complete', 'git.diff', 'git.status', 'search.grep'}
            label = name if name in known else 'other_or_absent'
            state['tool_call_counts'][label] = state['tool_call_counts'].get(label, 0) + 1
            if name in {'fs.write', 'edit.patch'}:
                # An attempted write is not proof of Core Applied/Durable.
                state['write_attempts'] += 1
                if state['first_write_attempt_at_ms'] is None:
                    state['first_write_attempt_at_ms'] = timestamp
            # No command/file bodies or credentials enter the derivative.
            signature = hashlib.sha256(json.dumps(
                [call.get('name'), call.get('arguments')], sort_keys=True,
                separators=(',', ':'), ensure_ascii=False,
            ).encode()).hexdigest()
            counts = self.calls.setdefault(trial, Counter())
            if counts[signature]:
                state['repeated_tool_arguments'] += 1
            counts[signature] += 1
            state['last_tool_name'] = call.get('name')
        if kind == 'tool_finished' and (event.get('output') or {}).get('ok') is False:
            state['tool_failures'] += 1
            failure = ((event.get('output') or {}).get('metadata') or {}).get('_runtime') or {}
            label = failure.get('failure_class')
            if label not in {'path_not_found', 'process_exit', 'approval_denied',
                'invalid_arguments', 'permission_denied', 'timeout', 'cancelled',
                'recovery_required', 'resource_limit', 'tool_not_found'}:
                label = 'other_or_absent'
            state['tool_failure_classes'][label] = state['tool_failure_classes'].get(label, 0) + 1
        if row.get('kind') == 'session_end':
            state['session_end'] = {key: row.get(key) for key in (
                'schema', 'status', 'exit', 'stop', 'task_state', 'task_completed',
                'round_budget', 'approval_denied', 'task_id_at_start', 'task_id',
                'task_id_observed', 'checkpoint_saved', 'checkpoint_artifact',
            )}
            task_id = row.get('task_id')
            if isinstance(task_id, str) and task_id not in state['task_ids']:
                state['task_ids'].append(task_id)
        state['identity_drift_observed'] = len(state['task_ids']) > 1

    def poll(self) -> dict:
        """Incremental bounded reads; an unfinished JSONL line stays unconsumed."""
        for path in sorted(self.job_root.glob('*/agent/context-agent/events.jsonl')):
            trial = path.relative_to(self.job_root).parts[0]
            state = self._state(trial)
            offset = self.offsets.get(path, 0)
            if path.stat().st_size < offset:
                state['stream_resets'] += 1
                # A reset is an evidence gap, not an invitation to replay or
                # recount the new contents as the original run.
                self.offsets[path] = path.stat().st_size
                continue
            with path.open('rb') as stream:
                stream.seek(offset)
                for _ in range(512):
                    start = stream.tell()
                    raw = stream.readline(2 * 1024 * 1024 + 1)
                    if not raw:
                        break
                    if len(raw) > 2 * 1024 * 1024:
                        state['oversized_lines'] += 1
                        # Finish skipping this line with bounded memory. This
                        # host-side gap does not interrupt the agent.
                        while raw and not raw.endswith(b'\n'):
                            raw = stream.readline(2 * 1024 * 1024 + 1)
                        self.offsets[path] = stream.tell()
                        continue
                    if not raw.endswith(b'\n'):
                        self.offsets[path] = start
                        break
                    self.offsets[path] = stream.tell()
                    try:
                        row = json.loads(raw)
                        if not isinstance(row, dict):
                            raise ValueError('non-object event')
                        self._consume(trial, row)
                    except (ValueError, TypeError, AttributeError):
                        state['malformed_lines'] += 1
        snapshot = {
            'schema': 'agent.passive-e2e-observation.v1',
            'observed_at_ms': int(time.time() * 1000),
            'source': 'host-visible Harbor event logs; availability may lag until collection',
            'control_messages_sent': 0, 'application_probes_run': 0,
            'trials': self.trials,
        }
        temporary = self.output.with_suffix('.tmp')
        temporary.write_text(json.dumps(snapshot, indent=2) + '\n', encoding='utf-8')
        temporary.replace(self.output)
        return snapshot
