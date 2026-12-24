"""Offline agent-session tests for advice, startup, and targeted research.

Only the responder and the isolated workspaces are synthetic. All storage,
admission, source validation, tool exposure and accounting are native.
"""

import argparse
import asyncio
import copy
import json
import re
from pathlib import Path

import adaptive_loopback as previous
import transfer_loopback as t
from continuation_behavior_trial import check, digest, write_json

LIST = "task_notes", {"op": "list"}
ROOT = "fs_read", {"path": "."}
RANGES = [{"path": p, "start_line": 4, "end_line": 5} for p in t.PATHS[:2]]
MARKS = [previous.marked(i, "4-5") for i in range(2)]
HYPOTHESIS = "The normal lane also receives every priority event."
STEPS = [("research_read", {"path": p, "start_line": 4, "line_count": 2}) for p in t.PATHS[:2]]
VALID = {**t.CLAIMS, "verdict": "contradicts"}
CARDS = {"source_start", "guide_review", "guide_preferences", "research_goal", "research_check"}


class Lab(previous.Lab):
    async def run(self, name, steps, **options):
        row = await super().run(
            name,
            steps,
            mode=options.pop("mode", "deliberate"),
            question=options.pop("question", t.FOLLOW),
            **options,
        )
        for req, surface in zip(self.packets, row["surface"], strict=True):
            names = {v["function"]["name"] for v in req.get("tools", [])}
            for msg in req["messages"]:
                if msg.get("name") in CARDS:
                    check(msg["role"] == "user", "model data promoted")
                    check(surface["child"] == (msg["name"] == "research_goal"), "wrong role")
                    if msg["name"] == "source_start":
                        check(
                            json.loads(msg["content"])["tool"].replace(".", "_") in names,
                            "unavailable tool offered",
                        )
                if surface["child"]:
                    check(
                        msg.get("name")
                        not in {"guide_review", "source_guide", "guide_preferences", "project_memory_lead"},
                        "child read task history",
                    )
        row["assessments"] = [
            e["verdict"] for e in t.events(self.root / name) if e["type"] == "guide_assessed"
        ]
        return row


def assess(opinion, key=None):
    def choose(notes):
        if key is None:
            card = notes.get("guide_review") or notes.get("source_guide")
            token = card["assessment"]["candidate"]
        else:
            token = key
        return "task_notes", {"op": "assess_guide", "candidate": token, "verdict": opinion}

    return choose


def command(notes):
    card = notes["source_start"]
    return card["tool"].replace(".", "_"), card["arguments"]


async def startup(binary, root):
    lab = Lab(binary, root)
    direct = "Where is the normal lane set in `harbor/policy.py`? Inspect only."
    case = await lab.run("known", [command], question=direct)
    check(
        case["tools"] == [["fs.read", True]] and case["direct_reads"][0][0] == t.PATHS[0], "direct read lost"
    )
    asked = await lab.run("directory", [command], question="Inspect `harbor/` for active implementations.")
    check(asked["tools"] == [["fs.list", True]], "directory route")
    wrong = await lab.run(
        "wrong-path", [("fs_read", {"path": "unrelated/unknown.py"}), command], question=direct
    )
    check(
        wrong["tools"] == [["fs.read", False], ["fs.read", True]]
        and wrong["direct_reads"][0][0] == t.PATHS[0],
        "guessed path surfaced",
    )
    plain = "Find the active service policy in this workspace. Inspect only."
    for tag, options in [("root", {}), ("prior", {"mode": "adaptive"}), ("off", {"autonomy": False})]:
        actions = [ROOT, command] if tag == "root" else [ROOT]
        result = await lab.run(tag, actions, question=plain, **options)
        check(bool(t.cards(result, "source_start")) == (tag == "root"), "startup activation")
        if tag == "root":
            check(result["tools"] == [["fs.read", False], ["fs.list", True]], "root not recovered")
    for tag, q, actions in [
        ("absent", "Check this workspace.", [("fs_read", {"path": "unknown/file.txt"})]),
        ("unsafe", "Inspect `../other/data.py`.", [ROOT]),
        ("hidden", "Inspect `.git/config`.", []),
        ("multiple", "Inspect `x.py` and `y.py`.", [ROOT]),
        ("absolute", "Inspect `/outside/data.py`.", []),
        ("ordinary", plain, []),
    ]:
        row = await lab.run(tag, actions, question=q)
        check(not t.cards(row, "source_start"), "invented or unsafe target " + tag)
    twice = await lab.run("twice", [ROOT, ROOT], question=plain)
    check(len(t.cards(twice, "source_start")) == 1, "unbounded recovery")
    legacy = await lab.run("symbol", [ROOT])
    check(
        t.cards(legacy, "source_lookup")[-1]["find_source"]["pattern"] == "HarborRoute"
        and not t.cards(legacy, "source_start"),
        "symbol route replaced",
    )
    return lab.rows


async def seed(lab, tag="setup", **opts):
    row = await lab.run(
        tag, [previous.A, t.retain("routing"), t.PUBLISH], additional={0: [previous.B]}, publish=True, **opts
    )
    check(row["writes"] == 1 and ["project.memory", True] in row["approvals"], "publication fixture failed")
    return row


def receipt(lab, name, verdict):
    row = lab.rows[name]
    check(
        row["assessments"] == [verdict] and not row["writes"] and row["tools"][-1] == ["task.notes", True],
        "missing local assessment",
    )
    body = json.loads(t.note_output(lab.root / name)[-1]["model_content"])
    check(
        body["guide_assessment"] == verdict
        and body["checkpoint_sequence"]
        and body["persistence"] == "checkpoint"
        and body["storage_scope"] == "task_local"
        and not body["publication_changed"]
        and not body["interpretation_verified"],
        "unconfirmed assessment",
    )
    return body


async def preference(binary, root):
    lab = Lab(binary, root)
    await seed(lab)
    with t.session.transport(root, dict(t.session.LIMITS, max_requests=70)) as channel:
        owner = None

        async def act(name, actions, **opts):
            nonlocal owner
            row = await lab.run(
                name,
                actions,
                session_name="reader",
                owner=owner,
                channel=channel,
                local_decision_limit=54,
                **opts,
            )
            if owner is None:
                owner = row["task"]
            check(row["task"] == owner, "lost task on restart")
            return row

        first = await act("helpful", [t.SEARCH, *t.READS[:2], assess("useful")], derive=True)
        check(t.cards(first, "guide_review")[0]["assessment"]["all_visible"], "useful not grounded")
        fact = receipt(lab, "helpful", "useful")
        check(
            fact["basis"] == {"missing": 2, "reached": 2, "reads": 2, "outside_lines": 6},
            "lost cost evidence",
        )
        deferred = await act("defer", [t.SEARCH, assess("defer")])
        check(
            t.one(deferred, "project_memory_lead")["task_preference"] == "useful", "opinion lost on restart"
        )
        receipt(lab, "defer", "defer")
        retired = await act("retire", [t.SEARCH, assess("retire")])
        check(t.one(retired, "project_memory_lead")["task_preference"] == "defer", "no demotion")
        receipt(lab, "retire", "retire")
        for i in range(9):
            hidden = await act(f"manual-{i}", [t.SEARCH])
            check(
                not t.cards(hidden, "project_memory_lead") and t.cards(hidden, "source_lookup"),
                "retired guide resurfaced",
            )
            check(
                t.cards(hidden, "source_guide")[0]["assessment"]["current"] == "retire",
                "manual lookup unavailable",
            )
        detached = await lab.run("independent", [t.SEARCH])
        check(
            "task_preference" not in t.one(detached, "project_memory_lead")
            and t.cards(detached, "source_guide")[0]["assessment"]["current"] is None,
            "private verdict leaked",
        )
        restored = await act("reset", [t.SEARCH, assess("reset")])
        check(not t.cards(restored, "project_memory_lead"), "implicit revival")
        receipt(lab, "reset", "reset")
        default = await act("restored", [t.SEARCH])
        check("task_preference" not in t.one(default, "project_memory_lead"), "reset ignored")
    return lab.rows


async def versions(binary, root):
    lab = Lab(binary, root)
    with t.session.transport(root, dict(t.session.LIMITS, max_requests=56)) as channel:

        async def step(name, actions, owner=None, writer=False, **kwargs):
            return await lab.run(
                name,
                actions,
                owner=owner,
                channel=channel,
                session_name="editor" if writer else "reader",
                local_decision_limit=42,
                **kwargs,
            )

        writer = (await seed(lab, session_name="editor", channel=channel, local_decision_limit=42))["task"]
        visitor = (await step("retire", [t.SEARCH, assess("retire")]))["task"]
        old = receipt(lab, "retire", "retire")
        updated = copy.deepcopy(t.GUIDE)
        updated.update(expected_revision=1, plan={"kind": "guide", "ranges": RANGES})
        edit = await step(
            "replace",
            [
                *t.READS[:2],
                ("task_notes", updated),
                ("project_memory", {**t.PUBLISH[1], "expected_revision": 2}),
            ],
            writer,
            True,
            publish=True,
        )
        check(edit["writes"] == 1 and edit["tools"][-1][1], "failed to publish replacement")
        fresh = await step("next", [t.SEARCH, assess("defer")], visitor)
        check(
            "task_preference" not in t.one(fresh, "project_memory_lead")
            and t.one(fresh, "source_guide")["assessment"]["current"] is None,
            "retired verdict copied to a new version",
        )
        now = receipt(lab, "next", "defer")
        check(old["memory_id"] == now["memory_id"] and now["revision"] == 2, "wrong version")
        withdrawn = await step(
            "withdraw",
            [("project_memory", {"op": "withdraw", "id": "routing", "expected_revision": 2})],
            writer,
            True,
            withdraw=True,
        )
        check(withdrawn["tools"] == [["project.memory", True]], "withdrawal refused")
        options = {}

        def show(notes):
            (row,) = notes["guide_preferences"]["rows"]
            check(row[:3] == [old["memory_id"], 2, "defer"], "listing retained stale preference")
            options["token"] = row[3]
            return assess("useful", row[3])(notes)

        refused = await step("reset-only", [LIST, show], visitor)
        check(not refused["assessments"] and not refused["tools"][-1][1], "reset token changed a verdict")
        stale = await step("replayed", [assess("reset", options["token"])], visitor)
        check(not stale["assessments"] and not stale["tools"][-1][1], "token survived cold restore")

        def reset(notes):
            return assess("reset", notes["guide_preferences"]["rows"][0][3])(notes)

        cleared = await step("cleared", [LIST, reset], visitor)
        check(not t.cards(cleared, "project_memory_lead"), "withdrawn version suggested")
        receipt(lab, "cleared", "reset")
        none = await step("empty", [LIST, t.SEARCH], visitor)
        check(none["hits"] == [] and not t.cards(none, "guide_preferences"), "reset recreated publication")
    return lab.rows


async def guards(binary, root):
    lab = Lab(binary, root)
    await seed(lab)
    wrong = assess("retire", "0" * 32)
    old = {}

    def park(notes):
        old["action"] = assess("retire")(notes)
        return LIST

    def race(notes):
        action = assess("retire")(notes)
        (lab.project / t.PATHS[0]).write_bytes(("# changed\n" + t.FILES[t.PATHS[0]]).encode())
        return action

    def restore(_):
        (lab.project / t.PATHS[0]).write_bytes(t.FILES[t.PATHS[0]].encode())
        return t.READS[0]

    for name, steps, options in [
        ("too-soon", [t.SEARCH, assess("useful")], {}),
        ("partial", [t.SEARCH, ("fs_read", t.RANGES[0]), assess("useful")], {}),
        ("wrong", [t.SEARCH, wrong], {}),
        ("expired", [t.SEARCH, park, lambda _: old["action"]], {}),
        ("sibling", [t.SEARCH, assess("defer")], {"additional": {1: [t.READS[0]]}}),
        ("unsupported", [t.SEARCH, wrong], {"mode": "adaptive"}),
        ("race", [t.SEARCH, race, restore], {}),
    ]:
        r = await lab.run(name, steps, **options)
        check(
            not r["assessments"] and not r["writes"] and ["task.notes", False] in r["tools"],
            "invalid judgement accepted " + name,
        )
        if name == "unsupported":
            check("assessment" not in t.one(r, "source_guide"), "assessment exposed on legacy mode")
    other = await lab.run("other-task", [t.SEARCH, old["action"]])
    check(not other["assessments"] and not other["tools"][-1][1], "wrong consumer")
    return lab.rows


async def revision(binary, root):
    lab = Lab(binary, root)
    await seed(lab)
    extra = {1: MARKS[1:]}
    trial = await lab.run("ignore", [t.SEARCH, MARKS[0]], additional=extra, derive=True)
    check(
        t.one(trial, "lesson_candidate")["source"] == "revised_guide" and not trial["writes"],
        "revision invitation missing or forced",
    )
    changed = await lab.run("retain", [t.SEARCH, MARKS[0], t.retain("revised")], additional=extra)
    check(
        changed["writes"] == 1 and t.local_note(root / "retain")["basis"]["plan"]["ranges"] == RANGES,
        "revision not persisted",
    )
    original = await lab.run("published", [t.SEARCH])
    check(
        len(original["hits"]) == 1 and t.one(original, "source_guide")["not_in_request"] == t.RANGES,
        "private revision replaced the public head",
    )
    manual = copy.deepcopy(t.GUIDE)
    manual.update(
        id="edited", text="Check the live delivery branch.", plan={"kind": "guide", "ranges": RANGES}
    )
    edited = await lab.run("edit", [t.SEARCH, MARKS[0], ("task_notes", manual)], additional=extra)
    check(
        edited["writes"] == 1 and t.local_note(root / "edit")["text"] == manual["text"],
        "edited proposal lost",
    )
    for name, reads in [
        ("same", [previous.A, previous.B]),
        ("partial", [("fs_read", dict(**r, keep_lines=["this"])) for r in RANGES]),
    ]:
        none = await lab.run(name, [t.SEARCH, reads[0]], additional={1: reads[1:]})
        check(not t.cards(none, "lesson_candidate"), "unchanged or partial proposal")
    return lab.rows


async def combine(binary, root):
    lab = Lab(binary, root)
    for i, name in enumerate(("first", "second")):
        plan = {**t.GUIDE, "id": name, "plan": {"kind": "guide", "ranges": [t.RANGES[i]]}}
        row = await lab.run(
            name,
            [t.READS[i], ("task_notes", plan), ("project_memory", {**t.PUBLISH[1], "id": name})],
            publish=True,
        )
        check(row["writes"] == 1 and row["tools"][-1][1], "setup publication failed")
    ambiguous = await lab.run("catalog", [t.SEARCH])
    check(len(ambiguous["hits"]) == 2 and not t.cards(ambiguous, "source_guide"), "ambiguous lead")
    hits = json.loads(t.note_output(root / "catalog")[-1]["model_content"])["matches"]
    lookups = [("project_memory", {"op": "search", "query": h["memory_id"], "limit": 1}) for h in hits]
    offered = await lab.run(
        "combine", [*lookups, previous.A, t.retain("joined")], additional={2: [previous.B]}
    )
    draft = t.one(offered, "lesson_candidate")
    local = t.local_note(root / "combine")
    check(
        offered["writes"] == 1
        and draft["source"] == "combined_guide"
        and local["basis"]["plan"]["ranges"] == t.RANGES
        and len(local["evidence"]) == 2
        and all(e["tool"] == "fs.read" for e in local["evidence"])
        and not any(s in local["text"] for s in ("quartz", "cobalt", "47")),
        "combined proposal lost provenance",
    )
    unchanged = await lab.run("unchanged", [t.SEARCH])
    check(len(unchanged["hits"]) == 2 and not unchanged["writes"], "combination edited a public note")
    missing = await lab.run(
        "no-originals", [*lookups, previous.TARGETS[0]], additional={2: previous.TARGETS[1:]}
    )
    check(not t.cards(missing, "lesson_candidate"), "partial pages became evidence")

    def swap(notes):
        reply = t.retain("old")(notes)
        (lab.project / t.PATHS[0]).write_bytes(("# modified\n" + t.FILES[t.PATHS[0]]).encode())
        return reply

    def restore(_):
        (lab.project / t.PATHS[0]).write_bytes(t.FILES[t.PATHS[0]].encode())
        return t.READS[0]

    stale = await lab.run("race", [*lookups, previous.A, swap, restore], additional={2: [previous.B]})
    check(not stale["writes"] and ["task.notes", False] in stale["tools"], "stale merge saved")
    return lab.rows


def request(intent="collect", targets=RANGES, gaps=False, **overrides):
    review = {"intent": intent, "targets": targets}
    if intent == "challenge":
        review["hypothesis"] = HYPOTHESIS
    return "research_request", {**t.RESEARCH[1], "review": review, "gaps_only": gaps, **overrides}


def confirmed(req):
    # The responder may use only checked excerpts or the parent's own
    # numbered reads. Ignore all opinion, claim text, hints and archive data.
    items = [
        m for m in req["messages"] if m["role"] == "tool" and (m.get("content") or "").startswith("file=")
    ]
    (checklist,) = [json.loads(m["content"]) for m in req["messages"] if m.get("name") == "research_check"]
    for path, start, end, state, _, excerpt in checklist["targets"]:
        check(state == "read" and excerpt, "unverified target")
        lines = excerpt.splitlines()
        check(len(lines) == end - start + 1, "missing line")
        items.append(
            {
                "role": "tool",
                "content": "file="
                + json.dumps(path)
                + "\n"
                + "\n".join(f"{n} | {s}" for n, s in enumerate(lines, start)),
            }
        )
    return t.current_answer({"messages": items})


async def research(binary, root):
    lab = Lab(binary, root)

    async def run(name, steps, **opts):
        return await lab.run(name, steps, child=True, child_reads=opts.pop("child_reads", STEPS), **opts)

    def derive():
        return confirmed(lab.latest)

    plain = await run("ordinary", [t.RESEARCH])
    check(
        plain["child"] == 3 and not t.cards(plain, "research_check") and not t.cards(plain, "research_goal"),
        "ordinary dispatch changed",
    )
    detail = await run("collect", [request()], answer=derive)
    check(
        detail["child"] == 2
        and json.loads(detail["answer"]) == t.EXPECTED
        and not t.cards(detail, "research_evidence"),
        "unneeded summary or incomplete answer",
    )
    goals = t.cards(detail, "research_goal")
    check([sum(v[-1] for v in msg["targets"]) for msg in goals] == [0, 1], "child progress wrong")
    check(
        t.one(detail, "research_check")["child_verdict"] is None
        and all(not m["child_analysis_included"] for m in t.cards(detail, "research_effort")),
        "invented analysis",
    )
    (stop,) = [e for e in t.events(root / "collect") if e["type"] == "research_stopped"]
    check(stop["reason"]["kind"] == "target_lines_read" and stop["child_decisions"] == 2, "collection stop")
    partial = await run("narrow", [t.READS[0], request(gaps=True)], child_reads=STEPS[1:], answer=derive)
    check(partial["child"] == 1 and json.loads(partial["answer"]) == t.EXPECTED, "one missing page")
    check(
        all(
            t.PATHS[0] not in json.dumps(req) for req, s in zip(lab.packets, partial["surface"]) if s["child"]
        ),
        "skipped file in child",
    )
    covered = await run("whole", [*t.READS[:2], request(gaps=True)], derive=True)
    check(covered["child"] == 0 and not t.cards(covered, "research_check"), "fully visible files delegated")
    challenge = await run("challenge", [request("challenge")], child_reply=json.dumps(VALID), answer=derive)
    checked = t.one(challenge, "research_check")
    check(
        challenge["child"] == 3
        and checked["cited_verdict"]
        and checked["child_verdict"] == "contradicts"
        and json.loads(challenge["answer"]) == t.EXPECTED
        and all(r[4] for r in checked["targets"])
        and all(c["hypothesis"] == HYPOTHESIS for c in t.cards(challenge, "research_goal"))
        and not t.cards(challenge, "lesson_candidate"),
        "independent report conflated with reading",
    )
    # Same original observations but a deliberately wrong interpretation.
    wrong = await run(
        "wrong-judgment",
        [request("challenge")],
        child_reply=json.dumps({**VALID, "verdict": "supports"}),
        answer=derive,
    )
    check(
        t.one(wrong, "research_check")["cited_verdict"]
        and json.loads(wrong["answer"]) == t.EXPECTED
        and not wrong["writes"],
        "bad child interpretation overrode the quoted lines",
    )
    return lab.rows


async def boundaries(binary, root):
    lab = Lab(binary, root)

    async def run(name, steps, **options):
        return await lab.run(
            name, steps, child=True, child_reads=options.pop("child_reads", STEPS), **options
        )

    for label, action, opts in [
        ("challenge-gaps", request("challenge", gaps=True), {}),
        ("moved-target", request(targets=[{**RANGES[0], "path": t.PATHS[2]}, RANGES[1]]), {}),
        ("duplicate", request(targets=[RANGES[0], RANGES[0]]), {}),
        ("too-wide", request(targets=[{**RANGES[0], "start_line": 1}, RANGES[1]]), {}),
        ("one-unbounded", request(targets=RANGES[:1]), {}),
        ("wrong-purpose", request("unexpected"), {}),
        ("disabled", request(), {"mode": "adaptive"}),
        (
            "scope",
            request(
                targets=[{**RANGES[0], "path": t.PATHS[2]}, RANGES[1]], paths=t.PATHS[2:3] + t.PATHS[1:2]
            ),
            {},
        ),
    ]:
        row = await run(label, [action], **opts)
        check(
            not row["child"]
            and ["research.request", False] in row["tools"]
            and not t.cards(row, "research_check"),
            "invalid review admitted " + label,
        )
    for label, report, reads in [
        ("open", {**VALID, "open": ["Check deployment"]}, STEPS),
        ("insufficient", {**VALID, "claims": t.CLAIMS["claims"][:1]}, STEPS),
        (
            "unsupported",
            VALID,
            [("research_read", {"path": t.PATHS[0], "start_line": 1, "line_count": 2}), STEPS[1]],
        ),
        ("parse", {"verdict": "supports", "claims": [], "open": []}, STEPS),
        ("uncertain", {**VALID, "verdict": "unresolved"}, STEPS),
    ]:
        row = await run(label, [request("challenge")], child_reply=json.dumps(report), child_reads=reads)
        checked = t.one(row, "research_check")
        check(
            not checked["cited_verdict"] and not t.cards(row, "lesson_candidate"),
            "unconfirmed verdict qualified " + label,
        )
        if label == "unsupported":
            check(not checked["all_excerpts"] and checked["targets"][0][5] is None, "unread lines exposed")
            check(t.one(row, "research_evidence")["unsupported_citations"] == 1, "missing rejection")
    capped = await run("budget", [request("challenge")], cap={"max_requests": 5})
    check(
        capped["parent"] == 3
        and capped["child"] == 2
        and t.one(capped, "research_check")["child_verdict"] is None,
        "report fabricated or no parent reserve",
    )
    limited = await run("partial", [request(max_decisions=2)], child_reads=[STEPS[0], STEPS[0]])
    check(
        not t.one(limited, "research_check")["all_excerpts"]
        and any(
            e["type"] == "research_stopped" and e["reason"]["kind"] == "child_decision_limit"
            for e in t.events(root / "partial")
        ),
        "partial collection looked finished",
    )
    outside = await run(
        "past-end",
        [
            *t.READS[:2],
            request(gaps=True, targets=[{**RANGES[0], "start_line": 7, "end_line": 8}, RANGES[1]]),
        ],
        child_reads=STEPS[:1],
        child_reply="UNREQUESTED_ANALYSIS_842",
    )
    check(outside["child"] and not t.one(outside, "research_check")["all_excerpts"], "EOF promoted")
    check(
        not any(v["child_analysis_included"] for v in t.cards(outside, "research_effort"))
        and all("UNREQUESTED_ANALYSIS_842" not in json.dumps(packet) for packet in lab.packets),
        "early child opinion replaced an incomplete collection",
    )
    # The file is larger than the normal whole-page calculation limit.
    with (lab.project / t.PATHS[0]).open("ab") as out:
        out.write(b"# Unrelated long source tail.\n" * 1300)
    wide = await run("large", [request()], answer=lambda: confirmed(lab.latest))
    check(
        t.one(wide, "research_check")["all_excerpts"]
        and json.loads(wide["answer"]) == t.EXPECTED
        and "Unrelated long source tail" not in json.dumps(t.cards(wide, "research_check")),
        "large source or overexposure",
    )
    (lab.project / t.PATHS[0]).write_bytes(("line\n" * 3 + "x" * 4200 + "\ntail\n").encode())
    clipped = await run("clipped", [request(max_decisions=2)])
    first = t.one(clipped, "research_check")["targets"][0]
    check(first[3] == "missing" and first[5] is None, "clipped line credited")
    return lab.rows


async def restoration(binary, root):
    lab = Lab(binary, root)
    with t.session.transport(root, dict(t.session.LIMITS, max_requests=50)) as channel:

        async def run(name, steps, owner=None, **options):
            return await lab.run(
                name,
                steps,
                child=True,
                session_name="resume",
                channel=channel,
                owner=owner,
                child_reads=STEPS,
                **options,
            )

        ready = await run("first", [request()])
        active = ready["task"]
        restored = await run("reopen", [], active, answer=lambda: confirmed(lab.latest))
        check(
            not restored["child"]
            and not restored["tools"]
            and t.one(restored, "research_check")["all_excerpts"]
            and json.loads(restored["answer"]) == t.EXPECTED,
            "cold restore failed",
        )
        (lab.project / t.PATHS[0]).write_bytes(("# next\n" + t.FILES[t.PATHS[0]]).encode())
        changed = await run("changed", [t.READS[0]], active)
        check(
            not t.cards(changed, "research_check") and not any(s["handoff"] for s in changed["surface"]),
            "stale handoff",
        )
    return lab.rows


async def budget(binary, root):
    lab = Lab(binary, root)

    def schema(index):
        req = lab.packets[index]
        return next(
            (
                t["function"]["parameters"]
                for t in req.get("tools", [])
                if t["function"]["name"] == "research_request"
            ),
            None,
        )

    def single(index):
        s = schema(index)
        check(
            s is not None
            and "review" in s["required"]
            and s["properties"]["max_decisions"]["maximum"] == 1
            and s["properties"]["review"]["properties"]["intent"]["enum"] == ["collect"],
            "one-slot schema",
        )

    tiny = await lab.run("tiny", [], child=True, cap={"max_requests": 3})
    check(not tiny["scopes"] and schema(0) is None, "unaffordable child suggested")
    first = await lab.run(
        "batch",
        [request(max_decisions=1)],
        child=True,
        cap={"max_requests": 4},
        child_reads=STEPS[:1],
        additional={1: STEPS[1:]},
        answer=lambda: confirmed(lab.latest),
    )
    single(0)
    check(
        first["child"] == 1
        and first["parent"] == 3
        and first["scopes"][0][1]["collect_only"]
        and json.loads(first["answer"]) == t.EXPECTED,
        "one batch overspent or answers unavailable",
    )
    after = await lab.run(
        "after-read",
        [t.READS[0], request(gaps=True, max_decisions=1)],
        child=True,
        cap={"max_requests": 5},
        child_reads=STEPS[1:],
        answer=lambda: confirmed(lab.latest),
    )
    single(1)
    check(
        after["child"] == 1 and after["parent"] == 4 and json.loads(after["answer"]) == t.EXPECTED,
        "second decision budget",
    )
    for name, op in (
        ("ordinary", t.RESEARCH),
        ("opinion", request("challenge")),
        ("one-claim", request("challenge", max_decisions=1)),
    ):
        denied = await lab.run(name, [op], child=True, cap={"max_requests": 4})
        check(
            not denied["child"] and ["research.request", False] in denied["tools"],
            "independent check took a single slot",
        )
    partial = await lab.run(
        "incomplete", [request(max_decisions=1)], child=True, cap={"max_requests": 4}, child_reads=STEPS[:1]
    )
    target = t.one(partial, "research_check")
    check(
        partial["child"] == 1 and not target["all_excerpts"] and target["targets"][1][3] == "missing",
        "unseen target covered",
    )
    local = await lab.run(
        "no-ledger",
        [request(max_decisions=1)],
        child=True,
        child_reads=STEPS[:1],
        additional={1: STEPS[1:]},
        feedback=False,
    )
    check(
        local["child"] == 1
        and all(
            v["observed_request_slots_including_this"] is None for v in t.cards(local, "research_effort")
        ),
        "unknown ledger treated as a number",
    )
    return lab.rows


def metrics(row):
    views = row["surface"]
    return {
        "delivered": row["delivered"],
        "parent": row["parent"],
        "child": row["child"],
        "direct_lines": row["numbered_lines"],
        "writes": row["writes"],
        "assessments": row["assessments"],
        "approvals": row["approvals"],
        "request_bytes": row["request_bytes"],
        "child_bytes": sum(v["bytes"] for v in views if v["child"]),
        "last_parent_bytes": views[-1]["bytes"],
        "schema_bytes": sum(v["tool_bytes"] for v in views),
        "target_reports": len(t.cards(row, "research_check")),
    }


async def costs(binary, root):
    # Same expected answer on all routes. Only the local responder selects
    # the actions. No cost is attributed to cached tokens in these controls.
    from transfer_cost_loopback import from_search

    lab = Lab(binary, root)

    async def sample(name, steps, **options):
        r = await lab.run(name, steps, **options)
        check(json.loads(r["answer"]) == t.EXPECTED, "not the same answer")
        wire = json.loads((root / name / "wire.json").read_bytes())
        sent = [a["wire_prefix"] for a in wire["attempts"] if a["state"] == "completed"]
        check(
            len(sent) == r["parent"] + r["child"]
            and sum(a["wire_bytes"] for a in sent) == r["request_bytes"]
            and all(a["comparison"] == "adjacent" for a in sent[1:]),
            "unaccounted requests",
        )
        # Comparing a child with an unrelated parent is not a prefix hit.
        pairs = [
            p for i, p in enumerate(sent) if i and r["surface"][i - 1]["child"] == r["surface"][i]["child"]
        ]
        r["wire"] = {
            "same_role_pairs": len(pairs),
            "tools_changed": sum(p["tools_changed"] for p in pairs),
            "prefix_lower_bound": sum(p["prefix_bytes_lower_bound"] for p in pairs),
        }

    def pair(notes):
        hits = set()
        for m in lab.latest["messages"]:
            if m["role"] == "tool":
                hits.update(re.findall(r"^file\s+([a-z]+\.py)", m.get("content") or "", re.MULTILINE))
        check({"policy.py", "dispatch.py"} <= hits, "directory proof missing")
        return t.READS[0]

    for mode in ("adaptive", "deliberate"):
        common = {"mode": mode, "derive": True}
        await sample(
            "known-" + mode,
            t.READS[:1],
            additional={0: t.READS[1:2]},
            question="Inspect `harbor/policy.py` and the dispatcher for the default, priority lane and timeout.",
            **common,
        )
        steps = [ROOT]
        if mode == "adaptive":
            steps += [
                ("capability_manage", {"op": "load", "name": "fs.list"}),
                ("fs_list", {"path": "harbor"}),
            ]
        else:
            steps += [command]
        await sample(
            "recover-" + mode,
            [*steps, pair],
            question="Check delivery lanes and timeout in `harbor/`. Use current code.",
            additional={len(steps): t.READS[1:2]},
            **common,
        )
        extra = {1: []}

        def locate(notes):
            return "search_grep", notes["source_lookup"]["find_source"]

        def search_pair(notes, batch=extra):
            reads = [from_search(lab, i, narrow=True)(notes) for i in range(2)]
            batch[1] = reads[1:]
            return reads[0]

        await sample("grep-" + mode, [locate, search_pair], additional=extra, **common)

    for tag, op in [("ordinary", t.RESEARCH), ("collect", request()), ("challenge", request("challenge"))]:

        def answer(is_plain=tag == "ordinary"):
            return previous.from_confirmed_lines(lab) if is_plain else confirmed(lab.latest)

        for batch in (False, True):
            await sample(
                tag + ("-batch" if batch else "-serial"),
                [op],
                child=True,
                answer=answer,
                child_reads=STEPS[:1] if batch else STEPS,
                additional={1: STEPS[1:]} if batch else None,
                child_reply=json.dumps(VALID if tag == "challenge" else t.CLAIMS),
            )
    await seed(lab)
    for mode in ("adaptive", "deliberate"):
        await sample(
            "lookup-" + mode,
            [t.SEARCH, previous.TARGETS[0]],
            mode=mode,
            derive=True,
            additional={1: previous.TARGETS[1:]},
        )
    await sample(
        "assess",
        [t.SEARCH, previous.TARGETS[0], assess("useful")],
        additional={1: previous.TARGETS[1:]},
        derive=True,
    )
    receipt(lab, "assess", "useful")
    return lab.rows


async def closeout(binary, root):
    lab = Lab(binary, root)
    q = "Check the current normal lane, alert lane and timeout in `harbor/`. Use current sources."
    discover = "capability_manage", {"op": "search", "query": "UnrelatedHarborToken9192"}

    def terminal(name, expect):
        final = lab.packets[-1]
        events = list(t.events(lab.root / name))
        scope = [e["report"] for e in events if e["type"] == "tool_surface_planned"][-1]
        status = [e["reason"] for e in events if e["type"] == "autonomous_execution_stopped"]
        last = any(v["reason"] == "provider_budget_finalization" for v in scope["omitted"])
        check(last == expect, "wrong last-request audit " + name)
        if expect:
            check(
                not final.get("tools") and not scope["selected_total"] and status == ["cumulative_budget"],
                "not a reserved reply",
            )
            check(not any(e["type"] == "task_completed" for e in events), "budget reply closed a task")
            check(
                not any(e["type"] == "autonomous_execution_reviewed" for e in events),
                "a further review consumed the final slot",
            )

    def pair(notes):
        check(not notes.get("source_start"), "suggestion survived a successful listing")
        text = "\n".join(m.get("content") or "" for m in lab.latest["messages"] if m["role"] == "tool")
        check("policy.py" in text and "dispatch.py" in text, "missing directory evidence")
        return t.READS[0]

    row = await lab.run(
        "recovery",
        [ROOT, discover, command, pair],
        question=q,
        cap={"max_requests": 5},
        additional={3: t.READS[1:2]},
        derive=True,
    )
    check(
        row["parent"] == 5
        and row["tools"]
        == [
            ["fs.read", False],
            ["capability.manage", True],
            ["fs.list", True],
            ["fs.read", True],
            ["fs.read", True],
        ],
        "discovery displaced listing",
    )
    terminal("recovery", True)
    last = await lab.run(
        "last", [t.READS[0]], question=q, cap={"max_requests": 2}, additional={0: t.READS[1:2]}, derive=True
    )
    check(last["parent"] == 2, "unaffordable review")
    terminal("last", True)
    late = await lab.run(
        "late",
        [ROOT, discover, ("fs_read", {"path": "harbor"}), command],
        question=q,
        cap={"max_requests": 6},
    )
    check(
        late["tools"][-1] == ["fs.list", True]
        and late["surface"][3]["cards"]["source_start"]["arguments"] == {"path": "harbor"},
        "directory recovery lost",
    )
    for name, opts in [("room", {}), ("unknown", {"feedback": False}), ("prior", {"mode": "adaptive"})]:
        live = await lab.run(name, [t.READS[0]], cap={"max_requests": 6}, **opts)
        check(live["parent"] == 3, "premature closeout " + name)
        terminal(name, False)
    other = await lab.run("scope", [discover], question="Check `a/` and `b/`.")
    check(not t.cards(other, "source_start"), "directory outside explicit scope")
    limited = await lab.run("bounded", [ROOT, discover, discover], question=q)
    check("source_start" not in limited["surface"][3]["cards"], "search recovery renewed")
    return lab.rows


async def changed_at_reply(binary, root):
    # Change an isolated fixture only after seeing its original in a
    # text-only request. The subsequent delivery fence must still run.
    project = root / "project"
    t.seed(project)
    q = "Read the current value of lane in `harbor/policy.py`. Inspect only."
    seen = []
    with t.session.transport(root, dict(t.session.LIMITS, max_requests=2)) as channel:
        _, plans, callbacks, relay = channel

        def capture(phase, index, req):
            seen.append(req)
            if index == 1:
                check(not req.get("tools"), "expected a reserved reply")
                check(
                    any(
                        m["role"] == "tool" and "quartz" in (m.get("content") or "") for m in req["messages"]
                    ),
                    "original absent",
                )
                (project / t.PATHS[0]).write_bytes(t.FILES[t.PATHS[0]].replace("quartz", "flint").encode())
            plans[phase] = (t.READS[:1], "The current lane is quartz.")

        callbacks.update(observe=capture, forward=lambda *_: None)
        settings = t.session.native_profile(
            root,
            project,
            relay.base_url,
            t.session.MODEL,
            state=root / "state",
            extra_tools=("fs.read", "task.notes", "project.memory"),
        )
        t.session.configure(settings, "solo")
        cfg = t.session.read(settings)
        cfg["environment"].update(
            FOCUS_AGENT_DECISION_NOTES="deliberate",
            FOCUS_AGENT_CONTEXT_BLOCKS="1",
            FOCUS_AGENT_READ_TOGETHER="1",
        )
        write_json(settings, cfg)
        await t.session.native_turn(
            binary, root, project, settings, relay.token, "stale", q, lambda name, args: name == "fs.read"
        )
        view = await t.session.inspect(binary, project, settings, "--session=stale", "--review", "--jsonl")
        write_json(root / "review.json", view)
    ev = list(t.events(root))
    check(
        len(seen) == 2
        and view["delivery"] == "not_delivered"
        and not view.get("answer")
        and not any(e["type"] == "assistant_message" for e in ev)
        and any(e["type"] == "turn_failed" for e in ev),
        "obsolete reply escaped",
    )
    check(any(e["type"] == "failure" and t.PATHS[0] in e.get("message", "") for e in ev), "missing reason")
    return {
        "parent": len(seen),
        "child": 0,
        "changed_during_reply": True,
        "delivery": view["delivery"],
        "text_only": True,
    }


async def main(args):
    binary = args.binary.resolve(strict=True)
    root = args.output.resolve()
    root.mkdir(parents=True)
    results = {"binary": digest(binary), "groups": {}, "external_model_calls": 0}
    results["reply_race"] = await changed_at_reply(binary, root / "reply-race")
    for fn in (
        startup,
        preference,
        versions,
        guards,
        revision,
        combine,
        research,
        boundaries,
        restoration,
        budget,
        closeout,
        costs,
    ):
        rows = await fn(binary, root / fn.__name__)
        results["groups"][fn.__name__] = {
            name: {**metrics(row), **row.get("wire", {})} for name, row in rows.items()
        }
        write_json(root / "CONTROL.json", results)


if __name__ == "__main__":
    cli = argparse.ArgumentParser(description=__doc__)
    for flag in ("binary", "output"):
        cli.add_argument("--" + flag, type=Path, required=True)
    asyncio.run(main(cli.parse_args()))
