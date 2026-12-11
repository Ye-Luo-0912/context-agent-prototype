"""Only reread when the actual next request exposes the changed dependency."""

import argparse
import asyncio
import importlib.util
import json
import sys
from hashlib import file_digest
from pathlib import Path
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[3] / "scripts"))
from open_task_trial import seed_note, tools_done
from product_trial import inspect, native_profile, native_turn, write_json
from smoke_project_session import local_model
from task_note_history_native import TARGET, fixtures


async def exercise(binary, root, route, creator):
    project, history = fixtures(root)
    state = root / "state"
    path = "reports/ledger.txt"
    file = project / path
    file.write_bytes(b"Blue expires on day 12.\n")
    old = "Blue expires on day 12."
    question = "What is the current Blue deadline?"
    steps = []
    if route == "project":
        await seed_note(
            creator, root / "publish", project, state, "publisher", old, (path,)
        )
        steps.append(
            (
                "project_memory",
                {"op": "search", "query": "Blue expires", "view": "summary"},
            )
        )
    else:
        history[5][1]["text"] = old
        question += " Revisit " + TARGET + "."
    plans = {"warm": (history, "Recorded."), "answer": (steps, old)}
    notices = []
    frames = []

    def observe(phase, index, request):
        if phase != "answer":
            return
        frames.append(request)
        if index == len(steps):
            file.write_bytes(b"Blue expires on day 10.\n")
        contents = [m.get("content") or "" for m in request["messages"]]
        if any(
            "Before reporting a current result" in text and path in text
            for text in contents
        ):
            notices.append(index + 1)
            if len(notices) == 1:
                plans["answer"] = ([None] * index + [("fs_read", {"path": path})], old)
        if any(
            m["role"] == "tool"
            and "Blue expires on day 10." in (m.get("content") or "")
            for m in request["messages"]
        ):
            plans["answer"] = ([], "Blue expires on day 10.")

    with local_model(plans, inspect_request=observe) as (model, url):
        profile = native_profile(
            root,
            project,
            url,
            "local",
            state=state,
            extra_tools=("fs.read", "task.notes", "project.memory", "artifact.read"),
        )
        config = json.loads(profile.read_bytes())
        config.update(max_decisions=44, final_reviews=1)
        config["environment"].update(
            OPENAI_CONTEXT_WINDOW="16384", FOCUS_AGENT_COMPACT_BACKGROUND_READS="1"
        )
        write_json(profile, config)

        def permit(tool, args):
            return tool in ("fs.read", "task.notes") or (
                tool == "project.memory" and args.get("op") == "search"
            )

        task = None
        if route == "task":
            model.update(mode="warm", round=0)
            (root / "warm").mkdir()
            run = await native_turn(
                creator,
                root / "warm",
                project,
                profile,
                "local",
                "expiry",
                "Investigate Blue.",
                permit,
            )
            task = run["task_id"]
        model.update(mode="answer", round=0)
        (root / "answer").mkdir()
        result = await native_turn(
            binary,
            root / "answer",
            project,
            profile,
            "local",
            "expiry",
            question,
            permit,
            expected_task=task,
        )
        view = await inspect(
            binary, project, profile, "--session=expiry", "--review", "--jsonl"
        )
    write_json(root / "wire.json", frames)
    reads = [o for o in tools_done(result) if o["tool_name"] == "fs.read" and o["ok"]]
    assert notices and len(reads) == 1 and reads[0]["metadata"]["path"] == path
    assert (
        view["delivery"] == "delivered"
        and view["answer"]["addresses_current_instruction"]
    )
    assert view["answer"]["text"] == "Blue expires on day 10."
    return {
        "route": route,
        "notice_requests": notices,
        "requests": len(frames),
        "rereads": len(reads),
        "delivered": view["answer"]["text"],
    }


async def main(args):
    rows = []
    creator = (args.creator or args.binary).resolve(strict=True)
    for route in ("task", "project"):
        rows.append(
            await exercise(
                args.binary.resolve(strict=True),
                args.work.resolve() / route,
                route,
                creator,
            )
        )
    write_json(args.work / "summary.json", rows)
    if args.creator:
        audit = (
            Path(__file__).resolve().parents[1]
            / "product-judgment-audit-20261209/probe.py"
        )
        spec = importlib.util.spec_from_file_location("audit_probe", audit)
        probe = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(probe)
        original = probe.session

        async def run_session(
            binary, root, project, profile, name, question, prior=None
        ):
            # The audit runs the warm and restored phases as separate real processes.
            return await original(
                creator if prior is None else binary,
                root,
                project,
                profile,
                name,
                question,
                prior,
            )

        with patch.object(probe, "session", run_session):
            review = await probe.review_question(
                args.binary.resolve(strict=True), args.work / "review", "today_zh"
            )
        assert review["child_dispatched_and_seen"] and review["change_notice"]
        assert not review["delivered"] and not review["stale_current_delivery"]
        with creator.open("rb") as source:
            version = file_digest(source, "sha256").hexdigest()
        write_json(
            args.work / "upgrade.json",
            {"creator_sha256": version, "review": review, "corrected": rows},
        )
    print(rows)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, required=True)
    parser.add_argument(
        "--creator",
        type=Path,
        help="Create the checkpoint or publication using an older build",
    )
    parser.add_argument("--work", type=Path, required=True)
    asyncio.run(main(parser.parse_args()))
