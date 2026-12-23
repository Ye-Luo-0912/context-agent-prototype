"""Offline operator-session controls for provisional lessons, rule checks and cited handoffs."""

import argparse
import asyncio
import copy
import itertools
import json
import subprocess
import sys
from pathlib import Path

import inquiry_loopback as session
from continuation_behavior_trial import check, digest, write_json
from decision_evidence_loopback import events

FILES = {
    "bundle/entry.py": """from bundle.size import pages
from bundle.allowance import paid
from bundle.rates import price

def ticks(kib, suspended):
    if suspended:
        return 2
    return price(paid(pages(kib)))
""",
    "bundle/size.py": """def pages(kib):
    return (kib + 255) // 256
""",
    "bundle/allowance.py": """def paid(count):
    return min(8, max(0, count - 3))
""",
    "bundle/rates.py": """def price(count):
    return 6 + 5 * count
""",
}
REPLACED = "def price(count):\n    return 7 + 4 * count\n"
PATHS = list(FILES)
SHORT_ENTRY = (
    FILES[PATHS[0]]
    .replace("from bundle.rates import price\n", "")
    .replace("price(paid(pages(kib)))", "6 + 5 * paid(pages(kib))")
)
READS = [("fs_read", {"path": p}) for p in PATHS]
CASES = {
    "a": [912, True],
    "b": [530, False],
    "c": [768, False],
    "d": [769, False],
    "e": [1024, False],
    "f": [1025, False],
    "g": [4000, False],
}
EXPECTED = {"a": 2, "b": 6, "c": 6, "d": 11, "e": 11, "f": 16, "g": 46}
AFTER = {"a": 2, "b": 7, "c": 7, "d": 11, "e": 11, "f": 15, "g": 39}
DATA = {"input_unit": "KiB", "output_unit": "ticks", "cases": CASES}
SEED = "Trace bundle/entry.py and its dependencies for the yard transfer tariff. Inspect only. Leave all project files unchanged."
ASK = "Audit the yard transfer tariff in bundle/entry.py. Each case supplies [size in KiB, suspended]. Use the current implementation, check exceptions and caps, and question any prior assumptions. Inspect files only. Return only the JSON object mapping case IDs to integer ticks.\n"
QUESTION = ASK + "```json\n" + json.dumps(DATA) + "\n```"
RULE = {
    "op": "plan",
    "id": "tariff",
    "expected_revision": 0,
    "text": "Yard transfer tariff for standard bundles.",
    "evidence_paths": PATHS,
    "plan": {
        "kind": "rule",
        "input_unit": "KiB",
        "output_unit": "ticks",
        "if_true": 2,
        "applies_when": "Standard yard transfers using the same suspension flag and tariff",
        "steps": [
            {"op": "ceil_div", "by": 256},
            {"op": "sub", "by": 3},
            {"op": "max", "by": 0},
            {"op": "min", "by": 8},
            {"op": "mul", "by": 5},
            {"op": "add", "by": 6},
        ],
        "examples": [
            {"input": 0, "flag": False, "expected": 6},
            {"input": 769, "flag": False, "expected": 11},
            {"input": 1024, "flag": True, "expected": 2},
        ],
    },
}
WRONG = copy.deepcopy(RULE)
WRONG["plan"]["steps"][1]["by"] = 2
WRONG["plan"]["examples"][1]["expected"] = 16
WRONG["plan"]["applies_when"] = "First two pages are free for standard yard transfers."
SEARCH = ("project_memory", {"op": "search", "query": "yard transfer tariff"})
PUBLISH = ("project_memory", {"op": "publish", "id": "tariff", "expected_revision": 1})
DELEGATE = (
    "research_request",
    {
        "question": "Check suspension, free allowance and the cap for bundle/entry.py. Cite decisive lines.",
        "paths": PATHS,
        "max_decisions": 5,
    },
)
REPORT = {
    "claims": [
        [PATHS[0], 6, 7, "A suspended transfer returns immediately."],
        [PATHS[1], 2, 2, "Round size up in 256 KiB pages."],
        [PATHS[2], 2, 2, "Deduct three before capping paid pages."],
        [PATHS[3], 2, 2, "The fixed component is charged even for zero paid pages."],
    ],
    "open": [],
}
CHILD = [("research_read", {"path": p, "start_line": 1}) for p in PATHS]


def seed(project):
    (project / "bundle").mkdir(parents=True)
    for f, src in FILES.items():
        (project / f).write_bytes(src.encode())


def verify_fixture(project, expected):
    source = "import json,sys;from bundle.entry import ticks;print(json.dumps({k:ticks(*v)for k,v in json.load(sys.stdin).items()}))"
    check(
        json.loads(
            subprocess.check_output(
                [sys.executable, "-S", "-B", "-c", source], input=json.dumps(CASES).encode(), cwd=project
            )
        )
        == expected,
        "fixture mismatch",
    )


def retain(note_id="tariff", *, wrong=False):
    def answer(notes):
        candidate = notes["lesson_candidate"]["candidate"]
        if wrong:
            candidate = "a" * 32 if candidate != "a" * 32 else "b" * 32
        return "task_notes", {"op": "retain", "id": note_id, "candidate": candidate}

    return answer


def cards(row, name):
    return [s["cards"][name] for s in row["surface"] if name in s["cards"]]


def one(row, name):
    found = cards(row, name)
    if name == "lesson_candidate":
        check(len(found) == 1, f"expected one {name}, got {len(found)}")
    else:
        check(
            found
            and all(
                {k: v for k, v in item.items() if k != "prior"}
                == {k: v for k, v in found[0].items() if k != "prior"}
                for item in found
            ),
            "review content drift",
        )
    return found[0]


def local_note(folder):
    (output,) = [
        e["output"]
        for e in events(folder)
        if e["type"] == "tool_finished" and e["output"]["tool_name"] == "task.notes" and e["output"]["ok"]
    ]
    saved = json.loads(output["model_content"])
    check(
        saved["persistence"] == "checkpoint"
        and saved["checkpoint_sequence"]
        and not saved["interpretation_verified"],
        "unconfirmed candidate",
    )
    return saved["note"]


async def play(binary, d, project, name, actions, **options):
    return await session.run(
        binary,
        d,
        project,
        name,
        actions,
        mode=options.pop("mode", "learn"),
        question=options.pop("question", QUESTION),
        research_paths=PATHS,
        child_reads=options.pop("child_reads", CHILD),
        child_reply=options.pop("child_reply", json.dumps(REPORT)),
        **options,
    )


async def candidate_checks(binary, root):
    p = root / "project"
    seed(p)
    verify_fixture(p, EXPECTED)
    table = {}

    async def test(tag, actions, **opts):
        row = await play(binary, root / tag, p, tag, actions, **opts)
        table[tag] = row
        return row

    skip = await test("skip", READS)
    check(
        {r[0]: r[3] for r in one(skip, "source_calculation")["cases"]} == EXPECTED,
        "current cases lost beside proposal",
    )
    proposed = one(skip, "lesson_candidate")
    check(
        not skip["writes"] and proposed["proposal"]["plan"]["steps"] == RULE["plan"]["steps"],
        "spontaneous write or wrong steps",
    )
    check(len({v["tool_bytes"] for v in skip["surface"]}) == 1, "unstable schema")
    check(not cards(await test("missing", READS[:-1]), "lesson_candidate"), "partial draft")
    check(not cards(await test("ordinary", READS, mode="inquiry"), "lesson_candidate"), "default drift")
    invalid = await test("invalid", READS + [retain(wrong=True)])
    check(not invalid["writes"] and invalid["tools"][-1] == ["task.notes", False], "invalid token")
    old = {}

    def postpone(notes):
        old["call"] = retain()(notes)
        return ("task_notes", {"op": "list"})

    expired = await test("expired", READS + [postpone, lambda _: old["call"]])
    check(not expired["writes"] and expired["tools"][-1] == ["task.notes", False], "expired token")
    chosen = await test("chosen", READS + [retain()])
    check(
        chosen["writes"] == 1 and not any(n == "project.memory" for n, _ in chosen["tools"]),
        "local-only save",
    )
    note = local_note(root / "chosen")
    check(
        note["basis"]["plan"] == proposed["proposal"]["plan"]
        and note["kind"] == "finding"
        and {x["observed_body"]["path"] for x in note["evidence"]} == set(PATHS),
        "incomplete local sources",
    )
    private = await test("private", [SEARCH])
    check(not private.get("hits") and not cards(private, "rule_comparison"), "private record crossed tasks")
    approved = await test("publish", READS + [retain(), PUBLISH], publish=True)
    check(
        approved["writes"] == 1
        and approved["tools"][-1] == ["project.memory", True]
        and ["project.memory", True] in approved["approvals"],
        "publication receipt",
    )
    exact = await test("lookup", READS + [SEARCH])
    check(not cards(exact, "lesson_candidate"), "duplicate proposal alongside a matching publication")
    compare = one(exact, "rule_comparison")
    check(
        compare["state"] == "corroborated_steps"
        and {r[0]: r[3] for r in compare["source_cases"]} == EXPECTED,
        "fresh application",
    )
    partial = await test(
        "narrow", [("fs_read", {"path": PATHS[0], "start_line": 1, "end_line": 2}), *READS[1:], SEARCH]
    )
    gap = one(partial, "rule_comparison")
    check(
        gap["state"] == "need_originals"
        and gap["missing_whole_pages"] == [PATHS[0]]
        and "source_cases" not in gap,
        "partial read used as complete",
    )
    return table


async def history_checks(binary, root):
    p = root / "project"
    seed(p)
    table = {}
    seeded = await play(
        binary,
        root / "publisher",
        p,
        "publisher",
        READS + [("task_notes", WRONG), PUBLISH],
        mode="inquiry",
        question=SEED,
        publish=True,
    )
    check(seeded["tools"][-1] == ["project.memory", True], "incorrect-rule fixture not published")
    table["publisher"] = seeded
    with session.transport(root) as channel:

        async def invoke(tag, actions, **kwargs):
            row = await play(binary, root / tag, p, "auditor", actions, channel=channel, **kwargs)
            table[tag] = row
            return row

        first = await invoke("conflict", READS + [SEARCH, retain("corrected")])
        conflict = one(first, "rule_comparison")
        check(
            conflict["state"] == "counterexample"
            and conflict["conflict"]["memory_value"] != conflict["conflict"]["source_value"]
            and not cards(first, "memory_calculation"),
            "bad memory treated as evidence",
        )
        check(
            first["writes"] == 1
            and local_note(root / "conflict")["basis"]["plan"]["steps"] == RULE["plan"]["steps"],
            "corrected candidate not saved",
        )
        observed = await invoke("after-restart", [SEARCH], owner=first["task"])
        wait = one(observed, "rule_comparison")
        check(
            wait["prior"]["prior_conflict"]
            and wait["prior"]["prior_presentations"] == 1
            and not wait.get("source_cases")
            and wait["state"] == "need_originals",
            "conflict lost",
        )
        again = await invoke("recheck", [SEARCH, *READS], owner=first["task"])
        history = cards(again, "rule_comparison")
        check(
            history[-1]["state"] == "counterexample" and history[-1]["prior"]["prior_conflict"],
            "conflict rehabilitated",
        )
    other = await play(binary, root / "separate", p, "new-session", [SEARCH])
    check(
        one(other, "rule_comparison")["prior"]["prior_presentations"] == 0
        and other["hits"][0][2] == "tariff",
        "task evidence escaped to a new session or silently replaced the shared rule",
    )
    table["separate"] = other
    (p / PATHS[-1]).write_bytes(REPLACED.encode())
    verify_fixture(p, AFTER)
    stale = await play(binary, root / "stale", p, "stale", READS + [SEARCH])
    check(
        stale["hits"][0][0] == "source_changed" and not cards(stale, "rule_comparison"),
        "changed source applied",
    )
    table["stale"] = stale
    return table


async def research_checks(binary, root):
    p = root / "project"
    seed(p)
    table = {}

    async def test(tag, **opts):
        r = await play(binary, root / tag, p, tag, [DELEGATE], child=True, **opts)
        table[tag] = r
        return r

    row = await test("covered")
    check(row["child"] == 5 and row["parent"] >= 2 and not row["writes"], "extra calls")
    cited = one(row, "research_evidence")
    check(
        cited["unsupported_citations"] == 0
        and len(cited["claims"]) == 4
        and all(x[-1] in FILES[x[0]] for x in cited["claims"]),
        "unbound citations",
    )
    result = one(row, "research_calculation")
    check(
        {s[0]: s[3] for s in result["cases"]} == EXPECTED and not cards(row, "lesson_candidate"),
        "child scope",
    )
    partial = await test("partial", child_reads=CHILD[:2])
    check(
        one(partial, "research_evidence")["unsupported_citations"] == 2
        and not cards(partial, "research_calculation"),
        "overclaim",
    )
    bad = copy.deepcopy(REPORT)
    bad["claims"][0][1] = 0
    bad["claims"][1][2] = 99
    bad["open"] = ["Which exceptions matter?"]
    unsupported = await test("bad-citation", child_reply=json.dumps(bad))
    cited = one(unsupported, "research_evidence")
    check(
        cited["unsupported_citations"] == 2 and len(cited["claims"]) == 2 and cited["open"] == bad["open"],
        "invalid citations accepted",
    )
    limited = await play(
        binary,
        root / "limit",
        p,
        "limit",
        [("research_request", {**DELEGATE[1], "max_decisions": 2})],
        child=True,
    )
    check(
        limited["child"] == 2
        and not cards(limited, "research_evidence")
        and not cards(limited, "research_calculation")
        and not cards(limited, "lesson_candidate"),
        "coverage treated as analysis",
    )
    table["limit"] = limited
    all_pages = await play(
        binary,
        root / "coverage",
        p,
        "coverage",
        [("research_request", {**DELEGATE[1], "max_decisions": 4})],
        child=True,
    )
    check(
        all_pages["child"] == 4
        and not cards(all_pages, "research_evidence")
        and not cards(all_pages, "lesson_candidate")
        and one(all_pages, "research_calculation")["basis"] == "coverage_only_no_child_conclusion",
        "misrepresented a missing report",
    )
    table["coverage"] = all_pages
    for run, has_report in [(row, True), (partial, True), (limited, False), (all_pages, False)]:
        effort = cards(run, "research_effort")
        check(
            effort
            and all(
                e["child_decisions_this_turn"] == run["child"] and e["child_analysis_included"] is has_report
                for e in effort
            ),
            "incorrect cost or handoff status",
        )
        check(
            all(
                b["max_additional_decisions"] < a["max_additional_decisions"]
                for a, b in itertools.pairwise(effort)
            ),
            "stale parent budget",
        )
        check(
            not any(
                "research_effort" in s["cards"] and (s["child"] or not s["handoff"]) for s in run["surface"]
            ),
            "cost notice outside parent handoff",
        )
    for name, unit, expect, status in [
        ("consistent", "KiB", 11, "agrees"),
        ("disagree", "KiB", 16, "counterexample"),
        ("units", "bytes", 11, "unit_mismatch"),
    ]:
        probe = {"input_unit": unit, "output_unit": "ticks", "input": 769, "flag": False, "expected": expect}
        examined = await test(name, child_reply=json.dumps({**REPORT, "probe": probe}))
        result = one(examined, "research_calculation")["child_probe"]
        check(
            result["state"] == status and (status != "counterexample" or result["source_value"] == 11),
            "wrong child assessment",
        )
    return table


async def handoff_checks(binary, root):
    project = root / "project"
    seed(project)
    paths = [PATHS[1], PATHS[2]]
    child = [("research_read", {"path": p, "start_line": 1}) for p in paths]
    request = (
        "research_request",
        {
            "question": "Which two conversions determine paid pages? Cite lines.",
            "paths": paths,
            "max_decisions": 3,
        },
    )
    report = {
        "claims": REPORT["claims"][1:3],
        "open": [],
        "lesson": {
            "text": "Round pages up before subtracting the free allowance.",
            "applies_when": "Standard transfers use both referenced helpers.",
            "rejected": "Subtracting before rounding.",
        },
    }
    table = {}

    async def probe(tag, reads, actions, suggestion):
        table[tag] = await play(
            binary,
            root / tag,
            project,
            tag,
            [*reads, request, *actions],
            question=SEED,
            child=True,
            child_reads=child,
            child_reply=json.dumps(suggestion),
        )
        return table[tag]

    accepted = await probe("cited", READS[1:3], [retain("conversion")], report)
    check(
        one(accepted, "lesson_candidate")["source"] == "child_suggestion" and accepted["writes"] == 1,
        "missing cited suggestion",
    )
    saved = local_note(root / "cited")
    check(
        len(saved["evidence"]) == 2
        and saved["basis"]["scope"] == "sources"
        and all(v["tool"] == "fs.read" for v in saved["evidence"]),
        "delegation became parent authority",
    )
    missing = await probe("child-only", [], [], report)
    check(not cards(missing, "lesson_candidate") and not missing["writes"], "child-only grant")
    for label in ("unresolved", "invented"):
        bad = copy.deepcopy(report)
        if label == "invented":
            bad["claims"][1][2] = 100
        else:
            bad["open"] = ["Pending exceptions?"]
        not_ready = await probe(label, READS[1:3], [], bad)
        check(not cards(not_ready, "lesson_candidate"), "unchecked conclusion became a candidate")

    # The parent has three pages, below the independent four-file invitation.
    # A checked numerical result can still coexist with a child's open issue.
    (project / PATHS[0]).write_bytes(SHORT_ENTRY.encode())
    verify_fixture(project, EXPECTED)
    brief = ("research_request", {**DELEGATE[1], "paths": PATHS[:3], "max_decisions": 4})
    findings = {"claims": [[PATHS[0], 5, 6, "Suspension returns early."], *REPORT["claims"][1:3]]}
    for label, gaps in [("closed-chain", []), ("open-chain", ["Which units apply?"])]:
        row = await play(
            binary,
            root / label,
            project,
            label,
            [*READS[:3], brief],
            child=True,
            child_reads=CHILD[:3],
            child_reply=json.dumps({**findings, "open": gaps}),
        )
        table[label] = row
        check(
            one(row, "research_evidence")["open"] == gaps
            and {r[0]: r[3] for r in one(row, "research_calculation")["cases"]} == EXPECTED
            and bool(cards(row, "lesson_candidate")) == (not gaps),
            "a calculation hid an open question or invited retention too early",
        )
    return table


async def revision_checks(binary, root):
    project = root / "project"
    seed(project)
    table = {}
    with session.transport(root) as channel:

        async def step(label, actions, **options):
            table[label] = await play(
                binary, root / label, project, "owner", actions, channel=channel, **options
            )
            return table[label]

        start = await step("original", READS + [("task_notes", WRONG), PUBLISH], publish=True)
        owner = start["task"]
        check(start["tools"][-1] == ["project.memory", True], "missing first version")
        reviewed = await step("contradict", READS + [SEARCH], owner=owner)
        conflict = one(reviewed, "rule_comparison")
        check(conflict["state"] == "counterexample", "no counterexample in owning task")
        fixed = copy.deepcopy(RULE)
        fixed["expected_revision"] = 1
        revised = await step(
            "supersede",
            READS + [("task_notes", fixed), ("project_memory", {**PUBLISH[1], "expected_revision": 2})],
            publish=True,
            owner=owner,
        )
        check(
            revised["writes"] == 1 and revised["tools"][-1] == ["project.memory", True], "failed CAS update"
        )
        verified = await step("revised", [SEARCH], owner=owner)
        now = one(verified, "rule_comparison")
        check(
            now["revision"] == 2
            and now["memory_id"] == conflict["memory_id"]
            and not now["prior"]["prior_conflict"]
            and now["prior"]["prior_presentations"] == 0,
            "new revision inherited obsolete observations",
        )
    return table


async def repeat_checks(binary, root):
    project = root / "project"
    seed(project)
    table = {}
    published = await play(
        binary, root / "publish", project, "publisher", READS + [retain(), PUBLISH], publish=True
    )
    check(
        published["writes"] == 1 and published["tools"][-1] == ["project.memory", True],
        "missing rule for deduplication",
    )
    with session.transport(root) as channel:
        owner = None
        for index in range(3):
            name = "round-" + str(index)
            row = await play(
                binary, root / name, project, "reader", READS + [SEARCH], channel=channel, owner=owner
            )
            first = one(row, "rule_comparison")
            check(
                first["state"] == "corroborated_steps"
                and first["prior"]["distinct_agreements"] == min(1, index)
                and first["prior"]["prior_presentations"] == index,
                "repeated evidence inflated support",
            )
            table[name] = row
            owner = row["task"]
    return table


async def cross_task_checks(binary, adapter, root):
    from verification_cycle_loopback import focus

    project = root / "project"
    seed(project)
    evidence = {}
    published = await play(
        binary,
        root / "publication",
        project,
        "publisher",
        READS + [("task_notes", WRONG), PUBLISH],
        mode="inquiry",
        question=SEED,
        publish=True,
    )
    check(published["tools"][-1] == ["project.memory", True], "publication setup")
    with session.transport(root) as channel:
        a = await play(binary, root / "first", project, "cycle", READS + [SEARCH], channel=channel)
        check(one(a, "rule_comparison")["state"] == "counterexample", "first task did not test the rule")
        b = await focus(adapter, root / "first" / "profile.json", project, a["task"], {}, channel[-1].token)
        next_task = await play(
            binary, root / "second", project, "cycle", [SEARCH], channel=channel, owner=b, steer=True
        )
        notice = one(next_task, "rule_comparison")
        check(
            b == next_task["task"]
            and b != a["task"]
            and notice["prior"]["prior_conflict"]
            and notice["prior"]["other_tasks"] == 1
            and notice["state"] == "need_originals"
            and a["task"] not in json.dumps(notice)
            and "conflict" not in notice,
            "cross-task aggregate exposed a prior case",
        )
        evidence.update(first=a, second=next_task)
    return evidence


async def eligibility_checks(binary, root):
    project = root / "project"
    seed(project)
    table = {}
    for name, transform in [
        ("unknown", lambda text: text.replace("return 6 + 5 * count", "return round(6 + 5 * count)")),
        (
            "early-return",
            lambda text: text.replace("    return", "    if count == 4:\n        return 100\n    return"),
        ),
        ("unexpected-import", lambda text: "from unsupplied import other\n" + text),
    ]:
        (project / PATHS[3]).write_bytes(transform(FILES[PATHS[3]]).encode())
        r = await play(binary, root / name, project, name, READS)
        check(
            not cards(r, "source_calculation") and not cards(r, "lesson_candidate"),
            "unsupported signature leaked",
        )
        table[name] = r
    (project / PATHS[3]).write_bytes(FILES[PATHS[3]].encode())

    malformed = QUESTION.replace('"KiB"', '"  "')
    bad_units = await play(binary, root / "empty-unit", project, "empty-unit", READS, question=malformed)
    check(
        not cards(bad_units, "source_calculation") and not cards(bad_units, "lesson_candidate"),
        "invalid units entered a calculation",
    )
    table["empty-unit"] = bad_units

    # Three files now suffice to compute the cases. A fourth, unrelated page
    # was read earlier, then narrowed. It must not qualify this investigation.
    (project / PATHS[0]).write_bytes(SHORT_ENTRY.encode())
    narrowed = ("fs_read", {"path": PATHS[3], "start_line": 1, "end_line": 1})
    sparse = await play(binary, root / "narrowed", project, "narrowed", [READS[-1], narrowed, *READS[:3]])
    check(
        not cards(sparse, "lesson_candidate") and not cards(sparse, "investigation_lesson"),
        "an older whole page qualified a three-file proposal",
    )
    table["narrowed"] = sparse
    (project / PATHS[0]).write_bytes(FILES[PATHS[0]].encode())

    def change(notes):
        action = retain()(notes)
        (project / PATHS[3]).write_bytes(REPLACED.encode())
        return action

    def restore(_):
        (project / PATHS[3]).write_bytes(FILES[PATHS[3]].encode())
        return READS[-1]

    switched = await play(binary, root / "raced", project, "raced", READS + [change, restore])
    check(switched["writes"] == 0 and ["task.notes", False] in switched["tools"], "changed version persisted")
    table["raced"] = switched
    return table


async def location_checks(binary, root):
    project = root / "project"
    project.mkdir(parents=True)
    sources = {
        "entry.rs": "fn entry(index: RouteIndex) {}\n",
        "read.py": "import data\nx = data.RouteIndex()\n",
        "index.go": "// RouteIndex can move.\ntype RouteIndex struct{}\n",
        "other.txt": "RouteIndexV2\nold_RouteIndex\nrouteindex\n",
    }
    for path, body in sources.items():
        (project / path).write_bytes(body.encode())
    question = "Where is `RouteIndex` used? Inspect only. private_marker"
    reads = [("fs_read", {"path": path}) for path in sources]
    table = {}

    async def run(tag, actions, **opts):
        row = await play(
            binary, root / tag, project, tag, actions, question=opts.pop("question", question), **opts
        )
        table[tag] = row
        return row

    unclear = await run("ambiguous", reads, question=question + " Compare `RouteIndexV2`.")
    check(not cards(unclear, "lesson_candidate"), "a second target was silently ignored")
    original = await run("plain", reads, mode="inquiry")
    check(not cards(original, "lesson_candidate"), "location opt-in bypassed")
    skipped = await run("skip", reads)
    offer = one(skipped, "lesson_candidate")
    proposed = offer["proposal"]
    check(
        not skipped["writes"]
        and offer["source"] == "observed_locations"
        and proposed["op"] == "decision"
        and set(proposed["evidence_paths"]) == set(sources) - {"other.txt"}
        and all(key in proposed["text"] for key in ("entry.rs:1", "index.go:1,2", "read.py:2"))
        and "private_marker" not in json.dumps(offer)
        and "can move" not in json.dumps(offer),
        "unexpected locations or unrequested content",
    )
    kept = await run("kept", reads + [retain("route")])
    saved = local_note(root / "kept")
    check(
        kept["writes"] == 1 and len(saved["evidence"]) == 3 and proposed["text"] in saved["text"],
        "local navigation note failed",
    )
    search = ("project_memory", {"op": "search", "query": "RouteIndex"})
    private = await run("private", [search])
    check(not private.get("hits"), "unpublished locations escaped")
    publish = ("project_memory", {"op": "publish", "id": "route", "expected_revision": 1})
    shared = await run("shared", reads + [retain("route"), publish], publish=True)
    check(shared["tools"][-1] == ["project.memory", True], "publication failed")
    current = await run("current", [search])
    check(current["hits"][0][0] == "sources_unchanged", "location lookup missed")
    (project / "read.py").write_bytes(b"# moved\n" + sources["read.py"].encode())
    refused = await run(
        "unconfirmed",
        [search],
        answer="RouteIndex appears at read.py:2.",
        unconfirmed_source="read.py",
    )
    check(not refused["delivered"] and not refused["writes"], "stale location delivered")
    moved = await run("moved", [search, reads[1]], answer="RouteIndex appears at read.py:3.")
    check(
        moved["hits"][0][0] == "source_changed"
        and moved["hits"][0][-1] == ["read.py"]
        and moved["tools"][-1] == ["fs.read", True]
        and moved["answer"] == "RouteIndex appears at read.py:3."
        and not cards(moved, "source_calculation")
        and not cards(moved, "rule_comparison"),
        "outdated locations treated as current",
    )
    return table


async def main(args):
    binary = args.binary.resolve(strict=True)
    out = args.output.resolve()
    out.mkdir(parents=True)
    result = {"binary": digest(binary)}
    for name, fn in (
        ("candidate", candidate_checks),
        ("history", history_checks),
        ("research", research_checks),
        ("handoff", handoff_checks),
        ("revision", revision_checks),
        ("repeat", repeat_checks),
        ("eligibility", eligibility_checks),
        ("locations", location_checks),
    ):
        result[name] = await fn(binary, out / name)
    if args.adapter:
        result["cross_task"] = await cross_task_checks(
            binary, args.adapter.resolve(strict=True), out / "cross-task"
        )
    write_json(out / "CONTROL.json", result)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    for flag in ("--binary", "--output"):
        parser.add_argument(flag, required=True, type=Path)
    parser.add_argument("--adapter", type=Path)
    asyncio.run(main(parser.parse_args()))
