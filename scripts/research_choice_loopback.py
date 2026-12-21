"""Exercise parent-selected research through agent-session and a local scripted Chat server."""

import argparse
import asyncio
from hashlib import sha256
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
from pathlib import Path
import sys
import tempfile
from threading import Thread

from product_trial import native_profile, native_turn, write_json
from terminal_bench_pilot.credential_relay import CredentialRelay


INSTRUCTION = "Parent-only ticket 304. State which site uses the route."
QUESTION = "Which site uses this route?"
SOURCES = ["routes.txt", "unrelated.txt"]
HANDOFF = "READ-ONLY RESEARCH HANDOFF"


def require(condition, message):
    if not condition:
        raise AssertionError(message)


class Chat(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def do_POST(self):
        require(self.path == "/v1/chat/completions", self.path)
        raw = self.rfile.read(int(self.headers["Content-Length"]))
        request = json.loads(raw)
        require(request["stream"], "expected SSE")
        tools = {tool["function"]["name"].replace("_", "."): tool["function"]["name"]
                 for tool in request.get("tools", [])}
        messages = request["messages"]
        content = "\n".join(str(m.get("content", "")) for m in messages)
        is_child = "research.read" in tools
        report = [m for m in messages if m["role"] == "user" and HANDOFF in str(m.get("content"))]
        scope = [m for m in messages if m["role"] == "user" and "available_paths" in str(m.get("content"))]
        s = self.server
        i = len(s.records)
        s.records.append({
            "role": "child" if is_child else "parent",
            "bytes": len(raw),
            "tools_sha256": sha256(json.dumps(request.get("tools", []), sort_keys=True).encode()).hexdigest(),
            "can_request": "research.request" in tools,
            "scope_shown": bool(scope),
            "budget_decline": any(m["role"] == "user" and "shared_provider_budget" in str(m.get("content"))
                                  for m in messages),
            "handoff": bool(report),
            "site": next((site for site in ("EU", "APAC")
                          if any(f"Finding: {site}" in m["content"] for m in report)), None),
        })
        require("OUTSIDE_BODY" not in content, "excluded file body reached model")
        calls = []

        def call(name, arguments):
            require(name in tools, f"{name} missing from {sorted(tools)}")
            calls.append({"index": len(calls), "type": "function", "id": f"test-{i}-{len(calls)}",
                          "function": {"name": tools[name], "arguments": json.dumps(arguments)}})

        if is_child:
            require(set(tools) == {"research.read"}, "child received other tools")
            require(INSTRUCTION not in content and QUESTION in content, "question isolation")
            if not any(m["role"] == "tool" for m in messages):
                require(SOURCES[1] not in content, "unselected path reached child")
                call("research.read", {"path": SOURCES[0], "start_line": 1})
                call("research.read", {"path": SOURCES[1], "start_line": 1})
            else:
                require(f"RULE={s.site}" in content, "child did not receive expected source")
            answer = f"Finding: {s.site} (routes.txt line 1)."
        else:
            if i == 0 and s.propose and not report:
                require(scope and all(path in scope[0]["content"] for path in SOURCES), "missing scope")
                call("research.request", {"question": QUESTION, "paths": [SOURCES[0]], "max_decisions": 3})
            answer = "Parent reply." if not report else "Parent reply using " + str(s.records[-1]["site"])

        delta = {"role": "assistant", **({"tool_calls": calls} if calls else {"content": answer})}
        frames = [
            {"choices": [{"index": 0, "delta": delta, "finish_reason": None}]},
            {"choices": [{"index": 0, "delta": {}, "finish_reason": "tool_calls" if calls else "stop"}]},
            {"choices": [], "usage": {"prompt_tokens": 1000, "completion_tokens": 50, "total_tokens": 1050}},
        ]
        events = [json.dumps(dict(frame, id=f"fixture-{i}", object="chat.completion.chunk",
                                  model=request["model"])) for frame in frames]
        body = "".join(f"data: {event}\n\n" for event in [*events, "[DONE]"]).encode()
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)


async def run(binary, root, server):
    project = root / "project"
    project.mkdir()
    (project / SOURCES[1]).write_text("OUTSIDE_BODY\n", encoding="utf8")
    endpoint = f"http://127.0.0.1:{server.server_port}/v1"
    profile = native_profile(root, project, endpoint, "local-model")
    settings = json.loads(profile.read_bytes())
    original = settings["environment"].copy()
    results = {}
    task_id = None
    # The operator profile has two final review rounds. A continuation
    # shares the same task and cannot mint a fresh review allowance.
    for name, expected, site in [("off", "PPP", "EU"), ("solo", "PPP", "EU"),
                                 ("delegate", "PCCPPP", "EU"), ("resume", "P", "EU"),
                                 ("changed", "PCCP", "APAC"), ("new_scope", "P", "APAC")]:
        directory = root / name
        directory.mkdir()
        server.records, server.propose, server.site = [], name in ("delegate", "resume", "changed"), site
        if name not in ("resume", "new_scope"):
            (project / SOURCES[0]).write_text(f"RULE={site}\n", encoding="utf8")
        if name != "off":
            # The scope changes on an unselected path only. A saved subset
            # cannot stand in for the original operator scope.
            paths = SOURCES[:1] if name == "new_scope" else SOURCES
            settings["environment"] = dict(original, FOCUS_AGENT_RESEARCH_MODE="dynamic",
                                           FOCUS_AGENT_RESEARCH_DISPATCH="model",
                                           FOCUS_AGENT_RESEARCH_PATHS=json.dumps(paths))
            write_json(profile, settings)
        continued = name in ("resume", "changed", "new_scope")
        receipt = await native_turn(binary, directory, project, profile, "local-fixture",
                                    name if name in ("off", "solo") else "choice", INSTRUCTION,
                                    lambda tool, _: tool in {"research.read", "research.request"},
                                    expected_task=task_id if continued else None,
                                    continued=continued, timeout=45)
        events = [row["event"] for row in receipt["events"]]
        task_id = receipt["task_id"]
        sequence = "".join(r["role"][0].upper() for r in server.records)
        require(sequence == expected, f"{name}: expected {expected}, got {sequence}")
        last = server.records[-1]
        require(last["site"] == (site if server.propose else None), f"{name}: handoff source mismatch")
        require(server.records[0]["can_request"] == (name not in ("off", "resume")),
                f"{name}: incorrect initial tool exposure")
        require(server.records[0]["scope_shown"] == server.records[0]["can_request"],
                f"{name}: scope and tool do not match")
        if name == "delegate":
            require(all(r["site"] == site for r in server.records[3:]), "handoff lost at final review")
        require(all(not r["can_request"] for r in server.records if r["handoff"]), "repeat offer")
        accepted = [e["output"] for e in events if e["type"] == "tool_finished"
                    and e["output"]["tool_name"] == "research.request"]
        require(len(accepted) == int(name in ("delegate", "changed"))
                and all(o["ok"] and o["metadata"]["status"] == "requested" for o in accepted),
                f"{name}: unexpected research admission")
        require(receipt["code"] == 0 and any(e["type"] == "turn_completed" for e in events),
                f"{name}: no turn completion")
        final = f"Parent reply using {site}" if server.propose else "Parent reply."
        require(any(e["type"] == "assistant_message" and e["content"] == final
                    for e in events), f"{name}: no parent reply")
        results[name] = {"requests": server.records, "turn_completed": True, "reply": final,
                         "requests_accepted": len(accepted),
                         "parent_file_reads": sum(e["type"] == "tool_finished"
                                                  and e["output"]["tool_name"] == "fs.read" for e in events)}
        require(results[name]["parent_file_reads"] == 0, "unexpected parent file read")
    require(results["solo"]["requests"][0]["tools_sha256"] ==
            results["delegate"]["requests"][0]["tools_sha256"], "initial parent tool schemas differ")
    budget_runs = {}
    settings["environment"]["FOCUS_AGENT_RESEARCH_PATHS"] = json.dumps(SOURCES)
    for cap in (24200, 30000):
        directory = root / f"budget-{cap}"
        directory.mkdir()
        server.records, server.propose, server.site = [], True, "APAC"
        relay = CredentialRelay(
            upstream=endpoint, credential="local-fixture", model="local-model",
            max_requests=12, max_body_bytes=98304, max_output_tokens=4096,
            max_input_tokens_total=cap, max_output_tokens_total=50000,
            attempt_ledger_path=directory / "attempts.jsonl", ledger_identity=f"choice-{cap}",
        )
        try:
            settings["environment"].update(OPENAI_BASE_URL=relay.base_url,
                                           OPENAI_CUMULATIVE_BUDGET_FEEDBACK="1",
                                           OPENAI_TRUST_RELAY_STOP_REASONS="1")
            write_json(profile, settings)
            result = await native_turn(binary, directory, project, profile, relay.token,
                                       f"budget-{cap}", INSTRUCTION,
                                       lambda tool, _: tool in {"research.request", "research.read"},
                                       timeout=45)
        finally:
            relay.close()
            relay.save_receipt(directory / "receipt.json")
        receipt = json.loads((directory / "receipt.json").read_bytes())
        events = [row["event"] for row in result["events"]]
        budget_runs[cap] = {
            "requests": server.records,
            "turn_completed": any(e["type"] == "turn_completed" for e in events),
            "stop_reasons": [e["reason"] for e in events if e["type"] == "research_stopped"],
            "reservations": [a["input_tokens_reservation"] for a in receipt["attempts"]],
            "rejections": receipt["rejections"],
            "unknown_usage": receipt["budget_unknown"],
            "parent_file_reads": sum(e["type"] == "tool_finished"
                                     and e["output"]["tool_name"] == "fs.read" for e in events),
        }
        require(receipt["relay_closed"] and receipt["active_calls_after_close"] == 0,
                "relay still active")
        require(all(a["state"] == "completed" for a in receipt["attempts"]), "incomplete transfer")
        require([r["bytes"] for r in server.records] == [a["input_bytes"] for a in receipt["attempts"]],
                "request shape changed in transit")
        trial = budget_runs[cap]
        require(result["code"] == 0 and trial["turn_completed"] and not trial["rejections"]
                and not trial["unknown_usage"] and not trial["parent_file_reads"], f"{cap}: incomplete")
        require(any(e["type"] == "tool_finished" and e["output"]["tool_name"] == "research.request"
                    and e["output"]["ok"] for e in events), f"{cap}: no research request")
        sequence = "".join(r["role"][0].upper() for r in server.records)
        if cap == 24200:
            require(sequence == "PPPP" and trial["stop_reasons"] == [{"kind": "shared_provider_budget"}]
                    and server.records[1]["budget_decline"] and not any(r["handoff"] for r in server.records),
                    "tight budget did not preserve the parent")
        else:
            require(sequence == "PCCPPP" and not trial["stop_reasons"]
                    and all(r["site"] == "APAC" for r in server.records[3:]), "handoff not received")
        answer = "Parent reply." if cap == 24200 else "Parent reply using APAC"
        require(any(e["type"] == "assistant_message" and e["content"] == answer for e in events),
                f"{cap}: no final reply")
    return {"mode": "loopback_scripted_chat_sse", "usage": "synthetic",
            "provider_requests": 0, "runs": results, "budget_runs": budget_runs}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, required=True)
    parser.add_argument("--output", type=Path, required=True)
    args = parser.parse_args()
    binary = args.binary.resolve(strict=True)
    args.output.mkdir(parents=True, exist_ok=False)
    with ThreadingHTTPServer(("127.0.0.1", 0), Chat) as server:
        thread = Thread(target=server.serve_forever, daemon=True)
        thread.start()
        try:
            # Digest-named artifacts can exceed MAX_PATH. Give Python's
            # cleanup the extended path while the CLI sees the usual path.
            temp = Path(tempfile.gettempdir()).resolve()
            prefix = "\\\\?\\" if sys.platform == "win32" and temp.drive.endswith(":") else ""
            with tempfile.TemporaryDirectory(dir=prefix + str(temp)) as directory:
                result = asyncio.run(run(binary, Path(directory.removeprefix(prefix)), server))
            write_json(args.output / "summary.json", result)
        finally:
            server.shutdown()
            thread.join()


if __name__ == "__main__":
    main()
