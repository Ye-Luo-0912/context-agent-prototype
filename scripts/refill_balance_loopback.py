"""Offline comparison using the recorded read/lookup batches and fixed usage counters."""
import argparse
import asyncio
from pathlib import Path

from audit_continuation_behavior import TOKENS, missing_rules, read
from batch_review_loopback import MARKERS, encode, fixture
from continuation_behavior_trial import LIMITS, MODEL, check, configure, delivery
from product_strategy_trials import audited_usage
from product_trial import _supplier_attempt_windows, digest, inspect, native_profile, native_turn, write_json
from read_range_view_loopback import SOURCE, TOGETHER, has_lines
from smoke_project_session import local_model
from subagent_research_trial import MARKERS as RESEARCH_MARKERS, judge, project_snapshot, role_attribution
from terminal_bench_pilot.credential_relay import CredentialRelay

TRACE = SOURCE.parent / "batch-review-20261223" / "LIVE.json"


async def replay(binary, folder, enabled, delegate=None, decisions=LIMITS["max_requests"], *, hold=False):
    case, spec, sample, first, _ = fixture(False)
    record = read(TRACE)["arms"]["batch-gaps"]
    project = folder / "project"
    project.mkdir(parents=True)
    case.seed(project)
    batches = [first]
    counters = [sample["requests"][0]["usage"]]
    for r in record["real_requests"]:
        batch = []
        for action in r["actions"]:
            name, args = action["tool"], action["args"]
            check((name == "fs.read" and args["path"] in case.files
                   and set(args) <= {"path", "start_line", "end_line"})
                  or (name == "project.memory" and args["op"] == "search"), "unexpected action")
            batch.append((name.replace(".", "_"), args))
        batches.append(batch)
        counters.append(r["tokens"])
    plans, wires = {}, []
    # The intermediate proposal was not retained. Use the same recorded final
    # at both text decisions, and compare pre-proposal coverage separately.
    answer = encode(dict(cases=record["answers"])).decode()

    def respond(phase, i, req):
        text = "\n".join(m["content"] for m in req["messages"] if m["role"] in {"tool", "user"} and m.get("content"))
        wires.append((text, len(encode(req.get("tools", [])))))
        if i < 2 or delegate is None:
            actions = batches[i]
            plans[phase] = ([None]*i + actions[:1], answer)

    def forward(_, request):
        if len(wires) <= 2 or delegate is None:
            return None
        data = delegate(relay, len(wires), encode(request))
        check(data is not None, "missing continuation response")
        return data

    def usage(i, _):
        p, _, o = counters[i]
        return dict(prompt_tokens=p, completion_tokens=o, total_tokens=p+o)

    with local_model(plans, inspect_request=respond, forward_request=forward,
                     additional_calls_for_request=lambda i, _: batches[i][1:],
                     tool_call_id=lambda i, j: "call_" + str(100*i+j).zfill(24), usage_for_request=usage) as (_, endpoint):
        relay = CredentialRelay(upstream=endpoint, credential="scripted", model=MODEL, ledger_identity=folder.name,
                                attempt_ledger_path=folder/"attempts.jsonl", request_context_markers=MARKERS,
                                trace_wire_prefix=True, **dict(LIMITS, max_requests=decisions))
        try:
            profile = native_profile(folder, project, relay.base_url, MODEL, memory=True,
                                     extra_tools=("fs.read", "task.notes", "project.memory"))
            configure(profile, "choice")
            settings = read(profile)
            settings["max_decisions"] = decisions
            settings["environment"].update(TOGETHER, FOCUS_AGENT_BATCH_GAPS="1")
            if enabled:
                settings["environment"]["FOCUS_AGENT_READ_BALANCE"] = "hold" if hold else "1"
            write_json(profile, settings)
            turn = await native_turn(binary, folder, project, profile, relay.token, "audit", spec["instruction"],
                                     lambda name, _: name in ("fs.read", "project.memory", "research.request",
                                                               "research.read"), timeout=720)
            review = await inspect(binary, project, profile, "--session=audit", "--review", "--jsonl")
            delivered = delivery(folder, turn, review, "initial")
            write_json(folder/"review.json", review)
        finally:
            relay.close()
            relay.save_receipt(folder/"wire.json")
    ev = [row["event"] for row in turn["events"]]
    check(project_snapshot(project) == spec["sources"], "fixture drift")
    calls = [e["call"] for e in ev if e["type"] == "tool_started"]
    fixed = [a for b in (batches if delegate is None else batches[:2]) for _, a in b]
    check([c["arguments"] for c in calls[:len(fixed)]] == fixed, "changed prefix")
    outputs = [e["output"] for e in ev if e["type"] == "tool_finished"]
    check(all(o["ok"] for o in outputs[:len(fixed)]), "failed scripted operation")
    contexts = [e["context"] for e in ev if e["type"] == "model_dispatch_recorded_v1"]
    check(contexts == [e["ack"] for e in ev if e["type"] == "context_consumed"], "unconsumed dispatch")
    account = audited_usage(folder, request_budget=decisions)
    check(account["usage_complete"] and not account["unresolved_usage"], "unsettled accounting")
    times = _supplier_attempt_windows(turn["events"], relay.attempts)
    check(times is not None, "unaccounted requests")
    for a, usage, timing in zip(relay.attempts, (e for e in ev if e["type"] == "model_used"), times, strict=True):
        check(turn["events"][timing[0]]["event"]["attempt"]["operation_id"]
              == usage["usage"]["attempt_accounting"]["operation_id"]
              and all(usage[k] == a[k] for k in TOKENS) and usage["retries"] == 0
              and usage["attempts"] == 1, "wrong operation or usage")
    # Research dispatches have their own read-only surface, without the
    # parent user message or a parent context consumption receipt.
    attempts = [dict(a, context_marker_presence={k: a["context_marker_presence"][k] for k in RESEARCH_MARKERS})
                for a in relay.attempts]
    roles = role_attribution(turn["events"], {"attempts": attempts})
    check(roles["status"] == "native_attempts_matched" and roles["counts"]["parent"] == len(contexts),
          "unrecognized model dispatch")
    by_operation = {c["operation_id"]: c for c in contexts}
    missing, sizes, tools = [], [], []
    for (text, cost), role, a in zip(wires, roles["attempts"], relay.attempts, strict=True):
        c = by_operation.get(role["native_operation_id"])
        check((c is not None) == (role["role"] == "parent"), "dispatch role mismatch")
        sizes.append(a["input_bytes"])
        tools.append(cost)
        if c is None:
            missing.append(None)
            continue
        windows = c["file_body_windows"]
        for w in windows:
            check(w["revision"] == spec["sources"][w["path"]] and w["complete"]
                  and has_lines(case, w["path"], text, (w["start_line"], w["end_line"])), "unsubstantiated coverage")
        missing.append([Path(p).stem for p in missing_rules(windows, case, spec["sources"])])
    if delegate is None:
        check(delivered and account["requests"] == len(batches) and len(calls) == len(fixed), "replay drift")
    ranges = [(o["metadata"]["path"], o["metadata"]["revision"], o["metadata"]["start_line"],
               o["metadata"]["end_line"]) for o in outputs if o["tool_name"] == "fs.read" and o["ok"]]
    result = dict(binary=digest(binary), delivered=delivered, reads=len(ranges), repeats=len(ranges)-len(set(ranges)),
                missing=missing, complete=[i+1 for i, names in enumerate(missing) if names == []],
                roles=[r["role"] for r in roles["attempts"]],
                bytes=sizes, total_bytes=sum(sizes), schema_bytes=tools,
                tool_changes=[a["attempt"] for a in relay.attempts if a["wire_prefix"].get("tools_changed")])
    if delegate is not None:
        text = (review.get("answer") or {}).get("text", "") if delivered else ""
        result["grade"] = judge(case, text)
    else:
        result["first_draft"] = next(i+1 for i, batch in enumerate(batches) if not batch)
    write_json(folder/"result.json", result)
    return result


async def main(args):
    root = args.output.resolve()
    root.mkdir(parents=True, exist_ok=False)
    results = {}
    for arm in ("baseline", "off", "balance"):
        binary = (args.baseline if arm == "baseline" else args.binary).resolve(strict=True)
        r = await replay(binary, root / arm, arm == "balance")
        print(arm, r["complete"], r["total_bytes"], r["missing"], flush=True)
        results[arm] = r
    check(dict(results["baseline"], binary=results["off"]["binary"]) == results["off"], "disabled path drift")
    on = results["balance"]
    check(on["reads"] == results["off"]["reads"] and on["repeats"] == results["off"]["repeats"],
          "changed read sequence")
    for n in (3, on["first_draft"]):
        check(n in on["complete"] and n not in results["off"]["complete"], "missing evidence gain")
    write_json(root/"BALANCE.json", results)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    for flag in ("--binary", "--baseline", "--output"):
        parser.add_argument(flag, type=Path, required=True)
    asyncio.run(main(parser.parse_args()))
