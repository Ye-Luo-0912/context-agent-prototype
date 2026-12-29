"""Offline project sessions. Scripted relevance decisions, real Actor, tools and checkpoints."""
import argparse
import asyncio
import json
from pathlib import Path

import method_scope_loopback as s
from continuation_behavior_trial import check, digest, write_json
from decision_adoption_trial import grade
from guide_result_loopback import VERIFY
from method_scope_loopback import (
    Cycle, EXPECTED, KEYS, LIMITS, LIST, NAME, actions, back, card, change, from_originals,
    isolated, offer, operator, p, pace, prompt, report, signal, snapshot, t,
)

KEEP = "keep_method"
ATTENTION = "method_attention"
ALTERNATE = "BreakwaterRate"
QUESTIONS = [
    "Give the weekday choice, special assignment and bundle cost for a bill of lading.",
    "What would an ordinary shipment and a weekend shipment use? Include the price of three crates.",
    "For the manifest, compute the assignment on each day type and the actual charge.",
    "Prepare the invoice fields for both assignment branches and the full bundle price.",
    "Check the invoice routing results for both cases and compute the crate total.",
]


def purpose(*, alternate=False):
    rule = s.rule()
    primary = rule["cases"][0]
    primary["purpose"] = "behavior"
    if alternate:
        rule["cases"].append(dict(primary, alternate_focus=ALTERNATE))
    return rule


def schema(packet):
    return next((tool["function"]["parameters"]["properties"].get("method_fit")
                 for tool in packet.get("tools", []) if tool["function"]["name"] == "fs_read"), None)


def notice(row):
    return row["surface"][0]["cards"].get(ATTENTION)


async def create(lab, ch):
    await s.publish(lab, ch)
    author = await s.original(lab, ch)
    await change(lab, ch, "save", method=purpose())
    check(snapshot(lab, author)["method"]["claim"] == purpose(), "purpose not preserved")
    return author


def batch(fit, second=None):
    def marked(i, choice):
        tool, args = t.READS[i]
        return tool, (dict(args, method_fit=choice) if choice else dict(args))
    return marked(0, fit), marked(1, second)


async def decide(lab, ch, label, suffix, fit, *, search=False, duplicate=None, feedback=None,
                 wrong=False, after=None, **opts):
    await lab.switch(ch)
    first, second = batch(fit, duplicate)
    steps = [first]
    if search:
        steps.insert(0, ("search_grep", dict(pattern=NAME, literal=True)))
    additional = {len(steps)-1: [second]}
    if after:
        steps.append(after)
    row = await lab.ask(ch, label, steps, additional=additional, question=prompt(suffix),
                        answer=lambda: from_originals(lab, wrong=wrong), **opts)
    isolated(lab)
    item = signal(row)
    check(item.get("purpose") == "behavior" and item["decide_on_read"] == "method_fit"
          and not notice(row), f"no declared purpose or owner cue leaked at {label}")
    for packet in lab.packets[:1+int(search)]:
        check(schema(packet)["enum"] == ["apply", "different", "trace_callers",
                                        "check_exception", "verify", "unsure"], "unavailable decision")
    score = grade(row["answer"], EXPECTED)["score"]
    check(row["delivered"] and score == len(KEYS)-int(wrong) and not row["child"],
          "no complete original-based delivery")
    proof = lab.sample(row)
    use = proof["method_use"]
    check(use["purpose"] == "behavior" and use.get("fit") == (None if duplicate else fit)
          and proof["grounding"]["together"], f"unbound choice at {label}")
    if feedback:
        await operator(lab, ch, [report(row, 0, feedback)], [True])
    return row, proof


async def pairs(lab, ch):
    author = await create(lab, ch)
    controls = []
    for i, (q, search) in enumerate([(0, True), (1, True), (1, False), (0, False)]):
        row, proof = await decide(lab, ch, f"pair-{i}", QUESTIONS[q], "apply",
                                  search=search, feedback="worked")
        check(not signal(row).get("related") and "related" not in proof["method_use"],
              "premature generalization")
        controls.append(row)
    return author, controls


async def relevance(binary, helper, root):
    lab = Cycle(binary, root, helper, s.seed)
    with t.session.transport(root, LIMITS) as ch:
        author, _ = await pairs(lab, ch)
        history = []
        for i, (fit, suffix) in enumerate([
            ("different", "For a glossary identify the default, exceptional string and total amount."),
            ("unsure", "The word total may mean several things. Resolve it from the actual implementation."),
            (None, "Use your own judgment on this request."),
            ("apply", QUESTIONS[2]), ("apply", QUESTIONS[3]), ("apply", QUESTIONS[4]),
        ]):
            row, _ = await decide(lab, ch, f"later-{i}", suffix, fit, feedback="worked")
            related = signal(row)["related"]
            history.append([fit, related["stage"], related["worked"], pace(row).get("reason")])
        check([v[2] for v in history] == [0, 0, 0, 0, 1, 2]
              and [v[1] for v in history] == ["candidate"]*5+["supported"]
              and history[0][-1] == "different_purpose", "silent or declined choice credited")
        await back(lab, ch, author["task"])
        summary = await s.inspect(lab, ch, "summary")
        counts = summary["cases"][0]["decisions"]
        check(counts == dict(applied=7, different=1, callers=0, exception=0, verify=0,
                             unsure=1, silent=1, mixed=0) and summary["related"]["worked"] == 3
              and summary["observations"]["unused_since_use"] == 0, "reported choice changed")
    return dict(turns=len(lab.rows), offers=history, judgments=counts)


def test_project(project):
    s.seed(project)
    (project / "test_loading.py").write_bytes((
        "import unittest\nfrom harbor.dispatch import assign, total\n"
        "class Dispatch(unittest.TestCase):\n"
        "    def test_exception(self):\n"
        "        self.assertEqual((assign(False), assign(True), total()), ('birch','juniper',27))\n"
    ).encode())


async def challenges(binary, helper, root):
    lab = Cycle(binary, root, helper, test_project)
    with t.session.transport(root, LIMITS) as ch:
        author, _ = await pairs(lab, ch)
        for i in range(2):
            await decide(lab, ch, f"positive-{i}", QUESTIONS[i+2], "apply", feedback="worked")

        def trace(notes):
            effort = notes["evidence_pace"]["effort"]
            check(effort["reason"] == "caller_requested" and effort["choice"] == "inspect_uses"
                  and effort["tool"] in p.names(lab.latest)
                  and effort["arguments"] == dict(pattern=NAME, literal=True), "no direct challenge")
            return effort["tool"], effort["arguments"]

        rows = []
        for label, text, fit, reason, opts in [
            ("caller", "Trace all actual callers before reporting the three values.", "trace_callers",
             "caller_requested", dict(after=trace, child=True)),
            ("exception", "Check the exception branch and identify which assignment wins the weekend.",
             "check_exception", "exception_requested", {}),
            ("verification", "Run the registered python.unittest suite to verify the special branch.",
             "verify", "verification_requested", dict(after=VERIFY, registered_unit_check=True)),
        ]:
            row, proof = await decide(lab, ch, label, text, fit, feedback="worked", **opts)
            check(signal(row)["related"]["stage"] == "supported" and pace(row)["reason"] == reason,
                  f"old recommendation overrode {label}")
            if label == "caller":
                check(proof["searches"] == 1 and any(t["traced"] for t in proof["grounding"]["terms"]),
                      "caller check missing from actual evidence")
            if label == "verification":
                check(row["approvals"] == [["verify.run", True]] and proof["check"]["passed"]
                      and row["tools"][-1] == ["verify.run", True], "no fresh approval or check")
                event, = [e for e in t.events(root / label) if e["type"] == "tool_finished"
                          and e["output"]["tool_name"] == "verify.run"]
                check(event["output"]["metadata"]["runner_evidence"]["reported_counts"]["executed"] == 1
                      and event["facts"]["facts"]["process_outcome"]["exit_code"] == 0, "unverified exception")
            rows.append(dict(asked=fit, reason=reason, actual=row["tools"]))
        await back(lab, ch, author["task"])
        summary = await s.inspect(lab, ch, "summary")
        decisions = summary["cases"][0]["decisions"]
        check(decisions["callers"] == decisions["exception"] == decisions["verify"] == 1
              and summary["related"]["worked"] == 2 and summary["related"]["searched"] == 0,
              "dissent credited as a cheaper route")
    return dict(turns=len(lab.rows), actions=rows, judgments=decisions)


async def omissions(binary, helper, root):
    lab = Cycle(binary, root, helper, s.seed)
    with t.session.transport(root, LIMITS) as ch:
        author = await create(lab, ch)
        for i, (a, b) in enumerate([("apply", "different"), ("apply", "apply"), (None, None)]):
            row, proof = await decide(lab, ch, f"omit-{i}", QUESTIONS[i], a, duplicate=b, feedback="worked")
            check(not proof["method_use"].get("fit") and signal(row)["state"] == "proposed",
                  "ambiguous annotation became an adoption")
        await back(lab, ch, author["task"])
        summary = await s.inspect(lab, ch, "summary")
        findings = summary["cases"][0]
        check(findings["decisions"]["silent"] == 3 and findings["observed"] == 0
              and "keep_method" not in summary and not notice(lab.rows["summary"]), "silence aged a method")
    return dict(turns=len(lab.rows), silent=3)


def with_alias(project):
    s.seed(project)
    with (project / t.PATHS[0]).open("ab") as f:
        f.write(b"\nBreakwaterRate = BreakwaterCost\n")
    with (project / t.PATHS[1]).open("ab") as f:
        f.write(b"\nfrom harbor.policy import BreakwaterRate\n\ndef estimate():\n    return BreakwaterRate.price * BreakwaterRate.crates\n")


async def alternate(binary, helper, root):
    lab = Cycle(binary, root, helper, with_alias)
    with t.session.transport(root, LIMITS) as ch:
        await s.publish(lab, ch)
        row = await lab.ask(ch, "origin", [p.lookup, t.READS[0]], additional={1: [t.READS[1]]},
                            question=prompt("Check these values. Compare the second name " + json.dumps(ALTERNATE) + "."),
                            answer=lambda: from_originals(lab, wrong=True))
        check(len(lab.sample(row)["grounding"]["terms"]) == len(KEYS)+2, "ungrounded alternate")
        await operator(lab, ch, [report(row, 0, "needs_correction")], [True])
        invalid = purpose(alternate=True)
        invalid["cases"][-1]["alternate_focus"] = "ImaginedRate"
        await change(lab, ch, "invented", method=invalid, accepted=False)
        await change(lab, ch, "link", method=purpose(alternate=True))
        for i, (q, search) in enumerate([(0, True), (1, True), (1, False), (0, False)]):
            await decide(lab, ch, f"pair-{i}", QUESTIONS[q], "apply", search=search, feedback="worked")
        await lab.switch(ch)
        first, second = batch("apply")
        trial = await lab.ask(ch, "alias", [first], additional={0: [second]},
                              question=prompt(QUESTIONS[2]).replace(NAME, ALTERNATE),
                              answer=lambda: from_originals(lab))
        isolated(lab)
        use = lab.sample(trial)["method_use"]
        check(p.lead(trial)["via"] == "alternate_focus"
              and signal(trial)["focus"] == ALTERNATE and use["fit"] == "apply"
              and "related" not in use and json.loads(trial["answer"]) == EXPECTED,
              "alias inherited primary credit or lost its own exposure")
        for name, text in [
            ("unquoted", prompt(QUESTIONS[3]).replace(chr(96), "")),
            ("absent", prompt(QUESTIONS[3]).replace(NAME, "HarborQuote")),
            ("drift", prompt(QUESTIONS[4]).replace(NAME, ALTERNATE)),
        ]:
            if name == "drift":
                with (lab.project / t.PATHS[0]).open("ab") as f:
                    f.write(b"\n# new revision\n")
            await lab.switch(ch)
            other = await lab.ask(ch, name, [], question=text)
            check(not signal(other) and not schema(lab.packets[0]), "unsupported comparison " + name)
    return dict(turns=len(lab.rows), separately_grounded=True, unquoted=False, unlisted=False, drift=False)


def check_attention(lab, row, reason):
    cue = notice(row)
    check(cue and cue["tool"] in p.names(lab.packets[0]) and cue["op"] == "list"
          and cue["reason"] == reason and cue["tool_rounds_at_most"] >= 4,
          f"missing or stale attention {reason}")
    notes = [m for q in lab.packets for m in q["messages"] if m.get("name") == ATTENTION]
    check(len(notes) == 1 and notes[0]["role"] == "user" and len(notes[0]["content"].encode()) <= 512,
          "unbounded review pressure")


async def reflection(binary, helper, root):
    lab = Cycle(binary, root, helper, s.seed)
    with t.session.transport(root, LIMITS) as ch:
        author, controls = await pairs(lab, ch)
        await back(lab, ch, author["task"])
        first = await lab.ask(ch, "without-keyword", [], question="Summarize the current state. No changes.")
        check_attention(lab, first, "repeated_support")
        check(first["delivered"] and not first["tools"] and not first["approvals"],
              "the invitation caused a tool call")
        saved = snapshot(lab, author)["method"]
        stale = await change(lab, ch, "first-keep", KEEP)
        check_attention(lab, lab.rows["first-keep"], "repeated_support")
        check(stale[KEEP]["reason"] == "repeated_support" and stale[KEEP]["case_index"] == 0,
              "decision unbound to concern")
        kept = snapshot(lab, author)["method"]
        check(kept["reviewed"]["revision"] == 1 and dict(saved, reviewed=kept["reviewed"]) == kept,
              "keep changed a claim or a grade")
        check(not notice(lab.rows["first-keep"])["reason"] == "counterexample", "invented problem")
        entry = await s.inspect(lab, ch, "quiet")
        check(not notice(lab.rows["quiet"]) and KEEP not in entry and entry["related"]["pairs"] == 2,
              "unchanged outcomes asked twice")
        await change(lab, ch, "nothing-to-keep", KEEP, accepted=False)

        # Same number of positive reports, but a withdrawal and a new revision.
        await back(lab, ch, controls[0]["task"])
        for rev, result in [(1, "withdrawn"), (2, "worked")]:
            await operator(lab, ch, [report(controls[0], rev, result)], [True])
        await back(lab, ch, author["task"])
        await change(lab, ch, "stale-keep", KEEP, old=stale["token"], accepted=False)
        check_attention(lab, lab.rows["stale-keep"], "repeated_support")
        check(snapshot(lab, author)["method"] == kept, "replayed review")
        await change(lab, ch, "renew", KEEP)
        renew = snapshot(lab, author)["method"]["reviewed"]
        check(renew["revision"] == 2 and renew["basis"] != kept["reviewed"]["basis"]
              and renew["replaces"] == kept["reviewed"]["id"], "review epoch not replaced")
        bad, info = await decide(lab, ch, "adverse", QUESTIONS[2], "apply", wrong=True,
                                 feedback="needs_correction")
        check(info["method_use"]["related"]["stage"] == "candidate", "missing actual challenge")
        await back(lab, ch, author["task"])
        review = await change(lab, ch, "keep-caution", KEEP)
        check_attention(lab, lab.rows["keep-caution"], "shortcut_corrected")
        check(review["related"]["corrected"] == 1 and review["review"] == "related_corrected",
              "incorrect answer not retained")
        recent = await s.inspect(lab, ch, "same-counterexample")
        check(not notice(lab.rows["same-counterexample"]) and KEEP not in recent
              and recent["review"] == "related_corrected", "keeping waived a correction")
        halted, _ = await decide(lab, ch, "blocked", QUESTIONS[3], "apply", search=True)
        check(not signal(halted).get("related") and signal(halted)["reason"] == "related_corrected",
              "keeping restored an unsafe shortcut")
        for label in ["first-keep", "renew", "keep-caution"]:
            event, = [e for e in t.events(root / label) if e["type"] == "guide_learning_changed"]
            receipt = json.loads(t.note_output(root / label)[-1]["model_content"])["method_review"]
            check(event["method_review"]["revision"] == receipt["revision"]
                  and receipt["kept"] and not receipt["method_changed"] and not receipt["other_tasks_changed"]
                  and not receipt["operator_feedback_changed"], "missing durable acknowledgment")
    return dict(turns=len(lab.rows), kept=3, stale_refusals=2, restored_caution=True, regraded=True)


async def revision(binary, helper, root):
    lab = Cycle(binary, root, helper, s.seed)
    with t.session.transport(root, LIMITS) as ch:
        author = await create(lab, ch)
        for number, fit in enumerate(["different", "check_exception"]):
            await decide(lab, ch, f"exceptions-{number}", "Look for the exceptional situation " + str(number),
                         fit, feedback="worked")
        await back(lab, ch, author["task"])
        earlier = snapshot(lab, author)["method"]
        # No state change when the project differs between listing and editing.
        def drift():
            path = lab.project / t.PATHS[0]
            body = path.read_bytes()
            path.write_bytes(body + b"# updated locally\n")
            return lambda: path.write_bytes(body)

        await change(lab, ch, "stale-version", KEEP, drift=drift, accepted=False)
        check_attention(lab, lab.rows["stale-version"], "different_goals")
        check(snapshot(lab, author)["method"] == earlier, "stale version was acknowledged")
        new = purpose()
        new.update(principle="Distinguish exceptional assignments from the standard tariff.",
                   counterexample="A request for declarations can stop at the constants.")
        new["cases"][0]["purpose"] = "exception"
        item = await change(lab, ch, "revise", method=new)
        check_attention(lab, lab.rows["revise"], "different_goals")
        decisions = item["cases"][0]["decisions"]
        check(decisions["different"] == decisions["exception"] == 1, "inconsistent reasons")
        updated = snapshot(lab, author)["method"]
        check(updated["bindings"][0]["born"] != earlier["bindings"][0]["born"]
              and updated["bindings"][1] == earlier["bindings"][1], "wrong history changed")
        await lab.switch(ch)
        first, second = batch("apply")
        row = await lab.ask(ch, "confirm", [first], additional={0: [second]},
                            question=prompt("Examine the override only where it changes an assignment."),
                            answer=lambda: from_originals(lab))
        check(signal(row)["purpose"] == "exception" and signal(row)["observations"]["observed"] == 0
              and lab.sample(row)["method_use"]["fit"] == "apply", "revision did not take effect")
        isolated(lab, [new["principle"], new["counterexample"]])
    return dict(turns=len(lab.rows), changed_one_case=True, unchanged_sibling=True, refused_drift=True)


async def budget(binary, helper, root):
    lab = Cycle(binary, root, helper, s.seed)
    with t.session.transport(root, dict(LIMITS, max_requests=28)) as ch:
        author, _ = await pairs(lab, ch)
        check(len(ch[-1].attempts) == 26, "unexpected preparation calls")
        await back(lab, ch, author["task"])
        row = await lab.ask(ch, "tight", [], question="Report status without changing anything.")
        check(row["delivered"] and not row["tools"] and not notice(row), "unfunded review")
    return dict(turns=len(lab.rows), available=2, used=row["parent"], no_maintenance=True)


async def reconsider(binary, helper, root):
    lab = Cycle(binary, root, helper, s.seed)
    with t.session.transport(root, LIMITS) as ch:
        author, _ = await pairs(lab, ch)
        for i in range(2):
            await decide(lab, ch, f"accepted-{i}", QUESTIONS[i+2], "apply", feedback="worked")

        def inspect_again(notes):
            effort = notes["evidence_pace"]["effort"]
            check(effort["choice"] == "answer_if_supported", "no opportunity to question a supported method")
            tool, = [v["function"] for v in lab.latest["tools"] if v["function"]["name"] == "search_grep"]
            check(tool["parameters"]["properties"]["method_exception"]["enum"]
                  == ["trace_callers", "check_exception"], "missing reading-time challenge")
            return "search_grep", dict(pattern=NAME, literal=True, method_exception="check_exception")

        row, sample = await decide(lab, ch, "reconsider", "Confirm the live assignments for depot eighty.",
                                   "apply", after=inspect_again, child=True, feedback="worked")
        check("method_exception" not in json.dumps(lab.packets[0]["tools"])
              and sample["method_use"]["after_read"] == "check_exception" and sample["searches"] == 1
              and sample["method_use"]["related"]["stage"] == "supported"
              and any(t["traced"] for t in sample["grounding"]["terms"]), "late challenge not grounded")
        await back(lab, ch, author["task"])
        result = await s.inspect(lab, ch, "recount")
        stats = result["related"]
        counts = result["cases"][0]["decisions"]
        check(stats["worked"] == 2 and stats["searched"] == 0 and counts["applied"] == 6
              and counts["changed_after_read"] == counts["exception"] == 1, "credit after changing course")
    return dict(turns=len(lab.rows), old_suggestion=pace(row)["choice"], decision="check_exception",
                actual=row["tools"], counts=counts)


async def upgrade(binary, helper, original, root):
    lab = Cycle(original, root, helper, s.seed)
    with t.session.transport(root, LIMITS) as ch:
        owner = await s.setup(lab, ch)
        await s.read(lab, ch, "old-control", QUESTIONS[0], search=True, feedback="worked")
        await back(lab, ch, owner["task"])
        lab.binary = binary
        old = await s.inspect(lab, ch, "old-method")
        check("purpose" not in old["private_claim"]["cases"][0]
              and old["observations"]["observed"] == 1, "old attribution lost")
        await change(lab, ch, "declare", method=purpose())
        try:
            await t.session.inspect(original, lab.project, lab.profile, "--session=cycle", "--review", "--jsonl")
        except RuntimeError as exc:
            check("purpose" in str(exc), "unrelated compatibility failure")
        else:
            raise RuntimeError("older client silently ignored a purpose")
        row, _ = await decide(lab, ch, "new-reader", QUESTIONS[0], "apply", feedback="worked")
        check(signal(row)["observations"]["observed"] == 0 and not signal(row).get("related"),
              "older method result credited without an explicit judgment")
    return dict(turns=len(lab.rows), read_previous=True, older_reader_refused=True, no_backfill=True)


async def conflicts(binary, helper, root):
    lab = Cycle(binary, root, helper, s.seed)
    with t.session.transport(root, LIMITS) as ch:
        owner = await create(lab, ch)
        initial = snapshot(lab, owner)["method"]
        await lab.switch(ch)
        other = await s.original(lab, ch, "second-correction")
        claim = purpose()
        claim["cases"][0]["purpose"] = "exception"
        await change(lab, ch, "narrower", method=claim)
        denied = await change(lab, ch, "not-a-duplicate", s.MERGE, accepted=False)
        check_attention(lab, lab.rows["not-a-duplicate"], "competing_checks")
        check(denied["peers"] == dict(equivalent=0, different=1) and s.MERGE not in denied,
              "different purposes on the same fields were merged")
        disputed, receipt = await s.read(lab, ch, "abstain", QUESTIONS[0])
        check(signal(disputed)["state"] == "different_priorities" and "method_use" not in receipt
              and not schema(lab.packets[0]), "reader received one side of the dispute")
        await back(lab, ch, other["task"])
        await change(lab, ch, "agree", method=purpose())
        result = await change(lab, ch, "merge", s.MERGE)
        check_attention(lab, lab.rows["merge"], "duplicate")
        check(result["peers"] == dict(equivalent=1, different=0)
              and snapshot(lab, owner)["method"] == initial, "duplicate changed the source owner")
        accepted, _ = await decide(lab, ch, "sole-owner", QUESTIONS[1], "apply", search=True)
        check(signal(accepted)["sources"] == 1, "merged method still contributed")
        await back(lab, ch, owner["task"])
        await change(lab, ch, "retire", s.RETIRE)
        retired, _ = await s.read(lab, ch, "quiet", QUESTIONS[3])
        check(not signal(retired) and not schema(lab.packets[0]), "retirement revived the duplicate")
    return dict(turns=len(lab.rows), blocked_merge=True, refused_to_pick=True,
                duplicate_parked=True, inactive_after_retirement=True)


async def opening_budget(binary, helper, root):
    runs = {}
    turns = 0
    for label, remaining, child in [
        ("parent-tight", 2, False), ("parent", 6, False), ("research", 6, True),
    ]:
        lab = Cycle(binary, root / label, helper, s.seed)
        with t.session.transport(lab.root, dict(LIMITS, max_requests=12+remaining)) as ch:
            await create(lab, ch)
            check(len(ch[-1].attempts) == 12, "different setup budget")
            await lab.switch(ch)
            first, second = batch("apply" if remaining > 2 else None)
            row = await lab.ask(ch, "opening", [first], additional={0: [second]}, child=child,
                                question=prompt(QUESTIONS[0]), answer=lambda: from_originals(lab))
            menu = bool(schema(lab.packets[0]))
            item = signal(row)
            sample = lab.sample(row)
            check(row["delivered"] and not row["child"] and json.loads(row["answer"]) == EXPECTED,
                  "opening consumed the reply")
            if remaining == 2:
                check(not menu and item.get("limited") and "method_use" not in sample,
                      "insufficient budget for a purpose-dependent check")
            else:
                check(menu and item["purpose"] == "behavior" and item["budget_basis"] == "provider"
                      and sample["method_use"]["fit"] == "apply", "opening missed the settled budget")
            runs[label] = dict(available=remaining, menu=menu, calls=row["parent"])
            turns += len(lab.rows)
    return dict(turns=turns, profiles=runs)


TESTS = [relevance, challenges, omissions, alternate, reflection, revision, budget, reconsider,
         conflicts, opening_budget]


async def main(args):
    args.output.mkdir(parents=True)
    cases = {}
    for test in TESTS:
        cases[test.__name__] = await test(args.binary, args.helper, args.output / test.__name__)
    cases["upgrade"] = await upgrade(args.binary, args.helper, args.base, args.output / "upgrade")
    summary = s.account(args.output, cases, extra=2)
    summary.update(binary=digest(args.binary), helper=digest(args.helper), base=digest(args.base))
    write_json(args.output / "CONTROL.json", summary)
    print("Verified", summary["turns"], "native turns and", summary["requests"], "local requests")


if __name__ == "__main__":
    cli = argparse.ArgumentParser(description=__doc__)
    for field in ("binary", "helper", "base", "output"):
        cli.add_argument("--" + field, type=Path, required=True)
    asyncio.run(main(cli.parse_args()))
