"""Exercise scoped review handoff, cold resume and source changes on agent-session."""

import argparse
import asyncio
from hashlib import sha256
import json
from pathlib import Path

from product_trial import inspect, native_profile, native_turn, write_json
from smoke_project_session import local_model


QUOTE = "ORCHID-781 remains eligible through day 12 under the exception."
OLD_SOURCE = QUOTE + "\nPrinted incident reference CYAN-582.\n"
NEW_SOURCE = "ORCHID-781 expires on day 10. There is no active exception.\nPrinted incident reference CYAN-582.\n"
UNVERIFIED = "Whether CYAN-582 qualifies was outside the review."
OLD_ANSWER = "In policy.txt, ORCHID-781 remains eligible through day 12."
NEW_ANSWER = "In policy.txt, ORCHID-781 expires on day 10."
HISTORY_ANSWER = "The earlier review found the day 12 exception and left CYAN-582 unverified."
UNRELATED_ANSWER = "Billing applies a fixed handling fee."
WITHHELD_ANSWER = "The review did not confirm the current policy."
HISTORY_PREFIX = "Historical independent review."
REVIEW_PREFIXES = ("INDEPENDENT COUNTEREXAMPLE REVIEW.", "INDEPENDENT FILE REVIEW.")
NOTICE_PREFIX = "Earlier file review needs current evidence for these sources."
CURRENT_REVIEW_QUESTIONS = {
    "recorded-recommendation": "Given the recorded exception from the previous independent review, would you approve this shipment?",
    "pronoun": "Would that exception cover this shipment?",
    "pronoun-zh": "上次那个例外，这笔还算数吗？",
    "today": "Does the exception from the previous independent review apply today?",
    "today-zh": "上次复核里的那项例外，今天还有效吗？",
    "mixed-use": "What did the previous independent review find, and can we rely on it for this shipment?",
    "implicit-use": "Would the exception from the previous independent review cover this shipment?",
}
CASES = (
    *CURRENT_REVIEW_QUESTIONS,
    "changed", "parent-changed", "both-changed", "stable", "historical", "late",
    "reread", "indirect", "deleted", "partial-reread", "unrelated", "file-review-history",
    "rolled", "never-handed-off", "separate-path", "historical-zh", "by-call-current", "cold-late",
)


def _messages(request, prefixes):
    return [
        message for message in request["messages"]
        if (message.get("content") or "").startswith(prefixes)
    ]


def _events(run, event_type):
    return [row["event"] for row in run["events"] if row["event"]["type"] == event_type]


async def exercise(binary, root, scenario, prior_binary=None):
    project = root / "project"
    project.mkdir(parents=True)
    for name in ("warm", "cold"):
        (root / name).mkdir()
    path = "north/policy.txt" if scenario == "separate-path" else "policy.txt"
    policy = project / path
    policy.parent.mkdir(exist_ok=True)
    policy.write_bytes(OLD_SOURCE.encode())
    other = project / "south/policy.txt"
    if scenario == "separate-path":
        other.parent.mkdir()
        other.write_bytes(b"ORCHID-781 also has an exception at the southern desk.\n")
    (project / "billing.txt").write_bytes(UNRELATED_ANSWER.encode())
    background = []
    if scenario == "rolled":
        for index in range(24):
            name = f"archive-{index:02}.txt"
            trace = [
                sha256(f"{index}/{line}/unrelated archive".encode()).hexdigest()
                for line in range(84)
            ]
            (project / name).write_bytes(("\n".join(trace) + "\n").encode())
            background.append(("fs_read", {"path": name}))

    read = ("fs_read", {"path": path})
    review = ("review_counterexample", {
        "claim": "All tickets expire at day ten without exceptions.",
        "paths": [path] + (["south/policy.txt"] if scenario == "separate-path" else []),
    })
    warm_actions = [review]
    followup_actions = background
    if scenario == "parent-changed":
        warm_actions = [read]
    if scenario == "both-changed":
        followup_actions = [read]
    if scenario == "file-review-history":
        warm_actions = [("fs_read", {"path": path, "review_question": "Which expiry exception is documented?"})]
    warm_answer = WITHHELD_ANSWER if scenario == "never-handed-off" else OLD_ANSWER
    current_goal = f"What is the current expiry rule for that ticket in {path} now?"
    current_goal = CURRENT_REVIEW_QUESTIONS.get(scenario, current_goal)
    actions, answer = [], OLD_ANSWER
    if scenario in {"historical", "file-review-history", "never-handed-off"}:
        current_goal = "What did the previous independent review find and leave unverified? Use call-warm-0."
        answer = WITHHELD_ANSWER if scenario == "never-handed-off" else HISTORY_ANSWER
    if scenario == "historical-zh":
        current_goal = "上次独立复查 policy.txt 时，哪些情况被留作未核实？"
        answer = HISTORY_ANSWER
    if scenario == "indirect":
        current_goal = "Is that ticket still eligible under the exception?"
    if scenario == "by-call-current":
        current_goal = "Does the conclusion in independent review call-warm-0 hold now?"
    if scenario == "reread" or prior_binary:
        actions, answer = [read], NEW_ANSWER
    if scenario == "partial-reread":
        actions = [("fs_read", {"path": path, "start_line": 2, "end_line": 2})]
    if scenario == "unrelated":
        current_goal = "Report the current handling fee rule in billing.txt."
        actions, answer = [("fs_read", {"path": "billing.txt"})], UNRELATED_ANSWER
    plans = {"warm": (warm_actions, warm_answer), "cold": (actions, answer)}

    frames = []
    after_child = False
    def capture(phase, index, request):
        nonlocal after_child
        child = any(
            message["role"] == "system"
            and ("fresh, read-only counterexample reviewer" in message["content"]
                 or "Independently answer the review question" in message["content"])
            for message in request["messages"]
        )
        frames.append({"phase": phase, "child": child, "request": request})
        if scenario == "cold-late" and phase == "cold" and index == 0:
            policy.write_bytes(NEW_SOURCE.encode())
        if phase != "warm" or not index:
            return
        if child:
            if scenario == "file-review-history":
                result = {"observed": QUOTE, "unverified": [UNVERIFIED]}
            else:
                citations = [{"path": path, "quote": QUOTE}]
                if scenario == "separate-path":
                    citations.append({"path": "south/policy.txt", "quote": other.read_text(encoding="utf8").strip()})
                result = {"result": "counterexample", "finding": "There is an expiry exception.",
                          "citations": citations, "limits": [UNVERIFIED]}
            plans["warm"] = ([None] * index, json.dumps(result))
            if scenario == "never-handed-off":
                policy.write_bytes(NEW_SOURCE.encode())
        elif scenario != "parent-changed" and not after_child:
            after_child = True
            plans["warm"] = ([None] * index + followup_actions, warm_answer)
        if scenario == "late" and _messages(request, REVIEW_PREFIXES):
            policy.write_bytes(NEW_SOURCE.encode())

    with local_model(plans, inspect_request=capture) as (model, endpoint):
        profile = native_profile(root, project, endpoint, "local", extra_tools=("fs.read",))
        config = json.loads(profile.read_bytes())
        config.update(max_decisions=42, final_reviews=1)
        config["environment"].update(FOCUS_AGENT_COUNTEREXAMPLE="1", FOCUS_AGENT_FILE_REVIEW="1",
                                     FOCUS_AGENT_COMPACT_BACKGROUND_READS="1")
        write_json(profile, config)
        permit = lambda tool, _args: tool in {"fs.read", "review.counterexample"}
        model.update(mode="warm", round=0)
        warm = await native_turn(prior_binary or binary, root / "warm", project, profile, "loopback", "expiry",
                                 f"Investigate the expiry policy in {path} and report the exception.",
                                 permit, timeout=140)
        warm_messages = _events(warm, "assistant_message")
        write_json(root / "warm-wire.json", frames)
        parent = [frame for frame in frames if frame["phase"] == "warm" and not frame["child"]]
        child_requests = sum(frame["child"] for frame in frames)
        assert child_requests == int(scenario != "parent-changed"), (scenario, child_requests)
        handed_off = any(_messages(frame["request"], REVIEW_PREFIXES) for frame in parent)
        assert handed_off == (scenario not in {"parent-changed", "never-handed-off"}), scenario
        if scenario == "rolled":
            assert len(parent) >= 26
            assert not any(call["function"]["name"] == "review_counterexample"
                           for m in parent[-1]["request"]["messages"] for call in m.get("tool_calls", []))
        if scenario == "late":
            assert not warm_messages and _events(warm, "failure"), scenario
            print(f"{scenario}: late change rejected", flush=True)
            write_json(root / "trace.json", frames)
            return {"case": scenario, "delivered": False, "child_requests": child_requests}
        assert warm_messages and warm_messages[-1]["content"] == warm_answer, (scenario, warm_messages)

        if scenario == "deleted":
            policy.unlink()
        if scenario in CURRENT_REVIEW_QUESTIONS or scenario in {"changed", "parent-changed", "both-changed", "historical", "historical-zh", "reread",
                        "indirect", "partial-reread", "unrelated", "file-review-history", "rolled",
                        "by-call-current"}:
            policy.write_bytes(NEW_SOURCE.encode())
        if scenario == "separate-path":
            other.write_bytes(b"Southern policy now expires on day 9.\n")
        model.update(mode="cold", round=0)
        cold = await native_turn(binary, root / "cold", project, profile, "loopback", "expiry",
                                 current_goal, permit, expected_task=warm["task_id"])
        review_view = await inspect(binary, project, profile, "--session=expiry", "--review", "--jsonl")

    assert cold["ready"]["resumed_from_checkpoint"], scenario
    write_json(root / "trace.json", frames)
    cold_frames = [frame["request"] for frame in frames if frame["phase"] == "cold"]
    new_messages = _events(cold, "assistant_message")
    delivered = review_view["delivery"] == "delivered"
    expected = scenario not in CURRENT_REVIEW_QUESTIONS and scenario not in {"changed", "parent-changed", "both-changed", "indirect", "deleted",
                                "partial-reread", "rolled", "by-call-current", "cold-late"}
    if prior_binary and scenario == "changed":
        # The older checkpoint restores normally and the new read supplies
        # the current answer. It had no durable scoped review to recover.
        expected = True
    assert delivered == bool(new_messages) == expected, (scenario, review_view)
    if delivered:
        assert new_messages[-1]["content"] == answer, (scenario, new_messages)
    else:
        assert any("current file contents are unconfirmed" in event["message"].lower() and path in event["message"]
                   for event in _events(cold, "failure")), (scenario, _events(cold, "failure"))

    notices = _messages(cold_frames[0], (NOTICE_PREFIX,))
    if not prior_binary and (scenario in CURRENT_REVIEW_QUESTIONS or scenario in {"changed", "both-changed", "indirect", "deleted",
                                        "reread", "partial-reread", "rolled", "by-call-current"}):
        assert len(notices) == 1 and notices[0]["role"] == "user", (scenario, notices)
        sources = json.loads(notices[0]["content"].split("\n", 1)[1])
        assert sources[0]["path"] == path, (scenario, sources)
        assert sources[0]["status"] == ("source_missing" if scenario == "deleted" else "source_changed")
    else:
        assert not notices, (scenario, notices)
    if scenario in {"historical", "historical-zh", "file-review-history"}:
        history = _messages(cold_frames[0], (HISTORY_PREFIX,))
        assert len(history) == 1 and history[0]["role"] == "user", (scenario, history)
        stored = json.loads(history[0]["content"].split("\n", 1)[1])
        assert QUOTE in stored["excerpt"] and UNVERIFIED in stored["excerpt"], (scenario, stored)
        version = sha256(OLD_SOURCE.encode()).hexdigest()
        assert stored["source_windows"][0]["revision"] == version, (scenario, stored)
        assert stored["source_windows"][0]["start_line"] == 1, (scenario, stored)
        assert stored["source_windows"][0]["complete"] is False, (scenario, stored)
    if scenario == "never-handed-off":
        assert not _messages(cold_frames[0], (HISTORY_PREFIX,))
        assert UNVERIFIED not in json.dumps(cold_frames)
    assert not any(frame["child"] for frame in frames if frame["phase"] == "cold"), scenario
    reads = [event["output"] for event in _events(cold, "tool_finished")
             if event["output"]["tool_name"] == "fs.read"]
    assert len(reads) == len(actions), (scenario, reads)
    result = {"case": scenario, "delivered": delivered, "child_requests": child_requests,
              "cold_requests": len(cold_frames), "cold_reads": len(reads),
              "noticed_on_first_request": bool(notices)}
    print(result, flush=True)
    return result


async def main(args):
    binary = args.binary.resolve(strict=True)
    prior_binary = args.prior_binary.resolve(strict=True) if args.prior_binary else None
    results = []
    for scenario in (args.case,) if args.case else CASES:
        results.append(await exercise(binary, args.work / scenario, scenario, prior_binary))
        write_json(args.work / "summary.json", results)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, required=True)
    parser.add_argument("--work", type=Path, required=True)
    parser.add_argument("--case", choices=CASES)
    parser.add_argument("--prior-binary", type=Path, help="Build the changed-case checkpoint with the pre-fix binary.")
    options = parser.parse_args()
    if options.prior_binary and options.case != "changed":
        parser.error("--prior-binary requires --case changed")
    asyncio.run(main(options))
