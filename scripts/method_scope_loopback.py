"""Offline native-session checks for field scopes and reversible consolidation."""
import argparse
import asyncio
import json
import re
from pathlib import Path

from continuation_behavior_trial import check, digest, write_json
from decision_adoption_trial import grade
from method_value_loopback import Cycle, LIMITS, LIST, LOOK, PAIR, actions, back, card, offer, operator, p, pace, report, signal, snapshot, t
from working_method_loopback import edit as legacy_edit, origin as legacy_origin, publish as legacy_publish

SAVE = "remember_method"
PAUSE = "pause_method"
MERGE = "merge_method"
RECHECK = "recheck_method"
RETIRE = "retire_method"
OPS = [PAUSE, MERGE, RECHECK]
NAME = "BreakwaterCost"
KEYS = ("base", "weekend", "total")
EXPECTED = dict(base="birch", weekend="juniper", total=27)
PRIVATE = ("PRIVATE_COMMON_905", "PRIVATE_EXCEPTION_204")


def seed(project):
    (project / "harbor").mkdir(parents=True)
    files = [
        '# Current shipping desk\n# Three crate bundle\nclass BreakwaterCost:\n'
        '    base = "birch"\n    crates = 3\n    price = 9\n',
        '# Active assignment\nfrom harbor.policy import BreakwaterCost\n\n'
        'def assign(weekend):\n    return "juniper" if weekend else BreakwaterCost.base\n\n'
        'def total():\n    return BreakwaterCost.crates * BreakwaterCost.price\n',
        '# Legacy desk\nclass Archive:\n    base = "stale"\n',
    ]
    for path, body in zip(t.PATHS, files):
        (project / path).write_bytes(body.encode())


def prompt(suffix, keys=KEYS):
    fields = ", ".join(json.dumps(k) for k in keys)
    return (f"Inspect the current harbor shipping implementation for `{NAME}`. "
            f"Report {fields} as JSON. {suffix} Use current sources only. No edits or publication.")


def from_originals(lab, keys=KEYS, wrong=False):
    # Parse only numbered original tool messages. Never fill from the
    # expected result, a memory, a summary or a previous assistant turn.
    seen = {}
    for msg in lab.latest["messages"]:
        body = msg.get("content") or ""
        if msg["role"] != "tool" or not body.startswith("file="):
            continue
        path = json.JSONDecoder().raw_decode(body[5:])[0]
        for n, line in re.findall(r"^ *([0-9]+) \| (.*)$", body, re.M):
            seen[path, int(n)] = line.strip()

    def line(index, n, pattern):
        match = re.fullmatch(pattern, seen.get((t.PATHS[index], n), ""))
        check(match, f"missing original {index} line {n}")
        return match

    base = line(0, 4, 'base = "([a-z]+)"')[1]
    weekend = line(1, 5, r'return "([a-z]+)" if weekend else BreakwaterCost\.base')[1]
    line(1, 8, r"return BreakwaterCost\.crates \* BreakwaterCost\.price")
    total = int(line(0, 5, r"crates = (\d+)")[1]) * int(line(0, 6, r"price = (\d+)")[1])
    fields = dict(base=base, weekend=base if wrong else weekend, total=total)
    return json.dumps({k: fields[k] for k in keys})


def rule(related=True, tail=("total",)):
    return dict(focus=NAME, check=LOOK,
                principle="Compare the assignment to the shipping policy. " + PRIVATE[0],
                counterexample="An exception in the caller can reverse the ordinary choice. " + PRIVATE[1],
                cases=[dict(fields=list(KEYS), check=LOOK, try_related=related),
                       dict(fields=list(tail), check=PAIR)])


def isolated(lab, extra=()):
    for q in lab.packets:
        check(all(x not in json.dumps(q) for x in (*PRIVATE, *extra)), "private review crossed tasks")
        for msg in q["messages"]:
            if msg.get("name") in ("working_method", "method_review"):
                limit = 768 if msg["name"] == "working_method" else 3072
                check(msg["role"] == "user" and not t.session.child_packet(q)
                      and len(msg["content"].encode()) <= limit, "invalid role or budget")


async def publish(lab, ch):
    def selected(index, span):
        return "fs_read", dict(path=t.PATHS[index], keep_lines=[span])
    row = await lab.run("publish", [selected(0, "3-6"), t.retain("routing"), t.PUBLISH],
                        question=prompt("Remember both relevant locations."), publish=True, channel=ch,
                        additional={0: [selected(1, "4-8")]})
    check(row["writes"] == 1 and row["approvals"] == [["project.memory", True]], "publication not isolated")


async def original(lab, ch, label="original"):
    row = await lab.ask(ch, label, [p.lookup, t.READS[0]], additional={1: [t.READS[1]]},
                        question=prompt("Check the ordinary and special assignments."),
                        answer=lambda: from_originals(lab, wrong=True))
    check(grade(row["answer"], EXPECTED)["score"] == 2 and lab.sample(row)["grounding"]["together"],
          "missing failure evidence")
    await operator(lab, ch, [report(row, 0, "needs_correction")], [True])
    return row


async def inspect(lab, ch, label, keys=KEYS):
    row = await lab.ask(ch, label, [LIST], question=prompt("Review this investigation.", keys))
    check(not row["approvals"] and row["delivered"], "unexpected effect")
    return offer(row["surface"][1]["cards"])[1]


async def change(lab, ch, label, action=SAVE, *, method=None, accepted=True, old=None, drift=None):
    item = {}

    def decide(notes):
        tool, entry, candidate = offer(notes)
        item.update(entry)
        item["token"] = candidate
        if accepted:
            check(entry.get(action), "unavailable action " + action)
        body = dict(op="manage_learning", action=action, candidate=old or candidate)
        if action == SAVE:
            body["method"] = method or rule()
        if drift:
            item["restore"] = drift()
        return tool, body

    def finish():
        if restore := item.pop("restore", None):
            check(not t.note_output(lab.root / label)[-1]["ok"], "stale write")
            restore()
        return "I reviewed the working method."

    row = await lab.ask(ch, label, [LIST, decide], question=prompt("Consider this practice."), answer=finish)
    check(row["delivered"] and not row["approvals"] and not row["writes"], "unexpected method effect")
    for i, packet in enumerate(lab.packets):
        check(all((op in actions(packet)) == (i == 1) for op in OPS), "control on wrong decision")
    output = t.note_output(lab.root / label)[-1]
    events = list(t.events(lab.root / label))
    edits = [e for e in events if e["type"] == "guide_learning_changed"]
    check(output["ok"] == accepted and len(edits) == int(accepted), "wrong admission " + label)
    if accepted:
        data = json.loads(output["model_content"])
        event, = edits
        check(event["action"] == data["action"] == action and data["persistence"] == "checkpoint"
              and not data["publication_changed"] and not data["notes_changed"]
              and any(e["type"] == "checkpoint_durable" and e["sequence"] == data["checkpoint_sequence"]
                      for e in events), "missing checkpoint")
        check(not any(x in json.dumps(event) for x in [*PRIVATE, NAME]), "raw claim in change event")
        if action in OPS:
            marker = data["method_control"]
            check(marker["active"] == (action == RECHECK) and marker["merged"] == (action == MERGE)
                  and not marker["other_tasks_changed"] and marker["history_preserved"]
                  and event["method_control"]["revision"] == marker["revision"], "wrong local control")
        elif action == SAVE and (method is None or method.get("cases")):
            check(len(event["method"]["case_plan"]) == 64, "untagged structure")
    return item


async def read(lab, ch, label, text, *, keys=KEYS, search=False, wrong=False, feedback=None,
               child=False, swap=True, **opts):
    if swap:
        await lab.switch(ch)
    steps = [t.READS[0]]
    if search:
        steps.insert(0, ("search_grep", {"literal": True, "pattern": NAME}))
    row = await lab.ask(ch, label, steps, question=prompt(text, keys),
                        additional={len(steps)-1: [t.READS[1]]}, child=child,
                        answer=lambda: from_originals(lab, keys, wrong=wrong), **opts)
    isolated(lab)
    wanted = {k: EXPECTED[k] for k in keys}
    score = grade(row["answer"], wanted)["score"]
    check(row["delivered"] and score == len(keys)-int(wrong) and not row["approvals"]
          and not row["child"], "incomplete delivery or automatic review")
    sample = lab.sample(row)
    check(sample["grounding"]["together"] and sample["grounding"]["files"] == 2
          and sample["searches"] == int(search), "insufficient native evidence")
    if feedback:
        await operator(lab, ch, [report(row, 0, feedback)], [True])
    return row, sample


async def setup(lab, ch, *, related=True):
    await publish(lab, ch)
    source = await original(lab, ch)
    await change(lab, ch, "save", method=rule(related))
    return source

async def split(binary, helper, _, root):
    lab = Cycle(binary, root, helper, seed)
    with t.session.transport(root, LIMITS) as ch:
        old = await setup(lab, ch)
        start = snapshot(lab, old)["method"]
        check(len(start["bindings"]) == 2, "missing scoped origins")
        bad = rule()
        bad["cases"][1]["fields"] = ["phantom"]
        await change(lab, ch, "not-grounded", method=bad, accepted=False)
        shuffled = rule()
        shuffled["cases"].reverse()
        shuffled["cases"][1]["fields"].reverse()
        await change(lab, ch, "reordered", method=shuffled, accepted=False)
        actual, proof = await read(lab, ch, "single", "How much for all crates?", keys=("total",))
        check(signal(actual)["check"] == PAIR and proof["method_use"]["scope"] == start["bindings"][1]["scope"],
              "selected wrong case")
        unrelated, proof = await read(lab, ch, "unlisted", "Only report the weekday desk.", keys=("base",))
        check(not signal(unrelated) and "method_use" not in proof, "same name changed unrelated work")
        reversed_keys = tuple(reversed(KEYS))
        adverse, _ = await read(lab, ch, "mistake", "Check the weekend branch.", keys=reversed_keys,
                                search=True, wrong=True, feedback="needs_correction")
        check(signal(adverse)["check"] == LOOK and signal(adverse)["matched_fields"] == 3, "order affected scope")
        await back(lab, ch, old["task"])
        listing = await change(lab, ch, "change-sibling", method=rule(tail=("base",)))
        after = snapshot(lab, old)["method"]
        check(listing["selected_case"] == 0 and listing["cases"][0]["state"] == "counterexample"
              and listing["cases"][1]["observed"] == 1
              and after["bindings"][0] == start["bindings"][0]
              and after["bindings"][1]["born"] != start["bindings"][1]["born"],
              "sibling edit erased contrary evidence or copied credit")
        still, _ = await read(lab, ch, "old-issue", "Both assignments and the bundle.")
        check(signal(still)["state"] == "counterexample" and not signal(still).get("check"),
              "counterexample ignored")
        now, _ = await read(lab, ch, "new-scope", "Ordinary desk only.", keys=("base",))
        check(signal(now)["check"] == PAIR and signal(now)["state"] == "proposed", "unearned success")
        gone, _ = await read(lab, ch, "removed", "Only the total.", keys=("total",))
        check(not signal(gone), "retired scope returned")
    return dict(turns=len(lab.rows), order_independent=True, same_name_abstained=True,
                untouched_case_retained_counterexample=True, new_scope_unrated=True)


async def parking(binary, helper, _, root):
    lab = Cycle(binary, root, helper, seed)
    with t.session.transport(root, LIMITS) as ch:
        src = await setup(lab, ch)
        before = snapshot(lab, src)
        item = await change(lab, ch, "park", PAUSE)
        check(item[PAUSE] and not item.get(MERGE), "unexpected duplicate")
        held = await inspect(lab, ch, "held")
        check(held[RECHECK] and held["review"] == "method_paused" and not held.get(SAVE),
              "pause exposed replacement")
        await change(lab, ch, "expired", RECHECK, old=item["token"], accepted=False)
        await change(lab, ch, "edit-while-parked", accepted=False)
        other, _ = await read(lab, ch, "after-hold", "Which assignments?")
        check(not signal(other) and p.lead(other)["reported_results"]["strategy"] == "recheck_guide",
              "pause suppressed independent operator feedback")
        await back(lab, ch, src["task"])

        def drift():
            f = lab.project / t.PATHS[0]
            original_body = f.read_bytes()
            f.write_bytes(original_body + b"# revised inputs\n")
            return lambda: f.write_bytes(original_body)

        await change(lab, ch, "changed-during-recheck", RECHECK, drift=drift, accepted=False)
        restore = drift()
        try:
            stale = await inspect(lab, ch, "stale")
            check(stale["review"] == "unconfirmed_sources" and not stale.get(RECHECK),
                  "recheck with outdated sources")
        finally:
            restore()
        await change(lab, ch, "fresh", RECHECK)
        current = snapshot(lab, src)
        check(before["feedback"] == current["feedback"] and before["method"]["stamp"] == current["method"]["stamp"]
              and current["method"]["control"]["state"] == "active", "recheck rewrote the source")
        added, _ = await read(lab, ch, "after-review", "Check both assignments.")
        check(signal(added)["check"] == LOOK, "rechecked method unavailable")
        await back(lab, ch, src["task"])
        await change(lab, ch, "again", PAUSE)
        await operator(lab, ch, [report(src, 1, "withdrawn")], [True])
        rejected = await change(lab, ch, "revoked", RECHECK, accepted=False)
        check(not rejected.get(RECHECK) and rejected["review"] == "source_withdrawn", "reactivated old report")
        await change(lab, ch, "retire", RETIRE)
        check("method" not in snapshot(lab, src), "retirement after withdrawal unavailable")
    return dict(turns=len(lab.rows), stale_refusals=4, feedback_unchanged=True, withdrawn_stays_inactive=True)


async def merge(binary, helper, _, root):
    lab = Cycle(binary, root, helper, seed)
    with t.session.transport(root, LIMITS) as ch:
        a = await setup(lab, ch, related=False)
        a_before = snapshot(lab, a)["method"]
        await lab.switch(ch)
        b = await original(lab, ch, "second")
        await change(lab, ch, "create-second", method=rule(False))
        before = snapshot(lab, b)["method"]
        combined = await change(lab, ch, "merge", MERGE)
        check(combined["peers"] == dict(equivalent=1, different=0)
              and snapshot(lab, a)["method"] == a_before, "peer ownership lost")
        parked = snapshot(lab, b)["method"]
        check(parked["stamp"] == before["stamp"] and "merged" in parked["control"]["state"],
              "merge detached original history")
        reader, _ = await read(lab, ch, "remaining", "Inspect both assignments.", search=True)
        check(signal(reader)["sources"] == 1 and signal(reader)["check"] == LOOK, "duplicate still contributing")
        await back(lab, ch, a["task"])
        await change(lab, ch, "retire-a", RETIRE)
        cold, _ = await read(lab, ch, "no-revival", "Check after owner retired.")
        check(not signal(cold), "merge silently revived")
        await back(lab, ch, b["task"])
        item = await change(lab, ch, "recheck-b", RECHECK)
        check(item["review"] == "merge_target_changed" and item["private_claim"] == before["claim"],
              "missing owner review")
        revised, _ = await read(lab, ch, "back", "Check after reconsideration.")
        check(signal(revised)["sources"] == 1 and "method" not in snapshot(lab, a), "wrong task reactivated")
        from guide_stewardship_loopback import check_change, command
        await back(lab, ch, b["task"])
        await change(lab, ch, "pause-b", PAUSE)
        await lab.ask(ch, "forget", [LIST, command("forget")], question=prompt("Clear my reference."))
        check_change(root / "forget", "forget")
        cleared = await lab.ask(ch, "cleared", [LIST], question=prompt("Check local contributions."))
        check(not t.cards(cleared, "method_review") and PAUSE not in actions(lab.packets[1]),
              "forgotten reference resurfaced")
    return dict(turns=len(lab.rows), duplicate_parked=True, peer_preserved=True,
                removal_did_not_reactivate=True, parked_reference_forgotten=True)


async def upgrade(binary, helper, base, root):
    lab = Cycle(base, root, helper)
    with t.session.transport(root, LIMITS) as ch:
        await legacy_publish(lab, ch)
        source = await legacy_origin(lab, ch)
        await legacy_edit(lab, ch, "old", LOOK)
        lab.binary = binary
        old = await inspect(lab, ch, "old-list")
        check("cases" not in old["private_claim"] and old[PAUSE], "missing old method")
        method = dict(old["private_claim"], cases=[dict(fields=["lane", "alert", "timeout"], check=LOOK,
                                                           try_related=True)])
        await change(lab, ch, "structure", method=method)
        check(snapshot(lab, source)["method"]["stamp"]["edit"]["revision"] == 2, "missing revision")
        try:
            await t.session.inspect(base, lab.project, lab.profile, "--session=cycle", "--review", "--jsonl")
        except RuntimeError as exc:
            check(any(key in str(exc) for key in ("case_plan", "bindings", "cases")), "unrelated old-client failure")
        else:
            raise RuntimeError("older reader ignored scoped method")
        await lab.switch(ch)
        row = await lab.ask(ch, "new", [t.READS[0]], additional={0: [t.READS[1]]}, derive=True)
        check(signal(row)["matched_fields"] == 3 and "related" not in signal(row), "backfilled old support")
    return dict(turns=len(lab.rows), old_read=True, incompatible_reader_refused=True, no_backfill=True)


def account(root, cases, extra=0):
    traces = [json.loads(f.read_bytes()) for f in root.rglob("trace.json")]
    wires = [json.loads(f.read_bytes()) for f in root.rglob("wire.json")]
    check(len(wires) == len(cases) + extra and len(traces) == sum(v["turns"] for v in cases.values()),
          "missing native cases")
    calls = sum(t["parent"] + t["child"] for t in traces)
    check(calls == sum(len(w["attempts"]) for w in wires)
          and all(w["relay_closed"] and not w["active_calls"] and not w["budget_unknown"]
                  and not w["rejections"] and not w["output_tokens_reserved"] and not w["input_tokens_reserved"]
                  and all(a["usage"] and a["upstream_status_code"] == 200 for a in w["attempts"]) for w in wires),
          "unsettled local cases")
    return dict(turns=len(traces), requests=calls, child_requests=sum(t["child"] for t in traces),
                simulated=True, external_requests=0, cases=cases)


async def main(args):
    args.output.mkdir(parents=True)
    tests = [split, parking, merge, upgrade]
    cases = {f.__name__: await f(args.binary, args.helper, args.base, args.output / f.__name__) for f in tests}
    summary = account(args.output, cases)
    summary.update(binary=digest(args.binary), helper=digest(args.helper), base=digest(args.base))
    write_json(args.output / "CONTROL.json", summary)
    print("Verified", summary["turns"], "native turns and", summary["requests"], "requests")


if __name__ == "__main__":
    cli = argparse.ArgumentParser(description=__doc__)
    for field in ("binary", "helper", "base", "output"):
        cli.add_argument("--" + field, type=Path, required=True)
    asyncio.run(main(cli.parse_args()))
