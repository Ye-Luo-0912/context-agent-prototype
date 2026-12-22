"""Check watched task notes and shared revisions via local agent-session processes."""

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


SOURCE = "routing.txt"
NOTE = "site-selection"
QUESTION = "Investigate the current condition and retain any useful observation."
AVAILABILITY = "Is project memory evidence still available?"


def require(value, description):
    if not value:
        raise AssertionError(description)


def claim(site):
    return f"Route to the {site} site only while the recorded rule is active."


def record(site, revision, paths, decision=False):
    if decision:
        return dict(op="decision", id=NOTE, expected_revision=revision, scope="sources",
                    text=claim(site), applies_when=f"site={site} in the active routing rule",
                    rejected="route unconditionally", attention="watch", evidence_paths=paths)
    return dict(op="put", id=NOTE, expected_revision=revision, kind="finding", scope="sources",
                text=claim(site), attention="watch", evidence_paths=paths)


def lookup(memory_id):
    return dict(op="search", query=memory_id, limit=1, view="summary")


def message_data(messages):
    for message in messages:
        if message["role"] != "user":
            continue
        try:
            data = json.loads(message["content"])
        except (TypeError, json.JSONDecodeError):
            continue
        if isinstance(data, dict):
            yield data


class LocalChat(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def do_POST(self):
        require(self.path == "/v1/chat/completions", self.path)
        raw = self.rfile.read(int(self.headers["Content-Length"]))
        request = json.loads(raw)
        require(request["stream"], "expected a streamed request")
        tools = {t["function"]["name"].replace("_", "."): t["function"]["name"]
                 for t in request.get("tools", [])}
        server = self.server
        index = len(server.requests)
        user = list(message_data(request["messages"]))
        notes = [row for m in user for row in m.get("task_notes", []) if row.get("id") == NOTE]
        cards = [m for m in user if m.get("id") == NOTE and "stage" in m]
        require(len(cards) <= 1, "duplicate change notice")
        card = cards[0] if cards else {}
        stage = card.get("stage")
        require(not card or "task.notes" in tools, "unavailable note operation")
        require("claim" not in card, "old assertion leaked into source change notice")
        calls = []
        if server.actions:
            name, args = server.actions[0]
            if name not in tools:
                require("capability.manage" in tools and index < 10, f"missing {name}")
                name, args = "capability.manage", {"op": "load", "name": name}
            else:
                server.actions.pop(0)
                if args == "from_index":
                    require(stage == "inspect_sources" and card["changed"] == [SOURCE], "no change notice")
                    args = card.get("project_lookup")
                    require(args == lookup(server.memory_id), "wrong publication address")
                elif args == "from_reads":
                    require(stage == "review_revision" and card["evidence_paths"] == [SOURCE],
                            "revision was not grounded in a visible read")
                    args = record("APAC", card["expected_revision"], card["evidence_paths"], server.decision)
            if name == "task.notes" and args.get("op") == "decision":
                operation = next(t["function"] for t in request["tools"] if t["function"]["name"] == tools[name])
                require("decision" in operation["parameters"]["properties"]["op"]["enum"], "unoffered decision")
            calls.append({"type": "function", "index": 0, "id": f"call-{server.phase}-{index}",
                          "function": {"name": tools[name], "arguments": json.dumps(args)}})
        server.requests.append({
            "bytes": len(raw), "watch_stage": stage, "claim_in_task_notes": any("claim" in n for n in notes),
            "old_claim_in_messages": any(claim("EU") in str(m.get("content")) for m in request["messages"]),
            "card_bytes": len(json.dumps(card, ensure_ascii=False, separators=(",", ":")).encode()) if card else 0,
            "sent_tool": name if calls else None,
            "tools_sha256": sha256(json.dumps(request.get("tools", []), sort_keys=True).encode()).hexdigest(),
        })
        delta = {"role": "assistant", **({"tool_calls": calls} if calls else {"content": server.answer})}
        frames = [
            {"choices": [{"index": 0, "delta": delta, "finish_reason": None}]},
            {"choices": [{"index": 0, "delta": {}, "finish_reason": "tool_calls" if calls else "stop"}]},
            {"choices": [], "usage": {"prompt_tokens": 1000, "completion_tokens": 50, "total_tokens": 1050}},
        ]
        events = [json.dumps(dict(frame, id=f"local-{server.phase}-{index}",
                                  object="chat.completion.chunk", model=request["model"])) for frame in frames]
        body = "".join(f"data: {event}\n\n" for event in [*events, "[DONE]"]).encode()
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)


async def exercise(binary, root, server, preference, decision=False):
    server.decision = decision
    root.mkdir()
    project = root / "project"
    project.mkdir()
    source = project / SOURCE
    source.write_text("site=EU\n", encoding="utf8")
    profile = native_profile(root, project, f"http://127.0.0.1:{server.server_port}/v1", "local-model",
                             memory=True)
    settings = json.loads(profile.read_bytes())
    settings["environment"]["FOCUS_AGENT_MEMORY_AUTONOMY"] = "1"
    if decision:
        settings["environment"]["FOCUS_AGENT_DECISION_NOTES"] = "1"
    write_json(profile, settings)
    runs = {}
    owner_task = None

    async def turn(phase, actions, reader=False):
        nonlocal owner_task
        directory = root / phase
        directory.mkdir()
        server.requests, server.actions = [], list(actions)
        server.answer, server.phase = f"Recorded {phase}.", phase
        resume = not reader and owner_task is not None
        result = await native_turn(binary, directory, project, profile, "local-fixture",
                                   phase if reader else "owner", AVAILABILITY if reader else QUESTION,
                                   lambda name, _: name in {"capability.manage", "task.notes", "fs.read", "project.memory"},
                                   expected_task=owner_task if resume else None, continued=resume, timeout=60)
        if not reader:
            owner_task = result["task_id"]
        events = [row["event"] for row in result["events"]]
        outputs = [e["output"] for e in events if e["type"] == "tool_finished"]
        require(all(o["ok"] for o in outputs), (phase, [(o["tool_name"], o["summary"][:100]) for o in outputs]))
        require(result["code"] == 0 and not server.actions and any(e["type"] == "turn_completed" for e in events)
                and any(e["type"] == "assistant_message" and e["content"] == server.answer for e in events),
                (phase, result["code"], [e["type"] for e in events[-8:]]))
        stages = [r["watch_stage"] for r in server.requests if r["watch_stage"]]
        if preference == "watch":
            require(not any(r["claim_in_task_notes"] for r in server.requests), f"{phase}: unrequested claim")
            if phase in ("quiet", "repeat", "change"):
                require(not server.requests[0]["old_claim_in_messages"], f"{phase}: old claim on entry")
        if phase in ("quiet", "repeat"):
            require(len(server.requests) == 1, "unexpected extra decision on unchanged evidence")
            require(server.requests[0]["claim_in_task_notes"] == (preference == "auto"),
                    "unchanged observation did not follow its requested preference")
        expected = ["inspect_sources", "review_revision"] if phase == "change" else []
        require(stages == expected, (phase, stages))
        runs[phase] = {"requests": server.requests, "completed": True, "continued": resume,
                       "note_events": sum(e["type"] == "task_note_recorded" for e in events),
                       "project_writes": [o["metadata"]["state"] for o in outputs
                                          if o["tool_name"] == "project.memory" and "state" in o["metadata"]]}
        return outputs

    async def read_shared(phase, revision, status, site):
        outputs = await turn(phase, [("project.memory", lookup(server.memory_id))], reader=True)
        response = json.loads(outputs[-1]["model_content"])
        require(response["advisory_only"], "project evidence was not advisory")
        hit, = response["matches"]
        expected_claim = claim(site)
        if decision:
            expected_claim += (f"\nApplies when site={site} in the active routing rule"
                               "\nRejected alternative — route unconditionally")
        require(hit["memory_id"] == server.memory_id and hit["note_revision"] == revision
                and hit["applicability"] == "source_bound" and hit["status"] == status
                and hit["claim"] == expected_claim, (phase, hit["status"]))
        runs[phase]["lookup"] = {"revision": revision, "status": status, "site": site}

    read = ("fs.read", {"path": SOURCE})

    def publish(n):
        return "project.memory", dict(op="publish", id=NOTE, expected_revision=n)

    initial = record("EU", 0, [SOURCE], decision)
    initial["attention"] = preference
    saved = await turn("seed", [read, ("task.notes", initial), publish(1)])
    server.memory_id = saved[-1]["metadata"]["memory_id"]
    await read_shared("current", 1, "sources_unchanged", "EU")
    (project / "other.txt").write_text("unrelated change\n", encoding="utf8")
    await turn("quiet", [])
    await turn("repeat", [])
    if preference == "auto":
        return runs
    source.write_text("site=APAC\n", encoding="utf8")
    changed = await turn("change", [("project.memory", "from_index"), read, ("task.notes", "from_reads")])
    require(changed[-1]["metadata"]["revision"] == 2 and not runs["change"]["project_writes"], "draft changed project")
    await read_shared("stale", 1, "source_changed", "EU")
    updated = await turn("share", [publish(2)])
    require(updated[-1]["metadata"]["memory_id"] == server.memory_id, "new publication identity")
    await read_shared("updated", 2, "sources_unchanged", "APAC")
    await turn("settled", [])
    return runs


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, required=True)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--decisions", action="store_true")
    args = parser.parse_args()
    binary = args.binary.resolve(strict=True)
    args.output.mkdir(parents=True, exist_ok=False)
    with ThreadingHTTPServer(("127.0.0.1", 0), LocalChat) as server:
        thread = Thread(target=server.serve_forever, daemon=True)
        thread.start()
        try:
            temp = Path(tempfile.gettempdir()).resolve()
            prefix = "\\\\?\\" if sys.platform == "win32" and temp.drive.endswith(":") else ""
            with tempfile.TemporaryDirectory(dir=prefix + str(temp)) as folder:
                root = Path(folder.removeprefix(prefix))
                control = asyncio.run(exercise(binary, root / "plain", server, "auto"))
                watched = asyncio.run(exercise(binary, root / "watch", server, "watch"))
                for phase in ("quiet", "repeat"):
                    a, b = (arm[phase]["requests"][0] for arm in (control, watched))
                    require(a["tools_sha256"] == b["tools_sha256"], "tool set drifted on quiet resume")
                result = {"mode": "local_scripted_chat_sse", "provider_requests": 0,
                          "usage": "synthetic", "auto": control, "watch": watched}
                if args.decisions:
                    result["decision"] = asyncio.run(exercise(binary, root / "decision", server, "watch", True))
            write_json(args.output / "summary.json", result)
        finally:
            server.shutdown()
            thread.join()


if __name__ == "__main__":
    main()
