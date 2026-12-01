"""Kill and reopen a named local-model session at three scenario-review boundaries."""

import argparse
import asyncio
from contextlib import contextmanager
from hashlib import file_digest, sha256
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
from threading import Event, Lock, Thread
from time import monotonic

from product_trial import clean_env, inspect, native_profile, write_json
from subagent_research_trial import SCENARIO_REVIEW_MARKER


SESSION = "scenario-review-crash"
TASK_GOAL = "Trace a bounded source scenario"
INSTRUCTION = """Trace `entry.py: value` and read the source before answering.

```json
{"one":[2]}
```

Return {"cases":[{"id":"scenario id","result":{},"sources":["path"]}]} as one JSON object."""
SOURCE = 'def value(x):\n    return {"value": x}\n'
PUBLIC = {"cases": [{"id": "one", "result": {"value": 2}, "sources": ["entry.py"]}]}
DRAFT = {"cases": [{"id": "one", "result": {"value": 983173}, "sources": ["entry.py"]}]}
WITNESS = {**PUBLIC, "review": {"one": {
    "input": [2], "branch": "SYNTHETIC_CRASH_PRIVATE_BRANCH_772",
    "lines": [["entry.py", 1, 2]], "steps": [["v", "copy", ["i:/0"], 2]], "fields": {"/value": "s:v"},
}}}
FAILPOINTS = {
    "scheduled": "scenario-review-after-scheduled",
    "settled": "scenario-review-after-accounted-response",
}
LIMIT = 30
USAGE = {"prompt_tokens": 101, "completion_tokens": 47}


class Fixture:
    def __init__(self, cut):
        self.cut = cut
        self.stage = "interrupted"
        self.requests = []
        self.first = Event()
        self.forwarded = Event()
        self.release_first = Event()
        self.release_forward = Event()
        self.lock = Lock()

    def respond(self, request):
        review = any(
            m["role"] == "user" and SCENARIO_REVIEW_MARKER in str(m.get("content", ""))
            for m in request["messages"]
        )
        with self.lock:
            stage = self.stage
            index = sum(row["stage"] == stage for row in self.requests)
            self.requests.append({"stage": stage, "index": index, "review": review, "body": request})
        reason = "stop"
        if stage == "interrupted" and index == 0:
            self.first.set()
            if not self.release_first.wait(LIMIT):
                raise TimeoutError("initial request was not released")
        if stage == "interrupted" and self.cut == "forwarded" and review:
            self.forwarded.set()
            if not self.release_forward.wait(LIMIT):
                raise TimeoutError("forwarded request was not terminated")
            return None
        if index == 0:
            delta = {"tool_calls": [{
                "index": 0, "id": f"{stage}-read", "type": "function",
                "function": {"name": "fs_read", "arguments": '{"path":"entry.py"}'},
            }]}
            reason = "tool_calls"
        else:
            delta = {"content": json.dumps(WITNESS if review else DRAFT)}
        return {"choices": [{"index": 0, "delta": delta, "finish_reason": reason}], "usage": USAGE}


@contextmanager
def local_chat_model(fixture):
    class Handler(BaseHTTPRequestHandler):
        def log_message(self, *_):
            pass

        def do_POST(self):
            if self.path != "/v1/chat/completions":
                self.send_error(404)
                return
            length = int(self.headers["Content-Length"])
            if not 0 < length <= 192 * 1024:
                self.send_error(413)
                return
            packet = fixture.respond(json.loads(self.rfile.read(length)))
            if packet is None:
                # The test already killed the caller. Send no response/usage
                # for that request, and close the loopback connection.
                self.close_connection = True
                return
            body = ("data: " + json.dumps(packet) + "\n\ndata: [DONE]\n\n").encode()
            self.send_response(200)
            self.send_header("Content-Type", "text/event-stream")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

    with ThreadingHTTPServer(("127.0.0.1", 0), Handler) as server:
        worker = Thread(target=server.serve_forever, daemon=True)
        worker.start()
        try:
            yield f"http://127.0.0.1:{server.server_port}/v1"
        finally:
            server.shutdown()
            worker.join()


class NamedSession:
    def __init__(self, process, output):
        self.process = process
        self.rows = asyncio.Queue()
        self.pump = asyncio.create_task(self.capture(output))

    async def capture(self, output):
        with output.open("w", encoding="utf8", newline="\n") as journal:
            try:
                async for line in self.process.stdout:
                    decoded = line.decode("utf8")
                    journal.write(decoded)
                    journal.flush()
                    self.rows.put_nowait(json.loads(decoded))
            finally:
                self.rows.put_nowait(None)

    async def until(self, predicate):
        deadline = monotonic() + LIMIT
        while True:
            row = await asyncio.wait_for(self.rows.get(), max(0, deadline - monotonic()))
            if row is None:
                raise RuntimeError(f"named session closed, exit {self.process.returncode}")
            if predicate(row):
                return row

    async def send(self, identity, op, **args):
        line = json.dumps({"id": identity, "command": {"op": op, **args}}).encode("utf8")
        self.process.stdin.write(line + b"\n")
        await asyncio.wait_for(self.process.stdin.drain(), LIMIT)

    async def reply(self, identity):
        return await self.until(lambda row: row.get("id") == identity and row["kind"] == "reply")

    async def shutdown(self):
        await self.send("shutdown", "shutdown")
        end = await self.until(lambda row: row["kind"] == "session_end")
        if not end["shutdown_ok"] or not end["checkpoint_ok"]:
            raise AssertionError(f"reopened session failed to stop cleanly: {end}")
        if await self.wait() != 0:
            raise AssertionError("reopened session returned a nonzero exit")

    async def wait(self):
        code = await asyncio.wait_for(self.process.wait(), LIMIT)
        await self.pump
        return code

    async def kill(self):
        if self.process.returncode is None:
            self.process.kill()
        return await self.wait()


async def launch(binary, settings, project, output, name, env, failpoint=None):
    variables = {**clean_env(), **env, "OPENAI_API_KEY": "local-crash-audit"}
    if failpoint:
        variables["FOCUS_AGENT_FAILPOINTS"] = failpoint
    with (output / f"{name}.stderr.txt").open("wb") as error:
        process = await asyncio.create_subprocess_exec(
            str(binary), f"--settings={settings}", f"--session={SESSION}", "--interactive-approvals",
            cwd=project, env=variables, stderr=error,
            stdin=asyncio.subprocess.PIPE, stdout=asyncio.subprocess.PIPE, limit=4 * 1024 * 1024,
        )
    return NamedSession(process, output / f"{name}.jsonl")


def read_trace(ready):
    path = Path(ready["state_dir"]) / "traces" / (ready["snapshot"]["run_id"] + ".jsonl")
    return [json.loads(line) for line in path.read_text(encoding="utf8").splitlines()]


def prove_cut(cut, trace, fixture, task, deadline):
    events = [record["event"] for record in trace]
    applied = [event for event in events if event["type"] == "user_message_accepted"
               and event.get("lifecycle") == "applied" and event.get("task_id") == task]
    if len(applied) != 1 or applied[0]["digest"] != sha256(INSTRUCTION.encode()).hexdigest():
        raise AssertionError("original instruction did not reach the durable Task")
    turn = applied[0]["turn_id"]
    scheduled = [e for e in events if e["type"] == "scenario_review_scheduled"]
    debited = [e for e in events if e["type"] == "autonomous_execution_reviewed"]
    review_dispatch = [e for e in events if e["type"] == "review_input_delivery" and e.get("scenario_review")]
    attempts = [e for e in events if e["type"] == "model_attempt"]
    accounted = {e["operation_id"] for e in events if e["type"] == "autonomous_dispatch_accounted"}
    if len(scheduled) != 1 or scheduled[0]["turn_id"] != turn:
        raise AssertionError("review schedule was not persisted for the intended turn")
    if any(e["type"] == "assistant_message" or
           (e["type"] == "runtime_commit_barrier" and e["kind"] == "turn") for e in events):
        raise AssertionError("an interrupted review already committed an answer")
    if any(e["attempt"]["turn_id"] != turn or e["attempt"]["task_id"] != task for e in attempts):
        raise AssertionError("attempt identity did not match the original Task and turn")
    requests = fixture.requests
    new_ops = {e["attempt"]["operation_id"] for e in attempts if e["state"]["kind"] == "admitted"}
    if len(new_ops) != len(requests) or len(requests) != (2 if cut == "scheduled" else 3):
        raise AssertionError("local forwards and physical operation identities do not match")
    if cut == "scheduled":
        if debited or review_dispatch or any(r["review"] for r in requests) or new_ops != accounted:
            raise AssertionError("schedule-only cut charged or forwarded a review")
        interrupted_op = None
    else:
        if len(debited) != 1 or len(review_dispatch) != 1 or not requests[-1]["review"]:
            raise AssertionError("the exact scenario review dispatch was not reached")
        interrupted_op = review_dispatch[0]["operation_id"]
        states = [e["state"] for e in attempts if e["attempt"]["operation_id"] == interrupted_op]
        if cut == "forwarded":
            if [state["kind"] for state in states] != ["admitted"] or interrupted_op in accounted:
                raise AssertionError("forwarded request must retain unknown usage")
        elif ([state["kind"] for state in states] != ["admitted", "settled"]
              or interrupted_op not in accounted
              or states[-1].get("usage", {}).get("input_tokens") != USAGE["prompt_tokens"]
              or states[-1].get("usage", {}).get("output_tokens") != USAGE["completion_tokens"]):
            raise AssertionError("settled cut lacks the known, accounted usage for its review")
    return {"task_id": task, "turn_id": turn, "deadline_ms": deadline, "review_operation": interrupted_op,
            "reviews_charged": len(debited), "physical_requests": len(requests), "known_bookings": len(accounted),
            "attempt_operation_ids": sorted(new_ops),
            "latest_admitted_operation": next(e["attempt"]["operation_id"] for e in reversed(attempts)
                                               if e["state"]["kind"] == "admitted")}


async def run_case(binary, output, cut):
    output.mkdir(parents=True, exist_ok=False)
    project = output / "project"
    project.mkdir()
    (project / "entry.py").write_bytes(SOURCE.encode())
    operator = output / "operator"
    operator.mkdir()
    env = {"LOCALAPPDATA" if os.name == "nt" else "HOME": str(operator)}
    fixture = Fixture(cut)
    with local_chat_model(fixture) as url:
        settings = native_profile(output, project, url, "local-model", extra_tools=("fs.read",))
        data = json.loads(settings.read_text(encoding="utf8"))
        data.update(max_decisions=16, final_reviews=2, timeout_secs=75, shell_enabled=False,
                    discover_project_recipes=False)
        write_json(settings, data)
        original = await launch(binary, settings, project, output, "interrupted", env, FAILPOINTS.get(cut))
        try:
            ready = await original.until(lambda row: row.get("kind") == "session_ready")
            await original.send("start", "start", goal=TASK_GOAL, instruction=INSTRUCTION)
            started = await original.reply("start")
            if not started.get("ok"):
                raise RuntimeError(f"could not start fixture: {started}")
            task = started["value"]["task_id"]
            if not await asyncio.to_thread(fixture.first.wait, LIMIT):
                raise AssertionError("initial local request did not arrive")
            await original.send("original-budget", "status")
            status = await original.reply("original-budget")
            deadline = status["value"]["autonomous_recovery"]["deadline_ms"]
            fixture.release_first.set()
            if cut == "forwarded":
                if not await asyncio.to_thread(fixture.forwarded.wait, LIMIT):
                    raise AssertionError("local upstream never received the review")
                if not await original.kill():
                    raise AssertionError("held request process did not terminate abnormally")
            elif await original.wait() != 9:
                raise AssertionError(f"crash failpoint {FAILPOINTS[cut]} was not reached")
        finally:
            fixture.release_first.set()
            fixture.release_forward.set()
            await original.kill()
        trace = read_trace(ready)
        write_json(output / "interrupted-trace.json", trace)
        before = prove_cut(cut, trace, fixture, task, deadline)
        write_json(output / "cut-proof.json", before)
        before_review = await inspect(binary, project, settings, f"--session={SESSION}", "--review", "--jsonl",
                                      process_env=env)
        write_json(output / "interrupted-review.json", before_review)
        if (before_review["task_id"] != task or before_review["instruction"] != INSTRUCTION
                or before_review["answer"] is not None):
            raise AssertionError("reopen inspection changed the original instruction or invented an answer")
        continuation = before_review["continuation"]
        checkpoint_budget = continuation["checkpoint_budget"]
        durable_budget = continuation["durable_budget"]
        phase = "usage_pending" if cut == "forwarded" else "usage_accounted"
        if (checkpoint_budget["used"] != 2 or checkpoint_budget["deadline_ms"] != deadline
                or durable_budget["coverage"] != "verified"
                or durable_budget["decisions_used"] != before["physical_requests"]
                or durable_budget["deadline_ms"] != deadline
                or durable_budget["operation_id"] != before["latest_admitted_operation"]
                or durable_budget["phase"] != phase):
            raise AssertionError(f"offline budget differs from its verified receipt: {continuation}")
        if cut == "forwarded" and (
            continuation["operator_action"] != "reconcile_usage" or continuation["command"] is not None
        ):
            raise AssertionError("offline review advised continuation while usage was unknown")
        fixture.stage = "reopened"
        reopened = await launch(binary, settings, project, output, "reopened", env)
        try:
            ready_after = await reopened.until(lambda row: row.get("kind") == "session_ready")
            recovery = ready_after["snapshot"]["autonomous_recovery"]
            if (not ready_after["resumed_from_checkpoint"] or ready_after["snapshot"]["focus_task_id"] != task
                    or recovery["deadline_ms"] != deadline or recovery["decision_limit"] != 16
                    or recovery["decisions_used"] != before["physical_requests"]):
                raise AssertionError(f"named session changed identity or refunded reserved budget: {recovery}")
            if recovery["operation_id"] != before["latest_admitted_operation"]:
                raise AssertionError("recovery lost the latest admitted operation")
            await reopened.send("observe-before-continue", "status")
            observed = await reopened.reply("observe-before-continue")
            if (not observed["ok"] or observed["value"]["focus_task_id"] != task
                    or observed["value"]["autonomous_recovery"] != recovery
                    or len(fixture.requests) != before["physical_requests"]):
                raise AssertionError("reopening changed the recovery facts or forwarded work before continue")
            await reopened.send("continue", "continue", task_id=task)
            reply = await reopened.reply("continue")
            write_json(output / "recovery-observed.json", {
                "recovery": recovery, "continue_reply": reply,
                "physical_requests_at_reply": len(fixture.requests),
            })
            if cut == "forwarded":
                if (reply["ok"] or recovery["phase"] != "usage_pending"
                        or len(fixture.requests) != before["physical_requests"]):
                    raise AssertionError("unknown usage failed to fence automatic continuation")
                await reopened.send("renew-budget", "renew_work_window", task_id=task,
                                    expected_deadline_ms=deadline)
                renewal = await reopened.reply("renew-budget")
                if renewal["ok"] or len(fixture.requests) != before["physical_requests"]:
                    raise AssertionError("renewal bypassed unconfirmed dispatch accounting")
                saved_budget = None
            else:
                if not reply["ok"] or reply["value"]["task_id"] != task or recovery["phase"] != "usage_accounted":
                    raise AssertionError(f"accounted outcome did not reopen: {reply}, {recovery}")
                await reopened.until(lambda row: row.get("event", {}).get("event", {}).get("type")
                                     == "runtime_commit_barrier" and row["event"]["event"]["kind"] == "turn")
                await reopened.send("checkpoint", "checkpoint")
                checkpoint = await reopened.reply("checkpoint")
                saved_budget = checkpoint["value"]["budget_observations"][0]["autonomous_budget"]
                if (saved_budget["decisions_used"] != len(fixture.requests)
                        or saved_budget["deadline_ms"] != deadline
                        or saved_budget["reviews_used"] != before["reviews_charged"] + 1):
                    raise AssertionError(f"resumed budget differs from actual operations: {saved_budget}")
            await reopened.shutdown()
        finally:
            await reopened.kill()
        resumed_trace = read_trace(ready_after)
        write_json(output / "reopened-trace.json", resumed_trace)
        after_review = await inspect(binary, project, settings, f"--session={SESSION}", "--review", "--jsonl",
                                     process_env=env)
        write_json(output / "reopened-review.json", after_review)
    write_json(output / "local-requests.json", fixture.requests)
    resumed_attempts = [row["event"] for row in resumed_trace if row["event"]["type"] == "model_attempt"]
    resumed_admits = [event["attempt"]["operation_id"] for event in resumed_attempts
                      if event["state"]["kind"] == "admitted"]
    resumed_requests = [request for request in fixture.requests if request["stage"] == "reopened"]
    if set(before["attempt_operation_ids"]) & set(resumed_admits):
        raise AssertionError("a pre-crash operation was replayed")
    if cut == "forwarded":
        if resumed_admits or resumed_requests or after_review["answer"] is not None:
            raise AssertionError("fenced recovery dispatched or committed output")
    else:
        if (after_review["delivery"] != "delivered" or after_review["task_id"] != task
                or after_review["instruction"] != INSTRUCTION
                or json.loads(after_review["answer"]["text"]) != PUBLIC):
            raise AssertionError("same Task did not deliver only the corrected public result")
        if (len(resumed_admits) != len(resumed_requests) or len(set(resumed_admits)) != len(resumed_admits)
                or sum(request["review"] for request in resumed_requests) != 1):
            raise AssertionError("resumed request and attempt accounting differs")
        for operation in resumed_admits:
            states = [event["state"] for event in resumed_attempts if event["attempt"]["operation_id"] == operation]
            if [state["kind"] for state in states] != ["admitted", "settled"]:
                raise AssertionError(f"resumed operation {operation} lacks exactly one settlement")
        for request in resumed_requests:
            if not any(m["role"] == "user" and '"one":[2]' in str(m.get("content", ""))
                       for m in request["body"]["messages"]):
                raise AssertionError("original scenario input was missing from a resumed request")
    if (project / "entry.py").read_bytes() != SOURCE.encode():
        raise AssertionError("read-only fixture source changed")
    report = {
        **before, "cut": cut, "reopened_phase": recovery["phase"],
        "reopened_decisions": recovery["decisions_used"], "new_atomically_admitted_operations": len(resumed_admits),
        "offline_checkpoint_decisions": checkpoint_budget["used"],
        "offline_durable_budget": durable_budget,
        "final_saved_budget": saved_budget, "reopened_delivery": after_review["delivery"],
    }
    write_json(output / "result.json", report)
    print(f"{cut}: {recovery['phase']}, {before['physical_requests']} interrupted + "
          f"{len(resumed_admits)} new local requests, {after_review['delivery']}", flush=True)
    return report


async def run(args):
    output = args.output.resolve()
    output.mkdir(parents=True, exist_ok=False)
    results = []
    failures = {}
    binary = args.binary.resolve(strict=True)
    with binary.open("rb") as reader:
        binary_digest = file_digest(reader, "sha256").hexdigest()
    for cut in args.case or ["scheduled", "forwarded", "settled"]:
        try:
            results.append(await run_case(binary, output / cut, cut))
        except (AssertionError, RuntimeError, KeyError, TimeoutError, OSError) as exc:
            failures[cut] = str(exc)
            print(f"{cut}: {exc}", flush=True)
    write_json(output / "summary.json", {
        "local_only": True, "binary_sha256": binary_digest, "results": results, "failures": failures,
    })
    return int(bool(failures))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, required=True)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--case", action="append", choices=["scheduled", "forwarded", "settled"])
    raise SystemExit(asyncio.run(run(parser.parse_args())))


if __name__ == "__main__":
    main()
