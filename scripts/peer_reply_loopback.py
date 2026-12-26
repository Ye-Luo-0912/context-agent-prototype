"""Equal-budget local regression for the final parent request after a checked child handoff."""

import argparse
import asyncio
import json
from pathlib import Path

from decision_paths_loopback import a, check, d, independent, j, p, t


def extra_ranges():
    # Match lengths and positions only. Never replay a provider response.
    return {
        "claims": [
            [*d.VALID["claims"][0][:3], "a" * 118],
            [*d.VALID["claims"][1][:3], "b" * 132],
            [t.PATHS[1], 5, 5, "c" * 106],
            [t.PATHS[1], 5, 5, "d" * 107],
        ],
        "open": ["q" * 145],
    }


async def scenario(lab, name, *, before=False):
    board = []
    outcome = None
    late = name.startswith("late-")
    incomplete = name in ("partial", "late-partial")
    ordinary = name == "ordinary"
    detour = name not in ("spare", "unmetered")
    cap = 5 if detour else 8
    report = extra_ranges() if name == "extra" else {k: v for k, v in d.VALID.items() if k != "verdict"}
    if incomplete:
        report["claims"] = report["claims"][:1]

    def responder(_driver, n, body):
        req = json.loads(body)
        tools = p.names(req)
        notes = a.cards(req)
        calls = []
        text = None
        if n == 1:
            calls = [
                ("research_request", {**t.RESEARCH[1], "max_decisions": 2}) if ordinary else independent()
            ]
        elif n == 2:
            calls = d.STEPS[:1] if incomplete else d.STEPS
        elif n == 3:
            text = json.dumps(report)
        elif n == 4:
            calls = [("capability_manage", {"op": "search", "query": "read a source file"})]
        elif n == 5 and tools and name in ("extra", "full"):
            calls = t.READS[:2]
        elif name in ("extra", "full", "spare", "unmetered"):
            text = p.verified_excerpt_answer(lab)
        else:
            text = "I do not have an independent answer for all requested fields."
        if n == 5 and late:
            text = "The earlier default was quartz."
            (lab.project / t.PATHS[0]).write_bytes(t.FILES[t.PATHS[0]].replace("quartz", "copper").encode())
        board.append(
            {
                "child": "research_read" in tools,
                "available": len(tools),
                "called": [k for k, v in calls],
                "check": notes.get("research_check"),
            }
        )
        return p.script_response(calls, n, text)

    expected_failure = late or before and detour
    try:
        outcome = await lab.run(
            name,
            [],
            child=True,
            child_reads=[],
            delegate=responder,
            cap={"max_requests": cap},
            feedback=name != "unmetered",
        )
    except RuntimeError:
        if not expected_failure:
            raise
    data = json.loads((lab.root / name / "review.json").read_bytes())
    events = list(t.events(lab.root / name))
    check(
        len(board) >= 5 and [r["child"] for r in board[:5]] == [False, True, True, False, False],
        "wrong roles",
    )
    check(
        not any(v["type"] in ("task_completed", "task_note_recorded") for v in events),
        "reply changed ownership",
    )
    placed = [v["context"] for v in events if v["type"] == "model_dispatch_recorded_v1"]
    check(placed == [v["ack"] for v in events if v["type"] == "context_consumed"], "unconsumed parent")
    check(board[3]["called"] == ["capability_manage"], "missing last detour")
    first = board[3]["check"]
    if name == "extra":
        check(bool(first) and first["all_excerpts"], "missing current target excerpts")
        check([bool(x) for x in first["findings"]] == [not before] * 2, "unexpected opinion count")
        if not before:
            check(
                first["omitted_findings"] == 2
                and first["all_targets_cited"]
                and not first["report_complete"]
                and len(first["open"]) == 1,
                "subrange promoted",
            )
            check(
                "c" * 106 not in json.dumps(lab.packets) and "d" * 107 not in json.dumps(lab.packets),
                "extra opinion leaked",
            )
    if late:
        check(
            not outcome
            and data["delivery"] == "not_delivered"
            and data.get("answer") is None
            and any(e["type"] == "turn_failed" for e in events),
            "stale handoff reply delivered",
        )
        check(bool(board[4]["available"]) == incomplete, "wrong visibility at change")
    elif expected_failure:
        check(
            not outcome
            and data["delivery"] == "not_delivered"
            and data["latest_turn"]["outcome"]["class"] == "run_budget"
            and len(board) == 5
            and board[4]["called"] == (["fs_read", "fs_read"] if name in ("extra", "full") else []),
            "control did not reproduce exhaustion",
        )
        if name in ("partial", "ordinary"):
            check(
                any(v["type"] == "autonomous_execution_reviewed" for v in events),
                "missing optional review before exhaustion",
            )
    else:
        check(outcome and outcome["delivered"], "missing reply")
        if name in ("extra", "full"):
            check(
                len(board) == 5 and not board[4]["available"] and not board[4]["called"],
                "lost last parent reply",
            )
            check(json.loads(outcome["answer"]) == t.EXPECTED, "ungrounded answer")
        else:
            check(board[4]["available"] > 0, "premature restriction " + name)
            if name in ("partial", "ordinary"):
                check(
                    len(board) == 5 and outcome["reviews"] == 0 and outcome["stop"] == ["cumulative_budget"],
                    "unavailable extra review",
                )
    return {
        "delivery": data["delivery"],
        "parent": len(placed),
        "child": sum(x["child"] for x in board),
        "reviews": sum(e["type"] == "autonomous_execution_reviewed" for e in events),
        "last_slot_tools": board[4]["available"],
        "target_quotes": sum(bool(q[5]) for q in (first or {}).get("targets", [])),
        "paired_claims": sum(bool(q) for q in (first or {}).get("findings", [])),
        "omitted_claims": (first or {}).get("omitted_findings", 0),
        "derived_fields": 3 if outcome and name in ("extra", "full") else None,
        "request_bytes": sum(len(t.session.encode(q)) for q in lab.packets),
    }


async def main(args):
    root = args.output.resolve()
    root.mkdir(parents=True)
    results = {"external_model_calls": 0}
    for key in ("base", "binary"):
        if file := getattr(args, key):
            exe = file.resolve(strict=True)
            lab = j.Lab(exe, root / key)
            cases = {}
            for name in ("extra", "full", "partial", "ordinary", "unmetered", "spare"):
                cases[name] = await scenario(lab, name, before=key == "base")
            if key == "binary":
                for name in ("late-full", "late-partial"):
                    cases[name] = await scenario(j.Lab(exe, root / key / ("case-" + name)), name)
            results[key] = {"sha256": a.digest(exe), "cases": cases}
            a.write_json(root / "CONTROL.json", results)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", required=True, type=Path)
    parser.add_argument(
        "--base", type=Path, help="Before parent reply reservation on received target excerpts"
    )
    parser.add_argument("--output", required=True, type=Path)
    asyncio.run(main(parser.parse_args()))
