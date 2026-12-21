"""Compare ordinary and model-selected note order in fresh local agent-session processes."""
import argparse
import asyncio
from hashlib import sha256
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
from pathlib import Path
import sys
import tempfile
from threading import Thread

from memory_watch_loopback import message_data, require
from product_trial import native_profile, native_turn, write_json
from terminal_bench_pilot.credential_relay import CredentialRelay


ACTION = "Compare both observations before changing the parser."
GOAL = "Investigate the current behavior."
LINKS = [{"id": "exception", "revision": 1}, {"id": "rule", "revision": 1}]


def prepare(selected):
    calls = [
        ("fs.read", "read-contract", {"path": "contract.txt"}),
        ("fs.read", "read-edge", {"path": "edge.txt"}),
        ("capability.manage", "load", {"op": "load", "name": "task.notes"}),
    ]
    for name in ["rule", "exception", "a1", "a2", "a3", "a4", "a5"]:
        source = "read-edge" if name == "exception" else "read-contract"
        calls.append(("task.notes", "save-" + name, {
            "id": name, "op": "put", "kind": "finding", "scope": "sources",
            "text": f"Finding for {name} at edition one.", "expected_revision": 0,
            "evidence_call_ids": [source],
        }))
    final = {"base_anchor_revision": 0, "next_action": ACTION,
             "execution_disposition": {"kind": "ready_for_review", "reason": "Recorded observations.",
                                       "evidence_call_ids": ["read-contract", "read-edge"]},
             "final_answer": "Initial observations recorded."}
    if selected:
        final["resume_notes"] = LINKS
    calls.append(("task.manage", "handoff", final))
    return calls


class LocalChat(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def do_POST(self):
        require(self.path == "/v1/chat/completions", self.path)
        raw = self.rfile.read(int(self.headers["Content-Length"]))
        request = json.loads(raw)
        require(request["stream"], "streamed chat required")
        s = self.server
        messages = request["messages"]
        tools = {t["function"]["name"].replace("_", "."): t["function"]["name"]
                 for t in request.get("tools", [])}
        manage = next((t["function"] for t in request.get("tools", [])
                       if t["function"]["name"].replace("_", ".") == "task.manage"), None)
        user = list(message_data(messages))
        notes = [row for data in user for row in data.get("task_notes", [])]
        cards = [data for data in user if "resume_notes" in data and "needs_review" in data]
        require(len(cards) <= 1, "duplicate handoff")
        require(all(ACTION not in str(m.get("content")) and "resume_notes" not in str(m.get("content"))
                    for m in messages if m["role"] == "system"), "proposal became a system instruction")
        calls = []
        if s.actions:
            name, call_id, arguments = s.actions.pop(0)
            require(name in tools, f"missing {name} from {sorted(tools)}")
            calls.append({"index": 0, "type": "function", "id": call_id,
                          "function": {"name": tools[name], "arguments": json.dumps(arguments)}})
        text = [str(m.get("content")) for m in messages if m["role"] == "user"]
        s.records.append({
            "bytes": len(raw), "tools_sha256": sha256(json.dumps(request.get("tools", []), sort_keys=True).encode()).hexdigest(),
            "resume_notes_available": bool(manage and "resume_notes" in manage["parameters"]["properties"]),
            "notes": [n["id"] for n in notes], "claims": [n["id"] for n in notes if "claim" in n],
            "has_action": any(ACTION in m for m in text),
            "old_action": any("Earlier next action" in m and ACTION in m for m in text),
            "handoff": cards[0] if cards else None,
        })
        delta = {"role": "assistant", **({"tool_calls": calls} if calls else {"content": "Review finished."})}
        # The two bounded ledger trials use a larger, fully settled final
        # seed response to leave an exact allowance at cold resume.
        reported = 22000 if s.phase == "book" and len(s.records) == 11 else 1000
        frames = [
            {"choices": [{"index": 0, "delta": delta, "finish_reason": None}]},
            {"choices": [{"index": 0, "delta": {}, "finish_reason": "tool_calls" if calls else "stop"}]},
            {"choices": [], "usage": {"prompt_tokens": reported, "completion_tokens": 50, "total_tokens": reported + 50}},
        ]
        events = [json.dumps(dict(frame, id=f"test-{s.phase}-{len(s.records)}", object="chat.completion.chunk",
                                  model=request["model"])) for frame in frames]
        body = "".join(f"data: {event}\n\n" for event in [*events, "[DONE]"]).encode()
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)


async def exercise(binary, root, server, mode):
    selected = mode == "selected"
    project = root / "project"
    project.mkdir(parents=True)
    (project / "contract.txt").write_text("All batches are accepted.\n", encoding="utf8")
    edge = project / "edge.txt"
    edge.write_text("Empty batches require a reason.\n", encoding="utf8")
    profile = native_profile(root, project, f"http://127.0.0.1:{server.server_port}/v1", "local-model")
    settings = json.loads(profile.read_bytes())
    settings["environment"]["FOCUS_AGENT_MEMORY_AUTONOMY"] = "0" if mode == "off" else "1"
    write_json(profile, settings)
    task = None
    runs = {}
    for phase in ["seed", "resume", "changed"]:
        if phase == "changed":
            edge.write_text("Empty batches are rejected.\n", encoding="utf8")
        directory = root / phase
        directory.mkdir()
        server.phase, server.records = phase, []
        server.actions = prepare(selected) if phase == "seed" else []
        receipt = await native_turn(binary, directory, project, profile, "local-fixture", "owner",
                                    GOAL, lambda tool, _: tool in {"task.manage", "task.notes", "fs.read", "capability.manage"},
                                    expected_task=task, continued=task is not None, timeout=60)
        task = receipt["task_id"]
        events = [row["event"] for row in receipt["events"]]
        tools = [e["output"] for e in events if e["type"] == "tool_finished"]
        require(all(o["ok"] for o in tools), (phase, [o["summary"][:128] for o in tools if not o["ok"]]))
        require(not server.actions and receipt["code"] == 0 and any(e["type"] == "turn_completed" for e in events),
                (phase, receipt["code"], [e["type"] for e in events[-12:]]))
        require(not any(e["type"] == "task_completed" for e in events), "ordinary reply closed the task")
        first = server.records[0]
        if phase == "seed":
            require(first["resume_notes_available"] == (mode != "off"), "incorrect tool opt-in")
            require(len(server.records) == len(prepare(selected)), "extra closing request")
            final = tools[-1]["metadata"]
            require(final["final_answer_submitted"] and final["anchor_revision"] == 1, "no closing CAS")
            require(final.get("resume_notes") == (LINKS if selected else None), "wrong accepted references")
            require(any(e["type"] == "assistant_message" and e["content"] == "Initial observations recorded."
                        for e in events), "closing answer was not delivered")
        else:
            require(first["has_action"] and not tools, f"{phase}: missing proposal or unexpected reread")
            require(all(r["handoff"] is None for r in server.records[1:]), "repeated handoff")
            if selected:
                card = first["handoff"]
                require(card and card["advisory_only"] and card["needs_review"] == (phase == "changed"), first)
                require(first["notes"][:2] == ["exception", "rule"], first)
                require(first["old_action"] == (phase == "changed"), first)
                require(("exception" in first["claims"]) == (phase == "resume"), first)
                require("rule" in first["claims"], first)
            else:
                require(not first["handoff"] and first["notes"] == ["a5", "a4", "a3", "a2"], first)
        runs[phase] = {"requests": len(server.records), "file_reads": sum(o["tool_name"] == "fs.read" for o in tools),
                       "turn_completed": True, "first": first,
                       "model_rounds": [e["model_round"] for e in events if e["type"] == "model_started"]}
    return runs


async def invalid_close(binary, root, server):
    project = root / "project"
    project.mkdir(parents=True)
    (project / "contract.txt").write_text("Test data.", encoding="utf8")
    profile = native_profile(root, project, f"http://127.0.0.1:{server.server_port}/v1", "local-model")
    settings = json.loads(profile.read_bytes())
    settings["environment"]["FOCUS_AGENT_MEMORY_AUTONOMY"] = "1"
    write_json(profile, settings)
    server.phase, server.records = "invalid", []
    server.actions = [prepare(True)[0], prepare(True)[-1]]
    server.actions[-1][2]["execution_disposition"]["evidence_call_ids"] = ["read-contract"]
    result = await native_turn(binary, root, project, profile, "local-fixture", "owner", GOAL,
                               lambda tool, _: tool in {"fs.read", "task.manage"}, timeout=45)
    events = [row["event"] for row in result["events"]]
    outcome, = [e["output"] for e in events if e["type"] == "tool_finished"
                and e["output"]["tool_name"] == "task.manage"]
    require(not outcome["ok"] and outcome["metadata"].get("execution_disposition_accepted") is False,
            "invalid selection accepted")
    require(not any(r["has_action"] for r in server.records), "rejected next action became active")
    require(not any(e["type"] == "task_anchor_changed" for e in events), "partial progress commit")
    answers = [e["content"] for e in events if e["type"] == "assistant_message"]
    require(answers == ["Review finished."] and result["code"] == 0, "refused closing answer escaped")
    return {"requests": len(server.records), "rejected_bad_selection": True,
            "rejected_answer_published": False, "anchor_changed": False}


async def pressure(binary, root, server, cap):
    project = root / "project"
    project.mkdir(parents=True)
    (project / "contract.txt").write_text("All batches are accepted.\n", encoding="utf8")
    edge = project / "edge.txt"
    edge.write_text("Empty batches require a reason.\n", encoding="utf8")
    relay = CredentialRelay(
        upstream=f"http://127.0.0.1:{server.server_port}/v1", credential="local-fixture",
        model="local-model", max_requests=24, max_body_bytes=98304, max_output_tokens=4096,
        max_input_tokens_total=cap, max_output_tokens_total=50000,
        attempt_ledger_path=root / "attempts.jsonl", ledger_identity=f"handoff-{cap}",
    )
    try:
        profile = native_profile(root, project, relay.base_url, "local-model")
        settings = json.loads(profile.read_bytes())
        settings["environment"].update(FOCUS_AGENT_MEMORY_AUTONOMY="1",
                                       OPENAI_CUMULATIVE_BUDGET_FEEDBACK="1",
                                       OPENAI_TRUST_RELAY_STOP_REASONS="1")
        write_json(profile, settings)
        task = None
        for phase in ["book", "tight"]:
            folder = root / phase
            folder.mkdir()
            server.phase, server.records = phase, []
            if phase == "book":
                server.actions = prepare(True)
            else:
                edge.write_text("Empty batches are rejected.\n", encoding="utf8")
                server.actions = [("task.manage", "stop", {
                    "base_anchor_revision": 1,
                    "execution_disposition": {"kind": "needs_user_input", "reason": "Resolve the changed condition."},
                    "final_answer": "Confirm the changed condition.",
                })]
            result = await native_turn(binary, folder, project, profile, relay.token, "owner", GOAL,
                                       lambda tool, _: tool in {"fs.read", "task.manage", "task.notes", "capability.manage"},
                                       expected_task=task, continued=task is not None, timeout=60)
            task = result["task_id"]
            events = [e["event"] for e in result["events"]]
            require(result["code"] == 0 and any(e["type"] == "turn_completed" for e in events),
                    (phase, result["code"], [(e["type"], e.get("message","")[:106]) for e in events[-11:]]))
    finally:
        relay.close()
        relay.save_receipt(root / "receipt.json")
    receipt = json.loads((root / "receipt.json").read_bytes())
    first, = server.records
    attempts = receipt["attempts"]
    require(receipt["relay_closed"] and receipt["active_calls_after_close"] == 0, "open relay")
    require(len(attempts) == 12 and all(t["state"] == "completed" for t in attempts)
            and not receipt["budget_unknown"] and not receipt["rejections"], "unsettled budget")
    committed = sum(t["input_tokens"] for t in attempts[:-1])
    reserve = attempts[-1]["input_tokens_reservation"]
    require(committed == 32000 and reserve == first["bytes"] + 4096 and reserve <= cap - committed,
            "unexpected input reservation")
    require(first["old_action"] and "exception" not in first["claims"], "stale advice under pressure")
    require(first["notes"][:2] == ["exception", "rule"] and "rule" in first["claims"], first)
    require(bool(first["handoff"]) == (cap == 54200), "unexpected packing result")
    require(any(e["type"] == "assistant_message" and e["content"] == "Confirm the changed condition."
                for e in events), "missing public reply")
    return {"requests": len(attempts), "remaining_before_resume": cap - committed,
            "reservation": reserve, "body_bytes": first["bytes"], "handoff": bool(first["handoff"]),
            "old_action": first["old_action"], "claims": first["claims"], "turn_completed": True}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, required=True)
    parser.add_argument("--output", type=Path, required=True)
    args = parser.parse_args()
    args.output.mkdir(parents=True, exist_ok=False)
    binary = args.binary.resolve(strict=True)
    with ThreadingHTTPServer(("127.0.0.1", 0), LocalChat) as server:
        thread = Thread(target=server.serve_forever, daemon=True)
        thread.start()
        try:
            temp = Path(tempfile.gettempdir()).resolve()
            prefix = "\\\\?\\" if sys.platform == "win32" and temp.drive.endswith(":") else ""
            with tempfile.TemporaryDirectory(dir=prefix + str(temp)) as folder:
                root = Path(folder.removeprefix(prefix))
                off = asyncio.run(exercise(binary, root / "noopt", server, "off"))
                control = asyncio.run(exercise(binary, root / "plain", server, "control"))
                selected = asyncio.run(exercise(binary, root / "links", server, "selected"))
                rejected = asyncio.run(invalid_close(binary, root / "wrong", server))
                for phase in control:
                    require(control[phase]["first"]["tools_sha256"] == selected[phase]["first"]["tools_sha256"],
                            f"{phase}: different parent tool sets")
                metered = {str(cap): asyncio.run(pressure(binary, root / str(cap), server, cap))
                           for cap in (53750, 54200)}
                write_json(args.output / "summary.json", {"off": off, "control": control, "selected": selected,
                           "invalid": rejected, "metered": metered,
                           "provider_requests": 0, "usage": "synthetic"})
        finally:
            server.shutdown()
            thread.join()


if __name__ == "__main__":
    main()
