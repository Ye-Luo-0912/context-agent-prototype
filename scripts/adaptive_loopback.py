"""Local agent-session controls for optional guide usage and selective research.

The responder scripts decisions. All transitions, project access, approvals,
source windows, pricing, reopens and final reviews go through agent-session.
"""

import argparse
import asyncio
import copy
import json
from pathlib import Path

import transfer_loopback as t
from continuation_behavior_trial import check, digest, write_json
from verification_cycle_loopback import focus


class Lab(t.Lab):
    async def run(self, name, steps, **options):
        row = await super().run(name, steps, mode=options.pop("mode", "adaptive"), **options)
        events = list(t.events(self.root / name))
        placed = [e["context"] for e in events if e["type"] == "model_dispatch_recorded_v1"]
        received = [e["ack"] for e in events if e["type"] == "context_consumed"]
        check(placed == received and len(placed) == row["parent"], "parent consumption mismatch")
        for req in self.packets:
            for m in req["messages"]:
                if m.get("name") in {"research_status", "research_evidence", "read_selection"}:
                    check(m["role"] == "user", "promoted tool or child data")
        return row

    def statuses(self, name):
        return [
            out["metadata"].get("keep_lines_status", {})
            for out in t.note_output(self.root / name)
            if out["tool_name"] == "fs.read"
        ]

    def messages(self, name):
        return [
            json.loads(m["content"]) for req in self.packets for m in req["messages"] if m.get("name") == name
        ]


def marked(i, value):
    return "fs_read", {"path": t.PATHS[i], "keep_lines": [value]}


A = marked(0, "3-5")
B = marked(1, "4-5")
TARGETS = [("fs_read", {**r, "keep_lines": ["this"]}) for r in t.RANGES]
GAPS = "research_request", {**t.RESEARCH[1], "gaps_only": True}


async def selection(binary, root):
    lab = Lab(binary, root)
    both = await lab.run("marked", [A], additional={0: [B]}, derive=True)
    a, b = lab.statuses("marked")
    check(
        a == {"pending_batch": True, "applied": False}
        and b["applied"]
        and b["selected_files"] == 2
        and not both["writes"]
        and t.one(both, "lesson_candidate")["proposal"]["plan"]["ranges"] == t.RANGES,
        "joint selection changed the answer or implicitly persisted",
    )
    single = await lab.run("single", [marked(0, "4")])
    check(lab.statuses("single")[0]["applied"] and not single["writes"], "single mark failed")
    whole = marked(0, "this")
    await lab.run("own-page", [whole])
    check(lab.statuses("own-page")[0]["selected_files"] == 1, "own page did not bind")
    for name, sibling in [
        ("past-eof", marked(1, "5-7")),
        ("invalid", marked(1, "5-4")),
        ("zero", marked(1, "0")),
        ("unmarked", t.READS[1]),
        ("same-path", marked(0, "5")),
        ("mixed", t.PICK),
        ("missing-file", ("fs_read", {"path": "harbor/absent.py", "keep_lines": ["this"]})),
        ("outside-page", ("fs_read", {**t.RANGES[1], "keep_lines": ["3"]})),
    ]:
        row = await lab.run(name, [marked(2, "1"), A], additional={1: [sibling]})
        states = lab.statuses(name)
        check(
            len(states) == 3
            and states[0]["applied"]
            and not any(v.get("applied") for v in states[1:])
            and not row["writes"]
            and not t.cards(row, "lesson_candidate"),
            "incomplete selection committed " + name,
        )
        notices = lab.messages("read_selection")
        check(notices and notices[-1].get("view_unchanged"), "missing failure notice " + name)
    await lab.run("legacy", [A], additional={0: [B]}, mode="transfer")
    check(not any(v.get("applied") for v in lab.statuses("legacy")), "shorthand leaked into transfer")
    off = await lab.run("no-autonomy", [t.READS[0]], autonomy=False)
    check(all(not s.get("keep") for s in off["surface"]), "early selection enabled by default")
    old = await lab.run("qualified", [t.READS[0], t.PICK, t.MARK])
    check(old["writes"] == 1 and lab.statuses("qualified")[-1]["applied"], "qualified spelling regressed")
    failed = await lab.run("partial", [TARGETS[0], t.MARK], additional={0: TARGETS[1:]})
    check(
        lab.statuses("partial")[-1]["applied"]
        and not failed["writes"]
        and ["task.notes", False] in failed["tools"],
        "partial page silently supplied whole-file evidence",
    )
    await lab.run("unpublished", [t.SEARCH])
    check(not lab.rows["unpublished"].get("hits"), "task-local selection escaped its owner")
    return lab.rows


async def fragments(binary, root):
    lab = Lab(binary, root)
    await lab.run("seed", [*t.READS[:2], t.MARK, t.PUBLISH], publish=True)

    def page(lo, hi):
        return "fs_read", {"path": t.PATHS[0], "start_line": lo, "end_line": hi}

    split = await lab.run(
        "middle",
        [page(4, 4), t.SEARCH, page(3, 3), page(5, 5), ("fs_read", t.RANGES[1])],
        question=t.FOLLOW,
        derive=True,
    )
    cards = t.cards(split, "source_guide")
    check(
        [c["not_in_request"] for c in cards]
        == [
            [page(3, 3)[1], page(5, 5)[1], t.RANGES[1]],
            [page(5, 5)[1], t.RANGES[1]],
            [t.RANGES[1]],
        ]
        and "keep_lines" not in cards[0],
        "visible middle line repeated or incomplete gap hidden",
    )
    with t.session.transport(root) as channel:
        stitched = await lab.run(
            "pieces",
            [t.SEARCH, page(3, 4), page(5, 5), ("fs_read", t.RANGES[1])],
            question=t.FOLLOW,
            session_name="piece",
            derive=True,
            channel=channel,
            early_ranges=False,
        )
        notes = t.cards(stitched, "source_guide")
        check(
            notes[1]["not_in_request"] == [page(5, 5)[1], t.RANGES[1]]
            and not any("keep_lines" in s for s in notes),
            "partial read or selection gate",
        )
        revisit = await lab.run(
            "reopen",
            [t.SEARCH],
            question=t.FOLLOW,
            session_name="piece",
            owner=stitched["task"],
            channel=channel,
        )
        stats = t.cards(revisit, "source_guide")[0]["prior"]
        check(
            stats["all_gaps_read"] == 1
            and stats["read_lines"] == 5
            and stats["direct_reads"] == 3
            and not stats["outside_lines"],
            "adjacent coverage lost",
        )
    return lab.rows


async def guides(binary, root, adapter):
    lab = Lab(binary, root)
    with t.session.transport(root, dict(t.session.LIMITS, max_requests=80)) as channel:

        async def step(name, actions, owner=None, **options):
            return await lab.run(
                name,
                actions,
                question=t.FOLLOW,
                owner=owner,
                session_name="cycle",
                channel=channel,
                **options,
            )

        pub = await lab.run(
            "save",
            [A, t.retain("routing"), t.PUBLISH],
            additional={0: [B]},
            publish=True,
            session_name="publisher",
            channel=channel,
        )
        check(
            pub["writes"] == 1
            and ["project.memory", True] in pub["approvals"]
            and t.local_note(root / "save")["basis"]["plan"]["ranges"] == t.RANGES,
            "missing approved publication",
        )
        targeted = await step("targeted", [t.SEARCH, TARGETS[0]], derive=True, additional={1: TARGETS[1:]})
        (card,) = t.cards(targeted, "source_guide")
        check("prior" not in card and card["not_in_request"] == t.RANGES, "phantom prior or empty reminder")
        owner = targeted["task"]
        wide = await step("wide", [t.SEARCH, *t.READS[:2]], owner, derive=True)
        before = t.cards(wide, "source_guide")[0]["prior"]
        check(
            before["lookups"] == before["all_gaps_read"] == 1
            and before["direct_reads"] == 2
            and before["read_lines"] == 5
            and before["outside_lines"] == before["broader_visits"] == 0,
            "selected gaps miscounted after restart",
        )
        release = ("fs_read", {**t.RANGES[0], "keep_lines": []})
        closed = await step("dismiss", [t.SEARCH, release, TARGETS[1]], owner)
        check(len(t.cards(closed, "source_guide")) == 1, "dismissal ignored")
        ready = await step("already", [*t.READS[:2], t.SEARCH], owner)
        (nothing,) = t.cards(ready, "source_guide")
        check(not nothing["not_in_request"] and "already visible" in nothing["guidance"], "false gap")
        expected = {
            "lookups": 4,
            "all_gaps_read": 2,
            "already_visible": 1,
            "dismissed": 1,
            "broader_visits": 1,
            "direct_reads": 5,
            "read_lines": 19,
            "outside_lines": 6,
            "other_tasks": 0,
        }
        observed = await step("inspect", [t.SEARCH], owner)
        prior = t.cards(observed, "source_guide")[0]["prior"]
        check(
            {k: prior[k] for k in expected} == expected and 0 < prior["hint_bytes"] <= 1536 * 5,
            "omitted, dismissed or pre-existing coverage counted as use",
        )
        separate = await lab.run("private", [t.SEARCH], question=t.FOLLOW)
        check("prior" not in t.cards(separate, "source_guide")[0], "session history leaked")
        other = await focus(
            adapter, root / "inspect" / "profile.json", lab.project, owner, {}, channel[-1].token
        )
        cross = await step("next-task", [t.SEARCH], other, steer=True)
        (guide,) = t.cards(cross, "source_guide")
        lead = t.one(cross, "project_memory_lead")
        check(
            lead["past_use"]["lookups"] == 5
            and lead["past_use"]["all_gaps_read"] == 2
            and not lead["past_use"]["sources_checked_now"]
            and "find_source" in lead
            and "past_use" not in t.one(separate, "project_memory_lead"),
            "missing choice before lookup or private history exposed",
        )
        check(
            cross["task"] != owner
            and guide["prior"]["other_tasks"] == 1
            and guide["prior"]["lookups"] == 5
            and owner not in json.dumps(guide)
            and "GLADE_701" not in json.dumps(guide),
            "missing aggregate or prior task identity exposed",
        )
        change = copy.deepcopy(t.GUIDE)
        change["expected_revision"] = 1
        change["plan"]["ranges"][0]["start_line"] = 4
        update = await lab.run(
            "replace",
            [
                *t.READS[:2],
                ("task_notes", change),
                ("project_memory", {**t.PUBLISH[1], "expected_revision": 2}),
            ],
            owner=pub["task"],
            publish=True,
            session_name="publisher",
            channel=channel,
        )
        check(update["writes"] == 1 and update["tools"][-1][1], "publication update failed")
        new = await step("revision", [t.SEARCH], other)
        (revised,) = t.cards(new, "source_guide")
        check(
            "prior" not in revised
            and revised["revision"] == 2
            and "past_use" not in t.one(new, "project_memory_lead")
            and revised["not_in_request"] == change["plan"]["ranges"],
            "history crossed note revisions",
        )
        (lab.project / t.PATHS[0]).write_bytes(("# new revision\n" + t.FILES[t.PATHS[0]]).encode())
        changed = await step("changed", [t.SEARCH, t.READS[0]], other)
        check(
            changed["hits"][0][0] == "source_changed" and not t.cards(changed, "source_guide"),
            "stale guidance survived revalidation",
        )
    return lab.rows


def from_confirmed_lines(lab, *, abstain=False):
    # Convert only checked child excerpts to the numbered format consumed
    # by current_answer. No raw handoff, child claim or memory is parsed.
    req = lab.latest
    file_msgs = [m for m in req["messages"] if m["role"] == "tool" and m["content"].startswith("file=")]
    checked = [json.loads(m["content"]) for m in req["messages"] if m.get("name") == "research_evidence"]
    for report in checked:
        for path, start, end, _, quote in report["claims"]:
            lines = quote.splitlines()
            check(len(lines) == end - start + 1, "incomplete checked quotation")
            body = "file=" + json.dumps(path) + "\n"
            body += "\n".join(f"{n} | {line}" for n, line in enumerate(lines, start))
            file_msgs.append({"role": "tool", "content": body})
    if abstain:
        check(checked and checked[0]["unsupported_citations"] == 1 and len(file_msgs) == 1, "missing gap")
        return "Insufficient evidence for the policy."
    return t.current_answer({"messages": file_msgs})


async def startup(binary, root):
    lab = Lab(binary, root)
    await lab.run("guide", [*t.READS[:2], t.MARK, t.PUBLISH], publish=True)
    # Wrong directory API and a guessed leaf are two distinct diagnoses.
    root_read = "fs_read", {"path": ".", "start_line": 1, "maxItems": 16}
    missing = "fs_read", {"path": "guessed/UnrelatedSymbol.py"}

    def search(notes):
        hint = notes["source_lookup"]
        check(
            hint["find_source"] == {"literal": True, "pattern": "HarborRoute"}
            and "UnrelatedSymbol" not in json.dumps(hint),
            "failed argument became a query",
        )
        return "search_grep", hint["find_source"]

    for name, bad in (("directory", root_read), ("missing", missing)):
        row = await lab.run(
            name,
            [bad, search, t.READS[0]],
            additional={2: t.READS[1:2]},
            derive=True,
            question=t.FOLLOW,
        )
        check(
            row["tools"] == [["fs.read", False], ["search.grep", True], ["fs.read", True], ["fs.read", True]]
            and row["surface"][1]["grep"]
            and len(t.cards(row, "source_lookup")) == 1
            and not row.get("hits")
            and not row["writes"]
            and not row["child"],
            "initial read recovery changed or caused work",
        )
    for name, bad, options in [
        ("legacy", root_read, {"mode": "transfer"}),
        ("no-search", root_read, {"no_grep": True}),
        ("no-name", missing, {"question": "Inspect the delivery implementation."}),
        ("two-names", missing, {"question": "Compare `HarborRoute` with `LegacyRoute`."}),
        ("not-initial", t.READS[0], {}),
        ("mixed", root_read, {"additional": {0: [t.READS[0]]}}),
    ]:
        row = await lab.run(name, [bad], **options)
        check(
            not any("source_lookup" in v["cards"] for v in row["surface"][1:]),
            "recovery escaped its first definite failure " + name,
        )
    twice = await lab.run("twice", [root_read, missing])
    check(
        len(t.cards(twice, "source_lookup")) == 1 and not twice["surface"][2]["grep"],
        "repeated failure kept the extra tool indefinitely",
    )
    return lab.rows


async def recovery(binary, root):
    lab = Lab(binary, root)
    with t.session.transport(root) as channel:

        async def resume(name, actions, **opts):
            return await lab.run(
                name,
                actions,
                question=t.FOLLOW,
                session_name="parent",
                channel=channel,
                child=True,
                child_reads=t.CHILD[1:],
                **opts,
            )

        first = await resume("partial-handoff", [t.READS[0], GAPS])
        again = await resume("restored", [], owner=first["task"])
        check(
            first["child"] == 2
            and again["child"] == 0
            and not again["tools"]
            and t.one(again, "research_coverage")["files"] == [[t.PATHS[1], "whole", None, "absent"]]
            and "parent_pages_skipped" not in t.cards(again, "research_effort")[0],
            "restored child expanded scope or resurrected the old parent windows",
        )

    def replace(_):
        (lab.project / t.PATHS[0]).write_bytes(("# replaced\n" + t.FILES[t.PATHS[0]]).encode())
        return GAPS

    def restore(_):
        (lab.project / t.PATHS[0]).write_bytes(t.FILES[t.PATHS[0]].encode())
        return t.READS[0]

    race = await lab.run("source-race", [t.READS[0], replace, restore], child=True, question=t.FOLLOW)
    check(
        race["child"] == 3
        and len(t.cards(race, "research_coverage")[0]["files"]) == 2
        and not race["surface"][-1]["handoff"],
        "parent mismatch skipped or obsolete child reused",
    )
    denied = await lab.run("denied", [*t.READS[:2], t.MARK, t.PUBLISH])
    check(
        denied["writes"] == 1
        and ["project.memory", False] in denied["approvals"]
        and denied["tools"][-1] == ["project.memory", False],
        "selection granted publication",
    )
    empty = await lab.run("empty", [t.SEARCH])
    check(not empty["hits"] and empty["surface"][1]["grep"], "denied note visible or direct search lost")
    for publisher in ("one", "two"):
        row = await lab.run(publisher, [*t.READS[:2], t.MARK, t.PUBLISH], publish=True)
        check(row["tools"][-1][1], "setup publication refused")
        if publisher == "one":
            replace(None)
            partial = await lab.run(
                "partial-rejected",
                [t.SEARCH, ("fs_read", t.RANGES[0])],
                question=t.FOLLOW,
                unconfirmed_source=t.PATHS[0],
                unconfirmed_range=(3, 5),
            )
            check(
                not partial["delivered"]
                and not t.cards(partial, "source_guide")
                and t.cards(partial, "source_lookup")[0]["find_source"]["pattern"] == "HarborRoute",
                "partial current file discharged stale whole-file evidence",
            )
            disabled = await lab.run("no-grep", [t.SEARCH, t.READS[0]], no_grep=True, question=t.FOLLOW)
            check(
                not t.cards(disabled, "source_lookup") and not t.cards(disabled, "source_guide"),
                "unavailable search or stale navigation promoted",
            )
            restore(None)
    multiple = await lab.run("multiple", [t.SEARCH])
    check(
        len(multiple["hits"]) == 2
        and multiple["surface"][1]["grep"]
        and not t.cards(multiple, "source_guide")
        and "past_use" not in t.one(multiple, "project_memory_lead"),
        "ambiguous publication selected",
    )
    return lab.rows


async def delegation(binary, root):
    lab = Lab(binary, root)

    async def run(name, actions, **opts):
        return await lab.run(name, actions, question=t.FOLLOW, child=True, **opts)

    full = [*t.READS[:2], GAPS]
    already = await run("visible", full, derive=True)
    (stop,) = [e for e in t.events(root / "visible") if e["type"] == "research_stopped"]
    status = lab.messages("research_status")
    check(
        stop["reason"]["kind"] == "parent_pages_visible"
        and not stop["child_decisions"]
        and not already["child"]
        and not t.cards(already, "research_evidence")
        and status
        and status[0]["parent_pages_skipped"] == 2
        and not status[0]["findings_available"],
        "did not preserve zero-child stop",
    )
    for name, dispatch in [
        ("independent", t.RESEARCH),
        ("explicit", ("research_request", {**t.RESEARCH[1], "gaps_only": False})),
    ]:
        row = await run(name, [*t.READS[:2], dispatch], derive=True)
        check(row["child"] == 3 and t.cards(row, "research_evidence"), "independent investigation suppressed")
    partial = await run(
        "part",
        [t.READS[0], ("fs_read", t.RANGES[1]), GAPS],
        child_reads=t.CHILD[1:],
        child_reply=json.dumps({"claims": t.CLAIMS["claims"][1:], "open": []}),
        derive=True,
    )
    children = [req for req, view in zip(lab.packets, partial["surface"]) if view["child"]]
    check(
        len(children) == 2
        and all(t.PATHS[0] not in json.dumps(req) for req in children)
        and t.PATHS[1] in json.dumps(children[0])
        and t.cards(partial, "research_effort")[0]["parent_pages_skipped"] == 1
        and t.one(partial, "research_coverage")["files"] == [[t.PATHS[1], "whole", None, "partial"]],
        "narrowed child gained a parent page or treated a partial page as whole",
    )
    unapproved = ("research_request", {**GAPS[1], "paths": [t.PATHS[2], t.PATHS[1]]})
    refused = await run("outside", [t.READS[2], unapproved])
    check(
        refused["child"] == 0
        and ["research.request", False] in refused["tools"]
        and not t.cards(refused, "research_coverage"),
        "out-of-scope file disappeared before admission",
    )
    legacy = await run("old-mode", [t.READS[0], GAPS], mode="transfer")
    check(legacy["child"] == 0 and not t.cards(legacy, "research_coverage"), "mode guard bypassed")
    unknown = await run("unseen", [GAPS])
    check(unknown["child"] == 3 and len(t.one(unknown, "research_coverage")["files"]) == 2, "false skip")
    no_view = await run("no-view", full, early_ranges=False)
    check(
        not no_view["child"] and not any(s.get("keep") for s in no_view["surface"]),
        "unexpected view dependency",
    )
    limited = await run("reserve", [t.READS[0], GAPS], cap={"max_requests": 6}, child_reads=t.CHILD[1:])
    check(limited["child"] == 2 and limited["parent"] == 4, "parent reserve overspent")

    def narrow(notes):
        (target,) = notes["research_evidence"]["unverified_ranges"]
        return "fs_read", target

    report = copy.deepcopy(t.CLAIMS)
    report["claims"][0][-1] = "Default is certainly indigo and timeout 24."
    report["open"] = ["Check the policy."]
    incomplete = [("research_read", {"path": t.PATHS[0], "start_line": 1, "line_count": 2}), t.CHILD[1]]
    for name, extra in [("abstain", []), ("whole", [t.READS[0]]), ("narrow", [narrow])]:

        def answer(skip=not extra):
            return from_confirmed_lines(lab, abstain=skip)

        row = await run(
            name, [GAPS, *extra], child_reads=incomplete, child_reply=json.dumps(report), answer=answer
        )
        cards = t.cards(row, "research_evidence")
        check(
            cards
            and cards[0]["unverified_ranges"] == [{"path": t.PATHS[0], "start_line": 4, "end_line": 5}]
            and all(c["unsupported_citations"] == 1 and c["open"] == report["open"] for c in cards)
            and all("indigo" not in json.dumps(c) for c in cards)
            and not t.cards(row, "lesson_candidate")
            and not row["writes"],
            "unsupported analysis was promoted",
        )
        if extra:
            check(
                json.loads(row["answer"]) == t.EXPECTED
                and "unverified_ranges" not in cards[1]
                and row["numbered_lines"] == (2 if name == "narrow" else 6)
                and row["parent"] == lab.rows["abstain"]["parent"] + 1,
                "parent recheck accounting or answer drift",
            )
    invalid = {
        "claims": [
            [t.PATHS[2], 1, 2, "out of scope"],
            [t.PATHS[0], 7, 9, "past end"],
            [t.PATHS[0], 1, 5, "too long"],
            [t.PATHS[0], 0, 1, "zero"],
        ],
        "open": [],
    }
    row = await run("bad-citations", [GAPS], child_reads=incomplete, child_reply=json.dumps(invalid))
    msg = t.one(row, "research_evidence")
    check(
        msg["unsupported_citations"] == 4 and not msg["claims"] and "unverified_ranges" not in msg,
        "untrusted target suggested",
    )
    return lab.rows


def summarize(row):
    return {
        "delivered": row["delivered"],
        "writes": row["writes"],
        "approvals": row["approvals"],
        "parent": row["parent"],
        "child": row["child"],
        "direct_lines": row["numbered_lines"],
        "request_bytes": row["request_bytes"],
        "guide_cards": len(t.cards(row, "source_guide")),
        "recheck_cards": sum("unverified_ranges" in c for c in t.cards(row, "research_evidence")),
    }


async def main(args):
    binary = args.binary.resolve(strict=True)
    adapter = args.adapter.resolve(strict=True)
    root = args.output.resolve()
    root.mkdir(parents=True)
    result = {"binary": digest(binary), "adapter": digest(adapter)}
    for fn in (selection, guides, fragments, delegation, recovery, startup):
        name = fn.__name__
        rows = await fn(binary, root / name, *([adapter] if fn is guides else []))
        result[name] = {k: summarize(v) for k, v in rows.items()}
        if fn is guides:
            result["before_new_task"] = t.cards(rows["inspect"], "source_guide")[0]["prior"]
            result["after_new_task"] = t.cards(rows["next-task"], "source_guide")[0]["prior"]
        write_json(root / "CONTROL.json", result)


if __name__ == "__main__":
    cli = argparse.ArgumentParser(description=__doc__)
    for key in ("binary", "adapter", "output"):
        cli.add_argument("--" + key, required=True, type=Path)
    asyncio.run(main(cli.parse_args()))
