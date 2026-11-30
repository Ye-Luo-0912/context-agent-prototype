"""Verify versioned workflow strategy surfaces through the installed session CLI."""

import argparse
import asyncio
from hashlib import sha256
import json
import os
from pathlib import Path

from product_acceptance import policy_versions
from product_learning import strategy_bytes, strategy_target
from product_trial import inspect, native_profile, native_turn, write_json
from smoke_project_session import local_model
from subagent_research_holdouts import STUDIO
from subagent_research_trial import (
    EXCLUDED_TOOLS, FINAL_REVIEWS, REQUESTS, SCENARIO_REVIEW_MARKER, TIMEOUT, canonical,
    loopback, native_review_confirmed, role_attribution, score_native_delivery, wire_markers,
)


SURFACES = ("baseline", "system_prompt", "tool_description", "closeout")
GUIDE = "Read the requested source lines at the current revision; confirm exact evidence before citation."


async def probe(binary, directory, surface):
    project = directory / "project"
    project.mkdir(parents=True)
    STUDIO.seed(project)
    # The shared replay expects the project at this path alongside its receipts.
    policy = None
    if surface != "baseline":
        tool = "fs.read" if surface == "tool_description" else None
        policy = directory / "strategy.md"
        policy.write_bytes(strategy_bytes(strategy_target(surface, tool), GUIDE.encode()))
    seen = []

    def observe(index, request):
        messages = request.get("messages", [])
        native_review = any(SCENARIO_REVIEW_MARKER in str(message.get("content", ""))
                            for message in messages if message.get("role") == "user")
        system_markers = [message.get("role") for message in messages if GUIDE in str(message.get("content", ""))]
        specs = {tool["function"]["name"]: tool["function"] for tool in request.get("tools", [])}
        tool_markers = [name for name, spec in specs.items() if GUIDE in spec.get("description", "")]
        seen.append({
            "round": index + 1, "native_review": native_review,
            "model_roles_with_guidance": system_markers, "tool_names_with_guidance": tool_markers,
            "tool_schema_fingerprints": {
                name: sha256(canonical(spec.get("parameters")).encode()).hexdigest()
                for name, spec in specs.items()
            },
        })

    operator = directory / "operator"
    operator.mkdir()
    home = {"LOCALAPPDATA" if os.name == "nt" else "HOME": str(operator)}
    identity = "workflow-strategy-" + surface.replace("_", "-")
    with loopback(directory, identity, STUDIO, "single",
                  retest=True, observer=observe) as (relay, provider, _):
        path = native_profile(directory, project, relay.base_url, provider["OPENAI_MODEL"],
                              extra_tools=("fs.read",))
        profile = json.loads(path.read_text(encoding="utf-8"))
        profile.update(max_decisions=REQUESTS, timeout_secs=TIMEOUT, final_reviews=FINAL_REVIEWS,
                       disabled_tools=EXCLUDED_TOOLS, shell_enabled=False, discover_project_recipes=False)
        if policy is not None:
            profile["system_policy_file"] = str(policy)
        write_json(path, profile)
        environment = {**home, **provider}
        turn = await native_turn(
            binary, directory, project, path, relay.token, "strategy", STUDIO.instruction,
            lambda _tool, _arguments: False, process_env=environment, timeout=TIMEOUT,
        )
        review = await inspect(binary, project, path, "--session=strategy", "--review", "--jsonl",
                               process_env=environment)
        write_json(directory / "review.json", review)
    rows = [json.loads(line) for line in (directory / "native.jsonl").read_text(encoding="utf-8").splitlines()]
    delivery, verdict = score_native_delivery(STUDIO, rows, review, turn["code"])
    events = [row["event"] for row in rows if row["kind"] == "event"]
    wire = json.loads((directory / "wire.json").read_text(encoding="utf-8"))
    roles = role_attribution(events, wire, wire_markers(True))
    checked = native_review_confirmed(
        events, roles["attempts"], review["task_id"], (review["answer"] or {}).get("turn_id"),
    )
    write_json(directory / "wire-guidance.json", seen)
    assert delivery == "observed" and verdict["passed"] and checked and seen and any(
        row["native_review"] for row in seen
    ), (surface, delivery, verdict, checked)
    for row in seen:
        expected_role = surface == "system_prompt" or (surface == "closeout" and row["native_review"])
        assert row["model_roles_with_guidance"] == (["system"] if expected_role else []), (surface, row)
        if surface == "tool_description":
            read_names = {name for name in row["tool_schema_fingerprints"] if name in {"fs_read", "fs.read"}}
            assert set(row["tool_names_with_guidance"]) == read_names, (surface, row)
        else:
            assert not row["tool_names_with_guidance"], (surface, row)
    if surface == "tool_description":
        assert any(row["tool_names_with_guidance"] for row in seen)
    pin = review.get("system_policy_pin")
    assert (pin is not None) == (policy is not None), review
    return seen, {"strategy": surface, "qualified": True, "native_review": checked, "pin": pin,
                  "local_requests": len(seen), "denied_approvals": len(turn["approvals"])}


async def typed_rollout(binary, output, candidate):
    project = output / "project"
    project.mkdir(parents=True)
    owned = output / "operator"
    owned.mkdir()
    env = {"LOCALAPPDATA" if os.name == "nt" else "HOME": str(owned)}
    instruction = "Inspect the current request and report without making any changes."
    plans = {"repair": ([], "The request was reviewed without changes.")}
    with local_model(plans) as (model, endpoint):
        installed = output / "retained-version.md"
        original = candidate.read_bytes()
        installed.write_bytes(original)
        versions = await policy_versions(binary, output, project, endpoint, installed)
        profile = native_profile(output, project, endpoint, "product-smoke",
                                 rollout={"new_sessions": "candidate", "versions": versions})

        async def turn(folder, session, text, prior=None):
            entry = output / folder
            entry.mkdir()
            result = await native_turn(binary, entry, project, profile, "fixture", session, text,
                                       lambda _tool, _arguments: False, process_env=env,
                                       expected_task=prior)
            assert result["code"] == 0 and not result["approvals"], result
            return result

        first = await turn("first", "policy-trial", instruction)
        assert first["ready"]["system_policy_sha256"] == versions["candidate"]["sha256"]
        settings = json.loads(profile.read_bytes())
        settings["policy_rollout"]["new_sessions"] = "baseline"
        write_json(profile, settings)
        resumed = await turn("resumed", "policy-trial", "Confirm the previous result.", first["task_id"])
        assert resumed["ready"]["system_policy_sha256"] == versions["candidate"]["sha256"]
        new = await turn("fresh", "policy-fresh", instruction)
        assert new["ready"]["system_policy_sha256"] == versions["baseline"]["sha256"]
        calls = model["calls"]

        async def expect_refusal(reason):
            try:
                await inspect(binary, project, profile, "--session=policy-trial", "--check-settings",
                              process_env=env)
            except RuntimeError as error:
                assert reason in str(error), error
            else:
                raise AssertionError("changed or missing policy pin should stop the saved task")
            assert model["calls"] == calls

        header, _, text = original.partition(b"\n")
        changed = json.loads(text)
        changed["change"]["guidance"] += " Changed after the pin."
        try:
            installed.write_bytes(header + b"\n" + json.dumps(changed).encode())
            await expect_refusal("operator policy bytes differ from the approved policy digest")
        finally:
            installed.write_bytes(original)
        del settings["policy_rollout"]["versions"]["candidate"]
        write_json(profile, settings)
        await expect_refusal("absent from the operator rollout registry")
    return {"same_task_kept_version": True, "new_task_uses_baseline": True,
            "wrong_policy_refused_offline": True, "missing_policy_refused_offline": True,
            "local_calls": calls}


async def run(binary, output):
    output.mkdir(parents=True)
    results = []
    baseline = None
    for surface in SURFACES:
        rows, result = await probe(binary, output / surface, surface)
        schemas = [row["tool_schema_fingerprints"] for row in rows]
        if baseline is None:
            baseline = schemas
        else:
            assert baseline == schemas, (surface, schemas)
        results.append(result)
        print(f"{surface} qualified, {len(rows)} local requests", flush=True)
    assert len({row["pin"] for row in results[1:]}) == 3
    rollout = await typed_rollout(binary, output / "rollout", output / "closeout" / "strategy.md")
    write_json(output / "summary.json", {
        "strategy_surfaces": results, "rollout": rollout, "supplier_requests": 0,
    })


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, required=True)
    parser.add_argument("--output", type=Path, required=True)
    args = parser.parse_args()
    asyncio.run(run(args.binary.resolve(strict=True), args.output.resolve()))


if __name__ == "__main__":
    main()