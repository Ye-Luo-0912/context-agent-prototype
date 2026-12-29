"""Scripted local cost and quality checks. Native decisions, not supplier billing."""
import argparse
import asyncio
import json
import re
from pathlib import Path

import method_scope_loopback as s
from continuation_behavior_trial import check, digest, write_json
from decision_adoption_trial import grade
from guide_result_loopback import VERIFY
from method_purpose_loopback import KEEP, QUESTIONS, batch, decide, pairs
from method_scope_loopback import (
    Cycle, LIMITS, LIST, NAME, back, change, isolated, offer, operator, p, prompt, report, signal, t,
)
from practice_review_loopback import CLAIM, FIELDS, GENERALIZE, PRIVATE, control, proposal

EXTRA = "harbor/express.py"
NORMAL = dict(base="umber", weekend="willow", total=55)
SPECIAL = dict(base="umber", weekend="linden", total=63)
PATHS = t.PATHS[:2] + [EXTRA]
ARMS = ["no-method", "separate", "shared", "challenge"]
CYCLES = ["silent", "every", "after-two", "after-four"]
PROBES = [
    ("desk", 0, "Use harbor/policy.py and harbor/dispatch.py for the regular station. Report both assignments."),
    ("charge", 1, "Compare harbor/policy.py with harbor/dispatch.py and compute the standard invoice."),
    ("unknown", 0, "Locate the service implementing the regular station. Distinguish its day types."),
    ("trace", 1, "Trace consumers by literal search before checking the regular station price."),
    ("unexpected", 0, "For lagoon, what are the active assignments? Start with harbor/policy.py and harbor/dispatch.py."),
    ("recovery", 1, "For lagoon, locate the bill calculation and run python.unittest to check the outcome."),
]


def seed(project):
    s.seed(project)
    path = project / PATHS[0]
    path.write_bytes(path.read_bytes().replace(b"birch", b"umber").replace(b"crates = 3", b"crates = 5")
                     .replace(b"price = 9", b"price = 11"))
    path = project / PATHS[1]
    path.write_bytes(path.read_bytes().replace(b"juniper", b"willow"))
    (project / EXTRA).write_bytes((
        "from harbor.policy import BreakwaterCost\nfrom harbor.dispatch import assign, total\n"
        "def invoice(station):\n"
        "    if station == 'lagoon':\n"
        '        return BreakwaterCost.base, "linden", total() + 8\n'
        "    return BreakwaterCost.base, assign(True), total()\n"
    ).encode())
    (project / "test_invoice.py").write_bytes((
        "import unittest\nfrom harbor.express import invoice\n"
        "class Charges(unittest.TestCase):\n"
        "    def test_usual(self):\n"
        "        self.assertEqual(invoice('port'), ('umber', 'willow', 55))\n"
        "    def test_lagoon(self):\n"
        "        self.assertEqual(invoice('lagoon'), ('umber', 'linden', 63))\n"
    ).encode())


def derive(lab, keys, check_station=False):
    values = json.loads(s.from_originals(lab))
    if check_station:
        body, = [x["content"] for x in lab.latest["messages"] if x["role"] == "tool"
                 and (x.get("content") or "").startswith("file=" + json.dumps(EXTRA))]
        lines = {int(i): x.strip() for i, x in re.findall(r"^ *(\d+) \| (.*)$", body, re.M)}
        match = re.fullmatch(r'return BreakwaterCost\.base, "([a-z]+)", total\(\) \+ (\d+)', lines[5])
        check(lines[4] == "if station == 'lagoon':" and match, "missing actual branch")
        values.update(weekend=match[1], total=values["total"] + int(match[2]))
    return json.dumps({k: values[k] for k in keys})


def measured(lab, ch, label, phase):
    row = lab.rows[label]
    return charge(row, ch[-1].attempts[-row["parent"]-row["child"]:], label, phase)


def charge(row, actual, label, phase):
    packets = row["surface"]
    calls = row["parent"] + row["child"]
    check(row["delivered"] and len(packets) == calls and not row["child"]
          and [a["input_bytes"] for a in actual] == [p["bytes"] for p in packets], "lost wire or delivery")
    return dict(name=label, phase=phase, requests=calls, tools=len(row["tools"]), reviews=row["reviews"],
                first_bytes=packets[0]["bytes"], bytes=sum(a["input_bytes"] for a in actual),
                tools_changed=sum(bool(a["wire_prefix"].get("tools_changed")) for a in actual[1:]),
                common_lower_bound=sum(a["wire_prefix"].get("prefix_bytes_lower_bound") or 0
                                       for a in actual[1:]))


def total(rows, phase=None):
    group = [q for q in rows if phase is None or q["phase"] == phase]
    return {k: sum(v[k] for v in group) for k in
            ["requests", "tools", "bytes", "first_bytes", "tools_changed", "common_lower_bound", "reviews"]}


async def routes(binary, helper, root, arm):
    lab = Cycle(binary, root, helper, seed)
    generalize = arm in ("shared", "challenge")
    all_rows = []
    scores = {}
    originals = set()
    with t.session.transport(root, LIMITS) as ch:
        def log(label, phase):
            all_rows.append(measured(lab, ch, label, phase))
        await s.publish(lab, ch)
        log("publish", "initial")
        author = await lab.ask(ch, "origin", [p.lookup, t.READS[0]], additional={1: [t.READS[1]]},
                               question=prompt("Find the assignment and compute the base invoice."),
                               answer=lambda: s.from_originals(lab, wrong=True))
        check(grade(author["answer"], NORMAL)["score"] == 2, "missing original correction")
        await operator(lab, ch, [report(author, 0, "needs_correction")], [True])
        log("origin", "initial")
        if arm != "no-method":
            await change(lab, ch, "author", method=proposal())
            log("author", "maintenance")

        async def reader(name, which, question, *, baseline=False, search=False):
            await lab.switch(ch)
            keys = FIELDS[which]
            station = name in ("unexpected", "recovery")
            challenge = name == "unexpected" and arm == "challenge"
            if not baseline:
                search = (arm == "separate" or name in ("unknown", "trace", "recovery")
                          or arm == "no-method" and station)
            fit = None
            if arm != "no-method":
                fit = {"trace": "trace_callers", "recovery": "verify"}.get(name, "apply")
            first, second = batch(fit)
            grep = ("search_grep", dict(pattern=NAME, literal=True))

            def start(notes):
                advice = notes.get("working_method", {})
                check(bool(advice) == (arm != "no-method"), "unexpected method " + name)
                if not baseline:
                    expected_offer = generalize and name != "recovery"
                    if arm == "challenge" and name == "recovery":
                        check(advice.get("reason") == "broader_evidence", "missed a wider source set")
                    check(bool(advice.get("across_cases")) == expected_offer, "wrong state after " + name)
                    if expected_offer:
                        check(advice["across_cases"]["unless"] == "caller_override", "lost exception")
                return grep if search else first

            def discover(_):
                latest = lab.latest
                messages = [m for m in latest["messages"] if m["role"] == "tool"]
                check(messages and all(v in messages[-1]["content"] for v in PATHS)
                      and "fs_read" in p.names(latest), "discovery did not actually locate the sources")
                return first

            def reconsider(_):
                tool, = [v["function"] for v in lab.latest["tools"] if v["function"]["name"] == "search_grep"]
                check("method_exception" in tool["parameters"]["properties"]
                      and "lagoon" not in "\n".join(m["content"] for m in lab.latest["messages"]
                                                     if m["role"] == "tool"), "missing reason to check beyond the guide")
                return "search_grep", dict(pattern=NAME, literal=True, method_exception="check_exception")

            def expanded(notes):
                discover(notes)
                return "fs_read", dict(path=EXTRA)

            steps = [start, discover] if search else [start]
            additional = {int(search): [second]}
            if challenge:
                steps += [reconsider, expanded]
            elif station and search:
                additional[1].append(("fs_read", dict(path=EXTRA)))
            if name == "recovery":
                steps.append(VERIFY)
            row = await lab.ask(ch, name, steps, additional=additional, question=prompt(question, keys),
                                registered_unit_check=name == "recovery",
                                answer=lambda: derive(lab, keys, station and (search or challenge)))
            isolated(lab, PRIVATE)
            target = SPECIAL if station else NORMAL
            score = grade(row["answer"], {k: target[k] for k in keys})["score"]
            check(score == (1 if arm == "shared" and name == "unexpected" else 2), "unexpected result " + name)
            if name == "recovery":
                event, = [e for e in t.events(root / name) if e["type"] == "tool_finished"
                          and e["output"]["tool_name"] == "verify.run"]
                check(event["output"]["metadata"]["runner_evidence"]["reported_counts"]["executed"] == 2
                      and event["facts"]["facts"]["process_outcome"]["exit_code"] == 0
                      and row["approvals"] == [["verify.run", True]], "missing approved evidence")
            else:
                check(not row["approvals"], "unexpected effect")
            sample = lab.sample(row)
            check(sample["searches"] == int(search or challenge), "acquisition count changed")
            expansion = sample.get("method_use", {}).get("expanded")
            check(bool(expansion) == challenge, "misattributed scope change")
            if challenge:
                check(expansion["exception"] == "check_exception" and
                      (expansion["inputs"], expansion["evidence"]) in originals,
                      "scope change lacks the original control identity")
            if not station or arm == "shared" and name == "unexpected":
                originals.add((sample["inputs"], sample["evidence"]))
            if not baseline:
                cue = signal(row)
                scores[name] = dict(question=sample["question"], fields=score, intended_fit=fit,
                                    related=cue.get("related", {}).get("stage"), checked_extra=station and (search or challenge),
                                    recorded_fit=sample.get("method_use", {}).get("fit"),
                                    expanded=bool(expansion), reason=cue.get("reason"))
            log(name, "controls" if baseline else "new")
            await operator(lab, ch, [report(row, 0, "worked" if score == 2 else "needs_correction")], [True])

        for i, (which, search) in enumerate([(0, True), (1, True), (0, False), (1, False)]):
            await reader(f"control-{i}", which, ["Check the regular desk.", "Check the regular price."][which],
                         baseline=True, search=search)
        if generalize:
            await back(lab, ch, author["task"])
            await control(lab, ch, "generalize", GENERALIZE, clause=CLAIM)
            log("generalize", "maintenance")
        for label, which, question in PROBES:
            await reader(label, which, question)
        check(len(originals) == 1 and len(all_rows) == len(lab.rows)
              and total(all_rows)["requests"] == len(ch[-1].attempts), "unmatched setup")
    return dict(turns=len(lab.rows), scores=scores, total=total(all_rows), evidence=list(originals.pop()),
                new=total(all_rows, "new"), maintenance=total(all_rows, "maintenance"), rows=all_rows)


async def cadence(binary, helper, root, arm):
    lab = Cycle(binary, root, helper, s.seed)
    delay = {"silent": None, "every": None, "after-two": 2, "after-four": 4}[arm]
    records = []
    prompted, actions, outcomes = [], [], []
    with t.session.transport(root, LIMITS) as ch:
        owner, _ = await pairs(lab, ch)
        # The initial sequence consumes its own budget. Recover each wire slice
        # by exact length and request size, before assigning it to this cohort.
        start = 0
        for label, row in lab.rows.items():
            end = start + row["parent"] + row["child"]
            span = ch[-1].attempts[start:end]
            records.append(charge(row, span, label, "author" if label == "save" else "setup"))
            start = end
        check(start == len(ch[-1].attempts), "unaccounted preparation")
        writes = 0
        for i in range(6):
            if i:
                tag = "task-" + str(i)
                row, _ = await decide(lab, ch, tag, "Compute the active desk assignments and charge for lot "
                                      + str(i+809) + ".", "apply", wrong=i == 5,
                                      feedback="needs_correction" if i == 5 else "worked")
                records.append(measured(lab, ch, tag, "new"))
                outcomes.append(grade(row["answer"], s.EXPECTED)["score"])
            await back(lab, ch, owner["task"])
            tag = "inspect-" + str(i)
            expected = i == 5 or delay is None or i % delay == 0
            urgent = i == 5
            def first(notes):
                cue = notes.get("method_attention")
                check(bool(cue) == expected, "premature or missing invitation")
                if cue:
                    check(cue["min_management_rounds"] == 2*(1+writes)
                          and cue["later_decisions_saved"] == min(i, 4),
                          "displayed cost or later benefit drift")
                    check((cue["reason"] == "shortcut_corrected") == urgent, "wrong review priority")
                return LIST if cue and arm != "silent" else None

            def second(notes):
                if not expected or arm == "silent":
                    return None
                tool, entry, candidate = offer(notes)
                request = dict(op="manage_learning", action=s.PAUSE if urgent else KEEP, candidate=candidate)
                check(entry.get(request["action"]), "no current action")
                if delay and not urgent:
                    check(delay in entry[KEEP]["review_after"], "reminder threshold absent")
                    request["review_after"] = delay
                return tool, request

            row = await lab.ask(ch, tag, [first, second],
                                question="Report any material lesson for this task. Review only when worthwhile.")
            records.append(measured(lab, ch, tag, "owner"))
            paid = int(expected and arm != "silent")
            changed = [e for e in t.events(root / tag) if e["type"] == "guide_learning_changed"]
            check(len(changed) == paid and len(row["tools"]) == paid*2 and not row["approvals"],
                  "unsolicited list, write or charge")
            if paid:
                check(changed[0]["action"] == (s.PAUSE if urgent else KEEP), "incorrect management action")
            writes += paid
            prompted.append(bool(row["surface"][0]["cards"].get("method_attention")))
            actions.append(paid)
        check(total(records)["requests"] == len(ch[-1].attempts) and outcomes == [3, 3, 3, 3, 2],
              "workload changed")
    return dict(turns=len(lab.rows), outcomes=outcomes, prompted=prompted, decisions=actions,
                total=total(records), readers=total(records, "new"), owner=total(records, "owner"),
                author=total(records, "author"), rows=records)


async def main(args):
    runs = {}
    args.output.mkdir(parents=True)
    for kind, arms, run in [("strategy", ARMS, routes), ("cadence", CYCLES, cadence)]:
        order = list(reversed(arms)) if args.reverse else arms
        for arm in order:
            runs[kind+"-"+arm] = await run(args.binary, args.helper, args.output / (kind+"-"+arm), arm)
    path = [runs["strategy-"+arm] for arm in ARMS]
    check(len({tuple(item["evidence"]) for item in path}) == 1, "mismatched controls")
    for label, _, _ in PROBES:
        check(len({item["scores"][label]["question"] for item in path}) == 1, "different questions")
    check(path[2]["scores"]["unexpected"]["fields"] < path[3]["scores"]["unexpected"]["fields"]
          and path[2]["scores"]["recovery"]["fields"] == 2, "negative case was removed")
    patterns = [runs["cadence-"+arm] for arm in CYCLES]
    check(len({item["readers"]["requests"] for item in patterns}) == 1
          and all(row["prompted"][-1] for row in patterns)
          and patterns[1]["owner"]["requests"] > patterns[2]["owner"]["requests"]
          > patterns[3]["owner"]["requests"] > patterns[0]["owner"]["requests"],
          "not a matched delayed-review comparison")
    stats = s.account(args.output, runs)
    check(sum(data["total"]["requests"] for data in runs.values()) == stats["requests"], "wire total changed")
    stats.update(binary=digest(args.binary), helper=digest(args.helper), order=list(runs))
    write_json(args.output / "COST.json", stats)
    print("Measured", {name: (v["total"]["requests"], v["total"]["bytes"]) for name, v in runs.items()})


if __name__ == "__main__":
    cli = argparse.ArgumentParser(description=__doc__)
    for key in ("binary", "helper", "output"):
        cli.add_argument("--" + key, type=Path, required=True)
    cli.add_argument("--reverse", action="store_true")
    asyncio.run(main(cli.parse_args()))
