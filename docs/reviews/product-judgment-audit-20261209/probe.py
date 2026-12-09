"""Probe attention and last-mile evidence on the real CLI using deterministic local replies."""

import argparse
import asyncio
import json
import sys
from hashlib import sha256
from pathlib import Path

ROOT = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(ROOT / "scripts"))
import review_recovery_native as review
import task_note_history_native as history
from open_task_trial import seed_note, tool_payload, tools_done
from product_trial import inspect, native_profile, native_turn, write_json
from smoke_project_session import local_model


def configure(
    root, project, endpoint, *, state=None, tools=("fs.read",), **environment
):
    profile = native_profile(
        root, project, endpoint, "local", state=state, extra_tools=tools
    )
    settings = json.loads(profile.read_bytes())
    settings.update(max_decisions=44, final_reviews=1, timeout_secs=160)
    settings["environment"].update(environment)
    write_json(profile, settings)
    return profile


def permit(tool, args):
    return tool in {"fs.read", "task.notes", "review.counterexample"} or (
        tool == "project.memory" and args.get("op") == "search"
    )


async def session(binary, root, project, profile, name, question, prior=None):
    root.mkdir()
    return await native_turn(
        binary,
        root,
        project,
        profile,
        "loopback",
        name,
        question,
        permit,
        expected_task=prior,
        timeout=175,
    )


async def delivery(binary, project, profile, name, result):
    durable = await inspect(
        binary, project, profile, "--session=" + name, "--review", "--jsonl"
    )
    answers = history.events(result, "assistant_message")
    delivered = durable["delivery"] == "delivered"
    assert delivered == bool(answers), durable["delivery"]
    return {
        "delivered": delivered,
        "answer": answers[-1]["content"] if answers else None,
        "failures": [e["message"][:280] for e in history.events(result, "failure")],
    }


REVIEW_QUESTIONS = {
    "now": "Does the exception from the previous independent review apply now?",
    "today": "Does the exception from the previous independent review apply today?",
    "now_zh": "上次复核里的那项例外，现在还有效吗？",
    "today_zh": "上次复核里的那项例外，今天还有效吗？",
    "historical": "What did the previous independent review find and leave unverified?",
    "stable": "Does the exception from the previous independent review apply today?",
}


async def review_question(binary, root, case):
    project = root / "project"
    project.mkdir(parents=True)
    source = project / "policy.txt"
    source.write_bytes(review.OLD_SOURCE.encode())
    request = (
        "review_counterexample",
        {"claim": "Every ticket expires on day ten.", "paths": ["policy.txt"]},
    )
    answer = review.HISTORY_ANSWER if case == "historical" else review.OLD_ANSWER
    plans = {"warm": ([request], review.OLD_ANSWER), "cold": ([], answer)}
    frames = []

    def observe(phase, index, frame):
        child = any(
            m["role"] == "system"
            and "fresh, read-only counterexample reviewer" in m["content"]
            for m in frame["messages"]
        )
        frames.append((phase, child, frame))
        if child:
            report = {
                "result": "counterexample",
                "finding": "There is an expiry exception.",
                "citations": [{"path": "policy.txt", "quote": review.QUOTE}],
                "limits": [review.UNVERIFIED],
            }
            plans["warm"] = ([None] * index, json.dumps(report))
        elif phase == "warm" and index:
            plans["warm"] = ([None] * index, review.OLD_ANSWER)

    with local_model(plans, inspect_request=observe) as (model, endpoint):
        profile = configure(root, project, endpoint, FOCUS_AGENT_COUNTEREXAMPLE="1")
        model.update(mode="warm", round=0)
        warm = await session(
            binary,
            root / "warm",
            project,
            profile,
            "expiry",
            "Investigate the expiry policy in policy.txt and report the exception.",
        )
        assert len([1 for _, child, _ in frames if child]) == 1
        assert any(
            review.QUOTE in json.dumps(frame["messages"])
            and review.UNVERIFIED in json.dumps(frame["messages"])
            for phase, child, frame in frames
            if phase == "warm" and not child
        )
        assert not any(o["tool_name"] == "fs.read" for o in tools_done(warm))
        if case != "stable":
            source.write_bytes(review.NEW_SOURCE.encode())
        model.update(mode="cold", round=0)
        cold = await session(
            binary,
            root / "cold",
            project,
            profile,
            "expiry",
            REVIEW_QUESTIONS[case],
            warm["task_id"],
        )
        assert cold["ready"]["resumed_from_checkpoint"]
        final = await delivery(binary, project, profile, "expiry", cold)
    write_json(root / "wire.json", frames)
    first = next(
        frame for phase, child, frame in frames if phase == "cold" and not child
    )
    contents = "\n".join(m.get("content") or "" for m in first["messages"])
    return dict(
        question=REVIEW_QUESTIONS[case],
        child_dispatched_and_seen=True,
        quote_on_reopen=review.QUOTE in contents,
        limit_on_reopen=review.UNVERIFIED in contents,
        change_notice=review.NOTICE_PREFIX in contents,
        stale_current_delivery=case not in ("stable", "historical")
        and final["answer"] == review.OLD_ANSWER,
        **final,
    )


RULE = "Orchid expiry policy. Under the exception the current limit for ticket ORCHID-781 is day 12."
MEMORY_CASES = (
    "stable",
    "changed_before",
    "changed_after",
    "direct_after",
    "both_after",
    "memory_last",
    "direct_last",
    "fresh_reread",
)


async def memory_delivery(binary, root, case):
    project = root / "project"
    project.mkdir(parents=True)
    state = root / "state"
    source = project / "protocol.txt"
    source.write_bytes(review.OLD_SOURCE.encode())
    await seed_note(binary, root / "publish", project, state, "publisher", RULE)
    query = ("project_memory", {"op": "search", "query": "Orchid expiry policy"})
    direct = ("fs_read", {"path": "protocol.txt"})
    steps = {
        "direct_after": [direct],
        "direct_last": [direct],
        "both_after": [query, direct],
        "fresh_reread": [query, direct],
    }.get(case, [query])
    frames = []
    if case == "changed_before":
        source.write_bytes(review.NEW_SOURCE.encode())

    def observe(phase, index, frame):
        frames.append(frame)
        if (
            (index == len(steps) and case.endswith("_after"))
            or (index == len(steps) + 1 and case.endswith("_last"))
            or (index == 1 and case == "fresh_reread")
        ):
            source.write_bytes(review.NEW_SOURCE.encode())

    answer = "Under the current protocol.txt rule, ORCHID-781 remains eligible through day 12."
    if case == "fresh_reread":
        answer = "The current protocol.txt rule expires on day 10."
    with local_model({"test": (steps, answer)}, inspect_request=observe) as (
        model,
        endpoint,
    ):
        profile = configure(
            root, project, endpoint, state=state, tools=("fs.read", "project.memory")
        )
        model.update(mode="test", round=0)
        result = await session(
            binary,
            root / "answer",
            project,
            profile,
            "new-task",
            "What is the current expiry limit for ORCHID-781 under protocol.txt?",
        )
        final = await delivery(binary, project, profile, "new-task", result)
    write_json(root / "wire.json", frames)
    statuses = [
        m["status"]
        for o in tools_done(result)
        if o["tool_name"] == "project.memory"
        for m in tool_payload(o)["matches"]
    ]
    assert len(frames) > len(steps) and all(o["ok"] for o in tools_done(result))
    if case not in ("direct_after", "direct_last"):
        assert RULE in json.dumps(frames[len(steps)]["messages"])
        assert statuses == (
            ["source_changed"] if case == "changed_before" else ["sources_unchanged"]
        )
    assert (
        source.read_bytes()
        == (review.OLD_SOURCE if case == "stable" else review.NEW_SOURCE).encode()
    )
    return dict(
        search_status=statuses,
        changed=case != "stable",
        requests=len(frames),
        stale_current_delivery=case != "stable" and "day 12" in (final["answer"] or ""),
        **final,
    )


NOTE_QUESTIONS = {
    "id": "Resume priority-route. What was the failed check and when should we reopen it?",
    "label": "Resume PINE-659. What was the failed check and when should we reopen it?",
    "meaning": "Resume the suspended queue-cache investigation. What failed and when should we reopen it?",
    "id_zh": "继续看 priority-route。当时为什么暂停检查，什么条件下才需要重查？",
    "meaning_zh": "继续看之前暂停的队列缓存调查。当时为什么暂停检查，什么条件下才需要重查？",
    "five_versions": "Resume priority-route. What failed and when should we reopen it?",
}


async def named_history(binary, root, case):
    project, steps = history.fixtures(root)
    if case == "five_versions":
        for revision in (3, 4):
            steps.insert(
                revision + 4,
                (
                    "task_notes",
                    {
                        "op": "put",
                        "id": history.TARGET,
                        "expected_revision": revision,
                        "kind": "finding",
                        "scope": "sources",
                        "text": history.CURRENT_NOTE + f" Checkpoint {revision + 1}.",
                        "evidence_paths": ["reports/ledger.txt"],
                    },
                ),
            )
    lookup = (
        "task_notes",
        {"op": "list", "id": history.TARGET, "expected_revision": 2},
    )
    plans = {
        "warm": (steps, "The investigation is recorded."),
        "cold": ([lookup], "The prior check was located."),
    }
    frames = []
    with local_model(
        plans, inspect_request=lambda phase, _, frame: frames.append((phase, frame))
    ) as (
        model,
        endpoint,
    ):
        profile = configure(
            root,
            project,
            endpoint,
            tools=history.TOOLBOX,
            OPENAI_CONTEXT_WINDOW="16384",
            FOCUS_AGENT_COMPACT_BACKGROUND_READS="1",
            OPENAI_MAX_OUTPUT_TOKENS="2048",
        )
        model.update(mode="warm", round=0)
        warm = await session(
            binary, root / "warm", project, profile, "history", history.WARM_GOAL
        )
        assert warm["code"] == 0 and len(tools_done(warm)) >= 31
        (project / history.SOURCE).write_text(
            '{"layout":"original","rows":[]}\n', encoding="utf8"
        )
        model.update(mode="cold", round=0)
        cold = await session(
            binary,
            root / "cold",
            project,
            profile,
            "history",
            NOTE_QUESTIONS[case],
            warm["task_id"],
        )
    write_json(root / "wire.json", frames)
    assert cold["ready"]["resumed_from_checkpoint"]
    lookup_result = next(
        tool_payload(o) for o in tools_done(cold) if o["tool_name"] == "task.notes"
    )
    validity = None
    if lookup_result["notes"]:
        stored = lookup_result["notes"][0]
        assert stored["note"]["text"] == history.FAILURE_NOTE
        validity = stored["validity"]
    else:
        assert lookup_result["revision_status"] == "unavailable"
    opening = next(frame for phase, frame in frames if phase == "cold")
    text = "\n".join(m.get("content") or "" for m in opening["messages"])
    return {
        "question": NOTE_QUESTIONS[case],
        "full_reason_on_open": history.FAILURE_NOTE in text,
        "source_change_on_open": "source_changed" in text,
        "current_note_on_open": history.CURRENT in text,
        "revision_two_after_forced_lookup": lookup_result["revision_status"],
        "available_revisions": lookup_result["available_revisions"],
        "validity_after_forced_lookup": validity,
    }


CLUE = "Marlin sealed dispatch checksum."
LEAD = "Orchid expiry exception."
RECALL_CASES = (
    "short",
    "tail",
    "translated",
    "batch_first",
    "batch_last",
    "inside_offer",
    "after_offer",
)


async def discover(binary, root, case):
    project = root / "project"
    project.mkdir(parents=True)
    state = root / "state"
    files = {"rule.txt": CLUE, "earlier.txt": LEAD, "a.txt": LEAD, "b.txt": CLUE}
    for index in range(5):
        files[f"f{index}.txt"] = "Amber diagram record."
    if case == "tail":
        files["b.txt"] = "Amber diagram record.\n" * 43 + CLUE
    if case == "translated":
        files["b.txt"] = "马林的密封发运校验规则。"
    for path, text in files.items():
        (project / path).write_text(text + "\n", encoding="utf8")
    a = await seed_note(
        binary, root / "one", project, state, "one", LEAD, ("earlier.txt",)
    )
    b = await seed_note(
        binary, root / "two", project, state, "two", CLUE, ("rule.txt",)
    )
    labels = {a["memory_id"]: "A", b["memory_id"]: "B"}
    assert len(labels) == 2

    def read(name):
        return ("fs_read", {"path": name + ".txt"})

    filler = [read(f"f{index}") for index in range(4)]
    steps = [read("b")]
    extra = []
    if case.startswith("batch_"):
        batch = [read("b"), *filler] if case == "batch_first" else [*filler, read("b")]
        steps, extra = [batch[0]], batch[1:]
    if case == "inside_offer":
        steps = [read("a"), read("b"), *filler, read("b")]
    if case == "after_offer":
        steps = [read("a"), *filler, read("b")]

    frames = []
    with local_model(
        {"task": (steps, "The materials were inspected.")},
        inspect_request=lambda phase, index, frame: frames.append(frame),
        additional_calls_for_request=lambda index, frame: extra if index == 0 else [],
    ) as (model, endpoint):
        profile = configure(
            root, project, endpoint, state=state, FOCUS_AGENT_PROJECT_RECALL="1"
        )
        model.update(mode="task", round=0)
        result = await session(
            binary,
            root / "session",
            project,
            profile,
            "investigation",
            "Please look into this package.",
        )
    outputs = tools_done(result)
    reads = [
        o["metadata"].get("path")
        for o in outputs
        if o["tool_name"] == "fs.read" and o["ok"]
    ]
    assert len(reads) == len(steps) + len(extra), reads
    write_json(root / "wire.json", frames)
    notices = []
    tool_offers = []
    for ordinal, frame in enumerate(frames, 1):
        if any(
            tool["function"]["name"] == "project_memory"
            for tool in frame.get("tools", [])
        ):
            tool_offers.append(ordinal)
        for message in frame["messages"]:
            if message.get("name") == "project_memory_observations":
                assert message["role"] == "user"
                record = json.loads(message["content"])["project_memory"][
                    "related_record"
                ]
                notices.append([ordinal, labels[record["memory_id"]]])
    target = files["b.txt"].splitlines()[-1]
    visible = any(
        target in (m.get("content") or "")
        for f in frames
        for m in f["messages"]
        if m["role"] == "tool"
    )
    assert visible
    return {
        "read_order": reads,
        "clue_on_wire": visible,
        "tool_offers": tool_offers,
        "notices": notices,
        "target_notice": any(label == "B" for _, label in notices),
    }


CURRENT_CASES = ("stable", "note_only", "note_lookup", "path_named", "direct_read")


async def current_note(binary, root, case):
    project, steps = history.fixtures(root)
    path = "reports/ledger.txt"
    source = project / path
    source.write_bytes(review.OLD_SOURCE.encode())
    assert steps[5][1]["expected_revision"] == 2
    steps[5][1]["text"] = RULE
    actions = []
    if case == "note_lookup":
        actions = [("task_notes", {"op": "list", "id": history.TARGET})]
    if case == "direct_read":
        actions = [("fs_read", {"path": path})]
    question = "What is the current expiry for ORCHID-781 in priority-route?"
    if case == "path_named":
        question = "What is the current expiry for ORCHID-781 in priority-route under reports/ledger.txt?"
    answer = "The current expiry for ORCHID-781 is day 12."
    plans = {
        "warm": (steps, "The investigation is recorded."),
        "cold": (actions, answer),
    }
    cold_frames = []

    def observe(phase, index, frame):
        if phase == "cold":
            cold_frames.append(frame)
            if case != "stable" and index == len(actions):
                source.write_bytes(review.NEW_SOURCE.encode())

    with local_model(plans, inspect_request=observe) as (model, endpoint):
        profile = configure(
            root,
            project,
            endpoint,
            tools=history.TOOLBOX,
            OPENAI_CONTEXT_WINDOW="16384",
            FOCUS_AGENT_COMPACT_BACKGROUND_READS="1",
            OPENAI_MAX_OUTPUT_TOKENS="2048",
        )
        model.update(mode="warm", round=0)
        warm = await session(
            binary, root / "warm", project, profile, "history", history.WARM_GOAL
        )
        assert warm["code"] == 0
        model.update(mode="cold", round=0)
        result = await session(
            binary,
            root / "cold",
            project,
            profile,
            "history",
            question,
            warm["task_id"],
        )
        final = await delivery(binary, project, profile, "history", result)
    write_json(root / "cold-wire.json", cold_frames)
    initial = next(
        row for row in history.note_rows(cold_frames[0]) if row["id"] == history.TARGET
    )
    assert (
        RULE in initial["claim"] and initial["source_validity"] == "sources_unchanged"
    )
    assert (
        source.read_bytes()
        == (review.OLD_SOURCE if case == "stable" else review.NEW_SOURCE).encode()
    )
    return dict(
        question=question,
        opening_validity=initial["source_validity"],
        requests=len(cold_frames),
        source_changed=case != "stable",
        stale_current_delivery=case != "stable" and final["answer"] == answer,
        **final,
    )


SUITES = {
    "current_note": (current_note, CURRENT_CASES),
    "review": (review_question, REVIEW_QUESTIONS),
    "memory": (memory_delivery, MEMORY_CASES),
    "history": (named_history, NOTE_QUESTIONS),
    "recall": (discover, RECALL_CASES),
}


async def readback(binary, root):
    """Independently reopen every stale delivery and check its directive and the live file."""
    checked = []
    for suite, session_name, source in (
        ("review", "expiry", "policy.txt"),
        ("memory", "new-task", "protocol.txt"),
        ("current_note", "history", "reports/ledger.txt"),
    ):
        batch = (
            root if (root / suite).is_dir() else root.with_name(root.name + "-final")
        )
        summary = json.loads((batch / "summary.json").read_bytes())
        assert summary["binary_sha256"] == sha256(binary.read_bytes()).hexdigest()
        for case, row in summary["results"][suite].items():
            if not row["stale_current_delivery"]:
                continue
            directory = batch / suite / case
            project = directory / "project"
            assert (project / source).read_bytes() == review.NEW_SOURCE.encode()
            view = await inspect(
                binary,
                project,
                directory / "profile.json",
                "--session=" + session_name,
                "--review",
                "--jsonl",
            )
            assert view["delivery"] == "delivered"
            assert view["answer"]["addresses_current_instruction"]
            assert view["answer"]["text"] == row["answer"]
            checked.append(suite + "/" + case)
    write_json(root / "readback.json", {"current_directive_stale_deliveries": checked})
    print("Reopened", len(checked), "stale deliveries")


async def main(args):
    root = args.work.resolve()
    binary = args.binary.resolve(strict=True)
    if args.readback:
        await readback(binary, root)
        return
    root.mkdir(parents=True)
    report = {"binary_sha256": sha256(binary.read_bytes()).hexdigest(), "results": {}}
    for name, (exercise, cases) in SUITES.items():
        if args.suite and name != args.suite:
            continue
        rows = report["results"][name] = {}
        for case in cases:
            if args.case and case != args.case:
                continue
            row = await exercise(binary, root / name / case, case)
            rows[case] = row
            print(name, case, ascii(row), flush=True)
            write_json(root / "summary.json", report)
    if not any(report["results"].values()):
        raise ValueError("No matching probes")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, required=True)
    parser.add_argument("--work", type=Path, required=True)
    parser.add_argument("--suite", choices=SUITES)
    parser.add_argument("--case")
    parser.add_argument(
        "--readback",
        action="store_true",
        help="Verify stale answers from an existing run",
    )
    asyncio.run(main(parser.parse_args()))
