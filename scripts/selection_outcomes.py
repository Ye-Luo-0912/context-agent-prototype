"""Summarize line selection in one native turn without copying paths or bodies.

Count consumed frames, not attempted sends. Explicit read citations are
reported separately from visibility. Neither is an answer-quality score.
"""
import argparse
import json
from collections import Counter
from pathlib import Path

from decision_evidence_loopback import events


def covers(window, target):
    return (window["complete"] and target["complete"]
            and window["path"] == target["path"] and bool(window["revision"])
            and window["revision"] == target["revision"]
            and (window["covers_file"] or (not target["covers_file"]
                 and None not in (window["start_line"], window["end_line"], target["start_line"], target["end_line"])
                 and window["start_line"] <= target["start_line"] <= target["end_line"] <= window["end_line"])))


def summarize(trace):
    """Use only the paired operations from this turn. Ignore child sends."""
    offered, used, pending = {}, set(), {}
    active, exposed = [], []
    selected_calls, markers, started = set(), {}, set()
    amounts = Counter()
    fresh, wider, turns = False, None, set()
    directive = None
    for event in trace:
        kind = event["type"]
        if kind == "model_dispatch_recorded_v1":
            packet = event["context"]
            op = packet["operation_id"]
            if op in offered:
                raise ValueError("duplicate dispatch")
            offered[op] = (packet, event["directive"])
            turns.add(packet["turn_id"])
            if len(turns) > 1:
                raise ValueError("expected a single turn")
        elif kind == "context_consumed":
            ack = event["ack"]
            op = ack["operation_id"]
            if op in used or op not in offered or offered[op][0] != ack:
                raise ValueError("unmatched context receipt")
            used.add(op)
            if directive != offered[op][1]:
                active, wider, directive = [], None, offered[op][1]
            markers.clear()
            exposed = ack["file_body_windows"]
            if active:
                shown = sum(any(covers(w, choice) for w in exposed) for choice in active)
                if not fresh:
                    amounts["later_selected_windows"] += len(active)
                    amounts["later_visible_windows"] += shown
                fresh = False
            if wider is not None:
                page, count = wider
                present = any(covers(w, page) for w in exposed)
                if count:
                    amounts["later_wider_opportunities"] += 1
                    amounts["later_wider_visible"] += int(present)
                else:
                    amounts["wider_results_seen"] += int(present)
                # Keep the denominator fixed for both builds even if one
                # of them immediately dropped the page after observing it.
                wider = (page, count + 1) if count < 2 and (present or count) else None
        elif kind == "tool_started":
            c = event["call"]
            if c["id"] in started:
                raise ValueError("ambiguous call")
            started.add(c["id"])
            pending[c["id"]] = c
        elif kind == "tool_finished":
            o = event["output"]
            call = pending.pop(o["call_id"], None)
            if not call or call["name"] != o["tool_name"] or not o["ok"]:
                continue
            m = o["metadata"]
            if o["tool_name"] == "fs.read":
                facts = (event.get("facts") or {}).get("facts", {})
                if (facts.get("may_mutate_workspace") is not False or facts.get("failure")
                        or m.get("_execution_facts") != facts or o.get("artifact_ref")
                        or m.get("window_truncated") or not m.get("revision")
                        or call["arguments"].get("path") != m.get("path")
                        or facts.get("resources") != [{"path": m["path"], "revision": m["revision"]}]):
                    continue
                page = {k: m[k] for k in ("path", "revision", "start_line", "end_line", "covers_file")}
                page["complete"] = True
                amounts["native_reads"] += 1
                if "keep_lines" not in call["arguments"] and active:
                    matched = next((x for x in active if covers(page, x)), None)
                    if matched and any(covers(w, page) for w in exposed):
                        amounts["read_while_visible"] += 1
                    elif (matched and matched in exposed and
                          (page["start_line"] < matched["start_line"] or page["end_line"] > matched["end_line"])):
                        amounts["read_beyond_selection"] += 1
                        wider = (page, 0)
                status = m.get("keep_lines_status", {})
                if call["arguments"].get("keep_lines") and (status.get("applied") or status.get("pending_batch")):
                    markers[call["id"]] = page
            if o["tool_name"] in ("fs.read", "context.manage") and "read_view" in m:
                active = m["read_view"]["focus"] if m.get("read_range_view") else []
                if o["tool_name"] == "fs.read" and call["id"] in markers and status.get("applied"):
                    selected_calls.update(key for key, page in markers.items() if any(covers(page, x) for x in active))
                fresh, wider = True, None
                amounts["line_selections" if active else "clears_or_switches"] += 1
        elif kind == "execution_batch_settled":
            markers.clear()
        elif kind == "autonomous_execution_stopped":
            report = event.get("model_report") or {}
            if report.get("kind") == "ready_for_review":
                amounts["cited_selection_calls"] += len(selected_calls & set(report.get("evidence_call_ids", [])))
        elif kind == "autonomous_execution_reviewed":
            amounts["reviews"] += 1
        elif kind == "turn_completed":
            amounts["completed_turns"] += 1
    return {
        "parent_receipts": len(used), "unconsumed_dispatches": len(offered) - len(used),
        **{key: amounts[key] for key in (
            "native_reads", "line_selections", "clears_or_switches", "later_selected_windows",
            "later_visible_windows", "read_while_visible", "read_beyond_selection", "wider_results_seen",
            "later_wider_opportunities", "later_wider_visible", "cited_selection_calls",
            "reviews", "completed_turns",
        )},
    }


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("folder", type=Path, help="a single turn folder containing native.jsonl")
    print(json.dumps(summarize(events(parser.parse_args().folder)), indent=2))
