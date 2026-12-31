"""Cross-publication review comparisons in a native, restored local session.

Answers come from numbered originals or validated review excerpts. The
responder, mistakes and choices are scripted. Only the separate idle
operator channel can score a delivery. No live inference or budget replay.
"""
import argparse
import asyncio
import hashlib
import json
import re
import uuid
from pathlib import Path

import case_decisions_loopback as cases
import effort_loopback as effort
import independent_comparison_loopback as child
from continuation_behavior_trial import check, digest, write_json
from decision_adoption_trial import grade
from method_scope_loopback import (
    Cycle, LIMITS, LIST, LOOK, actions, back, isolated, offer, operator,
    p, pace, report, signal, snapshot, t,
)

DISTILL = "distill_review_rule"
WITHDRAW = "withdraw_review_rule"
PRIVATE = ("PRIVATE_RULE_2458", "PRIVATE_EXCEPTION_7816")
GUARD = dict(principle="Separate defaults from actual dispatch. " + PRIVATE[0],
             counterexample="A different caller may override this. " + PRIVATE[1], unless="caller_override")
PARTS = ("marina", "parcel", "hangar")
EXPECTED = [
    dict(lane="silver", alert="red", timeout=17),
    dict(lane="peach", alert="blue", timeout=22),
    dict(lane="green", alert="amber", timeout=59),
]


def subject(i):
    return ["MarinaDefaults", "ParcelIndex", "HangarLocator"][i]


def paths(i):
    modules = [("berth", "sailing"), ("tariff", "mailer"), ("runway", "launcher")]
    return [f"{PARTS[i]}/{s}.py" for s in modules[i]]


def prompt(i, source=False):
    if source:
        return f"Trace `{subject(i)}` in {PARTS[i]}."
    return t.FOLLOW.replace("HarborRoute", subject(i)).replace("harbor", PARTS[i])


def seed(project):
    for i, part in enumerate(PARTS):
        (project / part).mkdir(parents=True)
        for old, new in zip(t.PATHS[:2], paths(i), strict=True):
            module = Path(paths(i)[0]).stem
            source = t.FILES[old].replace("HarborRoute", subject(i)).replace("harbor.policy", f"{part}.{module}")
            for key, field in (("quartz", "lane"), ("cobalt", "alert"), ("47", "timeout")):
                source = source.replace(key, str(EXPECTED[i][field]))
            (project / new).write_bytes(source.encode())


def read(i, page, **extra):
    return "fs_read", dict(path=paths(i)[page], **extra)


def originals(lab, i, wrong):
    lines = {}
    for msg in lab.latest["messages"]:
        body = msg.get("content") or ""
        if msg["role"] == "tool" and body.startswith("file="):
            path = json.JSONDecoder().raw_decode(body[5:])[0]
            for n, line in re.findall(r"^ *([0-9]+) \| (.*)$", body, re.M):
                lines[path, int(n)] = line.strip()
        if msg.get("name") == "research_check":
            for path, a, b, state, _, excerpt in json.loads(body)["targets"]:
                if state == "read" and excerpt:
                    check(len(excerpt.splitlines()) == b-a+1, "partial quote")
                    for n, line in enumerate(excerpt.splitlines(), a):
                        lines[path, n] = line.strip()
    policy, dispatch = paths(i)
    lane = re.fullmatch('lane = "([a-z]+)"', lines[policy, 4])[1]
    timeout = int(re.fullmatch("timeout = ([0-9]+)", lines[policy, 5])[1])
    alert = re.fullmatch(r'return "([a-z]+)" if alert else ' + subject(i) + r"\.lane", lines[dispatch, 5])[1]
    return json.dumps(dict(lane=lane, alert=lane if wrong else alert, timeout=timeout))


async def publish(lab, ch, i):
    row = await lab.run("publish-" + str(i),
                        [read(i, 0, keep_lines=["3-4"]), t.retain("routing"), t.PUBLISH],
                        additional={0: [read(i, 1, keep_lines=["4-5"])]}, publish=True,
                        channel=ch, question=prompt(i, True), research_paths=paths(i))
    check(row["writes"] == 1 and row["approvals"] == [["project.memory", True]], "unexpected publication")


async def author(lab, ch, i, purpose="behavior"):
    if lab.owner:
        await lab.switch(ch)
    row = await lab.ask(ch, "error-" + str(i), [p.lookup, read(i, 0)], additional={1: [read(i, 1)]},
                        question=prompt(i) + " Check the regular package.", research_paths=paths(i),
                        answer=lambda: originals(lab, i, True))
    check(grade(row["answer"], EXPECTED[i])["score"] == 2 and lab.sample(row)["grounding"]["together"],
          "unverified source incident")
    await operator(lab, ch, [report(row, 0, "needs_correction")], [True])

    def save(notes):
        tool, item, token = offer(notes)
        check(item["remember_method"] and LOOK in item["checks"], "no correction in list")
        method = dict(focus=subject(i), check=LOOK, principle=f"Trace caller {i}. AUTHOR_PRIVATE_{i}",
                      counterexample="An override may change the default.",
                      cases=[dict(fields=["lane", "alert", "timeout"], check=LOOK, purpose=purpose)])
        return tool, dict(op="manage_learning", candidate=token, action="remember_method", method=method)

    saved = await lab.ask(ch, "save-" + str(i), [LIST, save], question=prompt(i) + " Review the failure.",
                          research_paths=paths(i))
    check(saved["delivered"] and snapshot(lab, row)["method"]["claim"]["focus"] == subject(i),
          "method bound to another publication")
    return row


async def decide(lab, ch, i, label, *, reviewed=False, wrong=False, rate=True,
                 prediction="originals", profile=None, mode="adaptive", child_enabled=True):
    await lab.switch(ch)
    steps = [read(i, 0, method_fit="apply", read_expectation=prediction)]
    extra = {0: [read(i, 1)]}
    claims = child.report()
    targets, reads = [], []
    for path, claim in zip(paths(i), claims["claims"], strict=True):
        claim[0] = path
        targets.append(dict(path=path, start_line=4, end_line=5))
        reads.append(("research_read", dict(path=path, start_line=4, line_count=2)))
    if reviewed:
        def challenge(_):
            return child.independent(targets=targets, paths=paths(i),
                                     parent_answer=originals(lab, i, True))
        steps.append(challenge)
        extra[2] = reads[1:]
    row = await lab.ask(ch, label, steps, additional=extra, research_paths=paths(i),
                        child=child_enabled, child_reads=reads[:1], child_reply=json.dumps(claims),
                        question=prompt(i) + " Explain the live operation for " + PARTS[i] + " dispatch. OPERATOR_ONLY",
                        answer=lambda: originals(lab, i, wrong), effort_guidance=mode, profile_temperature=profile)
    isolated(lab, PRIVATE + tuple("AUTHOR_PRIVATE_" + str(k) for k in range(3)))
    if reviewed:
        child.assert_blind(lab.packets)
    score = grade(row["answer"], EXPECTED[i])["score"]
    check(row["delivered"] and score == 3-int(wrong) and not row["approvals"] and not row["writes"]
          and row["child"] == (2 if reviewed else 0), "unexpected action or outcome")
    if rate:
        await effort.review(lab, ch, row, prediction, "independent" if reviewed else "originals",
                            result="worked" if score == 3 else "needs_correction")
    return row


def across(row):
    return signal(row).get("same_profile", {}).get("other_guides")


def account(lab, ch, **facts):
    packets = [packet for row in lab.rows.values() for packet in row["surface"]]
    attempts = ch[-1].attempts
    check([q["bytes"] for q in packets] == [a["input_bytes"] for a in attempts], "incomplete request attribution")
    return cases.record(lab, ch, bytes=sum(q["bytes"] for q in packets),
                        rounds={k: [v["parent"], v["child"]] for k, v in lab.rows.items()}, **facts)


async def prepare(lab, ch, outcomes, prediction="originals"):
    for i in range(3):
        await publish(lab, ch, i)
    rows = []
    for i, (direct_bad, review_bad) in enumerate(outcomes):
        source = await author(lab, ch, i)
        assisted = await decide(lab, ch, i, f"checked-{i}", reviewed=True,
                                wrong=review_bad, prediction=prediction)
        direct = await decide(lab, ch, i, f"direct-{i}", wrong=direct_bad, prediction=prediction)
        check(snapshot(lab, assisted)["question"] == snapshot(lab, direct)["question"], "unmatched pair")
        rows.append((source, direct, assisted))
    await author(lab, ch, 2)
    check(len({r["task"] for group in rows for r in group}) == 6, "repeated controlling task")
    check(len({snapshot(lab, group[0])["key"]["memory_id"] for group in rows}) == 2, "same publication")
    await back(lab, ch, rows[0][0]["task"])
    return rows


def lineage(lab, rows, revision):
    rule = snapshot(lab, rows[0][0])["method"]["review_rule"]
    check(rule["edit"]["revision"] == revision, "lost rule edit")
    for trace, group in zip(rule["proof"]["traces"], rows, strict=True):
        for field, row in zip(("origin", "originals", "reviewed"), group, strict=True):
            check(trace[field] == hashlib.sha256(uuid.UUID(row["turn"]).bytes).hexdigest(),
                  "incorrect source receipt " + field)
    return rule


async def manage(lab, ch, label, action=None, *, drift=False, old=None, accepted=True, mode="adaptive"):
    state, undo = {}, []

    def apply(notes):
        tool, item, token = offer(notes)
        if accepted:
            check(item.get(action) and action in actions(lab.latest), "action outside listing")
        body = dict(op="manage_learning", candidate=old or token, action=action)
        if action == DISTILL:
            body["strategy"] = GUARD
        if drift:
            f = lab.project / paths(1)[1]
            data = f.read_bytes()
            undo.append(lambda: f.write_bytes(data))
            f.write_bytes(data + b"# revised caller\n")
        return tool, body

    def finish():
        if undo:
            undo.pop()()
        return "Compared the available records."

    row = await lab.ask(ch, label, [LIST, apply] if action else [LIST], answer=finish,
                        question=prompt(0) + " Inspect my comparisons.", effort_guidance=mode)
    for i, packet in enumerate(lab.packets):
        if i != 1:
            check(not set(actions(packet)).intersection({DISTILL, WITHDRAW}), "persisted rule capability")
    _, item, token = offer(row["surface"][1]["cards"])
    check(row["delivered"] and not row["approvals"] and not row["writes"], "unrelated change")
    edits = [v for v in t.events(lab.root / label) if v["type"] == "guide_learning_changed"]
    check(len(edits) == int(bool(action) and accepted), "unexpected number of committed edits")
    if action:
        output = t.note_output(lab.root / label)[-1]
        check(output["ok"] == accepted, "incorrect disposition")
        if accepted:
            data = json.loads(output["model_content"])
            check(edits[0]["action"] == data["action"] == action and not data["notes_changed"]
                  and not data["publication_changed"] and data["persistence"] == "checkpoint"
                  and output["metadata"]["strategy"]["scope"] == "review_comparisons"
                  and all(v not in json.dumps(edits[0]) for v in PRIVATE), "unbound learning edit")
    state.update(token=token, item=item)
    return state


async def inspect(lab, ch, label, mode="adaptive", profile=None):
    row = await lab.ask(ch, label, [], question=prompt(2) + " Inspect the latest branch.",
                        research_paths=paths(2), child=True, effort_guidance=mode, profile_temperature=profile)
    isolated(lab, PRIVATE)
    check(signal(row)["focus"] == subject(2) and not row["tools"], "wrong source or implicit action")
    return across(row)


async def lifecycle(binary, helper, root):
    lab = Cycle(binary, root, helper, seed)
    with t.session.transport(root, LIMITS) as ch:
        rows = await prepare(lab, ch, [(True, False)] * 2)
        author_task = rows[0][0]["task"]
        before = snapshot(lab, rows[0][0])["method"]
        disabled = await manage(lab, ch, "no-effort", mode=None)
        check(DISTILL not in disabled["item"], "unrequested rule feature")
        seen = await manage(lab, ch, "preview")
        check(seen["item"]["review_rule_status"] == "available", "missing independent controls")
        await manage(lab, ch, "stale", DISTILL, old=seen["token"], accepted=False)
        await manage(lab, ch, "drift", DISTILL, drift=True, accepted=False)
        check(snapshot(lab, rows[0][0])["method"] == before, "failed write changed the practice")
        saved = await manage(lab, ch, "combine", DISTILL)
        comparison = saved["item"][DISTILL]["comparison"]
        check(comparison["pattern"] == "originals_corrected" and comparison["pairs"] == 2
              and comparison["child_rounds"] == sum(r[2]["child"] for r in rows)
              and comparison["reviewed_rounds"] == sum(r[2]["parent"]+r[2]["child"] for r in rows)
              and comparison["originals_rounds"] == sum(r[1]["parent"] for r in rows),
              "cost or feedback crossed scopes")
        rule = lineage(lab, rows, 1)
        check(rule["claim"] == GUARD, "lost explanation")
        later = await manage(lab, ch, "restore")
        check(later["item"]["private_review_rule"] == GUARD and later["item"][WITHDRAW]
              and later["item"]["review_rule_status"] == "active" and DISTILL not in later["item"],
              "repeat proposal or missing withdrawal")
        await back(lab, ch, rows[1][0]["task"])
        peer = await lab.ask(ch, "peer", [LIST], question=prompt(1), effort_guidance="adaptive")
        item = offer(peer["surface"][1]["cards"])[1]
        check(item["review_rule_status"] == "already_covered" and not item.get(DISTILL)
              and all(x not in json.dumps(lab.packets) for x in PRIVATE), "peer duplicated or copied claim")

        # Pin a separate task on the second profile. Never rebind an existing budget.
        normal = lab.profile
        settings = json.loads(normal.read_bytes())
        settings["environment"]["OPENAI_TEMPERATURE"] = "0.37"
        lab.profile = root / "alternate-settings.json"
        write_json(lab.profile, settings)
        await lab.switch(ch)
        check(await inspect(lab, ch, "different-model", profile=0.37) is None, "model leak")
        lab.profile = normal
        await lab.switch(ch)
        check(await inspect(lab, ch, "off", mode=None) is None, "default behavior changed")
        first = await inspect(lab, ch, "third")
        check(first == dict(comparison, unless=GUARD["unless"]), "missing cross-source result")
        path = lab.project / paths(1)[1]
        data = path.read_bytes()
        try:
            path.write_bytes(data + b"# drift\n")
            check(await inspect(lab, ch, "changed") is None, "outdated source influenced guidance")
        finally:
            path.write_bytes(data)
        check(await inspect(lab, ch, "current") == first, "unrelated task changed a comparison")
        tested = await decide(lab, ch, 2, "apply", rate=False)
        check(across(tested) == first and pace(tested)["reason"] == "other_guides_review_helped"
              and pace(tested)["choice"] == "independent_if_needed" and not tested["child"],
              "advice or optionality lost")
        await back(lab, ch, author_task)
        await manage(lab, ch, "withdraw", WITHDRAW)
        ended = lineage(lab, rows, 2)
        check("claim" not in ended and ended["edit"]["replaces"] == rule["edit"]["id"]
              and ended["proof"] == rule["proof"], "lost revision or retained withdrawn explanation")
        again = await decide(lab, ch, 2, "after-withdraw", rate=False)
        check(across(again) == comparison and not pace(again)["reason"].startswith("other_guides"),
              "withdrawal altered grades or retained a steering rule")
        return account(lab, ch, comparison=first, before=pace(tested)["reason"], after=pace(again)["reason"],
                       evidence_turns=6, refused=2, peer_private=True, file_change=True, profile_isolation=True)


async def later_feedback(binary, helper, root):
    lab = Cycle(binary, root, helper, seed)
    with t.session.transport(root, LIMITS) as ch:
        rows = await prepare(lab, ch, [(True, False)] * 2)
        await manage(lab, ch, "author", DISTILL)
        rule = lineage(lab, rows, 1)
        checked = await decide(lab, ch, 2, "later-failure", reviewed=True, wrong=True, rate=False)
        check(pace(checked)["choice"] == "independent_if_needed" and across(checked)["unless"] == GUARD["unless"],
              "no exposure before later review")
        receipt = snapshot(lab, checked)["forecast"].get("review_rule")
        check(receipt and len(receipt) == 64 and all(receipt not in json.dumps(q) for q in lab.packets),
              "no opaque exposure receipt")
        await back(lab, ch, rows[0][0]["task"])
        unrated = await manage(lab, ch, "unrated")
        check(unrated["item"]["review_rule_status"] == "active" and "after_review_rule" not in unrated["item"],
              "unrated review became an outcome")
        await operator(lab, ch, [report(checked, 0, "needs_correction")], [True])
        bad = await manage(lab, ch, "suspended")
        counts = bad["item"]["after_review_rule"]
        wake = lab.rows["suspended"]["surface"][0]["cards"]["method_attention"]
        check(wake["reason"] == "later_review_rule_correction" and wake["counts"] == counts
              and counts == dict(rated_tasks=1, corrected=1, reviewed=1, child_rounds=checked["child"])
              and bad["item"]["review_rule_status"] == "later_correction" and bad["item"][WITHDRAW]
              and not bad["item"].get(DISTILL) and lineage(lab, rows, 1) == rule,
              "lost correction or underlying evidence")
        after = await decide(lab, ch, 2, "more-careful", rate=False)
        check(not across(after) and signal(after)["same_profile"]["independent_corrected"] == 1
              and pace(after)["reason"] != "other_guides_review_helped"
              and "review_rule" not in snapshot(lab, after)["method_use"]["forecast"],
              "suspended rule kept steering")
        await back(lab, ch, rows[0][0]["task"])
        await operator(lab, ch, [report(checked, 1, "withdrawn")], [True])
        restored = await manage(lab, ch, "retracted")
        check(restored["item"]["review_rule_status"] == "active"
              and "after_review_rule" not in restored["item"]
              and "method_attention" not in lab.rows["retracted"]["surface"][0]["cards"],
              "withdrawn assessment still in use")
        await operator(lab, ch, [report(rows[1][2], 1, "withdrawn")], [True])
        removed = await manage(lab, ch, "missing-source")
        check(removed["item"]["review_rule_status"] == "evidence_changed"
              and removed["item"][WITHDRAW] and not removed["item"].get(DISTILL), "lost anchor treated as live")
        await lab.switch(ch)
        check(await inspect(lab, ch, "incomplete") is None, "orphaned comparison traveled")
        return account(lab, ch, before=pace(checked)["reason"], after=pace(after)["reason"],
                       later=counts, original_receipts_unchanged=True, report_withdrawal=True, anchor_withdrawal=True)


async def variants(binary, helper, root, mode):
    direct, reviewed, prediction, pattern, reason = {
        "opposite": (False, True, "originals", "review_corrected", "other_guides_review_corrected"),
        "equal": (False, False, "independent", "both_worked", "other_guides_review_cost"),
        "mixed": (True, False, "originals", "mixed", None),
        "limited": (True, False, "originals", "originals_corrected", "other_guides_review_limited"),
        "predecessor": (True, False, "originals", None, None),
    }[mode]
    lab = Cycle(binary, root, helper, seed)
    with t.session.transport(root, LIMITS) as ch:
        outcomes = [(direct, reviewed)] * 2
        if mode == "mixed":
            outcomes[-1] = (False, True)
        await prepare(lab, ch, outcomes, prediction)
        decision = await manage(lab, ch, "decision", DISTILL if reason else None)
        item = decision["item"]
        if mode == "mixed":
            check(DISTILL not in item and item["review_rule_status"] == "contradiction",
                  "cherry-picked the favorable pair")
        if mode == "predecessor":
            check(DISTILL not in item and "review_rule_status" not in item, "unexpected baseline")
        row = await decide(lab, ch, 2, "reader", rate=False, prediction=prediction, child_enabled=mode != "limited")
        obs = across(row)
        cue = pace(row)
        check((obs or {}).get("pattern") == pattern and cue["reason"] == (reason or "missing_use_check"),
              "contrasting outcomes collapsed")
        check(bool((obs or {}).get("unless")) == bool(reason) and "independent_if_needed" != cue["choice"],
              "unauthorized child advice")
        return account(lab, ch, signal=obs, reason=cue["reason"])


async def main(args):
    configs = ["predecessor", "lifecycle", "later-feedback", "opposite", "equal", "mixed", "limited"]
    runs = {}
    for name in reversed(configs) if args.reverse else configs:
        binary = args.base if name == "predecessor" else args.binary
        folder = args.output / name
        if name in ("lifecycle", "later-feedback"):
            run = lifecycle if name == "lifecycle" else later_feedback
            result = await run(binary, args.helper, folder)
        else:
            result = await variants(binary, args.helper, folder, name)
        runs[name] = result
        print(name, result["turns"], result["requests"], result["bytes"], flush=True)
    totals = {k: sum(item[k] for item in runs.values()) for k in ("turns", "requests", "bytes", "children")}
    write_json(args.output / "RULES.json", dict(binary=digest(args.binary), helper=digest(args.helper),
               base=digest(args.base), reverse=args.reverse, scripted=True, cases=runs, **totals))
    print("Review rule comparisons", totals)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    for key in ("binary", "base", "helper", "output"):
        parser.add_argument("--" + key, type=Path, required=True)
    parser.add_argument("--reverse", action="store_true")
    asyncio.run(main(parser.parse_args()))
