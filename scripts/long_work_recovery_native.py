"""Exercise exact-scope child handoff and work-window recovery through a named session."""
import argparse
import asyncio
from hashlib import file_digest
import json
import os
from pathlib import Path
import time
from uuid import uuid4

from product_trial import inspect, native_profile, native_turn, permits_paths, write_json
from scenario_review_crash import (
    DRAFT, FAILPOINTS, INSTRUCTION, PUBLIC, SESSION, SOURCE, TASK_GOAL, USAGE, WITNESS, launch, read_trace,
)
from scenario_review_native import local_chat_model
from smoke_project_session import local_model
from subagent_research_trial import CHILD_MARKER, HANDOFF_MARKER, SCENARIO_REVIEW_MARKER

ENTRY, RULES = "entry.py", "lib/rules.py"


def sha(path):
    with path.open("rb") as f:
        return file_digest(f, "sha256").hexdigest()


class Model:
    def __init__(self):
        self.stage = "initial"
        self.paths = [ENTRY, RULES]
        self.rows = []

    def respond(self, index, request):
        messages = request["messages"]
        child = any(m["role"] == "system" and CHILD_MARKER in str(m.get("content", "")) for m in messages)
        user = "\n".join(str(m.get("content", "")) for m in messages if m["role"] == "user")
        role = "child" if child else "parent"
        n = sum(row["stage"] == self.stage and row["role"] == role for row in self.rows)
        review = SCENARIO_REVIEW_MARKER in user
        row = {"stage": self.stage, "role": role, "review": review, "handoff": HANDOFF_MARKER in user,
               "original_report": "ORIGINAL_HANDOFF_READY" in user, "new_report": "NEW_HANDOFF_READY" in user,
               "saw_changed_rules": any(m["role"] == "tool" and "return 8" in str(m.get("content")) for m in messages)}
        action = None
        if child and n < len(self.paths):
            tools = {tool["function"]["name"] for tool in request["tools"]}
            action = ("research_read" if "research_read" in tools else "research.read",
                      {"path": self.paths[n], "start_line": 1, "line_count": 20})
            row["path"] = self.paths[n]
        elif child:
            tag = "ORIGINAL_HANDOFF_READY" if self.stage == "initial" else "NEW_HANDOFF_READY"
            content = f"{tag}. In {', '.join(self.paths)} see the source line 1. Recheck the user result."
        elif n == 0 and not review:
            action = ("fs_read", {"path": ENTRY})
        else:
            content = json.dumps(WITNESS if review else DRAFT)
        if action is None:
            delta = {"content": content}
        else:
            delta = {"tool_calls": [{
                "index": 0, "id": f"call-long-work-{index}", "type": "function",
                "function": {"name": action[0], "arguments": json.dumps(action[1])},
            }]}
        self.rows.append(row)
        return {"choices": [{"index": 0, "delta": delta,
                             "finish_reason": "stop" if action is None else "tool_calls"}], "usage": USAGE}


async def start_then_interrupt(binary, settings, project, output, env):
    process = await launch(binary, settings, project, output, "interrupted", env, FAILPOINTS["settled"])
    try:
        ready = await process.until(lambda row: row["kind"] == "session_ready")
        await process.send("start", "start", goal=TASK_GOAL, instruction=INSTRUCTION)
        reply = await process.reply("start")
        assert reply["ok"] and await process.wait() == 9, reply
    finally:
        await process.kill()
    return ready, reply["value"]["task_id"]


async def continue_and_close(binary, settings, project, output, env, task, name="continued", renew_from=None):
    process = await launch(binary, settings, project, output, name, env)
    try:
        ready = await process.until(lambda row: row["kind"] == "session_ready")
        assert ready["resumed_from_checkpoint"] and ready["snapshot"]["focus_task_id"] == task
        recovery = ready["snapshot"]["autonomous_recovery"]
        if renew_from is not None:
            await process.send("retry-renewal", "renew_work_window", task_id=task, expected_deadline_ms=renew_from)
            reply = await process.reply("retry-renewal")
            assert reply["ok"] and reply["value"] == recovery, reply
        await process.send("continue", "continue", task_id=task)
        reply = await process.reply("continue")
        assert reply["ok"] and reply["value"]["task_id"] == task, reply
        await process.until(lambda row: (row.get("event", {}).get("event", {}).get("type") == "runtime_commit_barrier"
                                         and row["event"]["event"]["kind"] == "turn"))
        await process.shutdown()
    finally:
        await process.kill()
    return ready


def attempt_operations(ready):
    events = [row["event"] for row in read_trace(ready)]
    paid = [e["attempt"]["operation_id"] for e in events if e["type"] == "model_attempt"
            and e["state"]["kind"] == "admitted"]
    reported = [e["attempt"]["operation_id"] for e in events if e["type"] == "model_attempt"
                and e["state"]["kind"] == "settled"]
    accounted = {e["operation_id"] for e in events if e["type"] == "autonomous_dispatch_accounted"}
    assert paid == reported and set(paid) <= accounted, (paid, reported, accounted)
    return set(paid)


async def issue_renewal_then_kill(binary, settings, project, output, env, task, deadline):
    process = await launch(binary, settings, project, output, "renewal", env, "autonomous-window-after-persist")
    try:
        ready = await process.until(lambda row: row["kind"] == "session_ready")
        budget = ready["snapshot"]["autonomous_recovery"]
        assert budget["phase"] == "usage_accounted" and budget["deadline_ms"] == deadline
        for expected_task, expected_deadline in ((str(uuid4()), deadline), (task, deadline - 1)):
            await process.send("reject", "renew_work_window", task_id=expected_task, expected_deadline_ms=expected_deadline)
            assert not (await process.reply("reject"))["ok"]
        await process.send("renew", "renew_work_window", task_id=task, expected_deadline_ms=deadline)
        assert await process.wait() == 9
    finally:
        await process.kill()
    trace = [row["event"] for row in read_trace(ready)]
    assert not any(row["type"] == "model_attempt" for row in trace)
    events = [row for row in trace if row["type"] == "autonomous_work_window_authorized"]
    assert len(events) == 1 and events[0]["previous_deadline_ms"] == deadline
    return events[0]


async def run_case(binary, output, case, mode):
    directory = output / case
    project = directory / "project"
    (project / "lib").mkdir(parents=True, exist_ok=False)
    (project / ENTRY).write_bytes(SOURCE.encode())
    (project / RULES).write_bytes(b"def record_id():\n    return 7\n")
    (directory / "operator").mkdir()
    env = {"LOCALAPPDATA" if os.name == "nt" else "HOME": str(directory / "operator")}
    if mode:
        env.update(FOCUS_AGENT_RESEARCH_MODE=mode, FOCUS_AGENT_RESEARCH_PATHS=json.dumps([ENTRY, RULES]))
    model = Model()
    window = 8 if case == "renew" else 180
    with local_chat_model(model.respond) as endpoint:
        settings = native_profile(directory, project, endpoint, "local-model", extra_tools=("fs.read",))
        config = json.loads(settings.read_bytes())
        config.update(max_decisions=30, final_reviews=4, timeout_secs=window, shell_enabled=False,
                      discover_project_recipes=False)
        write_json(settings, config)
        initial, task = await start_then_interrupt(binary, settings, project, directory, env)
        before = await inspect(binary, project, settings, f"--session={SESSION}", "--review", "--jsonl", process_env=env)
        assert before["task_id"] == task
        old = before["continuation"]["durable_budget"]
        original_ops = attempt_operations(initial)
        assert len(original_ops) == old["decisions_used"] == len(model.rows)
        children_before = sum(row["role"] == "child" for row in model.rows)
        assert children_before == (3 if mode else 0)
        if mode:
            assert any(row["handoff"] and row["original_report"] for row in model.rows)
        if case == "changed":
            (project / RULES).write_bytes(b"def record_id():\n    return 8\n")
        if case == "scope":
            model.paths = [ENTRY]
            env["FOCUS_AGENT_RESEARCH_PATHS"] = json.dumps(model.paths)
        renewed = None
        if case == "renew":
            await asyncio.sleep(max(0, old["deadline_ms"] / 1000 - time.time() + 0.1))
            expired = await inspect(binary, project, settings, f"--session={SESSION}", "--review", "--jsonl", process_env=env)
            assert expired["continuation"]["reason"] == "deadline_expired"
            renewed = await issue_renewal_then_kill(binary, settings, project, directory, env, task, old["deadline_ms"])
            assert len(original_ops) == len(model.rows)
        model.stage = "continuation"
        ready = await continue_and_close(binary, settings, project, directory, env, task,
                                         renew_from=old["deadline_ms"] if renewed else None)
        after = await inspect(binary, project, settings, f"--session={SESSION}", "--review", "--jsonl", process_env=env)
        later_ops = attempt_operations(ready)
        final_budget = after["continuation"]["durable_budget"]
    restored = ready["snapshot"]["autonomous_recovery"]
    assert restored["decisions_used"] == old["decisions_used"] and restored["decision_limit"] == old["decision_limit"]
    assert restored["operation_id"] == old["operation_id"] and restored["owner_run_id"] == old["owner_run_id"]
    assert restored["deadline_ms"] == (renewed or old)["deadline_ms"]
    assert not original_ops & later_ops
    assert len(original_ops) + len(later_ops) == len(model.rows) == final_budget["decisions_used"]
    assert after["delivery"] == "delivered" and json.loads(after["answer"]["text"]) == PUBLIC
    later = [row for row in model.rows if row["stage"] == "continuation"]
    children = [row for row in later if row["role"] == "child"]
    parent = [row for row in later if row["role"] == "parent"]
    if case in ("changed", "scope"):
        assert len(children) == len(model.paths) + 1, later
        assert [row.get("path") for row in children[:-1]] == model.paths
        assert all(row["new_report"] and not row["original_report"] for row in parent)
        if case == "changed":
            assert children[-1]["saw_changed_rules"]
    elif mode:
        assert not children and all(row["original_report"] for row in parent), later
    else:
        assert not children
    result = {"case": case, "task": task, "binary_sha256": sha(binary), "original_budget": old, "renewed": renewed,
              "restored_budget": restored, "final_budget": final_budget,
              "child_before": children_before, "child_after": len(children), "parent_after": len(parent),
              "original_operations": sorted(original_ops), "new_operations": sorted(later_ops), "requests": model.rows}
    write_json(directory / "result.json", result)
    print(f"{case}: {children_before} child initially, {len(children)} child and {len(parent)} parent after restore",
          flush=True)
    return result


async def effect_after_reads(binary, output):
    directory = output / "effect"
    project = directory / "project"
    project.mkdir(parents=True)
    (project / ENTRY).write_text("current revision\n", encoding="utf8")
    (directory / "operator").mkdir()
    for name in ("first", "resumed"):
        (directory / name).mkdir()
    goal = "Read entry.py, then write the receipt in output.txt and report."
    source = "prepared and applied once\n"
    plan = [("fs_read", {"path": ENTRY})] * 7
    plan.append(("fs_write", {"path": "output.txt", "content": source}))
    plans = {"repair": (plan, "First process."), "resume": (
        [("fs_read", {"path": "output.txt"})], "Verified the existing output.")
    }
    env = {"LOCALAPPDATA" if os.name == "nt" else "HOME": str(directory / "operator")}
    with local_model(plans) as (model, endpoint):
        settings = native_profile(directory, project, endpoint, "local-model",
                                  extra_tools=("fs.read", "fs.write"))
        config = json.loads(settings.read_bytes())
        config.update(max_decisions=20, timeout_secs=120, final_reviews=2, shell_enabled=False)
        write_json(settings, config)
        first = await native_turn(binary, directory / "first", project, settings, "local-effect",
                                  SESSION, goal, permits_paths({"output.txt"}, set()),
                                  process_env={**env, "FOCUS_AGENT_FAILPOINTS": "effect-applied-before-ack"})
        task = first["task_id"]
        assert first["code"] == 9 and task and model["calls"] == 8, first["code"]
        assert (project / "output.txt").read_bytes() == source.encode()
        before = await inspect(binary, project, settings, f"--session={SESSION}", "--review", "--jsonl", process_env=env)
        old = before["continuation"]["durable_budget"]
        assert old["coverage"] == "verified" and old["decisions_used"] == 8, before["continuation"]
        model.update(mode="resume", round=0)
        retry = await native_turn(binary, directory / "resumed", project, settings, "local-effect",
                                  SESSION, goal, permits_paths(set(), set()),
                                  expected_task=task, continued=True, process_env=env)
        assert retry["code"] == 0 and retry["task_id"] == task, retry["code"]
        assert retry["ready"]["snapshot"]["autonomous_recovery"]["decisions_used"] == 8
        final = await inspect(binary, project, settings, f"--session={SESSION}", "--review", "--jsonl", process_env=env)
        assert final["task_id"] == task and (project / "output.txt").read_bytes() == source.encode()
        assert final["delivery"] == "delivered" and not retry["approvals"]
    result = {"case": "effect", "task": task, "old_budget": old, "final": final,
              "local_requests": model["calls"], "binary_sha256": sha(binary)}
    write_json(directory / "result.json", result)
    print("effect: eight settled requests recovered, original write read without replay", flush=True)
    return result


async def main(args):
    args.output.mkdir(parents=True, exist_ok=False)
    cases = [("sequential", "sequential"), ("dynamic", "dynamic"), ("changed", "sequential"),
             ("scope", "sequential"), ("renew", None)]
    if args.case:
        cases = [(case, mode) for case, mode in cases if case in args.case]
    results = [await run_case(args.binary.resolve(strict=True), args.output.resolve(), case, mode)
               for case, mode in cases]
    if not args.case or "effect" in args.case:
        results.append(await effect_after_reads(args.binary.resolve(strict=True), args.output.resolve()))
    write_json(args.output / "summary.json", {row["case"]: row for row in results})


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--binary", type=Path, required=True)
    p.add_argument("--output", type=Path, required=True)
    p.add_argument("--case", action="append", choices=["sequential", "dynamic", "changed", "scope", "renew", "effect"])
    asyncio.run(main(p.parse_args()))
