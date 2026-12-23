"""Rehearse a numerical check, selective source binding and opt-in memory. Local SSE only."""
import argparse
import asyncio
import json
from pathlib import Path

import answer_reliability_loopback as reliability
from batch_review_loopback import encode
from continuation_behavior_trial import check, digest, write_json
from decision_evidence_loopback import RECORDED, compare_fields, events, read, reply

PREVIOUS = RECORDED.parent.parent / "decision-evidence-20261223" / "LIVE.json"
RULE = dict(uses=[2], text="Apply the volume discount once.", applies_when="at least eight chunks",
            rejected="subtract it once per wave")


def groups():
    return [(n, q) for n, q, m in reliability.schedule() if m == "peer"]


def key(name, quality):
    return f"{name}-{quality}-peer"


def fields(name, quality):
    return read(PREVIOUS)["arms"][key(name, quality)]["fields"]


# Expressions are scripted model outputs for the two read-only test fixtures.
# No production code runs the files or uses these reference values.
def formula(name, field):
    label, value = field["case"], field["pointer"].split("/")[-1]
    if name == "render":
        seconds = {"first": "1*4", "second": "3*7+2", "third": "3*4+2", "fourth": "6*7+2*2"}
        credits = {"first": "9*1+3*1", "second": "9*5+3*3", "third": "9*8+3*3-4", "fourth": "9*11+3*6-4"}
        if value == "seconds":
            return seconds[label], ["1:5-7", "2:1-3"]
        return credits[label], ["1:5-7", "2:1-3", "3:1-2"]
    if value == "discount":
        return {"cedar_free": "1250*3//10", "cedar_paid": "1250*2//10",
                "alder_island": "0+240"}[label], ["2:4-7", "3:1-4", "4:1-4"]
    if value == "shipping":
        return {"cedar_free": "0*1", "cedar_paid": "300+75*((650*2+999)//1000)",
                "alder_island": "500+125*((240*3+999)//1000)"}[label], ["1:16-19", "5:1-7"]
    return {"cedar_free": "1250*3-375+0", "cedar_paid": "1250*2-250+300+75*2",
            "alder_island": "995*3-240+500+125"}[label], ["1:16-19", "2:4-7", "3:1-4", "5:1-7"]


async def arm(binary, folder, name, quality, mode, *, action="ignore", delegate=None, caps=None):
    saved = read(RECORDED)["arms"][key(name, quality)]
    case, _, batch = reliability.task(name)
    draft = json.loads(reliability.draft_for(name, quality))
    peer = dict(cases=saved["child"]["answer"])
    disputed = fields(name, quality)
    pointers = [f["pointer"] for f in disputed]
    token = None

    def forward(driver, n, body):
        nonlocal token
        request = json.loads(body)
        if n == 3:
            check(driver.attempts[-1]["request_sha256"] == saved["real"][0]["sha256"], "first child changed")
            return reply(encode(peer).decode(), saved["real"][0]["tokens"])
        notes = {m.get("name"): json.loads(m["content"]) for m in request["messages"]
                 if m.get("name") in {"calculation_targets", "decision_candidate", "calculation_review",
                                      "peer_comparison"}}
        targets = notes.get("calculation_targets")
        if targets:
            allowed = {"fields", "pages", "input_rows"}
            if mode == "grounded":
                allowed.add("constants")
            if mode in {"challenge", "reconcile"}:
                allowed.add("premises")
            check(n == 4 and mode != "resolve" and list(notes) == ["calculation_targets"]
                  and set(targets) == allowed and targets["fields"] == pointers, "not blind")
            bound = {}
            for i, f in enumerate(disputed, 1):
                label = f["case"]
                row = bound.setdefault(label, dict(field_numbers=[], input=list(case.scenarios[label])))
                row["field_numbers"].append(i)
                if mode == "grounded":
                    row["integer_slots"] = {f"A{j}": v for j, v in enumerate(row["input"], 1) if type(v) is int}
            check(targets["input_rows"] == bound, "incorrect original arguments")
            check([r[1] for r in targets["pages"]] == [a["path"] for _, a in batch], "wrong page map")
        if delegate:
            return delegate(driver, n, body)
        if targets:
            packet = dict(checks=[[i, *formula(name, f)] for i, f in enumerate(disputed, start=1)])
            if action == "invalid":
                packet["checks"] = [[1, "1//0", ["1:1"]], [2, "9+9", ["3:90"]]]
            if mode == "candidate":
                packet["rule"] = RULE
            return reply(encode(packet).decode(), (1200, 0, 300))
        if "decision_candidate" in notes:
            check(mode == "candidate" and token is None and "calculation_review" in notes, "detached candidate")
            token = notes["decision_candidate"]["unverified_candidate"]
            if action == "delay":
                return reply("", (1200, 0, 100), [dict(op="list")], "task_notes")
        if token is not None and (n == 5 and action in {"accept", "wrong-id"} or n == 6 and action == "delay"):
            if action == "wrong-id":
                token = "0"*32 if token != "0"*32 else "1"*32
            return reply("", (1200, 0, 100), [dict(op="retain", id="discount", candidate=token,
                                                     attention="watch")], "task_notes")
        return reply(case.sample_answer(), (1200, 0, 300))

    r = await reliability.run(binary, folder, name, quality,
                              mode if mode in {"resolve","grounded","linked","challenge","reconcile"} else "derive",
                              forward, caps, decision_notes="candidate" if mode == "candidate" else False)
    parent = 4 if r["requests"][3].get("derived") else 3
    decision = r["requests"][parent]
    reopened = decision["notes"].get("source_review", {}).get("reopened_differences")
    check(r["requests"][2]["child"] and (decision["draft"] or mode == "reconcile" and reopened)
          and r["reviews"] == 1, "wrong decision")
    comparison = decision["notes"]["peer_comparison"]
    check([x[0] for x in comparison["numeric_differences"]] == pointers, "disputed fields changed")
    packet = decision["notes"].get("calculation_review", {})
    rows = packet.get("checks", [])
    check(len(encode(encode(packet).decode())) <= 1400 and len(rows) + packet.get("unchecked", len(pointers))
          == len(pointers), "invalid coverage")
    for index, pointer, _, _, citations, *bindings in rows:
        check(len(bindings) == int(mode == "grounded"), "unexpected operand binding")
        check(pointers[index-1] == pointer and citations, "mismatched calculation")
        for slot, lo, hi in citations:
            _, path, first, last = r["requests"][3]["notes"]["calculation_targets"]["pages"][slot-1]
            check(packet["pages"][str(slot)] == path and first <= lo <= hi <= last, "citation outside read")
    answer = read(folder/"review.json")["answer"]["text"] if r["delivered"] else ""
    r["fields"] = compare_fields(case, draft, peer, answer, comparison)
    r["parent"] = parent + 1
    r["calculations"] = rows
    r["recorded"] = sum(e["type"] == "task_note_recorded" for e in events(folder))
    write_json(folder/"audit.json", r)
    return r


async def main(args):
    binary, baseline = (p.resolve(strict=True) for p in (args.binary, args.baseline))
    folder = args.output.resolve()
    folder.mkdir(parents=True, exist_ok=False)
    reliability.validate_fixtures()
    result = dict(binary=digest(binary), baseline=digest(baseline), prior=digest(PREVIOUS),
                  child_source=digest(RECORDED), local=True, groups={}, guards={})
    for name, q in groups():
        pair = result["groups"][name+"-"+q] = {}
        for mode in ("baseline", "resolve", "derive", "candidate"):
            use = baseline if mode == "baseline" else binary
            r = await arm(use, folder/"-".join((name, q, mode)), name, q,
                          "resolve" if mode == "baseline" else mode)
            requests = r["requests"]
            parent = requests[r["parent"]-1]
            expected = fields(name, q) if mode in ("derive", "candidate") else []
            check(r["delivered"] and not r["recorded"] and len(requests) == 4+bool(expected),
                  "scripted dispatch or write drift")
            check(len(r["calculations"]) == len(expected), "lost a supported calculation")
            for i, ptr, _, value, _ in r["calculations"]:
                check(ptr == expected[i-1]["pointer"] and value == expected[i-1]["expected"],
                      "arithmetic or binding drift")
            pair[mode] = dict(request_bytes=[v["bytes"] for v in requests], blind=requests[2]["digest"],
                              calculations=r["calculations"], comparison=parent["notes"]["peer_comparison"],
                              candidate="decision_candidate" in parent["notes"])
        check(pair["baseline"] == pair["resolve"], "resolve mode drift")
        check(pair["derive"]["comparison"] == pair["resolve"]["comparison"], "comparison drift")
        if not fields(name, q):
            check(pair["resolve"] == pair["derive"], "agreement triggered extra work")
        print(name, q, len(pair["derive"]["calculations"]), flush=True)

    for action in ["ignore", "accept", "delay", "wrong-id", "invalid", "last", "budget", "no-tools"]:
        d = folder / action
        caps = {"last": dict(max_requests=4), "budget": dict(max_input_tokens_total=34000),
                "no-tools": dict(max_requests=5)}.get(action)
        mode = "derive" if action in {"last", "budget"} else "candidate"
        r = await arm(binary, d, "render", "partial", mode, action=action, caps=caps)
        ev = list(events(d))
        warnings = [v["message"] for v in ev if v["type"] == "warning"]
        receipts = [e["output"] for e in ev if e["type"] == "tool_finished"
                    and e["output"]["tool_name"] == "task.notes"]
        check(r["delivered"] and r["recorded"] == int(action == "accept"), "unexpected persistence")
        check(not any(e["type"] == "tool_started" and e["call"]["name"] == "project.memory" for e in ev),
              "an acceptance published to shared memory")
        note = r["requests"][r["parent"]-1]["notes"]
        check(("decision_candidate" in note) == (action in {"ignore", "accept", "delay", "wrong-id"}),
              "wrong opportunity")
        if action == "accept":
            saved = json.loads(receipts[-1]["model_content"])
            check(saved["checkpoint_sequence"] and saved["storage_scope"] == "task_local"
                  and saved["interpretation_verified"] is False and saved["attention"] == "watch"
                  and saved["note"]["basis"]["scope"] == "task"
                  and sorted(o["observed_body"]["path"] for o in saved["note"]["evidence"])
                  == sorted(reliability.PATHS) and RULE["rejected"] in saved["note"]["text"],
                  "unconfirmed note scope or binding")
        elif action in {"wrong-id", "delay"}:
            check(not receipts[-1]["ok"], "accepted unknown or expired token")
        elif action == "invalid":
            check(note["calculation_review"]["unchecked"] == 2 and not r["calculations"], "invented check")
        elif action in {"last", "budget"}:
            reason = "parent_decision_reserved" if action == "last" else "parent_input_reserved"
            check(len(r["requests"]) == 4 and any(reason in msg for msg in warnings), "lost parent budget")
        result["guards"][action] = dict(parent=r["parent"], requests=len(r["requests"]),
                                         delivered=r["delivered"], recorded=r["recorded"],
                                         offered="decision_candidate" in note, checks=len(r["calculations"]))
        print(action, result["guards"][action], flush=True)
    write_json(folder/"CONTROL.json", result)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    for flag in ("--binary", "--baseline", "--output"):
        parser.add_argument(flag, type=Path, required=True)
    asyncio.run(main(parser.parse_args()))
