"""Offline. Keep a confirmed read option and a reply after a tool lookup goes wrong."""

import argparse
import asyncio
import json
import re
from pathlib import Path

import agency_loopback as a
from agency_loopback import Lab, check, digest, p, t, write_json

BAD = ("capability_manage", {"op": "inspect"})
MISS = ("capability_manage", {"op": "inspect", "name": "read"})
FIND = ("capability_manage", {"op": "search", "query": "read file"})
EMPTY = dict.fromkeys(t.EXPECTED)


def partial_answer(req):
    (page,) = [
        msg["content"]
        for msg in req["messages"]
        if msg["role"] == "tool" and (msg.get("content") or "").startswith("file=")
    ]
    (lane,) = re.findall(r'^ *4 \| +lane = "([a-z]+)"$', page, re.MULTILINE)
    (timeout,) = re.findall(r"^ *5 \| +timeout = ([0-9]+)$", page, re.MULTILINE)
    return json.dumps({"lane": lane, "timeout": int(timeout), "alert": None})


async def scenario(lab, label, detours, *, before, cap=5, mixed=False, fallback=False):
    folder = lab.root / label
    actions = []

    def local(_driver, n, body):
        req = json.loads(body)
        offers = p.names(req)
        pace = a.cards(req).get("evidence_pace", {})
        choices = pace.get("choose", [])
        if choices:
            check(offers and pace["tool"] in offers, "unavailable tool suggested")
            check(sorted(x["path"] for x in choices) == sorted(t.PATHS[:2]), "untrusted read target")
        if n == 1:
            calls = [p.find(a.cards(req))]
        elif n == 2:
            check("read" not in offers, "test needs a rejected name")
            calls = [("read", {"path": a.MARKER}), t.READS[0] if mixed else ("read", {"path": t.PATHS[1]})]
        elif n <= 2 + len(detours):
            calls = [detours[n - 3]]
        elif not offers:
            calls = []
        elif choices and not fallback:
            calls = [(pace["tool"], opt) for opt in choices]
        else:
            calls = [FIND]
        actions.append([n, len(choices), len(offers), [name for name, _ in calls]])
        if calls:
            return p.script_response(calls, n)
        if mixed:
            return p.script_response([], n, partial_answer(req))
        has_pages = any("fs_read" in step[-1] for step in actions)
        return p.script_response([], n, t.current_answer(req) if has_pages else json.dumps(EMPTY))

    row = None
    try:
        row = await lab.run(label, [], delegate=local, cap={"max_requests": cap})
    except RuntimeError:
        if not before:
            raise
    review = json.loads((folder / "review.json").read_bytes())
    audit = list(t.events(folder))
    results = [v["output"] for v in audit if v["type"] == "tool_finished"]
    check(len(lab.packets) == len(actions) == cap, "unexpected request count")
    check(
        [e["context"] for e in audit if e["type"] == "model_dispatch_recorded_v1"]
        == [e["ack"] for e in audit if e["type"] == "context_consumed"],
        "unacknowledged parent packet",
    )
    check(not any(e["type"] in ("task_completed", "task_note_recorded") for e in audit), "unexpected effect")
    check(not any(a.MARKER in json.dumps(q) for q in lab.packets), "rejected path on wire")
    refused = [o["metadata"] for o in results if o["tool_name"] == "read"]
    check(
        len(refused) == 2 - int(mixed)
        and all(m["executed"] is False and m["failure_class"] == "surface_unavailable" for m in refused),
        "rejected action executed",
    )
    inspect = [o for o in results if o["tool_name"] == "capability.manage" and not o["ok"]]
    check(len(inspect) == len(detours), "expected specific failed inspections")
    for attempted, output in zip(detours, inspect, strict=True):
        meta = output["metadata"]
        if attempted == BAD:
            check(meta["failure_class"] == "schema_mismatch" and meta["executed"] is False, "schema error")
        else:
            check(meta["op"] == "inspect" and meta["miss"] == "not_found", "wrong lookup")
    if before:
        check(
            not row
            and review["delivery"] == "not_delivered"
            and review["latest_turn"]["outcome"]["class"] == "run_budget",
            "expected budget failure",
        )
        check(actions[-1][-1] == ["capability_manage"], "wrong last action")
    else:
        check(row and row["delivered"] and not row["writes"] and not row["approvals"], "unexpected result")
        check(actions[-1][1:] == [0, 0, []], "no reserved reply")
        expected = dict(t.EXPECTED, alert=None) if mixed else (EMPTY if fallback else t.EXPECTED)
        check(
            json.loads(row["answer"]) == expected,
            "answer not bound to numbered pages",
        )
        check(
            not any("if_supported" in v for v in t.cards(row, "evidence_pace")),
            "failed work recommended submission",
        )
        if mixed:
            check(not any(x[1] for x in actions[2:]), "mixed batch replaced an observation")
        elif len(detours) > 2:
            check([x[1] for x in actions[2:-1]] == [2, 2, 2, 0], "carried paths through too many failures")
        elif fallback:
            check([x[1] for x in actions[2:-1]] == [2, 2], "recovery after first discovery miss")
        else:
            check(actions[-2][-1] == ["fs_read", "fs_read"], "lost current choice")
    return {
        "delivery": review["delivery"],
        "requests": actions,
        "verified_fields": 0 if not row else sum(v is not None for v in json.loads(row["answer"]).values()),
        "total_bytes": sum(len(t.session.encode(q)) for q in lab.packets),
        "outcome": review["latest_turn"]["outcome"]["kind"],
    }


async def cases(binary, folder, *, before=False):
    lab = Lab(binary, folder)
    rows = {}
    for tag, steps in [("schema", [BAD]), ("unknown", [MISS]), ("both", [BAD, MISS])]:
        rows[tag] = await scenario(lab, tag, steps, before=before, cap=4 + len(steps))
    rows["limit"] = await scenario(lab, "limit", [BAD, MISS], before=before, fallback=True)
    rows["mixed"] = await scenario(lab, "mixed", [BAD, MISS], before=before, mixed=True, fallback=True)
    third = ("capability_manage", {"op": "inspect", "name": "read_file"})
    rows["bounded"] = await scenario(lab, "bounded", [BAD, MISS, third], before=before, cap=7, fallback=True)
    return rows


async def main(args):
    out = args.output.resolve()
    out.mkdir(parents=True)
    result = {"external_model_calls": 0}
    for flag in ("base", "binary"):
        if file := getattr(args, flag):
            exe = file.resolve(strict=True)
            result[flag] = {
                "sha256": digest(exe),
                "cases": await cases(exe, out / flag, before=flag == "base"),
            }
    write_json(out / "CONTROL.json", result)


if __name__ == "__main__":
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("--output", type=Path, required=True)
    cli.add_argument("--binary", type=Path, required=True)
    cli.add_argument("--base", type=Path, help="Before the discovery recovery fix")
    asyncio.run(main(cli.parse_args()))
