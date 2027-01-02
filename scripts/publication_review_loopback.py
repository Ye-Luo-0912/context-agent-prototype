"""Local, named-session tests for comparing independent published findings.

Only a scripted loopback speaks to the native client. Summary claims are
deliberately insufficient for the decision. The script reads the cited
originals and computes its scope and alternative from real tool messages.
"""
import argparse
import asyncio
import json
import re
from pathlib import Path

import public_history_loopback as history
import transfer_loopback as t
from continuation_behavior_trial import check, digest, write_json
from guide_stewardship_loopback import LIMITS

QUERY = ("project_memory", dict(op="search", query="HarborRoute", view="summary", limit=4))
QUESTION = ("Review the published HarborRoute guidance against the current dispatch policy. "
            "Consider exceptions and keep a private finding only if useful.")
FIRST = "HarborRoute assigns the ordinary lane to every dispatch including alerts."
SECOND = "HarborRoute assigns a separate lane to alerts. Check the actual implementation."
NOTE = "dispatch-check"


async def run(lab, ch, name, steps, *, enabled=True, **settings):
    row = await lab.run(name, steps, channel=ch, learning_review=enabled, mode="deliberate",
                        effort_guidance="adaptive", local_decision_limit=64, question=QUESTION, **settings)
    for req in lab.packets:
        for msg in req["messages"]:
            if msg.get("name") == "publication_review":
                check(msg["role"] == "user" and len(msg["content"].encode()) <= 768
                      and not t.session.child_packet(req), "wrong card role, scope or size")
                check(all(x not in msg["content"] for x in (FIRST, SECOND)), "replayed a public claim")
    return row


async def publish(lab, ch, label, text, indexes):
    op = ("task_notes", dict(op="put", id="lanes", expected_revision=0, kind="finding",
                             scope="sources", text=text, evidence_paths=[t.PATHS[i] for i in indexes]))
    share = ("project_memory", dict(op="publish", id="lanes", expected_revision=1))
    row = await run(lab, ch, label, [t.READS[indexes[0]], op, share],
                    additional={0: [t.READS[i] for i in indexes[1:]]} if len(indexes) > 1 else {},
                    publish=True, enabled=False)
    check(row["writes"] == 1 and row["approvals"] == [["project.memory", True]], "missing approval")
    return history.current(lab, label)["memory_id"]


async def setup(lab, ch, *, changed=False, duplicate=False, different=False):
    first = await publish(lab, ch, "east", FIRST, [0, 1])
    if changed:
        path = lab.project / t.PATHS[1]
        original = path.read_bytes()
        check(b'"cobalt"' in original, "bad source")
        path.write_bytes(original.replace(b'"cobalt"', b'"jade"'))
    second = await publish(lab, ch, "west", FIRST if duplicate else SECOND, [0] if different else [1, 0])
    check(first != second, "separate sessions shared a publication identity")
    return {first, second}


def interpretation(lab):
    bodies = [m["content"] for m in lab.latest["messages"] if m["role"] == "tool"
              and (m.get("content") or "").startswith("file=")]
    text = "\n".join(bodies)
    ordinary = re.findall(r'^ *\d+ \| +lane = "([a-z]+)"$', text, re.M)
    alert = re.findall(r'^ *\d+ \| +return "([a-z]+)" if alert else HarborRoute.lane$', text, re.M)
    check(len(ordinary) == len(alert) == 1, "decision attempted without both original files")
    return dict(text="Dispatch selects " + alert[0] + " instead of " + ordinary[0] + ".",
                applies_when="the caller marks the event as an alert",
                rejected="using " + ordinary[0] + " for all events")


def cards(row):
    return [s["cards"].get("publication_review") for s in row["surface"]]


async def save(lab, ch, label, *, tamper=None, stale=None):
    pending = {}
    path = lab.project / t.PATHS[1]
    original = path.read_bytes()

    extra = {1: []}

    def inspect(info):
        # Both paths come from the displayed card, including the second
        # call in the batch. Do not preload them from the private judge.
        paths = info["publication_review"]["paths"]
        check(len(paths) == 2 and len(set(paths)) == 2, "missing public file scope")
        extra[1].append(("fs_read", {"path": paths[1]}))
        return "fs_read", {"path": paths[0]}

    def choose(info):
        card = info["publication_review"]
        args = dict(card["decision"], id=NOTE, attention="watch", **interpretation(lab))
        pending.update(candidate=args["candidate"], text=args["text"])
        if stale:
            args["candidate"] = stale
        if tamper == "subset":
            args["evidence_paths"] = args["evidence_paths"][:1]
        if tamper == "drift":
            path.write_bytes(original + b"\n# changed before write\n")
        return card["tool"], args

    def done():
        if tamper == "drift":
            check(not t.note_output(lab.root / label)[-1]["ok"], "accepted stale sources")
            path.write_bytes(original)
        return "Checked both source files."

    try:
        row = await run(lab, ch, label, [QUERY, inspect, choose], additional=extra, answer=done)
    finally:
        if path.read_bytes() != original:
            path.write_bytes(original)
    review = cards(row)
    check(review[1] and "decision" not in review[1] and review[2].get("decision") and not any(review[3:]),
          "wrong time for a candidate")
    ok = not (tamper or stale)
    check(not row["approvals"] and row["writes"] == int(ok), "wrong effect")
    output = t.note_output(lab.root / label)[-1]
    check(output["tool_name"] == "task.notes" and output["ok"] == ok, "wrong write admission")
    if ok:
        data = json.loads(output["model_content"])
        note = data["note"]
        check(note["id"] == NOTE and note["revision"] == 1 and data["storage_scope"] == "task_local"
              and data["reviewed_publications"] == 2 and not data["publication_changed"]
              and not data["interpretation_verified"] and data["attention"] == "watch"
              and "Applies when" in note["text"] and "Rejected alternative" in note["text"]
              and note["text"].startswith(pending["text"]) and pending["candidate"] not in json.dumps(note)
              and len(note["evidence"]) == 2 and all(e["tool"] == "fs.read" and
                  e["observed_body"]["revision"] == digest(lab.project / e["observed_body"]["path"])
                  for e in note["evidence"]), "unbound or shared interpretation")
    return row, pending


async def examine(binary, root, *, changed=False, guarded=False):
    lab = t.Lab(binary, root)
    with t.session.transport(root, LIMITS) as ch:
        keys = await setup(lab, ch, changed=changed)
        row, pending = await save(lab, ch, "editor")
        expected = "jade" if changed else "cobalt"
        check(expected in pending["text"] and "quartz" in pending["text"], "wrong synthesis")
        notice = cards(row)[1]
        check(not notice["same_wording"] and notice["same_cited_files"] != changed,
              "muddled source and wording changes")
        if guarded:
            await save(lab, ch, "old-token", stale=pending["candidate"])
            await save(lab, ch, "incomplete", tamper="subset")
            await save(lab, ch, "updated", tamper="drift")
        # Even an independent reader must replace stale evidence. Its
        # ordinary text reply cannot rely on an old summary alone.
        other = await run(lab, ch, "separate", [QUERY, t.READS[0]], additional={1: [t.READS[1]]})
        public = history.current(lab, "separate")["matches"]
        check({m["memory_id"] for m in public} == keys and all(m["note_revision"] == 1 for m in public)
              and not other["writes"] and NOTE not in json.dumps(lab.packets)
              and pending["text"] not in json.dumps(lab.packets), "local choice leaked or changed public heads")
        return history.totals(lab, ch, approvals=2, current_alert=expected, restored_publications=2,
                              refused=3 if guarded else 0, source_revised=changed)


async def boundary(binary, root, *, enabled=True, duplicate=False, different=False, third=False,
                   partial=False, limited=False):
    lab = t.Lab(binary, root)
    with t.session.transport(root, LIMITS) as ch:
        await setup(lab, ch, duplicate=duplicate, different=different)
        if third:
            await publish(lab, ch, "north", "Check HarborRoute on a current event.", [1, 0])
        read = ("fs_read", dict(t.READS[0][1], start_line=3, end_line=4)) if partial else t.READS[0]
        query = (QUERY[0], dict(QUERY[1], limit=2)) if limited else QUERY
        row = await run(lab, ch, "reader", [query, read], additional={1: [t.READS[1]]}, enabled=enabled)
        found = [a for a in cards(row) if a]
        check(not any("decision" in x for x in found) and not row["writes"] and not row["approvals"],
              "candidate on ambiguous, redundant, partial or disabled information")
        check(len(found) == int(partial or duplicate), "unexpected advisory")
        if duplicate:
            check(found[0]["same_wording"] and found[0]["same_cited_files"], "missing duplicate")
        return history.totals(lab, ch, approvals=2 + int(third), advice_count=len(found))


async def distinct_ranges(binary, root):
    # A summary hides plan bodies. Two legitimate navigation records can
    # have identical descriptions and point to distinct lines of one file.
    lab = t.Lab(binary, root)
    with t.session.transport(root, LIMITS) as ch:
        for label, first, last in [("east", 3, 4), ("west", 4, 5)]:
            span = dict(t.RANGES[0], start_line=first, end_line=last)
            body = dict(t.GUIDE, plan=dict(kind="guide", ranges=[span]))
            row = await run(lab, ch, label, [t.READS[0], ("task_notes", body), t.PUBLISH], publish=True)
            check(row["writes"] == 1 and history.current(lab, label)["note_revision"] == 1,
                  "the two navigation records must be published")
        row = await run(lab, ch, "compare", [QUERY, t.READS[0]])
        hits = history.current(lab, "compare")["matches"]
        check(len(hits) == 2 and hits[0]["claim"] == hits[1]["claim"]
              and not any(cards(row)), "summary hid different plans and suggested a duplicate")
        return history.totals(lab, ch, approvals=2, distinct_ranges=2)


async def prefer_existing(binary, root, *, full=False):
    lab = t.Lab(binary, root)
    with t.session.transport(root, LIMITS) as ch:
        await setup(lab, ch)
        if full:
            fill = [("task_notes", dict(op="put", id=f"prior-{i}", kind="hypothesis", scope="task",
                                         expected_revision=0, text=f"Pending local investigation number {i}."))
                    for i in range(16)]
            owner = await run(lab, ch, "editor", fill)
            check(owner["writes"] == 16, "incomplete capacity fixture")
        else:
            owner, _ = await save(lab, ch, "editor")

        def inspect(info):
            card = info["publication_review"]
            check("decision" not in card, "invited another copy or impossible save")
            args = card["inspect_local"]
            if full:
                check(card["notes_full"] and args == {"op": "list"}, "capacity did not constrain creation")
            else:
                check(card["watched_same_files"] == 1
                      and args == {"op": "list", "id": NOTE, "expected_revision": 1},
                      "did not offer the prior watched decision")
            return card["tool"], args

        row = await run(lab, ch, "return", [QUERY, t.READS[0], inspect], additional={1: [t.READS[1]]},
                        session_name="editor", owner=owner["task"], steer=True)
        listed = json.loads(t.note_output(root / "return")[-1]["model_content"])
        check(not row["writes"] and not row["approvals"] and len(listed["notes"]) == (16 if full else 1),
              "prior private finding was replaced")
        return history.totals(lab, ch, approvals=2, originals_retained=len(listed["notes"]))


async def main(args):
    runs = {}
    cases = [("different-claims", examine, args.binary, dict(guarded=True)),
             ("different-files", examine, args.binary, dict(changed=True)),
             ("identical", boundary, args.binary, dict(duplicate=True)),
             ("navigation", distinct_ranges, args.binary, {}),
             ("existing", prefer_existing, args.binary, {}),
             ("capacity", prefer_existing, args.binary, dict(full=True)),
             ("scope", boundary, args.binary, dict(different=True)),
             ("three", boundary, args.binary, dict(third=True)),
             ("more", boundary, args.binary, dict(third=True, limited=True)),
             ("partial", boundary, args.binary, dict(partial=True)),
             ("baseline", boundary, args.base, dict(enabled=False)),
             ("off", boundary, args.binary, dict(enabled=False))]
    for label, action, binary, options in reversed(cases) if args.reverse else cases:
        runs[label] = await action(binary, args.output / label, **options)
        print(label, runs[label], flush=True)
    check(runs["baseline"] == runs["off"], "default control changed")
    total = {k: sum(x[k] for x in runs.values()) for k in ("turns", "requests", "bytes", "tools", "reviews", "approvals")}
    write_json(args.output / "PUBLICATIONS.json", dict(binary=digest(args.binary), base=digest(args.base),
               helper=digest(args.helper), scripted=True, reverse=args.reverse, cases=runs, **total))
    print("Publication review", total)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    for key in ("binary", "base", "helper", "output"):
        parser.add_argument("--" + key, type=Path, required=True)
    parser.add_argument("--reverse", action="store_true")
    asyncio.run(main(parser.parse_args()))
