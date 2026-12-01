"""Verify that Python subprocesses import only the staged project and runtime."""
import argparse
import asyncio
import json
import os
from pathlib import Path

from product_trial import inspect, native_profile, native_turn, permits_paths, write_json
from smoke_project_session import local_model

TEST = '''import subprocess
import sys
import unittest


class Smoke(unittest.TestCase):
    def test_cli_entry_in_python_subprocess(self):
        child = subprocess.run([sys.executable, "-m", "tiny_entry"], capture_output=True,
                               text=True, timeout=10)
        self.assertEqual(child.returncode, 0, child.stderr)
        self.assertEqual(child.stdout.strip(), "success")
'''


async def run(binary, output):
    project = output / "project"
    (project / "tiny_entry").mkdir(parents=True)
    (output / "operator").mkdir()
    (project / "tiny_entry" / "__init__.py").write_text("", encoding="utf8")
    (project / "tiny_entry" / "__main__.py").write_text("print('success')\n", encoding="utf8")
    (project / "test_cli.py").write_text(TEST, encoding="utf8")
    recipe = "python.unittest"
    tests = [("verify_run", {"recipe_id": recipe})]
    env = {"LOCALAPPDATA" if os.name == "nt" else "HOME": str(output / "operator")}
    with local_model({"repair": (tests, "The registered Python test ran.")}) as (_, endpoint):
        settings = native_profile(output, project, endpoint, "local-model", extra_tools=("verify.run",))
        config = json.loads(settings.read_bytes())
        config.update(timeout_secs=120, shell_enabled=False, discover_project_recipes=True)
        write_json(settings, config)
        task = await native_turn(binary, output, project, settings, "local-python-cli", "python-cli",
                                 "Run the registered Python test, then report.",
                                 permits_paths(set(), {recipe}), process_env=env, timeout=160)
        review = await inspect(binary, project, settings, "--session=python-cli", "--review", "--jsonl",
                               process_env=env)
    outputs = [row["event"]["output"] for row in task["events"] if row["event"]["type"] == "tool_finished"]
    write_json(output / "review.json", review)
    assert task["code"] == 0 and len(outputs) == 1 and outputs[0]["ok"], outputs
    assert any(check["recipe"]["recipe_id"] == recipe and check["passed"] for check in review["checks"]), review["checks"]
    write_json(output / "summary.json", {"task": task["task_id"], "verified": recipe})
    print("Native unittest passed with a subprocess launched via python -m", flush=True)


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--binary", type=Path, required=True)
    p.add_argument("--output", type=Path, required=True)
    args = p.parse_args()
    asyncio.run(run(args.binary.resolve(strict=True), args.output.resolve()))
