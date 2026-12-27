"""Offline turn-level verification for adaptive decision trials. No supplier access.

Keep actual model choices, scripted initial actions and operator receipts separate.
The public output contains no request text, candidate tokens, model answers or paths.
"""

import argparse
import json
from pathlib import Path

from audit_guide_outcomes import audit
from continuation_behavior_trial import check, digest, fingerprint, write_json
from decision_adoption_trial import load
from decision_evidence_loopback import events
from pace_loopback import checkpoint_rows


def publication(folder, note_id):
    trace = load(folder / "trace.json")
    check(trace["approvals"] == [["project.memory", True]], "no separate operator approval")
    records = [json.loads(line) for line in (folder / "native.jsonl").read_bytes().splitlines() if line]
    (request,) = [r["request"] for r in records if r["kind"] == "approval_requested"]
    (reply,) = [r for r in records if r["kind"] == "reply" and r["id"] == "approval"]
    expected = dict(op="publish", id=note_id, expected_revision=1)
    check(reply["ok"] and request["tool"] == "project.memory" and request["arguments"] == expected,
          "wrong approved publication")
    (action,) = [v["call"] for v in events(folder) if v["type"] == "tool_started"]
    (out,) = [v["output"] for v in events(folder) if v["type"] == "tool_finished"]
    state = json.loads(out["model_content"])
    check(out["ok"] and action["id"] == out["call_id"] and action["name"] == out["tool_name"] == "project.memory"
          and action["arguments"] == expected and state["state"] == "published"
          and state["note_revision"] == 1, "unconfirmed publication")


def trace_decisions(directory, case, row):
    folder = directory / row["name"]
    task = load(folder / "review.json")["latest_turn"]["task_id"]
    if row["delivered"]:
        check(fingerprint(task) == row["task"], "wrong active task")
    position = len(case["setup"])
    receipt = None
    starts, output, durable, saved = {}, [], set(), []
    choice = 0
    for event in events(folder):
        tag = event["type"]
        if tag == "model_used":
            choice += 1
        if tag == "checkpoint_durable":
            durable.add(event["sequence"])
        if tag == "tool_started":
            call = event["call"]
            check(call["id"] not in starts, "duplicate outstanding call")
            starts[call["id"]] = choice, call
        if tag != "tool_finished":
            continue
        out = event["output"]
        start = starts.pop(out["call_id"], None)
        if not start:
            check(not out["ok"], "unbound tool success")
            continue
        number, call = start
        name = out["tool_name"]
        check(call["name"] == name, "tool identity mismatch")
        args = call["arguments"]
        if name not in ("task.notes", "project.memory", "research.request"):
            continue
        op = args.get("op") if name != "research.request" else (args.get("review") or {}).get("intent")
        if op not in ("list", "search", "assess_guide", "retain", "put", "collect", "challenge", "independent"):
            op = "other"
        entry = dict(step=number, setup=number <= position, tool=name, op=op, accepted=out["ok"])
        if name == "task.notes" and op == "put" and out["ok"] and case.get("feedback"):
            data = json.loads(out["model_content"])
            note = data["note"]
            check(data["persistence"] == "checkpoint" and data["storage_scope"] == "task_local"
                  and data["checkpoint_sequence"] in durable and note["id"] == args["id"]
                  and note["task_id"] == task and note["kind"] == args["kind"]
                  and note["revision"] == args["expected_revision"] + 1
                  and not (note.get("basis") or {}).get("plan"), "unconfirmed ordinary note")
            entry.update(checkpointed_finding=note["kind"] == "finding", evidence_count=len(note["evidence"]))
        if op == "retain":
            entry.update(id_supplied="id" in args, with_draft="reply" in args)
            if out["ok"]:
                data = json.loads(out["model_content"])
                note = data["note"]
                check(data["persistence"] == "checkpoint" and data["storage_scope"] == "task_local"
                      and data["checkpoint_sequence"] in durable and data["interpretation_verified"] is False
                      and note["id"] == args["id"] and note["task_id"] == task
                      and note["revision"] == 1 and note["basis"]["plan"]["kind"] == "guide"
                      and "reply" not in note and number > position, "missing task-local save proof")
                for source in note["evidence"]:
                    w = source["observed_body"]
                    path = w["path"]
                    check(source["ok"] and source["tool"] == "fs.read" and w["complete"] and w["covers_file"]
                          and path in case["project"] and digest(directory / "project" / path) == w["revision"],
                          "missing current whole original")
                locations = note["basis"]["plan"]["ranges"]
                check(len(note["evidence"]) == len(locations) == 2
                      and len({r["path"] for r in locations}) == 2
                      and all(r["path"] == e["observed_body"]["path"]
                              and 1 <= r["start_line"] <= r["end_line"] <= e["observed_body"]["end_line"]
                              for r, e in zip(locations, note["evidence"], strict=True)),
                      "incomplete evidence set")
                saved.append(note["id"])
        if name == "project.memory" and out["ok"]:
            check(op == "search", "operator change in measured turn")
            entry["matches"] = json.loads(out["model_content"])["page"]["matching"]
        output.append(entry)
    check(not starts and choice == len(row["requests"]), "turn boundary drift")
    if row.get("approved"):
        check(row["eligible"] and len(saved) == 1, "unqualified publication")
        publication(directory / "publish", saved[0])
    else:
        check(not (directory / "publish" / "native.jsonl").exists() or case["conditional_on"],
              "operator publication present without a receipt")
    if case["conditional_on"] and row["delivered"]:
        routes = [r["route"] for r in checkpoint_rows(directory, task)]
        check(routes == row["routes"], "consumption route drift")
        receipt = routes
    if case.get("feedback") and case["kind"] in ("history", "consult", "known"):
        prior = set()
        for i in range(3):
            history = load(directory / f"example-{i}" / "trace.json")
            (sample,) = checkpoint_rows(directory, history["task"])
            check(history["task"] not in prior and history["delivered"] and sample["route"] == "guide"
                  and sample["extension"] == dict(index=0, before=0, after=1, prompted=i == 2),
                  "missing distinct training tasks")
            prior.add(history["task"])
        check(task not in prior, "training task reused")
        if row["delivered"]:
            delivered = checkpoint_rows(directory, task)
            receipt = [r["route"] for r in delivered]
            adoption = [r["suggestion"]["choice"] for r in delivered if "suggestion" in r]
            check(receipt == row["routes"] and adoption == row["choice"]
                  and (not adoption or any(req["extra"] for req in row["requests"])), "unconfirmed guide choice")
    return dict(decisions=output, retained=len(saved), approved=row.get("approved", False), consumer=receipt)


def verified(directory, used):
    summary = audit(directory, used)
    plan = load(directory / "plan.json")
    root = directory / "measured"
    result = load(root / "results.json")
    by_name = {s["name"]: s for s in plan["cases"]}
    for source, public in zip(result["cases"], summary["cases"], strict=True):
        case = by_name[source["name"]]
        check(case["adaptive"] and public["name"] == case["name"], "non-adaptive result")
        record = root / (case["conditional_on"] or case["name"])
        # The generic audit already matched every native call, response
        # digest, role and token counter against the stored supplier rows.
        public["actions"] = trace_decisions(record, case, source)
        for step, seen, proposal in zip(public["sent"], source["requests"][len(case["setup"]):],
                                        source["forwarded"], strict=True):
            check(not seen["setup"] and seen["child"] == (step["role"] == "child"), "inconsistent roles")
            step["full_targets"] = len(set(seen["numbered_targets"]))
            step["padding"] = seen["padding_present"]
            if seen["offer"]:
                step["opportunity"] = seen["offer"]
                step["corrected"] = seen["correction"]
            if seen["child"]:
                step["choose_lines"] = seen["select_lines"]
                if "report_only" in seen:
                    step["report_only"] = seen["report_only"]
                    step["numbered_child_pages"] = seen["numbered_child_pages"]
            if seen["child_selection"]:
                step["selection"] = seen["child_selection"]
            if case.get("feedback"):
                step["tools_open"] = seen["tools_open"]
                if seen["narrowed"]:
                    step["visible"] = [r["visible"] for r in seen["narrowed"]]
                if seen.get("nearby"):
                    step["nearby"] = [[r["start_line"], r["end_line"]] for r in seen["nearby"]]
                if seen["extra"]:
                    step["alternative"] = [seen["extra"][k] for k in ("start_line", "end_line")]
                    step["previous_choices"] = seen["previous"]
                if seen["file_numbers"]:
                    step["file_numbers"] = True
                if proposal.get("references"):
                    step["references"] = proposal["references"]
                if seen["child_selection"]:
                    step.update(complete=seen["report_complete"], cited=seen["all_cited"],
                                missing_files=len(seen["advised_files"]), open_count=seen["open"],
                                open_status=seen["open_status"], differences=seen.get("contrasts"))
        if case.get("feedback"):
            public["choice"] = source.get("choice", [])
            public["condition"] = case["page"] or case["kind"]
            public["consumed"] = public["actions"]["consumer"]
    check(summary["plan"] == fingerprint(plan), "plan changed")
    return summary


if __name__ == "__main__":
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("directory", nargs="+", type=Path)
    cli.add_argument("--output", type=Path, required=True)
    args = cli.parse_args()
    check(not args.output.exists(), "destination exists")
    used = set()
    runs = [verified(p, used) for p in args.directory]
    write_json(args.output, {"unique_free_responses": len(used), "runs": runs})
    print("Verified", len(used), [(r["score"], r["possible"]) for r in runs])
