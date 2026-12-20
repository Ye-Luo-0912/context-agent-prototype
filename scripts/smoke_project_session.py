"""Exercise an installed agent-session on a fresh Node project with a local HTTP model."""

import argparse
import asyncio
from contextlib import contextmanager
from hashlib import sha256
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import subprocess
import tempfile
from threading import Thread
from time import monotonic

GOAL = "Fix the addition function and run the project's tests."
SUM = "module.exports = (a, b) => a + b;\n"
RECIPE = "node.test.npm"


@contextmanager
def local_model(plans=None, *, on_request=None, inspect_request=None, usage_for_request=None,
                additional_calls_for_request=None, tool_call_id=None, forward_request=None):
    state = {"mode": "repair", "round": 0, "calls": 0}

    class Handler(BaseHTTPRequestHandler):
        def log_message(self, *_):
            pass

        def do_POST(self):
            if self.path != "/v1/chat/completions":
                self.send_error(404)
                return
            request = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
            turn = state["round"]
            state["round"] += 1
            state["calls"] += 1
            if on_request is not None:
                on_request(turn)
            if inspect_request is not None:
                inspect_request(state["mode"], turn, request)
            if forward_request is not None:
                forwarded = forward_request(state["mode"], request)
                if forwarded is not None:
                    body, status, content_type = forwarded
                    self.send_response(status)
                    self.send_header("Content-Type", content_type)
                    self.send_header("Content-Length", str(len(body)))
                    self.end_headers()
                    self.wfile.write(body)
                    return
            default_actions = {
                "repair": [("verify_run", {"recipe_id": RECIPE}), ("fs_read", {"path": "sum.cjs"}),
                           ("fs_write", {"path": "sum.cjs", "content": SUM}), ("verify_run", {"recipe_id": RECIPE})],
                "resume": [("fs_read", {"path": "sum.cjs"})],
                "deny": [("fs_write", {"path": "unapproved.txt", "content": "test"})],
                "terminal": [("fs_write", {"path": "operator-note.txt", "content": "confirmed"})],
            }
            default_answers = {
                "repair": "The addition test now passes.",
                "resume": "Reopened the repaired project.",
                "terminal": "The operator decision was recorded.",
                "deny": "The write was denied.",
            }
            actions, answer = (plans[state["mode"]] if plans is not None
                               else (default_actions[state["mode"]], default_answers[state["mode"]]))
            if turn < len(actions):
                selected = [actions[turn]]
                if additional_calls_for_request is not None:
                    selected.extend(additional_calls_for_request(turn, request))
                advertised = {tool["function"]["name"] for tool in request["tools"]}
                if any(name not in advertised for name, _ in selected):
                    self.send_error(400, "expected product tool missing")
                    return
                call_id = f"call-{state['mode']}-{turn}"
                delta = {"tool_calls": [
                    {"index": index, "id": (tool_call_id(turn, index) if tool_call_id is not None
                                            else f"{call_id}-{index}" if index else call_id),
                     "type": "function", "function": {"name": name, "arguments": json.dumps(arguments)}}
                    for index, (name, arguments) in enumerate(selected)
                ]}
                reason = "tool_calls"
            else:
                delta = {"content": answer}
                reason = "stop"
            data = {"choices": [{"index": 0, "delta": delta, "finish_reason": reason}],
                    "usage": usage_for_request(turn,request) if usage_for_request else {"prompt_tokens": 100, "completion_tokens": 20}}
            body = ("data: " + json.dumps(data) + "\n\ndata: [DONE]\n\n").encode()
            self.send_response(200)
            self.send_header("Content-Type", "text/event-stream")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

    server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    worker = Thread(target=server.serve_forever, daemon=True)
    worker.start()
    try:
        yield state, f"http://127.0.0.1:{server.server_port}/v1"
    finally:
        server.shutdown()
        server.server_close()
        worker.join()


async def session(binary, project, env, args, permits=None, *, timeout=90):
    child = await asyncio.create_subprocess_exec(str(binary), *args, cwd=project, env=env,
            stdin=asyncio.subprocess.PIPE, stdout=asyncio.subprocess.PIPE, stderr=asyncio.subprocess.PIPE,
            limit=2 * 1024 * 1024 + 1)
    ready, result, approvals = {}, {}, []
    errors = asyncio.create_task(child.stderr.read())

    async def consume():
        nonlocal ready, result
        async for line in child.stdout:
            row = json.loads(line)
            if row["kind"] == "session_ready":
                ready = row
            elif row["kind"] == "goal_result":
                result = row
            elif row["kind"] == "approval_requested":
                request = row["request"]
                tool, arguments = request["tool"], request["arguments"]
                allowed = (permits(tool, arguments) if permits is not None else
                           ((tool == "fs.write" and arguments == {"path": "sum.cjs", "content": SUM})
                            or (tool == "verify.run" and arguments == {"recipe_id": RECIPE})))
                approvals.append((tool, request["request_id"], allowed))
                reply = {"id": f"approve-{len(approvals)}", "command": {"op": "approval_respond",
                         "request_id": request["request_id"], "decision": "Allow" if allowed else "Deny"}}
                child.stdin.write((json.dumps(reply) + "\n").encode())
                await child.stdin.drain()
        return await child.wait()
    try:
        code = await asyncio.wait_for(consume(), timeout=timeout)
    finally:
        if child.returncode is None:
            child.kill()
            await child.wait()
        child.stdin.close()
    assert code == 0 and result.get("delivered"), (code, result, (await errors).decode(errors="replace"))
    await errors
    trace = Path(ready["state_dir"]) / "traces" / (ready["snapshot"]["run_id"] + ".jsonl")
    events = [json.loads(line)["event"] for line in trace.read_text(encoding="utf8").splitlines()]
    return ready, result, approvals, events


def comparison_project(binary, root, environment):
    project = root / "catalog"
    project.mkdir()
    (project / "package.json").write_text('{"name":"catalog-view","version":"1.0.0"}', encoding="utf8")
    (project / "views").mkdir()
    module = "views/tag.cjs"
    cli = "console.cjs"
    original = "exports.tag = (item) => '[ ' + item.label + ' ]';\n"
    buggy = ("const formats = {brief: item => item.label};\n"
             "exports.tag = (item, style) => (formats[style] || (x => '[ ' + x.label + ' ]'))(item);\n")
    repaired = buggy.replace("formats[style] ||", "Object.hasOwn(formats, style) ? formats[style] :")
    (project / module).write_text(original, encoding="utf8")
    (project / cli).write_text(
        "exports.line = (items, style) => items.map(item => require('./views/tag.cjs').tag(item, style)).join('\\n');\n",
        encoding="utf8",
    )
    item = {"label": "north N"}
    cases = [
        {"module": path, "export": name, "args": [data, style], "mode": mode,
         **({"expected": item["label"]} if mode == "change" else {})}
        for path, name, data in [(module, "tag", item), (cli, "line", [item])]
        for style, mode in [("constructor", "preserve"), ("brief", "change")]
    ]
    request = {"recipe_id": "node.compare", "cases": cases}
    other = {"recipe_id": "node.compare", "cases": [cases[1]]}
    disputed = {"module":module,"export":"tag","args":[item,"default"],"mode":"change",
                "expected":"wrong proposed output","basis":"proposed interpretation of default"}
    wrong = {"recipe_id":"node.compare","cases":[disputed]}
    expected_digest=sha256(json.dumps(disputed["expected"]).encode()).hexdigest()
    independent={"recipe_id":"node.compare","cases":[{"module":module,"export":"tag","args":disputed["args"],
                 "mode":"preserve","reconsiders":expected_digest}]}
    def permitted(tool, args):
        return ((tool == "verify.run" and args in (request, other, wrong, independent))
                or (tool == "fs.write" and args.get("path") == module and args.get("content") in {buggy, repaired}))

    plans = {
        "repair": ([("fs_write", {"path": module, "content": buggy}), ("verify_run", request), ("verify_run", other)],
                   "The current format lookup fails the fallback check."),
        "resume": ([("fs_write", {"path": module, "content": repaired}), ("verify_run", request),
                    ("verify_run",wrong),("verify_run",independent)],
                   "Unknown format names now fall back in both entries."),
    }
    restored_observation = []
    def inspect_restored(mode, turn, request):
        if mode == "resume" and turn == 0:
            restored_observation.extend(m["content"] for m in request.get("messages", [])
                                        if m.get("role") == "user" and isinstance(m.get("content"), str)
                                        and "Previously failed inputs for this directive" in m["content"])
    with local_model(plans, inspect_request=inspect_restored) as (model, endpoint):
        env = dict(environment, OPENAI_API_KEY="local-comparison-smoke", OPENAI_BASE_URL=endpoint,
                   OPENAI_MODEL="comparison-smoke", OPENAI_API_PROTOCOL="chat", OPENAI_CONTEXT_WINDOW="32000",
                   OPENAI_MAX_OUTPUT_TOKENS="1024", OPENAI_RETRY_ATTEMPT_LIMIT="1",
                   MAINTENANCE_MAX_CALLS_PER_MAINTAIN="0", NO_PROXY="127.0.0.1,localhost")
        example={"module":module,"export":"tag","args":disputed["args"],"expected":"[ north N ]"}
        goal = ("Add a brief view and preserve unknown-format fallback in both the library and the CLI.\n"
                "```verify-example\n"+json.dumps(example)+"\n```")
        ready, first, _, events = asyncio.run(session(binary, project, env,
            ["--jsonl", "--interactive-approvals", goal], permitted))
        failures = [e["output"] for e in events if e["type"] == "tool_finished" and e["output"]["tool_name"] == "verify.run"]
        assert len(failures) == 2 and not failures[0]["ok"] and failures[1]["ok"], failures
        failed_text = failures[0]["model_content"]
        assert failed_text.count("FAIL preserve") == 2 and failed_text.count('original_or_expected="[ north N ]"') == 2, failed_text
        def review():
            return json.loads(subprocess.run(
                [str(binary), f"--session={ready['session']}", "--review", "--jsonl"],
                cwd=project, env=environment, capture_output=True, check=True, timeout=30).stdout)
        earlier = review()
        assert earlier["checks"][0]["passed"], earlier
        assert sorted(c["case"]["outcome"] for c in earlier["case_checks"]) == ["failed","failed","passed","passed"], earlier
        model.update(mode="resume", round=0)
        resumed, second, _, events = asyncio.run(session(binary, project, env,
            [f"--session={ready['session']}", "--continue", "--jsonl", "--interactive-approvals"], permitted))
        assert resumed["resumed_from_checkpoint"] and second["task_id"] == first["task_id"]
        assert restored_observation and all(path in restored_observation[0] for path in (module,cli)), restored_observation
        passes = [e["output"] for e in events if e["type"] == "tool_finished" and e["output"]["tool_name"] == "verify.run"]
        assert [v["ok"] for v in passes]==[True,False,True] and passes[0]["model_content"].count("PASS preserve") == 2, passes
        assert passes[0]["metadata"]["baseline_source_digest"] == failures[0]["metadata"]["baseline_source_digest"]
        before = model["calls"]
        report = review()
        disputed_rows=[c for c in report["case_checks"] if c["case"].get("expected")==expected_digest]
        assert len(report["case_checks"]) == 6 and all(c["source_status"]=="matches_observed_inputs" and
            not c["needs_recheck"] for c in report["case_checks"]), report
        assert len(disputed_rows)==1 and disputed_rows[0]["case"]["outcome"]=="failed" and disputed_rows[0]["reassessed_by"], report
        assert report["answer"]["text"] == plans["resume"][1] and report["checks"][0]["source_status"] == "matches_observed_inputs", report
        host = binary.with_name("agent-host" + binary.suffix)
        if host.is_file():
            report_from_host = subprocess.run(
                [str(host), "--workdir", str(project), "--review-session", ready["session"]],
                env=environment, capture_output=True, check=True, timeout=30,
            )
            assert json.loads(report_from_host.stdout) == report
        (project / module).write_text(buggy, encoding="utf8")
        assert review()["checks"][0]["source_status"] == "source_changed"
        assert all(c["source_status"] == "source_changed" for c in review()["case_checks"])
        assert all(c["needs_recheck"] for c in review()["case_checks"])
        assert model["calls"] == before
        return model["calls"]


def read_only_review(binary, root, environment):
    results = {}
    for name, expect in [("current", 1), ("missing", 2), ("revoked", 2)]:
        project = root / name
        project.mkdir()
        relative = "decision.txt"
        source = project / relative
        if name != "missing":
            source.write_text("signed decision: blocked\n", encoding="utf8")
        plans = {"repair": ([("fs_read", {"path": relative})],
                            "The record in decision.txt contains a release decision.")}

        def external_change(round_index):
            if name == "revoked" and round_index == 2:
                source.write_text("the prior decision was withdrawn\n", encoding="utf8")

        with local_model(plans, on_request=external_change) as (model, endpoint):
            env = dict(environment, OPENAI_API_KEY="local-read-review", OPENAI_BASE_URL=endpoint,
                       OPENAI_MODEL="read-review-smoke", OPENAI_API_PROTOCOL="chat", OPENAI_CONTEXT_WINDOW="32000",
                       OPENAI_MAX_OUTPUT_TOKENS="1024", OPENAI_RETRY_ATTEMPT_LIMIT="1",
                       MAINTENANCE_MAX_CALLS_PER_MAINTAIN="0", NO_PROXY="127.0.0.1,localhost")
            _, result, _, events = asyncio.run(session(binary, project, env,
                ["--jsonl", "What does the current release record say? Cite its file."]))
            reviews = sum(e["type"] == "autonomous_execution_reviewed" for e in events)
            assert reviews == expect and result["completed"] is False, (name, reviews)
            results[name] = {"reviews": reviews, "calls": model["calls"]}
    return results


def terminal_check(binary, project, env, model, allow):
    import pty
    import select

    model.update(mode="terminal", round=0)
    master, slave = pty.openpty()
    try:
        child = subprocess.Popen([str(binary), "Write the operator note."], cwd=project, env=env,
                                 stdin=slave, stderr=slave, stdout=subprocess.PIPE)
        try:
            capture = bytearray()
            deadline = monotonic() + 45
            while b"Allow this action? [y/N]" not in capture:
                if not select.select([master], [], [], max(0, deadline - monotonic()))[0]:
                    raise TimeoutError(f"missing approval prompt: {capture[-500:]!r}")
                capture.extend(os.read(master, 8192))
                assert len(capture) < 64_000
            assert b'"path":"operator-note.txt"' in capture and b'"tool":"fs.write"' in capture
            os.write(master, b"y\n" if allow else b"\n")
            output, _ = child.communicate(timeout=45)
            assert child.returncode == 0 and output.strip() == b"The operator decision was recorded."
        finally:
            if child.poll() is None:
                child.kill()
                child.wait()
    finally:
        os.close(master)
        os.close(slave)
    note = project / "operator-note.txt"
    assert note.exists() == allow
    if allow:
        assert note.read_bytes() == b"confirmed"


def long_path_temp_root():
    temp_root = str(Path(tempfile.gettempdir()).resolve())
    if os.name == "nt" and not temp_root.startswith("\\\\?\\"):
        # Session artifacts may exceed MAX_PATH even with a short project name.
        temp_root = "\\\\?\\UNC\\" + temp_root[2:] if temp_root.startswith("\\\\") else "\\\\?\\" + temp_root
    return temp_root


def run(binary):
    with tempfile.TemporaryDirectory(prefix="ca-p-", dir=long_path_temp_root()) as tmp, local_model() as (model, endpoint):
        root = Path(tmp)
        project, owner = root / "project", root / "user"
        project.mkdir()
        owner.mkdir()
        (project / "package.json").write_text(json.dumps({"name": "sum-test", "version": "1.0.0",
            "scripts": {"test": "node --test sum.test.cjs"}}), encoding="utf8")
        (project / "sum.cjs").write_text("module.exports = (a, b) => a - b;\n", encoding="utf8")
        (project / "sum.test.cjs").write_text(
            "require('node:test')('sums two numbers', () => require('node:assert/strict')"
            ".equal(require('./sum.cjs')(2, 3), 5));\n", encoding="utf8")
        env = {k: v for k, v in os.environ.items() if k.upper() in {
            "PATH", "SYSTEMROOT", "WINDIR", "SYSTEMDRIVE", "PATHEXT", "COMSPEC", "USERPROFILE",
            "APPDATA", "TEMP", "TMP", "TMPDIR", "LANG", "LC_ALL", "LC_CTYPE",
        }}
        env.update(LOCALAPPDATA=str(owner), HOME=str(owner), npm_config_offline="true",
                   npm_config_audit="false", npm_config_update_notifier="false")
        def command(*args, input_text=None):
            return subprocess.run([str(binary), *args], cwd=project, env=env, capture_output=True,
                                  input=input_text, encoding="utf8", check=True, timeout=60)
        offline_env = env.copy()
        assert not list(owner.iterdir()) and model["calls"] == 0
        env.update(OPENAI_API_KEY="local-product-smoke", OPENAI_BASE_URL=endpoint,
                   OPENAI_MODEL="product-smoke", OPENAI_API_PROTOCOL="chat", OPENAI_CONTEXT_WINDOW="32000",
                   OPENAI_MAX_OUTPUT_TOKENS="1024", OPENAI_RETRY_ATTEMPT_LIMIT="1",
                   MAINTENANCE_MAX_CALLS_PER_MAINTAIN="0", NO_PROXY="127.0.0.1,localhost")
        ready, first, approvals, events = asyncio.run(session(binary, project, env,
                ["--jsonl", "--interactive-approvals", GOAL]))
        checked = json.loads(command("--check-settings").stdout)
        profile = Path(checked["settings_path"])
        assert profile.is_file() and profile.parent.parent.samefile(owner)
        assert [recipe["recipe_id"] for recipe in checked["verification_recipes"]] == ["node.compare", RECIPE]
        assert checked["declared_grants"] == 0 and Path(command("--init").stdout.strip()).samefile(profile)
        assert first["completed"] is False and first["checkpoint_ok"] and first["shutdown_ok"]
        assert any(e["type"] == "assistant_message" and e["content"] == "The addition test now passes."
                   for e in events)
        assert [name for name, _, allowed in approvals if allowed] == ["verify.run", "fs.write", "verify.run"]
        assert len({identity for _, identity, _ in approvals}) == len(approvals) == 3
        checks = [e["output"]["ok"] for e in events if e["type"] == "tool_finished"
                  and e["output"]["tool_name"] == "verify.run"]
        verification_output = [e["output"]["model_content"][:600] for e in events if e["type"] == "tool_finished"
                               and e["output"]["tool_name"] == "verify.run"]
        assert checks == [False, True], verification_output
        assert (project / "sum.cjs").read_text(encoding="utf8") == SUM
        def review(name):
            result = subprocess.run([str(binary), f"--session={name}", "--review", "--jsonl"],
                                    cwd=project, env=offline_env, capture_output=True, check=True, timeout=30)
            return json.loads(result.stdout)
        state = Path(ready["state_dir"])
        def state_bytes():
            return {p.relative_to(state).as_posix(): sha256(p.read_bytes()).hexdigest()
                    for p in state.rglob("*") if p.is_file()}
        before_calls, before_bytes = model["calls"], state_bytes()
        reviewed = review(ready["session"])
        assert reviewed["task_id"] == first["task_id"] and reviewed["instruction"] == GOAL
        assert reviewed["task_status"] == "active" and reviewed["history"] == "complete", reviewed
        assert reviewed["answer"]["addresses_current_instruction"]
        assert reviewed["answer"]["text"] == "The addition test now passes."
        assert [(row["path"], row["status"]) for row in reviewed["writes"]] == [("sum.cjs", "matches_write")]
        checked = reviewed["checks"]
        assert len(checked) == 1 and checked[0]["passed"], checked
        assert checked[0]["source_status"] == "matches_observed_inputs", checked
        host = binary.with_name("agent-host" + binary.suffix)
        if host.is_file():
            host_args = [str(host), "--workdir", str(project), "--review-session", ready["session"]]
            cli_args = [str(binary), f"--session={ready['session']}", "--review", "--jsonl"]

            def compare_views(env):
                def read(args):
                    result = subprocess.run(args, cwd=project, env=env, capture_output=True, check=True, timeout=30)
                    return json.loads(result.stdout)
                cli_view = read(cli_args)
                assert read(host_args) == cli_view
                return cli_view

            assert compare_views(offline_env) == reviewed
            manifest = project / "package.json"
            original = manifest.read_bytes()
            changed_manifest = json.loads(original)
            changed_manifest["scripts"]["test"] = "node --test"
            manifest.write_text(json.dumps(changed_manifest), encoding="utf8")
            try:
                assert compare_views(offline_env)["checks"][0]["source_status"] == "recipe_changed"
            finally:
                manifest.write_bytes(original)
            # Review may rebuild definitions from project files, even when a
            # configured language probe would fail. It never starts one.
            python_marker = project / "pyproject.toml"
            python_marker.write_text("[tool.pytest.ini_options]\n", encoding="utf8")
            try:
                no_probe = compare_views(dict(offline_env, AGENT_PYTHON=str(owner / "missing-python")))
                assert no_probe["checks"][0]["source_status"] == "source_changed"
            finally:
                python_marker.unlink()
        assert model["calls"] == before_calls and state_bytes() == before_bytes
        (project / "sum.cjs").write_text(SUM.replace("a + b", "a * b"), encoding="utf8")
        (project / "user-note.txt").write_text("External work", encoding="utf8")
        changed = review(ready["session"])
        assert [(row["path"], row["status"]) for row in changed["writes"]] == [("sum.cjs", "changed_since_write")]
        assert changed["checks"][0]["source_status"] == "source_changed"
        (project / "sum.cjs").write_bytes(SUM.encode("utf8"))
        (project / "user-note.txt").unlink()
        model.update(mode="resume", round=0)
        resumed, second, _, after = asyncio.run(session(binary, project, env,
                [f"--session={ready['session']}", "--continue", "--jsonl"]))
        assert resumed["resumed_from_checkpoint"] and second["task_id"] == first["task_id"]
        assert any(e["type"] == "assistant_message" and e["content"] == "Reopened the repaired project."
                   for e in after)
        sources = [e["directive"] for e in events + after if e["type"] == "model_dispatch_recorded_v1"]
        assert sources and sources[0]["task_id"] == first["task_id"] and all(s == sources[0] for s in sources)
        reopened = review(ready["session"])
        assert reopened["answer"]["text"] == "Reopened the repaired project."
        assert reopened["answer"]["addresses_current_instruction"]
        assert reopened["writes"][0]["status"] == "matches_write"
        assert reopened["checks"][0]["source_status"] == "matches_observed_inputs", reopened
        old_trace = state / "traces" / f"{ready['snapshot']['run_id']}.jsonl"
        kept = old_trace.with_suffix(".held")
        old_trace.rename(kept)
        try:
            incomplete = review(ready["session"])
            assert incomplete["history"] == "missing", incomplete
            assert not incomplete["checks"] and not incomplete["writes"]
            assert incomplete["answer"]["text"] == "Reopened the repaired project."
        finally:
            kept.rename(old_trace)
        assert ready["session"] in json.loads(command("--list-sessions").stdout)["sessions"]
        model.update(mode="deny", round=0)
        denied = command("Try to write unapproved.txt.", input_text="yes\n")
        assert denied.stdout.strip() == "The write was denied." and not (project / "unapproved.txt").exists()
        names = json.loads(command("--list-sessions").stdout)["sessions"]
        denied_name, = [name for name in names if name != ready["session"]]
        assert f"Session {denied_name}" in denied.stderr.splitlines()
        traces = Path(ready["state_dir"]).parent / denied_name / "traces"
        denials = [json.loads(line)["event"] for path in traces.glob("*.jsonl")
                   for line in path.read_text(encoding="utf8").splitlines()]
        assert any(e["type"] == "tool_finished" and e["output"]["tool_name"] == "fs.write" and
                   e["output"]["metadata"].get("failure_class") == "approval_denied" for e in denials)
        reply_only = review(denied_name)
        assert reply_only["answer"]["text"] == "The write was denied."
        assert reply_only["task_status"] == "active" and not reply_only["writes"] and not reply_only["checks"]
        if os.name == "posix":
            terminal_project = root / "terminal-project"
            terminal_project.mkdir()
            for allow in (False, True):
                terminal_check(binary, terminal_project, env, model, allow)
        comparison_calls = comparison_project(binary, root, offline_env)
        read_reviews = read_only_review(binary, root, offline_env)
        return {"project": "Node", "first_instruction_created_profile": True, "recipe": RECIPE, "approvals": len(approvals),
                "checks": checks, "delivered": first["delivered"], "completed": first["completed"],
                "same_task_after_restart": True, "piped_approval_denied": True,
                "offline_review_source_change_and_missing_trace": True,
                "posix_terminal_checked": os.name == "posix",
                "read_only_reviews": read_reviews,
                "local_requests": model["calls"] + comparison_calls + sum(row["calls"] for row in read_reviews.values()),
                "supplier_requests": 0,
                "comparison_cold_repair_and_stale_receipt": True}


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    print(json.dumps(run(parser.parse_args().binary.resolve(strict=True))))
