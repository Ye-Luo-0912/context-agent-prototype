"""Replay a fixed checkout read sequence through local agent-session instances. No live provider."""
import argparse
import asyncio
import json
from pathlib import Path

from audit_continuation_behavior import covered, missing_rules, read
from continuation_behavior_trial import LIMITS, MODEL, cases, check, configure, delivery, instruction
from product_strategy_trials import audited_usage
from product_trial import digest, inspect, native_profile, native_turn, write_json
from replay_continuation_windows import read_batches
from smoke_project_session import local_model
from subagent_research_trial import project_snapshot
from terminal_bench_pilot.credential_relay import CredentialRelay

SOURCE = Path(__file__).resolve().parents[1] / "docs/reviews/continuation-behavior-20261222"
TARGETS = {"price/catalog.py": (1, 4), "fulfill/region.py": (147, 152)}
FLAGS = {"FOCUS_AGENT_CONTEXT_BLOCKS": "1", "FOCUS_AGENT_READ_VIEW": "1"}
BLOCKS = {"FOCUS_AGENT_CONTEXT_BLOCKS": "1"}
TOGETHER = dict(BLOCKS, FOCUS_AGENT_READ_TOGETHER="1")
COMPARISONS = {
    "before": BLOCKS, "blocks": BLOCKS, "inferred": dict(BLOCKS, FOCUS_AGENT_NATURAL_FOCUS="1"),
    "view_idle": FLAGS, "view_pick": FLAGS, "inline_idle": TOGETHER, "inline_pick": TOGETHER,
}


def has_lines(case, name, text, bounds):
    first, last = bounds
    return all(line.strip() in text for line in case.files[name].splitlines()[first-1:last] if line.strip())


def sample_batches(sample, case):
    """Retain the failed call, supplied arguments and grouping of a recorded read-only trace."""
    requests = sample["requests"]
    stop = next(i for i, r in enumerate(requests) if not r["calls"])
    check(all(not r["calls"] for r in requests[stop:]), "interrupted read sequence")
    batches, preference = [], None
    for i, row in enumerate(requests[:stop]):
        batch = []
        for call in row["calls"]:
            a = call["args"]
            check(a["path"] in case.files and set(a) <= {"path", "start_line", "end_line"}, "unexpected arguments")
            batch.append(a)
            if not preference and call["ok"] and "start_line" in a and "end_line" in a:
                length = len(case.files[a["path"]].splitlines())
                lo, hi = a["start_line"], min(a["end_line"], length)
                if 0 < lo <= hi and hi-lo < 64 and hi-lo+1 < length:
                    preference = (i+1, {a["path"]: (lo, hi)})
        batches.append(batch)
    check(preference, "no subrange to compare")
    rows = [dict(zip(sample["usage_columns"], r["usage"], strict=True)) for r in requests]
    return rows, batches, preference


async def run(binary, root, mode, sample=None):
    folder = root / mode
    project = folder / "project"
    project.mkdir(parents=True)
    case = cases()[0]
    case.seed(project)
    frozen = read(SOURCE / "PLAN.json")["phases"]["initial"]
    revisions = frozen["sources"]
    check(instruction(case, "initial") == frozen["instruction"] and project_snapshot(project) == revisions,
          "checkout fixture drift")
    if sample is None:
        rows, batches = read_batches(SOURCE, case)
        earliest, targets = 0, TARGETS
    else:
        rows, batches, (earliest, targets) = sample_batches(sample, case)
    if mode in COMPARISONS:
        earliest, targets = 0, TARGETS
    actions = [[("fs_read", dict(call)) for call in batch] for batch in batches]
    plans = {"repair": ([batch[0] for batch in actions], "Scripted end of read sequence.")}
    offered, status, literal, first_seen = [], {}, [], {}
    hints, receipts, added_bytes = {}, {}, []
    inline = mode in ("inline_idle", "inline_pick")
    chosen = None

    def observe(_, i, request):
        nonlocal chosen
        messages = request["messages"]
        body = "\n".join(m["content"] for m in messages if m["role"] in ("user", "tool") and m.get("content"))
        present = [p for p, bounds in TARGETS.items() if has_lines(case, p, body, bounds)]
        for p in present:
            first_seen.setdefault(p, i+1)
        literal.append(present)
        for m in messages:
            if m.get("name") in ("read_pressure", "read_selection"):
                dest = hints if m["name"] == "read_pressure" else receipts
                check(inline and m["role"] == "user" and i+1 not in dest, "unexpected inline note")
                dest[i+1] = json.loads(m["content"])
            if m.get("name") == "read_range_status":
                check(m["role"] == "user" and i+1 not in status, "unexpected range status")
                status[i+1] = json.loads(m["content"])["selected_read_gaps"]
        specs = {t["function"]["name"]: t["function"] for t in request.get("tools", [])}
        read_props = specs.get("fs_read", {}).get("parameters", {}).get("properties", {})
        if "keep_lines" in read_props:
            check(inline, "unexpected inline choice")
            offered.append(i+1)
            added_bytes.append(len(json.dumps({"keep_lines": read_props["keep_lines"]},
                                              separators=(",", ":"), ensure_ascii=False).encode()) - 1)
            if mode == "inline_pick" and chosen is None and i < len(actions) and len(first_seen) == len(TARGETS):
                chosen = i+1
                actions[i][0][1]["keep_lines"] = [f"{p}:{lo}-{hi}" for p, (lo, hi) in targets.items()]
        props = specs.get("context_manage", {}).get("parameters", {}).get("properties", {})
        if "ranges" not in props:
            return
        offered.append(i+1)
        # Only add a view after the desired lines actually appeared. The
        # second control uses the first successful narrower read verbatim.
        eligible = (mode in ("selected", "view_pick") and len(first_seen) == len(TARGETS)) or (
            mode == "prefer" and i == earliest
            and all(has_lines(case, p, body, bounds) for p, bounds in targets.items()))
        if eligible and chosen is None and i < len(actions):
            chosen = i+1
            actions[i].append(("context_manage", {"op": "view", "ranges": [
                dict(path=p, start_line=lo, end_line=hi) for p, (lo, hi) in targets.items()]}))

    def synthetic_id(i, index):
        # Substitutes of the same length avoid injecting live identifiers.
        calls = sample["requests"][i]["calls"]
        width = calls[index]["id_bytes"] if index < len(calls) else 29
        check(8 <= width <= 128, "unexpected tool ID size")
        return "call-" + str(i * 100 + index).zfill(width - 5)

    def synthetic_usage(i, _):
        prompt, output = int(rows[i]["input_tokens"]), int(rows[i]["output_tokens"])
        return dict(prompt_tokens=prompt, completion_tokens=output, total_tokens=prompt + output)

    with local_model(plans, inspect_request=observe, additional_calls_for_request=lambda i, _: actions[i][1:],
                     usage_for_request=synthetic_usage,
                     tool_call_id=synthetic_id if sample else None) as (_, endpoint):
        identity = f"{root.name}-{mode.replace('_', '-')}" if mode in COMPARISONS else mode
        relay = CredentialRelay(upstream=endpoint, credential="scripted", model=MODEL, trace_wire_prefix=True,
                                attempt_ledger_path=folder / "attempts.jsonl", ledger_identity=identity, **LIMITS)
        try:
            profile = native_profile(folder, project, relay.base_url, MODEL, memory=True,
                                     extra_tools=("fs.read", "task.notes", "project.memory"))
            configure(profile, "choice")
            if mode != "off":
                settings = read(profile)
                settings["environment"].update(COMPARISONS.get(mode, FLAGS))
                if mode == "natural":
                    settings["environment"]["FOCUS_AGENT_NATURAL_FOCUS"] = "1"
                write_json(profile, settings)
            outcome = await native_turn(binary, folder, project, profile, relay.token, "audit", frozen["instruction"],
                                        lambda name, _: name in {"fs.read", "context.manage"}, timeout=120)
            review = await inspect(binary, project, profile, "--session=audit", "--review", "--jsonl")
            check(delivery(folder, outcome, review, "initial"), "uncommitted scripted response")
        finally:
            relay.close()
            relay.save_receipt(folder / "wire.json")

    usage = audited_usage(folder, request_budget=LIMITS["max_requests"])
    check(usage["usage_complete"] and not usage["unresolved_usage"], "incomplete local accounting")
    events = [e["event"] for e in outcome["events"]]
    outputs = [e["output"] for e in events if e["type"] == "tool_finished"]
    reads = [o for o in outputs if o["tool_name"] == "fs.read"]
    check(project_snapshot(project) == revisions, "source drift")
    expected_ok = ([c["ok"] for row in sample["requests"] for c in row["calls"]] if sample
                   else [True] * sum(map(len, batches)))
    check([o["ok"] for o in reads] == expected_ok and all(o["ok"] for o in outputs if o["tool_name"] != "fs.read"),
          "unexpected tool failure or success")
    reads_sent = [e["call"]["arguments"] for e in events if e["type"] == "tool_started" and e["call"]["name"] == "fs.read"]
    check(sum("keep_lines" in args for args in reads_sent) == int(mode == "inline_pick"), "wrong selection count")
    check([{k: v for k, v in args.items() if k != "keep_lines"} for args in reads_sent]
          == [call for batch in batches for call in batch], "read arguments changed")
    for o, call in zip(reads, (call for batch in batches for call in batch), strict=True):
        if not o["ok"]:
            check(o["metadata"]["_runtime"]["failure_class"] == "invalid_request", "failure reason changed")
            continue
        meta, path = o["metadata"], call["path"]
        length = len(case.files[path].splitlines())
        check(meta["path"] == path and meta["revision"] == revisions[path]
              and meta["start_line"] == call.get("start_line", 1)
              and meta["end_line"] == min(call.get("end_line", length), length), "original read changed")
    views = [o for o in outputs if o["metadata"].get("read_range_view")]
    choosing = mode in {"selected", "prefer", "view_pick", "inline_pick"}
    check(len(views) == int(choosing) and bool(offered) == (mode not in {"off", "previous", "before", "blocks", "inferred"}),
          "range tool surface or acceptance mismatch")
    if choosing:
        check({w["path"]: (w["start_line"], w["end_line"]) for w in views[0]["metadata"]["read_view"]["focus"]}
              == targets, "wrong ranges selected")
    check(len(hints) <= 2 and all(n in offered for n in hints), "unexpected pressure hint")
    contexts = [e["context"] for e in events if e["type"] == "model_dispatch_recorded_v1"]
    consumed = [e["ack"] for e in events if e["type"] == "context_consumed"]
    check(len(contexts) == len(literal) == len(relay.attempts) == usage["requests"] and contexts == consumed,
          "dispatch/consumption mismatch")
    k = len(batches) + 1
    check(len(contexts) >= k, "incomplete replay")
    missing, pair, sizes, selected_visible = [], [], [], []
    for i, (context, a) in enumerate(zip(contexts[:k], relay.attempts[:k], strict=True)):
        windows = context["file_body_windows"]
        missing.append(" ".join(Path(p).stem for p in missing_rules(windows, case, revisions)))
        visible = [p for p, (lo, hi) in TARGETS.items() if covered(windows, p, revisions[p], range(lo, hi+1))]
        check(all(p in literal[i] for p in visible), "coverage claimed without literal lines")
        absent = {p: bounds for p, bounds in targets.items()
                  if not covered(windows, p, revisions[p], range(bounds[0], bounds[1]+1))}
        if i >= earliest and not absent:
            selected_visible.append(i+1)
        if i+1 in status:
            check(chosen and i+1 > chosen and status[i+1] == [
                dict(path=p, lines=list(bounds), reason="outside_window")
                for p, bounds in absent.items()], "incorrect gap status")
        if len(visible) == 2:
            pair.append(i+1)
        sizes.append(a["input_bytes"])
    for n, hint in hints.items():
        check(n >= 2, "pressure before observation")
        for key, prior in (("returned", False), ("no_longer_fully_covered", True)):
            path, (lo, hi) = hint[key]["path"], hint[key]["lines"]
            for offset, expected in ((2, prior), (1, not prior)):
                check(covered(contexts[n-offset]["file_body_windows"], path, revisions[path], range(lo, hi+1))
                      == expected, "pressure claim disagrees with consumed windows")
    extra = dict(hints=hints, selection_receipts=receipts, schema_bytes=sorted(set(added_bytes)),
                 updated_tools=[a["attempt"] for a in relay.attempts if a["wire_prefix"].get("tools_changed")],
                 context_calls=len(outputs)-len(reads)) if mode in COMPARISONS else {}
    return dict(binary=digest(binary), local_requests=len(contexts), original_reads=len(reads), **extra,
                successful_reads=sum(expected_ok), targets=targets, target_coverage=selected_visible,
                first_seen=first_seen, offered=offered, selected=chosen, gap_notices=status,
                missing_by_dispatch=missing, pair_present=pair, bytes_by_dispatch=sizes,
                complete_after_first_reads=missing[2:].count(""), bytes_through_proposal=sum(sizes))


async def main(args):
    out = args.output.resolve()
    out.mkdir(parents=True, exist_ok=False)
    results = {}
    if args.together:
        check(args.sample, "--together requires the recorded --sample")
        for label, sample in (("original", None), ("followup", read(args.sample))):
            modes = results[label] = {}
            for mode in COMPARISONS:
                binary = (args.baseline if mode == "before" else args.binary).resolve(strict=True)
                row = modes[mode] = await run(binary, out / label, mode, sample)
                print(label, mode, row["complete_after_first_reads"], row["bytes_through_proposal"],
                      row["selected"], list(row["hints"]), flush=True)
            for k in ("missing_by_dispatch", "pair_present", "bytes_by_dispatch"):
                check(modes["before"][k] == modes["blocks"][k], "disabled path drift")
            check(modes["inline_idle"]["hints"] and modes["inline_pick"]["hints"], "no actual pressure hint")
        write_json(out / "TOGETHER.json", results)
        return
    for mode in ("off", "previous", "available", "selected"):
        binary = (args.baseline if mode == "previous" else args.binary).resolve(strict=True)
        result = await run(binary, out, mode)
        results[mode] = result
        print(mode, result["complete_after_first_reads"], result["pair_present"], result["bytes_through_proposal"],
              flush=True)
    check(results["off"]["missing_by_dispatch"] == read(SOURCE / "WINDOWS.json")["original"]["missing_by_dispatch"],
          "default coverage changed")
    check(results["selected"]["complete_after_first_reads"] > results["available"]["complete_after_first_reads"],
          "no improvement on the fixed sequence")
    write_json(out / "WINDOWS.json", results)
    if args.sample:
        sample = read(args.sample)
        trace = {}
        for mode in ("trace", "natural", "prefer"):
            trace[mode] = await run(args.binary.resolve(strict=True), out, mode, sample)
            print(mode, trace[mode]["complete_after_first_reads"], trace[mode]["target_coverage"], flush=True)
        original = [" ".join(r["missing"]) for r in sample["requests"]]
        replayed = trace["trace"]["missing_by_dispatch"]
        check(replayed == original[:len(replayed)], "control no longer reproduces original coverage")
        write_json(out / "TRACE.json", trace)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    for flag in ("--baseline", "--binary", "--output"):
        parser.add_argument(flag, type=Path, required=True)
    parser.add_argument("--sample", type=Path, help="Additional offline comparison using an audited INITIAL.json")
    parser.add_argument("--together", action="store_true", help="Compare standalone and inline choices under pressure")
    asyncio.run(main(parser.parse_args()))
