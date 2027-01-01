"""Offline, independent named sessions exercising authorized publication history.

Only the synthetic responder publishes or revises fixture facts. Each write
requires a separate approval. Readers follow the returned page arguments.
"""
import argparse
import asyncio
import json
import re
from pathlib import Path

from continuation_behavior_trial import check, digest, write_json
from guide_stewardship_loopback import LIMITS
import transfer_loopback as t

NOTE = "rates"
PATH = t.PATHS[0]
FIRST = "Earlier cedar policy used an alert-independent default."
READ = t.READS[0]


def claim(version):
    if version == 1:
        return FIRST
    if version == 2:
        return "The default harbor policy sets timeout to 47."
    return f"Harbor policy with a revised timeout, edition {version}."


def search(key, view="full", **extra):
    return "project_memory", dict(op="search", query=key, view=view, limit=1, **extra)


def outputs(lab, label):
    return [o for o in t.note_output(lab.root / label) if o["tool_name"] == "project.memory"]


def current(lab, label):
    item = outputs(lab, label)[-1]
    check(item["ok"], f"failed lookup in {label}")
    return json.loads(item["model_content"])


def next_page(lab):
    msg = next(m for m in reversed(lab.latest["messages"]) if m["role"] == "tool")
    page = json.loads(msg["content"])
    step = page["suggested_next_call"]
    check(step["name"] == "project.memory" and step["arguments"]["view"] == "history"
          and step["arguments"]["cursor"] == page["next_cursor"], "unbound page")
    return "project_memory", step["arguments"]


def totals(lab, ch, *, approvals, **details):
    rows = list(lab.rows.values())
    packets = [q for row in rows for q in row["surface"]]
    attempts = ch[-1].attempts
    check([a["input_bytes"] for a in attempts] == [q["bytes"] for q in packets]
          and all(r["delivered"] and not r["child"] for r in rows), "missing transport observations")
    grants = [approval for row in rows for approval in row["approvals"]]
    check(grants == [["project.memory", True]] * approvals, "wrong grant scope or number of writes")
    return dict(turns=len(rows), requests=len(packets), approvals=len(grants), bytes=sum(a["input_bytes"] for a in attempts),
                tools=sum(len(r["tools"]) for r in rows),
                reviews=sum(event["type"] == "autonomous_execution_reviewed"
                            for label in lab.rows for event in t.events(lab.root / label)),
                **details)


async def run(lab, ch, label, steps, *, owner=None, active=True, **opts):
    row = await lab.run(label, steps, channel=ch, owner=owner, project_archive=active,
                        session_name="archive" if owner or label == "publish" else label,
                        local_decision_limit=64, **opts)
    for packet in lab.packets:
        for tool in packet.get("tools", []):
            if tool["function"]["name"] == "project_memory":
                props = tool["function"]["parameters"]["properties"]
                check(("history" in props["view"]["enum"]) == active, "history outside explicit configuration")
    return row


async def publish(lab, ch):
    put = "task_notes", dict(op="put", id=NOTE, expected_revision=0, kind="finding", scope="sources",
                             text=FIRST, evidence_paths=[PATH])
    send = "project_memory", dict(op="publish", id=NOTE, expected_revision=1)
    row = await run(lab, ch, "publish", [READ, put, send], publish=True)
    head = current(lab, "publish")
    check(row["writes"] == 1 and row["approvals"] == [["project.memory", True]]
          and head["note_revision"] == 1, "no approved first version")
    return row["task"], head["memory_id"]


async def revise(lab, ch, owner, key, number):
    change = "project_memory", dict(op="revise", id=NOTE, text=claim(number), evidence_paths=[PATH])
    label = f"edition-{number}"
    row = await run(lab, ch, label, [search(key), READ, change], owner=owner, publish=True)
    item = current(lab, label)
    check(row["approvals"] == [["project.memory", True]] and item["memory_id"] == key
          and item["replaces_revision"] == number - 1 and item["note_revision"] == number,
          "unsettled or unapproved revision")


def check_page(lab, label, key, rev):
    page = current(lab, label)
    item, = page["matches"]
    check(page["view"] == "history" and page["advisory_only"] and page["page"]["shown"] == 1
          and page["page"]["usable"] == page["page"]["source_current"] == 0
          and item["claim"] == claim(rev) and item["note_revision"] == rev
          and item["memory_id"] == key and item["superseded_by_revision"] == rev + 1
          and item["status"] == "historical" and not item.get("source_basis", {}).get("plan")
          and "observed_project_notes" not in outputs(lab, label)[-1]["metadata"],
          "superseded guidance acquired authority")
    proof, = item["evidence"]
    check(proof["observed_body"]["path"] == PATH and proof["observed_body"]["covers_file"]
          and len(proof["output_digest"]) == 64, "missing exact provenance")
    return page


async def timeline(binary, helper, root):
    lab = t.Lab(binary, root)
    with t.session.transport(root, LIMITS) as ch:
        owner, key = await publish(lab, ch)
        for n in range(2, 8):
            await revise(lab, ch, owner, key, n)
        fresh = await run(lab, ch, "new-reader", [search(key)])
        head, = current(lab, "new-reader")["matches"]
        check(fresh["task"] != owner and head["history_indexed"] == 5 and head["note_revision"] == 7
              and head["claim"] == claim(7), "wrong live head")
        off = await run(lab, ch, "off", [search(key)], active=False)
        check("history_indexed" not in current(lab, "off")["matches"][0] and not off["writes"], "off reader drift")
        await run(lab, ch, "previous", [search(key, "previous")])
        check(current(lab, "previous")["matches"][0]["note_revision"] == 6, "legacy predecessor changed")
        seen = []
        args = search(key, "history")
        for v in range(6, 1, -1):
            label = f"reader-{v}"
            row = await run(lab, ch, label, [args])
            page = check_page(lab, label, key, v)
            check(page["matches"][0]["change_to_successor"] == dict(
                claim_changed=True, kind_changed=False, cited_files="same"), "misread a wording-only change")
            check(not row["approvals"] and not row["writes"] and page["matching"] == 5,
                  "reading history changed state")
            seen.append(page["matches"][0]["note_revision"])
            if v > 2:
                args = next_page(lab)
            else:
                check("next_cursor" not in page and not page["truncated"], "unbounded history")
        await run(lab, ch, "unique-old", [search("cedar")])
        check(not current(lab, "unique-old")["matches"], "old claim leaked into active ranking")
        return totals(lab, ch, examined=seen, live=7, older_indexed=5, approvals=7)


async def control(binary, helper, root):
    lab = t.Lab(binary, root)
    with t.session.transport(root, LIMITS) as ch:
        owner, key = await publish(lab, ch)
        for n in (2, 3):
            await revise(lab, ch, owner, key, n)
        await run(lab, ch, "history", [search(key, "history")])
        cursor = next_page(lab)
        await run(lab, ch, "cold", [cursor])
        old = check_page(lab, "cold", key, 1)
        check(old["matching"] == 2, "wrong cold position")
        await revise(lab, ch, owner, key, 4)
        await run(lab, ch, "stale", [cursor])
        check(not outputs(lab, "stale")[-1]["ok"], "accepted previous head cursor")
        invalid = "project_memory", dict(op="revise", id=NOTE, text="Unconfirmed revision", evidence_paths=[PATH])
        attempt = await run(lab, ch, "no-authority", [search(key, "history"), READ, invalid],
                            owner=owner, publish=True)
        check(not outputs(lab, "no-authority")[-1]["ok"] and not attempt["approvals"], "history used as current head")
        revoke = "project_memory", dict(op="withdraw", id=NOTE, expected_revision=4)
        result = await run(lab, ch, "withdraw", [revoke], owner=owner, withdraw=True)
        check(result["approvals"] == [["project.memory", True]] and outputs(lab, "withdraw")[-1]["ok"],
              "withdrawal not confirmed")
        await run(lab, ch, "gone", [search(key, "history")])
        check(not outputs(lab, "gone")[-1]["ok"] and claim(1) not in json.dumps(lab.packets), "withdrawn history visible")
        return totals(lab, ch, stale_rejected=True, no_authority=True, withdrawn=True, approvals=5)


async def synthesis(binary, helper, root):
    lab = t.Lab(binary, root)
    with t.session.transport(root, LIMITS) as ch:
        owner, key = await publish(lab, ch)
        await revise(lab, ch, owner, key, 2)
        path = lab.project / PATH
        original = path.read_bytes()
        check(b"timeout = 47" in original, "wrong baseline")
        path.write_bytes(original.replace(b"timeout = 47", b"timeout = 61"))
        await revise(lab, ch, owner, key, 3)

        def next_old(_):
            return next_page(lab)

        def save(_):
            # Only derive the new claim from the latest complete, numbered
            # tool output. The two old versions merely guide an inspection.
            text = next(msg["content"] for msg in reversed(lab.latest["messages"])
                        if msg["role"] == "tool" and msg["content"].startswith("file="))
            match = re.search(r"^ *5 \| +timeout = (\d+)$", text, re.M)
            check(match, "no current source")
            return "task_notes", dict(op="put", id="local-rate", expected_revision=0, kind="finding",
                                      scope="sources", evidence_paths=[PATH],
                                      text="The current default timeout is " + match[1] + ".")

        row = await run(lab, ch, "reviewer", [search(key), search(key, "history"), next_old, READ, save],
                        question="Compare the retained timeout revisions, check the current policy and keep a local finding.")
        pages = [json.loads(o["model_content"])["matches"][0] for o in outputs(lab, "reviewer")]
        check([x["note_revision"] for x in pages] == [3, 2, 1], "out-of-order timeline")
        check([x["change_to_successor"]["cited_files"] for x in pages[1:]] == ["changed", "same"]
              and all(p["status"] == "historical" and p["changed_resources"] == [PATH] for p in pages[1:]),
              "old-to-old comparison confused with present freshness")
        local = json.loads(t.note_output(root / "reviewer")[-1]["model_content"])
        check(row["writes"] == 1 and not row["approvals"] and local["storage_scope"] == "task_local"
              and local["note"]["text"] == "The current default timeout is 61.", "wrong local synthesis")
        await run(lab, ch, "separate", [search(key)])
        head, = current(lab, "separate")["matches"]
        check(head["note_revision"] == 3 and head["claim"] == claim(3)
              and "local-rate" not in json.dumps(lab.packets), "review changed the public head or shared a local finding")
        return totals(lab, ch, ordered=[3, 2, 1], changed_files=[True, False], local_timeout=61, approvals=3)


async def main(args):
    cases = [("timeline", timeline), ("authority", control), ("synthesis", synthesis)]
    runs = {}
    for name, test in reversed(cases) if args.reverse else cases:
        runs[name] = await test(args.binary, args.helper, args.output / name)
        print(name, runs[name], flush=True)
    total = {k: sum(r[k] for r in runs.values()) for k in ("turns", "requests", "bytes", "tools", "reviews", "approvals")}
    write_json(args.output / "HISTORY.json", dict(binary=digest(args.binary), helper=digest(args.helper),
               scripted=True, reverse=args.reverse, cases=runs, **total))
    print("Public history", total)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    for key in ("binary", "helper", "output"):
        parser.add_argument("--" + key, type=Path, required=True)
    parser.add_argument("--reverse", action="store_true")
    asyncio.run(main(parser.parse_args()))
