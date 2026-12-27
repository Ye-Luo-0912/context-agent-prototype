"""Scripted controls for short searches, mixed lookups and constrained child repair."""

import argparse
import asyncio
import json
from pathlib import Path

from continuation_behavior_trial import check, digest, write_json
from decision_paths_loopback import d, independent, j, p, t
from save_reply_loopback import action, counts

GREP = "search_grep", {"pattern": "HarborRoute", "limit": 50}
NO_MATCH = "search_grep", {"pattern": "HarborRoute", "path_pattern": ".*[.]txt$"}
CONTROL = "capability_manage", {"op": "load", "name": "fs.list"}
A, B = t.READS[:2]


def tally(lab):
    return {name: dict(counts(row), candidates=row["renewals"], maintenance=row["maintenance"])
            for name, row in lab.rows.items()}


async def searched(binary, root, before):
    lab = j.Lab(binary, root)

    async def pair(key, steps, more, offer=False, **kw):
        row = await lab.run(key, steps, additional=more, **kw)
        check(row["renewals"] == (["observed_guide"] if offer else []), "search eligibility: " + key)
        check(not row["approvals"] and row["writes"] == int(action in steps), "implied publication")
        return row

    steps = [GREP, ("capability_manage", dict(op="search", query="file lines")), CONTROL]
    same = {0: [NO_MATCH], 1: [("search_grep", {"pattern": ".*", "path_pattern": "^[a-z]+[.]py$"})], 2: [A, B]}
    await pair("after-discovery", steps, same, not before, derive=True)
    if before:
        return tally(lab)
    saved = await pair("save", [*steps, action], same, True, derive=True)
    check(saved["parent"] == 5 and saved["reviews"] == 1, "extra answer round")
    note = t.local_note(root / "save")
    check([e["tool"] for e in note["evidence"]] == ["fs.read", "fs.read"], "search supplied evidence")
    check([r["end_line"] for r in note["basis"]["plan"]["ranges"]] == [5, 5], "lost caller")
    await pair("skip", [GREP, A], {1: [B]}, True, derive=True)
    await pair("unrelated", [("search_grep", dict(pattern="lane")), A], {1: [B]})
    await pair("truncated", [("search_grep", dict(pattern="HarborRoute", limit=1)), A], {1: [B]})
    await pair("partial", [GREP, ("fs_read", t.RANGES[0])], {1: [B]})
    await pair("one", [GREP, A], {})
    await pair("no-search", [A], {0: [B]})
    await pair("duplicate", [GREP, A], {1: [A, B]})
    await pair("explicit-clear", [GREP, ("fs_read", dict(path=t.PATHS[0], keep_lines=[]))], {1: [B]})
    await pair("legacy", [GREP, A], {1: [B]}, mode="adaptive")
    return tally(lab)


async def changed(binary, root, before):
    lab = j.Lab(binary, root)
    with t.session.transport(root, dict(t.session.LIMITS, max_requests=64,
                                       max_input_tokens_total=500000, max_output_tokens_total=60000)) as ch:
        await d.seed(lab, channel=ch, session_name="author")
        file = lab.project / t.PATHS[0]
        file.write_bytes(file.read_bytes().replace(b"quartz", b"copper"))

        async def lookup(name, group, expected, *, save=False, partial=False):
            read = ("fs_read", t.RANGES[0]) if partial else A
            steps = [group[0], read]
            if partial:
                # Only the later whole read can clear the stale-file
                # delivery guard. It cannot repair the earlier proposal.
                steps.append(A)
            if save:
                steps.append(action)
            row = await lab.run(name, steps, additional={0: group[1:], 1: [B]}, channel=ch,
                                answer=lambda: t.current_answer(lab.latest))
            check(row["maintenance"] == int(expected) and not t.cards(row, "source_guide"),
                  "incorrect mixed lookup: " + name)
            check(row["renewals"] == (["renewed_guide"] if expected and not partial else []),
                  "wrong renewal: " + name)
            check(not row["approvals"] and row["writes"] == int(save), "renewal auto-approved")
            if save:
                note = t.local_note(root / name)
                check(any(e["observed_body"]["revision"] == digest(file) for e in note["evidence"])
                      and json.loads(row["answer"]) == dict(t.EXPECTED, lane="copper"), "used stale version")

        await lookup("mixed", [GREP, t.SEARCH], not before)
        if not before:
            await lookup("reversed", [t.SEARCH, GREP], True, save=True)
            await lookup("incomplete", [GREP, t.SEARCH], True, partial=True)
            await lookup("query-twice", [t.SEARCH, t.SEARCH], False)
            await lookup("unrelated", [CONTROL, t.SEARCH], False)
            await lookup("no-hits", [NO_MATCH, t.SEARCH], False)
            await lookup("three", [GREP, t.SEARCH, GREP], False)
            await lookup("short-search", [("search_grep", dict(pattern="HarborRoute", limit=1)), t.SEARCH], False)
    return tally(lab)


async def reserve(binary, root, before):
    lab = j.Lab(binary, root)
    wide = independent(review=dict(intent="independent", targets=[
        dict(path=path, start_line=1, end_line=5) for path in t.PATHS[:2]
    ]))
    for cap in ([6] if before else [6, 7]):
        enough = cap == 7
        steps = [A, wide]
        batch = {0: [B]}
        if enough:
            steps.append(independent())
            batch[3] = d.STEPS[1:]
        row = await lab.run("cap-" + str(cap), steps, child=True, child_reads=d.STEPS[:1],
                            additional=batch, child_reply=json.dumps(dict(claims=d.VALID["claims"], open=[])),
                            answer=lambda: p.verified_excerpt_answer(lab), cap=dict(max_requests=cap))
        scope = next(json.loads(m["content"]) for m in lab.packets[2]["messages"] if m.get("name") == "research_scope")
        check(row["tools"][2] == ["research.request", False] and row["child"] == 2 * int(enough),
              "wrong dispatch after refusal")
        check(("Independent review no longer fits" in scope["guidance"]) == (not enough and not before),
              "obsolete repair guidance")
        if enough:
            check("end_line <= start_line + 2" in scope["guidance"]
                  and t.one(row, "research_check")["all_excerpts"], "did not offer a valid repair")
        else:
            check(scope["collect_only"] and not t.cards(row, "research_check"), "implied child judgment")
        check(row["parent"] + row["child"] <= cap and json.loads(row["answer"]) == t.EXPECTED,
              "overran parent reserve")
    return tally(lab)


async def correct_action(binary, root, before):
    lab = j.Lab(binary, root)
    with t.session.transport(root, dict(t.session.LIMITS, max_requests=80,
                                       max_input_tokens_total=750000, max_output_tokens_total=80000)) as ch:
        await d.seed(lab, channel=ch, session_name="author")
        file = lab.project / t.PATHS[0]
        file.write_bytes(file.read_bytes().replace(b"quartz", b"copper"))
        for key in (["baseline"] if before else [
            "submit", "skip", "twice", "expired", "foreign", "siblings", "defer", "retire", "reset"
        ]):
            seen = []
            opted = key not in {"baseline", "foreign", "siblings", "defer", "retire", "reset"}

            def assess(notes):
                offer = notes["lesson_candidate"]
                seen.append(offer)
                token = offer["candidate"] if key != "foreign" else t.retain(wrong=True)(notes)[1]["candidate"]
                verdict = key if key in {"defer", "retire", "reset"} else "useful"
                return "task_notes", dict(op="assess_guide", verdict=verdict, candidate=token)

            def choose(notes):
                if key == "twice":
                    return assess(notes)
                if key == "expired":
                    return "task_notes", seen[0]["retain"]
                if key == "submit":
                    fresh = notes["lesson_candidate"]
                    return fresh["retain_tool"], dict(fresh["retain"], reply=t.current_answer(lab.latest))
                return None

            additions = {1: [B]}
            if key == "siblings":
                additions[2] = [t.READS[3]]
            row = await lab.run(key, [t.SEARCH, A, assess, choose], additional=additions, channel=ch,
                                answer=lambda: t.current_answer(lab.latest))
            offers = t.cards(row, "lesson_candidate")
            check(len(offers) == 1 + int(opted), "unexpected invitation after " + key)
            check(row["writes"] == int(key == "submit") and not row["approvals"] and row["reviews"] == 1
                  and json.loads(row["answer"]) == dict(t.EXPECTED, lane="copper"), "wrong effect: " + key)
            if opted:
                old, fresh = offers
                check(old["proposal"] == fresh["proposal"] and "op" not in fresh["proposal"]
                      and fresh.get("correction") and old["candidate"] != fresh["candidate"]
                      and fresh["candidate"] == fresh["retain"]["candidate"]
                      and old["retain"]["id"] != fresh["retain"]["id"], "stale token or drift")
            if key == "submit":
                check(row["parent"] == 5 and row["tools"][-2:] == [["task.notes", False], ["task.notes", True]],
                      "not a new decision")
                check(t.local_note(root / key)["id"] == offers[1]["retain"]["id"], "wrong guide")
            if key in ("expired", "twice"):
                check(row["tools"][-1] == ["task.notes", False], "reused an old action")
    return tally(lab)


async def main(args):
    args.output.mkdir(parents=True)
    records = {}
    for mode, exe in [("before", args.before), ("binary", args.binary)]:
        if not exe:
            continue
        record = records[mode] = {"sha256": digest(exe)}
        for exercise in (searched, changed, reserve, correct_action):
            key = exercise.__name__.replace("_", "-")
            record[key] = await exercise(exe, args.output / mode / key, mode == "before")
    write_json(args.output / "CONTROL.json", records)
    print("Verified", {k: sum(len(rows) for key, rows in v.items() if key != "sha256") for k, v in records.items()})


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", required=True, type=Path)
    parser.add_argument("--before", type=Path)
    parser.add_argument("--output", required=True, type=Path)
    asyncio.run(main(parser.parse_args()))
