"""Offline CLI and public Host regressions for scenario review delivery."""
from __future__ import annotations

import argparse
import asyncio
from contextlib import ExitStack, contextmanager
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import queue
import socket
import subprocess
from tempfile import TemporaryDirectory
from threading import Thread
import time
import uuid

from package_endurance_v4.live_host import exchange, read_frame, request
from product_trial import clean_env, inspect, native_profile, native_turn, write_json
from scenario_review_native import SCENARIO_REVIEW_MARKER, local_chat_model

MARKER = "SYNTHETIC_INTERNAL_REVIEW_ONLY_731"
GOAL = ('Trace `entry.py: value` for the following input. Read source directly.\n'
        '```json\n{"one":[2]}\n```\n'
        'Return {"cases":[{"id":"scenario id","result":{},"sources":["path"]}]} as one JSON object.')
PUBLIC = {"cases": [{"id": "one", "result": {"value": 2}, "sources": ["entry.py"]}]}
ORDINARY_ANSWER = '{\n  "review" : "approved for release",\n  "cases" : ["north", "south"]\n}'
ORDINARY_GOAL = f"Return this ordinary business object exactly, including its keys.\n{ORDINARY_ANSWER}"
CASE_CHANNELS = {
    "confirmed": ("host",),
    "tool-confirmed": ("cli",),
    "malformed-review": ("cli",),
    "no-public-draft": ("cli",),
    "malformed-tool": ("host", "cli"),
    "needs-input-envelope": ("host", "cli"),
    "blocked-envelope": ("host", "cli"),
    "early-needs-input-envelope": ("host", "cli"),
    "ordinary-business-json": ("host", "cli"),
}
NEEDS_USER_INPUT = {"kind": "needs_user_input", "reason": "Please confirm the requested business scope."}
TERMINAL_SUBMISSIONS = {
    "needs-input-envelope": NEEDS_USER_INPUT,
    "early-needs-input-envelope": NEEDS_USER_INPUT,
    "blocked-envelope": {
        "kind": "blocked",
        "blocker": "external_dependency",
        "reason": "Missing fixture.",
        "evidence_call_ids": ["missing-fixture"],
    },
}
TOOL_REVIEW_CASES = {"tool-confirmed", "malformed-tool", *TERMINAL_SUBMISSIONS}


def tool_call(name, call_id, arguments):
    return {"tool_calls": [{"index": 0, "id": call_id, "type": "function",
                            "function": {"name": name, "arguments": json.dumps(arguments)}}]}


def reviewed_answer():
    trace = {"one": {"input": [2], "branch": MARKER, "lines": [["entry.py", 1, 2]],
                     "steps": [["v", "copy", ["i:/0"], 2]], "fields": {"/value": "s:v"}}}
    return json.dumps({**PUBLIC, "review": trace})


def responder(case, hosted=False):
    state = {"active": not hosted, "calls": 0, "private_replies": 0, "missing_read": False}

    def reply(_, body):
        reviewed = any(SCENARIO_REVIEW_MARKER in str(message.get("content", ""))
                       for message in body["messages"] if message["role"] == "user")
        stop = "stop"
        if not state["active"]:
            delta = {"content": "Bootstrap checkpoint."}
        else:
            state["calls"] += 1
            if case == "ordinary-business-json":
                delta = {"content": ORDINARY_ANSWER}
            elif state["calls"] == 1:
                delta = tool_call("fs_read", "audit-read", {"path": "entry.py"})
                stop = "tool_calls"
            elif reviewed and case == "blocked-envelope" and not state["missing_read"]:
                state["missing_read"] = True
                delta = tool_call("fs_read", "missing-fixture", {"path": "missing-fixture.txt"})
                stop = "tool_calls"
            elif case in TOOL_REVIEW_CASES and (reviewed or case == "early-needs-input-envelope"):
                answer = reviewed_answer()
                if case == "malformed-tool":
                    answer = answer[:-1]
                disposition = TERMINAL_SUBMISSIONS.get(case, {
                    "kind": "ready_for_review", "reason": "Reviewed the source.",
                })
                arguments = {"base_anchor_revision": 0, "final_answer": answer,
                             "execution_disposition": disposition}
                delta = tool_call("task_manage", f"audit-submit-{state['calls']}", arguments)
                stop = "tool_calls"
            elif reviewed and case == "confirmed":
                delta = {"content": reviewed_answer()}
            elif reviewed or case == "no-public-draft":
                delta = {"content": json.dumps({"cases": {"pending": True}, "review": {"branch": MARKER}})}
            else:
                delta = {"content": json.dumps(PUBLIC)}
        state["private_replies"] += MARKER in json.dumps(delta)
        return {"choices": [{"index": 0, "delta": delta, "finish_reason": stop}],
                "usage": {"prompt_tokens": 100, "completion_tokens": 42}}

    return reply, state


@contextmanager
def local_responses_model(reply):
    class Handler(BaseHTTPRequestHandler):
        def log_message(self, *_):
            pass

        def do_POST(self):
            if self.path != "/v1/responses":
                self.send_error(404)
                return
            request_body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
            packet = reply(0, {"messages": [{"role": "user", "content": request_body["input"]}]})
            delta = packet["choices"][0]["delta"]
            if "tool_calls" in delta:
                call = delta["tool_calls"][0]
                first = {"type": "response.output_item.done", "output_index": 0,
                         "item": {"type": "function_call", "call_id": call["id"], **call["function"]}}
            else:
                first = {"type": "response.output_text.delta", "output_index": 0, "delta": delta["content"]}
            final = {"type": "response.completed", "response": {"usage": {
                "input_tokens": packet["usage"]["prompt_tokens"],
                "output_tokens": packet["usage"]["completion_tokens"]}}}
            payload = "".join(f"event: {row['type']}\ndata: {json.dumps(row)}\n\n"
                              for row in (first, final)).encode()
            self.send_response(200)
            self.send_header("Content-Type", "text/event-stream")
            self.send_header("Content-Length", str(len(payload)))
            self.end_headers()
            self.wfile.write(payload)

    with ThreadingHTTPServer(("127.0.0.1", 0), Handler) as server:
        worker = Thread(target=server.serve_forever, daemon=True)
        worker.start()
        try:
            yield f"http://127.0.0.1:{server.server_port}/v1"
        finally:
            server.shutdown()
            worker.join()


def prepare(directory, url, protocol):
    directory.mkdir(parents=True)
    project = directory / "project"
    project.mkdir()
    (project / "entry.py").write_text('def value(x):\n    return {"value": x}\n', encoding="utf8")
    profile = native_profile(directory, project, url, "local-model", extra_tools=("fs.read",))
    config = json.loads(profile.read_text(encoding="utf8"))
    config.update(max_decisions=16, final_reviews=2, shell_enabled=False, discover_project_recipes=False)
    if protocol == "responses":
        config["environment"].update(OPENAI_API_PROTOCOL=protocol)
        config["environment"].pop("OPENAI_CHAT_THINKING", None)
    write_json(profile, config)
    operator = directory / "operator"
    operator.mkdir()
    process_env = {"LOCALAPPDATA": str(operator)} if os.name == "nt" else {}
    return project, profile, process_env


def check(events, expected):
    leaks = [event["type"] for event in events if MARKER in json.dumps(event)]
    assert not leaks, f"internal review reached public events: {leaks}"
    messages = [e["content"] for e in events if e["type"] == "assistant_message"]
    outcomes = [e["outcome"] for e in events if e["type"] == "scenario_review_finished"]
    assert outcomes == ([expected] if expected else []), outcomes
    if expected and expected["status"] == "unconfirmed":
        reasons = [event["reason"] for event in events if event["type"] == "autonomous_execution_stopped"]
        assert reasons == [expected["reason"]], reasons
    if expected is None:
        assert messages == [ORDINARY_ANSWER], messages
    else:
        has_answer = expected.get("has_public_answer", True)
        assert [json.loads(message) for message in messages] == ([PUBLIC] if has_answer else []), messages
    return messages[0] if messages else None


async def check_open(binary, project, profile, process_env, expected, directory, committed):
    review = await inspect(binary, project, profile, "--session=alpha", "--review", "--jsonl",
                           process_env=process_env)
    write_json(directory / "reopened.json", review)
    assert MARKER not in json.dumps(review), "internal review reached the reopened session"
    actual = review.get("scenario_review")
    assert actual == expected, f"reopened review outcome {actual!r} differs from {expected!r}"
    delivery, answer = review["delivery"], review["answer"]
    if committed is not None:
        assert delivery == "delivered", f"reopen changed the committed delivery status to {delivery!r}"
        assert answer and answer["text"] == committed, "reopened answer differs from the committed bytes"
    else:
        assert delivery == "not_delivered" and answer is None, "reopen invented a public answer"
    if expected and expected["status"] == "unconfirmed":
        assert review["autonomous_stop"] == expected["reason"], "reopen changed the terminal reason"


def connect(stack, endpoint, proc):
    deadline = time.monotonic() + 15
    while proc.poll() is None and time.monotonic() < deadline:
        try:
            if os.name == "nt":
                return stack.enter_context(open("\\\\.\\pipe\\" + endpoint, "r+b", buffering=0))
            client = socket.socket(socket.AF_UNIX)
            try:
                client.connect(endpoint)
            except OSError:
                client.close()
                raise
            stack.enter_context(client)
            return stack.enter_context(client.makefile("rwb", buffering=0))
        except OSError:
            time.sleep(.05)
    raise RuntimeError("public host did not start")


def serve_host(host, directory, project, profile, process_env, goal=GOAL):
    env = {**clean_env(), **process_env, "OPENAI_API_KEY": "local-audit-fixture"}
    with (directory / "host.log").open("wb") as log, ExitStack() as stack:
        if os.name == "nt":
            flag, endpoint = "--pipe", "focus-agent.delivery." + uuid.uuid4().hex
        else:
            # Keep Unix socket paths under the platform limit even when the
            # retained evidence directory has a long path.
            parent = stack.enter_context(TemporaryDirectory(prefix="scenario-delivery-"))
            flag, endpoint = "--socket", str(Path(parent) / "host.sock")
        proc = subprocess.Popen([str(host), "--settings", str(profile), "--session", "alpha", flag, endpoint],
                                cwd=project, env=env, stdout=log, stderr=log,
                                creationflags=getattr(subprocess, "CREATE_NO_WINDOW", 0))
        try:
            control = connect(stack, endpoint, proc)
            subscription = connect(stack, endpoint, proc)
            exchange(subscription, request("subscribe", {"replay_after_seq": None}))
            events = queue.Queue()

            def receive():
                try:
                    while True:
                        events.put(read_frame(subscription)["payload"]["envelope"]["event"])
                except Exception as exc:
                    events.put(exc)

            Thread(target=receive, daemon=True).start()
            exchange(control, request("submit", {"goal": goal, "client_request_id": "scenario-audit"}))
            delivered = []
            deadline = time.monotonic() + 30
            while True:
                event = events.get(timeout=max(deadline - time.monotonic(), .01))
                if isinstance(event, Exception):
                    try:
                        exit_code = proc.wait(timeout=1)
                    except subprocess.TimeoutExpired:
                        exit_code = None
                    raise RuntimeError(f"Host event stream failed (process exit {exit_code})") from event
                delivered.append(event)
                if event["type"] == "runtime_commit_barrier" and event.get("kind") == "turn":
                    break
            exchange(control, request("checkpoint"))
            write_json(directory / "subscriber.json", delivered)
            return delivered
        finally:
            if proc.poll() is None:
                proc.terminate()
            proc.wait(timeout=10)


def expected_outcome(case):
    if case == "ordinary-business-json":
        return None
    if case in {"confirmed", "tool-confirmed"}:
        return {"status": "confirmed"}
    report = TERMINAL_SUBMISSIONS.get(case)
    reason = f"model_{report['kind']}" if report else "final_review_limit"
    return {"status": "unconfirmed", "reason": reason,
            "has_public_answer": case != "no-public-draft"}


async def run(session, host, root, protocols, cases):
    outcomes = {}
    failures = {}
    for protocol in protocols:
        for case in cases:
            for channel in CASE_CHANNELS[case]:
                name = f"{protocol}/{case}" if len(CASE_CHANNELS[case]) == 1 else f"{protocol}/{channel}/{case}"
                try:
                    outcomes[name] = await run_case(session, host, root / protocol, protocol, case, channel)
                except (AssertionError, KeyError, RuntimeError, OSError, ValueError, queue.Empty) as error:
                    failures[name] = str(error)
                    print(name, f"failed {error}", flush=True)
    write_json(root / "summary.json", outcomes)
    if failures:
        write_json(root / "failures.json", failures)
    return int(bool(failures))


async def run_case(session, host, root, protocol, case, channel):
    hosted = channel == "host"
    directory = root / channel / case
    reply, state = responder(case, hosted)
    model = local_responses_model if protocol == "responses" else local_chat_model
    goal = ORDINARY_GOAL if case == "ordinary-business-json" else GOAL
    expected = expected_outcome(case)
    with model(reply) as url:
        project, profile, process_env = prepare(directory, url, protocol)
        result = await native_turn(session, directory, project, profile, "local-audit-fixture", "alpha",
                                   "Prepare the checkpoint." if hosted else goal, lambda *_: False,
                                   process_env=process_env, timeout=30)
        if hosted:
            assert result["code"] == 0
            state["active"] = True
            events = serve_host(host, directory, project, profile, process_env, goal)
        else:
            events = [row["event"] for row in result["events"]]
            assert result["code"] == (2 if case == "no-public-draft" else 0), result["code"]
        if case == "malformed-tool":
            assert state["private_replies"] == 2, state
        if case in TERMINAL_SUBMISSIONS:
            assert state["private_replies"] == 1, state
        if case == "early-needs-input-envelope":
            assert not any(e["type"] == "scenario_review_scheduled" for e in events)
        committed = check(events, expected)
        await check_open(session, project, profile, process_env, expected, directory, committed)
    print(protocol, channel, case, expected["status"] if expected else "ordinary", flush=True)
    return {"model_calls": state["calls"], "private_replies": state["private_replies"], "scenario_review": expected}


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--session", type=Path, required=True)
    parser.add_argument("--host", type=Path, required=True)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--protocol", action="append", choices=["chat", "responses"])
    parser.add_argument("--case", action="append", choices=CASE_CHANNELS)
    args = parser.parse_args()
    raise SystemExit(asyncio.run(run(args.session.resolve(strict=True), args.host.resolve(strict=True),
                                     args.output.resolve(), args.protocol or ("chat", "responses"),
                                     args.case or CASE_CHANNELS)))
