"""Check the real view proposals with a local HTTP stand-in and unchanged checkout files."""
import argparse
import asyncio
from pathlib import Path

from audit_continuation_behavior import covered, read
from continuation_behavior_trial import LIMITS, MODEL, cases, check, configure, delivery
from product_strategy_trials import audited_usage
from product_trial import digest, inspect, native_profile, native_turn, write_json
from read_range_view_loopback import FLAGS, SOURCE, has_lines
from smoke_project_session import local_model
from subagent_research_trial import project_snapshot
from terminal_bench_pilot.credential_relay import CredentialRelay


async def replay(binary, folder, rows):
    project = folder / "project"
    project.mkdir(parents=True)
    case = cases()[0]
    case.seed(project)
    spec = read(SOURCE / "PLAN.json")["phases"]["initial"]
    check(project_snapshot(project) == spec["sources"], "unexpected source version")
    stop = next(i for i, row in enumerate(rows) if not row["calls"])
    check(not any(row["calls"] for row in rows[stop:]), "non-contiguous tool batches")
    batches = []
    for row in rows[:stop]:
        calls = []
        for c in row["calls"]:
            args = c["args"]
            safe = ((c["name"] == "fs.read" and args["path"] in case.files
                     and set(args) <= {"path", "start_line", "end_line"})
                    or (c["name"] == "context.manage" and args["op"] == "view"))
            check(safe and 8 <= c["id_bytes"] <= 128, "unexpected operation")
            calls.append((c["name"].replace(".", "_"), args))
        batches.append(calls)
    plans = {"repair": ([b[0] for b in batches], "Scripted end of the recorded views.")}

    def usage(i, _):
        prompt, _, output = rows[i]["usage"]
        return dict(prompt_tokens=prompt, completion_tokens=output, total_tokens=prompt+output)

    def synthetic_id(i, index):
        return "call-" + str(i * 100 + index).zfill(rows[i]["calls"][index]["id_bytes"] - 5)

    literals = []
    selected = [r for row in rows for call in row["calls"] for r in call["args"].get("ranges", [])]

    def observe(_, i, request):
        text = "\n".join(m["content"] for m in request["messages"]
                        if m["role"] in {"user", "tool"} and m.get("content"))
        check(i == len(literals), "unexpected model round")
        literals.append([r for r in selected if has_lines(case, r["path"], text, (r["start_line"], r["end_line"]))])

    with local_model(plans, inspect_request=observe, additional_calls_for_request=lambda i, _: batches[i][1:],
                     usage_for_request=usage, tool_call_id=synthetic_id) as (_, endpoint):
        relay = CredentialRelay(upstream=endpoint, credential="scripted", model=MODEL,
                                attempt_ledger_path=folder / "attempts.jsonl", ledger_identity=folder.name, **LIMITS)
        try:
            profile = native_profile(folder, project, relay.base_url, MODEL, memory=True,
                                     extra_tools=("fs.read", "task.notes", "project.memory"))
            configure(profile, "choice")
            config = read(profile)
            config["environment"].update(FLAGS)
            write_json(profile, config)
            result = await native_turn(binary, folder, project, profile, relay.token, "audit", spec["instruction"],
                                       lambda name, _: name in {"fs.read", "context.manage"}, timeout=120)
            review = await inspect(binary, project, profile, "--session=audit", "--review", "--jsonl")
            check(delivery(folder, result, review, "initial"), "turn not committed")
        finally:
            relay.close()
            relay.save_receipt(folder / "wire.json")

    ev = [e["event"] for e in result["events"]]
    contexts = [e["context"] for e in ev if e["type"] == "model_dispatch_recorded_v1"]
    account = audited_usage(folder, request_budget=LIMITS["max_requests"])
    check(account["usage_complete"] and len(rows) == len(contexts) == len(literals) == account["requests"]
          and contexts == [e["ack"] for e in ev if e["type"] == "context_consumed"], "unmatched dispatch")
    check(project_snapshot(project) == spec["sources"], "source changed")
    issued = [e["call"] for e in ev if e["type"] == "tool_started"]
    outputs = {e["output"]["call_id"]: e["output"] for e in ev if e["type"] == "tool_finished"}
    decisions = []
    for (n, expected), call in zip(((row["n"], c) for row in rows for c in row["calls"]), issued, strict=True):
        check(call["name"] == expected["name"] and call["arguments"] == expected["args"], "changed tool sequence")
        o = outputs[call["id"]]
        if "ranges" not in expected["args"]:
            check(o["ok"] == expected["ok"], "unexpected result outside range proposals")
            continue
        requested = expected["args"]["ranges"]
        if o["ok"]:
            focus = o["metadata"]["read_view"]["focus"]
            check([{"path": w["path"], "start_line": w["start_line"], "end_line": w["end_line"]} for w in focus]
                  == requested and all(w["revision"] == spec["sources"][w["path"]] for w in focus),
                  "accepted different ranges")
        observed = []
        for ctx, seen in zip(contexts[n:], literals[n:], strict=True):
            paths = [r["path"] for r in requested if covered(ctx["file_body_windows"], r["path"],
                     spec["sources"][r["path"]], range(r["start_line"], r["end_line"] + 1))]
            wire = [r["path"] for r in requested if r in seen]
            check(all(p in wire for p in paths), "missing literal lines on the actual wire")
            observed.append(dict(round=ctx["model_round"], present=paths, literal=wire))
        decisions.append(dict(round=n, requested=requested, accepted=o["ok"], summary=o["summary"], later=observed))
    return dict(binary=digest(binary), requests=len(contexts), calls=len(issued), proposals=decisions)


async def main(args):
    data = read(args.capture)["arms"]["explicit"]
    check(data["usage_columns"] == ["input_tokens", "cached_input_tokens", "output_tokens"], "unexpected meters")
    root = args.output.resolve()
    root.mkdir(parents=True, exist_ok=False)
    report = {}
    for mode in ("before", "after"):
        report[mode] = await replay(getattr(args, mode).resolve(strict=True), root / mode, data["requests"])
        print(mode, report[mode]["proposals"], flush=True)
    check([p["accepted"] for p in report["before"]["proposals"]] == [False, False], "refusals not reproduced")
    check([p["accepted"] for p in report["after"]["proposals"]] == [True, False], "unexpected range outcome")
    first = report["after"]["proposals"][0]
    check(first["later"] and all(len(row["present"]) == len(first["requested"]) for row in first["later"]),
          "a selected page is still absent after packing")
    write_json(root / "PAGES.json", report)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    for key in ("--before", "--after", "--capture", "--output"):
        parser.add_argument(key, type=Path, required=True)
    asyncio.run(main(parser.parse_args()))
