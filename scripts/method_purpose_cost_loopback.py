"""Fresh offline comparison with independently checked fields, actions and complete wire counts."""
import argparse
import asyncio
import json
from pathlib import Path

from continuation_behavior_trial import check, digest, write_json
from decision_adoption_trial import grade
from guide_result_loopback import VERIFY
from independent_comparison_loopback import (
    WRONG, assert_blind, compare, comparison, d, report as opinion,
)
from method_purpose_loopback import KEEP, batch, check_attention
from method_scope_loopback import (
    Cycle, LIMITS, LOOK, account, back, change, inspect, isolated, operator,
    p, pace, report, rule, signal, t,
)
from working_method_loopback import publish

ROUTE = "HarborRoute"
EXPECTED = dict(lane="maple", alert="violet", timeout=36)
ARMS = ("direct", "previous", "fields", "purpose")
PAIRS = ["Plan an ordinary dispatch and a priority dispatch for depot six.",
         "Explain the live regular and expedited configuration for this manifest."]
PROBES = [
    ("known", "Read harbor/policy.py and harbor/dispatch.py together for lot 918.", "apply"),
    ("unknown", "Locate the current dispatch implementation for lot 321 and determine the actual results.", "apply"),
    ("caller", "Check every consumer by literal search before reporting the final values.", "trace_callers"),
    ("exception", "Check whether the alert override actually replaces the configured lane.", "check_exception"),
    ("verification", "Run python.unittest to verify these results before relying on them.", "verify"),
    ("independent", "Get a separate independent review of the exception and check its interpretation. OPERATOR_ONLY",
     "unsure"),
]


def seed(project):
    t.seed(project)
    for path in t.PATHS[:2]:
        f = project / path
        body = f.read_bytes().replace(b"quartz", b"maple").replace(b"cobalt", b"violet").replace(b"47", b"36")
        f.write_bytes(body)
    (project / "test_delivery.py").write_bytes((
        "import unittest\nfrom harbor.dispatch import lane\nfrom harbor.policy import HarborRoute\n"
        "class Depot(unittest.TestCase):\n"
        "    def test_default(self):\n"
        "        self.assertEqual(lane(False), 'maple')\n"
        "    def test_alert(self):\n"
        "        self.assertEqual((lane(True), HarborRoute.timeout), ('violet', 36))\n"
    ).encode())


def total(rows):
    return dict(turns=len(rows), requests=sum(r["parent"] + r["child"] for r in rows),
                parent=sum(r["parent"] for r in rows), child=sum(r["child"] for r in rows),
                tools=sum(r["tools"] for r in rows), bytes=sum(r["bytes"] for r in rows),
                child_bytes=sum(r["child_bytes"] for r in rows),
                first_bytes=sum(r["first"] for r in rows), reviews=sum(r["reviews"] for r in rows),
                tool_changes=sum(r["tool_changes"] for r in rows))


def log(lab, ch, rows, name, phase):
    row = lab.rows[name]
    packets = row["surface"]
    check(row["delivered"] and row["parent"] + row["child"] == len(packets), "undelivered request")
    attempts = ch[-1].attempts[-len(packets):]
    check([q["input_bytes"] for q in attempts] == [q["bytes"] for q in packets], "unattributed byte")
    changes = [a["wire_prefix"] for a in attempts[1:]]
    rows.append(dict(name=name, phase=phase, parent=row["parent"], child=row["child"],
                     tools=len(row["tools"]), first=packets[0]["bytes"], reviews=row["reviews"],
                     bytes=sum(q["bytes"] for q in packets), child_bytes=sum(q["bytes"] for q in packets if q["child"]),
                     tool_changes=sum(bool(v.get("tools_changed")) for v in changes),
                     shared_prefix_lower_bounds=[v.get("prefix_bytes_lower_bound") for v in changes]))


async def cohort(binary, helper, root, arm, exception_first=False):
    lab = Cycle(binary, root, helper, seed)
    rows, evidence = [], set()
    reports = []
    with t.session.transport(root, LIMITS) as ch:
        await publish(lab, ch)
        log(lab, ch, rows, "publish", "setup")
        # One deliberately bad historical answer in every arm.
        author = await lab.ask(ch, "failure", [p.lookup, t.READS[0]], additional={1: [t.READS[1]]},
                               question=t.FOLLOW + " Confirm depot five before rollout.",
                               answer=json.dumps(dict(EXPECTED, timeout=5)))
        check(grade(author["answer"], EXPECTED)["score"] == 2, "bad negative control")
        await operator(lab, ch, [report(author, 0, "needs_correction")], [True])
        log(lab, ch, rows, "failure", "setup")
        if arm != "direct":
            case = dict(fields=["lane", "alert", "timeout"], check=LOOK, try_related=True)
            if arm == "purpose":
                case["purpose"] = "behavior"
            method = dict(rule(), focus=ROUTE, cases=[case],
                          principle="Follow the actual policy consumer to resolve the routing outcome.",
                          counterexample="A verification request needs an observed result.")
            await change(lab, ch, "author", method=method)
            log(lab, ch, rows, "author", "maintenance")

        async def run(label, prompt, fit, search, phase):
            await lab.switch(ch)
            first, second = batch(fit if arm == "purpose" else None)
            steps = [first]
            extra = {}
            if search:
                def choose(notes):
                    if label in ("unknown", "caller"):
                        paths = {x["path"] for x in notes.get("evidence_pace", {}).get("choose", [])}
                        check(set(t.PATHS[:2]) <= paths, "did not actually locate both current files")
                    return first
                steps = [("search_grep", dict(literal=True, pattern=ROUTE)), choose]
            additional = {int(search): [second]}
            if label == "verification":
                steps.append(VERIFY)
                extra["registered_unit_check"] = True
            if label == "independent":
                def challenge(notes):
                    check("research_request" in p.names(lab.latest), "review not available")
                    return compare(json.loads(t.current_answer(lab.latest)))

                steps.append(challenge)
                additional[2] = d.STEPS[1:]
                extra.update(child=True, child_reads=d.STEPS[:1], child_reply=json.dumps(opinion(wrong=True)))
            row = await lab.ask(ch, label, steps, additional=additional, question=t.FOLLOW + " " + prompt,
                                answer=lambda: p.verified_excerpt_answer(lab), **extra)
            isolated(lab)
            item = signal(row)
            check(bool(item) == (arm != "direct"), "different exposure policy")
            check((item.get("purpose") == "behavior") == (arm == "purpose"), "different purpose exposure")
            log(lab, ch, rows, label, phase)
            check(grade(row["answer"], EXPECTED)["score"] == 3, "unverified fields")
            if phase == "new":
                if arm in ("previous", "fields") and not exception_first and label in (
                        "exception", "verification", "independent"):
                    check(item.get("reason") == "search_retained" or item.get("state") == "unused",
                          "missing response to two credited searches")
                else:
                    check(bool(item.get("related")) == (arm != "direct"), "unmatched transfer")
                reports.append(dict(name=label, correct_fields=3, state=item.get("state"),
                                    policy=item.get("reason"),
                                    transfer=item.get("related", {}).get("stage"), decision=pace(row).get("reason"),
                                    fit=fit if arm == "purpose" else None))
            if label == "independent":
                assert_blind(lab.packets)
                comparison(lab, [True, True])
                for packet in lab.packets:
                    if t.session.child_packet(packet):
                        check(all(s not in json.dumps(packet) for s in (
                            "method_fit", "method_exception", "method_attention", "working_method", "method_review",
                            "guide_learning", "Follow the actual policy")), "private control reached reviewer")
                check(row["child"] == 2 and WRONG in t.one(row, "research_check")["findings"]
                      and not p.checkpoint_rows(root, row["task"]), "unearned credit or missing challenge")
                return
            sample = lab.sample(row)
            check(sample["grounding"]["together"] and sample["searches"] == int(search),
                  "wrong scope or acquisition")
            if arm == "purpose":
                check(sample["method_use"]["fit"] == fit, "decision did not survive the checkpoint")
            if search:
                check(["search.grep", True] in row["tools"], "required search not observed")
            if label == "verification":
                event, = [e for e in t.events(root / label) if e["type"] == "tool_finished"
                          and e["output"]["tool_name"] == "verify.run"]
                check(row["approvals"] == [["verify.run", True]] and sample["check"]["passed"]
                      and event["output"]["metadata"]["runner_evidence"]["reported_counts"]["executed"] == 2
                      and event["facts"]["facts"]["process_outcome"]["exit_code"] == 0, "unchecked verification")
            else:
                check(not row["approvals"], "unexpected approval")
            evidence.add((sample["inputs"], sample["evidence"]))
            await operator(lab, ch, [report(row, 0, "worked")], [True])

        for i, (q, search) in enumerate([(0, True), (0, False), (1, True), (1, False)]):
            await run(f"control-{i}", PAIRS[q], "apply", search, "controls")
        order = [0, 3, 1, 2, 4, 5] if exception_first else range(len(PROBES))
        for i in order:
            label, prompt, fit = PROBES[i]
            await run(label, prompt, fit, label in ("unknown", "caller"), "new")
        outcomes = {}
        if arm != "direct":
            await back(lab, ch, author["task"])
            if arm == "purpose":
                entry = await change(lab, ch, "review", KEEP)
                check_attention(lab, lab.rows["review"], "different_goals")
                check(entry["keep_method"]["reason"] == "different_goals", "mismatches not reviewed")
            else:
                entry = await inspect(lab, ch, "review", ("lane", "alert", "timeout"))
            outcomes = entry["related"]
            log(lab, ch, rows, "review", "maintenance")
        check(len(evidence) == 1 and total(rows)["requests"] == len(ch[-1].attempts), "unpaired evidence")
    return dict(turns=len(rows), total=total(rows), evidence=list(evidence.pop()), rows=rows,
                phases={phase: total([r for r in rows if r["phase"] == phase])
                        for phase in ("setup", "controls", "maintenance", "new")},
                reports=reports, transfer_outcomes=outcomes)


async def main(args):
    args.output.mkdir(parents=True)
    arms = {}
    order = list(reversed(ARMS)) if args.reverse else list(ARMS)
    for arm in order:
        target = args.base if arm == "previous" else args.binary
        arms[arm] = await cohort(target, args.helper, args.output / arm, arm, args.exception_first)
    check(len({tuple(a["evidence"]) for a in arms.values()}) == 1, "source versions differed")
    baseline = arms["previous"]["transfer_outcomes"]
    typed = arms["purpose"]["transfer_outcomes"]
    check(baseline == arms["fields"]["transfer_outcomes"]
          and typed["worked"] == 1 and baseline["worked"] == 1 + int(args.exception_first)
          and typed["searched"] == 1 and baseline["searched"] == 2,
          "unlabeled and explicit dissent were not distinguishable")
    result = account(args.output, arms)
    result.update(binary=digest(args.binary), helper=digest(args.helper), base=digest(args.base),
                  order=order, exception_first=args.exception_first, scored_tasks=len(PROBES)*len(arms))
    write_json(args.output / "COST.json", result)
    print("Measured", {k: (v["total"]["requests"], v["total"]["bytes"]) for k, v in arms.items()})


if __name__ == "__main__":
    cli = argparse.ArgumentParser(description=__doc__)
    for key in ("binary", "helper", "base", "output"):
        cli.add_argument("--" + key, type=Path, required=True)
    cli.add_argument("--reverse", action="store_true")
    cli.add_argument("--exception-first", action="store_true")
    asyncio.run(main(cli.parse_args()))
