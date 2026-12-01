"""Offline native validation of original/current Node receipts and correction."""
import argparse
import asyncio
import csv
from hashlib import sha256
import os
from pathlib import Path
import subprocess

from product_strategy_trials import repair_trace
from product_trial import inspect, native_turn, ordinary_project, permits_paths, provider_environment, write_json
from smoke_project_session import local_model


def restrict_new_windows_fixture(path):
    identity = subprocess.check_output(["whoami", "/user", "/fo", "csv", "/nh"], text=True)
    user_sid = next(csv.reader(identity.splitlines()))[1]
    subprocess.run(
        ["icacls", str(path), "/inheritance:r", "/grant:r",
         f"*{user_sid}:(OI)(CI)M", "*S-1-5-18:(OI)(CI)F"],
        check=True, capture_output=True,
    )


async def run(binary, output, *, windows_inherited_modify=False, windows_long_state=False):
    output.mkdir(parents=True)
    if windows_inherited_modify:
        restrict_new_windows_fixture(output)
    owner_root = output
    if windows_long_state:
        owner_root = output / ("long-state-" + "x" * max(32, 155 - len(str(output))))
        owner_root.mkdir()
    project = output / "project"
    project.mkdir()
    (project / "billing.cjs").write_text(
        "exports.amount = value => value * 2;\n"
        "exports.echo = value => ({values: [value]});\n", encoding="utf-8"
    )
    (project / "package.json").write_text('{"name":"input-binding","scripts":{"test":"node --test"}}', encoding="utf-8")
    owner, recipes = await ordinary_project(binary, owner_root, project, timeout_secs=100)
    assert "node.compare" in recipes, recipes

    def check(inp, expected):
        return ("verify_run", {"recipe_id": "node.compare", "cases": [
            {"module": "billing.cjs", "export": "amount", "mode": "change",
             "args": [inp], "expected": expected}
        ]})

    signed_zeros = ("verify_run", {"recipe_id": "node.compare", "cases": [
        {"module": "billing.cjs", "export": "echo", "mode": "change",
         "args": [zero], "expected": {"values": [zero]}}
        for zero in (0, -0.0)
    ]})

    # Different inputs stay distinct. Spellings of the same Node number can
    # use the same receipt, both in the arguments and in the assertion.
    plans = {"repair": ([check(10, 10), check(12, 12), check(11, 11), check(9, 18),
                         check(10.0, 20), check(11, 22.0), signed_zeros],
                        "The original and current outputs were measured. Input 12 still needs review.")}
    with local_model(plans) as (model, endpoint):
        env = {**owner, **provider_environment(endpoint, "local-model")}
        result = await native_turn(binary, output, project, None, "fixture", "paired-input",
                                   "Inspect billing.cjs and compare original and current values. Keep the source unchanged.\n"
                                   "```verify-example\n"
                                   '{"module":"billing.cjs","export":"amount","args":[10.0],"expected":20.0}\n'
                                   "```",
                                   permits_paths(set(), recipes), process_env=env, timeout=110)
        review = await inspect(binary, project, None, "--session=paired-input", "--review", "--jsonl",
                               process_env=env)
    events = [row["event"] for row in result["events"]]
    measured = [event for event in events if event["type"] == "tool_finished"
                and event["output"]["tool_name"] == "verify.run"]
    write_json(output / "review.json", review)
    assert len(measured) == 7, measured
    cases = review["case_checks"]
    assert cases is not None, [event["output"]["summary"] for event in measured]
    dig = lambda value: sha256(str(value).encode()).hexdigest()
    by_expected = {row["case"]["expected"]: row for row in cases}
    other = by_expected[dig(12)]
    for wrong, actual, declared in ((10, 20, "matched"), (11, 22, "unconfirmed")):
        old, current = by_expected[dig(wrong)], by_expected[dig(actual)]
        assert old["case"]["input"] == current["case"]["input"] != other["case"]["input"], cases
        assert old["baseline"] == current["baseline"] and old["baseline"], cases
        assert old["source"] == current["source"] and old["source"], cases
        for row in (old, current):
            assert row["case"]["original_observed"] == row["case"]["observed"] == dig(actual), row
        assert old["reassessed_by"]["corrected_unchanged_assertion"] is True, old
        assert old["reassessed_by"]["operation_id"] == current["operation_id"] != old["operation_id"], cases
        assert old["declared_example"] == declared and not old["needs_recheck"], old
    assert other["needs_recheck"] and not other.get("reassessed_by"), other
    positive, negative = [row for row in cases if row["case"]["target"] == "billing.cjs/echo"]
    assert positive["case"]["input"] != negative["case"]["input"]
    for row, value in zip((positive, negative), ("0", "-0"), strict=True):
        expected = sha256(('{"values":[' + value + ']}').encode()).hexdigest()
        body = row["case"]
        assert body["outcome"] == "passed" and row["baseline"] and row["source"]
        assert body["expected"] == body["original_observed"] == body["observed"] == expected

    audit = repair_trace(result["events"], review, set())
    assert len(audit["reassessed_against_original"]) == 2, audit
    assert len(audit["unresolved"]) == 1 and ',[12],12]' in audit["unresolved"][0], audit
    write_json(output / "learning-replay.json", audit)
    write_json(output / "summary.json", {
        "same_input_original_and_current": True,
        "previous_wrong_assertion_remeasured": 2,
        "numeric_spellings_share_node_receipts": True,
        "different_input_retained": True,
        "signed_zero_inputs_and_results_distinct": True,
        "local_model_calls": model["calls"],
    })


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, required=True)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--windows-inherited-modify", action="store_true")
    parser.add_argument("--windows-long-state", action="store_true")
    args = parser.parse_args()
    if (args.windows_inherited_modify or args.windows_long_state) and os.name != "nt":
        parser.error("the Windows comparison options require Windows")
    asyncio.run(run(args.binary.resolve(strict=True), args.output.resolve(),
                    windows_inherited_modify=args.windows_inherited_modify,
                    windows_long_state=args.windows_long_state))
