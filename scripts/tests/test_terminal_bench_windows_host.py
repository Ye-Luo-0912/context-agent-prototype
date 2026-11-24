"""Opt-in Windows Task Scheduler / WSL proof, with zero supplier traffic.

Set TB_TEST_WINDOWS_HOST=1 to exercise the installed local service managers.
The submitting PowerShell process is killed; the scheduled waiter must survive
until the independent ordinary-user Linux host writes its terminal evidence.
"""
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import time
import unittest

ROOT = Path(__file__).resolve().parents[2]


@unittest.skipUnless(os.name == 'nt' and os.environ.get('TB_TEST_WINDOWS_HOST') == '1',
                     'opt-in real Windows/WSL service-manager boundary')
class WindowsHostTests(unittest.TestCase):
    def test_scheduled_host_survives_loss_of_submitting_process_and_keeps_wsl_alive(self):
        identity = 'host-lifecycle-local-proof-' + str(time.time_ns())
        suffix = hashlib.sha256(identity.encode()).hexdigest()[:24]
        evidence = 'experiment-evidence/host-validation'
        launch = ROOT / evidence / ('windows-host-' + suffix)
        out = ROOT / evidence / identity
        shell = shutil.which('powershell.exe')
        parent = subprocess.Popen([shell, '-NoLogo', '-NoProfile', '-NonInteractive',
            '-WindowStyle', 'Hidden', '-File', str(ROOT / 'scripts/tests/fixtures/windows_host_submitter.ps1'),
            '-Identity', identity, '-EvidenceRelative', evidence], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
            creationflags=subprocess.CREATE_NO_WINDOW)
        proof = {}
        try:
            deadline = time.monotonic() + 40
            current = out / 'fixture-current.json'
            while not current.exists() and time.monotonic() < deadline:
                self.assertIsNone(parent.poll(), 'scheduled submission failed')
                time.sleep(.1)
            before = json.loads(current.read_text())
            parent.kill()
            parent.wait(timeout=5)
            # No WSL diagnostic clients are created during this interval.
            time.sleep(2)
            after = json.loads(current.read_text())
            self.assertGreater(after['index'], before['index'])
            deadline = time.monotonic() + 40
            terminal = launch / 'windows-host-exit.json'
            while not terminal.exists() and time.monotonic() < deadline:
                time.sleep(.1)
            windows_exit = json.loads(terminal.read_text())
            linux_exit = json.loads((out / 'host-exit.json').read_text())
            started = json.loads((out / 'host-started.json').read_text())
            self.assertEqual(windows_exit['exit_code'], 0)
            self.assertEqual(linux_exit['exit_code'], 0)
            self.assertFalse(windows_exit['is_official_grade'])
            self.assertEqual(started['ppid'], 1)
            self.assertNotEqual(started['uid'], 0)
            self.assertIn('/system.slice/context-agent-e2e-' + suffix + '.service', started['cgroup'])
            self.assertEqual(after['supplier_calls'], 0)
            proof = {'identity': identity, 'boundary': 'kill_submitting_windows_process',
                'continued_after_submitter_loss': True, 'before': before, 'after': after,
                'linux_started': started, 'linux_exit': linux_exit, 'windows_exit': windows_exit,
                'supplier_calls': 0, 'passed': True}
            (launch / 'lifecycle-proof.json').write_text(json.dumps(proof, indent=2))
            # Same identity cannot silently re-register or reissue a service.
            repeat = subprocess.run([shell, '-NoLogo', '-NoProfile', '-NonInteractive',
                '-WindowStyle', 'Hidden', '-File', str(ROOT / 'scripts/terminal_bench_pilot/launch_independent_e2e.ps1'),
                '-Identity', identity, '-EvidenceRelative', evidence, '-LocalFixture'], stdout=subprocess.DEVNULL,
                stderr=subprocess.DEVNULL, timeout=15, creationflags=subprocess.CREATE_NO_WINDOW)
            self.assertNotEqual(repeat.returncode, 0)
        finally:
            if parent.poll() is None:
                parent.kill()
                parent.wait(timeout=5)
            # Remove only this exact test's scheduled definition, after its
            # terminal file exists; never stop a running service or old trial.
            if (launch / 'windows-host-exit.json').exists():
                cleanup = subprocess.run([shell, '-NoProfile', '-NonInteractive', '-WindowStyle', 'Hidden',
                    '-Command', "Unregister-ScheduledTask -TaskName 'ContextAgent-E2E-" + suffix + "' -Confirm:$false -ErrorAction Stop"],
                    stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
                    timeout=15, creationflags=subprocess.CREATE_NO_WINDOW)
                if proof:
                    proof['scheduled_task_removed'] = cleanup.returncode == 0
                    (launch / 'lifecycle-proof.json').write_text(json.dumps(proof, indent=2))
                self.assertEqual(cleanup.returncode, 0)


if __name__ == '__main__':
    unittest.main()
