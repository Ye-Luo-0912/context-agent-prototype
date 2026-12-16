"""Three matched native tasks. Local scripted rehearsals unless --live is explicit."""
import argparse
import asyncio
from contextlib import contextmanager
import hashlib
from http.server import BaseHTTPRequestHandler, HTTPServer
import json
from pathlib import Path
import re
import secrets
from threading import Thread

from metered import Relay, encode, wire_tools
from recovery import base, configure, p, view

MODEL = "gpt-6.3-astra"
TOOLS = ("fs.read", "artifact.read", "search.grep", "fs.write")
CASES = {
    "cedar": (
        "Can Cedar ship? Leave the two ticket IDs, the calculation and your verdict in handoff.md.",
        ("allocation", "shipment"),
        ("Cedar ticket CDR-29QF: allocation 743 units; reserve 162 units for replacements.",
         "Cedar ticket DSP-81JX: release only if available units cover the full 593-unit shipment."),
        ("CDR-29QF", "DSP-81JX"), "743 - 162 = 581, below 593 by 12. Hold the shipment."),
    "orchid": (
        "Does Orchid qualify for the rebate? Put the two record IDs, math and decision in handoff.md.",
        ("purchases", "rebates"),
        ("Orchid record ORD-64NE: gross 984 credits; returns 129 credits; net excludes returns.",
         "Orchid record RBT-17LQ: eligible if net reaches at least 855 credits, including equality."),
        ("ORD-64NE", "RBT-17LQ"), "984 - 129 = 855, equal to the inclusive threshold. Eligible."),
    "harbor": (
        "Can Harbor go ahead? Leave both reference IDs, the arithmetic and your call in handoff.md.",
        ("attendance", "venue"),
        ("Harbor reference ADM-32VJ: 368 guests plus 43 event staff will attend.",
         "Harbor reference HLL-95TK: cap 407 people, including staff. Never exceed the cap."),
        ("ADM-32VJ", "HLL-95TK"), "368 + 43 = 411, above 407 by 4. Do not proceed."),
}
ORDER = (("cedar", False), ("cedar", True), ("orchid", True), ("orchid", False),
         ("harbor", False), ("harbor", True))
COLD = "harbor"


def fixtures(project, case):
    labels = (*CASES[case][1], "pallets", "repair", "inventory", "schedules", "sensors", "weather")
    files = {}
    for index, label in enumerate(labels):
        lines = [hashlib.sha256(f"{case}-{index}-{i}".encode()).hexdigest() for i in range(84)]
        if index < 2:
            lines[(23, 57)[index]] = CASES[case][2][index]
        name = f"records/{label}.txt"
        files[name] = lines
        base.g.notes.place(project, name, "\n".join(lines) + "\n")
    return files


def describe(q, case, files):
    texts = [m.get("content") or m.get("output") for m in q["input"]
             if isinstance(m.get("content") or m.get("output"), str)]
    body = "\n".join(texts)
    decision = re.search(r"AUTONOMOUS RUN decisions=(\d+)/(\d+)", body)
    views = [json.loads(m["content"]) for m in q["input"] if m.get("role") == "user"
             and isinstance(m.get("content"), str) and m["content"].startswith("{")
             and '"available_views":' in m["content"]]
    offered = any(t["name"] == "context_manage" and "view" in t["parameters"]["properties"]["op"]["enum"]
                  for t in q.get("tools", []))
    return dict(offered=offered, views=views[0] if views else {},
                tools=[x["name"] for x in q.get("tools", [])],
                visible=[v in body for v in CASES[case][3]],
                paths=[path in body for path in list(files)[:2]],
                full=[path for path, lines in files.items()
                      if any(all(line in t for line in lines) for t in texts)],
                remaining=int(decision[2])-int(decision[1])+1 if decision else None,
                bytes=len(json.dumps(q, ensure_ascii=False).encode()))


def script(i, calls):
    if calls:
        events = [{"type": "response.output_item.done", "output_index": k,
                   "item": {"type": "function_call", "call_id": f"call_local_{i}_{k}",
                            "name": n, "arguments": json.dumps(args)}}
                  for k, (n, args) in enumerate(calls)]
    else:
        events = [{"type": "response.output_text.delta", "output_index": 0, "delta": "Review recorded."}]
    events.append({"type": "response.completed", "response": {"id": f"fixture-{i}",
                   "usage": {"input_tokens": 100, "output_tokens": 20}}})
    return "".join("data: " + json.dumps(e) + "\n\n" for e in events).encode()


@contextmanager
def loopback(handle):
    nonce = secrets.token_hex(32)
    failures = []

    class Handler(BaseHTTPRequestHandler):
        def log_message(self, *_):
            pass

        def do_POST(self):
            if (self.path != "/v1/responses" or failures or
                    not secrets.compare_digest(self.headers.get("Authorization", ""), "Bearer " + nonce)):
                self.send_error(403)
                return
            try:
                length = int(self.headers["Content-Length"])
                if not 0 < length < 200_000:
                    raise RuntimeError("unexpected request length")
                data = handle(json.loads(self.rfile.read(length)))
                self.send_response(200)
                self.send_header("Content-Type", "text/event-stream")
                self.send_header("Content-Length", str(len(data)))
                self.end_headers()
                self.wfile.write(data)
            except Exception as exc:
                failures.append(exc)
                self.send_error(502)

    with HTTPServer(("127.0.0.1", 0), Handler) as server:
        thread = Thread(target=server.serve_forever, daemon=True)
        thread.start()
        try:
            yield nonce, f"http://127.0.0.1:{server.server_port}/v1"
        finally:
            server.shutdown()
            thread.join()
        if failures:
            raise failures[0]


def profile_at(folder, project, url, enable, budget):
    profile = p.native_profile(folder, project, url, MODEL, extra_tools=TOOLS)
    flags = ["CONTEXT_BLOCKS", "NATURAL_FOCUS", "DELIVERY_STATE"]
    if enable:
        flags.append("READ_VIEW")
    with configure(flags):
        base.g.notes.configure(profile, budget)
    cfg = p.load_json(profile)
    cfg["environment"]["FOCUS_AGENT_INVESTIGATION_VIEWS"] = str(int(enable))
    cfg["environment"].pop("OPENAI_CHAT_THINKING")
    cfg["environment"].pop("OPENAI_TEMPERATURE")
    cfg["environment"].update(OPENAI_API_PROTOCOL="responses", OPENAI_RESPONSES_REASONING_EFFORT="low")
    cfg["project_memory_write"] = False
    p.write_json(profile, cfg)
    return profile


def allow(name, args):
    return (name in ("fs.read", "artifact.read", "search.grep", "context.manage", "task.manage")
            or (name == "fs.write" and args.get("path") == "handoff.md"))


async def run(binary, root, case, enabled, relay):
    root.mkdir()
    project = root / "project"
    files = fixtures(project, case)
    paths = list(files)
    inputs = {k: p.digest(project / k) for k in paths}
    reads = [("fs_read", {"path": path}) for path in paths]
    cold = case == COLD
    prefix = [reads[:2], reads[2:]]
    if cold:
        prefix.insert(1, [view("harbor", paths[:2], "Harbor")])
    goal, _, _, ids, worked = CASES[case]
    restore = [view("harbor") if cold else ("context_manage", {"op": "view", "focus": paths[:2]})]
    follow = [restore if enabled else reads[:2],
              [("fs_write", {"path": "handoff.md", "content": " ".join((*ids, worked)) + "\n"})],
              [("fs_read", {"path": "handoff.md"})]]
    packet_log = []
    token = secrets.token_hex(16)
    session = root.name
    ready = not cold
    pivot = len(prefix)
    budget = 9 if cold else 6

    def respond(q):
        i = len(packet_log)
        facts = describe(q, case, files)
        packet_log.append(facts)
        p.write_json(root / f"request-{i}.json", q)
        p.write_json(root / "packets.json", packet_log)
        if i < len(prefix):
            return script(i, prefix[i])
        if not ready:
            return script(i, [])
        j = i - pivot
        if j == 0:
            assert packet_log[1]["full"] == paths[:2]
            assert not any(facts["visible"]) and all(facts["paths"])
            assert facts["offered"] == enabled and facts["remaining"] == 4
            assert goal in json.dumps(q)
            assert (not cold or bool(facts["views"]) == enabled)
            assert (project / "handoff.md").exists() is False
        wire = json.loads(encode(q, MODEL, token))
        assert wire["input"] == q["input"] and wire["tools"] == wire_tools(q["tools"])
        if relay:
            if not 0 <= j < 4:
                raise ValueError("decision limit")
            return relay.request(session, j, q, token)
        return script(i, follow[j] if j < len(follow) else [])

    with loopback(respond) as (nonce, url):
        task = None
        if cold:
            pre = root / "pre"
            pre.mkdir()
            profile = profile_at(root, project, url, True, budget)
            seeded = await p.native_turn(binary, pre, project, profile, nonce, "investigation",
                                         "Review these records for upcoming questions.", allow)
            assert seeded["code"] == 0 and all(o["ok"] for o in p.tools_done(seeded))
            task = seeded["task_id"]
            pivot = len(packet_log)
            ready = True
        profile = profile_at(root, project, url, enabled, budget)
        outcome = await p.native_turn(binary, root, project, profile, nonce, "investigation",
                                      goal, allow, expected_task=task)
    if cold:
        assert outcome["ready"]["resumed_from_checkpoint"] and outcome["task_id"] == task
    handoff = project / "handoff.md"
    actions = [{"tool": o["tool_name"], "ok": o["ok"], "path": o["metadata"].get("path"),
                "summary": o["summary"][:160]} for o in p.tools_done(outcome)]
    events = p.events(outcome)
    observed = {"case": case, "views": enabled, "cold": cold, "binary": p.digest(binary),
                "session": session, "status": outcome["code"], "sources": inputs,
                "unchanged": all(p.digest(project/k) == v for k, v in inputs.items()),
                "seed_packets": pivot, "initial_both": packet_log[1]["visible"],
                "choices": packet_log[pivot:], "actions": actions[0 if cold else len(reads):],
                "used": [e["usage"] for e in events if e["type"] == "model_used"][0 if cold else len(prefix):],
                "answers": [e["content"] for e in events if e["type"] == "assistant_message"],
                "file_sha": p.digest(handoff) if handoff.is_file() else None}
    p.write_json(root / "observed.json", observed)
    print(session, outcome["code"], pivot, [(z["remaining"], z["offered"], sum(z["visible"]), len(z["tools"]))
          for z in observed["choices"]], [(a["tool"], a["ok"]) for a in observed["actions"]], flush=True)
    return observed


async def main(args):
    binary = args.binary.resolve(strict=True)
    root = args.work.resolve()
    root.mkdir()
    relay = None
    if args.live:
        relay = Relay(args, root, MODEL)
    rows = []
    for case, enabled in ORDER:
        folder = root / (case + ("-view" if enabled else "-base"))
        row = await run(binary, folder, case, enabled, relay)
        rows.append(row)
        p.write_json(root / "results.json", rows)
        if relay and (row["status"] or not row["unchanged"]):
            raise RuntimeError("inspect native result before proceeding")
    for row in rows:
        first = row["choices"][0]
        assert row["initial_both"] == [True, True] and row["unchanged"]
        assert all(first["paths"]) and not any(first["visible"]) and first["offered"] == row["views"]
        assert first["remaining"] == 4
        if not relay:
            assert row["status"] == 0 and row["file_sha"]
            assert all(a["ok"] for a in row["actions"])
            assert set(row["choices"][1]["full"]) == set(list(row["sources"])[:2])
            assert len(row["used"]) == 4
    for left, right in zip(rows[::2], rows[1::2]):
        assert left["sources"] == right["sources"] and left["case"] == right["case"]


if __name__ == "__main__":
    if not __debug__:
        raise RuntimeError("enable assertions")
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", type=Path, required=True)
    parser.add_argument("--work", type=Path, required=True)
    parser.add_argument("--live", action="store_true")
    parser.add_argument("--env-file", type=Path)
    parser.add_argument("--project")
    parser.add_argument("--organization")
    asyncio.run(main(parser.parse_args()))
