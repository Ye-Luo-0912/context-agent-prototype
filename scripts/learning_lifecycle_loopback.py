"""Opening, correction and interruption checks with a local HTTP responder."""
import argparse
import asyncio
import json
from pathlib import Path

import independent_comparison_loopback as child
import publication_review_loopback as pub
import transfer_loopback as public
from continuation_behavior_trial import check, digest, write_json
from learning_review_loopback import DRAFT, Lab, edit, m, n, route, t, back, snapshot, LIST, LIMITS


def measured(lab, ch, *, stopped=None, **details):
    rows = list(lab.rows.values())
    check([k for k, row in lab.rows.items() if not row["delivered"]] == ([] if stopped is None else [stopped]),
          "unexpected delivery result")
    attempts = ch[-1].attempts
    sizes = [x["bytes"] for row in rows for x in row["surface"]]
    check(sizes == [q["input_bytes"] for q in attempts], "trace and wire differ")
    return dict(turns=len(rows), requests=len(attempts), children=sum(row["child"] for row in rows),
                tools=sum(len(row["tools"]) for row in rows), bytes=sum(sizes),
                undelivered=int(stopped is not None),
                reviews=sum(e["type"] == "autonomous_execution_reviewed"
                            for label in lab.rows for e in t.events(lab.root / label)), **details)


async def rejected(binary, helper, root):
    lab = Lab(binary, root, helper)
    with t.session.transport(root, LIMITS) as ch:
        src = await n.start(lab, ch)
        _, old, _ = await edit(lab, ch, "inspect")
        for name, args in [("stale", dict(stale=old)), ("changed", dict(drift=True)),
                           ("mixed", dict(intervening=True)), ("profile", dict(mode=None))]:
            await edit(lab, ch, name, n.TEST, paired=True, reject=True, **args)
        lab.enabled = False
        await edit(lab, ch, "off", n.TEST, paired=True, reject=True)
        check("proposal" not in snapshot(lab, src), "refused draft left a proposal")
        lab.enabled = True
        await edit(lab, ch, "accept", route.DIRECT)
        await edit(lab, ch, "non-read", route.RETRACT, paired=True, reject=True)
        check("proposal" in snapshot(lab, src), "generic withdrawal bypassed reply restriction")
        await edit(lab, ch, "remove", route.RETRACT)
        return measured(lab, ch, rejected_drafts=6)


async def correction(binary, helper, root):
    lab = Lab(binary, root, helper)
    with t.session.transport(root, LIMITS) as ch:
        src = await n.start(lab, ch)
        await edit(lab, ch, "paired", n.TEST, paired=True)
        await lab.switch(ch)
        wrong = await n.inspect(lab, ch, "wrong", wrong=True)
        await m.life.rate(lab, ch, wrong, "needs_correction")
        await back(lab, ch, src["task"])
        item, _, _ = await edit(lab, ch, "check")
        b = item["decision_balance"]
        check(item["state"] == "counterexample" and item["observations"]["corrected"] == 1
              and b["excluded"] == 1 and b["comparable"] == b["saved"] == 0
              and b["saved_after_edits"] == -2, "corrected answer earned credit")
        await m.life.rate(lab, ch, wrong, "withdrawn", revision=1)
        recovered, _, _ = await edit(lab, ch, "withdraw", route.RETRACT, paired=True)
        check(recovered["observations"]["corrected"] == 0 and recovered["decision_balance"]["saved"] == 1,
              "operator change not reflected")
        await m.life.rate(lab, ch, wrong, "needs_correction", revision=2)
        history, _, _ = await edit(lab, ch, "recheck")
        check("current" not in history and history["decision_balance"]["saved_after_edits"] == -4,
              "retired prediction regained influence or kept withdrawn credit")
        return measured(lab, ch, corrected_before_and_after=True)


async def interrupted(binary, helper, root):
    lab = Lab(binary, root, helper)
    with t.session.transport(root, LIMITS) as ch:
        src = await n.start(lab, ch)

        def choose(cards):
            menu, option, token = route.option(cards)
            check(option.get("reply_with") == n.TEST, "no optional submission")
            return menu["tool"], dict(op="manage_learning", action=n.TEST, candidate=token)

        cancel = ("fs_write", dict(path="blocked.txt", content="never commit"))
        row = await lab.ask(ch, "cancel", [LIST, choose, cancel], answer="", interrupted=True,
                            question=n.question("interrupted"), effort_guidance="adaptive")
        check(not row["delivered"] and not (lab.project / "blocked.txt").exists(), "failed cancellation")
        events = list(t.events(root / "cancel"))
        kinds = [e["type"] for e in events]
        i = kinds.index("guide_learning_changed")
        check(i < kinds.index("checkpoint_durable", i) < kinds.index("turn_cancelled")
              and "assistant_message" not in kinds, "interruption boundary changed")
        item, _, _ = await edit(lab, ch, "restore")
        check(item["current"] == n.TEST and "decision_balance" not in item
              and "work" not in snapshot(lab, src)["grounding"]["split"], "unknown cost treated as zero")
        await edit(lab, ch, "retract", route.RETRACT, paired=True)
        return measured(lab, ch, stopped="cancel", recovered_edit=True, fabricated_balance=False)


async def stale(binary, helper, root):
    lab = public.Lab(binary, root)
    with t.session.transport(root, LIMITS) as ch:
        await pub.setup(lab, ch, changed=True)
        declined = await pub.run(lab, ch, "missing", [pub.QUERY], unconfirmed_source=t.PATHS[1],
                                 unconfirmed_pair=True)
        check(not declined["delivered"] and not declined["writes"], "stale pair supported reply")
        row, _ = await pub.save(lab, ch, "current")
        check(row["delivered"], "new task did not recover with direct evidence")
        return measured(lab, ch, stopped="missing", replaced_with_originals=True)


async def independent(binary, helper, root):
    from decision_paths_loopback import p
    lab = public.Lab(binary, root)
    with t.session.transport(root, LIMITS) as ch:
        await pub.setup(lab, ch)

        def ask(cards):
            check("decision" in cards["publication_review"], "no comparison before consultation")
            return child.compare(json.loads(t.current_answer(lab.latest)))

        row = await pub.run(lab, ch, "consult", [pub.QUERY, t.READS[0], ask],
                            additional={1: [t.READS[1]], 3: child.d.STEPS[1:]},
                            child=True, child_reads=child.d.STEPS[:1], child_reply=json.dumps(child.report(wrong=True)),
                            answer=lambda: p.verified_excerpt_answer(lab))
        child.assert_blind(lab.packets)
        token = pub.cards(row)[2]["decision"]["candidate"]
        for packet in lab.packets:
            if t.session.child_packet(packet):
                body = json.dumps(packet)
                check(all(word not in body for word in ("publication_review", "decision_balance",
                      DRAFT, token, pub.FIRST, pub.SECOND)), "private parent context crossed review")
        check(row["child"] == 2 and not row["approvals"] and not row["writes"]
              and json.loads(row["answer"]) == t.EXPECTED, "child overruled source evidence")
        return measured(lab, ch, independent_calls=2, graded_fields=3)


async def renew(binary, helper, root, *, enabled=True):
    """Same local finding, changed caller, and a fresh check after another restart."""
    lab = public.Lab(binary, root)
    with t.session.transport(root, LIMITS) as ch:
        await pub.setup(lab, ch)
        author, previous = await pub.save(lab, ch, "editor")
        changed = lab.project / t.PATHS[1]
        changed.write_bytes(changed.read_bytes().replace(b'"cobalt"', b'"bamboo"'))
        owner = dict(session_name="editor", owner=author["task"], steer=True, enabled=enabled)

        def recheck(info):
            alert = info["memory_watch"]
            offered = {s["function"]["name"] for s in lab.latest["tools"]}
            check(alert["id"] == pub.NOTE and alert["stage"] == "inspect_sources"
                  and alert["changed"] == [t.PATHS[1]] and alert["note_tool"] in offered,
                  "watch lost the exact note or its current tool name")
            if enabled:
                plan = alert["original_files"]
                check(plan["read_tool"] in offered and plan["paths"] == sorted(t.PATHS[:2]),
                      "watch missed an unchanged prerequisite")
                extra[0].append((plan["read_tool"], {"path": plan["paths"][1]}))
                return plan["read_tool"], {"path": plan["paths"][0]}
            check("original_files" not in alert, "unwanted watch plan")
            return alert["note_tool"], alert["inspect_note"]

        def decide(info):
            watch = info["memory_watch"]
            check(watch["stage"] == "review_revision" and watch["expected_revision"] == 1,
                  "review before both reads")
            args = (watch["decision"] if enabled else
                    dict(op="decision", scope="sources", id=pub.NOTE, expected_revision=1,
                         attention="watch", evidence_paths=watch["evidence_paths"]))
            return watch["note_tool"], dict(args, **pub.interpretation(lab))

        def from_listing(_):
            listing = json.loads(t.note_output(root / "renew")[-1]["model_content"])
            row, = listing["notes"]
            check(row["note"]["revision"] == 1 and row["validity"] == "source_changed", "wrong recheck")
            first, second = [e["observed_body"]["path"] for e in row["note"]["evidence"]]
            extra[1].append(("fs_read", {"path": second}))
            return "fs_read", {"path": first}

        calls = [recheck] if enabled else [recheck, from_listing]
        # Populate both file arguments only when the relevant packet arrives.
        extra = {len(calls) - 1: []}
        row = await pub.run(lab, ch, "renew", [*calls, decide], additional=extra, **owner)
        events = t.note_output(root / "renew")
        note = json.loads(events[-1]["model_content"])["note"]
        check(row["writes"] == 1 and not row["approvals"] and note["revision"] == 2
              and "bamboo" in note["text"] and "cobalt" not in note["text"]
              and previous["text"] != note["text"] and len(note["evidence"]) == 2,
              "stale finding or evidence")
        for q in lab.packets:
            for msg in q["messages"]:
                if msg.get("name") == "memory_watch":
                    check(msg["role"] == "user" and len(msg["content"].encode()) <= 1024
                          and "cobalt" not in msg["content"], "invalidated claim in watch")
        restored = await pub.run(lab, ch, "restore", [("task_notes", dict(op="list", id=pub.NOTE))], **owner)
        listing = json.loads(t.note_output(root / "restore")[0]["model_content"])
        latest, = listing["notes"]
        check(latest["note"] == note and latest["validity"] == "sources_unchanged"
              and not any("memory_watch" in q["cards"] for q in restored["surface"]),
              "wrong restored revision or stale prompt")
        return measured(lab, ch, revised=2, originals=2, revision_work=dict(
            requests=row["parent"], bytes=sum(q["bytes"] for q in row["surface"]), tools=len(row["tools"])))


async def explicit(binary, helper, root):
    return await renew(binary, helper, root, enabled=False)


async def main(args):
    labels = [("rejected", rejected), ("correction", correction), ("cancel", interrupted),
              ("stale", stale), ("independent", independent), ("renew", renew), ("explicit", explicit)]
    runs = {}
    for label, test in reversed(labels) if args.reverse else labels:
        runs[label] = await test(args.binary, args.helper, args.output / label)
        print(label, runs[label], flush=True)
    scoped = runs["renew"]["revision_work"]
    listed = runs["explicit"]["revision_work"]
    check(scoped["requests"] + 1 == listed["requests"] and scoped["bytes"] < listed["bytes"],
          "full source set did not remove one listing round")
    totals = {k: sum(x[k] for x in runs.values())
              for k in ("turns", "requests", "children", "bytes", "tools", "reviews", "undelivered")}
    write_json(args.output / "LIFECYCLE.json", dict(binary=digest(args.binary), helper=digest(args.helper),
               scripted=True, reverse=args.reverse, cases=runs, **totals))
    print("Lifecycle", totals)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    for key in ("binary", "helper", "output"):
        parser.add_argument("--" + key, type=Path, required=True)
    parser.add_argument("--reverse", action="store_true")
    asyncio.run(main(parser.parse_args()))
