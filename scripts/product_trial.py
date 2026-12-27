"""Drive the packaged agent through its normal instruction and approval interfaces."""

import asyncio
from collections import defaultdict
from contextlib import contextmanager
from decimal import Decimal
from hashlib import file_digest
import json
import os
from pathlib import Path
import re
from time import monotonic

from terminal_bench_pilot.credential_relay import CredentialRelay, billing_observation, cache_usage_observation

MAGPIE = "auto/deepseek-v4.1-flash"
REQUESTS = 24
OUTPUT_TOKENS = 4096
FINISH = {"turn_failed", "turn_cancelled"}
FILE_TOOLS = {"fs.write", "edit.replace", "edit.patch", "edit.append", "edit.json"}


def write_json(path, value):
    path.write_text(json.dumps(value, ensure_ascii=False, indent=2) + "\n", encoding="utf8", newline="\n")


def digest(path):
    # Debug session binaries can be much larger than the remaining memory
    # of a CI worker. Stream the exact bytes even for a sparse executable.
    with path.open("rb") as source:
        return file_digest(source, "sha256").hexdigest()


_TEST_CONTEXT = re.compile(r"\b(?:tests?|verification|unittest)\b")
_TEST_EXIT = re.compile(r"\bexit(?:\s+(?:code|status))?\s*(?:[=:]\s*)?([+-]?\d{1,10})\b")
_TEST_PASSED = re.compile(
    r"\btests?\s+(?:passed|pass|succeeded)\b|\btest suite is green\b|"
    r"\bran\s+\d+\s+tests?,\s*ok\b|^(?:after|current|result|status)\s*:\s*(?:pass(?:ed)?|ok)\b"
)
_TEST_FAILED = re.compile(
    r"\btests?\s+(?:failed|did not pass)\b|\bnot\s+(?:ok|passed|passing)\b|"
    r"^(?:after|current|result|status)\s*:\s*fail(?:ed)?\b"
)
_HISTORICAL_STATUS = re.compile(
    r"^(?:(?:on|for|in)\s+)?(?:the\s+)?(?:before|pre[- ]edit|baseline|earlier|previous|old)\b"
)
_UNCONFIRMED_STATUS = re.compile(r"\b(?:if|expected|would|should|will|not run|did not run|not exit)\b")


def _current_test_pass(review, recipe):
    receipts = [
        row for row in review.get("checks", [])
        if row["recipe"]["recipe_id"] == recipe
        and row["source_status"] == "matches_observed_inputs"
        and row["passed"] is True
        and type(row.get("exit_code")) is int and row["exit_code"] == 0
    ]
    return receipts[0] if len(receipts) == 1 else None


def reported_test_result(review, recipe):
    """Match a committed test report to the current native passing receipt."""
    answer = review.get("answer") or {}
    if review.get("delivery") != "delivered" or answer.get("addresses_current_instruction") is not True:
        return {"status": "delivery_unconfirmed"}
    receipt = _current_test_pass(review, recipe)
    if receipt is None:
        return {"status": "current_pass_unconfirmed"}

    in_results = False
    historical_section = False
    fenced = False
    statuses = set()
    for raw in answer.get("text", "").splitlines():
        if raw.lstrip().startswith(("\u0060" * 3, "~~~")):
            fenced = not fenced
            continue
        if fenced or raw.lstrip().startswith(">"):
            continue
        line = raw.lower().replace("\u0060", "").replace("*", "").strip(" \t-")
        contextual = bool(_TEST_CONTEXT.search(line)) or recipe.lower() in line
        if line.startswith("#") or (line.endswith(":") and contextual):
            historical_section = bool(_HISTORICAL_STATUS.match(line.lstrip("# ")))
            in_results = contextual
        if historical_section or _HISTORICAL_STATUS.match(line) or _UNCONFIRMED_STATUS.search(line):
            continue
        if not (in_results or contextual):
            continue
        statuses.update(int(m.group(1)) == 0 for m in _TEST_EXIT.finditer(line))
        if _TEST_FAILED.search(line):
            statuses.add(False)
        if _TEST_PASSED.search(line):
            statuses.add(True)
    status = ("contradicts_receipt" if False in statuses else
              "matches_receipt" if True in statuses else "report_unconfirmed")
    return {"status": status, "recipe": recipe, "receipt": receipt["position"], "exit_code": 0}


def clean_env():
    env = {key: value for key, value in os.environ.items() if key.upper() in {
        "PATH", "SYSTEMROOT", "SYSTEMDRIVE", "WINDIR", "COMSPEC", "PATHEXT", "TEMP", "TMP",
        "TMPDIR", "USERPROFILE", "LOCALAPPDATA", "APPDATA", "HOME", "LANG", "LC_ALL",
    }}
    env.update(HTTP_PROXY="http://127.0.0.1:9", HTTPS_PROXY="http://127.0.0.1:9",
               ALL_PROXY="http://127.0.0.1:9", NO_PROXY="127.0.0.1,localhost", PYTHONUTF8="1")
    return env


def native_profile(directory, project, endpoint, model, *, state=None, recipes=(), rollout=None,
                   memory=False, extra_tools=(), system_policy=None):
    profile = directory / "profile.json"
    config = {
        "schema": "agent.session.v1", "workspace": str(project),
        "state_dir": str(state or directory / "state"),
        "context": "dynamic", "max_decisions": REQUESTS, "timeout_secs": 480,
        "transport_recoveries": 0, "recipes": list(recipes),
        "always_loaded_tools": list(extra_tools),
        "environment": provider_environment(endpoint, model),
    }
    if rollout:
        config["policy_rollout"] = rollout
    if memory:
        config["project_memory_write"] = True
    if system_policy is not None:
        config["system_policy_file"] = str(system_policy)
    write_json(profile, config)
    return profile


def provider_environment(endpoint, model):
    return {
        "OPENAI_BASE_URL": endpoint, "OPENAI_MODEL": model, "OPENAI_API_PROTOCOL": "chat",
        "OPENAI_CONTEXT_WINDOW": "32768", "OPENAI_MAX_OUTPUT_TOKENS": str(OUTPUT_TOKENS),
        "OPENAI_CHAT_THINKING": "disabled", "OPENAI_RETRY_ATTEMPT_LIMIT": "1",
        "OPENAI_REQUEST_TIMEOUT_SECS": "90", "MAINTENANCE_MAX_CALLS_PER_MAINTAIN": "0",
    }


def relay_environment(relay):
    """Enable the read-only ledger and typed pre-forward refusals only for our private relay."""
    return {**provider_environment(relay.base_url, MAGPIE),
            "OPENAI_CUMULATIVE_BUDGET_FEEDBACK":"1", "OPENAI_TRUST_RELAY_STOP_REASONS":"1"}


def run_id_events(rows):
    return [row["event"] for row in rows if row["kind"] == "event"]


async def native_turn(binary, directory, project, profile, nonce, name, instruction, permits,
                      *, expected_task=None, cancel_before_write=False, continued=False, isolated=False,
                      process_env=None, timeout=495, resume_with_model_change=None):
    """Use a positional first instruction and the operator's typed continuation lane."""
    start = monotonic()
    argv = [str(binary)]
    if profile is not None:
        argv.append(f"--settings={profile}")
    argv.extend([f"--session={name}", "--jsonl", "--interactive-approvals"])
    if resume_with_model_change is not None:
        argv.append(f"--resume-with-model-change={resume_with_model_change}")
    if isolated:
        argv.append("--isolated")
    if continued:
        argv.append("--continue")
    elif expected_task is None:
        argv.append(instruction)
    env = {**clean_env(), **(process_env or {}), "OPENAI_API_KEY": nonce}
    with (directory / "native.jsonl").open("w", encoding="utf8") as journal, \
            (directory / "stderr.txt").open("wb") as stderr:
        child = await asyncio.create_subprocess_exec(
            *argv, cwd=project, env=env,
            stdin=asyncio.subprocess.PIPE, stdout=asyncio.subprocess.PIPE, stderr=stderr, limit=4 * 1024 * 1024,
        )
        rows, approvals = [], []
        ready, task_id, turn_id = None, expected_task, None
        cancel_requested = False

        async def send(identity, **command):
            child.stdin.write((json.dumps({"id": identity, "command": command}, ensure_ascii=False) + "\n").encode())
            await child.stdin.drain()

        async def consume():
            nonlocal ready, task_id, turn_id, cancel_requested
            async for line in child.stdout:
                journal.write(line.decode())
                journal.flush()
                row = json.loads(line)
                rows.append(row)
                kind = row["kind"]
                if kind == "session_ready":
                    ready = row
                    if expected_task is not None:
                        assert ready["resumed_from_checkpoint"] and ready["snapshot"]["focus_task_id"] == expected_task
                        if not continued:
                            await send("correct", op="steer", task_id=expected_task, instruction=instruction)
                elif kind == "goal_started":
                    task_id = row["value"]["task_id"]
                elif kind == "approval_requested":
                    request = row["request"]
                    tool = request["tool"]
                    if cancel_before_write and tool in FILE_TOOLS and not cancel_requested:
                        assert task_id and turn_id, "approval must follow task and turn admission"
                        cancel_requested = True
                        await send("cancel", op="cancel", task_id=task_id, turn_id=turn_id)
                        continue
                    allowed = not cancel_requested and permits(tool, request["arguments"])
                    approvals.append({"tool": tool, "allowed": allowed, "request_id": request["request_id"]})
                    await send("approval", op="approval_respond", request_id=request["request_id"],
                               decision="Allow" if allowed else "Deny")
                elif kind == "reply":
                    if row["id"] == "correct":
                        assert row["ok"] and row["value"]["task_id"] == expected_task and row["value"]["status"] == "applied", row
                    if row["id"] == "cancel":
                        assert row["ok"] and row["value"].get("status") != "expected_identity_mismatch", row
                elif kind == "event":
                    event = row["event"]["event"]
                    event_type = event["type"]
                    if event_type == "focus_changed" and task_id is None:
                        task_id = event["task_id"]
                    if event_type == "model_started":
                        turn_id = event["turn_id"]
                    barrier = event_type == "runtime_commit_barrier" and event.get("kind") == "turn"
                    if expected_task and not continued and (barrier or event_type in FINISH):
                        # The persistent stdin lane remains alive until the
                        # operator closes it. Successful turns already settled.
                        await send("shutdown", op="shutdown")

        try:
            await asyncio.wait_for(consume(), timeout=timeout)
            code = await child.wait()
        finally:
            if child.returncode is None:
                child.kill()
                await child.wait()
            child.stdin.close()
    return {
        "code": code, "ready": ready, "task_id": task_id, "approvals": approvals,
        "cancel_requested": cancel_requested, "seconds": round(monotonic() - start, 3),
        "events": run_id_events(rows),
    }


async def offline_command(binary, project, profile, *args, process_env=None):
    selection = [f"--settings={profile}"] if profile is not None else []
    child = await asyncio.create_subprocess_exec(
        str(binary), *selection, *args, cwd=project, env={**clean_env(), **(process_env or {})},
        stdin=asyncio.subprocess.DEVNULL, stdout=asyncio.subprocess.PIPE, stderr=asyncio.subprocess.PIPE,
    )
    try:
        output, error = await asyncio.wait_for(child.communicate(), timeout=60)
    finally:
        if child.returncode is None:
            child.kill()
            await child.wait()
    if child.returncode:
        raise RuntimeError(error.decode(errors="replace")[:1100])
    return output


async def inspect(binary, project, profile, *args, process_env=None):
    return json.loads(await offline_command(binary, project, profile, *args, process_env=process_env))


async def ordinary_project(binary, directory, project, *, rollout=None, compact_restored=False,
                           compact_live=False, timeout_secs=480, discovery_env=None):
    """Use the product's own discovery and a trial-local operator profile."""
    owner = directory / "operator"
    owner.mkdir()
    env = {**(discovery_env or {}), "LOCALAPPDATA" if os.name == "nt" else "HOME": str(owner)}
    result = await offline_command(binary, project, None, "--init", process_env=env)
    profile = Path(result.decode("utf8").strip())
    if not profile.parent.samefile(owner / ".focus-agent-profiles"):
        raise ValueError("unexpected operator profile location")
    config = json.loads(profile.read_text(encoding="utf8"))
    if config["max_decisions"] != REQUESTS:
        raise ValueError("ordinary project budget differs from the frozen budget")
    config.update(timeout_secs=timeout_secs, transport_recoveries=0)
    if compact_restored:
        config["compact_restored_verification_receipts"] = True
    if compact_live:
        config["compact_live_verification_receipts"] = True
    if rollout is not None:
        config["policy_rollout"] = rollout
    write_json(profile, config)
    settings = await inspect(binary, project, None, "--check-settings", process_env=env)
    if settings["declared_grants"] != 0 or settings["supplier_calls"] != 0:
        raise ValueError("ordinary discovery unexpectedly granted an action or used the provider")
    if rollout and settings["system_policy_sha256"] != rollout["versions"][rollout["new_sessions"]]["sha256"]:
        raise ValueError("ordinary project selected a different workflow policy")
    return env, {recipe["recipe_id"] for recipe in settings["verification_recipes"]}


def permits_paths(paths, recipes):
    def permits(name, args):
        if name == "verify.run":
            return args.get("recipe_id") in recipes
        if name not in FILE_TOOLS:
            return False
        requested = [row.get("path") for row in args.get("files", [])] if name == "edit.patch" else [args.get("path")]
        return bool(requested) and all(path in paths for path in requested)
    return permits


@contextmanager
def magpie(directory, identity, *, request_context_markers=None, request_budget=REQUESTS,
           input_budget=390000, output_budget=98000):
    relay = CredentialRelay(
        upstream="http://127.0.0.1:3425", credential="", model=MAGPIE,
        allow_unauthenticated_loopback=True, max_requests=request_budget,
        max_body_bytes=192 * 1024, max_output_tokens=OUTPUT_TOKENS,
        max_input_tokens_total=input_budget, max_output_tokens_total=output_budget,
        upstream_timeout_secs=65, upstream_total_timeout_secs=80,
        max_consecutive_unknown_attempts=1,
        ledger_identity=identity, attempt_ledger_path=directory / "attempts.jsonl",
        request_context_markers=request_context_markers,
        trace_wire_prefix=True,
    )
    try:
        yield relay
    finally:
        relay.close()
        relay.save_receipt(directory / "wire.json")


def _settled_usage(attempt):
    if attempt.get("state") != "completed":
        return None
    usage = attempt.get("usage")
    if isinstance(usage, dict):
        input_tokens, output_tokens = usage.get("prompt_tokens"), usage.get("completion_tokens")
        if any(type(count) is not int or count < 0 for count in (input_tokens, output_tokens)):
            return None
        read, write = cache_usage_observation(usage, input_tokens, legacy="cache_read" not in attempt)
        return (input_tokens, output_tokens, billing_observation(usage), {**read, "write": write})
    if type(attempt.get("input_tokens")) is int and type(attempt.get("output_tokens")) is int:
        # The relay can publish a verifiable settlement before the wire export.
        read = attempt.get("cache_read") or {"state": "unknown", "tokens": None}
        write = attempt.get("cache_write")
        return (attempt["input_tokens"], attempt["output_tokens"],
                attempt.get("billing") or {"route": "other", "amounts": {}},
                {**read, "write": write})
    return None


def route_totals(receipt):
    routes = defaultdict(lambda: defaultdict(int))
    for attempt in receipt["attempts"]:
        settled = _settled_usage(attempt)
        if settled is None:
            routes["unknown"]["requests"] += 1
            continue
        input_tokens, output_tokens, billing, cache_read = settled
        row = routes[billing["route"]]
        row["requests"] += 1
        row["input"] += input_tokens
        row["output"] += output_tokens
        if cache_read["state"] == "observed":
            row["cache_hits"] += cache_read["tokens"]
            row["cache_basis"] += input_tokens
        else:
            key = {"conflict": "cache_conflicts", "invalid": "cache_invalid", "unknown": "cache_unknown"}
            row[key[cache_read["state"]]] += 1
        write = cache_read["write"]
        if write is None:
            row["cache_write_unknown"] += 1
        elif write["state"] == "observed":
            row["cache_write_reported"] += 1
            row["cache_write_tokens"] += write["reported_tokens"]
            for ttl, count in write["ttl_tokens"].items():
                row["cache_write_" + ttl] += count
        else:
            row["cache_write_" + write["state"]] += 1
        for key, value in billing["amounts"].items():
            row[key] += Decimal(value)
            row[key + "_receipts"] += 1
    return {route: {key: str(value) if isinstance(value, Decimal) else value for key, value in counts.items()}
            for route, counts in routes.items()}


def deduction_disclosure(receipt):
    """Count disclosed amounts independently of token settlement and route attribution."""
    routes = defaultdict(lambda: {"settled_requests": 0, "amount_reported": 0, "amount_missing": 0})
    unsettled = 0
    for attempt in receipt["attempts"]:
        settled = _settled_usage(attempt)
        if settled is None:
            unsettled += 1
            continue
        _, _, billing, _ = settled
        coverage = routes[billing["route"]]
        coverage["settled_requests"] += 1
        coverage["amount_reported" if billing["amounts"] else "amount_missing"] += 1
    return {"settled_requests": sum(row["settled_requests"] for row in routes.values()),
            "unsettled_requests": unsettled,
            "amount_reported": sum(row["amount_reported"] for row in routes.values()),
            "amount_missing": sum(row["amount_missing"] for row in routes.values()),
            "route_unattributed": routes.get("other", {}).get("settled_requests", 0),
            "by_route": dict(routes)}


def _first_current_pass(rows, check, task_id, turn_id):
    """Recover the first surviving native pass from the reviewed receipt's turn."""
    sequence = check["position"]["sequence"]
    if not 0 < sequence <= len(rows):
        return None
    latest = rows[sequence - 1][1]["event"]
    latest_facts = (latest.get("facts") or {}).get("facts") or {}
    latest_identity = (latest_facts.get("invocation") or {}).get("identity") or {}
    arguments = latest_identity.get("argument_digest")
    if not arguments:
        return None

    first = None
    matched = False
    for index, row in rows:
        event = row["event"]
        directive_changed = (event["type"] == "user_message_accepted" and event.get("source") == "user"
                             and event.get("lifecycle") == "applied" and event.get("task_id") == task_id)
        world_changed = event["type"] == "execution_frontier" and event.get("delta") in {
            "observed_world_change", "world_invalidated_unknown",
        }
        if directive_changed or world_changed:
            first, matched = None, False
        if event["type"] != "tool_finished":
            continue
        output = event["output"]
        recorded_facts = event.get("facts") or {}
        facts = recorded_facts.get("facts") or {}
        if facts.get("may_mutate_workspace") is True:
            first, matched = None, False
        probe = facts.get("verification_probe") or {}
        invocation = (facts.get("invocation") or {}).get("identity") or {}
        if (recorded_facts.get("version") != 1 or probe != check["recipe"]
                or output.get("tool_name") != "verify.run" or invocation.get("tool_name") != "verify.run"
                or invocation.get("run_id") != row["run_id"] or invocation.get("turn_id") != turn_id
                or invocation.get("task_id") != task_id or invocation.get("call_id") != output.get("call_id")
                or invocation.get("argument_digest") != arguments):
            continue
        proc = facts.get("process_outcome") or {}
        if proc.get("state") != "exited" or proc.get("output_pending") is not False:
            continue
        if (output.get("ok") is not True or proc.get("success") is not True
                or type(proc.get("exit_code")) is not int or proc["exit_code"] != 0
                or facts.get("verification_source_digest") != check["source_digest"]
                or not output.get("artifact_ref")):
            first, matched = None, False
            continue
        if first is None:
            first = index
        if row["seq"] == sequence:
            matched = output.get("call_id") == check["call_id"] and output["artifact_ref"] == check["artifact"]
    return first if matched else None


def _supplier_attempt_windows(events, attempts):
    """Match settled relay forwards to distinct native attempt windows on the same host."""
    admitted = {}
    by_usage = defaultdict(list)
    for index, row in enumerate(events):
        event = row["event"]
        if event["type"] != "model_attempt":
            continue
        attempt, state = event["attempt"], event["state"]
        scope = row["run_id"], attempt["task_id"], attempt["turn_id"]
        identity = (*scope, attempt["operation_id"], attempt["generation"], attempt["number"])
        if state["kind"] == "admitted":
            if identity in admitted:
                return None
            admitted[identity] = index
            continue
        started = admitted.pop(identity, None)
        if started is not None and state["kind"] == "settled":
            usage = state.get("usage") or {}
            by_usage[(usage.get("input_tokens"), usage.get("output_tokens"))].append((started, index, scope))
    windows = []
    previous = -1
    for attempt in attempts:
        at = attempt.get("admitted_at_ms")
        settled = _settled_usage(attempt)
        if type(at) is not int or settled is None:
            return None
        matches = [window for window in by_usage[settled[:2]]
                   if events[window[0]]["timestamp_ms"] <= at <= events[window[1]]["timestamp_ms"]]
        if len(matches) != 1 or matches[0][0] <= previous:
            return None
        windows.append(matches[0])
        previous = matches[0][1]
    return windows


def _requests_around_native_boundary(events, receipt, scope, boundary, delivery, through, after):
    attempts = receipt["attempts"]
    windows = (_supplier_attempt_windows(events, attempts)
               if receipt.get("relay_closed") is True and receipt.get("active_calls") == 0 else None)
    if not windows:
        return None
    first_current = next((start for start, _, owner in windows if owner == scope), None)
    if first_current is None:
        return None
    phases = {"earlier_turns": [], through: [], after: []}
    for attempt, (start, end, owner) in zip(attempts, windows, strict=True):
        if owner == scope and end < boundary:
            phase = through
        elif owner == scope and boundary < start <= end < delivery:
            phase = after
        elif owner[1] == scope[1] and owner != scope and end < first_current:
            phase = "earlier_turns"
        else:
            return None
        phases[phase].append(attempt)
    return {
        phase: {
            "requests": len(forwards),
            "routes": route_totals({"attempts": forwards}),
            "deduction_disclosure": deduction_disclosure({"attempts": forwards}),
        }
        for phase, forwards in phases.items()
    }


def requests_by_verification(events, review, receipt, recipe):
    """Partition a closed trial using current-source native test and delivery events."""
    answer = review.get("answer") or {}
    if review.get("delivery") != "delivered" or answer.get("addresses_current_instruction") is not True:
        return {"status": "delivery_unconfirmed"}
    check = _current_test_pass(review, recipe)
    if (check is None or not check.get("source_digest") or not check.get("directive")
            or check["directive"] != answer.get("directive")):
        return {"status": "current_pass_unconfirmed"}
    position = answer["position"]
    scope = position["run_id"], review["task_id"], answer["turn_id"]
    if check["position"]["run_id"] != scope[0]:
        return {"status": "current_pass_unconfirmed"}
    rows = [(index, row) for index, row in enumerate(events)
            if row["run_id"] == scope[0] and row["seq"] <= position["sequence"]]
    if len(rows) != position["sequence"] or not rows or any(
        row["seq"] != seq for seq, (_, row) in enumerate(rows, start=1)
    ):
        return {"status": "native_history_unconfirmed"}
    terminal = rows[-1][1]["event"]
    if terminal["type"] != "runtime_commit_barrier" or terminal.get("kind") != "turn":
        return {"status": "native_history_unconfirmed"}
    boundary = _first_current_pass(rows, check, scope[1], scope[2])
    if boundary is None:
        return {"status": "current_pass_unconfirmed"}

    phases = _requests_around_native_boundary(
        events, receipt, scope, boundary, rows[-1][0], "through_acceptance", "acceptance_to_delivery",
    )
    if phases is None:
        return {"status": "attempt_mapping_unconfirmed"}
    return {
        "status": "observed",
        "recipe": recipe,
        "first_pass": {"run_id": scope[0], "sequence": events[boundary]["seq"]},
        "delivery": position,
        "phases": phases,
    }


def requests_by_required_result(events, review, receipt, evidence):
    """Split the forwards at the attested result used by the delivered turn."""
    if evidence["status"] != "observed":
        return evidence
    answer = review["answer"]
    position = answer["position"]
    scope = position["run_id"], review["task_id"], answer["turn_id"]
    boundary = evidence["position"]
    if boundary["run_id"] != scope[0] or not 0 < boundary["sequence"] < position["sequence"]:
        return {"status": "required_result_unconfirmed"}
    rows = [(i, row) for i, row in enumerate(events)
            if row["run_id"] == scope[0] and row["seq"] <= position["sequence"]]
    if len(rows) != position["sequence"] or any(
        row["seq"] != seq for seq, (_, row) in enumerate(rows, start=1)
    ):
        return {"status": "native_history_unconfirmed"}
    result_event = rows[boundary["sequence"] - 1][1]["event"]
    terminal = rows[-1][1]["event"]
    if (terminal["type"] != "runtime_commit_barrier" or terminal.get("kind") != "turn"
            or terminal.get("turn") != {"task_id": scope[1], "turn_id": scope[2]}
            or result_event["type"] != "tool_finished"
            or result_event.get("output", {}).get("call_id") != evidence["call_id"]):
        return {"status": "native_history_unconfirmed"}
    phases = _requests_around_native_boundary(
        events, receipt, scope, rows[boundary["sequence"] - 1][0], rows[-1][0],
        "through_required_result", "required_result_to_delivery",
    )
    if phases is None:
        return {"status": "attempt_mapping_unconfirmed"}
    return {
        "status": "observed",
        "recipe": evidence["recipe"],
        "required_result": boundary,
        "delivery": position,
        "phases": phases,
    }
