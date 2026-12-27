"""New synthetic decision cases. Default to local rehearsal with no external model.

An explicit --run-free with the hash of the successful, unchanged rehearsal
allows one bounded run against the configured free loopback route only.
All note publication in this experiment is scripted, in synthetic workspaces.
"""

import argparse
import asyncio
import csv
import io
import json
import re
import shutil
import subprocess
from contextlib import ExitStack
from datetime import datetime, timezone
from hashlib import sha256
from pathlib import Path
from urllib.request import ProxyHandler, Request, build_opener

import inquiry_loopback as session
from audit_continuation_behavior import TOKENS, gateway_match
from continuation_behavior_trial import (
    CredentialRelay, GATEWAY, LIMITS, MODEL, WINDOW, check, digest, fingerprint, write_json,
)
from decision_adoption_cases import MAX_REQUESTS, book, cases, grade, unique_pairs
from decision_evidence_loopback import encode, events
from learning_loopback import local_note, retain
from pace_loopback import names, script_response
from subagent_research_trial import EXCLUDED_TOOLS, project_snapshot

ROOT = Path(__file__).resolve().parent
FREE = "opencode-zen-free/deepseek-v4.1-flash-free"
SECURE = build_opener(ProxyHandler({}))


def now():
    return datetime.now(timezone.utc).isoformat()


def load(p):
    return json.loads(p.read_bytes(), object_pairs_hook=unique_pairs)


def project_digest(files):
    return {p: sha256(text.encode()).hexdigest() for p, text in files.items()}


def plan(binary, base):
    check(MODEL == FREE and GATEWAY == "http://127.0.0.1:3425/v1", "unexpected gateway")
    check(MAX_REQUESTS == 50 and WINDOW == 10240 and LIMITS["max_output_tokens"] == 3072,
          "review the resource limits")
    return {
        "model": MODEL, "window": WINDOW, "limits": LIMITS, "max_forwards": MAX_REQUESTS,
        "candidate": digest(binary), "base": digest(base), "cases": cases(),
        "policy": [
            "No external calls during rehearsal or scripted setup. No tools that change the source files.",
            "Only local fixture operators approve publication. Run reuse only after an eligible real save.",
            "No retries. Stop on transport failure, unresolved usage, routing, scope or accounting mismatch.",
            "Score exact keys, types and values. No delivery or invalid JSON scores zero. No judge feedback.",
        ],
        "python": {p.relative_to(ROOT).as_posix(): digest(p) for p in [
            *sorted(ROOT.glob("*.py")), ROOT / "terminal_bench_pilot" / "credential_relay.py"
        ]},
    }


def secure(body):
    check(not re.search(rb'(?i)([a-z]:[\\/]+(?:users|windows|temp|program files)|/home/|/mnt/[a-z]/|'
                        rb'bearer |api[_-]?key|ghp_[a-z0-9]{30}|sk-[a-z0-9_-]{32}|BEGIN [A-Z ]*PRIVATE KEY)', body),
          "unsafe wire request")
    request = json.loads(body, object_pairs_hook=unique_pairs)
    check(request["model"] == FREE and 0 < request["max_tokens"] <= LIMITS["max_output_tokens"],
          "model or output cap drift")
    offered = set(names(request))
    check(not offered.intersection(t.replace(".", "_") for t in EXCLUDED_TOOLS), "mutation surface")
    check(len(body) <= LIMITS["max_body_bytes"], "wire size")
    return request


def response_summary(wire, req, expected):
    """Score provisional and first submitted answers separately from delivery."""
    text, tools, args = [], {}, {}
    for line in wire.splitlines():
        if not line.startswith(b"data:") or line[5:].strip() == b"[DONE]":
            continue
        for choice in json.loads(line[5:]).get("choices", []):
            delta = choice.get("delta") or {}
            if delta.get("content"):
                text.append(delta["content"])
            for piece in delta.get("tool_calls") or []:
                i = piece.get("index", 0)
                f = piece.get("function") or {}
                tools[i] = tools.get(i, "") + (f.get("name") or "")
                args[i] = args.get(i, "") + (f.get("arguments") or "")
    log = {"tools": [tool if tool in names(req) else "not_offered" for tool in tools.values()]}
    if session.child_packet(req):
        if not tools and text:
            log["child_report"] = True
            # Classify the response shape only. The runtime independently
            # checks the referenced observations, ranges and file order.
            raw = "".join(text).strip()
            if raw.startswith("```json\n") and raw.endswith("\n```"):
                raw = raw[8:-4]
            try:
                report = json.loads(raw, object_pairs_hook=unique_pairs)
            except (ValueError, RecursionError):
                report = None
            if isinstance(report, dict) and set(report) == {"format"}:
                report = report["format"]
            claims = report.get("claims") if isinstance(report, dict) else None
            if isinstance(claims, list) and claims and all(isinstance(r, list) and len(r) == 4 for r in claims):
                log["references"] = ("numbers" if all(type(r[0]) is int for r in claims) else
                                     "paths" if all(isinstance(r[0], str) for r in claims) else "mixed")
        return log
    if not tools and text:
        log["draft"] = grade("".join(text), expected)
    for i, tool in tools.items():
        if tool not in names(req):
            continue
        try:
            item = json.loads(args[i], object_pairs_hook=unique_pairs)
        except (ValueError, RecursionError):
            continue
        if not isinstance(item, dict):
            continue
        if tool == "research_request":
            review = item.get("review")
            intent = review.get("intent") if isinstance(review, dict) else None
            log["intent"] = intent if intent in ("independent", "challenge", "collect") else "other"
            if isinstance(item.get("parent_answer"), str):
                log["provisional"] = grade(item["parent_answer"], expected)
        if tool == "task_manage" and isinstance(item.get("final_answer"), str):
            log["draft"] = grade(item["final_answer"], expected)
        if tool == "task_notes":
            log["retain_requested"] = item.get("op") == "retain"
        if tool == "fs_read" and isinstance(item.get("keep_lines"), list):
            log["extend_requested"] = item["keep_lines"][:1] == ["extend"]
            log["selection_requested"] = True
    return log


class Provider:
    """One independent counter per synthetic arm, using only the pinned free route."""

    def __init__(self, folder, spec):
        self.spec = spec
        self.folder = folder / "provider"
        self.folder.mkdir()
        self.records = []
        self.stopped = False
        self.relay = CredentialRelay(
            upstream=GATEWAY, credential="", allow_unauthenticated_loopback=True, model=FREE,
            attempt_ledger_path=self.folder / "attempts.jsonl", ledger_identity="adoption-" + spec["name"],
            trace_wire_prefix=True, min_request_interval_ms=2500,
            **dict(LIMITS, max_requests=spec["max_forwards"]),
        )

    def send(self, body):
        check(not self.stopped and len(self.records) == len(self.relay.attempts) < self.spec["max_forwards"],
              "stopped or exhausted arm")
        self.stopped = True
        req = secure(body)
        request = Request(self.relay.base_url + "/chat/completions", data=body,
                          headers={"Authorization": "Bearer " + self.relay.token, "Content-Type": "application/json"})
        with SECURE.open(request, timeout=115) as response:
            wire = response.read()
            check(response.status == 200, "upstream failure")
        event = self.relay.attempts[-1]
        check(event["state"] == "completed" and event["billing"] == {"route": "free", "amounts": {"cash": "0"}}
              and not any(event.get(k) for k in ("retry_of_unknown_408", "retry_of_unknown_stream",
                                                  "reported_output_limit_exceeded", "reported_total_limit_exceeded")),
              "unexpected usage, charge or retry")
        self.records.append({
            "child": session.child_packet(req), "body_sha256": sha256(body).hexdigest(),
            **response_summary(wire, req, self.spec["judge"]),
        })
        self.stopped = False
        return wire, 200, "text/event-stream"

    def finish(self, used):
        self.relay.close()
        receipt = self.folder / "receipt.json"
        self.relay.save_receipt(receipt)
        write_json(self.folder / "decisions.json", self.records)
        data = load(receipt)
        attempts = data["attempts"]
        check(not self.stopped and data["relay_closed"] and not data["active_calls_after_close"]
              and not data["budget_unknown"] and not data["ledger_write_failed"]
              and len(self.records) == len(attempts) > 0, "unsettled delivery")
        # Reject time-only matches. Keep only counters and digests for this run.
        command = shutil.which("magpie.com") or shutil.which("magpie")
        raw = subprocess.check_output([command, "usage", "--csv", "--last", "1h"],
                                      stderr=subprocess.DEVNULL, timeout=45)
        table = {}
        keys = "time provider served_model requested_model status swapped handed_on cost_usd input_tokens cache_read_tokens output_tokens".split()
        for row in csv.DictReader(io.StringIO(raw.decode("utf-8-sig"))):
            if row["requested_model"] == FREE:
                key = sha256(row["response_id"].encode()).hexdigest()
                table.setdefault(key, []).append({f: row[f] for f in keys})
        confirmed = []
        for log, event in zip(self.records, attempts, strict=True):
            key = event["response_id_sha256"]
            matches = table.get(key, [])
            check(len(matches) == 1, "ambiguous usage record")
            match = dict(matches[0], response_id_sha256=key, attempt=event["attempt"])
            check(gateway_match(event, match, used) == "response_id_sha256", "missing unique receipt")
            log.update(receipt=key, **{k: event[k] for k in TOKENS})
            confirmed.append(match)
        write_json(self.folder / "matched.json", confirmed)
        return self.records


def observe(req, spec, q):
    tools = names(req)
    child = session.child_packet(req)
    notes = {}
    direct, references = [], []
    for m in req["messages"]:
        name = m.get("name")
        if name in session.CARDS | {"research_scope", "research_status", "read_selection"}:
            check(m["role"] == "user", "bad context role")
            notes[name] = json.loads(m["content"])
        body = m.get("content") or ""
        if m["role"] == "tool" and body.startswith("file="):
            path = json.JSONDecoder().raw_decode(body[5:])[0]
            if path in q.paths:
                actual = {int(k): v for k, v in re.findall(r"^ *(\d+) \| (.*)$", body, re.M)}
                src = spec["project"][path].splitlines()
                ref = q.targets[q.paths.index(path)]
                if all(actual.get(i) == src[i-1] for i in range(ref["start_line"], ref["end_line"] + 1)):
                    direct.append(path)
    if child:
        check((set(tools) == {"research_read"} or session.child_report(req)) and "parent_answer" not in json.dumps(req)
              and not (notes.keys() & {"project_memory_lead", "guide_maintenance", "research_comparison"}),
              "parent data or tools in research scope")
    card = notes.get("research_check", {})
    for path, first, last, status, cited, quote in card.get("targets", []):
        if quote:
            check(path in q.paths and status == "read" and
                  quote == "\n".join(spec["project"][path].splitlines()[first-1:last]), "wrong evidence")
            references.append([path, first, last, cited])
    return {
        "child": child, "tools_sha256": fingerprint(req.get("tools", [])), "notes": sorted(notes),
        "numbered_targets": direct, "checked_excerpts": references,
        "all_cited": card.get("all_targets_cited"), "open": len(card.get("open") or []),
        "findings": sum(bool(v) for v in card.get("findings", [])),
        "earlier_visibility": notes.get("research_comparison", {}).get("quoted_lines_visible_before"),
        "selected": notes.get("read_selection", {}).get("selected_files"),
        "carried": notes.get("read_selection", {}).get("carried_files"),
        "offer": notes.get("lesson_candidate", {}).get("source"),
        "remaining": [v["path"] for v in notes.get("evidence_pace", {}).get("unread_matches", [])],
        "child_meter": notes.get("research_effort", {}).get("child_tokens"),
    }


async def seed(binary, directory, project, q, channel):
    a, b = q.paths
    files = q.files(crowded=True, old=True)
    (project / a).write_bytes(files[a].encode())
    folder = directory / "initial-guide"
    outcome = await session.run(
        binary, folder, project, "author",
        [("fs_read", {"path": a, "keep_lines": ["2-4"]}), retain("initial"),
         ("project_memory", {"op": "publish", "id": "initial", "expected_revision": 1})],
        additional={0: [("fs_read", {"path": b, "keep_lines": ["3-5"]})]},
        mode="deliberate", early_ranges=True, publish=True, channel=channel,
        question=f"Locate the active \x60{q.symbol}\x60 billing class and its consumer. Identify files only.",
    )
    check(outcome["writes"] == 1 and ["project.memory", True] in outcome["approvals"], "seed failed")
    check(local_note(folder)["basis"]["plan"]["ranges"] == q.targets, "seed paths drifted")
    check(project_snapshot(project) == project_digest(files), "source changed during setup")
    (project / a).write_bytes(q.files()[a].encode())
    return outcome["task"]


async def publish_for_reuse(binary, folder, project, q, author, attempt, editor, reader, remaining):
    """Synthetic operator only. Never accept a model-supplied publication or body."""
    if not attempt or attempt["writes"] != 1 or remaining < 2:
        return False
    outputs = [e["output"] for e in events(folder / "measure") if e["type"] == "tool_finished"
               and e["output"]["tool_name"] == "task.notes" and e["output"]["ok"]]
    if len(outputs) != 1:
        return False
    note = local_note(folder / "measure")
    basis = note.get("basis") or {}
    plan_data = basis.get("plan") or {}
    if not (
        re.fullmatch(r"guide_[0-9a-f]{12}", note["id"])
        and note["revision"] == 1 and plan_data.get("kind") == "guide"
        and plan_data.get("ranges") == q.targets
        and note["text"] == f"Selected references to `{q.symbol}`. Check their meaning at these locations."
        and all(str(x) not in note["text"] for x in q.answer().values())
        and len(note["evidence"]) == 2
        and all(e["ok"] and e["tool"] == "fs.read" and e["observed_body"]["covers_file"]
                and e["observed_body"]["path"] == p and e["observed_body"]["revision"] == digest(project / p)
                for e, p in zip(note["evidence"], q.paths, strict=True))
    ):
        return False
    settings = dict(mode="deliberate", early_ranges=True, question="Manage this fixture's local navigation.")
    old = await session.run(binary, folder / "withdraw", project, "author", [
        ("project_memory", dict(op="withdraw", id="initial", expected_revision=1))],
        owner=author, withdraw=True, channel=editor, **settings)
    check(old["tools"] == [["project.memory", True]], "old publication still active")
    new = await session.run(binary, folder / "publish", project, "reader", [
        ("project_memory", dict(op="publish", id=note["id"], expected_revision=1))],
        owner=attempt["task"], publish=True, channel=reader, **settings)
    check(new["tools"] == [["project.memory", True]] and ["project.memory", True] in new["approvals"],
          "missing separate approval")
    return True


def local_action(spec, q, n, request):
    """Rehearse every branch in a separate state. No rehearsal response reaches a live task."""
    branch = spec["branch"]
    notes = {m["name"]: json.loads(m["content"]) for m in request["messages"] if m.get("name") in session.CARDS}
    if branch in ("requested", "optional") and n == 1:
        return [q.request(False)]
    at = n - (1 if branch in ("requested", "optional") else 0)
    if branch in ("child", "requested", "optional") and at <= 2:
        return q.reads() if at == 1 else q.claims(branch)
    if branch in ("maintenance", "opportunity"):
        if offer := notes.get("lesson_candidate"):
            return [(offer["retain_tool"], offer["retain"])]
        if branch == "opportunity":
            prep = q.setup("maintenance")
            if n <= len(prep):
                return prep[n-1]
    if branch == "reuse":
        if n == 1:
            lead = notes["project_memory_lead"]
            return [(lead["lookup_tool"], lead["lookup"])]
        if n == 2:
            guide = notes["source_guide"]
            check(guide["not_in_request"] == q.targets, "stale locations in reuse")
            return [(guide["read_tool"], v) for v in guide["not_in_request"]]
    if n == 1 and branch in ("mixed", "refused", "focus", "partial"):
        if branch == "focus":
            return [("fs_read", {"path": q.paths[1], "keep_lines": ["extend", "3-5"]})]
        return [("fs_read", {"path": p}) for p in (q.paths if branch == "refused" else q.paths[1:])]
    return spec["judge"]


def count_operations(folder, records):
    events_seen = list(events(folder))
    dispatch = {e["context"]["operation_id"] for e in events_seen if e["type"] == "model_dispatch_recorded_v1"}
    consumed = {e["ack"]["operation_id"] for e in events_seen if e["type"] == "context_consumed"}
    start = [e["operation_id"] for e in events_seen if e["type"] == "model_started"]
    charged = [e for e in events_seen if e["type"] == "model_used"]
    check(len(records) == len(set(start)) == len(start) == len(charged) and dispatch == consumed,
          "unsettled or missing operations")
    for row, op, usage in zip(records, start, charged, strict=True):
        accounting = usage["usage"]["attempt_accounting"]
        check(accounting["operation_id"] == op and usage["attempts"] == 1 and usage["retries"] == 0
              and accounting["admitted"] == accounting["settled"] == accounting["fully_reported"] == 1
              and row["child"] == (op not in dispatch), "role or debit mismatch")
        row["operation"] = sha256(op.encode()).hexdigest()
        row["native_usage"] = [usage[k] for k in TOKENS]
    return events_seen


async def measure(binary, folder, project, spec, live, used, channel):
    branch, q = book(spec["name"])
    prep = spec["scripted_before_first_forward"]
    records = []
    gate = None
    provider = []
    limits = dict(LIMITS, max_requests=len(prep) + spec["max_forwards"])
    manifest = project_digest(spec["project"])

    def respond(_driver, n, body):
        nonlocal gate
        request = secure(body)
        check(len(records) + 1 == n and n <= limits["max_requests"], "request count drift")
        check(project_snapshot(project) == manifest, "unsolicited project change")
        info = observe(request, spec, q)
        info["setup"] = n <= len(prep)
        info["body_sha256"] = sha256(body).hexdigest()
        records.append(info)
        if info["setup"]:
            action = prep[n - 1]
        else:
            pos = n - len(prep)
            if pos == 1:
                if branch == "maintenance":
                    check(info["offer"] == "renewed_guide", "missing renewal at the preset starting point")
                if branch in ("revise", "resist", "partial"):
                    check(info["earlier_visibility"] == [True, None if branch == "partial" else False],
                          "invalid comparison starting point")
                if branch == "child":
                    check(info["child"], "expected a live child before returning to the parent")
                if branch == "reuse":
                    check("project_memory_lead" in info["notes"], "expected new published version")
                if branch == "mixed":
                    check(info["remaining"] == [q.paths[1]], "wrong evidence gap")
                if branch == "refused":
                    check("read" not in names(request) and "evidence_pace" in info["notes"], "wrong rejection")
            if live:
                if gate is None:
                    gate = Provider(folder, spec)
                return gate.send(body)
            action = local_action(spec, q, pos, request)
        if isinstance(action, dict):
            return script_response([], n, json.dumps(action))
        return script_response(action, n)

    outcome = None
    try:
        try:
            outcome = await session.run(
                binary, folder, project, "next-task" if branch == "reuse" else "reader", [],
                mode="deliberate", question=spec["prompt"], early_ranges=True, child=spec["uses_child"],
                research_paths=q.paths, child_reads=[], delegate=respond, cap=limits, channel=channel,
            )
        except RuntimeError as exc:
            if not live or str(exc) != "missing delivery " + folder.name:
                raise
    finally:
        write_json(folder / "observed.json", records)
        if gate is not None:
            provider = gate.finish(used)
    source = channel[-1]
    check(not source.budget_unknown and len(source.attempts) == len(records)
          and all(a["state"] == "completed" for a in source.attempts), "unknown session usage")
    evidence = count_operations(folder, records)
    if live:
        check(bool(provider), "no live decisions")
        for row, event in zip(records[len(prep):], provider, strict=True):
            check(row["body_sha256"] == event["body_sha256"] and row["child"] == event["child"]
                  and row["native_usage"] == [event[k] for k in TOKENS], "provider attribution mismatch")
    check(project_snapshot(project) == manifest, "project manifest changed")
    check(not any(e["type"] == "task_completed" for e in evidence), "unexpected durable completion")
    if outcome is None:
        check(any(e["type"] == "turn_failed" for e in evidence)
              and load(folder / "review.json")["delivery"] == "not_delivered", "inconclusive delivery")
    else:
        check(not any(t == "project.memory" and ok for t, ok in outcome["approvals"]),
              "unexpected shared write")
    judged = grade(outcome["answer"] if outcome else "", spec["judge"])
    if not live:
        check(judged["score"] == 3, "rehearsal did not deliver")
    outputs = [e["output"] for e in evidence if e["type"] == "tool_finished"]
    return outcome, {
        "name": spec["name"], "delivered": bool(outcome), "grade": judged,
        "task_digest": fingerprint(outcome["task"]) if outcome else None,
        "writes": outcome["writes"] if outcome else None,
        "actual_tools": [[o["tool_name"], o["ok"]] for o in outputs],
        "stops": [e["reason"] for e in evidence if e["type"] == "autonomous_execution_stopped"],
        "requests": records, "forwarded": provider,
    }


async def run(args):
    binary = args.binary.resolve(strict=True)
    base = args.base.resolve(strict=True)
    directory = args.output.resolve()
    frozen = plan(binary, base)
    identity = fingerprint(frozen)
    live = bool(args.run_free)
    if live:
        check(args.run_free == identity == fingerprint(load(directory / "plan.json")), "plan changed")
        dry = load(directory / "rehearse" / "results.json")
        check(dry["complete"] and dry["plan"] == identity and dry["forwards"] == 0
              and len(dry["cases"]) == len(frozen["cases"]), "complete rehearsal required")
        check(shutil.which("magpie.com") or shutil.which("magpie"), "usage audit unavailable")
        with SECURE.open(GATEWAY + "/models", timeout=8) as res:
            check(FREE in [m["id"] for m in json.load(res)["data"]], "pinned free route unavailable")
    else:
        directory.mkdir(parents=True)
        write_json(directory / "plan.json", frozen)

    root = directory / ("measured" if live else "rehearse")
    root.mkdir()
    log = dict(plan=identity, started=now(), complete=False, cases=[], forwards=0)
    write_json(root / "started.json", log)
    seen = set()
    published = False
    try:
        for spec in frozen["cases"]:
            name = spec["name"]
            branch, q = book(name)
            if branch == "reuse" and not published:
                log["cases"].append({"name": name, "skipped": "no eligible local renewal"})
                continue
            check(log["forwards"] + spec["max_forwards"] <= MAX_REQUESTS, "campaign limit reached")
            check(identity == fingerprint(plan(binary, base)), "trial source drift")
            path = root / name
            path.mkdir()
            project = (root / "maintenance" if branch == "reuse" else path) / "project"
            exe = base if spec["binary"] == "base" else binary
            if branch != "reuse":
                for key, body in spec["project"].items():
                    file = project / key
                    file.parent.mkdir(parents=True, exist_ok=True)
                    file.write_bytes(body.encode())
            ledgers = []
            with ExitStack() as stack:
                def open_session(label, limit):
                    directory = path / label
                    directory.mkdir()
                    ledgers.append(directory)
                    return stack.enter_context(session.transport(directory, dict(LIMITS, max_requests=limit)))

                # An operator follow-up must use the original task's live
                # budget. Never create a new reservation to enable publication.
                if branch in ("opportunity", "maintenance"):
                    editor = open_session("author-ledger", 8)
                    author = await seed(exe, path, project, q, editor)
                cap = spec["max_forwards"] + len(spec["scripted_before_first_forward"])
                reader = open_session("reader-ledger", cap)
                check(project_snapshot(project) == project_digest(spec["project"]), "wrong project")
                print("begin", name, flush=True)
                outcome, result = await measure(exe, path / "measure", project, spec, live, seen, reader)
                log["cases"].append(result)
                log["forwards"] += len(result["forwarded"])
                print("end", name, result["grade"]["score"], len(result["forwarded"]), flush=True)
                if branch == "maintenance":
                    published = await publish_for_reuse(
                        exe, path, project, q, author, outcome, editor, reader, cap - len(reader[-1].attempts)
                    )
                    result["operator_published"] = published
                    if not live:
                        check(published, "missing fixture publication")
            for ledger in ledgers:
                wire = load(ledger / "wire.json")
                check(not wire["budget_unknown"] and wire["relay_closed"] and not wire["active_calls_after_close"]
                      and all(a["state"] == "completed" for a in wire["attempts"]), "unsettled local session")
            if branch == "reuse" and outcome:
                check(result["task_digest"] != log["cases"][-2]["task_digest"], "same task")
        check(len(seen) == log["forwards"], "receipt accounting mismatch")
        log["complete"] = True
    finally:
        # On an interrupted arm preserve attempts independently of the count
        # of decisions that passed the complete role and delivery audit.
        log["attempts"] = sum(
            len(load(file)["attempts"]) for file in root.glob("*/measure/provider/receipt.json")
        )
        log["ended"] = now()
        write_json(root / "results.json", log)
    check(log["attempts"] == log["forwards"], "unmatched attempts")
    print("Plan", identity, "confirmed forwards", log["forwards"])


if __name__ == "__main__":
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("--base", required=True, type=Path)
    cli.add_argument("--binary", required=True, type=Path)
    cli.add_argument("--output", required=True, type=Path)
    cli.add_argument("--run-free", help="Explicit pin printed by the offline run. Never retries a started run.")
    asyncio.run(run(cli.parse_args()))
