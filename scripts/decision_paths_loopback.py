"""Offline native decisions with equal budgets. No external model or publication."""

import argparse
import asyncio
import json
from pathlib import Path

import judgment_loopback as j
from discovery_recovery_loopback import partial_answer

a, p, t, d = j.a, j.p, j.t, j.d
check = a.check
BROADER = "Confirm the active handler for `HarborRoute`. Use the sources to report lane, alert and timeout. Inspect only."
SENTINEL = "parent-private-conjecture"
OUTSIDE = "UNSUPPORTED_CHILD_STATEMENT"


def total(row):
    return sum(x["bytes"] for x in row["surface"])


def summary(row):
    return {
        "delivered": row["delivered"],
        "parent": row["parent"],
        "child": row["child"],
        "request_bytes": total(row),
        "child_bytes": sum(x["bytes"] for x in row["surface"] if x["child"]),
        "tools": row["tools"],
        "writes": row["writes"],
        "approvals": row["approvals"],
        "stopped": row["stop"],
        "reviews": row["reviews"],
        "child_meter": row["child_meter"],
        "cards": [sorted(step["cards"]) for step in row["surface"]],
        "fields": row.get("fields"),
    }


def mark(row, expected=t.EXPECTED):
    answer = json.loads(row["answer"])
    check(answer == expected, "answer not supported by this fixture's current lines")
    row["fields"] = sum(v is not None for v in answer.values())


def seed_crowded(project):
    t.seed(project)
    for i in range(6):
        (project / f"demo{i}.py").write_text(f"class HarborRoute:\n    version = {i}\n", encoding="utf8")


async def mixed(binary, root, before=False):
    lab = j.Lab(binary, root)
    for label in (
        "first",
        "last",
        "partial",
        "other",
        "all",
        "bad-page",
        "duplicate",
        "keep",
        "old-mode",
        "no-budget",
    ):
        mode = "adaptive" if label == "old-mode" else "deliberate"
        cap = 3 if label == "no-budget" else 4
        support = label in ("first", "last")
        rejected = ("read", {"path": a.MARKER})
        read = t.READS[0]
        group = [read, rejected]
        if label == "last":
            group.reverse()
        if label == "partial":
            group[0] = ("fs_read", {"path": t.PATHS[0], "start_line": 4, "end_line": 5})
        if label == "other":
            group[0] = t.READS[3]
        if label == "all":
            group.insert(1, t.READS[1])
        if label == "bad-page":
            group[1] = ("fs_read", {"path": "harbor/absent.py"})
        if label == "duplicate":
            group.insert(0, read)
        if label == "keep":
            group[0] = ("fs_read", {"path": t.PATHS[0], "keep_lines": ["3-5"]})
        options = []

        def local(_driver, n, body, *, options=options, group=group, support=support, label=label):
            req = json.loads(body)
            names = p.names(req)
            pace = a.cards(req).get("evidence_pace", {})
            left = pace.get("unread_matches")
            if left:
                options.append([n, pace.get("tool"), left])
            if n == 1:
                return p.script_response([("search_grep", {"pattern": a.SYMBOL, "literal": True})], n)
            if n == 2:
                check("read" not in names, "fixture alias was available")
                return p.script_response(group, n)
            if n == 3 and support and left:
                return p.script_response([(pace["tool"], v) for v in left], n)
            if support or label == "no-budget":
                answer = t.current_answer(req) if options else partial_answer(req)
            else:
                answer = "Inspection recorded."
            return p.script_response([], n, answer)

        row = await lab.run(label, [], delegate=local, mode=mode, cap={"max_requests": cap})
        offer = support and not before
        check(
            options == ([[3, "fs_read", [{"path": t.PATHS[1]}]]] if offer else []),
            "wrong missing set " + label,
        )
        if support or label == "no-budget":
            mark(row, t.EXPECTED if offer else dict(t.EXPECTED, alert=None))
            check(row["parent"] == cap and not p.names(lab.packets[-1]), "lost reserved reply")
        if mode == "deliberate":
            check(not any(a.MARKER in json.dumps(r) for r in lab.packets), "rejected data reused")
        check(not row["writes"] and not row["approvals"], "unexpected write or approval")
        if label != "bad-page":
            denied = [
                x["output"]
                for x in t.events(root / label)
                if x["type"] == "tool_finished" and x["output"]["tool_name"] == "read"
            ]
            check(len(denied) == 1 and denied[0]["metadata"]["executed"] is False, "unoffered call executed")
    return lab.rows


def choose_from_matches(notes):
    card = notes.get("guide_choice") or notes.get("project_memory_lead")
    return (card["lookup_tool"], card["lookup"]) if card else None


def first_range(notes):
    guide = notes.get("source_guide")
    return (guide["read_tool"], guide["not_in_request"][0]) if guide else None


async def reoffer(binary, root, before=False):
    lab = j.Lab(binary, root, seed_crowded)
    await d.seed(lab)
    for label, cap in (
        ("skip", 6),
        ("use", 6),
        ("too-late", 3),
        ("scoped", 6),
        ("regex", 6),
        ("earlier-mode", 6),
    ):
        actions = [("search_grep", {"pattern": a.SYMBOL, "literal": label != "regex"})]
        if label == "scoped":
            actions[0][1]["path"] = "harbor"
        extra = {}
        if label == "use":
            actions.extend([choose_from_matches, first_range])

            def reply():
                return (
                    t.current_answer(lab.latest)
                    if any(x.get("name") == "source_guide" for q in lab.packets for x in q["messages"])
                    else "Not checked."
                )

            extra = {"answer": reply, "additional": {} if before else {2: [("fs_read", t.RANGES[1])]}}
        row = await lab.run(
            label,
            actions,
            mode="adaptive" if label == "earlier-mode" else "deliberate",
            cap={"max_requests": cap},
            **extra,
        )
        cards = t.cards(row, "guide_choice")
        expected = not before and label in ("skip", "use")
        check(len(cards) == int(expected), "unexpected second offer " + label)
        if cards:
            v = cards[0]
            check(
                v["matching_files"] == 8 and v["guide_files"] == 2 and v["lookup"] == p.lead(row)["lookup"],
                "wrong identity or count",
            )
            check(
                v["lookup_tool"] in p.names(lab.packets[1])
                and not any(tag in json.dumps(v) for tag in ("harbor/", "quartz", "cobalt")),
                "content or hidden tool",
            )
        if label == "use" and expected:
            mark(row)
            check(len(row["hits"]) == 1 and all(ok for _, ok in row["tools"]), "no actual lookup")
            saved = p.checkpoint_rows(root, row["task"])
            check(len(saved) == 1 and saved[0]["route"] == "guide", "actual adoption not recorded")
        else:
            check(not row.get("hits") and not p.checkpoint_rows(root, row["task"]), "offer became a visit")
    return lab.rows


def revised(label, callback=None):
    def accept(notes):
        offer = notes.get("lesson_candidate")
        if not offer:
            return None
        check(offer["source"] == "renewed_guide", "wrong renewal kind")
        op, args = t.retain(label)(notes)
        selected = {r["path"]: r for r in t.RANGES}
        paths = [r["path"] for r in offer["proposal"]["plan"]["ranges"]]
        plan = {"kind": "guide", "ranges": [dict(selected[k]) for k in paths]}
        if callback:
            callback(plan["ranges"])
        return op, {**args, "plan": plan}

    return accept


async def renew(binary, root):
    lab = j.Lab(binary, root, seed_crowded)
    with t.session.transport(root, dict(t.session.LIMITS, max_requests=82)) as ch:
        writer = await d.seed(lab, channel=ch, session_name="editor")
        policy = lab.project / t.PATHS[0]
        policy.write_bytes(t.FILES[t.PATHS[0]].replace("quartz", "copper").encode())
        negative = await lab.run("old-guide", [p.find], channel=ch)
        check(p.lead(negative) and not t.cards(negative, "guide_choice"), "stale search match")

        def alter(ranges):
            ranges[0]["path"] = t.PATHS[3]

        def beyond(ranges):
            ranges[0].update(start_line=80, end_line=83)

        def drop(ranges):
            ranges.pop()

        def reorder(ranges):
            ranges.reverse()

        def repeat(ranges):
            ranges[1] = dict(ranges[0])

        async def attempt(name, action):
            return await lab.run(
                name, [t.SEARCH, t.READS[0], action], additional={1: t.READS[1:2]}, channel=ch
            )

        for name, handler in [
            ("other-path", alter),
            ("outside", beyond),
            ("drop", drop),
            ("order", reorder),
            ("repeat", repeat),
        ]:
            row = await attempt(name, revised(name, handler))
            check(
                row["tools"][-1] == ["task.notes", False] and not row["writes"], "unbound edit saved " + name
            )
        edited = await attempt("edited", revised("adjusted"))
        mark_count = edited["writes"]
        check(mark_count == 1 and not edited["approvals"], "local edit failed")
        note = t.local_note(root / "edited")
        check(
            sorted(note["basis"]["plan"]["ranges"], key=str) == sorted(t.RANGES, key=str),
            "wrong stored lines",
        )
        check(
            all(e["tool"] == "fs.read" and e["observed_body"]["covers_file"] for e in note["evidence"]),
            "lost originals",
        )
        check("copper" not in note["text"] and "quartz" not in note["text"], "answer in guide")
        withdraw = await lab.run(
            "withdraw",
            [("project_memory", {"op": "withdraw", "id": "routing", "expected_revision": 1})],
            session_name="editor",
            owner=writer["task"],
            withdraw=True,
            channel=ch,
        )
        check(withdraw["tools"] == [["project.memory", True]], "withdrawal")
        withheld = await lab.run("not-shared", [p.find], channel=ch)
        check(
            not p.lead(withheld) and not t.cards(withheld, "guide_choice"),
            "local guide escaped before approval",
        )
        share = await lab.run(
            "share",
            [("project_memory", {"op": "publish", "id": "adjusted", "expected_revision": 1})],
            session_name="edited",
            owner=edited["task"],
            channel=ch,
            publish=True,
        )
        check(
            share["tools"] == [["project.memory", True]] and ["project.memory", True] in share["approvals"],
            "unapproved sharing",
        )
        refs = note["basis"]["plan"]["ranges"]

        def answer():
            original = [
                m
                for m in lab.latest["messages"]
                if m["role"] == "tool" and (m.get("content") or "").startswith("file=")
            ]
            return t.current_answer(lab.latest) if len(original) == 2 else "Insufficient evidence."

        async def reuse(tag, question):
            return await lab.run(
                tag,
                [p.find, choose_from_matches, first_range],
                question=question,
                additional={2: [("fs_read", refs[1])]},
                answer=answer,
                channel=ch,
            )

        # Keep the original one-symbol question. A uniquely named public
        # guide is now discoverable even without a second shared keyword.
        named = await reuse("named", BROADER)
        check(p.lead(named).get("basis") == "directive" and len(named["hits"]) == 1,
              "explicitly named guide did not reach this new task")
        mark(named, dict(t.EXPECTED, lane="copper"))
        check([v["route"] for v in p.checkpoint_rows(root, named["task"])] == ["guide"],
              "confirmed use of the named guide missing")

        # The module has no guide of its own. Its native search can still
        # discover the class guide, which must not earn opening-route credit.
        late = await reuse("observation", BROADER.replace("`HarborRoute`", "the `policy` import"))
        check(
            t.one(late, "project_memory_lead").get("basis") == "observation"
            and not t.cards(late, "guide_choice"),
            "late guide counted as previous lead",
        )
        check(not p.checkpoint_rows(root, late["task"]), "search before discovery credited to opening route")
        mark(late, dict(t.EXPECTED, lane="copper"))
        other = await reuse("reuse", BROADER.replace("active handler", "active harbor handler"))
        mark(other, dict(t.EXPECTED, lane="copper"))
        check(
            other["task"] != edited["task"] and len(other["hits"]) == 1,
            "different task did not use publication",
        )
        saved = p.checkpoint_rows(root, other["task"])
        check(len(saved) == 1 and saved[0]["route"] == "guide", "missing adoption")
        check(t.cards(other, "source_guide")[0]["not_in_request"] == refs, "old windows revived")
        rated = await lab.run(
            "deferred", [p.lookup, d.assess("defer")], session_name="preferences", channel=ch
        )
        suppressed = await lab.run(
            "skip-deferred", [p.find], session_name="preferences", owner=rated["task"], channel=ch
        )
        check(
            p.lead(suppressed).get("task_preference") == "defer" and not t.cards(suppressed, "guide_choice")
            and not t.cards(suppressed, "guide_refresh"),
            "local preference ignored",
        )
    return lab.rows


def independent(**opts):
    return d.request("independent", max_decisions=2, **opts)


async def peer(binary, root, before=False):
    lab = j.Lab(binary, root)
    clean = {"claims": d.VALID["claims"], "open": []}

    async def case(tag, call, report=None, batch=d.STEPS, *, decisions=6, more=None, **opts):
        plan = [call]
        if more:
            plan.append(more)
        row = await lab.run(
            tag,
            plan,
            child=True,
            child_reads=batch[:1],
            additional={1: batch[1:]},
            child_reply=json.dumps(report if report is not None else clean),
            answer=lambda: p.verified_excerpt_answer(lab),
            question=t.FOLLOW + " " + SENTINEL,
            cap={"max_requests": decisions},
            **opts,
        )
        mark(row)
        check(not row["writes"] and not t.cards(row, "lesson_candidate"), "targeted opinion became a lesson")
        for req in lab.packets:
            if "research_read" in p.names(req):
                check(SENTINEL not in json.dumps(req), "parent material in child")
                continue
            check(OUTSIDE not in json.dumps(req), "unsupported analysis reached parent")
            check(
                all(
                    len(m["content"].encode()) <= 2048
                    for m in req["messages"]
                    if m.get("name") == "research_check"
                ),
                "unbounded handoff",
            )
        return row

    await case("collect", d.request(max_decisions=1))
    contrasted = await case("challenge", d.request("challenge", max_decisions=2), d.VALID)
    check(t.one(contrasted, "research_check")["cited_verdict"], "challenge lost its supported citations")
    if before:
        return lab.rows

    solo = await lab.run(
        "direct", t.READS[:1], additional={0: t.READS[1:2]}, derive=True, child=True, cap={"max_requests": 6}
    )
    mark(solo)
    clean_case = await case("independent", independent())
    check(clean_case["child"] == 2 and clean_case["parent"] == contrasted["parent"], "unequal parent work")
    goals = t.cards(clean_case, "research_goal")
    check(
        [c["intent"] for c in goals] == ["independent"] * 2 and all("hypothesis" not in c for c in goals),
        "parent opinion disclosed",
    )
    check(
        goals[0]["batch_arguments"] == [x[1] for x in d.STEPS] and "batch_arguments" not in goals[-1],
        "read suggestions wrong",
    )
    card = t.one(clean_case, "research_check")
    check(
        card["all_targets_cited"] and card["findings"] == [x[-1] for x in clean["claims"]],
        "wrong claim pairing",
    )
    check(not t.cards(clean_case, "research_evidence") and "child_verdict" not in card, "duplicate opinion")
    for m in t.cards(clean_case, "research_effort"):
        check(
            m["child_analysis_included"]
            and m["child_tokens"] == {"requests": 2, "input": 2200, "output": 220, "cached_input": None},
            "wrong child meter",
        )
    wrong = [
        [*c[:3], "The policy sends every request to the bronze lane."] for c in reversed(clean["claims"])
    ]
    wrong[0][-1] = "All alerts take the default path."
    wrong_case = await case("wrong", independent(), {"claims": wrong, "open": []})
    report = t.one(wrong_case, "research_check")
    check(
        report["all_targets_cited"] and report["findings"] == [r[-1] for r in reversed(wrong)],
        "claim order followed report instead of source rows",
    )
    uncertain = await case("open", independent(), dict(clean, open=["Other handlers were not checked."]))
    check(
        t.one(uncertain, "research_check")["all_targets_cited"]
        and not t.one(uncertain, "research_check")["report_complete"]
        and t.one(uncertain, "research_check")["open"],
        "open question lost",
    )

    for label, report in [
        ("verdict", dict(clean, verdict=OUTSIDE)),
        ("extra", dict(clean, lesson=OUTSIDE)),
        ("duplicate", {"claims": [clean["claims"][0], [*clean["claims"][0][:3], OUTSIDE]], "open": []}),
        ("uncited", {"claims": [[t.PATHS[0], 3, 5, OUTSIDE]], "open": []}),
        ("outside", {"claims": [[t.PATHS[2], 1, 1, OUTSIDE]], "open": []}),
    ]:
        r = await case(label, independent(), report)
        check(
            not any(t.one(r, "research_check")["findings"])
            and t.cards(r, "research_effort")
            and not any(v["child_analysis_included"] for v in t.cards(r, "research_effort")),
            "unpaired statement included",
        )

    def fill(notes):
        pace = notes["evidence_pace"]
        (missing,) = pace["uncovered_targets"]
        check(missing == d.RANGES[1], "parent gap not exact")
        return pace["tool"], missing

    partial = await case(
        "partial",
        independent(),
        {"claims": [clean["claims"][0], [*clean["claims"][1][:3], OUTSIDE]], "open": []},
        batch=d.STEPS[:1],
        more=fill,
    )
    check(
        partial["child"] == 2 and partial["tools"][-1] == ["fs.read", True], "did not fill the missing source"
    )
    review = t.one(partial, "research_check")
    check(
        review["findings"] == [clean["claims"][0][-1], None] and not review["all_targets_cited"],
        "unread target credited",
    )

    for label, call in [
        (
            "no-hypothesis",
            d.request(
                "independent", review={**independent()[1]["review"], "hypothesis": "A tempting answer"}
            ),
        ),
        ("no-shortcut", d.request("independent", gaps=True)),
        ("one-slot", d.request("independent", max_decisions=1)),
    ]:
        r = await lab.run(label, [call], child=True)
        check(not r["child"] and r["tools"] == [["research.request", False]], "invalid scope accepted")
    return lab.rows


async def resume(binary, root):
    lab = j.Lab(binary, root)
    with t.session.transport(root, dict(t.session.LIMITS, max_requests=32)) as channel:
        r = await lab.run(
            "original",
            [independent()],
            child=True,
            session_name="case",
            child_reads=d.STEPS[:1],
            additional={1: d.STEPS[1:]},
            channel=channel,
            child_reply=json.dumps({"claims": d.VALID["claims"], "open": []}),
            answer=lambda: p.verified_excerpt_answer(lab),
        )
        mark(r)
        again = await lab.run(
            "resume",
            [],
            owner=r["task"],
            child=True,
            session_name="case",
            channel=channel,
            answer=lambda: p.verified_excerpt_answer(lab),
        )
        mark(again)
        check(
            again["child_meter"] == [None]
            and again["child"] == 0
            and t.one(again, "research_check") == t.one(r, "research_check"),
            "unconfirmed restoration or cost replay",
        )
        (lab.project / t.PATHS[0]).write_bytes(t.FILES[t.PATHS[0]].replace("quartz", "granite").encode())
        after = await lab.run(
            "changed", [t.READS[0]], owner=r["task"], child=True, session_name="case", channel=channel
        )
        check(
            not t.cards(after, "research_check") and not t.cards(after, "research_effort"),
            "old child opinion reused after file change",
        )
    return lab.rows


async def main(args):
    out = args.output.resolve()
    out.mkdir(parents=True)
    report = {"external_model_calls": 0}
    for flag in ("base", "binary"):
        if not (exe := getattr(args, flag)):
            continue
        binary = exe.resolve(strict=True)
        group = {"sha256": a.digest(binary), "cases": {}}
        report[flag] = group
        for fn in (mixed, reoffer, renew, peer, resume):
            if flag == "base" and fn in (renew, resume):
                continue
            name = fn.__name__
            opts = {"before": True} if flag == "base" else {}
            rows = await fn(binary, out / flag / name, **opts)
            group["cases"][name] = {k: summary(r) for k, r in rows.items()}
            a.write_json(out / "CONTROL.json", report)
    if "base" in report:
        for key in ("first", "last"):
            old, new = [report[k]["cases"]["mixed"][key] for k in ("base", "binary")]
            check(
                old["parent"] == new["parent"] == 4 and (old["fields"], new["fields"]) == (2, 3),
                "unequal reply allowance or evidence",
            )
        for case in ("collect", "challenge"):
            prior, new = [report[k]["cases"]["peer"][case] for k in ("base", "binary")]
            check(
                all(prior[k] == new[k] for k in ("parent", "child", "tools", "fields", "stopped")),
                "existing research path changed",
            )
    print(
        "Verified",
        {k: sum(len(v) for v in report[k]["cases"].values()) for k in ("base", "binary") if k in report},
    )


if __name__ == "__main__":
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("--binary", required=True, type=Path)
    cli.add_argument("--output", required=True, type=Path)
    cli.add_argument("--base", type=Path, help="agent-session at 3c5b8b96")
    asyncio.run(main(cli.parse_args()))
