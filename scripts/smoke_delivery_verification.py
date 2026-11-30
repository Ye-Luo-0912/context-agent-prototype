"""Exercise registered native verification in two projects with a loopback model."""

import argparse
import asyncio
from hashlib import sha256
import json
from pathlib import Path
import subprocess
import sys

from product_trial import inspect, native_turn, ordinary_project, permits_paths, provider_environment
from smoke_project_session import local_model


PYTHON_TEST = """import unittest
from packing import capacity

class Capacity(unittest.TestCase):
    def test_capacity(self):
        self.assertEqual(capacity(VALUE), EXPECTED)
"""


def python_fixture(project):
    (project / "tests").mkdir()
    (project / "tests/__init__.py").write_text("", encoding="utf-8")
    (project / "test_capacity.py").write_text(
        PYTHON_TEST.replace("VALUE", "2").replace("EXPECTED", "3"), encoding="utf-8")
    (project / "tests/test_capacity.py").write_text(
        PYTHON_TEST.replace("VALUE", "60").replace("EXPECTED", "60"), encoding="utf-8")
    return ("python.unittest", "packing.py", [
        "def capacity(n):\n    return min(60, n)\n",
        "def capacity(n):\n    return min(60, n + 1)\n",
        "def capacity(n):\n    return min(60, max(0, n + 1))\n",
    ])


def cmake_fixture(project):
    (project / "CMakeLists.txt").write_text(
        'cmake_minimum_required(VERSION 3.20)\nproject(Inventory NONE)\nenable_testing()\n'
        'add_test(NAME output COMMAND "${CMAKE_COMMAND}" -P "${CMAKE_SOURCE_DIR}/record.cmake")\n',
        encoding="utf-8")
    (project / "record.cmake").write_text(
        'include("${CMAKE_CURRENT_LIST_DIR}/inventory.cmake")\n'
        'if(NOT stock STREQUAL "12")\n  message(FATAL_ERROR "stock must be 12")\nendif()\n',
        encoding="utf-8")
    subprocess.run(["cmake", "-S", ".", "-B", "build", "-G", "Ninja"], cwd=project,
                   check=True, capture_output=True, timeout=40)
    return "cmake.ctest", "inventory.cmake", ["set(stock 9)\n", "set(stock 12)\n", "set(stock 15)\n"]


def independent_result(project, name):
    if name == "python":
        result = subprocess.run(
            [sys.executable, "-B", "-m", "unittest", "discover", "-s", "."],
            cwd=project, capture_output=True, text=True, timeout=30)
        oracle = subprocess.run(
            [sys.executable, "-B", "-c", "from packing import capacity; assert capacity(-25) == 0"],
            cwd=project, capture_output=True, timeout=30)
        return {"suite_exit": result.returncode, "negative_input_exit": oracle.returncode}
    result = subprocess.run(["ctest", "--test-dir", "build", "--no-tests=error"],
                            cwd=project, capture_output=True, text=True, timeout=30)
    oracle = subprocess.run(["cmake", "-P", "record.cmake"], cwd=project, capture_output=True, timeout=30)
    return {"suite_exit": result.returncode, "script_exit": oracle.returncode}


async def journey(binary, root, name):
    root.mkdir()
    project = root / "project"
    project.mkdir()
    recipe, path, sources = (python_fixture if name == "python" else cmake_fixture)(project)
    (project / path).write_text(sources[0], encoding="utf-8")
    env, catalog = await ordinary_project(binary, root, project, discovery_env={"AGENT_PYTHON": sys.executable})
    assert recipe in catalog, (name, catalog)
    plans = {}
    with local_model(plans) as (model, uri):
        return await run_stages(binary, root, project, name, recipe, path, sources,
                                plans, model, {**env, **provider_environment(uri, "local-verification")})


async def run_stages(binary, root, project, name, recipe, path, sources, plans, model, env):
    stages = []
    task_id = None
    for index in (1, 2):
        if index == 2:
            if name == "cmake":
                (project / "record.cmake").write_text(
                    'include("${CMAKE_CURRENT_LIST_DIR}/inventory.cmake")\n'
                    'if(NOT stock STREQUAL "15")\n  message(FATAL_ERROR "stock must be 15")\nendif()\n',
                    encoding="utf-8")
            else:
                with (project / "test_capacity.py").open("a", encoding="utf-8") as test:
                    test.write("\n    def test_negative(self):\n        self.assertEqual(capacity(-25), 0)\n")
            changed = await inspect(binary, project, None, f"--session={name}", "--review", "--jsonl",
                                    process_env=env)
            previous = next((row for row in changed["checks"] if row["recipe"]["recipe_id"] == recipe), None)
            prior_source_status = previous["source_status"] if previous else None
            assert prior_source_status != "matches_observed_inputs", (name, previous)
        directory = root / f"stage-{index}"
        directory.mkdir()
        request = (
            "Fix the initial capacity result for 2 items." if name == "python" else "Set stock to 12."
        ) if index == 1 else (
            "Preserve the upper bound and update the contract so negative inputs return zero."
            if name == "python" else "Change the required stock from 12 to 15."
        )
        directive = f"{request} Run {recipe}. Report the verified result."
        plan = [("verify_run", {"recipe_id": recipe}),
                ("fs_write", {"path": path, "content": sources[index]}),
                ("verify_run", {"recipe_id": recipe})]
        model["mode"] = directory.name
        model["round"] = 0
        plans[directory.name] = (plan, "The registered check returned its final result.")
        calls_before = model["calls"]
        run = await native_turn(binary, directory, project, None, "local-verification", name,
                                directive, permits_paths({path}, {recipe}), expected_task=task_id,
                                process_env=env, timeout=100)
        request_count = model["calls"] - calls_before
        if index == 2:
            assert run["task_id"] == task_id and run["ready"]["resumed_from_checkpoint"]
        task_id = run["task_id"]
        assert task_id and run["code"] == 0, (name, index, run["code"])
        report = await inspect(binary, project, None, f"--session={name}", "--review", "--jsonl", process_env=env)
        outputs = [row["event"]["output"] for row in run["events"] if row["event"]["type"] == "tool_finished"
                   and row["event"]["output"]["tool_name"] == "verify.run"]
        assert len(outputs) == 2, (name, index, outputs)
        selected = next((row for row in report["checks"] if row["recipe"]["recipe_id"] == recipe), None)
        assert selected is not None, (name, index, [output["summary"] for output in outputs])
        assert selected["passed"] and selected["exit_code"] == 0, (name, index, selected)
        assert report["delivery"] == "delivered"
        # The scripted order fixes the measuring boundary at the second verifier dispatch.
        stages.append({
            "cold_restored": index == 2, "delivery": report["delivery"],
            "prior_verification_source_after_edit": prior_source_status if index == 2 else None,
            "first_tool_passed": outputs[0]["ok"],
            "native_runner_evidence": [output["metadata"].get("runner_evidence") for output in outputs],
            "review_runner_evidence": selected.get("runner_evidence"),
            "through_final_check_dispatch": 3, "after_final_check_dispatch": request_count - 3,
            "independent": independent_result(project, name),
        })
    return stages


async def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, required=True)
    parser.add_argument("--work", type=Path, required=True)
    parser.add_argument("--candidate", action="store_true", help="require corrected coverage")
    args = parser.parse_args()
    binary, root = args.binary.resolve(strict=True), args.work.resolve()
    root.mkdir()
    cases = {name: await journey(binary, root / name, name) for name in ("python", "cmake")}
    for name, stages in cases.items():
        assert all(stage["independent"]["suite_exit"] == 0 for stage in stages)
        assert all(code == 0 for code in stages[1]["independent"].values())
        if args.candidate:
            assert [stage["review_runner_evidence"]["reported_counts"]["executed"]
                    for stage in stages] == ([2, 3] if name == "python" else [1, 1]), stages
            assert not any(stage["first_tool_passed"] for stage in stages), (name, stages)
    result = {"binary_sha256": sha256(binary.read_bytes()).hexdigest(),
              "candidate": args.candidate, "external_requests": 0, "cases": cases}
    (root / "result.json").write_text(json.dumps(result, indent=2) + "\n", encoding="utf-8")
    print(root / "result.json")


if __name__ == "__main__":
    asyncio.run(main())
