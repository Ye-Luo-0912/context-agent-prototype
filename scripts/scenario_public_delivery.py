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


def responder(case, hosted=False):
    state = {"active": not hosted, "calls": 0}

    def reply(_, body):
        reviewed = any(SCENARIO_REVIEW_MARKER in str(message.get("content", ""))
                       for message in body["messages"] if message["role"] == "user")
        stop = "stop"
        if not state["active"]:
            delta = {"content": "Bootstrap checkpoint."}
        else:
            state["calls"] += 1
            if state["calls"] == 1:
                delta = {"tool_calls": [{"index": 0, "id": "audit-read", "type": "function",
                         "function": {"name": "fs_read", "arguments": '{"path":"entry.py"}'}}]}
                stop = "tool_calls"
            elif reviewed and case in {"confirmed", "tool-confirmed"}:
                trace = {"one": {"input": [2], "branch": MARKER, "lines": [["entry.py", 1, 2]],
                                 "steps": [["v", "copy", ["i:/0"], 2]], "fields": {"/value": "s:v"}}}
                answer = json.dumps({**PUBLIC, "review": trace})
                if case == "tool-confirmed":
                    arguments = {"base_anchor_revision": 0, "final_answer": answer,
                                 "execution_disposition": {"kind": "ready_for_review", "reason": "Reviewed the source."}}
                    delta = {"tool_calls": [{"index": 0, "id": "audit-submit", "type": "function",
                             "function": {"name": "task_manage", "arguments": json.dumps(arguments)}}]}
                    stop = "tool_calls"
                else:
                    delta = {"content": answer}
            elif reviewed or case == "no-public-draft":
                delta = {"content": json.dumps({"cases": {"pending": True}, "review": {"branch": MARKER}})}
            else:
                delta = {"content": json.dumps(PUBLIC)}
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


def check(events, expected, *, has_answer=True):
    assert all(MARKER not in json.dumps(event) for event in events), "internal review reached a public event"
    messages = [json.loads(e["content"]) for e in events if e["type"] == "assistant_message"]
    assert messages == ([PUBLIC] if has_answer else []), messages
    outcomes = [e["outcome"] for e in events if e["type"] == "scenario_review_finished"]
    assert outcomes == [expected], outcomes


async def check_open(binary, project, profile, process_env, expected, directory, has_answer=True):
    review = await inspect(binary, project, profile, "--session=alpha", "--review", "--jsonl",
                           process_env=process_env)
    assert MARKER not in json.dumps(review), review
    assert review["scenario_review"] == expected, review
    if has_answer:
        assert json.loads(review["answer"]["text"]) == PUBLIC, review
    else:
        assert review["delivery"] == "not_delivered" and review["answer"] is None, review
    write_json(directory / "reopened.json", review)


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


def serve_host(host, directory, project, profile, process_env):
    endpoint = ("focus-agent.delivery." + uuid.uuid4().hex if os.name == "nt"
                else str(directory / "host.sock"))
    flag = "--pipe" if os.name == "nt" else "--socket"
    env = {**clean_env(), **process_env, "OPENAI_API_KEY": "local-audit-fixture"}
    with (directory / "host.log").open("wb") as log, ExitStack() as stack:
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
            exchange(control, request("submit", {"goal": GOAL, "client_request_id": "scenario-audit"}))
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
            if os.name != "nt":
                Path(endpoint).unlink(missing_ok=True)


async def run(session, host, root):
    expected_ok = {"status": "confirmed"}
    unconfirmed = {"status": "unconfirmed", "reason": "final_review_limit", "has_public_answer": True}
    outcomes = {}
    cases = (("confirmed", True), ("tool-confirmed", False),
             ("malformed-review", False), ("no-public-draft", False))
    for protocol, case_matrix in (("chat", cases), ("responses", cases)):
        for case, hosted in case_matrix:
            result = await run_case(session, host, root / protocol, protocol, case, hosted, expected_ok, unconfirmed)
            outcomes[f"{protocol}/{case}"] = result
    write_json(root / "summary.json", outcomes)


async def run_case(session, host, root, protocol, case, hosted, expected_ok, unconfirmed):
    directory = root / ("host" if hosted else "cli") / case
    reply, state = responder(case, hosted)
    model = local_responses_model if protocol == "responses" else local_chat_model
    with model(reply) as url:
        project, profile, process_env = prepare(directory, url, protocol)
        result = await native_turn(session, directory, project, profile, "local-audit-fixture", "alpha",
                                   "Prepare the checkpoint." if hosted else GOAL, lambda *_: False,
                                   process_env=process_env, timeout=30)
        if hosted:
            assert result["code"] == 0
            state["active"] = True
            events = serve_host(host, directory, project, profile, process_env)
            expected = expected_ok
        else:
            events = [row["event"] for row in result["events"]]
            expected = (expected_ok if case == "tool-confirmed"
                        else {**unconfirmed, "has_public_answer": case != "no-public-draft"})
            assert result["code"] == (2 if case == "no-public-draft" else 0), result["code"]
        check(events, expected, has_answer=expected.get("has_public_answer", True))
        await check_open(session, project, profile, process_env, expected, directory,
                         has_answer=expected.get("has_public_answer", True))
    print(protocol, case, expected["status"], flush=True)
    return {"model_calls": state["calls"], "scenario_review": expected}


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--session", type=Path, required=True)
    parser.add_argument("--host", type=Path, required=True)
    parser.add_argument("--output", type=Path, required=True)
    args = parser.parse_args()
    asyncio.run(run(args.session.resolve(strict=True), args.host.resolve(strict=True), args.output.resolve()))
