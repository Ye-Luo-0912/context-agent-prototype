"""New named tasks, revalidated guide outcomes and complementary locations. No supplier."""

import argparse
import asyncio
import json
from pathlib import Path

from continuation_behavior_trial import check, digest, write_json
from decision_paths_loopback import j, p, t
from save_reply_loopback import counts
from selection_transfer_loopback import marked
from verification_cycle_loopback import focus


def outcomes(root, owner):
    for path in sorted(t.checkpoint_state(root).rglob("checkpoint-*.json"), reverse=True):
        raw = path.read_bytes()
        if b'"guide_outcomes"' not in raw:
            continue
        for task in json.loads(raw.split(b"\n", 1)[1])["tasks"]["tasks"]:
            if task["id"] != owner:
                continue
            rows = task["resume"]["task_notes"].get("guide_outcomes", [])
            if not rows:
                continue
            check(len(rows) <= 8 and len({r["turn"] for r in rows}) == len(rows), "unbounded or duplicate history")
            for r in rows:
                check(r["owner"] == owner and not any(s in json.dumps(r) for s in
                      [t.PATHS[0], "HarborRoute", "quartz", "cobalt", "start_line", "end_line"]), "raw data")
            return rows
    return []


async def history(exe, helper, root, before):
    lab = j.Lab(exe, root)
    seen = set()
    owner = last = None
    sequence = []
    short = dict(t.RANGES[0], end_line=4)
    with t.session.transport(root, dict(t.session.LIMITS, max_requests=70, max_input_tokens_total=600000,
                                       max_output_tokens_total=100000)) as channel:
        await lab.run("publish", [marked(0, "3-4"), t.retain("routing"), t.PUBLISH],
                      additional={0: [marked(1, "4-5")]}, publish=True, channel=channel)
        for index, (extra, topic) in enumerate([
            (True, "Inspect the current alert handler."),
            (True, "Validate the timeout."),
            (True, "Inspect the incident route."),
            (False, "Locate the regular lane."),
            (False, "Check only the branch."),
            (False, "What references are currently relevant?"),
        ]):
            if owner:
                owner = await focus(helper, root / last / "profile.json", lab.project, owner, {},
                                    channel[-1].token, task_count=index)
            last = f"lookup-{index}"
            args = t.RANGES[0] if extra else short
            row = await lab.run(last, [p.lookup, ("fs_read", args)], additional={1: [("fs_read", t.RANGES[1])]},
                                derive=extra, channel=channel, owner=owner, steer=bool(index),
                                question=t.FOLLOW + " " + topic, session_name="cycle")
            check(row["task"] not in seen and not row["writes"] and not row["approvals"], "task identity or effect")
            seen.add(row["task"])
            owner = row["task"]
            cards = []
            for req in lab.packets:
                for msg in req["messages"]:
                    if msg.get("name") == "guide_alternative":
                        choice = json.loads(msg["content"])
                        check(msg["role"] == "user" and choice["tool"] in p.names(req)
                              and any(m.get("name") == "source_guide" for m in req["messages"]), "unbound advice")
                        check(choice["read"] == t.RANGES[0], "new or unsupported target")
                        cards.append([choice["matching_tasks"], choice["eligible_tasks"]])
            check(t.one(row, "source_guide")["not_in_request"] == [short, t.RANGES[1]], "public scope modified")
            expected = {2: [[2, 2]], 3: [[2, 2]], 4: [[2, 3]]}
            check(cards == ([] if before else expected.get(index, [])), "vote drift at " + last)
            (saved,) = outcomes(root, owner)
            addition = saved.get("extension")
            check(saved["route"] == "guide", "lookup is not a completed use")
            if extra and not before:
                check(addition == dict(index=0, before=0, after=1, prompted=index == 2), "wrong exposure")
            else:
                check(not addition, "unobserved wider page")
            sequence.append(dict(offer=cards, recorded=addition, reads=len(row["direct_reads"]),
                                 parent=row["parent"], bytes=row["request_bytes"]))
        isolated = await lab.run("separate", [p.lookup], channel=channel)
        check(not t.one(isolated, "source_guide").get("prior")
              and "guide_alternative" not in json.dumps(lab.packets), "private history escaped")
        source = lab.project / t.PATHS[0]
        source.write_bytes(source.read_bytes().replace(b"quartz", b"copper"))
        stale = await lab.run("stale", [t.SEARCH, *t.READS[:2]], session_name="cycle", owner=owner,
                              steer=True, channel=channel, question=t.FOLLOW + " Recheck the edited policy.")
        check(stale["maintenance"] == 1 and "guide_alternative" not in json.dumps(lab.packets),
              "used history from earlier bytes")
    return dict(sequence=sequence, private=True, stale_suppressed=True)


async def merge(exe, root, before):
    lab = j.Lab(exe, root)
    with t.session.transport(root, dict(t.session.LIMITS, max_requests=90, max_input_tokens_total=700000,
                                       max_output_tokens_total=90000)) as ch:
        writers = {}
        for key, first, last in [("start", 3, 4), ("end", 4, 5), ("equal", 3, 4), ("cover", 3, 5),
                                 ("distant", 6, 6)]:
            loc = dict(t.RANGES[0], start_line=first, end_line=last)
            body = dict(t.GUIDE, id=key, plan=dict(kind="guide", ranges=[loc]))
            writers[key] = await lab.run(key, [t.READS[0], ("task_notes", body),
                                        ("project_memory", dict(t.PUBLISH[1], id=key))], publish=True, channel=ch)
            check(writers[key]["writes"] == 1 and ["project.memory", True] in writers[key]["approvals"],
                  "missing publication receipt")
        def query(key):
            (saved,) = [o for o in t.note_output(root / key) if o["tool_name"] == "project.memory" and o["ok"]]
            hit = json.loads(saved["model_content"])
            check(hit["state"] == "published", "wrong public receipt")
            return "project_memory", dict(op="search", query=hit["memory_id"], limit=1)

        pair = [query("start"), query("end")]

        def accept(notes):
            card = notes["lesson_candidate"]
            check(card["source"] == "adjacent_guides" and card["proposal"]["plan"]["ranges"] == [t.RANGES[0]],
                  "not the exact union")
            return card["retain_tool"], dict(card["retain"], reply="Recheck the combined locations.")

        row = await lab.run("offer", pair + [t.READS[0]], channel=ch)
        check(row["renewals"] == ([] if before else ["adjacent_guides"]) and not row["writes"], "implicit change")
        if not before:
            saved = await lab.run("combine", pair + [t.READS[0], accept], channel=ch)
            note = t.local_note(root / "combine")
            check(saved["writes"] == 1 and saved["reviews"] == 1 and not saved["approvals"]
                  and len(note["evidence"]) == 1 and note["basis"]["plan"]["ranges"] == [t.RANGES[0]]
                  and "quartz" not in note["text"], "unverified union")
            for name, key in [("self", "start"), ("same", "equal"), ("contained", "cover"), ("gap", "distant")]:
                trial = await lab.run(name, [pair[0], query(key), t.READS[0]], channel=ch)
                check(not trial["renewals"] and not trial["writes"], "redundant or gapped union " + name)
            narrow = await lab.run("short", pair + [("fs_read", t.RANGES[0])], channel=ch)
            check(not narrow["renewals"], "partial page became primary evidence")
            check(len(t.cards(row, "source_guide")) == 2, "unconfirmed consultation")
    return {k: dict(counts(v), sources=v["renewals"]) for k, v in lab.rows.items()}


async def together(exe, root, before=False):
    from guide_discovery_loopback import GREP
    from decision_paths_loopback import d
    lab = j.Lab(exe, root)
    with t.session.transport(root, dict(t.session.LIMITS, max_requests=96,
                                       max_input_tokens_total=650000, max_output_tokens_total=80000)) as ch:
        await d.seed(lab, channel=ch, session_name="editor")
        policy = lab.project / t.PATHS[0]
        policy.write_bytes(policy.read_bytes().replace(b"quartz", b"copper"))
        a, b = t.READS[:2]
        mixed = [t.SEARCH, a, b, GREP]

        def choose(notes):
            card = notes.get("lesson_candidate", {})
            if card.get("source") != "renewed_guide":
                return None
            return card["retain_tool"], dict(card["retain"], reply=t.current_answer(lab.latest))

        for key, group in [("parallel", mixed), ("last", [GREP, b, a, t.SEARCH]), ("plain", [t.SEARCH, a, b])]:
            r = await lab.run(key, [group[0], choose], additional={0: group[1:]}, channel=ch,
                              answer=lambda: t.current_answer(lab.latest))
            check(r["writes"] == int(not before) and not r["approvals"]
                  and r["parent"] == 3 and r["reviews"] == 1
                  and json.loads(r["answer"]) == dict(t.EXPECTED, lane="copper"), "fresh batch " + key)
            if not before:
                card = t.one(r, "guide_maintenance")
                check(card["current_files_visible"] == 2 and "whole_files" not in card, "stale reread advice")
                note = t.local_note(root / key)
                (out,) = [o for o in t.note_output(root / key) if o["tool_name"] == "task.notes" and o["ok"]]
                check(json.loads(out["model_content"])["retain_complete"] is True, "missing retain receipt")
                check(len(note["evidence"]) == 2 and all(e["tool"] == "fs.read"
                      and e["observed_body"]["covers_file"]
                      and e["observed_body"]["revision"] == digest(lab.project / e["observed_body"]["path"])
                      for e in note["evidence"]), "lookup treated as source")
        if not before:
            for name, group in [
                ("partial", [t.SEARCH, a, ("fs_read", t.RANGES[1])]),
                ("incomplete", [t.SEARCH, a]),
                ("extra", [*mixed, t.READS[3]]),
                ("repeat", [*mixed, a]),
                ("two-lookups", [*mixed, t.SEARCH]),
                ("two-searches", [*mixed, GREP]),
                ("clipped", [t.SEARCH, a, b, ("search_grep", dict(pattern="HarborRoute", limit=1))]),
            ]:
                row = await lab.run(name, [group[0]], additional={0: group[1:]}, channel=ch)
                check(not row["renewals"] and not row["writes"], "ambiguous fresh batch " + name)

            local = await lab.run("local-only", [t.SEARCH, t.retain("rechecked")], additional={0: mixed[1:]},
                                  channel=ch, answer=lambda: t.current_answer(lab.latest))
            (saved,) = [o for o in t.note_output(root / "local-only") if o["tool_name"] == "task.notes" and o["ok"]]
            receipt = json.loads(saved["model_content"])
            check(local["writes"] == 1 and receipt["retain_complete"] and receipt["checkpoint_sequence"]
                  and "candidate is spent" in receipt["guidance"], "ambiguous save state")

            def rate(notes):
                return "task_notes", dict(op="assess_guide", candidate=notes["lesson_candidate"]["candidate"],
                                          verdict="useful")

            saved = await lab.run("correction", [t.SEARCH, rate, choose], additional={0: mixed[1:]},
                                  channel=ch, answer=lambda: t.current_answer(lab.latest))
            old, new = t.cards(saved, "lesson_candidate")
            check(old["candidate"] != new["candidate"] and new.get("correction") and saved["writes"] == 1
                  and not saved["approvals"] and saved["tools"][-2:] == [["task.notes", False], ["task.notes", True]],
                  "missing correction after a refused vote")
            for mode in ("id-only", "with-draft", "no-retry", "unknown", "unrelated-extra"):
                def missing_id(notes):
                    card = notes["lesson_candidate"]
                    token = card["candidate"]
                    if mode == "unknown":
                        token = t.retain(wrong=True)(notes)[1]["candidate"]
                    args = dict(op="retain", candidate=token)
                    if mode == "with-draft":
                        args["reply"] = "DROPPED_SUBMISSION"
                    elif mode == "unrelated-extra":
                        args["evidence_paths"] = t.PATHS[:2]
                    return "task_notes", args

                valid = mode not in ("unknown", "unrelated-extra")
                again = [missing_id if mode == "no-retry" else choose] if valid else []
                r = await lab.run(mode, [t.SEARCH, missing_id, *again], additional={0: mixed[1:]}, channel=ch,
                                  answer=lambda: t.current_answer(lab.latest))
                offered = t.cards(r, "lesson_candidate")
                check(len(offered) == 1 + int(valid) and r["writes"] == int(valid and mode != "no-retry")
                      and r["reviews"] == 1 and not r["approvals"] and "DROPPED_SUBMISSION" not in json.dumps(lab.packets),
                      "inappropriate retry or draft: " + mode)
                if valid:
                    check(offered[1].get("correction") and offered[0]["candidate"] != offered[1]["candidate"],
                          "correction did not retire prior action")
    return {k: dict(counts(v), sources=v["renewals"]) for k, v in lab.rows.items()}


async def main(args):
    args.output.mkdir(parents=True)
    out = {}
    for name, exe in [("base", args.base), ("binary", args.binary)]:
        if exe:
            before = name == "base"
            out[name] = dict(sha256=digest(exe),
                             history=await history(exe, args.helper, args.output / name / "history", before),
                             merge=await merge(exe, args.output / name / "merge", before),
                             together=await together(exe, args.output / name / "together", before))
    write_json(args.output / "CONTROL.json", out)
    print("Verified", {key: (len(v["history"]["sequence"]), len(v["merge"]), len(v["together"]))
                       for key, v in out.items()})


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", required=True, type=Path)
    parser.add_argument("--helper", required=True, type=Path)
    parser.add_argument("--base", type=Path)
    parser.add_argument("--output", required=True, type=Path)
    asyncio.run(main(parser.parse_args()))
