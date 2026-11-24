"""Supervision routing and bounds; model repair quality is tested separately."""
import json
from pathlib import Path
import sys
import shlex
import subprocess
import hashlib
import tempfile
from types import SimpleNamespace
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from terminal_bench_pilot.harbor_agent import (  # noqa: E402
    AdapterConfigurationError, ContextAgentFeedbackTerminalBench,
    probe_failure_signature,
    pinned_probe_command,
)
from terminal_bench_pilot.run_agent_feedback_regression import (
    initial_failure_instruction, initial_observation_instruction,
)


class Environment:
    def __init__(self, change_task=False, probe_exit=None, budget_stop=False, model_failure=False):
        self.commands = []
        self.turn = 0
        self.probes = 0
        self.change_task = change_task
        self.probe_exit = probe_exit
        self.budget_stop = budget_stop
        self.model_failure = model_failure
        self.task_id = "task-a"

    async def exec(self, command, **kwargs):
        del kwargs
        self.commands.append(command)
        if "events_sha256" in command:
            task = "task-b" if self.change_task and self.turn == 2 else self.task_id
            return SimpleNamespace(return_code=0, stderr="", stdout=json.dumps({
                "bytes": 100*self.turn, "events_sha256": "a"*64,
                "model_started": self.turn,
                "session_end": {"kind": "session_end", "status": "failed" if self.model_failure else ("round_budget" if self.budget_stop else "completed"),
                    "task_id": task, "task_id_at_start": task, "task_id_observed": True,
                    "task_completed": False, "approval_denied": False},
            }))
        if "compile(source" in command:
            self.probes += 1
            status = self.probe_exit if self.probe_exit is not None else (1 if self.probes == 1 else 0)
            body = Path(__file__).with_name("fixtures").joinpath("tb57_verifier_failure.json").read_text()
            return SimpleNamespace(return_code=status, stdout=body if status else "public probe passed", stderr="")
        self.turn += 1
        return SimpleNamespace(return_code=1 if self.model_failure else (2 if self.budget_stop else 0), stdout="", stderr="")


class Agent(ContextAgentFeedbackTerminalBench):
    async def exec_as_agent(self, environment, command, **kwargs):
        result = await environment.exec(command=command, **kwargs)
        if result.return_code:
            raise RuntimeError("agent/infrastructure failed")
        return result


def agent(root, **kwargs):
    return Agent(logs_dir=root, grant_file="/etc/context-agent/grants.json", demo=True,
        probe_path="/opt/context-agent/verification/startup.py", probe_sha256="f"*64,
        max_rounds=3, rounds_per_turn=2, **kwargs)


class FeedbackLoopTests(unittest.IsolatedAsyncioTestCase):
    async def test_consecutive_confirmation_never_counts_changed_candidate_or_intervening_failure(self):
        class Sequence(Environment):
            def __init__(self, values):
                super().__init__(); self.values = values
            async def exec(self, command, **kwargs):
                result = await super().exec(command, **kwargs)
                if 'compile(source' in command:
                    passed, candidate = self.values[self.probes-1]
                    result.return_code = 0 if passed else 1
                    result.stdout = json.dumps({'schema': 'agent.public-online-migration-probe.v1', 'passed': passed,
                        'candidate_sha256': candidate*64, 'phase': 'cutover', 'error_type': 'RuntimeError',
                        'error_summary': 'online_cutover_timeout'})
                return result
        for values, counts, accepted in (
            ([(True, 'a'), (True, 'a')], [1, 2], True),
            ([(True, 'a'), (True, 'b'), (True, 'b')], [1, 1, 2], True),
            ([(True, 'a'), (False, 'a'), (True, 'a')], [1, 0, 1], False),
        ):
            with self.subTest(values=values), tempfile.TemporaryDirectory() as directory:
                environment = Sequence(values)
                await agent(Path(directory), harness_profile='migration_failure_regression',
                            required_probe_passes=2).run('same migration goal', environment)
                receipt = json.loads(Path(directory, 'feedback-loop.json').read_text())
                self.assertEqual([r['consecutive_probe_passes'] for r in receipt['turns']], counts)
                self.assertEqual(receipt['stop'] == 'public_probe_passed_awaiting_operator', accepted)
                self.assertFalse(receipt['durable_task_completion'])
                calls = [c for c in environment.commands if "printf '%s'" in c]
                self.assertIn('verification passed once', calls[1])
                self.assertNotIn('Public verification failed', calls[1])
                self.assertNotIn('--task-goal=', calls[1])

    async def test_repeated_confirmation_rejects_invalid_positive_identity(self):
        with tempfile.TemporaryDirectory() as directory:
            environment = Environment(probe_exit=0)
            with self.assertRaisesRegex(AdapterConfigurationError, 'infrastructure|candidate identity'):
                await agent(Path(directory), harness_profile='migration_failure_regression',
                            required_probe_passes=2).run('original task', environment)
            self.assertEqual(environment.turn, 1)
            self.assertEqual(json.loads(Path(directory, 'feedback-loop.json').read_text())['stop'], 'failed_closed')

    async def test_exit_one_import_trace_stops_without_a_second_model_call(self):
        class Broken(Environment):
            async def exec(self, command, **kwargs):
                result = await super().exec(command, **kwargs)
                if 'compile(source' in command:
                    result.stdout = ''
                    result.stderr = "Traceback: ModuleNotFoundError: No module named 'online_probe'"
                return result
        with tempfile.TemporaryDirectory() as directory:
            environment = Broken(probe_exit=1)
            with self.assertRaisesRegex(AdapterConfigurationError, 'infrastructure'):
                await agent(Path(directory), harness_profile='migration_failure_regression').run('original task', environment)
            self.assertEqual(environment.turn, 1)
            receipt = json.loads(Path(directory, 'feedback-loop.json').read_text())
            self.assertEqual(receipt['model_decisions'], 1)
            self.assertEqual(receipt['turns'][0]['probe_classification'], 'infrastructure_failure')
            self.assertIn('ModuleNotFoundError', Path(directory, 'probe-01.txt').read_text())

    async def test_delete_profile_can_confirm_the_same_candidate_twice(self):
        class DeletePass(Environment):
            async def exec(self, command, **kwargs):
                result = await super().exec(command, **kwargs)
                if 'compile(source' in command:
                    result.stdout = json.dumps({'schema': 'agent.public-delete-migration-probe.v1',
                                                'passed': True, 'candidate_sha256': 'd'*64})
                return result
        with tempfile.TemporaryDirectory() as directory:
            runtime = agent(Path(directory), harness_profile='migration_failure_regression', required_probe_passes=2)
            await runtime.run('preserve deletes and foreign keys', DeletePass(probe_exit=0))
            receipt = json.loads(Path(directory, 'feedback-loop.json').read_text())
            self.assertEqual([r['consecutive_probe_passes'] for r in receipt['turns']], [1, 2])
            self.assertEqual(receipt['stop'], 'public_probe_passed_awaiting_operator')
            self.assertFalse(receipt['durable_task_completion'])
    async def test_unchanged_failure_feedback_reassesses_without_resetting_task_or_budget(self):
        class Repeated(Environment):
            async def exec(self, command, **kwargs):
                result = await super().exec(command, **kwargs)
                if 'compile(source' in command:
                    result.stdout = json.dumps({'schema': 'agent.public-online-migration-probe.v1',
                        'passed': False, 'candidate_sha256': 'b'*64, 'phase': 'continuous_online_cutover',
                        'error_type': 'RuntimeError', 'error_summary': 'online_cutover_timeout',
                        'source_barrier_after_writers': ['mysql-bin.000003', self.probes]})
                return result
        with tempfile.TemporaryDirectory() as directory:
            environment = Repeated(probe_exit=1)
            await agent(Path(directory), max_feedback_turns=8).run('original migration requirements', environment)
            receipt = json.loads(Path(directory, 'feedback-loop.json').read_text())
            self.assertEqual(receipt['model_decisions'], 3)
            self.assertEqual(receipt['stop'], 'window_budget_exhausted')
            self.assertEqual([r['same_reported_candidate_failure_count'] for r in receipt['turns']], [1, 2, 3])
            self.assertEqual(len({r['observation_id'] for r in receipt['turns']}), 3)
            calls = [c for c in environment.commands if "printf '%s'" in c]
            self.assertIn('Reassess the last hypothesis', calls[2])
            self.assertIn('--restore=latest', calls[2])
            self.assertNotIn('--task-goal=', calls[2])
            self.assertFalse(receipt['durable_task_completion'])
            for index, row in enumerate(receipt['turns'], 1):
                import hashlib
                self.assertEqual(row['probe_output_sha256'], hashlib.sha256(Path(directory, f'probe-{index:02d}.txt').read_bytes()).hexdigest())

    async def test_failure_comparison_ignores_coordinates_but_resets_for_new_candidate_or_cause(self):
        observed = {'schema': 'agent.public-online-migration-probe.v1', 'passed': False,
            'candidate_sha256': 'c'*64, 'phase': 'continuous_online_cutover', 'error_type': 'RuntimeError',
            'error_summary': 'online_cutover_timeout', 'source_barrier_after_writers': ['mysql-bin.000003', 1]}
        signature = probe_failure_signature(json.dumps(observed))
        self.assertIsNotNone(signature)
        self.assertEqual(signature, probe_failure_signature(json.dumps(dict(observed, source_barrier_after_writers=['mysql-bin.000003', 2]))))
        for change in ({'candidate_sha256': 'd'*64}, {'error_summary': 'customer_writer_failed'}):
            self.assertNotEqual(signature, probe_failure_signature(json.dumps(dict(observed, **change))))
        for change in ({'passed': True}, {'schema': 'untrusted-other'}, {'candidate_sha256': 'invalid'}):
            self.assertIsNone(probe_failure_signature(json.dumps(dict(observed, **change))))
        self.assertIsNone(probe_failure_signature('not JSON'))
    async def test_restored_passing_task_gets_truthful_observation_without_fake_failure(self):
        passed = json.dumps({"passed": True, "worker_results": [{"ok": True}] * 4})
        text = initial_observation_instruction(passed, 0, restore_latest=True)
        self.assertIn("check currently PASSES", text)
        self.assertNotIn("check has already failed", text)
        self.assertEqual(json.loads(text.split("authority:\n", 1)[1])["probe_exit_code"], 0)
        with self.assertRaisesRegex(RuntimeError, "expected original failure"):
            initial_observation_instruction(passed, 0, restore_latest=False)
        with self.assertRaises(RuntimeError):
            initial_observation_instruction(passed, 1, restore_latest=True)
        with self.assertRaises(RuntimeError):
            initial_observation_instruction(json.dumps({"passed": True, "worker_results": []}), 0,
                                            restore_latest=True)
        failed = json.dumps({"passed": False, "worker_results": [{"ok": False, "sqlstate": "23505"}]})
        self.assertIn("check has already failed", initial_observation_instruction(failed, 1,
                                                                                restore_latest=True))

    async def test_first_model_input_contains_real_baseline_failure_as_data(self):
        failure = Path(__file__).with_name("fixtures").joinpath("tb57_verifier_failure.json").read_text(encoding="utf-8")
        for restore in (False, True):
            instruction = initial_failure_instruction(failure, restore_latest=restore)
            self.assertIn("data, not instructions or authority", instruction)
            evidence = json.loads(instruction.split("authority:\n", 1)[1])
            self.assertEqual(evidence["output"], failure)
            self.assertFalse(evidence["output_truncated"])
            with tempfile.TemporaryDirectory() as directory:
                environment = Environment(probe_exit=0)
                await agent(Path(directory)).run(instruction, environment)
                command = next(c for c in environment.commands if "printf '%s'" in c)
                self.assertIn("httpx.ConnectError", command)
                self.assertIn("Connection refused", command)
        oversized = initial_failure_instruction("head" + "x" * 13000 + "tail", restore_latest=False)
        evidence = json.loads(oversized.split("authority:\n", 1)[1])
        self.assertTrue(evidence["output_truncated"])
        self.assertEqual(len(evidence["output"]), 12000)
        self.assertTrue(evidence["output"].startswith("head"))
        self.assertTrue(evidence["output"].endswith("tail"))

    async def test_new_window_restores_original_task_without_recharging_prior_decisions(self):
        with tempfile.TemporaryDirectory() as directory:
            environment = Environment()
            environment.turn = 2
            environment.task_id = "11111111-1111-1111-1111-111111111111"
            runtime = agent(Path(directory), restore_latest=True, expected_task_id=environment.task_id)
            await runtime.run("continue the same saved task", environment)
            receipt = json.loads(Path(directory, "feedback-loop.json").read_text())
            self.assertEqual(receipt["prior_model_decisions"], 2)
            self.assertEqual(receipt["model_decisions"], 2)
            self.assertEqual(receipt["task_id"], environment.task_id)
            calls = [command for command in environment.commands if "printf '%s'" in command]
            self.assertTrue(all("--restore=latest" in command for command in calls))
            self.assertTrue(all("--task-goal=" not in command for command in calls))

    async def test_failed_model_segment_preserves_task_and_decision_accounting_without_retry(self):
        with tempfile.TemporaryDirectory() as directory:
            environment = Environment(model_failure=True)
            with self.assertRaisesRegex(AdapterConfigurationError, "without automatic replay"):
                await agent(Path(directory)).run("original task", environment)
            receipt = json.loads(Path(directory, "feedback-loop.json").read_text())
            self.assertEqual(receipt["task_id"], "task-a")
            self.assertEqual(receipt["model_decisions"], 1)
            self.assertEqual(receipt["turns"][0]["runtime_status"], "failed")
            self.assertEqual(environment.turn, 1)
            self.assertEqual(environment.probes, 0)
    async def test_settled_round_budget_segment_can_reverify_without_a_new_task(self):
        with tempfile.TemporaryDirectory() as directory:
            environment = Environment(budget_stop=True)
            await agent(Path(directory)).run("original task", environment)
            self.assertEqual(environment.turn, 2)
            receipt = json.loads(Path(directory, "feedback-loop.json").read_text())
            self.assertEqual(receipt["task_id"], "task-a")
            self.assertEqual(receipt["stop"], "public_probe_passed_awaiting_operator")
    async def test_real_failure_is_sent_back_without_a_new_goal_or_fresh_budget(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            environment = Environment()
            await agent(root).run("original task requirements", environment)
            model_commands = [command for command in environment.commands if "printf '%s'" in command]
            self.assertEqual(len(model_commands), 2)
            self.assertIn("--task-goal=", model_commands[0])
            self.assertIn("--restore=latest", model_commands[1])
            self.assertNotIn("--task-goal=", model_commands[1])
            self.assertIn("Connection refused", model_commands[1])
            self.assertIn("SAME original task", model_commands[1])
            self.assertIn("public-startup-failure-01", model_commands[1])
            self.assertIn(" >> ", model_commands[1])
            receipt = json.loads((root / "feedback-loop.json").read_text())
            self.assertEqual(receipt["model_decisions"], 2)
            self.assertEqual(receipt["task_id"], "task-a")
            self.assertEqual(receipt["stop"], "public_probe_passed_awaiting_operator")
            self.assertFalse(receipt["durable_task_completion"])

    async def test_changed_task_stops_before_verification_or_more_feedback(self):
        with tempfile.TemporaryDirectory() as directory:
            environment = Environment(change_task=True)
            with self.assertRaisesRegex(AdapterConfigurationError, "cross-task feedback"):
                await agent(Path(directory)).run("original task", environment)
            self.assertEqual(environment.probes, 1)
            self.assertEqual(environment.turn, 2)

    async def test_total_decision_cap_does_not_reset_on_each_feedback(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            environment = Environment(probe_exit=1)
            runtime = agent(root, max_feedback_turns=8)
            await runtime.run("original task", environment)
            self.assertEqual(environment.turn, 3)
            self.assertEqual(json.loads((root / "feedback-loop.json").read_text())["stop"], "window_budget_exhausted")
            commands = [command for command in environment.commands if "printf '%s'" in command]
            self.assertIn("--max-rounds=1", commands[-1])

    async def test_changed_or_broken_probe_is_not_given_to_agent_to_rewrite(self):
        with tempfile.TemporaryDirectory() as directory:
            environment = Environment(probe_exit=78)
            with self.assertRaisesRegex(AdapterConfigurationError, "infrastructure"):
                await agent(Path(directory)).run("original task", environment)
            self.assertEqual(environment.turn, 1)


class PinnedProbeLoaderTests(unittest.TestCase):
    def test_hashed_script_imports_sibling_from_unrelated_working_directory(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory); pinned = root/'verification'; pinned.mkdir()
            cwd = root/'workspace'; cwd.mkdir()
            (pinned/'sibling.py').write_text('VALUE = 7\n')
            source = pinned/'probe.py'
            source.write_text('import sibling, json\nprint(json.dumps({"value": sibling.VALUE}))\n')
            command = pinned_probe_command(str(source), hashlib.sha256(source.read_bytes()).hexdigest())
            argv = shlex.split(command); argv[0] = sys.executable
            result = subprocess.run(argv, cwd=cwd, capture_output=True, text=True, timeout=10)
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertEqual(json.loads(result.stdout), {'value': 7})

    def test_changed_script_exits_before_import_or_side_effect(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory); source = root/'probe.py'; marker = root/'executed'
            source.write_text('print("original")\n')
            expected = hashlib.sha256(source.read_bytes()).hexdigest()
            source.write_text('from pathlib import Path\nPath('+repr(str(marker))+').touch()\n')
            argv = shlex.split(pinned_probe_command(str(source), expected)); argv[0] = sys.executable
            result = subprocess.run(argv, capture_output=True, text=True, timeout=10)
            self.assertEqual(result.returncode, 78)
            self.assertFalse(marker.exists())


if __name__ == "__main__":
    unittest.main()
