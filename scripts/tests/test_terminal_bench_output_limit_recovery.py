"""Fresh decisions after a buffered output cap retain all unknown charges."""
import json
from pathlib import Path
import sys
import unittest

sys.path[:0] = [str(Path(__file__).resolve().parents[1]), str(Path(__file__).resolve().parent)]
from test_terminal_bench_retry_gate import fixture, sse, COMPLETED
from terminal_bench_pilot.credential_relay import inspect_attempt_ledger
from terminal_bench_pilot import magpie_glm_max_profile


def incomplete(reason='max_output_tokens', status='incomplete'):
    return sse(dict(type='response.incomplete', response=dict(status=status,
        incomplete_details=dict(reason=reason), usage=dict(input_tokens=5, output_tokens=16))))


def bounded(**change):
    return dict(max_output_limit_regenerations=2, max_input_tokens_total=100000,
        max_output_tokens_total=128, **change)


class OutputLimitRecoveryTests(unittest.TestCase):
    def test_fresh_input_recovers_and_old_input_never_replays_or_refunds(self):
        with fixture([incomplete(), COMPLETED], **bounded()) as case:
            first = case.request(input='original')
            self.assertEqual(first.status, 502)
            self.assertEqual(first.body, b'')
            self.assertIsNone(first.retry_authorized)
            self.assertTrue(case.wait_idle())
            held = case.relay.input_tokens_reserved
            # Changing metadata is not a new inference input.
            self.assertEqual(case.request(input='original', metadata={'noise':'new'}).status, 423)
            self.assertEqual(case.call_count(), 1)
            self.assertEqual(case.request(input='smaller complete next step').status, 200)
            self.assertEqual(case.call_count(), 2)
            self.assertEqual(case.relay.input_tokens_reserved, held)
            self.assertEqual(case.relay.output_tokens_reserved, 16)
            self.assertEqual(case.relay.output_tokens_committed, 1)
            self.assertEqual(case.relay.output_limit_regenerations_used, 1)
            self.assertEqual(case.relay.retryable_stream_retries_used, 0)
            self.assertEqual(case.request(input='original').status, 423)
            self.assertEqual(case.call_count(), 2)
            case.relay.close()
            ledger = inspect_attempt_ledger(Path(case.directory.name) / 'attempts.jsonl')
            self.assertIsNone(ledger['ledger_error'])
            self.assertEqual(ledger['output_limit_regenerations'], 1)
            self.assertEqual(ledger['attempts_settled'], 1)
            self.assertEqual(len(ledger['unresolved_attempts']), 1)
            self.assertEqual(ledger['output_tokens_reserved'], 16)
            self.assertFalse(ledger['may_resume'])

    def test_host_regeneration_allowance_is_finite(self):
        options = bounded(); options['max_output_limit_regenerations'] = 1
        with fixture([incomplete()], **options) as case:
            self.assertEqual(case.request(input='first').status, 502)
            self.assertEqual(case.request(input='next smaller').status, 502)
            self.assertEqual(case.request(input='third').status, 423)
            self.assertEqual(case.call_count(), 2)
            self.assertEqual(case.relay.output_limit_regenerations_used, 1)
            self.assertEqual(case.relay.output_tokens_reserved, 32)

    def test_legacy_and_other_incomplete_outcomes_remain_fenced(self):
        for count, event in [(0,incomplete()),(2,incomplete('content_filter')),
                             (2,incomplete(status='completed'))]:
            options = bounded(); options['max_output_limit_regenerations'] = count
            with self.subTest(count=count,event=event), fixture([event], **options) as case:
                case.request(input='first')
                self.assertEqual(case.request(input='changed').status, 423)
                self.assertEqual(case.call_count(), 1)
                self.assertEqual(case.relay.output_tokens_reserved, 16)
                self.assertEqual(case.relay.output_limit_regenerations_used, 0)

    def test_failed_terminal_ledger_write_never_releases_another_request(self):
        with fixture([incomplete()], **bounded()) as case:
            append = case.relay.attempt_ledger.append
            def fail_finished(kind, data):
                if kind == 'finished':
                    raise OSError('fixture fsync failure')
                return append(kind,data)
            case.relay.attempt_ledger.append = fail_finished
            first = case.request(input='first')
            self.assertEqual(first.status,423)
            self.assertEqual(first.reason,'ledger_write_failed')
            self.assertEqual(case.request(input='changed').status,423)
            self.assertEqual(case.call_count(),1)
            self.assertEqual(case.relay.output_tokens_reserved,16)

    def test_fresh_profile_wires_recovery_inside_original_money_and_request_limits(self):
        import tempfile
        with tempfile.TemporaryDirectory() as directory:
            plan = magpie_glm_max_profile.policy()
            options = magpie_glm_max_profile.relay_options(plan,Path(directory),'127.0.0.1')
            self.assertEqual(options['max_output_limit_regenerations'],8)
            self.assertEqual(options['max_requests'],460)
            self.assertEqual(options['max_input_tokens_total'],16000000)
            self.assertEqual(options['max_output_tokens_total'],3276800)
            self.assertEqual(options['max_output_tokens'],65536)
            self.assertEqual(plan['reasoning_effort'],'max')


if __name__ == '__main__':
    unittest.main()
