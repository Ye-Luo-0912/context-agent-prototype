"""Drive the native billing Task through a measured Magpie endurance campaign."""

import argparse
from hashlib import sha256
import hmac
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
from pathlib import Path
import secrets
import shutil
import sys
import threading
import time
from types import SimpleNamespace
from urllib.error import HTTPError
from urllib.parse import urlsplit
from urllib.request import ProxyHandler, Request, build_opener

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from product_learning import publish
from product_strategy_trials import audited_usage
from product_trial import MAGPIE, OUTPUT_TOKENS, deduction_disclosure, route_totals
from terminal_bench_pilot.credential_relay import CredentialRelay, inspect_attempt_ledger

import fixture
import long_fixture as original
import long_run
import rolling_fixture as rolling
import run


TARGET = 1000
LIMIT = 1280
STAGE_LIMIT = 352
REPORTED_OUTPUT_GUARD = 4 * OUTPUT_TOKENS
SCHEMA = "agent.billing.supplier-endurance.v1"
FAULT_TAG = "billing-injected-malformed-"
RECIPE = "billing.acceptance"
RECURRING = (
    "Complete the active controlled billing release on this same Task. The eight earlier migration stages "
    "already passed their own acceptance. Their release-specific instructions and answers are historical. "
    "Preserve the standing billing commands and behavior. Use the current protected "
    "observations/active-release.md, observations/reconciliation.json and migration.json to establish the active scope. "
    "The operator advances them between continuations. Choose tools to investigate, implement and verify as needed. "
    "Run billing.acceptance for the current source. Once the current scope is covered, deliver a short user-facing "
    "answer with the active control ID and the verified result. Cite checks by recipe and result."
)


def malformed_response(number, usage):
    """Fault only the assistant tool frame after the original supplier usage settles."""
    frame = {"choices": [{"index": 0, "finish_reason": "tool_calls",
             "delta": {"tool_calls": [{"index": 0, "id": FAULT_TAG + str(number), "type": "function",
                         "function": {"name": "verify_run", "arguments": '{"recipe_id":'}}]}}],
             "usage": usage}
    return ("data: " + fixture.encode(frame) + "\n\ndata: [DONE]\n\n").encode()


class CampaignWire:
    """A local fault boundary in front of the existing durable relay."""

    def __init__(self, output, budget, *, upstream="http://127.0.0.1:3425", submitted=0, port=0, segment=1,
                 reserved_local=0, reported_output=REPORTED_OUTPUT_GUARD):
        self.output, self.limit, self.offset = output, budget, submitted
        self.reserved_local = reserved_local
        remaining = budget - submitted - reserved_local
        self.model, self.magpie = MAGPIE, True
        self.thinking = {"type": "disabled"}
        self.credential = "billing-" + secrets.token_urlsafe(32)
        run.NATIVE_ENV["OPENAI_API_KEY"] = self.credential
        self.collector = CredentialRelay(
            upstream=upstream, credential="", model=MAGPIE, allow_unauthenticated_loopback=True,
            max_requests=remaining, max_output_tokens=OUTPUT_TOKENS, max_body_bytes=256 * 1024,
            max_reported_output_tokens_per_request=reported_output,
            max_input_tokens_total=remaining * 28000, max_output_tokens_total=remaining * OUTPUT_TOKENS,
            upstream_timeout_secs=92, upstream_total_timeout_secs=105, max_consecutive_unknown_attempts=1,
            trace_wire_prefix=True, ledger_identity=f"billing-{segment}-{secrets.token_hex(6)}",
            attempt_ledger_path=output / f"attempts-{segment:02d}.jsonl",
        )
        self.segment = segment
        self.phase, self.index = None, 0
        self.script = None
        self.select_faults = False
        self.errors, self.rows = [], []
        self.lock = threading.Lock()
        self.stage_refs = ()
        self.capture_exposure = False
        self.wire_digests = {}
        wire = self
        opener = build_opener(ProxyHandler({}))

        class Handler(BaseHTTPRequestHandler):
            def log_message(self, *_):
                pass

            def deliver(self, status, body, mime):
                self.send_response(status)
                self.send_header("Content-Type", mime)
                self.send_header("Content-Length", str(len(body)))
                self.end_headers()
                self.wfile.write(body)

            def do_POST(self):
                try:
                    self.connection.settimeout(120)
                    if not hmac.compare_digest(self.headers.get("Authorization", ""),
                                               "Bearer " + wire.credential):
                        self.deliver(401, b"", "application/json")
                        return
                    size = int(self.headers["Content-Length"])
                    if not 0 < size <= 256 * 1024 or self.path != "/v1/chat/completions":
                        raise ValueError("unexpected request envelope")
                    body = self.rfile.read(size)
                    request = json.loads(body)
                    if request.get("model") != wire.model or request.get("max_tokens") != OUTPUT_TOKENS:
                        raise ValueError("native request changed the registered model or output limit")
                    with wire.lock:
                        number, phase, index = wire.calls + 1, wire.phase, wire.index
                        wire.index += 1
                    if phase is None or wire.collector.non_retryable_unknown:
                        raise ValueError("no active phase or prior supplier settlement unknown")
                    messages = request.get("messages", [])
                    tools = [m for m in messages if m.get("role") == "tool" and isinstance(m.get("content"), str)]
                    refs = {ref for ref in wire.stage_refs if any(ref in tool["content"] for tool in tools)}
                    if wire.capture_exposure:
                        wire.wire_digests[number] = {m["tool_call_id"]: sha256(m["content"].encode()).hexdigest()
                                                     for m in tools if isinstance(m.get("tool_call_id"), str)}
                    recovery = any("MODEL TOOL CALL RECOVERY:" in item.get("content", "")
                                   for item in messages if isinstance(item.get("content"), str))
                    meta = {"number": number, "stage": phase, "index": index, "evidence_on_wire": sorted(refs),
                            "serial_tools": request.get("parallel_tool_calls") is False,
                            "format_recovery": recovery,
                            "output_limit_recovery": b"MODEL OUTPUT LIMIT RECOVERY:" in body,
                            "compact_verified_closeout": b"CURRENT SOURCE VERIFIED." in body,
                            "current_receipt_in_closeout": b"CURRENT VERIFIED RECEIPT (" in body,
                            "wire_bytes": len(body)}
                    headers = {"Content-Type": "application/json", "Authorization": "Bearer " + wire.collector.token}
                    if admission := self.headers.get("X-Relay-Admission-Attempt"):
                        headers["X-Relay-Admission-Attempt"] = admission
                    target = Request(wire.collector.base_url + "/chat/completions", data=body, headers=headers)
                    try:
                        with opener.open(target, timeout=112) as response:
                            payload = response.read(16 * 1024 * 1024 + 1)
                    except HTTPError as error:
                        self.deliver(error.code, error.read(1024 * 1024), "application/json")
                        return
                    if len(payload) > 16 * 1024 * 1024:
                        raise ValueError("unexpected response size")
                    attempt = wire.settled(number)
                    if wire.select_faults and index in (1, 2) and attempt.get("usage"):
                        meta["fault_id"] = FAULT_TAG + str(number)
                        meta["supplier_response_sha256"] = sha256(payload).hexdigest()
                        meta["supplier_finish"] = run.magpie_usage(payload)[2]
                        payload = malformed_response(number, attempt["usage"])
                    wire.record(meta)
                    self.deliver(200, payload, "text/event-stream")
                except (ValueError, OSError) as error:
                    wire.errors.append(type(error).__name__)
                    try:
                        self.deliver(502, b'{"error":"campaign transport failed"}', "application/json")
                    except OSError:
                        pass

        try:
            self.server = ThreadingHTTPServer(("127.0.0.1", port), Handler)
        except BaseException:
            self.collector.close()
            raise
        self.thread = threading.Thread(target=self.server.serve_forever, daemon=True)
        self.thread.start()

    @property
    def calls(self):
        return self.offset + len(self.collector.attempts)

    def settled(self, number):
        index = number - self.offset - 1
        cutoff = time.monotonic() + 5
        while time.monotonic() < cutoff:
            with self.collector.lock:
                attempts = self.collector.attempts
                if len(attempts) == index + 1 and attempts[index].get("state") == "completed":
                    return dict(attempts[index])
            time.sleep(0.02)
        raise ValueError("supplier settlement is absent or unknown")

    def begin(self, phase, refs, inject):
        self.phase, self.stage_refs, self.select_faults = phase, tuple(refs), inject

    def record(self, row):
        with (self.output / f"forward-{self.segment:02d}.jsonl").open("a", encoding="utf8") as log:
            log.write(fixture.encode(row) + "\n")
        self.rows.append(row)

    def settle_record(self):
        self.collector.save_receipt(self.output / f"wire-{self.segment:02d}.json")

    def close(self):
        self.server.shutdown()
        self.server.server_close()
        self.thread.join()
        self.collector.close()
        self.settle_record()


def prepare_settings(output, workspace, relay):
    long_run.write_settings(output, workspace, relay)
    path = output / "settings.json"
    settings = rolling.load(path)
    grader = output / "grader/rolling_fixture.py"
    shutil.copyfile(rolling.__file__, grader)
    config = settings["recipes"][0]
    config["argv"][4] = str(grader)
    config["revision"] = "long-2.7-rolling-1"
    settings["environment"]["OPENAI_MAX_OUTPUT_TOKENS"] = str(OUTPUT_TOKENS)
    fixture.save(path, settings)


def prepared_release(workspace, output, phase, final, salt):
    if phase <= rolling.INITIAL_STAGES:
        return long_run.prepare_stage(workspace, phase, phase == rolling.INITIAL_STAGES, None, True)
    profile, control = rolling.release(workspace, output / "releases", phase, salt, final=final)
    refs = (control["id"],)
    if final:
        refs += (original.ORIGINAL, original.CURRENT)
    return SimpleNamespace(instruction=RECURRING, grade=rolling.result_shape(profile, control),
                           script=SimpleNamespace(phase=phase), answer_refs=refs, watched_refs=refs,
                           evidence_sources=(), writable_paths=("billing.py", "adapters.json"),
                           scripted_requests=None)


def read_lines(path):
    return [json.loads(text) for text in path.read_text(encoding="utf8").splitlines()]


def verify_phase(result, stage, outbound_rows, directive_reused, picked_faults, final, *, prior_rows=()):
    events = [line["event"]["event"] for line in read_lines(stage / "native.jsonl") if line["kind"] == "event"]
    if directive_reused and any(e.get("input", {}).get("kind") == "dialogue" for e in events
                                if e["type"] == "user_message_accepted"):
        raise ValueError("a continuation unexpectedly created a new steering directive")
    rows = [row for row in outbound_rows if row["stage"] == result["stage"]]
    faults = [row for row in rows if row.get("fault_id")]
    if not all(row["number"] <= result["requests"] for row in rows):
        raise ValueError("request exceeds the verified checkpoint")
    if picked_faults:
        if len(faults) != 2 or faults[1]["number"] != faults[0]["number"] + 1:
            raise ValueError("expected two consecutive settled injected format errors")
        after = [row for row in rows if faults[0]["number"] < row["number"] <= faults[1]["number"] + 1]
        warnings = sum(e["type"] == "warning" and e.get("message", "").startswith("Malformed model tool arguments")
                       for e in events)
        rejected = {row["fault_id"] for row in faults}
        if warnings < 2 or len(after) != 2 or not all(x["serial_tools"] and x["format_recovery"] for x in after):
            raise ValueError("the Runtime did not take both fresh serial recovery decisions")
        if any(e["type"] == "tool_started" and e["call"]["id"] in rejected for e in events):
            raise ValueError("a rejected tool call was executed")
        result["format_recovery"] = [row["number"] for row in faults]
    evidence_rows = [row for row in (*prior_rows, *rows)
                     if row["stage"] == result["stage"] and row["number"] <= result["requests"]]
    accepted_refs = {ref for row in evidence_rows for ref in row["evidence_on_wire"]}
    if result["stage"] > rolling.INITIAL_STAGES:
        expected = rolling.load(stage.parent / "workspace" / rolling.CONTROL)["id"]
        if expected not in accepted_refs or expected not in result["answer"]:
            raise ValueError("current protected control was not delivered and cited")
    errors = long_run.answer_coverage_errors(result["answer"], result["grade"])
    if final:
        if not {original.ORIGINAL, original.CURRENT} <= accepted_refs:
            errors.append("final historical and current observation contents were not both delivered")
        errors.extend(long_run.audit_answer_errors(long_run.current_claims(result["answer"])))
    result["answer_coverage_errors"] = errors
    result["wire_evidence"] = sorted(accepted_refs)
    result["wire_evidence_requests"] = sorted({row["number"] for row in evidence_rows if row["evidence_on_wire"]})
    result["cold_continuation"] = directive_reused
    return result


def verify_local_grade(binary, directory, target, expected):
    relay = run.Relay(directory, 2)
    try:
        prepare_settings(directory, target, relay)
        prepared = run.PreparedStage("Check the controlled reconciliation inputs.",
                                     expected, long_run.CloseoutCheck(), writable_paths=(),
                                     scripted_requests=2)
        return run.run_stage(binary, directory, target, relay, 1, False, None,
                             prepare=lambda *_: prepared)["grade"]
    finally:
        relay.close()


def check_holdouts(binary, output, workspace):
    receipts = {}
    for mode in rolling.MODES:
        directory = output / "holdouts" / mode
        directory.mkdir(parents=True)
        target = directory / "workspace"
        expected = rolling.prepare_holdout(workspace, target, mode)
        receipts[mode] = verify_local_grade(binary, directory, target, expected)
    return receipts


def accounting(output):
    totals = {"admitted": 0, "settled": 0, "forward_observations": 0, "unresolved": [], "segments": []}
    attempts = []
    for ledger_path in sorted(output.glob("attempts-*.jsonl")):
        segment = int(ledger_path.stem.rsplit("-", 1)[-1])
        ledger = inspect_attempt_ledger(ledger_path)
        if ledger["ledger_error"]:
            raise ValueError(f"invalid supplier ledger in segment {segment}")
        wire_path = output / f"wire-{segment:02d}.json"
        forward = output / f"forward-{segment:02d}.jsonl"
        wire = rolling.load(wire_path)["attempts"]
        segment_file = output / f"segment-{segment:02d}.json"
        reserved = rolling.load(segment_file).get("reserved_local_decisions", 0) if segment_file.is_file() else 0
        planned_limit = rolling.load(output / "manifest.json")["limit"] - totals["admitted"] - reserved
        audited_usage(output, wire_name=wire_path.name, ledger_name=ledger_path.name, request_budget=planned_limit)
        rows = read_lines(forward) if forward.is_file() else []
        if [row["number"] for row in rows] != list(range(totals["admitted"] + 1, totals["admitted"] + len(rows) + 1)):
            raise ValueError(f"forward receipt out of order in segment {segment}")
        attempts.extend(wire)
        totals["admitted"] += ledger["attempts_admitted"]
        totals["settled"] += ledger["attempts_settled"]
        totals["forward_observations"] += len(rows)
        totals["unresolved"].extend({"segment": segment, "attempt": value}
                                    for value in ledger["unresolved_attempts"])
        totals["segments"].append({"segment": segment, "ledger_tip_sha256": ledger["last_sha256"],
                                   "admitted": ledger["attempts_admitted"], "settled": ledger["attempts_settled"]})
    totals["routes"] = route_totals({"attempts": attempts})
    totals["deduction_disclosure"] = deduction_disclosure({"attempts": attempts})
    return totals


def proven_local_refusal(plan, terminal, attempt_receipt, budget, observed):
    receipt = budget["durable_receipt"]
    rejected = attempt_receipt.get("rejections", {})
    attempts = attempt_receipt["attempts"]
    return (
        type(terminal["requests"]) is int
        and terminal["requests"] >= 0
        and plan["forwarded_before"] + terminal["requests"] == observed
        and terminal["failure_class"] == "provider_transport"
        and not terminal["answers"]
        and not terminal["relay_errors"]
        and terminal["unknown_usage_operations"] == [receipt["last_dispatch"]]
        and terminal["unattributed_usage_sequences"] == []
        and terminal["run_id"] == receipt["origin"]["run_id"]
        and attempt_receipt["relay_closed"]
        and attempt_receipt["budget_exceeded"]
        and not attempt_receipt["budget_unknown"]
        and rejected == {"budget_exceeded": 1}
        and bool(attempts)
        and attempts[-1]["state"] == "completed"
        and attempts[-1].get("reported_output_limit_exceeded") is True
    )


def resume_snapshot(output, workspace, *, retain_local_refusal=False):
    manifest = rolling.load(output / "manifest.json")
    if manifest["schema"] != SCHEMA or fixture.digest(output / "settings.json") != manifest["settings_sha256"]:
        raise ValueError("campaign or settings identity changed")
    if (output / "summary.json").exists() or not (output / "failure.json").is_file():
        raise ValueError("continuation requires an orderly stopped nonterminal campaign")
    grader_files = manifest.get("grader_files")
    if grader_files is None:
        # The initial recorded plan predates the explicit grader-file inventory.
        # Its two authored grader modules already have recorded source hashes.
        grader_files = {p.name: fixture.digest(p) for p in
                        (Path(fixture.__file__), Path(rolling.__file__), Path(original.__file__),
                         Path(rolling.__file__).with_name("replay_witness.py"))}
        for name in ("rolling_fixture.py", "long_fixture.py"):
            if grader_files[name] != manifest["files"][name]:
                raise ValueError("initial campaign grader does not match the sealed source")
    for name, digest in grader_files.items():
        if fixture.digest(output / "grader" / name) != digest:
            raise ValueError("the frozen grader changed")
    evidence = accounting(output)
    if (not evidence["admitted"] == evidence["settled"] == evidence["forward_observations"]
            or evidence["unresolved"] or evidence["admitted"] >= manifest["limit"]):
        raise ValueError("the original supplier ledger cannot authorize further requests")
    completed = rolling.load(output / "stages.json") if (output / "stages.json").is_file() else []
    if completed and completed[-1].get("final_stage"):
        raise ValueError("the final stage already delivered; verify its holdouts offline")
    phase = len(completed) + 1
    plan_path = output / "releases" / f"plan-v{phase}.json"
    if not plan_path.is_file():
        raise ValueError("the stopped stage has no frozen intent")
    plan = rolling.load(plan_path)
    if plan["phase"] != phase or plan["protected"] != fixture.protected_hashes(workspace):
        raise ValueError("the stopped stage inputs changed")
    segment = evidence["segments"][-1]["segment"]
    name = f"stage-{phase:02d}"
    locations = [d for d in output.glob(name + "*") if d.is_dir()
                 and (d.name == name or d.name.startswith(name + "-retry-"))]
    locations.sort(key=lambda d: int(d.name.rsplit("-retry-", 1)[-1]) if "-retry-" in d.name else 0)
    if not locations:
        raise ValueError("the stopped stage has no native checkpoint")
    replies = read_lines(locations[-1] / "native.jsonl")
    checkpoint = next((row["value"] for row in reversed(replies)
                       if row["kind"] == "reply" and row.get("id") == "checkpoint" and row.get("ok")), None)
    if not checkpoint or len(checkpoint["budget_observations"]) != 1:
        raise ValueError("the native Task checkpoint is unavailable")
    observation = checkpoint["budget_observations"][0]
    task, budget = observation["task_id"], observation["autonomous_budget"]
    if not any(row["kind"] == "reply" and row.get("id") == "go" and row.get("ok")
               and row.get("value", {}).get("task_id") == task for row in replies):
        raise ValueError("the stopped phase was never acknowledged by the native session")
    if (task != (completed[-1]["task_id"] if completed else task)
            or budget["decision_limit"] != manifest["limit"]
            or budget["deadline_ms"] <= time.time_ns() // 1_000_000):
        raise ValueError("the restored Task and original policy do not agree")
    prior_segment = output / f"segment-{segment:02d}.json"
    prior_gap = rolling.load(prior_segment).get("reserved_local_decisions", 0) if prior_segment.is_file() else 0
    reserved = budget["decisions_used"] - evidence["admitted"]
    receipt = budget["durable_receipt"]
    if receipt["pending_usage"]:
        boundary = locations[-1] / "terminal.json"
        if not (retain_local_refusal and reserved == prior_gap + 1
                and bool(prior_gap) == receipt["earlier_usage_unknown"] and boundary.is_file()
                and proven_local_refusal(plan, rolling.load(boundary), rolling.load(output / f"wire-{segment:02d}.json"),
                                         budget, evidence["admitted"])):
            raise ValueError("the latest native usage cannot be reconciled with a proven local refusal")
    elif reserved != prior_gap or bool(reserved) != receipt["earlier_usage_unknown"]:
        raise ValueError("the restored Task and settled supplier high-water do not agree")
    settings = rolling.load(output / "settings.json")
    port = urlsplit(settings["environment"]["OPENAI_BASE_URL"]).port
    return manifest, completed, plan, segment + 1, port, task, budget, locations[-1], reserved


def recover_committed_stage(binary, output, workspace, stage, plan, task, budget, forwarded):
    """Rejoin a committed answer to the previously verified bytes of that same phase."""
    rows = read_lines(stage / "native.jsonl")
    events = [row["event"] for row in rows if row["kind"] == "event"]
    answers = [row for row in events if row["event"]["type"] == "assistant_message"]
    if not answers or not any(row["event"]["type"] == "turn_completed" for row in events):
        return None
    if len(answers) != 1 or not any(row["kind"] == "session_end" and row["shutdown_ok"]
                                    and row["checkpoint_ok"] for row in rows):
        raise ValueError("committed answer lacks a complete native session receipt")
    answer_sequence = answers[0]["seq"]
    commit_sequence = next((e["seq"] for e in events if e["seq"] > answer_sequence
                            and e["event"]["type"] == "runtime_commit_barrier"), None)
    answer = answers[0]["event"]["content"]
    if not commit_sequence:
        raise ValueError("the native answer is uncommitted")
    if not all(ref in answer for ref in plan["prepared"]["answer_refs"]):
        return None
    name = f"stage-{plan['phase']:02d}"
    attempts = [path for path in output.glob(name + "*") if path.is_dir()
                and (path.name == name or path.name.startswith(name + "-retry-"))]
    attempts.sort(key=lambda path: int(path.name.rsplit("-retry-", 1)[-1]) if "-retry-" in path.name else 0)
    if attempts[-1] != stage:
        raise ValueError("the inspected stage is not the latest attempted phase")
    verifier = None
    for attempt in attempts:
        journal = read_lines(attempt / "native.jsonl")
        seen = any(line["kind"] == "event" and line["event"]["event"]["type"] == "execution_verification_pass"
                   for line in journal)
        for line in journal:
            if line["kind"] != "event":
                continue
            event = line["event"]["event"]
            if event["type"] != "tool_finished":
                continue
            tool = event["output"]
            if tool["ok"] and tool["tool_name"] in ("fs.write", "edit.replace"):
                verifier = None
            if tool["tool_name"] == "verify.run":
                verifier = None
                metadata = tool.get("metadata", {})
                if (tool["ok"] and metadata.get("recipe_id") == RECIPE
                        and metadata.get("verification_identity_stable")):
                    grade = json.loads(tool["model_content"].splitlines()[0])
                    verifier = (attempt.name, seen, grade)
    expected = plan["prepared"]["grade"]
    if verifier is None or not verifier[1] or verifier[2] != expected:
        # This is a settled turn, but the active stage still needs verification.
        return None
    directory = output / "delivery-rechecks" / name
    directory.mkdir(parents=True)
    target = directory / "workspace"
    shutil.copytree(workspace, target)
    grade = verify_local_grade(binary, directory, target, expected)
    checkpoint = next(row["value"] for row in reversed(rows)
                      if row["kind"] == "reply" and row.get("id") == "checkpoint" and row["ok"])
    run_id = next(row["snapshot"]["run_id"] for row in rows if row["kind"] == "session_ready")
    result = {"stage": plan["phase"], "task_id": task, "run_id": run_id, "requests": forwarded,
              "budget": budget, "checkpoint": checkpoint["artifact"],
              "snapshot_sequence": checkpoint["snapshot_sequence"], "checkpoint_bytes": checkpoint["bytes"],
              "answer": answer, "assistant_sequence": answer_sequence, "commit_sequence": commit_sequence,
              "grade": grade, "prior_exact_verification": verifier[0],
              "independent_delivery_recheck": str(directory.relative_to(output))}
    publish(stage / "native-result.json", result)
    return result


def verified_totals_settings(output):
    """Retain the original judge and print its known result after successful verification."""
    template = Path(__file__).with_name("verified_rolling.py")
    grader = output / "grader" / template.name
    if grader.exists():
        if fixture.digest(grader) != fixture.digest(template):
            raise ValueError("the existing verified totals wrapper changed")
    else:
        shutil.copyfile(template, grader)
    config = rolling.load(output / "settings.json")
    recipe = config["recipes"][0]
    if recipe["id"] != RECIPE or Path(recipe["argv"][4]).name != "rolling_fixture.py":
        raise ValueError("verified totals require the original rolling acceptance")
    recipe["argv"][4] = str(grader)
    recipe["revision"] += "-verified-totals"
    path = output / "settings-verified-totals.json"
    if path.exists():
        if rolling.load(path) != config:
            raise ValueError("the verified totals profile changed")
    else:
        publish(path, config)
    return path


def campaign_summary(completed, *, requests, segment, reserved, holdouts):
    final = completed[-1]
    budget = final["budget"]
    failed_answers = {row["stage"]: row["answer_coverage_errors"]
                      for row in completed if row["answer_coverage_errors"]}
    return {
        "schema": SCHEMA, "task_id": final["task_id"], "requests": requests, "stages": len(completed),
        "cold_restores": len(completed) - 1, "recovery_segments": segment, "reserved_local_decisions": reserved,
        "format_recovery_phases": [row["stage"] for row in completed if row.get("format_recovery")],
        "holdout": holdouts, "qualified": not failed_answers,
        "qualified_stage_answers": len(completed) - len(failed_answers),
        "stage_answer_failures": failed_answers, "final_answer_qualified": not final["answer_coverage_errors"],
        "elapsed_seconds": round((budget["observed_at_ms"] - budget["started_at_ms"]) / 1000),
        "final_grade": final["grade"], "final_answer": final["answer"],
    }


def run_campaign(binary, output, *, upstream, budget=LIMIT, target=TARGET, resume=False,
                 verified_totals=False, clarify_rolling_scope=False, retain_local_refusal=False):
    workspace = output / "workspace"
    prior_rows = []
    if resume:
        manifest, completed, pending, segment, port, task, prior, stopped_stage, reserved = resume_snapshot(
            output, workspace, retain_local_refusal=retain_local_refusal)
        budget, target, salt = manifest["limit"], manifest["task_target"], manifest["release_seed"]
        submitted = prior["decisions_used"] - reserved
        receipts = [read_lines(path) for path in sorted(output.glob("forward-*.jsonl"))]
        prior_rows = [row for batch in receipts for row in batch]
        delivered = stopped_stage / "native-result.json"
        result = None
        if not pending["final"]:
            result = (rolling.load(delivered) if delivered.is_file() else
                      recover_committed_stage(binary, output, workspace, stopped_stage,
                                              pending, task, prior, submitted))
        if result is not None:
            # The native process already committed this phase's answer. It
            # can cite a protected input it actually read earlier in the
            # same phase, including before an orderly restart.
            if (result["task_id"] != task or result["stage"] != pending["phase"]
                    or result["requests"] != submitted or result["budget"]["deadline_ms"] != prior["deadline_ms"]
                    or result["grade"] != pending["prepared"]["grade"]
                    or result["commit_sequence"] <= result["assistant_sequence"]):
                raise ValueError("committed native delivery does not match the settled stage")
            result = verify_phase(result, stopped_stage, receipts[-1], False, pending["inject"], False,
                                  prior_rows=prior_rows)
            result["final_stage"] = False
            result["accepted_from_committed_delivery"] = True
            completed.append(result)
            publish(output / "stages.json", completed)
            print(f"phase={result['stage']} accepted previously committed answer at {submitted} requests", flush=True)
            pending = None
        if clarify_rolling_scope and (pending is None or pending["phase"] <= rolling.INITIAL_STAGES):
            raise ValueError("rolling scope clarification requires a pending release after completed migration stages")
    else:
        if clarify_rolling_scope or retain_local_refusal:
            raise ValueError("the selected recovery option requires an existing Task")
        output.mkdir(parents=True)
        original.initialize(workspace)
        (output / "releases").mkdir()
        salt = secrets.token_hex(16)
        completed, pending, task, prior = [], None, None, None
        segment, port, submitted, reserved = 1, 0, 0, 0
    relay = CampaignWire(output, budget, upstream=upstream, submitted=submitted, port=port, segment=segment,
                         reserved_local=reserved)
    selected = [row["stage"] for row in completed if row.get("format_recovery")]
    failure = output / f"failure-{segment:02d}.json"
    try:
        if not resume:
            prepare_settings(output, workspace, relay)
            publish(output / "manifest.json", {"schema": SCHEMA, "binary_sha256": fixture.digest(binary),
                    "settings_sha256": fixture.digest(output / "settings.json"),
                    "files": {path.name: fixture.digest(path) for path in
                              (Path(__file__), Path(rolling.__file__), Path(original.__file__), Path(run.__file__))},
                    "grader_files": {p.name: fixture.digest(p) for p in (output / "grader").glob("*.py")},
                    "model": MAGPIE, "task_target": target, "limit": budget, "max_output_tokens": OUTPUT_TOKENS,
                    "release_seed": salt, "initial_stages": original.STAGE_NAMES,
                    "fault_plan": "two consecutive settled responses in phase two, after half target, and at final closeout"})
        settings = output / "settings.json"
        previous_segment = output / f"segment-{segment - 1:02d}.json"
        if resume and previous_segment.is_file() and rolling.load(previous_segment).get("verified_totals"):
            verified_totals = True
        if verified_totals:
            settings = verified_totals_settings(output)
        publish(output / f"segment-{segment:02d}.json", {"binary_sha256": fixture.digest(binary),
                "forwarded_before": submitted, "initial_task_id": task,
                "reserved_local_decisions": reserved, "reported_output_guard": REPORTED_OUTPUT_GUARD,
                "original_deadline": (prior or {}).get("deadline_ms"),
                "settings_sha256": fixture.digest(settings), "verified_totals": verified_totals,
                "scope_clarification": RECURRING if clarify_rolling_scope else None})
        for phase in range(len(completed) + 1, STAGE_LIMIT + 1):
            previous = completed[-1] if completed else None
            retry = 0
            prior_budget = None
            if pending:
                final, inject = pending["final"], pending["inject"]
                prepared = SimpleNamespace(**pending["prepared"], script=SimpleNamespace(phase=phase),
                                           evidence_sources=(), scripted_requests=None)
                continued, retry = not clarify_rolling_scope, segment - 1
                if clarify_rolling_scope:
                    prepared.instruction = RECURRING
                prior_budget = {key: prior[key] for key in ("decisions_used", "decision_limit", "deadline_ms")}
                pending = None
            else:
                final = phase > rolling.INITIAL_STAGES + len(rolling.MODES) and relay.calls >= target
                inject = phase == 2 or final or (len(selected) == 1 and relay.calls >= target // 2)
                prepared = prepared_release(workspace, output, phase, final, salt)
                continued = phase > rolling.INITIAL_STAGES + 1
                stage_plan = output / "releases" / f"plan-v{phase}.json"
                publish(stage_plan, {"phase": phase, "task_id": task, "forwarded_before": relay.calls,
                                     "continued": continued, "final": final, "inject": inject,
                                     "prepared": {"instruction": prepared.instruction, "grade": prepared.grade,
                                                  "answer_refs": prepared.answer_refs,
                                                  "watched_refs": getattr(prepared, "watched_refs", prepared.answer_refs),
                                                  "writable_paths": prepared.writable_paths},
                                     "protected": fixture.protected_hashes(workspace)})
            relay.begin(phase, prepared.answer_refs, inject)
            stage = output / (f"stage-{phase:02d}" + (f"-retry-{retry}" if retry else ""))
            result = run.run_stage(binary, output, workspace, relay, phase, final, task,
                                   prepare=lambda *_: prepared, continued=continued, retry=retry,
                                   prior_budget=prior_budget, settings_path=settings)
            publish(stage / "native-result.json", result)
            task = result["task_id"]
            if previous and (result["run_id"] == previous["run_id"]
                    or result["budget"]["deadline_ms"] != previous["budget"]["deadline_ms"]
                    or result["snapshot_sequence"] <= previous["snapshot_sequence"]):
                raise ValueError("cold restore did not preserve the task, deadline and progression")
            result = verify_phase(result, stage, relay.rows, continued, inject, final, prior_rows=prior_rows)
            result["final_stage"] = final
            completed.append(result)
            publish(output / "stages.json", completed)
            if result.get("format_recovery"):
                selected.append(phase)
            print(f"phase={phase} forwarded={relay.calls} cold={bool(previous)} "
                  f"faults={result.get('format_recovery', [])} answer_errors={len(result['answer_coverage_errors'])}",
                  flush=True)
            if final:
                holdouts = check_holdouts(binary, output, workspace)
                return campaign_summary(completed, requests=relay.calls, segment=segment, reserved=reserved,
                                        holdouts=holdouts)
        raise ValueError("release schedule ended before qualifying for closeout")
    except Exception as error:
        body = {"requests": relay.calls, "completed_phases": len(completed), "segment": segment,
                "error": str(error), "type": type(error).__name__}
        publish(failure, body)
        publish(output / "failure.json", body)
        raise
    finally:
        relay.close()
        publish(output / f"accounting-{segment:02d}.json", accounting(output))
        publish(output / "accounting.json", rolling.load(output / f"accounting-{segment:02d}.json"))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, required=True)
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--resume", action="store_true", help="resume a stopped stage with verified settled usage")
    parser.add_argument("--verified-totals", action="store_true",
                        help="include already validated totals in the rolling recipe receipts")
    parser.add_argument("--clarify-rolling-scope", action="store_true",
                        help="on a settled resume, steer the same Task to the active release")
    parser.add_argument("--retain-local-refusal", action="store_true",
                        help="keep a proven pre-forward refusal charged to the same native budget")
    args = parser.parse_args()
    output = args.out.resolve()
    if output.is_relative_to(Path(__file__).resolve().parents[2]):
        parser.error("use a fresh synthetic campaign directory outside the source tree")
    result = run_campaign(args.binary.resolve(strict=True), output, upstream="http://127.0.0.1:3425",
                          resume=args.resume, verified_totals=args.verified_totals,
                          clarify_rolling_scope=args.clarify_rolling_scope,
                          retain_local_refusal=args.retain_local_refusal)
    settled = rolling.load(output / "accounting.json")
    if (settled["unresolved"] or
        not result["requests"] == settled["admitted"] == settled["settled"] == settled["forward_observations"]):
        raise ValueError("the completed supplier ledger does not match the native Task")
    publish(output / "summary.json", result)
    return 0 if result["qualified"] else 1


if __name__ == "__main__":
    raise SystemExit(main())
