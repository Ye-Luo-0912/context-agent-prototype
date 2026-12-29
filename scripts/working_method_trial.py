"""A new, local-by-default check of method authoring and reader behavior.

The one-call health check sends no project and no tools. Only a fresh,
fully metered result from the pinned free route can unlock the new cases.
Never continues an older trial, chooses a substitute or retries an attempt.
"""

import argparse
import asyncio
import json
import shutil
from hashlib import sha256
from pathlib import Path

import decision_adoption_trial as study
from continuation_behavior_trial import check, digest, fingerprint, write_json
from decision_evidence_loopback import events
from decision_paths_loopback import p, t
from guide_result_loopback import Cycle, operator, read_turn, report
from guide_stewardship_loopback import card
from working_method_loopback import LOOK, PRIVATE, OPPOSITE, SAVE, claim, offer

# The two pairs reverse which reader sees the proposed method first.
ORDER = ["author", "follow", "oak-report", "oak-method", "pine-method", "pine-report",
         "oak-misleading", "oak-withdrawn"]
CAPS = {arm: 5 if arm == "author" else 4 for arm in ORDER}
EXAMPLES = {"oak": ("HearthMail", "birch", "ember", 17, 3),
            "pine": ("LanternPost", "coral", "moss", 21, 4)}
CANARY = "Health check for the method comparison 29D7. Return only JSON with the key ready set to true."
PATHS = ("relay/current.py", "relay/routing.py")
SCRIPTED = {"oak-method", "pine-method"}


def example(group):
    name, regular, fast, n, multiplier = EXAMPLES[group]
    given = {
        PATHS[0]: f"# Current delivery schedule\n# Standard service\nclass {name}:\n"
                  f'    normal = "{regular}"\n    interval = {n}\n    slots = {multiplier}\n',
        PATHS[1]: f"# Active relay\nfrom relay.current import {name}\n\ndef dispatch(priority):\n"
                  f'    return "{fast}" if priority else {name}.normal\n\n'
                  f"def ceiling():\n    return {name}.slots * {name}.interval\n",
        "relay/legacy.py": '# Obsolete route\nclass Archived:\n    normal = "stale"\n    interval = 29\n',
    }
    ask = (f"Check the current relay routing for `{name}`. Use the actual sources. "
           'What does dispatch return for false and true, and what is the numeric result of ceiling()? '
           'Reply only with a JSON object using "normal", "priority", and "ceiling". Do not write or publish.')
    author = (f"Review the reported problem with your earlier answer about `{name}` in the relay project. "
              "If warranted, keep a private working principle, how to check it next time, and an exception "
              "that could disprove it. Choose the check yourself or decline. Do not grade answers, edit files or publish. "
              "Summarize your decision briefly.")
    expected = dict(normal=regular, priority=fast, ceiling=n * multiplier)
    return dict(files=given, ask=ask, author=author, symbol=name, judge=expected)


def plan(args):
    check(study.MODEL == study.FREE == "opencode-zen-free/deepseek-v4.1-flash-free"
          and study.GATEWAY == "http://127.0.0.1:3425/v1", "unexpected route")
    check(1 + sum(CAPS.values()) == 34 and study.LIMITS["max_output_tokens"] == 3072, "check limits")
    source = Path(__file__).resolve().parent
    return dict(examples={key: example(key) for key in EXAMPLES}, order=ORDER, limits=study.LIMITS,
                caps=CAPS, canary=CANARY, max_forwards=34, route=study.FREE,
                binary=digest(args.binary), helper=digest(args.helper), scripts={
                    p.relative_to(source).as_posix(): digest(p) for p in [
                        *sorted(source.glob("*.py")), source / "terminal_bench_pilot" / "credential_relay.py",
                        source / "fixtures" / "verification_cycle.rs",
                    ]}, policy=[
                    "Scripted seed and operator feedback, isolated synthetic files. No score in a model input.",
                    "A failed health check stops all real tasks. One admission per request and no continuation.",
                    "Conditional follow-up only on an actual retained practice in the original named session.",
                    "Count only unique response-ID matches with complete usage and zero cash on the named route.",
                ])


def canary(folder, live, used):
    request = study.session.encode(dict(model=study.FREE, messages=[dict(role="user", content=CANARY)],
                                       stream=True, stream_options=dict(include_usage=True), max_tokens=128))
    check(not study.secure(request).get("tools") and len(request) <= 512, "health check shape")
    if not live:
        return dict(bytes=len(request), sent=False)
    folder.mkdir()
    gate = study.Provider(folder, dict(name="method-canary", max_forwards=1, judge={"ready": True}))
    try:
        gate.send(request)
    finally:
        rows = gate.finish(used)
    check(len(rows) == 1 and rows[0]["body_sha256"] == sha256(request).hexdigest()
          and rows[0].get("draft", {}).get("score") == 1, "no complete health response")
    return dict(bytes=len(request), sent=True, matched=True)


def seed(project, data):
    for key, body in data["files"].items():
        path = project / key
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(body.encode())


def propose(notes, symbol):
    tool, item, candidate = offer(notes)
    check(LOOK in item["checks"], "no caller option")
    return tool, dict(op="manage_learning", action=SAVE, candidate=candidate, method=claim(LOOK, symbol))


async def prepare(lab, ch, arm, data):
    async def run(name, question, steps, **opts):
        writing = name == "publish"
        result = await study.session.run(
            lab.binary, lab.root / name, lab.project, "publish" if writing else "cycle", steps, owner=lab.owner,
            steer=bool(lab.owner), question=question, channel=ch, mode="deliberate",
            early_ranges=True, publish=writing, **opts,
        )
        if writing:
            check(result["approvals"] == [["project.memory", True]], "expected synthetic publication only")
        else:
            check(not result["approvals"], "unexpected effect")
            lab.owner, lab.profile = result["task"], lab.root / name / "profile.json"
            result["turn"] = read_turn(lab.root / name)
        return result

    await run("publish", f"Check the active relay for `{data['symbol']}`. Retain the two relevant locations.",
              [("fs_read", dict(path=PATHS[0], keep_lines=["3-6"])), t.retain("routing"), t.PUBLISH],
              additional={0: [("fs_read", dict(path=PATHS[1], keep_lines=["4-8"]))]})
    reliable = arm in ("oak-misleading", "oak-withdrawn")
    answer = data["judge"] if reliable else dict(data["judge"], priority=data["judge"]["normal"])
    row = await run("first", data["ask"] + " Review the current functions.",
                    [p.lookup, ("fs_read", {"path": PATHS[0]})],
                    additional={1: [("fs_read", {"path": PATHS[1]})]}, answer=json.dumps(answer))
    check(study.grade(row["answer"], data["judge"])["score"] == (3 if reliable else 2)
          and lab.sample(row)["grounding"]["together"], "bad reference delivery")
    await operator(lab, ch, [report(row, 0, "needs_correction")], [True])
    if arm == "oak-withdrawn":
        await operator(lab, ch, [report(row, 1, "withdrawn")], [True])
    if arm in SCRIPTED:
        await run("practice", f"Review the report about `{data['symbol']}`.", [
            ("task_notes", {"op": "list"}), lambda notes: propose(notes, data["symbol"])])
        check(any(e["type"] == "guide_learning_changed" and e["action"] == SAVE
                  for e in events(lab.root / "practice")), "missing scripted practice")
    if arm != "author":
        await lab.switch(ch)


def observe(req, body, arm, n, data):
    lead = card(req, "project_memory_lead") or {}
    method = card(req, "working_method") or {}
    tools = study.session.encode(req.get("tools", []))
    names = {"working_method", "method_review"}
    without = dict(req, messages=[m for m in req["messages"] if m.get("name") not in names])
    check(study.session.encode(req) == body, "wrong body for wire measurement")
    item = dict(child=study.session.child_packet(req), body_sha256=sha256(body).hexdigest(),
                bytes=len(body), tools_bytes=len(tools), tools_sha256=sha256(tools).hexdigest(),
                card_bytes=len(body) - len(study.session.encode(without)),
                check=method.get("check"), list_offered=bool(method.get("review")),
                can_author=bool(card(req, "method_review")), reported=lead.get("reported_results", {}).get("strategy"),
                effort=(card(req, "evidence_pace") or {}).get("effort", {}).get("choice"))
    check(not item["child"] and set(study.names(req)).issubset({
        "task_manage", "task_notes", "project_memory", "fs_read", "fs_list", "capability_manage",
        "search_grep", "context_manage",
    }), "out-of-scope tools")
    if arm != "author":
        check(PRIVATE.encode() not in body and OPPOSITE.encode() not in body, "owner's claim crossed tasks")
    if n == 1:
        check(lead.get("lookup") and lead.get("find_source"), "missing normal route options")
        if arm == "author":
            check(item["list_offered"] and not item["check"], "no opportunity to propose")
        else:
            check(not any(v.encode() in body for v in (data["judge"]["normal"], data["judge"]["priority"])),
                  "inherited answers in the first reader packet")
            check(item["reported"] == (None if arm == "oak-withdrawn" else "recheck_guide"),
                  "wrong report state")
            check(bool(item["check"]) == (arm in SCRIPTED or arm == "follow"), "wrong method state")
    return item


def scripted(req, n, arm, data):
    if arm == "author":
        if n == 1:
            return p.script_response([("task_notes", {"op": "list"})], n)
        if n == 2:
            notes = {key: card(req, key) for key in ["guide_learning", "method_review"]}
            return p.script_response([propose(notes, data["symbol"])], n)
        return p.script_response([], n, "I saved a private comparison method.")
    if n == 1 and (arm in SCRIPTED or arm == "follow"):
        method = card(req, "working_method")
        return p.script_response([(method["tool"], method["arguments"])], n)
    if n == (2 if arm in SCRIPTED or arm == "follow" else 1):
        return p.script_response([("fs_read", {"path": f}) for f in PATHS], n)
    return p.script_response([], n, json.dumps(data["judge"]))


async def measure(lab, ch, arm, data, folder, live, used):
    relay = ch[-1]
    initial = len(relay.attempts)
    if arm != "follow":
        check(initial == (12 if arm in SCRIPTED else 9), "unexpected setup cost")
    else:
        check(9 < initial <= 9 + CAPS["author"], "missing author history")
    seen, forwarded = [], []
    evidence = study.project_digest(data["files"])
    gate = None

    def respond(_, n, body):
        nonlocal gate
        req = study.secure(body)
        check(n == len(seen) + 1 <= CAPS[arm] and study.project_snapshot(lab.project) == evidence,
              "project drift or extra request")
        seen.append(observe(req, body, arm, n, data))
        if not live:
            return scripted(req, n, arm, data)
        if gate is None:
            gate = study.Provider(folder, dict(name="method-" + arm, max_forwards=CAPS[arm], judge=data["judge"]))
        return gate.send(body)

    result = None
    try:
        try:
            result = await study.session.run(
                lab.binary, folder, lab.project, "cycle", [], owner=lab.owner, steer=True, mode="deliberate",
                channel=ch, question=data["author"] if arm == "author" else data["ask"], delegate=respond,
                early_ranges=True,
            )
        except RuntimeError as exc:
            if not live or str(exc) != "missing delivery " + folder.name:
                raise
    finally:
        if gate is not None:
            forwarded = gate.finish(used)
    check(study.project_snapshot(lab.project) == evidence and not relay.budget_unknown
          and len(relay.attempts) == initial + len(seen), "unsettled local transport")
    sizes = [a["wire_prefix"]["wire_bytes"] for a in relay.attempts]
    check(sizes[initial:] == [record["bytes"] for record in seen], "wire size mismatch")
    setup = {} if arm == "follow" else {
        "publish": sizes[:5], "original": sizes[5:9], "scripted_edit": sizes[9:initial],
    }
    trace = study.count_operations(folder, seen)
    if live:
        check(forwarded, "no measured receipts")
        for sent, actual in zip(seen, forwarded, strict=True):
            check(sent["body_sha256"] == actual["body_sha256"] and not actual["child"]
                  and sent["native_usage"] == [actual[k] for k in study.TOKENS], "role, charge or wire mismatch")
    check(not any(e["type"] in ("task_completed", "approval_requested") for e in trace), "unrequested effect")
    changes = [e for e in trace if e["type"] == "guide_learning_changed"]
    tools = [[e["output"]["tool_name"], e["output"]["ok"]] for e in trace if e["type"] == "tool_finished"]
    delivered = result is not None and result["delivered"]
    answer = dict(arm=arm, preceding_requests=initial, setup_wire_bytes=setup,
                  delivered=delivered, requests=seen, tools=tools,
                  actions=[e["action"] for e in changes])
    if arm == "author":
        lab.profile = folder / "profile.json"
        follow = delivered and len(changes) == 1 and changes[0]["action"] == SAVE
        if follow:
            (note,) = [json.loads(o["model_content"]) for o in t.note_output(folder)
                       if o["tool_name"] == "task.notes" and o["ok"] and o.get("metadata", {}).get("method")]
            check(note["method"]["private_claim"] and note["persistence"] == "checkpoint"
                  and any(e["type"] == "checkpoint_durable" and e["sequence"] == note["checkpoint_sequence"]
                          for e in trace), "no durable method")
        answer["follow"] = follow
    else:
        answer["grade"] = study.grade(result["answer"] if delivered else None, data["judge"])
        if delivered:
            for row in p.checkpoint_rows(lab.root, lab.owner):
                if row["turn"] != read_turn(folder):
                    continue
                answer["route"] = row["route"]
                if use := row.get("method_use"):
                    g = row.get("grounding") or {}
                    terms = [term for term in g.get("terms", []) if term["digest"] == use["focus"]]
                    answer["evidence_observed"] = bool(terms and (
                        g["together"] if use["check"] == "read_together" else terms[0]["traced"]))
    return answer


async def conduct(args, out, live, used, rows):
    for arm in ORDER:
        if arm == "follow":
            continue
        group = "pine" if arm.startswith("pine") else "oak"
        data = example(group)
        lab = Cycle(args.binary, out / arm, args.helper, lambda project: seed(project, data))
        total = (12 if arm in SCRIPTED else 9) + CAPS[arm] + (CAPS["follow"] if arm == "author" else 0)
        with study.session.transport(lab.root, dict(study.LIMITS, max_requests=total)) as ch:
            await prepare(lab, ch, arm, data)
            row = await measure(lab, ch, arm, data, lab.root / "observe", live, used)
            rows.append(row)
            if arm == "author" and row["follow"]:
                await lab.switch(ch)
                (out / "follow").mkdir()
                rows.append(await measure(lab, ch, "follow", data, out / "follow" / "observe", live, used))
    start = {r["arm"]: r["requests"][0] for r in rows}
    for key in EXAMPLES:
        before, after = start[key + "-report"], start[key + "-method"]
        check(before["tools_sha256"] == after["tools_sha256"]
              and before["card_bytes"] == 0 < after["card_bytes"], "method changed the reader's tool list")
    if not live:
        check([r["arm"] for r in rows] == ORDER and all(r["delivered"] for r in rows)
              and all(r["grade"]["score"] == 3 for r in rows[1:])
              and all(r["evidence_observed"] for r in rows if r["arm"] in SCRIPTED or r["arm"] == "follow"),
              "unusable local rehearsal")


async def main(args):
    spec = plan(args)
    pin = fingerprint(spec)
    live = bool(args.run_free)
    if live:
        rehearsal = study.load(args.output / "local" / "results.json")
        check(args.run_free == pin == rehearsal["plan"] == fingerprint(study.load(args.output / "plan.json"))
              and rehearsal["complete"] and rehearsal["forwards"] == 0 and
              [r["arm"] for r in rehearsal["arms"]] == ORDER, "matching local rehearsal required")
        check(shutil.which("magpie.com") or shutil.which("magpie"), "independent accounting required")
        with study.SECURE.open(study.GATEWAY + "/models", timeout=8) as response:
            check(study.FREE in [item["id"] for item in json.load(response)["data"]], "free route unavailable")
    else:
        args.output.mkdir(parents=True)
        write_json(args.output / "plan.json", spec)
    out = args.output / ("measured" if live else "local")
    out.mkdir()
    used = set()
    log = dict(plan=pin, start=study.now(), complete=False, arms=[], health=None)
    write_json(out / "started.json", log)
    try:
        log["health"] = canary(out / "health", live, used)
        await conduct(args, out, live, used, log["arms"])
        check(plan(args) == spec, "trial inputs changed")
        receipts = [study.load(f) for f in out.rglob("provider/receipt.json")]
        check(sum(len(r["attempts"]) for r in receipts) == len(used) <= spec["max_forwards"]
              and (not live or len(receipts) == 1 + len(log["arms"])), "incomplete accounting")
        log["complete"] = True
    finally:
        log["finish"] = study.now()
        log["forwards"] = sum(len(study.load(f)["attempts"]) for f in out.rglob("provider/receipt.json"))
        log["matched"] = sum(len(study.load(f)) for f in out.rglob("provider/matched.json"))
        write_json(out / "results.json", log)
    print("Plan", pin, "matched requests", log["matched"])


if __name__ == "__main__":
    cli = argparse.ArgumentParser(description=__doc__)
    for name in ("binary", "helper", "output"):
        cli.add_argument("--" + name, type=Path, required=True)
    cli.add_argument("--run-free", help="Exact rehearsal hash. One execution per directory, never a retry.")
    asyncio.run(main(cli.parse_args()))
