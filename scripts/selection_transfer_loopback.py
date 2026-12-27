"""In-process responders, real named sessions. No external service or paid calls.

Model choices are scripted. Compare source coverage, the actions available to
the model and actual transfer between tasks. Do not credit this as adoption.
"""

import argparse
import asyncio
import json
from pathlib import Path

from continuation_behavior_trial import check, digest, write_json
from decision_paths_loopback import d, j, mark, p, seed_crowded, summary, t


def marked(i, lines, extend=False):
    values = ["extend", lines] if extend else [lines]
    return "fs_read", {"path": t.PATHS[i], "keep_lines": values}


def seed(project):
    t.seed(project)
    # Leave the actual target lines unchanged. Charge full request bytes,
    # including advisory messages, schemas and any extra reply reviews.
    for path in t.PATHS[:2]:
        padding = "".join(f"# unrelated delivery example {i:02d}\n" for i in range(25))
        (project / path).write_bytes((t.FILES[path] + padding).encode())
    (project / "wide.py").write_bytes(("#" + "w" * 3999 + "\n").encode())
    (project / "many.py").write_bytes(("# spare\n" * 63).encode())


def excerpts(req):
    pages = []
    for m in req["messages"]:
        body = m.get("content") or ""
        if m["role"] != "tool" or not body.startswith("file="):
            continue
        path = json.JSONDecoder().raw_decode(body[5:])[0]
        first = body.splitlines()[0]
        if " excerpt=" in first:
            pages.append([path, first.split(" excerpt=", 1)[1]])
    return pages


async def selection(binary, root, baseline):
    lab = j.Lab(binary, root, seed)
    rows = {}
    first = marked(0, "3-5")
    second = marked(1, "4-5", True)
    third = marked(2, "this", True)
    pair = [[t.PATHS[0], "3-5"], [t.PATHS[1], "4-5"]]

    async def run(label, steps, **opts):
        r = await lab.run(label, steps, **opts)
        check(not r["writes"] and not r["approvals"], "a display choice wrote a note or approved a call")
        selected = lab.statuses(label)
        packet = lab.packets[len(steps)]
        rows[label] = dict(summary(r), selections=selected, excerpts=excerpts(packet))
        check(all(m["role"] == "user" for q in lab.packets for m in q["messages"]
                  if m.get("name") == "read_selection"), "elevated selection receipt")
        return selected, r

    for label, pick in [("replace", marked(1, "4-5")), ("repeat-paths", t.PICK)]:
        _, r = await run(label, [first, pick, t.READS[2]], derive=True)
        check(rows[label]["excerpts"] == (pair[1:] if label == "replace" else pair), "old selection drift")
        check(len(r["direct_reads"]) == 3, "unexpected reads")
    if baseline:
        return rows
    status, r = await run("extend", [first, second, t.READS[2]], derive=True)
    check(status[1].get("carried_files") == 1 and status[1]["selected_files"] == 2, "lost prior range")
    check(rows["extend"]["excerpts"] == pair, "both ranges must survive into the next packet")
    check(t.one(r, "lesson_candidate")["proposal"]["plan"]["ranges"] == t.RANGES, "wrong local option")
    check(rows["extend"]["tools"] == rows["repeat-paths"]["tools"], "extra tool use")
    check(len({item["core_schemas"] for item in r["surface"] if item.get("keep")}) == 1,
          "unstable core schemas")
    status, _ = await run("batch", [first, second], additional={1: [third]})
    check(status[1].get("pending_batch") and status[2].get("carried_files") == 1
          and status[2]["selected_files"] == 3, "joint extension lost or applied early")

    for label, prior, sibling, last, opts in [
        ("no-view", [], [], second, {}),
        ("cleared", [first, ("fs_read", {"path": t.PATHS[2], "keep_lines": []})], [], second, {}),
        ("old-mode", [first], [], second, {"mode": "adaptive"}),
        ("duplicate", [first], [], marked(0, "5", True), {}),
        ("bad-line", [first], [], marked(1, "900", True), {}),
        ("outside-page", [first], [], ("fs_read", {**t.RANGES[1], "keep_lines": ["extend", "2"]}), {}),
        ("bytes", [first], [], ("fs_read", {"path": "wide.py", "keep_lines": ["extend", "this"]}), {}),
        ("lines", [first], [], ("fs_read", {"path": "many.py", "keep_lines": ["extend", "this"]}), {}),
        ("bad-sibling", [first], [marked(2, "9", True)], second, {}),
        ("mixed-modes", [first], [marked(2, "1")], second, {}),
        ("unmarked", [first], [t.READS[2]], second, {}),
        ("failed-read", [first], [("fs_read", {"path": "absent.py", "keep_lines": ["extend", "1"]})],
         second, {}),
    ]:
        status, r = await run(label, prior + [last, t.READS[3]], additional={len(prior): sibling}, **opts)
        changes = status[len(prior):-1]
        check(changes and not any(x.get("applied") for x in changes), "invalid update: " + label)
        check(all(ok for tool, ok in r["tools"]) or label == "failed-read", "selection spoiled a valid read")
        if label not in ("no-view", "cleared", "duplicate"):
            check(rows[label]["excerpts"] == pair[:1], "previous selection lost: " + label)
    return rows


def save_local(notes):
    item = notes.get("lesson_candidate")
    if not item:
        return None
    check(item["source"] == "renewed_guide", "wrong candidate")
    args = item["retain"]
    check(args["op"] == "retain" and args["candidate"] == item["candidate"], "unbound carryover")
    return item["retain_tool"], args


async def renewal(binary, root):
    lab = j.Lab(binary, root, seed_crowded)
    first = marked(0, "3-5")
    second = marked(1, "4-5", True)
    other = marked(1, "4-5")
    expected = dict(t.EXPECTED, lane="copper")
    with t.session.transport(root, dict(t.session.LIMITS, max_requests=120,
                                        max_input_tokens_total=900000, max_output_tokens_total=100000)) as ch:
        writer = await d.seed(lab, channel=ch, session_name="editor")
        policy = lab.project / t.PATHS[0]
        policy.write_bytes(t.FILES[t.PATHS[0]].replace("quartz", "copper").encode())

        async def run(name, steps, **opts):
            return await lab.run(name, [t.SEARCH, *steps], channel=ch, **opts)

        def current():
            return t.current_answer(lab.latest)

        for label, actions, more in [
            ("skip", [first, second], {}),
            ("joint-skip", [first], {1: [other]}),
            ("reversed", [other, marked(0, "3-5", True)], {}),
            ("bad-range", [first, marked(1, "400", True)], {}),
        ]:
            r = await run(label, actions, additional=more, answer=current)
            mark(r, expected)
            check(not r["writes"] and not r["approvals"], "saving was not optional")
            check(bool(r["renewals"]) == (label != "bad-range"), "unusable selection suggested")
            check(not any(pair[0] == t.PATHS[0] for q in lab.packets for pair in excerpts(q)),
                  "lost the whole replacement for a stale project source")

        for label, steps, opts in [
            ("selected-subset", [first, other], {}),
            ("one-mark", [first, t.READS[1]], {}),
            ("non-member", [first, marked(2, "2", True)], {}),
            ("narrow-sibling", [first, ("fs_read", {**t.RANGES[1], "keep_lines": ["extend", "this"]})], {}),
            ("unconfirmed", [("fs_read", {**t.RANGES[0], "keep_lines": ["this"]})],
             {"unconfirmed_source": t.PATHS[0], "unconfirmed_range": (3, 5)}),
        ]:
            r = await run(label, steps, **opts)
            check(not r["writes"] and not r["renewals"], "suggested a partial revision: " + label)
        prior = []

        def accept(notes):
            action = save_local(notes)
            check(action is not None, "no offered local action")
            prior.append(action)
            return action

        saved = await run("save", [first, second, accept], answer=current)
        mark(saved, expected)
        check(saved["writes"] == 1 and not saved["approvals"], "wrong local write")
        note = t.local_note(root / "save")
        check(note["basis"]["plan"]["ranges"] == t.RANGES, "locations overwritten by first occurrence")
        check("copper" not in note["text"] and "quartz" not in note["text"], "answer copied into navigation")
        check(all(e["tool"] == "fs.read" and e["observed_body"]["covers_file"]
                  and e["observed_body"]["revision"] == digest(lab.project / e["observed_body"]["path"])
                  for e in note["evidence"]), "lost current evidence")
        replay = await run("replay", [first, second, prior[0]])
        check(replay["tools"][-1] == ["task.notes", False] and not replay["writes"], "token replay")
        withdrawn = await lab.run(
            "withdraw", [("project_memory", {"op": "withdraw", "id": "routing", "expected_revision": 1})],
            session_name="editor", owner=writer["task"], withdraw=True, channel=ch,
        )
        check(withdrawn["tools"] == [["project.memory", True]], "withdrawal failed")
        withheld = await lab.run("private", [p.find], channel=ch)
        check(not p.lead(withheld) and not t.cards(withheld, "guide_choice"), "local note escaped")
        share = await lab.run(
            "share", [("project_memory", {"op": "publish", "id": prior[0][1]["id"], "expected_revision": 1})],
            session_name="save", owner=saved["task"], channel=ch, publish=True,
        )
        check(share["tools"] == [["project.memory", True]]
              and ["project.memory", True] in share["approvals"], "publication not approved")

        batch = []

        def consult(notes):
            card = notes["source_guide"]
            check(card["not_in_request"] == t.RANGES, "old locations reappeared")
            batch.append((card["read_tool"], card["not_in_request"][1]))
            return card["read_tool"], card["not_in_request"][0]

        peer = await lab.run(
            "reuse", [p.lookup, consult], question=t.FOLLOW, additional={1: batch}, channel=ch, answer=current,
        )
        mark(peer, expected)
        check(peer["task"] != saved["task"] and len(peer["hits"]) == 1, "no distinct consumer")
        check(len(peer["direct_reads"]) == 2 and peer["numbered_lines"] == 5, "did not read the new locations")
        used = p.checkpoint_rows(root, peer["task"])
        check(len(used) == 1 and used[0]["route"] == "guide", "discovery counted as adoption")
    return {k: summary(v) for k, v in lab.rows.items()}


async def main(args):
    args.output.mkdir(parents=True)
    report = {}
    if args.base:
        report["base"] = dict(sha256=digest(args.base), cases=await selection(args.base, args.output / "base", True))
    cases = {
        "selection": await selection(args.binary, args.output / "selection", False),
        "renewal": await renewal(args.binary, args.output / "renewal"),
    }
    report["binary"] = dict(sha256=digest(args.binary), cases=cases)
    write_json(args.output / "CONTROL.json", report)
    print("Verified", {k: len(v) for k, v in cases.items()})


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", required=True, type=Path)
    parser.add_argument("--base", type=Path)
    parser.add_argument("--output", required=True, type=Path)
    asyncio.run(main(parser.parse_args()))
