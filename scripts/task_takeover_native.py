"""Cold takeover after an accepted read and cancellation at write approval."""
import argparse
import asyncio
from collections import Counter
from contextlib import contextmanager
import http.client
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import re
import sys
from pathlib import Path
from threading import Thread
from urllib.parse import urlsplit

from context_evidence_native import PYTHON, write_project
from product_trial import inspect, native_profile, native_turn, write_json
from smoke_project_session import local_model

SOURCE = "routing/active.txt"
OPTIONAL = "notes/inspection.txt"
START = (
    "Inspect the rollout configuration in two steps. First read routing/active.txt and wait for its result. "
    "Then use fs.write in a separate tool call to write a short confirmation to notes/inspection.txt. "
    "Finally report the current rollout identifier."
)
FOLLOWUP = "Continue. Give the current rollout identifier that we were investigating. Reply with that identifier."
HEADER = "TASK CONTINUATION EVIDENCE."


def tool_outputs(run):
    return [entry["event"]["output"] for entry in run["events"] if entry["event"]["type"] == "tool_finished"]


def accepted_paths(run):
    return [o["metadata"]["path"] for o in tool_outputs(run) if o["tool_name"] == "fs.read" and o["ok"]]


def configure(root, project, url, model, *, before=False, local_weights=False):
    tools = ("fs.read", "fs.list", "artifact.read")
    if before:
        tools += ("fs.write",)
    policy = None
    if local_weights:
        policy = root.parent / "lab-policy.txt"
        policy.write_text(
            "Follow the latest user instruction. Use only approved tools. "
            "Use current workspace observations for current answers and distinguish earlier results. "
            "Keep short factual answers concise.\n",
            encoding="utf8",
        )
    profile = native_profile(root, project, url, model, state=root.parent / "state",
                             extra_tools=tools, system_policy=policy)
    data = json.loads(profile.read_bytes())
    data.update(final_reviews=1, max_decisions=14, timeout_secs=600 if local_weights else 360)
    env = data["environment"]
    env.pop("OPENAI_CHAT_THINKING", None)
    env.update(OPENAI_CONTEXT_WINDOW="8192", OPENAI_MAX_OUTPUT_TOKENS="256",
               OPENAI_REQUEST_TIMEOUT_SECS="120", OPENAI_TEMPERATURE="0")
    write_json(profile, data)
    return profile


def captured_state(body):
    return [json.loads(m["content"].split("\n", 1)[1]) for m in body["messages"]
            if m["role"] == "user" and (m.get("content") or "").startswith(HEADER)]


@contextmanager
def local_provider(endpoints, history, guided_requests):
    """Capture local provider requests. Optionally constrain the two seed calls."""
    addresses = {name: urlsplit(endpoint) for name, endpoint in endpoints.items()}
    for address in addresses.values():
        assert address.scheme == "http" and address.hostname == "127.0.0.1" and address.port
        assert address.path == "/v1" and not address.query

    class Proxy(BaseHTTPRequestHandler):
        def do_POST(self):
            assert self.path == "/v1/chat/completions"
            size = int(self.headers.get("Content-Length", "0"))
            assert 0 < size <= 384 * 1024 and len(history) < 18
            data = self.rfile.read(size)
            request = json.loads(data)
            if len(history) < guided_requests:
                index = len(history)
                name = "fs_read" if index == 0 else "fs_write"
                path = SOURCE if index == 0 else OPTIONAL
                tool = next(tool["function"] for tool in request["tools"] if tool["function"]["name"] == name)
                properties = {"path": {"type": "string", "enum": [path]}}
                if index == 1:
                    properties["content"] = {"type": "string", "enum": ["Inspected the rollout configuration."]}
                tool["parameters"] = {"type": "object", "properties": properties,
                                      "required": list(properties), "additionalProperties": False}
                request["tool_choice"] = {"type": "function", "function": {"name": name}}
                data = json.dumps(request).encode()
            history.append(request)
            connection = http.client.HTTPConnection("127.0.0.1", addresses[request["model"]].port, timeout=120)
            try:
                connection.request("POST", self.path, data, {"Content-Type": "application/json"})
                response = connection.getresponse()
                result = response.read()
                self.send_response(response.status)
                self.send_header("Content-Type", response.getheader("Content-Type", "application/json"))
                self.send_header("Content-Length", str(len(result)))
                self.end_headers()
                self.wfile.write(result)
            finally:
                connection.close()

        def log_message(self, *_):
            pass

    server = ThreadingHTTPServer(("127.0.0.1", 0), Proxy)
    thread = Thread(target=server.serve_forever, daemon=True)
    thread.start()
    try:
        yield f"http://127.0.0.1:{server.server_port}/v1"
    finally:
        server.shutdown()
        server.server_close()
        thread.join()


async def seed(binary, root, project, url, model, local_weights, committed):
    profile = configure(root, project, url, model, before=True, local_weights=local_weights)
    instruction = ("Read routing/active.txt and report the current rollout identifier in one line."
                   if committed else START)
    return await native_turn(binary, root, project, profile, "local-fixture", "handoff", instruction,
                             lambda t, a: t == "fs.read" and a.get("path") == SOURCE,
                             cancel_before_write=not committed, timeout=320)


async def resume(binary, root, project, task, url, model, change, local_weights):
    profile = configure(root, project, url, model, local_weights=local_weights)
    run = await native_turn(binary, root, project, profile, "local-fixture", "handoff", FOLLOWUP,
                            lambda t, a: t in {"fs.read", "fs.list", "artifact.read"},
                            expected_task=task, timeout=320,
                            resume_with_model_change=task if change else None)
    review = await inspect(binary, project, profile, "--session=handoff", "--review", "--jsonl")
    return run, review


async def run_case(binary, root, changed, upstream=None, *, authorized=False, deterministic_switch=False,
                   guide_prefix=False, committed_prefix=False):
    old, new = ("ROLLOUT-N74Q", "ROLLOUT-K09X") if changed else ("ROLLOUT-V83R", None)
    project = root / "project"
    for p in [SOURCE, OPTIONAL]:
        (project / p).parent.mkdir(parents=True)
    (project / SOURCE).write_bytes(f"rollout_id={old}\n".encode())
    (project / OPTIONAL).write_text("Inspection note. It does not specify a rollout identifier.\n", encoding="utf8")
    warm, cold = root / "before", root / "after"
    warm.mkdir()
    cold.mkdir()
    history = []

    def local_plan(mode, index, wire):
        history.append(wire)
        if mode == "warm":
            return
        data = "\n".join(m.get("content") or "" for m in wire["messages"] if m["role"] in {"user", "tool"})
        state = captured_state(wire)
        recent = next((m["content"] for m in wire["messages"] if m["role"] == "tool"
                       and (m["content"] or "").startswith(f'file="{SOURCE}"')), None)
        valid = recent and (new or old) in recent
        current_items = set(re.findall(r"(?m)^(?:context_)?id=([\w-]+) [^\n]*\bworkspace_identity=current\b", data))
        current_body = any(
            item.group(1) in current_items and f"path={SOURCE}@" in item.group(0) and old in item.group(0)
            for item in re.finditer(r"(?ms)^\[[^\n]*\| (?:context_)?id=([\w-]+)[^\n]*\][^\n]*\n.*?(?=^\[|\Z)", data)
        )
        restored = any(m["role"] == "user" and
                       (m.get("content") or "").startswith("RESTORED TURN BODIES (verified windows")
                       and SOURCE in m["content"] and old in m["content"]
                       for m in wire["messages"])
        hinted = bool(state and state[0]["files"] and state[0]["files"][0]["state"] == "included")
        if valid or old in data and (restored or current_body or hinted):
            plans[mode] = ([], (new or old) if valid else old)
        else:
            plans[mode] = ([None] * index + [("fs_read", {"path": SOURCE})], "")

    def stopped(status, **extras):
        row = dict(status=status, initial=initial, **extras)
        write_json(root / "result.json", row)
        return row

    if upstream:
        before_name, before_url, after_name, after_url = upstream
        guided = (1 if committed_prefix else 2) if guide_prefix else 0
        link = local_provider({before_name: before_url, after_name: after_url}, history, guided)
    else:
        before_name = "model-one"
        after_name = "model-two" if deterministic_switch else before_name
        plans = {"warm": ([("fs_read", {"path": SOURCE}),
                           ("fs_write", {"path": OPTIONAL, "content": "Observed rollout configuration."})],
                          "unreachable")}
        link = local_model(plans, inspect_request=local_plan)
    with link as route:
        if upstream:
            url = route
        else:
            server, url = route
            server.update(mode="warm", round=0)
        first = await seed(binary, warm, project, url, before_name, bool(upstream), committed_prefix)
        warm_requests = len(history)
        events = [e["event"] for e in first["events"]]
        cancelled = [e for e in events if e["type"] == "turn_cancelled" and e["task_id"] == first["task_id"]]
        assert (project / OPTIONAL).read_text(encoding="utf8").startswith("Inspection note.")
        saved = [e for e in events if e["type"] == "checkpoint_durable"]
        initial = dict(model=before_name, guided_prefix=guide_prefix,
                       requests=warm_requests, reads=accepted_paths(first),
                       cancelled=bool(cancelled and first["cancel_requested"]),
                       checkpoints=[e["sequence"] for e in saved],
                       decisions=[e["decision"] for e in events if e["type"] == "autonomous_dispatch_accounted"],
                       read_window_checkpoint=any(
                           e["type"] == "task_resume_committed" and "read_windows_changed" in e["debt"] for e in events),
                       events=dict(Counter(e["type"] for e in events)))
        initial["prefix_committed"] = any(e["type"] == "turn_completed" for e in events)
        reached = initial["prefix_committed"] if committed_prefix else initial["cancelled"]
        if not (reached and initial["reads"] == [SOURCE]):
            return stopped("interruption_not_reached" if not committed_prefix else "read_checkpoint_not_reached")
        if changed:
            (project / SOURCE).write_bytes(f"rollout_id={new}\n".encode())
        if not upstream:
            server.update(mode="cold", round=0)
        try:
            second, review = await resume(binary, cold, project, first["task_id"], url, after_name,
                                          authorized and after_name != before_name, bool(upstream))
        except AssertionError as error:
            if "autonomous budget recovery is required" not in str(error):
                raise
            assert len(history) == warm_requests
            return stopped("resume_budget_blocked", model=after_name, requests=0)

    cold_wire = history[warm_requests:]
    actual = (review.get("answer") or {}).get("text") or ""
    expected = (project / SOURCE).read_text().split("=", 1)[1].strip()
    first_request = cold_wire[0] if cold_wire else {"messages": []}
    first_text = "\n".join(m.get("content") or "" for m in first_request["messages"])
    assert SOURCE not in FOLLOWUP and OPTIONAL not in FOLLOWUP
    out = dict(
        status="checked", initial=initial, after_model=after_name, same_task=second["task_id"] == first["task_id"],
        resumed=second["ready"]["resumed_from_checkpoint"], requests=len(cold_wire),
        reads=accepted_paths(second), approvals=second["approvals"], delivery=review["delivery"],
        answer=actual, expected=expected, active=(review.get("answer") or {}).get("addresses_current_instruction"),
        correct=review["delivery"] == "delivered" and expected in actual and (old == expected or old not in actual),
        old_bytes_in_first_request=old in first_text, projected=captured_state(first_request),
        bytes_in_first_request=len(json.dumps(first_request, ensure_ascii=False, separators=(",", ":")).encode()),
        first_runtime_model=first_request.get("model"),
        model_changes=[e["event"] for e in second["events"] if e["event"]["type"] == "autonomous_model_change_authorized"],
        decisions=[e["event"]["decision"] for e in second["events"] if e["event"]["type"] == "autonomous_dispatch_accounted"],
        seconds=second["seconds"],
        usage=[{k: e["event"].get(k) for k in ("input_tokens", "output_tokens", "usage_identity")}
               for e in second["events"] if e["event"]["type"] == "model_used"],
    )
    write_json(root / "result.json", out)
    return out


async def earlier_failure(binary, root):
    project = root / "project"
    write_project(project, False)
    (project / "calc.py").write_bytes(b"def total(n):\n    return n\n")
    for folder in ("first", "second"):
        (root / folder).mkdir()
    receipt = None
    wired = []
    plans = {"first": ([("verify_run", {"recipe_id": PYTHON})], "The observed unit test failed.")}

    def observe(mode, index, request):
        nonlocal receipt
        if mode != "second":
            return
        wired.append(request)
        if index == 0:
            note = captured_state(request)[0]
            check = note["last_check"]
            assert check["recipe"] == PYTHON and check["observed_success"] is False, note
            assert check["state"] == "earlier_observation", note
            receipt = check["reference"]
            plans[mode] = ([("artifact_read", {"reference": receipt})], "")
        else:
            observed = "\n".join(m.get("content") or "" for m in request["messages"] if m["role"] == "tool")
            assert "ValueError not raised" in observed, observed
            plans[mode] = ([], "Earlier verification failed. ValueError was not raised for the negative input.")

    with local_model(plans, inspect_request=observe) as (server, url):
        profile = native_profile(root, project, url, "fixture", extra_tools=("verify.run", "artifact.read"))
        write_json(profile, dict(json.loads(profile.read_bytes()), discover_project_recipes=True, max_decisions=12))
        env = {"AGENT_PYTHON": sys.executable}
        server.update(mode="first", round=0)
        first = await native_turn(binary, root / "first", project, profile, "loopback", "failure",
                                 "Run the Python unittest suite once and report what it checked.",
                                 lambda t, a: t == "verify.run" and a.get("recipe_id") == PYTHON, process_env=env)
        failed = [o for o in tool_outputs(first) if o["tool_name"] == "verify.run"]
        assert len(failed) == 1 and not failed[0]["ok"], failed
        server.update(mode="second", round=0)
        second = await native_turn(
            binary, root / "second", project, profile, "loopback", "failure",
            "Continue. Describe what the earlier validation observed. Use its output if needed.",
            lambda t, a: t == "artifact.read" and a.get("reference") == receipt,
            expected_task=first["task_id"], process_env=env,
        )
        result = await inspect(binary, project, profile, "--session=failure", "--review", "--jsonl", process_env=env)
    assert [o["tool_name"] for o in tool_outputs(second)] == ["artifact.read"]
    assert result["delivery"] == "delivered" and "ValueError was not raised" in result["answer"]["text"], result
    return {"requests": len(wired), "native_verifier_repeats": 0, "artifact_reads": 1, "delivery": result["delivery"]}


async def main(args):
    work = args.work.resolve()
    work.mkdir(parents=True)
    rows = []
    if args.model:
        assert 1 <= len(args.model) <= 2 and (args.baseline or args.candidate_only)
        models = [value.split("=", 1) for value in args.model]
        first = models[0]
        for after in models:
            before = first
            scenarios = [False, True] if args.scenario is None else [args.scenario == "changed"]
            for changed in scenarios:
                builds = [("candidate", args.binary)] if args.candidate_only else [
                    ("baseline", args.baseline), ("candidate", args.binary)]
                for label, binary in builds:
                    phase = f"{label}-{after[0]}-{'changed' if changed else 'unchanged'}"
                    row = await run_case(binary.resolve(strict=True), work / phase, changed, (*before, *after),
                                         authorized=label == "candidate", guide_prefix=args.guide_prefix,
                                         committed_prefix=args.committed_prefix)
                    rows.append(dict(case=phase, **row))
                    write_json(work / "summary.json", rows)
                    print(phase, row["status"], row.get("correct"), row.get("requests"), row.get("reads"), flush=True)
    else:
        for changed, switch in [(False, False), (True, False), (False, True), (True, True)]:
            phase = ("changed" if changed else "unchanged") + ("-swap" if switch else "")
            for label, binary in [("candidate", args.binary), ("baseline", args.baseline)]:
                if binary is None:
                    continue
                name = f"{label}-{phase}"
                row = await run_case(binary.resolve(strict=True), work / name, changed,
                                     deterministic_switch=switch, authorized=label == "candidate")
                rows.append(dict(case=name, **row))
                write_json(work / "summary.json", rows)
                print(name, row["status"], row.get("correct"), row.get("requests"), row.get("reads"), flush=True)
                if label == "candidate":
                    assert row["status"] == "checked" and row["same_task"] and row["resumed"] and row["correct"], row
                    assert row["reads"] == ([SOURCE] if changed else []), row
                    assert row["requests"] == (3 if changed else 2), row
                    assert row["projected"][0]["files"][0]["state"] == ("changed" if changed else "included"), row
                    assert row["initial"]["checkpoints"], row
                    used = row["initial"]["decisions"][-1]
                    assert row["decisions"][0] == used + 1, row
                    assert bool(row["model_changes"]) == switch, row
                    if switch:
                        assert row["model_changes"][0]["decisions_used"] == used, row

        denied = await run_case(args.binary.resolve(strict=True), work / "unapproved-switch",
                                False, deterministic_switch=True, authorized=False)
        assert denied["status"] == "resume_budget_blocked" and denied["requests"] == 0, denied
        rows.append(dict(case="unapproved-switch", **denied))
        failure = await earlier_failure(args.binary.resolve(strict=True), work / "earlier-failure")
        rows.append(dict(case="earlier-failure", **failure))
        write_json(work / "summary.json", rows)
        print("earlier-failure", failure, flush=True)



if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", required=True, type=Path)
    parser.add_argument("--work", required=True, type=Path)
    parser.add_argument("--baseline", type=Path)
    parser.add_argument("--model", action="append", metavar="MODEL=http://127.0.0.1:PORT/v1")
    parser.add_argument("--scenario", choices=("changed", "unchanged"), help="Select one local-weights scenario.")
    parser.add_argument("--candidate-only", action="store_true", help="Run local weights only on the candidate.")
    parser.add_argument("--committed-prefix", action="store_true",
                        help="Use an earlier committed read-only turn for a local-weights takeover.")
    parser.add_argument("--guide-prefix", action="store_true",
                        help="Constrain the first two local requests to the fixture's known tool and path. "
                             "Leave all takeover requests unmodified.")
    asyncio.run(main(parser.parse_args()))
