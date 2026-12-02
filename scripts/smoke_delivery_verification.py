"""Exercise registered native verification in two projects with a loopback model."""

import argparse
import asyncio
from hashlib import sha256
import json
import os
import shutil
from pathlib import Path
import subprocess
import sys

from product_trial import (
    inspect, native_profile, native_turn, ordinary_project, permits_paths,
    provider_environment, write_json,
)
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
    generator = ["-G", "Ninja"] if shutil.which("ninja") else []
    configure = subprocess.run(
        ["cmake", "-S", ".", "-B", "build", *generator], cwd=project,
        capture_output=True, text=True, timeout=40,
    )
    assert configure.returncode == 0, configure.stderr or configure.stdout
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


async def evidence_handoff(binary, root, *, change_source, reviewer_enabled=True, padding=0,
                           check_reopen=False, reviewer_usage_known=True):
    project = root / "project"
    project.mkdir(parents=True)
    source = project / "values.py"
    source.write_text("total = 4\n", encoding="utf-8")
    (project / "test_values.py").write_text(
        "import unittest\nfrom values import total\n"
        "class Values(unittest.TestCase):\n"
        "    def test_total(self):\n        self.assertEqual(total, 4)\n"
        f"        print('x' * {padding})\n",
        encoding="utf-8",
    )
    env, catalog = await ordinary_project(binary, root, project, discovery_env={"AGENT_PYTHON": sys.executable})
    assert "python.unittest" in catalog
    task_marker = "PARENT_ONLY_VERIFICATION_TASK_8E3A"
    report_marker = "ADVISORY_RECEIPT_REVIEW_B57C"
    observations = []
    reopening = False
    actions = {
        "repair": ([("verify_run", {"recipe_id": "python.unittest"})], "The receipt covers the requested check."),
        "independent": ([], report_marker),
        "after": ([], "I reviewed the current test evidence and reported its scope."),
    }

    def observe(_, round_no, request):
        messages = request["messages"]
        facts = "\n".join(str(msg.get("content") or "") for msg in messages)
        reviewer = any("You are a read-only verification reviewer." in str(msg.get("content"))
                       for msg in messages if msg["role"] == "system")
        if reopening:
            assert not reviewer and task_marker in facts
            model["mode"] = "after"
            return
        if reviewer:
            model["mode"] = "independent"
            assert not request["tools"] and task_marker not in facts
            assert any(msg["role"] == "user" and "python.unittest" in str(msg["content"])
                       and "artifact://" in str(msg["content"]) for msg in messages)
            packet = json.loads(next(msg["content"] for msg in messages if msg["role"] == "user"))
            assert packet["reported_counts"]["executed"] == 1
            assert packet["excerpt_partial"] is False
            assert len(packet["excerpt"].encode("utf-8")) == packet["excerpt_bytes"] == packet["capture_bytes"]
            if padding:
                assert "x" * padding in packet["excerpt"]
        elif round_no:
            model["mode"] = "after"
            assert task_marker in facts
            assert not any(report_marker in str(msg.get("content")) for msg in messages if msg["role"] == "system")
        if change_source and (reviewer or not reviewer_enabled and round_no == 1):
            source.write_text("total = 5\n", encoding="utf-8")
        observations.append({"reviewer": reviewer, "advisory_present": report_marker in facts,
                             "current_receipt": any(str(msg.get("content", "")).startswith("CURRENT VERIFIED RECEIPT (")
                                                    for msg in messages if msg["role"] == "user"),
                             "covered": "TASK VERIFICATION requested_covered=1/1" in facts,
                             "stale": 'stale scope=' in facts,
                             "source_changed": "Receipt source status: source_changed." in facts})

    def usage_for_request(_, __):
        if not reviewer_usage_known and model["mode"] == "independent":
            return None
        return {"prompt_tokens": 100, "completion_tokens": 20}

    with local_model(actions, inspect_request=observe, usage_for_request=usage_for_request) as (model, endpoint):
        process_env = {**env, **provider_environment(endpoint, "local-evidence"),
                       "FOCUS_AGENT_EVIDENCE_REVIEW": str(int(reviewer_enabled))}
        result = await native_turn(
            binary, root, project, None, "local-evidence", "review",
            f"{task_marker}. Run python.unittest once and report what it checked.",
            permits_paths(set(), {"python.unittest"}),
            process_env=process_env,
            timeout=90,
        )
        accounting = None
        if check_reopen:
            events = [row["event"] for row in result["events"]]
            usage = [event for event in events if event["type"] == "model_used"]
            account = [event["operation_id"] for event in events
                       if event["type"] == "autonomous_dispatch_accounted"]
            known = [event["usage"]["attempt_accounting"]["operation_id"]
                     for event in usage if event["usage_identity"] == "observed"]
            reviewers = [event for event in usage if event["role"] == "evidence_review"]
            assert len(reviewers) == int(reviewer_enabled), events
            assert all(event["usage_identity"] == ("observed" if reviewer_usage_known else "unknown")
                       for event in reviewers), reviewers
            assert len(set(account)) == len(account) and set(known) == set(account), (known, account)
            before = model["calls"]
            reopening = True
            cold = root / "cold"
            cold.mkdir()
            resumed = await native_turn(
                binary, cold, project, None, "local-evidence", "review", "",
                permits_paths(set(), {"python.unittest"}), continued=True,
                process_env=process_env, timeout=90,
            )
            forwards = model["calls"] - before
            if reviewer_usage_known:
                assert resumed["code"] == 0 and forwards == 1 and resumed["task_id"] == result["task_id"], resumed
            else:
                assert resumed["code"] != 0 and forwards == 0, resumed
                assert "earlier_usage_unknown" in (cold / "native.jsonl").read_text(encoding="utf8")
            accounting = {"known": len(known), "accounted": len(account),
                          "cold_forwards": forwards, "cold_exit": resumed["code"]}
    assert result["code"] == 0 and sum(x["reviewer"] for x in observations) == int(reviewer_enabled), observations
    parent_after = next(x for x in observations[2:] if not x["reviewer"])
    assert parent_after["advisory_present"] == (reviewer_enabled and not change_source), observations
    assert parent_after["source_changed"] == (reviewer_enabled and change_source), observations
    if change_source:
        assert all(row["stale"] and not row["current_receipt"] and not row["covered"]
                   for row in observations[2:] if not row["reviewer"]), observations
    else:
        assert parent_after["covered"] and parent_after["current_receipt"], observations
    return {"requests": observations, "accounting": accounting}


async def effect_after_reads(binary, root):
    project = root / "project"
    project.mkdir(parents=True)
    (project / "entry.txt").write_text("current input\n", encoding="utf-8")
    operator = root / "operator"
    operator.mkdir()
    for phase in ("first", "resumed"):
        (root / phase).mkdir()
    env = {"LOCALAPPDATA" if os.name == "nt" else "HOME": str(operator)}
    goal = "Read entry.txt, write receipt.txt and report the verified result."
    body = "applied exactly once\n"
    actions = [("fs_read", {"path": "entry.txt"})] * 7
    actions.append(("fs_write", {"path": "receipt.txt", "content": body}))
    plans = {"repair": (actions, "First process."), "resume": (
        [("fs_read", {"path": "receipt.txt"})], "I checked the existing receipt."
    )}
    with local_model(plans) as (model, endpoint):
        settings = native_profile(root, project, endpoint, "local-effect", extra_tools=("fs.read", "fs.write"))
        config = json.loads(settings.read_bytes())
        config.update(max_decisions=20, timeout_secs=120, final_reviews=2, shell_enabled=False)
        write_json(settings, config)
        first = await native_turn(
            binary, root / "first", project, settings, "local-effect", "effect", goal,
            permits_paths({"receipt.txt"}, set()),
            process_env={**env, "FOCUS_AGENT_FAILPOINTS": "effect-applied-before-ack"},
        )
        task = first["task_id"]
        assert first["code"] == 9 and task and model["calls"] == 8
        assert (project / "receipt.txt").read_bytes() == body.encode()
        before = await inspect(binary, project, settings, "--session=effect", "--review", "--jsonl", process_env=env)
        budget = before["continuation"]["checkpoint_budget"]
        assert budget["used"] == 8, before["continuation"]
        model.update(mode="resume", round=0)
        resumed = await native_turn(
            binary, root / "resumed", project, settings, "local-effect", "effect", goal,
            permits_paths(set(), set()), expected_task=task, continued=True, process_env=env,
        )
        assert resumed["code"] == 0 and resumed["task_id"] == task and not resumed["approvals"]
        live = resumed["ready"]["snapshot"]["autonomous_recovery"]
        assert live["decisions_used"] == 8 and live["deadline_ms"] == budget["deadline_ms"], live
        assert (project / "receipt.txt").read_bytes() == body.encode()
        final = await inspect(binary, project, settings, "--session=effect", "--review", "--jsonl", process_env=env)
        assert final["task_id"] == task and final["delivery"] == "delivered", final
    return {"decisions_before_restart": budget["used"], "delivery": final["delivery"]}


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
    handoff = {}
    effect = None
    if args.candidate:
        for changed in (False, True):
            name = "changed" if changed else "unchanged"
            handoff[name] = await evidence_handoff(
                binary, root / f"handoff-{name}", change_source=changed, check_reopen=not changed)
        handoff["default_external_edit"] = await evidence_handoff(
            binary, root / "default-external-edit", change_source=True,
            reviewer_enabled=False, check_reopen=True)
        handoff["unknown_review_usage"] = await evidence_handoff(
            binary, root / "unknown-review-usage", change_source=False,
            check_reopen=True, reviewer_usage_known=False)
        handoff["long"] = await evidence_handoff(binary, root / "long-receipt", change_source=False, padding=2800)
        effect = await effect_after_reads(binary, root / "effect")
    result = {"binary_sha256": sha256(binary.read_bytes()).hexdigest(),
              "candidate": args.candidate, "external_requests": 0, "cases": cases,
              "evidence_handoff": handoff, "effect_recovery": effect}
    (root / "result.json").write_text(json.dumps(result, indent=2) + "\n", encoding="utf-8")
    print(root / "result.json")


if __name__ == "__main__":
    asyncio.run(main())
