"""Manage the contribution of an owning task without changing a publication.

All choices use local responders. Each step reopens a real named session.
"""

import argparse
import asyncio
import json
from pathlib import Path

from continuation_behavior_trial import check, digest, write_json
from decision_paths_loopback import j, p, t
from selection_transfer_loopback import marked
from verification_cycle_loopback import focus


LIST = ("task_notes", {"op": "list"})
LIMITS = dict(t.session.LIMITS, max_requests=110, max_input_tokens_total=800000, max_output_tokens_total=120000)


def card(req, name):
    copies = [m for m in req["messages"] if m.get("name") == name]
    check(len(copies) <= 1 and all(m["role"] == "user" and len(m["content"].encode()) <= 3072
                                   for m in copies), "misplaced management option")
    return json.loads(copies[0]["content"]) if copies else None


def command(action, saved=None):
    def choose(notes):
        offer = notes["guide_learning"]
        (record,) = offer["rows"]
        check(offer["op"] == "manage_learning" and len(record[-1]) == 32, "unbound control")
        if saved is not None:
            saved.append(record[-1])
        return offer["tool"], dict(op=offer["op"], action=action, candidate=record[-1])
    return choose


def status(lab):
    note = card(lab.packets[1], "guide_learning")
    if note is None:
        return None
    check(note["tool"] in p.names(lab.packets[1])
          and not any(x in json.dumps(note) for x in ("HarborRoute", "harbor/", "quartz", "cobalt", "GLADE_")),
          "excess private detail")
    (row,) = note["rows"]
    return row[2:-1]


def check_change(folder, action=None):
    trace = list(t.events(folder))
    changes = [e for e in trace if e["type"] == "guide_learning_changed"]
    check(len(changes) == int(bool(action)), "unexpected durable learning events")
    check(not any(e["type"] in ("task_completed", "task_note_recorded", "guide_assessed") for e in trace),
          "control changed a note, preference or closure")
    if action:
        (event,) = changes
        reply = t.note_output(folder)[-1]
        ack = json.loads(reply["model_content"])
        check(reply["ok"] and ack["action"] == event["action"] == action
              and ack["revision"] == event["revision"] and ack["memory_id"] == event["memory_id"]
              and ack["previous_visits"] == event["visits"] and ack["previous_replies"] == event["replies"]
              and ack["paused"] == (action in ("forget", "pause"))
              and ack["session_eligible"] == (action == "resume") and ack["persistence"] == "checkpoint"
              and ack["storage_scope"] == "task_local" and not ack["notes_changed"]
              and not ack["publication_changed"] and ack["audit_history_preserved"]
              and any(e["type"] == "checkpoint_durable" and e["sequence"] == ack["checkpoint_sequence"]
                      for e in trace), "wrong write receipt")


async def publish(lab, ch, *, feedback=True):
    row = await lab.run("publish", [marked(0, "3-4"), t.retain("routing"), t.PUBLISH],
                        additional={0: [marked(1, "4-5")]}, publish=True, channel=ch, feedback=feedback)
    check(row["writes"] == 1 and ["project.memory", True] in row["approvals"], "missing publication")
    return row


async def visit(lab, name, owner, ch, question, *, feedback=True):
    row = await lab.run(name, [p.lookup, ("fs_read", t.RANGES[0])], additional={1: [("fs_read", t.RANGES[1])]},
                        derive=True, channel=ch, owner=owner, steer=bool(owner), session_name="cycle",
                        question=t.FOLLOW + " " + question, local_decision_limit=48, feedback=feedback)
    check(not row["approvals"] and not row["writes"], "unrequested change")
    return row


async def controls(exe, root):
    lab = j.Lab(exe, root)
    log, tokens = {}, []
    with t.session.transport(root, LIMITS) as ch:
        await publish(lab, ch)
        owner = (await visit(lab, "first", None, ch, "Inspect today's delivery."))["task"]
        options = dict(owner=owner, channel=ch, session_name="cycle", steer=True, local_decision_limit=48,
                       question="Review the navigation usage of this task only.")
        for label, action, expected in [
            ("pause", "pause", ["active", 1, 1, 0]),
            ("held", "", None),
            ("resume", "resume", ["paused", 1, 1, 0]),
            ("restored", "", 1),
            ("forget", "forget", ["active", 2, 2, 0]),
            ("use-after-forget", "", None),
            ("enable", "resume", ["forgotten", 0, 0, 0]),
            ("empty", "list", None),
            ("relearn", "", None),
            ("new", "list", ["active", 1, 1, 0]),
        ]:
            if action:
                steps = [LIST] if action == "list" else [LIST, command(action, tokens)]
                row = await lab.run(label, steps, **options)
                observation = status(lab)
                check_change(root / label, None if action == "list" else action)
            else:
                row = await visit(lab, label, owner, ch, "Check the source now.")
                observation = (p.lead(row).get("past_use") or {}).get("lookups")
            check(expected == observation and row["delivered"] and not row["approvals"], "state drift " + label)
            log[label] = observation
        check(len(tokens) == len(set(tokens)), "offer reused")
        stale = ("task_notes", dict(op="manage_learning", action="forget", candidate=tokens[-1]))
        for label, steps in (("old", [LIST, stale]), ("no-list", [stale])):
            row = await lab.run(label, steps, **options)
            check(not row["tools"][-1][1], "stale control")
            check_change(root / label)
        other = await lab.run("another", [LIST, stale], channel=ch)
        check(not other["tools"][-1][1] and status(lab) is None, "control crossed a session")
        check_change(root / "another")
        legacy = await lab.run("older", [LIST], channel=ch, mode="adaptive")
        check(status(lab) is None and all("manage_learning" not in json.dumps(q["tools"])
                                         for q in lab.packets if q.get("tools")), "legacy learning enabled")
        check(legacy["delivered"], "legacy delivery")
    return dict(count=len(lab.rows), actions=log)


async def cross_task(exe, helper, root, mode):
    lab = j.Lab(exe, root)
    offered = mode in ("normal", "resumed", "widen", "shrink", "partial", "stale")
    with t.session.transport(root, LIMITS) as ch:
        await publish(lab, ch)
        prev = (await visit(lab, "first", None, ch, "Look at branch conditions."))["task"]
        owner = await focus(helper, root / "first/profile.json", lab.project, prev, {}, ch[-1].token)
        await visit(lab, "second", owner, ch, "Check normal routing.")
        previous = "second"
        opts = dict(owner=owner, channel=ch, session_name="cycle", steer=True, local_decision_limit=48)
        actions = {"paused": ["pause"], "resumed": ["pause", "resume"], "forgotten": ["forget", "resume"],
                   "local": ["local"]}
        for action in actions.get(mode, []):
            await lab.run(action, [LIST, command(action)], question="Manage only my learned usage.", **opts)
            check_change(root / action, action)
            previous = action
        if mode == "local":
            own = await visit(lab, "own", owner, ch, "Revisit the earlier decision.")
            check(p.lead(own)["past_use"]["lookups"] == 2, "private history lost to its owner")
            await lab.run("inspect", [LIST], question="Check my learning settings.", **opts)
            check(status(lab) == ["local", 2, 2, 0], "private recording stopped")
            previous = "inspect"
        owner = await focus(helper, root / previous / "profile.json", lab.project, owner, {},
                            ch[-1].token, task_count=2)
        opts["owner"] = owner

        def save(notes):
            lesson = notes["lesson_candidate"]
            check(lesson["source"] == "observed_extension", "unexpected location proposal")
            plan = lesson["proposal"]["plan"]
            check(plan == dict(kind="guide", ranges=t.RANGES), "unexpected learned plan")
            args = dict(lesson["retain"])
            if mode in ("widen", "shrink"):
                first = dict(plan["ranges"][0], start_line=2 if mode == "widen" else 4)
                args["plan"] = dict(kind="guide", ranges=[first, t.RANGES[1]])
            if mode == "stale":
                path = lab.project / t.PATHS[0]
                path.write_bytes(path.read_bytes().replace(b"quartz", b"copper"))
            return lesson["retain_tool"], args

        full = mode != "partial"
        def reply():
            # An external edit is present for the entire save operation.
            # Restore the disposable test file only after receiving its refusal.
            if mode == "stale":
                check(not t.note_output(root / "third")[-1]["ok"], "accepted stale private revision")
                (lab.project / t.PATHS[0]).write_bytes(t.FILES[t.PATHS[0]].encode())
            return "Inspection recorded."

        steps = [p.lookup, t.READS[0] if full else ("fs_read", t.RANGES[0])]
        if offered and full:
            steps.append(save)
        row = await lab.run("third", steps, additional={1: [t.READS[1]]},
                            question=t.FOLLOW + " Inspect both originals again.", answer=reply, **opts)
        alternative = card(lab.packets[1], "guide_alternative")
        check(bool(alternative) == offered, "wrong active sample count " + mode)
        if mode in ("local", "paused", "forgotten"):
            check(p.lead(row)["past_use"]["lookups"] == 1, "private visit in shared statistics")
        if alternative:
            check(alternative["matching_tasks"] == alternative["eligible_tasks"] == 2
                  and alternative["read"] == t.RANGES[0], "hold drift")
        expected_write = mode in ("normal", "resumed", "widen")
        check(not row["approvals"] and row["writes"] == int(expected_write), "unintended write " + mode)
        if expected_write:
            saved = t.local_note(root / "third")
            check(saved["task_id"] == owner and saved["basis"]["plan"]["ranges"] ==
                  [dict(t.RANGES[0], start_line=2 if mode == "widen" else 3), t.RANGES[1]],
                  "unconfirmed target")
            check(all(e["turn_id"] and e["observed_body"]["covers_file"] for e in saved["evidence"]),
                  "no fresh proof")
        elif mode in ("shrink", "stale"):
            check(row["tools"][-1] == ["task.notes", False], "invalid edit accepted")
        else:
            check(not t.cards(row, "lesson_candidate"), "proposed a revision without proof")
        if mode != "stale":
            intact = await lab.run("intact", [p.lookup], channel=ch)
            check(t.one(intact, "source_guide")["not_in_request"][0]["end_line"] == 4,
                  "shared location changed without publication")
        if mode == "widen":
            await released(lab, owner, ch, saved)
    return dict(count=len(lab.rows), suggested=bool(alternative), writes=row["writes"], parent=row["parent"])


async def combined(exe, root):
    lab = j.Lab(exe, root)
    queries = []
    with t.session.transport(root, LIMITS) as ch:
        for key, first, last in [("left", 3, 4), ("right", 4, 5)]:
            range_ = dict(t.RANGES[0], start_line=first, end_line=last)
            body = dict(t.GUIDE, id=key, plan=dict(kind="guide", ranges=[range_]))
            await lab.run(key, [t.READS[0], ("task_notes", body), ("project_memory", dict(t.PUBLISH[1], id=key))],
                          publish=True, channel=ch)
            (receipt,) = [o for o in t.note_output(root / key) if o["tool_name"] == "project.memory" and o["ok"]]
            memory = json.loads(receipt["model_content"])
            queries.append(("project_memory", dict(op="search", query=memory["memory_id"], limit=1)))
        for label, changed in [("wider", dict(start_line=2)), ("loses-left", dict(start_line=4)),
                               ("loses-right", dict(end_line=4)), ("other-file", dict(path=t.PATHS[1])),
                               ("past-eof", dict(end_line=7))]:
            def accept(notes):
                c = notes["lesson_candidate"]
                check(c["source"] == "adjacent_guides" and c["proposal"]["plan"]["ranges"] == t.RANGES[:1],
                      "missing full union")
                edit = dict(kind="guide", ranges=[dict(t.RANGES[0], **changed)])
                return c["retain_tool"], dict(c["retain"], plan=edit)

            saved = await lab.run(label, [*queries, t.READS[0], accept], channel=ch)
            ok = label == "wider"
            check(saved["writes"] == int(ok) and saved["tools"][-1] == ["task.notes", ok] and not saved["approvals"],
                  "invalid union accepted or confirmation lost")
            if ok:
                check(t.local_note(root / label)["basis"]["plan"]["ranges"] == [dict(t.RANGES[0], **changed)],
                      "range not persisted")
    return dict(count=len(lab.rows), merged=True, invalid_edits=4)


async def upgrade(base, exe, root):
    lab = j.Lab(base, root)
    with t.session.transport(root, LIMITS) as ch:
        await publish(lab, ch)
        row = await visit(lab, "old", None, ch, "Confirm the original files.")
        owner = row["task"]
        lab.binary = exe
        options = dict(channel=ch, session_name="cycle", owner=owner, steer=True, local_decision_limit=48,
                       question="Check this task's guide usage.")
        await lab.run("upgrade", [LIST, command("local")], **options)
        check(status(lab) == ["active", 1, 1, 0], "lost a pre-control checkpoint")
        check_change(root / "upgrade", "local")
        profile = root / "upgrade" / "profile.json"
        try:
            await t.session.inspect(base, lab.project, profile, "--session=cycle", "--review", "--jsonl")
        except RuntimeError as err:
            check("guide_learning" in str(err), "unexpected downgrade failure")
        else:
            raise RuntimeError("obsolete binary silently ignored a new privacy setting")
        await lab.run("fresh", [LIST], **options)
        check(status(lab) == ["local", 1, 1, 0], "obsolete reader changed the active snapshot")
    return dict(count=len(lab.rows), upgraded=True, older_reader_refused=True)


async def cool_once(exe, helper, root):
    lab = j.Lab(exe, root)
    labels = []
    with t.session.transport(root, LIMITS) as ch:
        await publish(lab, ch)
        owner = (await visit(lab, "first", None, ch, "Inspect branch A."))["task"]
        owner = await focus(helper, root / "first/profile.json", lab.project, owner, {}, ch[-1].token)
        await visit(lab, "second", owner, ch, "Inspect branch B.")
        owner = await focus(helper, root / "second/profile.json", lab.project, owner, {}, ch[-1].token, task_count=2)
        options = dict(channel=ch, session_name="cycle", owner=owner, steer=True, local_decision_limit=48)
        for i, topic in enumerate(("Compare branches.", "Check the normal lane.",
                                   "Check all original lines.", "Repeat with whole inputs.")):
            pair = [("fs_read", dict(t.RANGES[0], end_line=4)), ("fs_read", t.RANGES[1])] if i < 2 else t.READS[:2]
            row = await lab.run(f"query-{i}", [p.lookup, pair[0]], additional={1: [pair[1]]},
                                question=f"Review harbor delivery for `HarborRoute`. {topic}", **options)
            offer = card(lab.packets[1], "guide_alternative")
            check(offer["read"] == t.RANGES[0] and not row["approvals"] and not row["writes"], "lost control")
            labels.append(offer.get("recent_original_choices"))
            check(row["renewals"] == (["observed_extension"] if i == 3 else []), "unsolicited plan")
    check(labels == [None, None, 2, None], "downgrade ignored or persisted after other evidence")
    return dict(count=len(lab.rows), choices=labels)


async def released(lab, owner, ch, saved):
    publication = ("project_memory", dict(op="publish", id=saved["id"], expected_revision=1))
    row = await lab.run("approve", [publication], channel=ch, session_name="cycle", owner=owner, steer=True,
                        question="Publish this specific synthetic pointer only.", local_decision_limit=48, publish=True)
    check(row["approvals"] == [["project.memory", True]], "no explicit publication approval")
    receipt = json.loads(t.note_output(lab.root / "approve")[-1]["model_content"])
    check(receipt["state"] == "published" and receipt["note_revision"] == 1, "missing published revision")
    choice = ("project_memory", dict(op="search", query=receipt["memory_id"], limit=1))
    updated = saved["basis"]["plan"]["ranges"]

    def choose(notes):
        result = notes["source_guide"]
        check(result["not_in_request"] == updated and result["read_tool"] == "fs_read", "wrong public pointer")
        return result["read_tool"], result["not_in_request"][0]

    other = await lab.run("fresh-reader", [choice, choose], channel=ch, derive=True,
                          additional={1: [("fs_read", updated[1])]})
    check(other["task"] != owner and other["direct_reads"][0][:3] == [t.PATHS[0], 2, 5]
          and not other["writes"], "no cross-task reread")
    f = lab.project / t.PATHS[0]
    f.write_bytes(f.read_bytes().replace(b"quartz", b"nickel"))
    stale = await lab.run("new-bytes", [choice, *t.READS[:2]], channel=ch)
    check(stale["maintenance"] == 1 and not t.cards(stale, "source_guide"), "stale publication reused")


async def last_request(exe, root):
    results = {}
    for label, cap in (("settled", 12), ("extra", 13), ("denied", 12), ("no-feedback", 13)):
        lab = j.Lab(exe, root / label)
        # Same fixed relay for the publication and reopening the owner.
        with t.session.transport(lab.root, dict(LIMITS, max_requests=cap)) as ch:
            feedback = label != "no-feedback"
            await publish(lab, ch, feedback=feedback)
            first = await visit(lab, "first", None, ch, "Inspect current rules.", feedback=feedback)
            def choose(notes):
                tool, action = command("pause")(notes)
                if label == "denied":
                    action["candidate"] = "0" * 32
                return tool, action

            row = await lab.run("manage", [LIST, choose], session_name="cycle", channel=ch,
                                owner=first["task"], steer=True, local_decision_limit=48,
                                feedback=feedback, question="Pause my contribution to statistics.")
            tools = len(p.names(lab.packets[-1]))
            check(row["delivered"] and row["parent"] == 3 and (tools == 0) == (label == "settled"),
                  "lost final slot or premature reservation " + label)
            check_change(lab.root / "manage", "pause" if label != "denied" else None)
            results[label] = tools
    return dict(count=3 * len(results), last_tools=results)


async def after_withdrawal(exe, root):
    lab = j.Lab(exe, root)
    with t.session.transport(root, LIMITS) as ch:
        published = await publish(lab, ch)
        owner = (await visit(lab, "first", None, ch, "Check this route."))["task"]
        old = await lab.run("withdraw", [("project_memory", dict(t.PUBLISH[1], op="withdraw"))],
                            channel=ch, session_name="publish", owner=published["task"], steer=True,
                            question="Withdraw only the synthetic guide.", withdraw=True)
        check(old["approvals"] == [["project.memory", True]], "missing separate withdrawal")
        options = dict(owner=owner, channel=ch, session_name="cycle", steer=True, local_decision_limit=48)
        await lab.run("forget", [LIST, command("forget")], question="Forget this training sample.", **options)
        check_change(root / "forget", "forget")
        fresh = await lab.run("list", [LIST], question="Check the retained setting.", **options)
        check(status(lab) == ["forgotten", 0, 0, 0] and not p.lead(fresh), "revived a withdrawn head")
    return dict(count=len(lab.rows), withdrawn=True, private_cleanup=True)


async def main(args):
    args.output.mkdir(parents=True)
    cases = {}
    result = dict(binary=digest(args.binary), helper=digest(args.helper), cases=cases)
    cases["controls"] = await controls(args.binary, args.output / "controls")
    for mode in ("normal", "local", "paused", "resumed", "forgotten", "widen", "shrink", "partial", "stale"):
        cases[mode] = await cross_task(args.binary, args.helper, args.output / mode, mode)
    cases["combined"] = await combined(args.binary, args.output / "combined")
    cases["downgrade"] = await cool_once(args.binary, args.helper, args.output / "downgrade")
    cases["budget"] = await last_request(args.binary, args.output / "budget")
    cases["withdrawn"] = await after_withdrawal(args.binary, args.output / "withdrawn")
    if args.base:
        result["base"] = digest(args.base)
        cases["upgrade"] = await upgrade(args.base, args.binary, args.output / "upgrade")
    result["count"] = sum(item["count"] for item in cases.values())
    write_json(args.output / "CONTROL.json", result)
    print("Verified", result["count"], "session calls")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, required=True)
    parser.add_argument("--helper", type=Path, required=True)
    parser.add_argument("--base", type=Path)
    parser.add_argument("--output", type=Path, required=True)
    asyncio.run(main(parser.parse_args()))
