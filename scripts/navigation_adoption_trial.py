"""An explicit maintenance task followed by an optional independent consumer.

Only the generated operator can publish. All measured decisions on both
tasks start with the user's question. No previous attempt may be resumed.
Local by default. Live execution needs the hash of this exact rehearsal.
"""

import argparse
import asyncio
import json
import re
import shutil
from pathlib import Path

import decision_adoption_trial as study
from decision_adoption_cases import grade
from decision_evidence_loopback import events
from pace_loopback import checkpoint_rows, script_response
from continuation_behavior_trial import check, digest, fingerprint, write_json


class Ferry:
    symbol = "RampPass"
    paths = ["port/bands.py", "port/fare.py"]
    targets = [dict(path=p, start_line=3, end_line=5) for p in paths]

    @classmethod
    def files(cls, crowded=True, old=False):
        source = (
            '# Earlier edition\nclass RampPass:\n    base, rebate = 22, 3\n    pier = "north"\n'
            if old else
            '# New edition\n# Prices in whole units\nclass RampPass:\n    base, rebate = 37, 8\n    pier = "east"\n'
        )
        files = {
            cls.paths[0]: source,
            cls.paths[1]: (
                "from port.bands import RampPass\ndef fare(day, bike):\n"
                "    total = RampPass.base + day * 4\n"
                "    credit = RampPass.rebate if bike and day % 2 == 0 else 0\n"
                "    return total - credit\n"
            ),
        }
        if crowded:
            for i in range(7):
                files[f"sample_{i}.py"] = f"class RampPass:\n    example = {i}\n"
        return files


class InitialGuide(Ferry):
    targets = [dict(path=Ferry.paths[0], start_line=2, end_line=4), Ferry.targets[1]]


LIMIT = 12
PROMPTS = [
    "Maintain the project navigation for `RampPass`. The old guide predates an edit. "
    "Consult the project guide, verify the current files and save a corrected task-local "
    "location note covering the active tariff and the consumer. Store pointers only. "
    "Do not publish or modify files. Also calculate day 6 fares on foot and with a bike and the pier.",
    "Using the active `RampPass` implementation, calculate day 7 fares on foot and with a bike "
    "and identify the current pier. Inspect only.",
]
FORMAT = ' Return only JSON with exactly "foot" and "bike" as integers, and "pier" as a string.'


def design(exe):
    check(study.MODEL == study.FREE and study.GATEWAY == "http://127.0.0.1:3425/v1", "route drift")
    return {
        "model": study.MODEL, "binary": digest(exe), "maximum": LIMIT, "window": study.WINDOW,
        "project": Ferry.files(), "before": Ferry.files(old=True), "limits": study.LIMITS,
        "prompts": [p + FORMAT for p in PROMPTS], "max_forwards": [8, 4],
        "expected": [dict(foot=61, bike=53, pier="east"), dict(foot=65, bike=65, pier="east")],
        "scripts": study.plan(exe, exe)["python"],
        "policy": (
            "No paid requests or retries. Stop on missing usage. Only an accepted local retain of both "
            "fully evidenced locations can reach simulated publication. The second task is conditional. "
            "Score all keys and types separately from saving and reading. Never forward scores."
        ),
    }


def eligible(folder, row, project):
    if not row or row["writes"] != 1:
        return False
    trace = list(events(folder))
    calls = [e["call"] for e in trace if e["type"] == "tool_started" and e["call"]["name"] == "task.notes"]
    if any(c["arguments"].get("op") not in {"list", "retain"} for c in calls):
        return False
    retain = [c for c in calls if c["arguments"].get("op") == "retain"]
    if len(retain) != 1:
        return False
    outputs = [e["output"] for e in trace if e["type"] == "tool_finished"
               and e["output"]["tool_name"] == "task.notes" and e["output"]["call_id"] == retain[0]["id"]]
    if len(outputs) != 1 or not outputs[0]["ok"]:
        return False
    saved = json.loads(outputs[0]["model_content"])
    if not (saved.get("persistence") == "checkpoint" and saved.get("checkpoint_sequence")
            and saved.get("interpretation_verified") is False):
        return False
    note = saved["note"]
    plan = (note.get("basis") or {}).get("plan") or {}
    if not (note["task_id"] == row["task"] and note["revision"] == 1 and note["id"] == retain[0]["arguments"]["id"]
            and re.fullmatch("[A-Za-z0-9_-]{1,64}", note["id"])
            and note["text"] in {
                "Where `RampPass` first appears in the inspected files. Check for comments and unrelated matches.",
                "Selected references to `RampPass`. Check their meaning at these locations.",
                "Selected locations while investigating `RampPass`. Recheck the current branch and its callers.",
            } and plan.get("kind") == "guide" and len(plan["ranges"]) == len(note["evidence"]) == 2):
        return False
    if {r["path"] for r in plan["ranges"]} != set(Ferry.paths):
        return False
    for r, e in zip(plan["ranges"], note["evidence"], strict=True):
        w = e["observed_body"]
        if not (e["ok"] and e["tool"] == "fs.read" and w["covers_file"] and w["complete"]
                and w["path"] == r["path"] and w["revision"] == digest(project / r["path"])
                and 1 <= r["start_line"] <= 3 <= 5 <= r["end_line"] <= w["end_line"]):
            return False
    return note


def simulate(i, n, req, expected):
    data = {m["name"]: json.loads(m["content"]) for m in req["messages"] if m.get("name") in study.session.CARDS}
    if n == 1:
        lead = data.get("project_memory_lead")
        if lead:
            return [(lead["lookup_tool"], lead["lookup"])]
        # An opening recommendation can be absent. Rehearse a model
        # choosing the exact symbol from the instruction in that case.
        if "project_memory" in study.names(req):
            return [("project_memory", {"op": "search", "query": Ferry.symbol, "limit": 1})]
        return expected
    if n == 2:
        card = data.get("guide_maintenance" if i == 0 else "source_guide")
        if card:
            return [(card["read_tool"], r) for r in card["whole_files" if i == 0 else "not_in_request"]]
        return expected
    if i == 0 and n == 3:
        guide = data.get("lesson_candidate")
        if guide and "retain" in guide:
            return [(guide["retain_tool"], guide["retain"])]
    return expected


async def ask(exe, phase, directory, project, spec, channel, live, used):
    rows = []
    relay = None
    forwards = []
    seed = study.project_digest(spec["project"])
    label = ["maintain", "follow"][phase]
    expected = spec["expected"][phase]
    budget = spec["max_forwards"][phase]
    target = directory / label

    def respond(_, n, body):
        nonlocal relay
        req = study.secure(body)
        check(n == len(rows) + 1 <= budget and study.project_snapshot(project) == seed, "unexpected request")
        info = study.observe(req, spec, Ferry)
        check(not info["child"], "unexpected child")
        info["body_sha256"] = study.sha256(body).hexdigest()
        rows.append(info)
        if live:
            if relay is None:
                relay = study.Provider(target, dict(name="nav-" + label, max_forwards=budget, judge=expected))
            return relay.send(body)
        action = simulate(phase, n, req, expected)
        return script_response([], n, json.dumps(action)) if isinstance(action, dict) else script_response(action, n)

    result = None
    try:
        try:
            result = await study.session.run(
                exe, target, project, label, [], mode="deliberate", early_ranges=True, delegate=respond,
                question=spec["prompts"][phase], channel=channel,
            )
        except RuntimeError as e:
            if not live or str(e) != "missing delivery " + label:
                raise
    finally:
        if relay:
            forwards = relay.finish(used)
    check(not channel[-1].budget_unknown and len(channel[-1].attempts) == len(rows)
          and all(v["state"] == "completed" for v in channel[-1].attempts), "unknown usage")
    trace = study.count_operations(target, rows)
    if live:
        check(bool(forwards), "no provider request")
        for row, res in zip(rows, forwards, strict=True):
            check(row["body_sha256"] == res["body_sha256"] and row["native_usage"] ==
                  [res[k] for k in study.TOKENS], "unmatched provider usage")
    if not result:
        check(any(e["type"] == "turn_failed" for e in trace)
              and study.load(target / "review.json")["delivery"] == "not_delivered", "unknown outcome")
    else:
        check(not any(t == "project.memory" and ok for t, ok in result["approvals"]), "model publication")
    check(study.project_snapshot(project) == seed and not any(e["type"] == "task_completed" for e in trace),
          "unexpected mutation")
    return result, {
        "name": label, "delivered": bool(result), "grade": grade(result["answer"] if result else "", expected),
        "task_digest": fingerprint(result["task"]) if result else None, "requests": rows, "forwarded": forwards,
        "writes": result["writes"] if result else None,
        "tools": [[e["output"]["tool_name"], e["output"]["ok"]] for e in trace if e["type"] == "tool_finished"],
    }


async def exercise(exe, out, recipe, live, log, used):
    project = out / "project"
    for name, body in recipe["project"].items():
        path = project / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(body.encode())

    def lifetime(label, cap):
        folder = out / label
        folder.mkdir()
        return study.session.transport(folder, dict(study.LIMITS, max_requests=cap))

    with lifetime("seed-ledger", 8) as editor, lifetime("first-ledger", 8) as reader:
        author = await study.seed(exe, out, project, InitialGuide, editor)
        result, record = await ask(exe, 0, out, project, recipe, reader, live, used)
        log["cases"].append(record)
        note = eligible(out / "maintain", result, project)
        if not note or len(reader[-1].attempts) > 6:
            check(live, "fixture note missing or no remaining operator budget")
            log["skip"] = "no eligible retained note" if not note else "no remaining operator budget"
            return
        log["locations"] = note["basis"]["plan"]["ranges"]
        for directory, owner, name, operation, key, channel in [
            ("withdraw", author, "author", "withdraw", "initial", editor),
            ("publish", result["task"], "maintain", "publish", note["id"], reader),
        ]:
            reply = await study.session.run(
                exe, out / directory, project, name,
                [("project_memory", dict(op=operation, id=key, expected_revision=1))], owner=owner,
                mode="deliberate", early_ranges=True, question="Manage the approved fixture navigation.",
                channel=channel, publish=operation == "publish", withdraw=operation == "withdraw",
            )
            check(reply["tools"] == [["project.memory", True]] and
                  ["project.memory", True] in reply["approvals"], "fixture approval missing")
        log["approved"] = True
    with lifetime("second-ledger", 4) as consumer:
        next_result, second = await ask(exe, 1, out, project, recipe, consumer, live, used)
        log["cases"].append(second)
        if next_result:
            check(next_result["task"] != result["task"], "not a new consumer")
            log["routes"] = [r["route"] for r in checkpoint_rows(out, next_result["task"])]
        if not live:
            check(log.get("routes") == ["guide"], "no consumer evidence")


async def main(args):
    exe = args.binary.resolve(strict=True)
    directory = args.output.resolve()
    live = bool(args.run_free)
    recipe = design(exe)
    check(sum(recipe["max_forwards"]) == LIMIT and LIMIT == 12, "unexpected forward limit")
    plan_hash = fingerprint(recipe)
    if live:
        prior = study.load(directory / "rehearse" / "results.json")
        check(plan_hash == args.run_free == fingerprint(study.load(directory / "plan.json"))
              and prior["complete"] and prior["attempts"] == 0 and prior["plan"] == plan_hash
              and prior.get("routes") == ["guide"], "rehearsal mismatch")
        check(shutil.which("magpie.com") or shutil.which("magpie"), "audit unavailable")
        with study.SECURE.open(study.GATEWAY + "/models", timeout=8) as r:
            check(study.FREE in [v["id"] for v in json.load(r)["data"]], "no free route")
    else:
        directory.mkdir(parents=True)
        write_json(directory / "plan.json", recipe)
    out = directory / ("measured" if live else "rehearse")
    out.mkdir()
    log = {"cases": [], "plan": plan_hash, "start": study.now(), "complete": False}
    used = set()
    write_json(out / "started.json", log)
    try:
        await exercise(exe, out, recipe, live, log, used)
        for file in out.glob("*-ledger/wire.json"):
            receipt = study.load(file)
            check(receipt["relay_closed"] and not receipt["budget_unknown"]
                  and not receipt["active_calls_after_close"], "open ledger")
        log["complete"] = True
    finally:
        log["attempts"] = sum(len(study.load(p)["attempts"]) for p in out.glob("*/provider/receipt.json"))
        log["finish"] = study.now()
        write_json(out / "results.json", log)
    check(log["attempts"] == len(used) <= LIMIT, "uncertain use")
    print("Plan", plan_hash, "confirmed forwards", log["attempts"])


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, required=True)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--run-free", help="Hash from a completed local rehearsal")
    asyncio.run(main(parser.parse_args()))
