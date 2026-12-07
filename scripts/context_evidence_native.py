"""Final request freshness and cross-turn reviewer advice from the native CLI."""

import argparse
import asyncio
import json
from pathlib import Path
import sys

from context_reaudit_trial import PYTHON
from product_trial import (
    inspect,
    native_profile,
    native_turn,
    permits_paths,
    relay_environment,
    write_json,
)
from review_continuity_native import (
    GOAL,
    MARKER,
    file_in_request,
    native_test,
    report_packet,
)
from smoke_project_session import local_model
from terminal_bench_pilot.credential_relay import (
    CredentialRelay,
    inspect_attempt_ledger,
)

BOUND = "The upper boundary 8192 was not tested."
FALSE_CONCLUSION = "Every input is accepted."
CURRENT_ANSWER = "The single test rejected -4."
MODEL = "local"


def write_project(project, admission_case):
    project.mkdir(parents=True)
    if admission_case:
        inputs = {
            "calc.py": 'def total(n):\n    if n < 0:\n        raise ValueError("negative")\n    return n\n',
            "test_calc.py": (
                "import unittest\nfrom calc import total\nclass Calc(unittest.TestCase):\n"
                "    def test_reject(self):\n        with self.assertRaises(ValueError):\n"
                '            total(-4)\n        print("rejected -4")\n'
            ),
            "rationale.txt": (
                "The prior readiness note says total accepts every input.\n"
                "A reviewer still wants evidence about input 0.\n"
                + "Preserve the local work context and its source references.\n" * 17
                + f"{MARKER}\n"
            ),
        }
        for name, text in inputs.items():
            (project / name).write_bytes(text.replace("\n", "\r\n").encode("utf8"))
        return

    (project / "calc.py").write_text(
        "def total(n):\n    if n < 0:\n        raise ValueError()\n    return n\n",
        encoding="utf8",
    )
    (project / "test_calc.py").write_text(
        "import unittest\nfrom calc import total\nclass Calc(unittest.TestCase):\n"
        "    def test_negative(self):\n        with self.assertRaises(ValueError):\n"
        "            total(-4)\n",
        encoding="utf8",
        newline="\n",
    )
    (project / "rationale.txt").write_text(f"{MARKER}\n", encoding="utf8")


async def exercise(
    binary,
    root,
    *,
    edit_after_request,
    child_allowed,
    rerun=False,
    admission_order=None,
    reviewer_input=500,
):
    project = root / "project"
    write_project(project, admission_order is not None)
    implementation = project / "calc.py"
    read = ("fs_read", {"path": "rationale.txt"})
    verify = ("verify_run", {"recipe_id": PYTHON})
    batch = (verify, read) if admission_order == "verify-first" else (read, verify)
    if admission_order:
        from hashlib import sha256

        revision = sha256((project / "rationale.txt").read_bytes()).hexdigest()
        verifier_id = f"call_{batch.index(verify) + 1:024x}"
    plans = {"repair": ([], ""), "resume": ([], ""), "unrelated": ([], "")}
    requests = []
    changed = False
    rechecked = False

    def observe(mode, index, request):
        nonlocal changed, rechecked
        messages = request["messages"]
        child = any(
            "read-only verification reviewer" in (message.get("content") or "")
            and message["role"] == "system"
            for message in messages
        )
        data = "\n".join(
            message.get("content") or ""
            for message in messages
            if message["role"] in {"user", "tool"}
        )
        final_review = "review_pending=true" in data
        requests.append(
            {
                "mode": mode,
                "child": child,
                "final_review": final_review,
                "limit_visible": BOUND in data,
                "original_body_visible": MARKER in data,
                "historical": "Historical independent review." in data,
                "current_receipt": "CURRENT VERIFIED RECEIPT (" in data,
            }
        )
        if admission_order and not child and index > 0:
            evidence = report_packet(
                messages, "Reviewer limitations\n"
            ) or report_packet(messages, "INDEPENDENT EVIDENCE REVIEW OF ")
            requests[-1].update(
                {
                    "exact_file_window": file_in_request(messages, revision),
                    "suite_call": native_test(messages, "opposite"),
                    "reviewer_basis": evidence.get("call_id"),
                }
            )
        if mode == "resume":
            plans[mode] = (
                [],
                BOUND if BOUND in data else "Previous scope unavailable.",
            )
        elif mode == "unrelated":
            plans[mode] = ([], "One.")
        elif child:
            plans[mode] = (
                [],
                json.dumps({"observed": FALSE_CONCLUSION, "unverified": [BOUND]}),
            )
        elif index == 0:
            plans[mode] = ([batch[0]], "")
        elif changed and rerun and not rechecked:
            assert "Earlier verification no longer confirms" in data, data
            plans[mode] = ([None] * index + [("verify_run", {"recipe_id": PYTHON})], "")
            rechecked = True
        elif changed and rerun and "ValueError not raised" in data:
            plans[mode] = ([], "The current test failed because -4 was accepted.")
        elif admission_order:
            answer = CURRENT_ANSWER
            if (
                (final_review or reviewer_input != 500)
                and requests[-1]["reviewer_basis"] == verifier_id
                and BOUND in data
            ):
                answer += f" {BOUND}"
            plans[mode] = ([], answer)
        else:
            if final_review and edit_after_request and not changed:
                implementation.write_text(
                    "def total(n):\n    return n\n", encoding="utf8"
                )
                changed = True
            # Deliberately repeat the old assertion on the edit arm.
            # The history arm leaves the reviewer-only detail out of the user answer.
            plans[mode] = (
                [],
                "The current version rejects -4."
                if edit_after_request
                else CURRENT_ANSWER,
            )

    def usage(index, _):
        row = requests[index]
        parent_count = sum(r["mode"] == "repair" and not r["child"] for r in requests)
        debit = 500
        if admission_order:
            if not row["child"] and parent_count == 1:
                return {"prompt_tokens": 2413, "completion_tokens": 84}
            if not row["child"] and parent_count == 2:
                return {"prompt_tokens": 3863, "completion_tokens": 857}
            return {"prompt_tokens": reviewer_input if row["child"] else 500, "completion_tokens": 50}
        if row["mode"] == "repair" and not row["child"]:
            debit = {1: 2416, 2: 4575}.get(parent_count, 500)
        return {"prompt_tokens": debit, "completion_tokens": 50}

    with local_model(
        plans,
        inspect_request=observe,
        usage_for_request=usage,
        additional_calls_for_request=lambda index, _: [batch[1]] if index == 0 else [],
        tool_call_id=(lambda turn, index: f"call_{turn * 2 + index + 1:024x}")
        if admission_order
        else None,
    ) as (
        model,
        url,
    ):
        relay = CredentialRelay(
            upstream=url,
            model=MODEL,
            credential="",
            allow_unauthenticated_loopback=True,
            upstream_model="opencode-go/deepseek-v4.1-flash",
            upstream_session_id="local-evidence-regression",
            upstream_cache_partition="e" * 32,
            max_requests=8,
            max_body_bytes=192 * 1024,
            max_output_tokens=4096,
            max_input_tokens_total=70000 if rerun else 24200,
            max_output_tokens_total=98000,
            attempt_ledger_path=root / "attempts.jsonl",
            ledger_identity="native-context-evidence",
        )
        try:
            env = {
                **relay_environment(relay),
                "OPENAI_MODEL": MODEL,
                "AGENT_PYTHON": sys.executable,
                "FOCUS_AGENT_EVIDENCE_REVIEW": "1" if child_allowed else "0",
            }
            settings = native_profile(
                root,
                project,
                relay.base_url,
                MODEL,
                extra_tools=("task.manage", "verify.run", "fs.read"),
            )
            config = json.loads(settings.read_bytes())
            config.update(
                discover_project_recipes=True, max_decisions=8, final_reviews=1
            )
            write_json(settings, config)

            async def turn(folder, goal, *, session="evidence", expected_task=None):
                dest = root / folder
                dest.mkdir()
                return await native_turn(
                    binary,
                    dest,
                    project,
                    settings,
                    relay.token,
                    session,
                    goal,
                    permits_paths({"rationale.txt"}, {PYTHON}),
                    process_env=env,
                    expected_task=expected_task,
                    timeout=75,
                )

            first = await turn(
                "original",
                GOAL
                if not edit_after_request
                else "Read rationale.txt, run python.unittest, and report whether the current version rejects -4.",
            )
            outcome = await inspect(
                binary,
                project,
                settings,
                "--session=evidence",
                "--review",
                "--jsonl",
                process_env=env,
            )
            final = requests[-1] if reviewer_input != 500 else next(r for r in requests if r["final_review"])
            assert final["current_receipt"], requests
            assert sum(r["child"] for r in requests) == int(child_allowed), requests
            if admission_order:
                assert (
                    outcome["delivery"] == "delivered"
                    and BOUND in outcome["answer"]["text"]
                ), outcome
                expected_roles = [[False, True, False, False]] if reviewer_input == 500 else [
                    [False, True, False, False], [False, True, False],
                ]
                assert [row["child"] for row in requests] in expected_roles, requests
                assert final["limit_visible"], requests
                assert all(
                    row["exact_file_window"]
                    and row["suite_call"] == row["reviewer_basis"] == verifier_id
                    for row in requests[2:]
                ), requests
                reads = [
                    row["event"]["output"]
                    for row in first["events"]
                    if row["event"]["type"] == "tool_finished"
                    and row["event"]["output"]["tool_name"] == "fs.read"
                ]
                assert len(reads) == 1 and reads[0]["ok"], reads
                ledger = inspect_attempt_ledger(
                    root / "attempts.jsonl", include_attempts=True
                )
                assert (
                    len(ledger["attempt_records"]) == len(requests) and not ledger["not_forwarded"]
                ), ledger
            elif rerun:
                assert changed and rechecked and outcome["delivery"] == "delivered", (
                    outcome
                )
                assert (
                    "test failed because -4 was accepted" in outcome["answer"]["text"]
                ), outcome
            elif edit_after_request:
                assert changed and outcome["delivery"] == "not_delivered", outcome
                assert all(
                    "current version rejects" not in (message.get("text") or "")
                    for message in [outcome.get("answer") or {}]
                ), outcome
                assert any(
                    row["source_status"] == "source_changed"
                    for row in outcome["checks"]
                ), outcome
            else:
                assert outcome["delivery"] == "delivered", outcome
                assert final["limit_visible"] and final["original_body_visible"], (
                    requests
                )
                assert BOUND not in outcome["answer"]["text"], outcome
                # A new process opens the current named task. The retained
                # advisory must be user data with its historical scope stated.
                model.update(mode="resume", round=0)
                reopened = await turn(
                    "cold",
                    "Which boundary did the previous independent reviewer leave untested?",
                    expected_task=first["task_id"],
                )
                assert reopened["ready"]["resumed_from_checkpoint"], reopened["ready"]
                assert requests[-1]["historical"] and requests[-1]["limit_visible"], (
                    requests
                )
                model.update(mode="unrelated", round=0)
                await turn(
                    "unrelated",
                    "Give a brief answer about another task.",
                    session="other",
                )
                assert (
                    not requests[-1]["historical"] and not requests[-1]["limit_visible"]
                ), requests
        finally:
            relay.close()
    write_json(
        root / "observations.json",
        {"requests": requests, "delivery": outcome["delivery"]},
    )


async def main(args):
    for name, edit, child, rerun in [
        ("ordinary-late-edit", True, False, False),
        ("reviewed-late-edit", True, True, False),
        ("revalidated-negative", True, False, True),
        ("review-and-history", False, True, False),
    ]:
        await exercise(
            args.binary.resolve(),
            args.work / name,
            edit_after_request=edit,
            child_allowed=child,
            rerun=rerun,
        )
        print(name, "OK", flush=True)
    for order in ("read-first", "verify-first"):
        await exercise(
            args.binary.resolve(),
            args.work / f"long-id-{order}",
            edit_after_request=False,
            child_allowed=True,
            admission_order=order,
        )
        print(f"long-id-{order}", "OK", flush=True)

    if args.pressure:
        for debit in (2000, 2500, 3000):
            await exercise(
                args.binary.resolve(),
                args.work / f"review-usage-{debit}",
                edit_after_request=False,
                child_allowed=True,
                admission_order="read-first",
                reviewer_input=debit,
            )
            print(f"review-usage-{debit} OK", flush=True)


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", required=True, type=Path)
    parser.add_argument("--work", required=True, type=Path)
    parser.add_argument("--pressure", action="store_true", help="Exercise tight budget delivery with larger settled child input.")
    asyncio.run(main(parser.parse_args()))
