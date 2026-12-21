"""Offline audit of the three checkout arms. Never opens a model connection."""
import argparse
from collections import Counter
import csv
from datetime import datetime
from hashlib import sha256
import json
from pathlib import Path
from tempfile import TemporaryDirectory

from continuation_behavior_trial import (
    ARMS, LIMITS, MARKERS, MODEL, PHASES, ROLE_MARKERS, cases, check, configure, delivery, design, fingerprint,
)
from product_strategy_trials import audited_usage
from product_trial import _supplier_attempt_windows, digest, native_profile, write_json
from subagent_research_trial import answer_packet, judge, project_snapshot, role_attribution

TOKENS = ("input_tokens", "cached_input_tokens", "output_tokens")


def read(path):
    return json.loads(path.read_bytes())


def compare_profile(folder, arm):
    actual = read(folder / "profile.json")
    with TemporaryDirectory() as scratch:
        profile = native_profile(Path(scratch), folder / "project", actual["environment"]["OPENAI_BASE_URL"],
                                 MODEL, state=folder / "state", memory=True,
                                 extra_tools=("fs.read", "task.notes", "project.memory"))
        configure(profile, arm)
        check(actual == read(profile), f"{arm}: settings mismatch")


def gateway_match(a, row, used):
    """A time/token candidate never counts as a response-id match."""
    ident = row["response_id_sha256"]
    check(ident and ident not in used and row["attempt"] == a["attempt"], "gateway row reuse or reordering")
    used.add(ident)
    check(row["requested_model"] == MODEL == row["provider"] + "/" + row["served_model"]
          and row["status"] == "200" and row["swapped"] == row["handed_on"] == "false"
          and row["cost_usd"] == "0.000000" and a["billing"] == {"route": "free", "amounts": {"cash": "0"}},
          "unexpected served model, route or amount")
    cached = int(row["cache_read_tokens"])
    check((int(row["input_tokens"]) + cached, cached, int(row["output_tokens"])) == tuple(a[k] for k in TOKENS),
          "gateway usage mismatch")
    if a.get("response_id_conflict"):
        at = datetime.fromisoformat(row["time"]).timestamp() * 1000
        check(not a.get("response_id_sha256") and a["admitted_at_ms"] - 1000 <= at <= a["finished_at_ms"] + 1000,
              "unmatched gateway time")
        return "candidate_by_time_and_tokens"
    check(ident == a["response_id_sha256"], "unmatched response id")
    return "response_id_sha256"


def covered(windows, path, revision, lines):
    return all(any(w["path"] == path and w["revision"] == revision and w["complete"]
                   and w["start_line"] <= line <= w["end_line"] for w in windows) for line in lines)


def range_label(path, lo, hi):
    return f"{Path(path).stem}@{lo}-{hi}"


def missing_rules(windows, case, sources):
    # Diagnostic only. Never use this extra rubric to change the original grade.
    required = {path: [i for i, line in enumerate(body.splitlines(), 1) if line.strip()]
                for path, body in case.files.items()}
    required["price/catalog.py"] = [2, 3, 4]
    required["fulfill/region.py"] = [147, 150, 151, 152]
    return sorted(path for path, lines in required.items() if not covered(windows, path, sources[path], lines))


def inspect_tools(events, dispatch, sources, seen):
    """Tie a successful read to the dispatch preceding its own call, never to later context."""
    phase_seen, pending, motives, failures, counts = set(), {}, Counter(), Counter(), Counter()
    current = None
    for event in events:
        kind = event["type"]
        if kind == "model_started":
            current = event["operation_id"]
        if kind == "tool_started":
            call = event["call"]
            check(current in dispatch and call["id"] not in pending, "unattributed call")
            pending[call["id"]] = (current, call["name"])
        if kind != "tool_finished":
            continue
        output = event["output"]
        op, name = pending.pop(output["call_id"])
        check(output["tool_name"] == name, "tool output mismatch")
        meta = output["metadata"]
        if not output["ok"]:
            # Native failures carry typed facts. Early surface refusals can
            # arrive before execution and only have the legacy metadata.
            facts = (event.get("facts") or {}).get("facts") or {}
            failure = ((facts.get("failure") or {}).get("class")
                       or (meta.get("_runtime") or {}).get("failure_class")
                       or meta.get("failure_class") or "unclassified")
            failures[name + "/" + failure] += 1
            continue
        if name != "fs.read":
            continue
        key = path, revision, lo, hi = tuple(meta[k] for k in ("path", "revision", "start_line", "end_line"))
        check(sources[path] == revision and 1 <= lo <= hi, "outdated read")
        item = dispatch[op]
        visible = covered(item["windows"], path, revision, range(lo, hi + 1))
        item["reads"].append(range_label(path, lo, hi))
        counts["reads"] += 1
        counts["same_range_in_task"] += key in seen
        counts["same_range_in_phase"] += key in phase_seen
        counts["range_in_dispatch"] += visible
        counts["same_in_phase_and_in_dispatch"] += visible and key in phase_seen
        counts["rendered_page_reused"] += meta["read_reuse"]["rendered_page_reused"]
        motives[meta["fs_read_motive"]] += 1
        seen.add(key)
        phase_seen.add(key)
    check(not pending, "unsettled tool calls")
    return dict(counts=counts, motives=motives, failures=failures)


def audit_phase(folder, phase, case, spec, record, attempts, roles, seen, table):
    raw = [json.loads(line) for line in (folder / "native.jsonl").read_bytes().splitlines()]
    envelopes = [r["event"] for r in raw if r["kind"] == "event"]
    events = [e["event"] for e in envelopes]
    ready, = [r for r in raw if r["kind"] == "session_ready"]
    task, run = record["task_id"], ready["snapshot"]["run_id"]
    check(record["run_id"] == run and ready["resumed_from_checkpoint"] == (phase != "initial")
          and (phase == "initial" or ready["snapshot"]["focus_task_id"] == task), "session mismatch")
    if phase == "correction":
        reply, = [r for r in raw if r["kind"] == "reply" and r["id"] == "correct"]
        check(reply["ok"] and reply["value"] == {"status": "applied", "task_id": task}, "steering mismatch")
    else:
        goal, = [r["value"] for r in raw if r["kind"] == "goal_started"]
        check(goal["task_id"] == task and goal.get("continued", False) == (phase == "reopen"), "wrong goal")
    instruction_hash = sha256(spec["instruction"].encode()).hexdigest()
    applied = [(e["task_id"], e["digest"]) for e in events
               if e["type"] == "user_message_accepted" and e["lifecycle"] == "applied"]
    check(applied == [(task, instruction_hash)], "instruction mismatch")
    review = read(folder / "review.json")
    valid = delivery(folder, dict(record, ready=ready), review, phase)
    check(valid == record["delivered"], "delivery status changed")
    text = review["answer"]["text"] if valid else ""
    verdict = judge(case, text) if valid else {}
    check(verdict == read(folder / "judge.json"), "scoring drift")
    packet = answer_packet(text) if verdict.get("status") == "scored" else {}
    scores = verdict.get("scenarios", {})
    exact = [k for k, v in scores.items() if v["result_exact"] and not v["missing_sources"]
             and not v["unrecognized_sources"]]
    windows = _supplier_attempt_windows(envelopes, attempts)
    used = [e for e in events if e["type"] == "model_used"]
    check(windows is not None and len(windows) == len(used) == len(attempts), "native request mismatch")
    surfaces = {e["report"]["model_round"]: e["report"] for e in events if e["type"] == "tool_surface_planned"}
    dispatch = {}
    for e in events:
        if e["type"] == "model_dispatch_recorded_v1":
            check(e["directive"]["digest"] == instruction_hash and e["directive"]["task_id"] == task,
                  "dispatch directive mismatch")
            c = e["context"]
            dispatch[c["operation_id"]] = dict(windows=c["file_body_windows"], report=surfaces[c["model_round"]],
                                                reads=[])
    tools = inspect_tools(events, dispatch, spec["sources"], seen)
    calls = Counter(e["call"]["name"] for e in events if e["type"] == "tool_started")
    check(calls == record["tools"], "call count mismatch")
    selected, counts = Counter(), Counter()
    last_missing = None
    for a, role, w, usage in zip(attempts, roles, windows, used, strict=True):
        op = role["native_operation_id"]
        check(a["state"] == "completed" and a["upstream_status_code"] == 200
              and envelopes[w[0]]["event"]["attempt"]["operation_id"] == op
              == usage["usage"]["attempt_accounting"]["operation_id"]
              and all(a[k] == usage[k] for k in TOKENS) and usage["attempts"] == 1
              and usage["retries"] == 0 and w[2][:2] == (run, task), "usage mismatch")
        check((op in dispatch) == (role["role"] == "parent"), "role mismatch")
        flags, prefix = a["context_marker_presence"], a["wire_prefix"]
        check(set(flags) == set(MARKERS), "missing marker")
        row = dict(arm=folder.parent.name, phase=phase, attempt=a["attempt"], role=role["role"],
                   **{k: a[k] for k in TOKENS}, output_cap=a["output_cap"],
                   gateway=a["gateway"], tools_changed=prefix.get("tools_changed"),
                   markers=" ".join(k for k, v in flags.items() if v))
        counts[role["role"]] += 1
        for k in TOKENS:
            counts[k] += a[k]
        if op in dispatch:
            item = dispatch[op]
            report = item["report"]
            names = [s["tool_name"] for s in report["selected"]]
            check(a["request_shape"]["tool_count"] == len(names), "tool count mismatch")
            selected.update(names)
            last_missing = missing_rules(item["windows"], case, spec["sources"])
            direct = [range_label(b["path"], b["start_line"], b["end_line"]) for b in item["windows"]
                      if b["complete"] and b["revision"] == spec["sources"][b["path"]]]
            counts["incomplete_or_stale_windows"] += len(item["windows"]) - len(direct)
            counts["all_rules_in_dispatch"] += not last_missing
            counts["input_above_estimated_budget"] += a["input_tokens"] > report["input_budget_tokens"]
            counts["handoff_marker"] += flags["handoff"]
            counts["scope_marker"] += flags["scope"]
            row.update(estimated=report["estimated_input_tokens"], budget=report["input_budget_tokens"],
                       research_selected=int("research.request" in names),
                       missing_rules=" ".join(Path(p).stem for p in last_missing),
                       complete_current_ranges=" ".join(direct),
                       reads=" ".join(item["reads"]))
        table.append(row)
    stops = [e["reason"] for e in events if e["type"] in ("research_stopped", "autonomous_execution_stopped")]
    peak = max((e["turn_checkpoint"]["compacted_exchanges"] for e in events if e["type"] == "model_started"),
               default=0)
    check(stops == record["stops"] and peak == record["checkpoint_max"], "stop or compaction mismatch")
    return dict(delivered=valid, passed=verdict.get("passed", False), stops=stops,
                turn_failures=[e["class"] for e in events if e["type"] == "turn_failed"],
                compacted_exchanges_max=peak, context_compacted=sum(e["type"] == "context_compacted" for e in events),
                usage=counts, selected=selected, calls=calls, **tools, last_missing_rules=last_missing,
                exact=exact, grade_status=verdict.get("status", "undelivered"), answers=list(packet.values()),
                answer_sha256=sha256(text.encode()).hexdigest() if valid else None,
                native_sha256=digest(folder / "native.jsonl"), review_sha256=digest(folder / "review.json"))


def audit_arm(folder, arm, plan, served, used, table):
    compare_profile(folder, arm)
    check(project_snapshot(folder / "project") == plan["phases"]["correction"]["sources"], "source drift")
    wire, result = read(folder / "wire.json"), read(folder / "result.json")
    usage = audited_usage(folder, request_budget=LIMITS["max_requests"])
    check(usage == result["usage"] and usage["usage_complete"] and not usage["unresolved_usage"]
          and not wire["budget_unknown"] and not wire["rejections"] and not wire["active_calls_after_close"]
          and all(wire[k] == value for k, value in LIMITS.items())
          and wire["logical_request_count"] == usage["requests"] and digest(folder / "wire.json") == result["wire_sha256"],
          "incomplete ledger")
    attempts = wire["attempts"]
    events = [r["event"] for p in PHASES for r in map(json.loads, (folder / p / "native.jsonl").read_bytes().splitlines())
              if r["kind"] == "event"]
    view = [dict(a, context_marker_presence={k: a["context_marker_presence"][k] for k in ROLE_MARKERS})
            for a in attempts]
    roles = role_attribution(events, {"attempts": view})
    check(roles == result["roles"] and not roles["counts"]["unknown"], "ambiguous request roles")
    for a, row in zip(attempts, served, strict=True):
        a["gateway"] = gateway_match(a, row, used)
        check(a["gateway"] == row["method"], "gateway attribution mismatch")
    seen, phases, start = set(), {}, 0
    task = result["phases"]["initial"]["task_id"]
    for phase, case in zip(PHASES, cases(), strict=True):
        record = read(folder / phase / "delivery.json")
        first, end = record["attempts"]
        check(record["task_id"] == task and first == start + 1 and start <= end <= len(attempts)
              and dict(record, judge=read(folder / phase / "judge.json")) == result["phases"][phase], "phase mismatch")
        phases[phase] = audit_phase(folder / phase, phase, case, plan["phases"][phase], record,
                                    attempts[start:end], roles["attempts"][start:end], seen, table)
        start = end
    check(start == len(attempts), "extra attempts")
    return dict(usage=usage["routes"], ledger_tip_sha256=usage["ledger_tip_sha256"], wire_sha256=result["wire_sha256"],
                gateway=Counter(a["gateway"] for a in attempts), roles=roles["counts"], phases=phases)


def main(args):
    plan = design(args.binary)
    pin = fingerprint(plan)
    summary = read(args.run / "summary.json")
    check(read(args.run / "plan.json") == plan and summary["mode"] == "live" and summary["pin"] == pin == args.pin,
          "plan mismatch")
    if args.automatic:
        check(not (args.run / "automatic").exists() and "automatic" not in summary["results"], "duplicate arm")
    served = read(args.served)
    used, table, results = set(), [], {}
    for arm in ARMS:
        folder = args.automatic if arm == "automatic" and args.automatic else args.run / arm
        check(folder.name == arm, "arm mismatch")
        results[arm] = audit_arm(folder, arm, plan, served[arm], used, table)
    args.output.mkdir(parents=True, exist_ok=False)
    write_json(args.output / "PLAN.json", plan)
    write_json(args.output / "RESULTS.json", dict(pin=pin, arms=results))
    with (args.output / "REQUESTS.csv").open("x", encoding="utf8", newline="") as f:
        writer = csv.DictWriter(f, fieldnames=list(dict.fromkeys(k for row in table for k in row)), lineterminator="\n")
        writer.writeheader()
        writer.writerows(table)
    print(f"{len(table)} requests audited, {len(used)} distinct gateway rows, including candidates")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, required=True)
    parser.add_argument("--run", type=Path, required=True)
    parser.add_argument("--automatic", type=Path, help="Previously unstarted final arm in a separate directory")
    parser.add_argument("--served", type=Path, required=True, help="Filtered local gateway receipt rows by arm")
    parser.add_argument("--pin", required=True)
    parser.add_argument("--output", type=Path, required=True)
    main(parser.parse_args())
