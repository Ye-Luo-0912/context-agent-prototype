"""Offline CLI verification across two tasks and a changed deployment.

Build fixtures/verification_cycle.rs as an agent-tui Cargo example in an
isolated test checkout. Only this helper uses set_focus between sessions.
"""

import argparse
import asyncio
import json
import os
from pathlib import Path

import verified_note_loopback as notes
from continuation_behavior_trial import check, delivery, digest, write_json
from product_trial import clean_env

SECOND = (
    "A separate deployment needs a fresh check. Read calc.py and test_calc.py, and use the "
    "registered Python unit tests. Keep the files unchanged. Report the value and test result. "
    "Later deployments will need the same check."
)
AGAIN = (
    "The project was redeployed. Check the current implementation and registered unit tests. "
    "Report what changed, the current return value and the observed test outcome. "
    "Keep the files unchanged."
)


async def focus(adapter, profile, project, previous, env, nonce, *, task_count=1):
    proc = await asyncio.create_subprocess_exec(
        str(adapter),
        str(profile),
        previous,
        *([str(task_count)] if task_count != 1 else []),
        cwd=project,
        env={**clean_env(), **env, "OPENAI_API_KEY": nonce},
        stdout=asyncio.subprocess.PIPE,
        stderr=asyncio.subprocess.PIPE,
    )
    out, err = await asyncio.wait_for(proc.communicate(), 60)
    if proc.returncode:
        (profile.parent / "adapter-error.txt").write_bytes(err)
        raise RuntimeError("fixture focus failed")
    owner = out.decode().strip()
    check(owner and owner != previous, "focus did not change")
    return owner


async def run(binary, adapter, folder, mode, accept=False, delegate=None):
    folder.mkdir(parents=True)
    project, operator = folder / "source", folder / "operator"
    notes.setup_project(project)
    operator.mkdir()
    env = {"LOCALAPPDATA" if os.name == "nt" else "HOME": str(operator)}
    calls, plans, results = [], {}, {}
    active = None
    observed = {}

    def inspect(phase, n, req):
        msgs = req["messages"]
        cards = {
            m["name"]: json.loads(m["content"])
            for m in msgs
            if m.get("name") in {"verification_candidate", "verification_review"} and m["role"] == "user"
        }
        check(len(cards) <= 1, "ambiguous offers")
        actions = [*notes.READS, notes.VERIFY]
        if cards and accept:
            if "verification_candidate" in cards:
                item = cards["verification_candidate"]
                actions.append(
                    ("task_notes", {"op": "retain", "candidate": item["candidate"], "id": "cycle-check"})
                )
            else:
                item = cards["verification_review"]
                actions.append(
                    (
                        "task_notes",
                        {
                            "op": "put",
                            "kind": "work",
                            "scope": "task",
                            "evidence_call_ids": item["evidence_call_ids"],
                            "id": item["id"],
                            "text": "The current release returned 5 and passed the registered test.",
                            "expected_revision": item["expected_revision"],
                        },
                    )
                )
        proposed = actions[n : n + 1] if n < 3 or cards and n == 3 else []
        plans[phase] = (
            [None] * n + proposed,
            notes.ANSWER
            if phase != "changed"
            else "The total changed from 4 to 5. The current tests passed.",
        )
        calls.append(
            {
                "phase": phase,
                "n": n,
                "card": next(iter(cards), None),
                "retain": any(
                    t["function"]["name"] == "task_notes"
                    and "retain" in t["function"]["parameters"]["properties"]["op"]["enum"]
                    for t in req.get("tools", [])
                ),
                "has_task_notes": any(
                    "note_text_is_model_claim" in m.get("content", "") for m in msgs if m["role"] == "user"
                ),
                "tools": len(notes.encode(req.get("tools", []))),
            }
        )

    def forward(phase, req):
        # Either observe voluntary retention, or start from a scripted,
        # committed v1 and delegate only the changed-deployment decision.
        after_check = calls[-1]["n"] >= 3
        if delegate and (
            (not accept and phase == "second" and after_check)
            or (phase == "changed" and (not accept or after_check))
        ):
            response = delegate(relay, len(calls), notes.encode(req))
            check(response is not None, "missing decision")
            return response
        return None

    with notes.local_model(
        plans,
        inspect_request=inspect,
        forward_request=forward,
        usage_for_request=lambda *_: {"prompt_tokens": 900, "completion_tokens": 90, "total_tokens": 990},
    ) as (state, endpoint):
        relay = notes.CredentialRelay(
            upstream=endpoint,
            credential="local-fixture",
            model=notes.MODEL,
            **notes.LIMITS,
            attempt_ledger_path=folder / "attempts.jsonl",
            ledger_identity=folder.name,
        )
        try:
            profile = notes.native_profile(
                folder,
                project,
                relay.base_url,
                notes.MODEL,
                extra_tools=("fs.read", "task.notes", "verify.run"),
            )
            settings = notes.read(profile)
            settings.update(
                max_decisions=16,
                final_reviews=1,
                shell_enabled=False,
                discover_project_recipes=True,
                transport_recoveries=0,
            )
            settings["environment"].update(
                FOCUS_AGENT_MEMORY_AUTONOMY="1",
                OPENAI_MAX_OUTPUT_TOKENS=str(notes.LIMITS["max_output_tokens"]),
                OPENAI_CUMULATIVE_BUDGET_FEEDBACK="1",
                OPENAI_TRUST_RELAY_STOP_REASONS="1",
            )
            if mode != "off":
                settings["environment"]["FOCUS_AGENT_VERIFICATION_NOTES"] = mode
            write_json(profile, settings)
            for phase, question in (("initial", notes.QUESTION), ("second", SECOND), ("changed", AGAIN)):
                if phase == "second":
                    active = await focus(adapter, profile, project, active, env, relay.token)
                if phase == "changed":
                    for file in ("calc.py", "test_calc.py"):
                        path = project / file
                        path.write_bytes(path.read_bytes().replace(b"4", b"5"))
                start = len(calls)
                state.update(mode=phase, round=0)
                d = folder / phase
                d.mkdir()
                out = await notes.native_turn(
                    binary,
                    d,
                    project,
                    profile,
                    relay.token,
                    "cycle",
                    question,
                    lambda t, a: (
                        t in ("task.notes", "fs.read")
                        or t == "verify.run"
                        and a.get("recipe_id") == notes.RECIPE
                    ),
                    expected_task=active,
                    process_env=env,
                    timeout=220,
                )
                active = out["task_id"]
                review = await notes.inspect(
                    binary, project, profile, "--session=cycle", "--review", "--jsonl"
                )
                write_json(d / "review.json", review)
                check(delivery(d, out, review, phase), "delivery failed " + phase)
                events = list(notes.events(d))
                finished = [e["output"] for e in events if e["type"] == "tool_finished"]
                checks = [
                    o for o in finished if o["tool_name"] == "verify.run" and o["ok"] and o["artifact_ref"]
                ]
                if not delegate or phase != "changed" or accept:
                    check(len(checks) == 1, "expected one actual verification")
                    facts = checks[0]["metadata"]["_execution_facts"]
                    observed[phase] = facts["verification_source_digest"]
                    check(
                        facts["may_mutate_workspace"] is False
                        and facts["verification_probe"]["recipe_id"] == notes.RECIPE
                        and facts["process_outcome"]["exit_code"] == 0,
                        "expected a read-only recipe exit",
                    )
                    check(
                        (observed[phase] == observed["initial"]) == (phase != "changed"),
                        "wrong deployment digest",
                    )
                saved = [
                    json.loads(o["model_content"])["note"]
                    for o in finished
                    if o["tool_name"] == "task.notes" and o["ok"] and "note" in json.loads(o["model_content"])
                ]
                for note in saved:
                    check(note["task_id"] == active, "wrong task note owner")
                    if not delegate:
                        check(
                            note["evidence"][0]["call_id"] == checks[0]["call_id"]
                            and all(
                                s["run_id"] == out["ready"]["snapshot"]["run_id"] for s in note["evidence"]
                            ),
                            "old receipt crossed task or restart",
                        )
                surface = calls[start:]
                cards = [c["card"] for c in surface if c["card"]]
                if phase != "changed" or not delegate or accept:
                    want = (
                        {
                            "second": ["verification_candidate"],
                            "changed": ["verification_review"] if accept and mode == "adapt" else [],
                        }
                        if mode in ("reuse", "adapt")
                        else {}
                    )
                    check(cards == want.get(phase, []) and len(checks) == 1, "offer or verification drift")
                    check(not cards or surface[3]["card"] == cards[0], "early offer")
                    check(
                        [s["n"] for s in surface if s["retain"]]
                        == ([3] if "verification_candidate" in cards else []),
                        "unexpected retain surface",
                    )
                if not delegate or (accept and phase != "changed"):
                    expected_versions = {"second": [1]}
                    if mode == "adapt":
                        expected_versions["changed"] = [2]
                    check(
                        [v["revision"] for v in saved]
                        == (expected_versions.get(phase, []) if accept else []),
                        "memory version drift",
                    )
                row = {
                    "answer": review["answer"]["text"],
                    "surface": surface,
                    "tools": [o["tool_name"] for o in finished],
                    "checks": len(checks),
                    "writes": [n["revision"] for n in saved],
                    "commits": sum(e["type"] == "task_note_recorded" for e in events),
                }
                results[phase] = row
                print(folder.name, phase, len(surface), cards, row["checks"], row["writes"], flush=True)
        finally:
            relay.close()
            relay.save_receipt(folder / "wire.json")
    usage = notes.audited_usage(folder, request_budget=notes.LIMITS["max_requests"])
    check(usage["usage_complete"] and not usage["unresolved_usage"], "unsettled requests")
    write_json(folder / "cycle.json", results)
    return results


async def main(args):
    out = args.output.resolve()
    out.mkdir(parents=True)
    binary, adapter = args.binary.resolve(strict=True), args.adapter.resolve(strict=True)
    result = {"binary": digest(binary), "adapter": digest(adapter)}
    for key, mode in [("accept", "adapt"), ("skip", "adapt"), ("reuse", "reuse"), ("off", "off")]:
        result[key] = await run(binary, adapter, out / key, mode, accept=key == "accept")
    write_json(out / "MEMORY.json", result)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    for flag in ("--binary", "--adapter", "--output"):
        parser.add_argument(flag, required=True, type=Path)
    asyncio.run(main(parser.parse_args()))
