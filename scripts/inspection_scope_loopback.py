"""Offline native comparisons for the three observed decision boundaries."""

import argparse
import asyncio
import json
from pathlib import Path

from decision_paths_loopback import a, check, d, independent, j, mark, p, summary, t

LOCAL = ("task_notes", {"op": "list"})
SEARCH = ("search_grep", {"limit": 50, "path": ".", "pattern": a.SYMBOL})


async def scope(binary, root, before):
    lab = j.Lab(binary, root)
    await d.seed(lab)
    cur = lab.project / t.PATHS[0]
    cur.write_bytes(t.FILES[t.PATHS[0]].replace("quartz", "copper").encode())
    for name, batch in [
        ("alone", [LOCAL]),
        ("joint", [SEARCH, LOCAL]),
        ("reverse", [LOCAL, SEARCH]),
        ("different", [LOCAL, ("search_grep", {"pattern": "ExpiredRoute"})]),
        ("other-read", [LOCAL, t.READS[2]]),
        ("too-late", [SEARCH, LOCAL]),
        ("earlier", [SEARCH, LOCAL]),
        ("filtered", [("task_notes", {"op": "list", "id": "does-not-exist"})]),
    ]:
        cap = 3 if name == "too-late" else 6
        shown = []

        def local(_driver, n, body, *, batch=batch, shown=shown):
            req = json.loads(body)
            notes = a.cards(req)
            if n == 1:
                return p.script_response(batch, n)
            if n == 2 and (card := notes.get("guide_choice")):
                shown.append(card)
                return p.script_response([(card["lookup_tool"], card["lookup"])], n)
            if n == 3 and shown and (stale := notes.get("guide_maintenance")):
                return p.script_response([(stale["read_tool"], q) for q in stale["whole_files"]], n)
            answer = t.current_answer(req) if n >= 4 and shown else "Unconfirmed."
            return p.script_response([], n, answer)

        row = await lab.run(
            name,
            [],
            mode="adaptive" if name == "earlier" else "deliberate",
            cap={"max_requests": cap},
            delegate=local,
        )
        expect = not before and name in ("alone", "joint", "reverse")
        check(
            len(shown) == int(expect) and len(t.cards(row, "guide_choice")) == int(expect),
            "unexpected scope prompt " + name,
        )
        check(not row["approvals"] and not row["writes"], "unauthorized action")
        if expect:
            tag = shown[0]
            check(
                tag["basis"] == "empty_task_list" and tag["lookup"] == p.lead(row)["lookup"],
                "wrong project or active head",
            )
            if len(batch) == 2:
                check(
                    tag["read_tool"] == "fs_read"
                    and sorted(q["path"] for q in tag["matches"]) == sorted(t.PATHS[:2]),
                    "candidate path outside the search",
                )
            else:
                check("matches" not in tag, "invented paths without a search")
            check(
                len(row["hits"]) == 1 and row["hits"][0][0] == "source_changed",
                "unconfirmed stale record used",
            )
            check(
                row["maintenance"] == 1 and row["tools"].count(["fs.read", True]) == 2,
                "fresh originals not requested",
            )
            mark(row, dict(t.EXPECTED, lane="copper"))
    return lab.rows


async def rejection(binary, root, before):
    lab = j.Lab(binary, root)

    def local(_driver, n, body):
        req = json.loads(body)
        if n == 1:
            return p.script_response([p.find(a.cards(req))], n)
        if n == 2:
            return p.script_response([("read", {"path": a.MARKER}), ("read", {"path": "guessed.py"})], n)
        if n == 3:
            offer = a.cards(req)["evidence_pace"]
            return p.script_response([(offer["tool"], q) for q in offer["choose"]], n)
        return p.script_response([], n, t.current_answer(req))

    row = await lab.run("both", [], delegate=local, cap={"max_requests": 4})
    mark(row)
    offer = a.cards(lab.packets[2])["evidence_pace"]
    check(
        offer["tool"] == "fs_read" and offer["tool_rounds_before_reply_at_most"] == 1,
        "reply was not reserved",
    )
    check(not any(x in json.dumps(lab.packets) for x in [a.MARKER, "guessed.py"]), "guesses escaped")
    check((offer["tool"] in offer["guidance"]) != before, "wrong function indication")
    check(not p.names(lab.packets[-1]), "unexpected final tools")
    return lab.rows


async def findings(binary, root, before):
    lab = j.Lab(binary, root)
    # Sizes only. No model responses, task text or live provider data.
    for label, claim_sizes, open_sizes in [
        ("observed-size", [121, 272], [193, 271]),
        ("boundary", [160, 161], [160, 161]),
        ("open", [80, 90], [42]),
        ("complete", [80, 90], []),
        ("long-both", [192, 166], []),
    ]:
        claims = [
            [*q[:3], char * n] for q, char, n in zip(d.VALID["claims"], ["x", "z"], claim_sizes, strict=True)
        ]
        questions = [k * n for k, n in zip(["q", "v"], open_sizes)]
        row = await lab.run(
            label,
            [independent()],
            child=True,
            child_reads=d.STEPS[:1],
            additional={1: d.STEPS[1:]},
            child_reply=json.dumps({"claims": claims, "open": questions}),
            answer=lambda: p.verified_excerpt_answer(lab),
            cap={"max_requests": 6},
        )
        mark(row)
        card = t.one(row, "research_check")
        check(card["all_excerpts"], "an opinion displaced an original")
        accepted = [n <= 160 for n in claim_sizes]
        if before and any(n > 160 for n in claim_sizes + open_sizes):
            accepted = [False, False]
        check([bool(v) for v in card["findings"]] == accepted, "wrong omissions " + label)
        for req in lab.packets:
            for m in req["messages"]:
                if m.get("name") == "research_check":
                    check(m["role"] == "user" and len(m["content"].encode()) <= 2048, "card budget")
            if "research_read" not in p.names(req):
                check(
                    all(
                        s not in json.dumps(req)
                        for s in [x[3] for x in claims if len(x[3]) > 160]
                        + [x for x in questions if len(x) > 160]
                    ),
                    "raw or unbounded statement disclosed",
                )
        if not before:
            check(card.get("omitted_findings", 0) == sum(not v for v in accepted), "lost findings")
            check(card.get("omitted_open", 0) == sum(n > 160 for n in open_sizes), "lost unresolved count")
            check(
                card["all_targets_cited"] == all(accepted)
                and card["report_complete"] == (all(accepted) and not open_sizes),
                "open issues hidden",
            )
    return lab.rows


async def main(args):
    folder = args.output.resolve()
    folder.mkdir(parents=True)
    result = {"external_model_calls": 0}
    for tag in ["base", "binary"]:
        if file := getattr(args, tag):
            exe = file.resolve(strict=True)
            result[tag] = {"sha256": a.digest(exe), "cases": {}}
            for fn in [scope, rejection, findings]:
                rows = await fn(exe, folder / tag / fn.__name__, tag == "base")
                result[tag]["cases"][fn.__name__] = {
                    key: {
                        **summary(row),
                        "choices": len(t.cards(row, "guide_choice")),
                        "review": [
                            {
                                "paired": [bool(x) for x in q.get("findings", [])],
                                "omitted": q.get("omitted_findings"),
                                "omitted_open": q.get("omitted_open"),
                                "report_complete": q.get("report_complete"),
                            }
                            for q in t.cards(row, "research_check")
                        ][:1],
                    }
                    for key, row in rows.items()
                }
                a.write_json(folder / "CONTROL.json", result)


if __name__ == "__main__":
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("--binary", type=Path, required=True)
    cli.add_argument("--base", type=Path, help="Before local-list and long-report recovery")
    cli.add_argument("--output", type=Path, required=True)
    asyncio.run(main(cli.parse_args()))
