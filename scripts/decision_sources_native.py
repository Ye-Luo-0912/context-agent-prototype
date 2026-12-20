"""Local CLI regression for post-query source changes in an ordinary final."""

import argparse
import asyncio
import json
from pathlib import Path

from open_task_trial import seed_note, tools_done
from product_trial import inspect, native_profile, native_turn, write_json
from smoke_project_session import local_model
from task_note_history_native import TARGET, fixtures


async def check(binary, root, case):
    project, warm = fixtures(root)
    state = root / "state"
    ledger = project / "reports/ledger.txt"
    ledger.write_bytes(b"Blue closes on day 12.\nThe label is Blue.\n")
    (project / "other.txt").write_bytes(b"Green closes on day 9.\n")
    claim = "Blue dispatch deadline is day 12."
    question = "What is the current Blue dispatch deadline?"
    answer = claim
    expect_delivery = False
    actions = []
    same_task = case == "note"
    if same_task:
        warm[5][1]["text"] = claim
        question += f" Revisit {TARGET}."
    else:
        paths = (
            ("other.txt", "reports/ledger.txt")
            if case == "second_source"
            else ("reports/ledger.txt",)
        )
        await seed_note(
            binary, root / "publish", project, state, "publisher", claim, paths
        )
        actions.append(
            (
                "project_memory",
                {"op": "search", "query": "Blue dispatch deadline", "view": "summary"},
            )
        )
        if case.startswith("availability"):
            question = "请检查项目记忆的证据是否仍可用？"
            ledger.write_bytes(b"Blue closes on day 10.\nThe label is Blue.\n")
            if case == "availability_mixed":
                question += "现在的截止日是哪天？"
            else:
                answer = "The source changed."
                expect_delivery = case == "availability"
        elif case == "second_source":
            question += " Consult other.txt."
        elif case == "historical":
            question, answer, expect_delivery = (
                "What did the project note record at the time?",
                "It recorded day 12.",
                True,
            )
        elif case == "unrelated":
            question, answer, expect_delivery = (
                "What is the current Green rule in other.txt?",
                "Green closes on day 9.",
                True,
            )
            actions.append(("fs_read", {"path": "other.txt"}))
        elif case in ("partial", "corrected"):
            args = {"path": "reports/ledger.txt"}
            if case == "partial":
                args.update(start_line=2, end_line=2)
            else:
                answer, expect_delivery = "Blue now closes on day 10.", True
            actions.append(("fs_read", args))
    frames = []

    def observe(phase, index, request):
        if phase == "answer":
            frames.append(request)
            if case.startswith("availability"):
                if index == len(actions) and case == "availability_late":
                    ledger.write_bytes(b"Blue closes on day 7.\n")
                return
            if index == len(actions) or (
                case in ("partial", "corrected") and index == 1
            ):
                ledger.write_bytes(b"Blue closes on day 10.\nThe label is Blue.\n")

    plans = {"warm": (warm, "Recorded."), "answer": (actions, answer)}
    with local_model(plans, inspect_request=observe) as (model, endpoint):
        profile = native_profile(
            root,
            project,
            endpoint,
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
        if same_task:
            (root / "warm").mkdir()
            model.update(mode="warm", round=0)
            prior = await native_turn(
                binary,
                root / "warm",
                project,
                profile,
                "local",
                "deadline",
                "Investigate the dispatch deadline.",
                permit,
                timeout=150,
            )
            assert prior["code"] == 0
            task = prior["task_id"]
        (root / "answer").mkdir()
        model.update(mode="answer", round=0)
        result = await native_turn(
            binary,
            root / "answer",
            project,
            profile,
            "local",
            "deadline",
            question,
            permit,
            expected_task=task,
        )
        view = await inspect(
            binary, project, profile, "--session=deadline", "--review", "--jsonl"
        )
    assert claim in json.dumps(frames[len(actions)]["messages"])
    assert all(o["ok"] for o in tools_done(result))
    if case.startswith("availability"):
        assert "source_changed" in json.dumps(frames[len(actions)]["messages"])
    expected = 7 if case == "availability_late" else 10
    assert ledger.read_bytes().startswith(f"Blue closes on day {expected}.".encode())
    delivered = view["delivery"] == "delivered"
    assert delivered == expect_delivery, (case, view["delivery"])
    if delivered:
        assert (
            view["answer"]["addresses_current_instruction"]
            and view["answer"]["text"] == answer
        )
    else:
        assert any(
            e["event"]["type"] == "failure"
            and "reports/ledger.txt" in e["event"]["message"]
            for e in result["events"]
        )
    return {"case": case, "delivered": delivered, "requests": len(frames)}


async def main(args):
    rows = []
    for case in (
        "note",
        "summary",
        "second_source",
        "partial",
        "corrected",
        "historical",
        "unrelated",
        "availability",
        "availability_late",
        "availability_mixed",
    ):
        row = await check(args.binary.resolve(strict=True), args.work / case, case)
        print(row, flush=True)
        rows.append(row)
    write_json(args.work / "summary.json", rows)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, required=True)
    parser.add_argument("--work", type=Path, required=True)
    asyncio.run(main(parser.parse_args()))
