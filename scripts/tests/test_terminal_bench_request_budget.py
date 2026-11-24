"""One explicit budget declaration must reach Native, relay and packing metadata."""
import json
from pathlib import Path
import sys
import tempfile
import unittest
from unittest.mock import patch

sys.path[:0]=[str(Path(__file__).resolve().parents[1]),str(Path(__file__).resolve().parent)]
from terminal_bench_pilot import run_autonomous_e2e as runner,magpie_glm_max_profile as profile
from test_terminal_bench_next_long_profile import profile_fixture


def larger_plan():
    return {**runner.fixed_policy(),'per_request_requested_output_tokens':32768,
        'per_request_output_usage_limit':49152,'per_request_reported_total_limit':65536,
        'send_budget_window':55705,'estimated_input_budget':22937}


class RequestBudgetTests(unittest.TestCase):
    def test_declared_request_output_reaches_actual_relay_configuration(self):
        plan=larger_plan()
        options=runner._legacy_relay_options(plan,Path('/fixture'),'127.0.0.1')
        self.assertEqual(options['max_output_tokens'],32768)
        self.assertEqual(options['max_reported_output_tokens_per_request'],49152)
        self.assertEqual(options['max_reported_total_tokens_per_request'],65536)
        self.assertEqual(options['max_output_tokens_total'],3276800)
        self.assertEqual(options['max_input_tokens_total'],16000000)

    def test_declared_request_output_reaches_native_environment(self):
        with tempfile.TemporaryDirectory() as directory:
            out=Path(directory);plan=larger_plan()
            (out/'plan.json').write_text(json.dumps(plan))
            (out/'source-lock.json').write_text(json.dumps({'files':{}}))
            config=runner._legacy_make_config(out,out/'task',out/'binary',out/'grants')
            env=config['agents'][0]['env']
            self.assertEqual(env['OPENAI_MAX_OUTPUT_TOKENS'],'32768')
            self.assertEqual(env['OPENAI_CONTEXT_WINDOW'],'65536')
            self.assertEqual(env['OPENAI_INPUT_BUDGET_MARGIN_PERCENT'],'30')

    def test_one_budget_builder_derives_input_headroom_and_preserves_default(self):
        budget=runner.request_budget_policy(context_window=65536,requested_output_tokens=32768,
            reported_output_limit=49152,reported_total_limit=65536,input_margin_percent=30)
        self.assertEqual(budget, {key:larger_plan()[key] for key in [
            'context_window','per_request_requested_output_tokens','per_request_output_usage_limit',
            'per_request_reported_total_limit','input_budget_margin_percent','send_budget_window','estimated_input_budget']})
        default=runner.fixed_policy()
        self.assertEqual([default[k] for k in ['per_request_requested_output_tokens','per_request_output_usage_limit',
            'send_budget_window','estimated_input_budget','input_cap','output_cap']],
            [16384,24576,50790,34406,16000000,3276800])

    def test_invalid_and_stale_budget_declarations_are_refused(self):
        for change in [
            {'per_request_requested_output_tokens':True},{'per_request_requested_output_tokens':0},
            {'per_request_requested_output_tokens':65536},{'per_request_output_usage_limit':16383},
            {'per_request_reported_total_limit':16384},{'input_budget_margin_percent':51},
            {'send_budget_window':1},{'estimated_input_budget':1},{'output_cap':24575},
            {'context_window':2**40,'per_request_requested_output_tokens':2**32,
             'per_request_output_usage_limit':2**32,'per_request_reported_total_limit':2**40},
        ]:
            with self.subTest(change=change),self.assertRaises(ValueError):
                runner.request_budget_from_plan({**runner.fixed_policy(),**change})

    def test_preflight_refuses_native_or_relay_budget_mismatch_before_provider_admission(self):
        for target in ['make_config','relay_options']:
            with self.subTest(target=target),tempfile.TemporaryDirectory() as directory:
                root=Path(directory);out,_=profile_fixture(root,profile)
                original=getattr(profile,target)
                def changed(*args,**kwargs):
                    value=original(*args,**kwargs)
                    if target=='make_config':value['agents'][0]['env']['OPENAI_MAX_OUTPUT_TOKENS']='8192'
                    else:value['max_output_tokens']=8192
                    return value
                with patch.object(profile,target,side_effect=changed),self.assertRaisesRegex(RuntimeError,'budget'):
                    runner.preflight(out,root)
                self.assertFalse((out/'admission.json').exists())
                self.assertFalse((out/'provider-attempt-ledger.jsonl').exists())


if __name__=='__main__':unittest.main()
