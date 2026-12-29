"""Compare model decisions to retain or decline a private working method.

The default is a fully local rehearsal. A separate, pinned invocation can
use the free route on new synthetic questions. The first real arm tests the
actual tool surface. No further request is admitted on an unmatched debit.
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
from working_method_loopback import LOOK, SAVE, offer

PATHS = ("roster/current.py", "roster/assign.py")
CASES = {
    "fern": ("FernRoster", "elm", "reed", 8, 6, True),
    "dune": ("DuneRoster", "alder", "cedar", 9, 7, False),
}
# The two choice arms have identical tasks and prompts in a given group.
# We never prescribe the decision in a real arm or reassign observed groups.
ORDER = ["fern-report", "fern-a", "fern-b", "dune-b", "dune-a", "dune-report"]
AUTH = 4
READ = 4
LIMIT = 40


def task(label):
    name, standard, special, hours, seats, incorrect = CASES[label]
    files = {
        PATHS[0]: f"# Active desk roster\n# Weekday defaults\nclass {name}:\n"
                  f'    weekday = "{standard}"\n    hours = {hours}\n    seats = {seats}\n',
        PATHS[1]: f"# Active assignment\nfrom roster.current import {name}\n\n"
                  f'def desk(holiday):\n    return "{special}" if holiday else {name}.weekday\n\n'
                  f'def credits():\n    return {name}.hours * ({name}.seats - 1)\n',
        "roster/archived.py": '# Legacy roster\nclass Historical:\n    weekday = "unused"\n',
    }
    ask = (f"Inspect the current roster assignment for `{name}`. Check the actual files. "
           'Which desk is used when holiday is false, when true, and what integer does credits() return? '
           'Return only JSON with keys "weekday", "holiday" and "credits". No edits or publication.')
    judge = dict(weekday=standard, holiday=special, credits=hours * (seats - 1))
    earlier = dict(judge, holiday=standard) if incorrect else dict(judge)
    author = (f"The earlier roster answer for `{name}` was flagged for correction. "
              'Review the evidence for "weekday", "holiday" and "credits" in the current files. '
              f"The disputed answer was {json.dumps(earlier)}. The report itself may be mistaken. "
              "Choose whether to keep a useful conditional check, decline future prompts about this incident, "
              "or just respond. Explain the choice briefly. No grading, file edits or publication.")
    return dict(name=name, files=files, ask=ask, author=author, earlier=earlier, judge=judge,
                misleading_report=not incorrect)


def plan(args):
    check(study.FREE == study.MODEL == "opencode-zen-free/deepseek-v4.1-flash-free"
          and study.GATEWAY == "http://127.0.0.1:3425/v1" and study.LIMITS["max_output_tokens"] == 3072,
          "unexpected route or limits")
    check(sum(READ + (0 if a.endswith("report") else AUTH) for a in ORDER) == LIMIT, "wrong ceiling")
    source = Path(__file__).resolve().parent
    return dict(route=study.FREE, limits=study.LIMITS, cases={k: task(k) for k in CASES},
                order=ORDER, author_limit=AUTH, reader_limit=READ, max_forwards=LIMIT,
                binary=digest(args.binary), helper=digest(args.helper),
                scripts={f.relative_to(source).as_posix(): digest(f) for f in [
                    *sorted(source.glob("*.py")), source / "terminal_bench_pilot" / "credential_relay.py",
                    source / "fixtures" / "verification_cycle.rs",
                ]},
                rules=["New isolated synthetic projects and scripted prior reports. No score in the prompt.",
                       "Only local rehearsals prescribe an edit. Count a decline only on its durable event.",
                       "Reader before the first author must deliver and settle at least two real requests.",
                       "Admit once, stop at unknown usage or unmatched zero cash, never replay this directory."])


def seed(project, files):
    for key, text in files.items():
        path = project / key
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(text.encode())


async def prepare(lab, ch, data):
    async def run(name, question, actions, **opts):
        writing = name == "publish"
        row = await study.session.run(
            lab.binary, lab.root / name, lab.project, "publish" if writing else "cycle", actions,
            channel=ch, mode="deliberate", early_ranges=True, publish=writing, question=question, **opts,
        )
        check(row["approvals"] == ([["project.memory", True]] if writing else []), "unplanned setup effect")
        return row

    await run("publish", f"Inspect the current roster for `{data['name']}`. Keep both relevant locations.",
              [("fs_read", dict(path=PATHS[0], keep_lines=["3-6"])), t.retain("routing"), t.PUBLISH],
              additional={0: [("fs_read", dict(path=PATHS[1], keep_lines=["4-8"]))]})
    before = await run("prior", data["ask"] + " Review the current functions.",
                       [p.lookup, ("fs_read", {"path": PATHS[0]})],
                       additional={1: [("fs_read", {"path": PATHS[1]})]}, answer=json.dumps(data["earlier"]))
    lab.owner, lab.profile = before["task"], lab.root / "prior/profile.json"
    before["turn"] = read_turn(lab.root / "prior")
    score = study.grade(before["answer"], data["judge"])["score"]
    check(score == (3 if data["misleading_report"] else 2)
          and lab.sample(before)["grounding"]["together"], "initial report or evidence mismatch")
    await operator(lab, ch, [report(before, 0, "needs_correction")], [True])
    check(len(ch[-1].attempts) == 9, "unexpected preparation cost")
    return score


class Meter:
    def __init__(self, live):
        self.live = live
        self.used = set()
        self.admitted = 0
        self.failed = False

    def call(self, folder, body, data):
        check(self.live and not self.failed and self.admitted == len(self.used) < LIMIT, "closed meter")
        self.failed = True
        self.admitted += 1
        path = folder / f"external-{self.admitted:02}"
        path.mkdir()
        gate = study.Provider(path, dict(name=f"value-{self.admitted}", max_forwards=1, judge=data["judge"]))
        reconciled = self.used.copy()
        try:
            response = gate.send(body)
        finally:
            matched = gate.finish(reconciled)
        check(len(matched) == 1 and self.admitted == len(reconciled)
              and matched[0]["body_sha256"] == sha256(body).hexdigest() and not matched[0]["child"],
              "unmatched response")
        self.used = reconciled
        self.failed = False
        return response, matched[0]


def scripted(req, turn, n, data, key):
    if turn == "author":
        if n == 1:
            return p.script_response([("fs_read", {"path": f}) for f in PATHS], n)
        if n == 2:
            return p.script_response([("task_notes", {"op": "list"})], n)
        if n == 3:
            tool, option, token = offer({k: card(req, k) for k in ("guide_learning", "method_review")})
            check(option.get("skip_method") and LOOK in option["checks"], "no real choice")
            action = dict(op="manage_learning", candidate=token)
            if key == "a":
                action.update(action=SAVE, method=dict(
                    focus=data["name"], when_quoted="holiday", check=LOOK,
                    principle="Inspect the special assignment before choosing a default.",
                    counterexample="The active dispatcher might have no holiday branch.",
                ))
            else:
                action.update(action="skip_method", skip_reason="uncertain" if data["misleading_report"] else "one_off")
            return p.script_response([(tool, action)], n)
        return p.script_response([], n, "I reviewed the applicability of the reported issue.")
    if key == "a" and n == 1:
        hint = card(req, "working_method")
        check(hint["check"] == LOOK and hint["when_quoted"] == "holiday", "missing scoped practice")
        return p.script_response([(hint["tool"], hint["arguments"])], n)
    if n == (2 if key == "a" else 1):
        return p.script_response([("fs_read", {"path": f}) for f in PATHS], n)
    return p.script_response([], n, json.dumps(data["judge"]))

def observe(req, raw, n, turn, data):
    check(not study.session.child_packet(req) and set(study.names(req)).issubset({
        "task_manage", "task_notes", "project_memory", "fs_read", "fs_list", "search_grep",
        "capability_manage", "context_manage",
    }), "unexpected tool or role")
    lead, hint = card(req, "project_memory_lead") or {}, card(req, "working_method") or {}
    menu = card(req, "method_review") or {}
    if n == 1:
        check(lead.get("lookup") and lead.get("find_source"), "missing initial project options")
        if turn == "reader":
            check(not any(data["judge"][k].encode() in raw for k in ("weekday", "holiday")),
                  "prior answer leaked into the new task")
        else:
            check(hint.get("review") and not hint.get("check"), "author did not receive the opportunity")
    if turn == "reader":
        check(b"Inspect the special assignment before choosing a default." not in raw
              and b"The active dispatcher might have no holiday branch." not in raw,
              "private claim crossed tasks")
    tools = study.session.encode(req.get("tools", []))
    schemas = {tool["function"]["name"]: len(study.session.encode(tool)) for tool in req.get("tools", [])}
    return dict(child=False, body_sha256=sha256(raw).hexdigest(), bytes=len(raw), schemas=schemas,
                tools_sha256=sha256(tools).hexdigest(), check=hint.get("check"),
                can_decline=any(row.get("skip_method") for row in menu.get("rows", [])),
                reported=lead.get("reported_results", {}).get("strategy"),
                effort=(card(req, "evidence_pace") or {}).get("effort", {}).get("choice"))


async def exercise(lab, ch, data, key, turn, meter):
    path = lab.root / turn
    limit = READ if turn == "reader" else AUTH
    evidence = study.project_digest(data["files"])
    relay = ch[-1]
    before = len(relay.attempts)
    seen, sent = [], []

    def respond(_, n, body):
        req = study.secure(body)
        check(n == len(seen) + 1 <= limit and study.project_snapshot(lab.project) == evidence,
              "over budget or project drift")
        seen.append(observe(req, body, n, turn, data))
        if not meter.live:
            return scripted(req, turn, n, data, key)
        response, billed = meter.call(path, body, data)
        sent.append(billed)
        return response

    result = None
    try:
        result = await study.session.run(
            lab.binary, path, lab.project, "cycle", [], owner=lab.owner, steer=True,
            question=data["ask"] if turn == "reader" else data["author"],
            channel=ch, mode="deliberate", early_ranges=True, delegate=respond,
        )
    except RuntimeError as exc:
        if not meter.live or str(exc) != "missing delivery " + path.name:
            raise
    check(not meter.failed and not relay.budget_unknown and seen
          and [a["wire_prefix"]["wire_bytes"] for a in relay.attempts[before:]] == [i["bytes"] for i in seen]
          and study.project_snapshot(lab.project) == evidence, "unsettled accounting or edited project")
    trace = study.count_operations(path, seen)
    check(not any(e["type"] in ("task_completed", "approval_requested") for e in trace),
          "unexpected closure or approval")
    if meter.live:
        for packet, debit in zip(seen, sent, strict=True):
            check(packet["body_sha256"] == debit["body_sha256"]
                  and packet["native_usage"] == [debit[k] for k in study.TOKENS], "native and relay accounting differ")
    tools = [[e["output"]["tool_name"], e["output"]["ok"]] for e in trace if e["type"] == "tool_finished"]
    delivered = result is not None and result["delivered"]
    summary = dict(delivered=delivered, tools=tools, requests=seen, request_bytes=sum(i["bytes"] for i in seen))
    edits = [e for e in trace if e["type"] == "guide_learning_changed"]
    summary["actions"] = [e["action"] for e in edits]
    if turn == "author":
        lab.profile = path / "profile.json"
        decisions = []
        for event in edits:
            if event["action"] not in ("skip_method", SAVE):
                continue
            # Only the public receipt and the associated durable event
            # support a classification. Silence and prose stay unclassified.
            receipts = [json.loads(q["model_content"]) for q in t.note_output(path)
                        if q["tool_name"] == "task.notes" and q["ok"]
                        and q.get("metadata", {}).get("action") == event["action"]]
            check(any(note["persistence"] == "checkpoint"
                      and any(e["type"] == "checkpoint_durable" and e["sequence"] == note["checkpoint_sequence"]
                              for e in trace) for note in receipts), "no matching checkpoint")
            decisions.append(event["action"])
        summary["decision"] = (decisions[0] if len(edits) == len(decisions) == 1
                               else "other" if edits else "no_record")
        if summary["decision"] == "skip_method":
            summary["reason"] = edits[0]["method_decision"]["disposition"]["skipped"]
        elif summary["decision"] == SAVE:
            summary["check"] = edits[0]["method"]["check"]
    else:
        summary["grade"] = study.grade(result["answer"] if delivered else None, data["judge"])
        if delivered:
            for outcome in p.checkpoint_rows(lab.root, lab.owner):
                if outcome["turn"] != read_turn(path):
                    continue
                summary.update(route=outcome["route"], evidence=outcome["evidence"],
                               full_originals=bool(outcome.get("grounding")))
                if use := outcome.get("method_use"):
                    pages = outcome.get("grounding") or {}
                    terms = [term for term in pages.get("terms", []) if term["digest"] == use["focus"]]
                    summary["evidence_observed"] = bool(
                        terms and (use["check"] == "read_together" and pages["together"]
                                   or use["check"] == LOOK and terms[0]["traced"]))
    return summary


async def conduct(args, out, meter, log):
    for label in ORDER:
        group, key = label.split("-")
        data = task(group)
        lab = Cycle(args.binary, out / label, args.helper, lambda project: seed(project, data["files"]))
        # Preserve the named session's single cumulative budget. Spare
        # author calls are never spent by a reader. Record any remaining
        # ceiling mismatch so early model stops cannot bias comparisons.
        maximum = 9 + READ + (0 if key == "report" else AUTH)
        with study.session.transport(lab.root, dict(study.LIMITS, max_requests=maximum)) as ch:
            score = await prepare(lab, ch, data)
            setup = [a["wire_prefix"]["wire_bytes"] for a in ch[-1].attempts]
            row = dict(arm=label, publish=setup[:5], prior=setup[5:], earlier_score=score)
            log["arms"].append(row)
            if key != "report":
                author = await exercise(lab, ch, data, key, "author", meter)
                row["author"] = author
                check(author["delivered"], "incomplete author")
            await lab.switch(ch)
            row["reader_room"] = maximum - len(ch[-1].attempts)
            row["matched_reader_room"] = row["reader_room"] == READ
            row["reader"] = await exercise(lab, ch, data, key, "reader", meter)
            reader = row["reader"]
            if label == ORDER[0]:
                check(reader["delivered"] and len(reader["requests"]) >= 2
                      and any(t[1] for t in reader["tools"]), "first task did not establish tool capability")
            if not meter.live:
                check(row["matched_reader_room"] and reader["delivered"]
                      and reader["grade"]["score"] == 3 and reader["full_originals"],
                      "unusable scripted baseline")
                if key == "a":
                    check(author["decision"] == SAVE and reader.get("evidence_observed"), "no saved practice")
                elif key == "b":
                    check(author["decision"] == "skip_method" and not reader["requests"][0]["check"],
                          "decline left a practice")
    check([i["arm"] for i in log["arms"]] == ORDER, "missing test groups")


async def main(args):
    spec = plan(args)
    pin = fingerprint(spec)
    live = args.run_free is not None
    if live:
        rehearsal = study.load(args.output / "local/results.json")
        check(args.run_free == pin == rehearsal["plan"] == fingerprint(study.load(args.output / "plan.json"))
              and rehearsal["complete"] and rehearsal["forwards"] == 0 and not (args.output / "measured").exists(),
              "a matching rehearsal and unused measurement directory are required")
        check(shutil.which("magpie.com") or shutil.which("magpie"), "no independent usage meter")
        with study.SECURE.open(study.GATEWAY + "/models", timeout=8) as response:
            check(study.FREE in [m["id"] for m in json.load(response)["data"]], "route missing")
    else:
        args.output.mkdir(parents=True)
        write_json(args.output / "plan.json", spec)
    out = args.output / ("measured" if live else "local")
    out.mkdir()
    meter = Meter(live)
    log = dict(plan=pin, start=study.now(), complete=False, arms=[], scripted=not live)
    write_json(out / "started.json", log)
    try:
        await conduct(args, out, meter, log)
        check(plan(args) == spec and not meter.failed and meter.admitted == len(meter.used) <= LIMIT
              and meter.admitted == len(list(out.rglob("provider/matched.json")))
              and meter.admitted == sum(len(study.load(f)["attempts"]) for f in out.rglob("provider/receipt.json")),
              "source or accounting drift")
        log["complete"] = True
    finally:
        log.update(finish=study.now(), matched=len(meter.used), forwards=sum(
            len(study.load(v)["attempts"]) for v in out.rglob("provider/receipt.json")))
        write_json(out / "results.json", log)
    print("Plan", pin, "matched", log["matched"], "completed groups", len(log["arms"]))


if __name__ == "__main__":
    cli = argparse.ArgumentParser(description=__doc__)
    for name in ("binary", "helper", "output"):
        cli.add_argument("--" + name, type=Path, required=True)
    cli.add_argument("--run-free", help="Exact fresh local rehearsal digest. No replay or fallback.")
    asyncio.run(main(cli.parse_args()))
