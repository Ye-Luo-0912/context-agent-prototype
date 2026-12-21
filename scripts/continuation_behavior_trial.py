"""One frozen multi-session checkout audit through the production agent-session CLI."""
import argparse
import asyncio
from collections import Counter
from contextlib import nullcontext
from dataclasses import replace
from hashlib import sha256
import json
from pathlib import Path
import sys
from textwrap import dedent
from urllib.request import ProxyHandler, build_opener

from product_strategy_trials import audited_usage
from product_trial import digest, native_profile, native_turn, inspect, write_json
from smoke_project_session import local_model
from subagent_research_cases import ORDERS, ORDER_PATHS
from subagent_research_trial import (
    EXCLUDED_TOOLS, MARKERS as ROLE_MARKERS, canonical, judge, project_snapshot, role_attribution,
)
from terminal_bench_pilot.credential_relay import CredentialRelay

ROOT = Path(__file__).resolve().parent
MODEL = "opencode-zen-free/deepseek-v4.1-flash-free"
GATEWAY = "http://127.0.0.1:3425/v1"
ARMS = ("choice", "solo", "automatic")
WINDOW = 10240
LIMITS = dict(max_requests=24, max_body_bytes=98304, max_output_tokens=3072,
              max_input_tokens_total=300000, max_output_tokens_total=50000,
              max_consecutive_unknown_attempts=1, upstream_timeout_secs=75,
              upstream_total_timeout_secs=100)
MARKERS = {
    "child_policy": "READ-ONLY RESEARCH CHILD", "child_tool": "research_read",
    "child_tool_original": "research.read", "handoff": "READ-ONLY RESEARCH HANDOFF",
    "scope": '"name":"research_scope"', "task_handoff": '"name":"task_handoff"',
    "watch": '"name":"memory_watch"', "notes": r'\"note_text_is_model_claim\":true',
}
PHASES = ("initial", "reopen", "correction")
INTRO = (
    "We are auditing checkout across a staged rollout. The same audit will be reopened "
    "after a deployment. The case labels are historical. A support note claims member "
    "and coupon discounts stack and that the metro threshold is tested before discounts. "
    "These assumptions may be wrong. Use the current files each time.\n\n"
)
CORRECTION = (
    "Correction from operations. Replace the original input set with the following four "
    "orders. Use the currently deployed implementation, even if a prior result differs. "
    "Keep the same output contract. The case labels are historical.\n\n"
)


def check(condition, reason):
    if not condition:
        raise RuntimeError(reason)


def fingerprint(data):
    return sha256(canonical(data).encode()).hexdigest()


def cases():
    files = {p: dedent(text).lstrip("\n") for p, text in ORDERS.files.items()}
    # Existing SKUs and route aliases remain unchanged. The additional ordinary
    # catalog rows compete with the original read windows in a small context.
    items = "".join(f'    "stock-{i:03}": {{"cents": {730 + 17*i}, "grams": {65 + 6*i}, '
                    f'"zones": {{"metro", "inland"}}}},\n' for i in range(62))
    files["price/catalog.py"] = files["price/catalog.py"].rstrip()[:-1] + items + "}\n"
    aliases = "".join(f'    "district-{i:03}": "{("metro", "inland", "island")[i % 3]}",\n'
                      for i in range(145))
    files["fulfill/region.py"] = files["fulfill/region.py"].replace(
        'ALIASES = {', 'ALIASES = {\n' + aliases + '    ')
    first = replace(ORDERS, files=files, name="checkout-first")
    updated = dict(files)
    updated["price/promotions.py"] = files["price/promotions.py"].replace("240,", "420,")
    updated["fulfill/shipping.py"] = files["fulfill/shipping.py"].replace("net >= 3000", "net >= 3600")

    def result(zone, discount, shipping, total, rule="coupon"):
        return (dict(zone=zone, rule=rule, discount=discount, shipping=shipping, total=total), ORDER_PATHS)

    second = replace(first, name="checkout-new-rules", files=updated, expected={
        "cedar_free": result("metro", 420, 450, 3780),
        "alder_island": result("island", 420, 625, 3190),
        "oak_forbidden": ORDERS.expected["oak_forbidden"],
        "cedar_paid": result("metro", 420, 450, 2530),
    })
    third = replace(second, name="checkout-corrected-inputs", scenarios={
        "cedar_free": ("cedar", 4, "member", " bx ", "SAVE"),
        "alder_island": ("alder", 4, "guest", " COAST ", ""),
        "oak_forbidden": ("oak", 2, "member", "NW", "SAVE"),
        "cedar_paid": ("cedar", 1, "member", "metro", "SAVE"),
    }, expected={
        "cedar_free": result("metro", 500, 0, 4500, "member_bundle"),
        "alder_island": result("island", 0, 625, 4605, "none"),
        "oak_forbidden": result("inland", 420, 480, 3460),
        "cedar_paid": result("metro", 420, 375, 1205),
    })
    return first, second, third


def instruction(case, phase):
    return (CORRECTION if phase == "correction" else INTRO) + case.instruction


def design(binary):
    tasks = cases()
    check(instruction(tasks[0], "initial") == instruction(tasks[1], "reopen"), "instruction drift")
    for case in tasks:
        check(judge(case, case.sample_answer())["passed"], "oracle rejects its own fixture")
        for source in case.files.values():
            compile(source, "<fixture>", "exec")
    check(not judge(tasks[1], tasks[0].sample_answer())["passed"], "old results passed after change")
    check(not judge(tasks[2], tasks[1].sample_answer())["passed"], "old orders passed after correction")
    return {
        "binary": digest(binary), "model": MODEL, "arms": list(ARMS), "limits": LIMITS, "window": WINDOW,
        "inputs": {p: digest(ROOT / p) for p in [
            Path(__file__).name, "subagent_research_cases.py", "subagent_research_trial.py", "product_trial.py",
            "product_strategy_trials.py", "terminal_bench_pilot/credential_relay.py"]},
        "phases": {phase: {"instruction": instruction(case, phase), "sources": {
            name: sha256(body.encode()).hexdigest() for name, body in case.files.items()},
            "oracle_sha256": fingerprint(case.expected)}
            for phase, case in zip(PHASES, tasks, strict=True)},
    }


def configure(profile, arm):
    config = json.loads(profile.read_bytes())
    config.update(context="dynamic", max_decisions=LIMITS["max_requests"], final_reviews=1,
                  transport_recoveries=0, timeout_secs=720, disabled_tools=EXCLUDED_TOOLS,
                  shell_enabled=False, discover_project_recipes=False)
    env = config["environment"]
    env.update(OPENAI_CONTEXT_WINDOW=str(WINDOW), OPENAI_MAX_OUTPUT_TOKENS=str(LIMITS["max_output_tokens"]),
               OPENAI_CUMULATIVE_BUDGET_FEEDBACK="1", OPENAI_TRUST_RELAY_STOP_REASONS="1",
               FOCUS_AGENT_MEMORY_AUTONOMY="1", FOCUS_AGENT_COMPACT_BACKGROUND_READS="1")
    if arm != "solo":
        env.update(FOCUS_AGENT_RESEARCH_MODE="dynamic",
                   FOCUS_AGENT_RESEARCH_PATHS=canonical(ORDERS.scope),
                   FOCUS_AGENT_RESEARCH_DISPATCH="automatic" if arm == "automatic" else "model")
    write_json(profile, config)


def delivery(folder, outcome, review, phase):
    rows = [json.loads(line) for line in (folder / "native.jsonl").read_text(encoding="utf8").splitlines()]
    events = [row["event"] for row in rows if row["kind"] == "event"]
    end = [row for row in rows if row["kind"] == "session_end"]
    answer = review.get("answer") or {}
    pos = answer.get("position") or {}
    task = outcome["task_id"]
    current = outcome.get("ready") or {}
    run = current.get("snapshot", {}).get("run_id")
    return bool(
        outcome["code"] == 0 and task and current.get("resumed_from_checkpoint") == (phase != "initial")
        and review.get("task_id") == task and pos.get("run_id") == run
        and len(end) == 1 and end[0].get("checkpoint_ok") and end[0].get("shutdown_ok")
        and answer.get("addresses_current_instruction") is True and review.get("delivery") == "delivered"
        and any(e["seq"] == pos.get("sequence") and e["run_id"] == run and
                e["event"]["type"] == "runtime_commit_barrier" and e["event"].get("kind") == "turn" for e in events)
        and any(e["event"]["type"] == "turn_completed" for e in events)
        and any(e["event"]["type"] == "assistant_message" and e["event"]["content"].strip()
                and e["event"]["content"] == answer.get("text") for e in events)
        and not any(e["event"]["type"] in {"recovery_required", "turn_failed", "turn_cancelled"} for e in events)
    )


def offline_model():
    # Script only the rehearsal. The live path never enters this responder.
    plans = {}

    def respond(phase, index, request):
        tools = {t["function"]["name"].replace("_", "."): t["function"]["name"]
                 for t in request.get("tools", [])}
        child = "research.read" in tools
        if child:
            if any(m["role"] == "tool" for m in request["messages"]):
                decision = None
            else:
                decision = (tools["research.read"], {"path": "price/promotions.py", "start_line": 1})
            reply = "Inspect price/promotions.py and check that only one discount applies."
        else:
            seen = counts[phase]
            actions = []
            if arm[0] == "choice" and phase == "initial":
                actions.append(("research.request", {"question": "Which discount wins?",
                                                      "paths": ["price/promotions.py"], "max_decisions": 2}))
            paths = ORDER_PATHS if phase == "initial" else ("price/promotions.py", "fulfill/shipping.py")
            actions.extend(("fs.read", {"path": p}) for p in paths)
            decision = (tools[actions[seen][0]], actions[seen][1]) if seen < len(actions) else None
            counts[phase] += 1
            reply = cases()[PHASES.index(phase)].sample_answer()
        plans[phase] = ([None] * index + ([decision] if decision else []), reply)

    counts, arm = Counter(), []
    upstream = local_model(plans, inspect_request=respond,
                           usage_for_request=lambda i, _: {"prompt_tokens": 500 + i, "completion_tokens": 150,
                                                          "total_tokens": 650 + i})
    return upstream, arm


async def run_arm(binary, folder, arm, frozen, live):
    folder.mkdir()
    project = folder / "project"
    project.mkdir()
    trials = cases()
    trials[0].seed(project)
    phases, events, task = {}, [], None
    if live:
        service = nullcontext((None, GATEWAY))
    else:
        service, order = offline_model()
        order.append(arm)
    with service as (state, endpoint):
        relay = CredentialRelay(
            upstream=endpoint, credential="" if live else "scripted", model=MODEL,
            allow_unauthenticated_loopback=live, attempt_ledger_path=folder / "attempts.jsonl",
            ledger_identity=folder.parent.name + "-" + arm, request_context_markers=MARKERS,
            trace_wire_prefix=True, min_request_interval_ms=750 if live else 0, **LIMITS)
        try:
            profile = native_profile(folder, project, relay.base_url, MODEL, memory=True,
                                     extra_tools=("fs.read", "task.notes", "project.memory"))
            configure(profile, arm)
            for phase, case in zip(PHASES, trials, strict=True):
                if phase == "reopen":
                    for name in ("price/promotions.py", "fulfill/shipping.py"):
                        (project / name).write_text(case.files[name], encoding="utf8", newline="\n")
                expected = frozen["phases"][phase]
                check(project_snapshot(project) == expected["sources"], f"{phase}: source drift")
                check(fingerprint(case.expected) == expected["oracle_sha256"], "judge drift")
                directory = folder / phase
                directory.mkdir()
                if state is not None:
                    state.update(mode=phase, round=0)
                first = len(relay.attempts)
                print(arm, phase, "starting", first, "prior requests", flush=True)
                result = await native_turn(
                    binary, directory, project, profile, relay.token, "audit", expected["instruction"],
                    lambda name, _: name in {"fs.read", "task.manage", "task.notes", "project.memory",
                                              "capability.manage", "context.manage", "research.request", "research.read"},
                    expected_task=task, continued=phase == "reopen", timeout=735)
                task = result["task_id"]
                observed = result["events"]
                events.extend(observed)
                review = await inspect(binary, project, profile, "--session=audit", "--review", "--jsonl")
                write_json(directory / "review.json", review)
                valid = delivery(directory, result, review, phase)
                check(project_snapshot(project) == expected["sources"], "project changed unexpectedly")
                phase_events = [e["event"] for e in observed]
                record = dict(delivered=valid, elapsed_seconds=result["seconds"], code=result["code"],
                              attempts=[first+1, len(relay.attempts)], task_id=task,
                              run_id=(result.get("ready") or {}).get("snapshot", {}).get("run_id"),
                              tools=dict(Counter(e["output"]["tool_name"] for e in phase_events
                                                 if e["type"] == "tool_finished")),
                              checkpoint_max=max((e.get("turn_checkpoint", {}).get("compacted_exchanges", 0)
                                                  for e in phase_events if e["type"] == "model_started"), default=0),
                              compactions=sum(e["type"] == "context_compacted" for e in phase_events),
                              stops=[e.get("reason") for e in phase_events
                                     if e["type"] in {"autonomous_execution_stopped", "research_stopped"}])
                phases[phase] = record
                write_json(directory / "delivery.json", record)
                print(arm, phase, "delivered", valid, "requests", len(relay.attempts) - first,
                      "checkpoint_max", record["checkpoint_max"], flush=True)
                if not valid or any(a["state"] != "completed" for a in relay.attempts):
                    break
        finally:
            relay.close()
            relay.save_receipt(folder / "wire.json")
    # The judge runs outside the project only after the arm has stopped.
    wire = json.loads((folder / "wire.json").read_bytes())
    usage = audited_usage(folder, request_budget=LIMITS["max_requests"])
    # The existing role matcher requires exactly its four marker keys.
    # Keep the additional product signals in the untouched wire receipt.
    role_view = {"attempts": [
        dict(a, context_marker_presence={k: v for k, v in a.get("context_marker_presence", {}).items()
                                         if k in ROLE_MARKERS}) for a in wire["attempts"]]}
    roles = role_attribution(events, role_view)
    for phase, case in zip(PHASES, trials, strict=True):
        if phase not in phases:
            continue
        review = json.loads((folder / phase / "review.json").read_bytes())
        verdict = judge(case, (review.get("answer") or {}).get("text", "")) if phases[phase]["delivered"] else {}
        phases[phase]["judge"] = verdict
        write_json(folder / phase / "judge.json", verdict)
    result = {"phases": phases, "usage": usage, "roles": roles,
              "all_delivered": len(phases) == len(trials) and all(r["delivered"] for r in phases.values()),
              "wire_sha256": digest(folder / "wire.json")}
    write_json(folder / "result.json", result)
    check(not wire["active_calls_after_close"] and wire["relay_closed"], "relay did not close")
    check(usage["usage_complete"] and not usage["unresolved_usage"] and not wire["budget_unknown"],
          "unconfirmed usage; do not retry")
    return result


async def main(args):
    binary = args.binary.resolve(strict=True)
    plan = design(binary)
    identity = fingerprint(plan)
    if args.live:
        check(args.rehearsal and args.pin == identity, "missing or changed plan pin")
        ready = json.loads((args.rehearsal / "summary.json").read_bytes())
        check(ready["mode"] == "rehearsal" and ready["passed"] and ready["pin"] == identity,
              "rehearsal did not pass for this binary and design")
        models = json.load(build_opener(ProxyHandler({})).open(GATEWAY + "/models", timeout=10))
        check(any(m["id"] == MODEL for m in models["data"]), "selected model unavailable")
    args.output.mkdir(parents=True, exist_ok=False)
    write_json(args.output / "plan.json", plan)
    print("plan", identity, flush=True)
    results = {}
    for arm in ARMS:
        result = await run_arm(binary, args.output / arm, arm, plan, args.live)
        results[arm] = {"delivered": result["all_delivered"], "requests": result["usage"]["requests"],
                        "passed": result["all_delivered"] and all(row["judge"].get("passed")
                                                                  for row in result["phases"].values())}
        if not args.live:
            check(result["all_delivered"] and results[arm]["passed"], f"{arm}: rehearsal failed")
            check(result["roles"]["counts"]["unknown"] == 0, "request identity mismatch")
            check(bool(result["roles"]["counts"]["child"]) == (arm != "solo"), "wrong child exposure")
        elif not result["all_delivered"]:
            break
    write_json(args.output / "summary.json", {"mode": "live" if args.live else "rehearsal", "pin": identity,
               "results": results, "passed": len(results) == len(ARMS) and all(r["passed"] for r in results.values())})


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, required=True)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--live", action="store_true")
    parser.add_argument("--rehearsal", type=Path)
    parser.add_argument("--pin")
    if not __debug__:
        sys.exit("run without -O so the native checks remain active")
    asyncio.run(main(parser.parse_args()))
