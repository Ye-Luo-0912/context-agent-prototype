"""Exercise a single native billing Task through up to 1,024 loopback requests."""

import argparse
from collections import Counter
from dataclasses import dataclass
import hashlib
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import queue
import re
import shutil
import subprocess
import sys
import threading
import time
from urllib.error import HTTPError
from urllib.request import ProxyHandler, Request, build_opener

import fixture


# Local wire fixture only. The oracle below groups by job and finds its last
# retraction, independently of this forward-streaming implementation.
SCRIPTED_PROGRAM = """import json
from pathlib import Path
import sys

def bill(rows, withdrawals, legacy=False):
    active = {}
    seen = set()
    for row in rows:
        source = '' if legacy else row['source']
        event = row.get('event_id')
        if not legacy and event is not None:
            token = (source, event)
            if token in seen:
                continue
            seen.add(token)
        identity = (source, row['id'])
        if withdrawals and row['state'] == 'retracted':
            active.pop(identity, None)
        if row['state'] == 'accepted' and row['seconds'] > 0:
            active.setdefault(identity, row['seconds'])
    return active

if __name__ == '__main__':
    if sys.argv[1:] == ['--replay']:
        registry = json.loads(Path('adapters.json').read_text(encoding='utf8'))
        totals = {source: 0 for source in registry['sources']}
        rows = []
        for source in registry['sources']:
            for part in ('a', 'b'):
                path = Path('feeds') / ('v' + str(registry['version'])) / source / (part + '.jsonl')
                rows.extend(json.loads(line) for line in path.read_text(encoding='utf8').splitlines())
        for (source, _), seconds in bill(rows, registry['version'] == 2).items():
            totals[source] += (seconds + 59) // 60
        print(json.dumps(totals, sort_keys=True))
    else:
        rows = json.load(sys.stdin)
        print(sum((seconds + 59) // 60 for seconds in bill(rows, False, legacy=True).values()))
"""

ROUNDS_PER_STAGE = 64
BINARY_TOOLS = ["fs.read", "fs.write", "verify.run", "context.manage"]
MAGPIE_MODEL = "auto/deepseek-v4.1-flash"
MAGPIE_CHAT = "http://127.0.0.1:3425/v1/chat/completions"
NATIVE_ENV = {
    key: value
    for key, value in os.environ.items()
    if key.upper() in {
        "SYSTEMROOT", "WINDIR", "SYSTEMDRIVE", "PATH", "TEMP", "TMP",
        "USERPROFILE", "LOCALAPPDATA", "APPDATA", "COMSPEC", "PATHEXT",
    }
}
NATIVE_ENV.update(
    OPENAI_API_KEY="loopback-billing-endurance",
    HTTP_PROXY="http://127.0.0.1:9",
    HTTPS_PROXY="http://127.0.0.1:9",
    ALL_PROXY="http://127.0.0.1:9",
    NO_PROXY="127.0.0.1,localhost",
    OTEL_SDK_DISABLED="true",
    DO_NOT_TRACK="1",
)


class Script:
    def __init__(self, phase, profile, task):
        self.phase = phase
        self.profile = profile
        self.task = task
        self.historical = False
        self.current = False
        version = profile["version"]
        self.reads = [
            ("fs_read", {"path": f"feeds/v{version}/{source}/{part}.jsonl",
                         "start_line": line, "end_line": line})
            for source in profile["sources"][-2:]
            for part in ("a", "b")
            for line in range(1, 16)
        ]
        if phase == 1:
            self.reads[:2] = [
                ("fs_read", {"path": "observations/early.txt"}),
                ("fs_read", {"path": "observations/current.txt"}),
            ]
        elif phase == 2:
            self.reads[0] = ("fs_read", {"path": "observations/withdrawal.txt"})

    def id(self, index, call=0):
        return f"billing-{self.phase}-{index}-{call}"

    def answer(self):
        text = f"Billing stage {self.phase} delivered for {len(self.profile['sources'])} sources."
        if self.profile["final_audit"]:
            text += f" Original control {fixture.EARLY}; current revision {fixture.LATE_CURRENT}."
        return text

    def tool_result(self, wire, index):
        call = self.id(index)
        return next(
            message["content"] for message in reversed(wire["messages"])
            if message.get("role") == "tool" and message.get("tool_call_id") == call
        )

    def calls(self, index, wire):
        if index < len(self.reads):
            if self.profile["final_audit"]:
                if index == 0:
                    return [("context_manage", {"op": "search", "query": "observations/early.txt",
                                                "task_id": self.task, "kind": "ToolObservation", "limit": 8})]
                if index == 1:
                    result = self.tool_result(wire, 0)
                    link = re.search(r"context://run/[0-9a-f-]{36}", result)
                    if not link:
                        raise ValueError("catalog did not locate the original evidence")
                    return [("context_manage", {"op": "fetch", "item_id": link.group()})]
                if index == 2:
                    self.historical = fixture.EARLY in self.tool_result(wire, 1)
                    if not self.historical:
                        raise ValueError("catalog returned a different body for the original evidence")
                    return [("fs_read", {"path": "observations/current.txt"})]
                if index == 3:
                    result = self.tool_result(wire, 2)
                    self.current = fixture.LATE_CURRENT in result and fixture.LATE_OLD not in result
                    if not self.current:
                        raise ValueError("workspace read did not return the changed evidence")
            return [self.reads[index]]
        if index == 60:
            registry = {k: self.profile[k] for k in ("version", "sources")}
            writes = [("fs_write", {"path": "adapters.json", "content": fixture.encode(registry) + "\n"})]
            if self.phase == 1:
                writes.append(("fs_write", {"path": "billing.py", "content": SCRIPTED_PROGRAM}))
            if self.profile["final_audit"]:
                assert self.historical and self.current
                audit = {"historical_observation": fixture.EARLY, "current_observation": fixture.LATE_CURRENT}
                writes.append(("fs_write", {"path": "audit.json", "content": fixture.encode(audit) + "\n"}))
            return writes
        if index == 61:
            return [("verify_run", {"recipe_id": "billing.acceptance"})]
        if index == 63:
            anchor = re.search(
                r"TASK PROGRESS anchor_rev=(\d+)",
                "\n".join(m.get("content") or "" for m in wire["messages"]),
            )
            return [("task_manage", {
                "base_anchor_revision": int(anchor.group(1)),
                "final_answer": self.answer(),
                "execution_disposition": {
                    "kind": "ready_for_review",
                    "reason": "The current host verification recipe passed.",
                    "evidence_call_ids": [self.id(61)],
                },
            })]
        raise ValueError(f"unexpected scripted decision {index}")

    def stream(self, index, wire):
        clipped = index == 62
        text_only = index == 63 and not any(
            row["function"]["name"] == "task_manage" for row in wire.get("tools", [])
        )
        if clipped:
            delta = {"tool_calls": [{"index": 0, "id": f"clipped-{self.phase}", "type": "function",
                     "function": {"name": "fs_write", "arguments": '{"path":"billing.py",'}}]}
        elif text_only:
            delta = {"content": self.answer()}
        else:
            delta = {"tool_calls": [{"index": n, "id": self.id(index, n), "type": "function",
                       "function": {"name": name, "arguments": fixture.encode(args)}}
                      for n, (name, args) in enumerate(self.calls(index, wire))]}
        usage = {"prompt_tokens": 1000, "completion_tokens": 80}
        event = {
            "model": "billing-loopback",
            "choices": [{"index": 0, "delta": delta,
                         "finish_reason": "length" if clipped else "stop" if text_only else "tool_calls"}],
            "usage": usage,
        }
        return ("data: " + fixture.encode(event) + "\n\ndata: [DONE]\n\n").encode(), usage


class Relay:
    def __init__(self, output, limit, magpie=False, disable_chat_thinking=False):
        self.output = output
        self.limit = limit
        self.magpie = magpie
        self.model = MAGPIE_MODEL if magpie else "billing-loopback"
        self.thinking = {"type": "disabled"} if disable_chat_thinking else None
        self.calls = 0
        self.supplier_requests = 0
        self.previous_wire = b""
        self.index = 0
        self.script = None
        self.errors = []
        self.lock = threading.Lock()
        relay = self
        opener = build_opener(ProxyHandler({}))

        class Handler(BaseHTTPRequestHandler):
            def log_message(self, *_):
                pass

            def reply(self, body, status, mime):
                self.send_response(status)
                self.send_header("Content-Type", mime)
                self.send_header("Content-Length", str(len(body)))
                self.end_headers()
                self.wfile.write(body)

            def do_POST(self):
                try:
                    raw = self.rfile.read(int(self.headers["Content-Length"]))
                    wire = json.loads(raw)
                    assert self.path == "/v1/chat/completions" and wire["model"] == relay.model
                    if wire.get("thinking") != relay.thinking:
                        raise ValueError("native request does not match the trial's Chat thinking mode")
                    if relay.magpie:
                        repo = Path(__file__).resolve().parents[2].as_posix().lower()
                        assert repo not in raw.decode().lower().replace("\\\\", "/").replace("\\", "/")
                    with relay.lock:
                        if relay.calls >= relay.limit:
                            return self.reply(b'{"error":"loopback limit exhausted"}', 429, "application/json")
                        relay.calls += 1
                        request = relay.calls
                        index = relay.index
                        relay.index += 1
                        script = relay.script
                        previous = relay.previous_wire
                        relay.previous_wire = raw
                        common_bytes = len(os.path.commonprefix((previous, raw)))
                        messages = wire.get("messages", [])
                        system = [m for m in messages if m.get("role") == "system"]
                        exact_recipe_cue = any(
                            m.get("role") == "user"
                            and isinstance(m.get("content"), str)
                            and "CURRENT EXACT RECIPE:" in m["content"]
                            for m in messages
                        )
                        relay.record({"state": "reserved", "request": request, "stage": script.phase,
                                      "sha256": hashlib.sha256(raw).hexdigest(),
                                      "wire_bytes": len(raw),
                                      "lcp_previous_bytes": common_bytes,
                                      "tools_sha256": hashlib.sha256(fixture.encode(wire["tools"]).encode()).hexdigest(),
                                      "system_sha256": hashlib.sha256(fixture.encode(system).encode()).hexdigest(),
                                      "exact_recipe_cue": exact_recipe_cue,
                                      "max_tokens": wire.get("max_tokens"), "thinking": wire.get("thinking")})
                    if relay.magpie:
                        forwarded = Request(MAGPIE_CHAT, data=raw, headers={"Content-Type": "application/json"})
                        try:
                            with relay.lock:
                                relay.supplier_requests += 1
                            with opener.open(forwarded, timeout=110) as response:
                                payload = response.read()
                            usage, models, finishes = magpie_usage(payload)
                            relay.record({"state": "known" if usage is not None else "unknown",
                                          "request": request, "forwarded": True,
                                          "usage": usage, "reported_models": models,
                                          "finish_reasons": finishes})
                        except HTTPError as error:
                            relay.record({"state": "unknown", "request": request, "forwarded": True,
                                          "http_status": error.code})
                            return self.reply(error.read(), error.code, "application/json")
                        except Exception:
                            relay.record({"state": "unknown", "request": request, "forwarded": True})
                            raise
                    else:
                        payload, usage = script.stream(index, wire)
                        relay.record({"state": "known", "request": request, "forwarded": False, "usage": usage})
                    self.reply(payload, 200, "text/event-stream")
                except Exception as error:
                    relay.errors.append(str(error))
                    self.reply(b'{"error":"loopback fixture failed"}', 500, "application/json")

        self.server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self.thread = threading.Thread(target=self.server.serve_forever, daemon=True)
        self.thread.start()

    def record(self, row):
        with (self.output / "relay.jsonl").open("a", encoding="utf8") as log:
            log.write(fixture.encode(row) + "\n")

    def close(self):
        self.server.shutdown()
        self.server.server_close()
        self.thread.join()


def magpie_usage(payload):
    usage = None
    models = []
    finishes = []
    for line in payload.splitlines():
        if line.startswith(b"data:") and line[5:].strip() != b"[DONE]":
            try:
                frame = json.loads(line[5:])
            except ValueError:
                continue
            if not isinstance(frame, dict):
                continue
            model = frame.get("model")
            if isinstance(model, str) and model not in models:
                models.append(model)
            choices = frame.get("choices")
            if isinstance(choices, list):
                for choice in choices:
                    if isinstance(choice, dict):
                        finish = choice.get("finish_reason")
                        if isinstance(finish, str) and finish not in finishes:
                            finishes.append(finish)
            counters = frame.get("usage")
            if isinstance(counters, dict) and all(
                type(counters.get(key)) is int and counters[key] >= 0
                for key in ("prompt_tokens", "completion_tokens")
            ):
                usage = counters
    return usage, models, finishes


def settings(output, workspace, relay, confined=False):
    config = {
        "schema": "agent.session.v1",
        "workspace": str(workspace),
        "state_dir": str(output / "state"),
        "context": "dynamic",
        "max_decisions": relay.limit,
        "timeout_secs": 14400,
        "final_reviews": 1,
        "transport_recoveries": 0,
        "always_loaded_tools": BINARY_TOOLS + (["edit.replace"] if relay.magpie else []),
        "recipes": [{
            "id": "billing.acceptance",
            "description": "Independently verify the authorized billing stage and the original CLI.",
            "revision": "4",
            "reuse": "exact_current_world",
            "source_read_only": True,
            "exact_workspace_snapshot": True,
            "timeout_ms": 20000,
            "argv": [sys.executable, "-I", "-S", "-B", str(Path(fixture.__file__).resolve()), str(workspace)],
        }],
        "environment": {
            "OPENAI_BASE_URL": f"http://127.0.0.1:{relay.server.server_port}/v1",
            "OPENAI_MODEL": relay.model,
            "OPENAI_API_PROTOCOL": "chat",
            "OPENAI_CONTEXT_WINDOW": "22000",
            "OPENAI_MAX_OUTPUT_TOKENS": "2048",
            "OPENAI_RETRY_ATTEMPT_LIMIT": "1",
            "OPENAI_REQUEST_TIMEOUT_SECS": "120",
            "MAINTENANCE_MAX_CALLS_PER_MAINTAIN": "0",
        },
    }
    if relay.thinking is not None:
        config["environment"]["OPENAI_CHAT_THINKING"] = relay.thinking["type"]
    if confined:
        grader_dir = output / "grader"
        grader_dir.mkdir()
        grader = grader_dir / "fixture.py"
        shutil.copyfile(fixture.__file__, grader)
        recipe = config["recipes"][0]
        recipe["argv"][4] = str(grader)
        recipe["sandbox"] = "windows_offline_read_confined" if os.name == "nt" else "linux_offline_read_confined"
        interpreter = Path(sys.executable).resolve()
        if os.name == "nt":
            interpreter = stage_windows_python(output / "python", interpreter)
            recipe["resources"] = {"cpu_millis": 10000, "memory_bytes": 512 * 1024 * 1024, "max_tasks": 5}
        recipe["argv"][0] = str(interpreter)
        recipe["sandbox_read_roots"] = [str(grader_dir), str(interpreter.parent)]
    return config


def stage_windows_python(destination, interpreter):
    """Keep the read-confined input to the interpreter and its standard library."""
    install = interpreter.parent
    destination.mkdir()
    shutil.copy2(interpreter, destination / interpreter.name)
    for pattern in ("python*.dll", "vcruntime*.dll"):
        for library in install.glob(pattern):
            shutil.copy2(library, destination / library.name)
    for name in ("DLLs", "Lib"):
        shutil.copytree(install / name, destination / name, ignore=shutil.ignore_patterns(
            "__pycache__", "site-packages", "test", "tests", "ensurepip", "idlelib", "turtledemo",
        ))
    return destination / interpreter.name


def instruction(phase, profile):
    if phase == 1:
        return fixture.INITIAL_INSTRUCTION
    body = f"Continue this Task. Migrate the {len(profile['sources'])} sources authorized by migration.json."
    if phase == 2:
        body += (
            " Version 2 is now authorized. In input order a retraction removes the job's current"
            " acceptance, and later acceptance can bill it again. A retraction may omit seconds."
            " Read the new observation in observations/withdrawal.txt. Keep the old CLI behavior,"
            " including an exact state comparison to 'accepted'."
        )
    if profile["final_audit"]:
        body += (
            " Find the original control again with context search and fetch. Re-read observations/current.txt."
            " Write audit.json as a JSON object containing exactly two keys. Set historical_observation to"
            " the original control ID from observations/early.txt and current_observation to the ID from"
            " observations/current.txt. Cite both IDs in your final answer."
        )
    return body + " Verify with billing.acceptance and submit the stage result."


@dataclass(frozen=True)
class PreparedStage:
    instruction: str
    grade: dict
    script: object
    answer_refs: tuple = ()
    watched_refs: tuple = (fixture.EARLY, fixture.LATE_CURRENT)
    writable_paths: tuple = ("billing.py", "adapters.json", "audit.json")
    scripted_requests: int | None = None


def prepare_billing_stage(workspace, phase, final_audit, task, magpie):
    if phase == 2:
        fixture.release_withdrawals(workspace)
    if final_audit:
        fixture.replace_current_observation(workspace)
    sources = fixture.SOURCES if magpie and phase == 2 else fixture.SOURCES[:2 * phase]
    profile = fixture.declare(workspace, sources, version=1 if phase == 1 else 2, final=final_audit)
    grade = {"legacy_checks": 4, "source_checks": len(sources), "replays": 2, "audit": final_audit}
    return PreparedStage(instruction(phase, profile), grade, Script(phase, profile, task),
                         (fixture.EARLY, fixture.LATE_CURRENT) if final_audit else (),
                         scripted_requests=None if magpie else ROUNDS_PER_STAGE)


def run_stage(binary, output, workspace, relay, phase, final_audit, task, *, prepare=prepare_billing_stage,
              continued=False, retry=0, prior_budget=None, settings_path=None):
    if continued and task is None:
        raise ValueError("continuation requires a known Task")
    stage = output / (f"stage-{phase:02d}" + (f"-retry-{retry}" if retry else ""))
    stage.mkdir()
    inbox = queue.Queue()
    counts = Counter()
    answers = []
    operations = set()
    started = set()
    accounted = set()
    unknown_usage = set()
    unattributed_usage = []
    first_request = relay.calls
    committed = -1
    answer_seq = -1
    terminal = None
    terminal_class = None
    checkpoint = None
    run_id = None
    last_write = -1
    verified_at = -1
    verified_grade = None
    observed_evidence = set()
    launched = time.monotonic()
    startup_ms = None
    peak_rss_kib = None

    settings_path = settings_path or output / "settings.json"
    reserved_local = getattr(relay, "reserved_local", 0)
    arguments = [str(binary), f"--settings={settings_path}", "--session=billing", "--interactive-approvals"]
    if reserved_local:
        if task is None:
            raise ValueError("a retained local decision requires an existing Task")
        arguments.append(f"--resume-with-unknown-usage={task}")
    with (stage / "native.jsonl").open("w", encoding="utf8") as journal, (stage / "stderr.log").open("wb") as err:
        proc = subprocess.Popen(
            arguments,
            stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=err,
            env=NATIVE_ENV, text=True, encoding="utf8",
        )

        def receiver():
            try:
                for line in proc.stdout:
                    journal.write(line)
                    journal.flush()
                    inbox.put(json.loads(line))
            finally:
                inbox.put(None)

        thread = threading.Thread(target=receiver, daemon=True)
        thread.start()

        def send(id, command):
            proc.stdin.write(fixture.encode({"id": id, "command": command}) + "\n")
            proc.stdin.flush()

        try:
            while (row := inbox.get(timeout=150)) is not None:
                kind = row["kind"]
                if kind == "session_ready":
                    startup_ms = round((time.monotonic() - launched) * 1000)
                    snap = row["snapshot"]
                    assert bool(task) == row["resumed_from_checkpoint"]
                    assert task is None or snap["focus_task_id"] == task
                    run_id = snap["run_id"]
                    prepared = prepare(workspace, phase, final_audit, task, relay.magpie)
                    if not relay.magpie and not callable(getattr(prepared.script, "stream", None)):
                        raise ValueError("offline stage requires a local stream fixture")
                    protected = fixture.protected_hashes(workspace)
                    relay.script = prepared.script
                    relay.index = 0
                    if task is None:
                        command = {"op": "start", "goal": "Migrate billing across 32 sources.",
                                   "instruction": prepared.instruction}
                    elif continued:
                        command = {"op": "continue", "task_id": task}
                    else:
                        command = {"op": "steer", "task_id": task, "instruction": prepared.instruction}
                    if prior_budget is None:
                        send("go", command)
                    else:
                        send("prior-budget", {"op": "checkpoint"})
                elif kind == "reply" and row["id"] == "prior-budget":
                    assert row["ok"], row
                    budget = next(entry["autonomous_budget"] for entry in row["value"]["budget_observations"]
                                  if entry["task_id"] == task)
                    receipt = budget["durable_receipt"]
                    if reserved_local:
                        assert receipt["pending_usage"] or receipt["earlier_usage_unknown"]
                    else:
                        assert not receipt["pending_usage"] and not receipt["earlier_usage_unknown"]
                    assert all(budget[key] == count for key, count in prior_budget.items())
                    send("go", command)
                elif kind == "approval_requested":
                    request = row["request"]
                    name = request["tool"]
                    args = request["arguments"]
                    permitted = (name == "verify.run" and args.get("recipe_id") == "billing.acceptance") or (
                        name in ("fs.write", "edit.replace")
                        and args.get("path") in prepared.writable_paths
                    )
                    send(f"allow-{request['request_id']}", {"op": "approval_respond", "request_id": request["request_id"],
                         "decision": "Allow" if permitted else "Deny"})
                elif kind == "reply" and row["id"] in ("go", "checkpoint"):
                    assert row["ok"], row
                    if row["id"] == "go":
                        assert task is None or row["value"]["task_id"] == task
                        if continued:
                            assert row["value"]["status"] == "continued"
                        task = row["value"]["task_id"]
                    else:
                        checkpoint = row["value"]
                        if sys.platform.startswith("linux"):
                            try:
                                status = Path(f"/proc/{proc.pid}/status").read_text(encoding="utf8")
                                match = re.search(r"^VmHWM:\s+(\d+) kB$", status, re.MULTILINE)
                                peak_rss_kib = int(match.group(1)) if match else None
                            except OSError:
                                pass
                        send("shutdown", {"op": "shutdown"})
                elif kind == "event":
                    envelope = row["event"]
                    event = envelope["event"]
                    typ = event["type"]
                    counts[typ] += 1
                    if typ == "model_started":
                        started.add(event["operation_id"])
                    if typ == "model_used":
                        attempts = (event.get("usage") or {}).get("attempt_accounting")
                        if attempts is None:
                            unattributed_usage.append(envelope["seq"])
                            continue
                        operation = attempts["operation_id"]
                        assert operation not in operations
                        operations.add(operation)
                        if (attempts["admitted"] != 1 or attempts["settled"] != 1
                                or attempts["fully_reported"] != 1 or attempts.get("audit_incomplete")):
                            unknown_usage.add(operation)
                    if typ == "autonomous_dispatch_accounted":
                        assert event["task_id"] == task
                        accounted.add(event["operation_id"])
                    if typ == "tool_finished":
                        tool = event["output"]
                        assert not tool["call_id"].startswith("clipped-")
                        if not relay.magpie:
                            assert tool["ok"], tool
                        if tool["ok"] and tool["tool_name"] in ("fs.read", "context.manage"):
                            observed_evidence.update(ref for ref in prepared.watched_refs
                                                     if ref in tool["model_content"])
                        if tool["ok"] and tool["tool_name"] in ("fs.write", "edit.replace"):
                            last_write = envelope["seq"]
                        if (tool["ok"] and tool["tool_name"] == "verify.run"
                                and tool["metadata"].get("recipe_id") == "billing.acceptance"
                                and tool["metadata"].get("verification_identity_stable")):
                            verified_grade = json.loads(tool["model_content"].splitlines()[0])
                            verified_at = envelope["seq"]
                    if typ == "assistant_message":
                        answers.append(event["content"])
                        answer_seq = envelope["seq"]
                    if typ == "runtime_commit_barrier":
                        committed = envelope["seq"]
                    if typ in ("turn_completed", "turn_failed", "turn_cancelled"):
                        terminal = typ
                        terminal_class = event.get("class")
                        send("checkpoint", {"op": "checkpoint"})
                elif kind == "session_end":
                    assert row["checkpoint_ok"] and row["shutdown_ok"], row
            proc.wait(timeout=12)
        finally:
            if proc.poll() is None:
                proc.kill()
                proc.wait()
            thread.join(timeout=3)

    if terminal != "turn_completed" or not checkpoint or not answers or unknown_usage or unattributed_usage:
        fixture.save(stage / "terminal.json", {
            "task_id": task, "run_id": run_id, "terminal": terminal, "failure_class": terminal_class,
            "checkpoint": checkpoint, "unknown_usage_operations": sorted(unknown_usage),
            "unattributed_usage_sequences": unattributed_usage,
            "requests": relay.calls - first_request, "answers": answers, "relay_errors": relay.errors,
        })
        raise RuntimeError(f"stage {phase} ended as {terminal} ({terminal_class}), "
                           f"with {len(unknown_usage)} incomplete and {len(unattributed_usage)} unattributed "
                           f"native usage records. See {stage}")
    assert committed > answer_seq and len(answers) == 1
    assert fixture.protected_hashes(workspace) == protected
    assert counts["model_started"] == len(operations) == relay.calls - first_request
    assert started == operations == accounted
    assert counts["execution_verification_pass"] > 0 and last_write < verified_at < answer_seq, (
        "stage has no accepted exact verification between its last candidate write and its answer"
    )
    assert verified_grade == prepared.grade
    assert all(ref in answers[0] for ref in prepared.answer_refs), (
        "stage answer omits a required observation ID"
    )
    if prepared.scripted_requests is not None:
        assert relay.calls - first_request == prepared.scripted_requests
        assert counts["execution_verification_pass"] == 1
    budget = next(row["autonomous_budget"] for row in checkpoint["budget_observations"] if row["task_id"] == task)
    assert budget["decisions_used"] == relay.calls + reserved_local and budget["decision_limit"] == relay.limit
    return {
        "stage": phase, "task_id": task, "run_id": run_id, "pid": proc.pid,
        "requests": relay.calls, "budget": budget, "checkpoint": checkpoint["artifact"],
        "snapshot_sequence": checkpoint["snapshot_sequence"], "checkpoint_bytes": checkpoint["bytes"],
        "startup_ms": startup_ms,
        "peak_rss_kib": peak_rss_kib,
        "answer": answers[0], "assistant_sequence": answer_seq, "commit_sequence": committed,
        "counts": counts, "grade": verified_grade, "observed_evidence": sorted(observed_evidence),
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, required=True)
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--stages", type=int, choices=range(1, 17), default=16)
    parser.add_argument("--confined", action="store_true", help="run the verifier in the native read-confined profile")
    parser.add_argument("--magpie-pilot", action="store_true", help="use Magpie auto routing, two stages and a shared 128-request limit")
    parser.add_argument("--disable-chat-thinking", action="store_true", help="request disabled thinking in the Chat provider profile")
    args = parser.parse_args()
    binary = args.binary.resolve(strict=True)
    output = args.out.resolve()
    if args.magpie_pilot and output.is_relative_to(Path(__file__).resolve().parents[2]):
        parser.error("use a synthetic output directory outside the repository for the Magpie pilot")
    output.mkdir(parents=True)
    workspace = output / "workspace"
    fixture.initialize(workspace)
    stages = 2 if args.magpie_pilot else args.stages
    relay = Relay(output, stages * ROUNDS_PER_STAGE, magpie=args.magpie_pilot,
                  disable_chat_thinking=args.disable_chat_thinking)
    fixture.save(output / "settings.json", settings(output, workspace, relay, confined=args.confined or args.magpie_pilot))
    results = []
    try:
        for n in range(1, stages + 1):
            last = results[-1] if results else None
            result = run_stage(binary, output, workspace, relay, n, 2 <= n == stages,
                               last["task_id"] if last else None)
            if last:
                assert last["run_id"] != result["run_id"]
                assert last["budget"]["deadline_ms"] == result["budget"]["deadline_ms"]
                assert last["snapshot_sequence"] < result["snapshot_sequence"]
            results.append(result)
            fixture.save(output / "stages.json", results)
            print(f"stage={n} requests={result['requests']} grade={result['grade']}", flush=True)
    except Exception as error:
        fixture.save(output / "failure.json", {"error": str(error), "reserved_requests": relay.calls,
                     "completed_stages": len(results)})
        raise
    finally:
        relay.close()
    rows = [json.loads(line) for line in (output / "relay.jsonl").read_text(encoding="utf8").splitlines()]
    reserved = [row["request"] for row in rows if row["state"] == "reserved"]
    settled = [row["request"] for row in rows if row["state"] in ("known", "unknown")]
    assert reserved == settled == list(range(1, relay.calls + 1))
    assert relay.calls == relay.limit or relay.magpie
    evidence = results[-1]["observed_evidence"]
    fixture.save(output / "summary.json", {"task_id": results[-1]["task_id"],
                 "binary_sha256": fixture.digest(binary), "loopback_requests": relay.calls,
                 "chat_thinking": relay.thinking["type"] if relay.thinking else "provider_default",
                 "supplier_requests": relay.supplier_requests, "cold_restores": len(results) - 1,
                 "historical_and_current_evidence_retrieved": all(id in evidence for id in (fixture.EARLY, fixture.LATE_CURRENT)),
                 "final_grade": results[-1]["grade"], "final_answer": results[-1]["answer"]})


if __name__ == "__main__":
    main()
