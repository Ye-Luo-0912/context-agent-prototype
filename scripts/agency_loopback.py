"""Offline native controls for refused tool arguments, guide transfer and collect-only research.

The scripted responder drives a real agent-session and never calls a provider.
Control and candidate receive the same synthetic task, actions and limits.
"""

import argparse
import asyncio
import hashlib
import json
from pathlib import Path

import deliberate_loopback as d
import pace_loopback as p
import transfer_loopback as t
from continuation_behavior_trial import check, digest, write_json
from verification_cycle_loopback import focus

MARKER = "UNAVAILABLE_PAYLOAD_901"
SYMBOL = "HarborRoute"
NAMED = "Check `harbor/policy.py` and its dispatch code. Inspect only."
REJECTED = "read", {"path": MARKER + ".py"}
GUESSED = "shell", {"command": "C:\\synthetic\\" + MARKER}
TARGETS = [("fs_read", r) for r in d.RANGES]


def cards(req):
    return {
        m["name"]: json.loads(m["content"])
        for m in req["messages"]
        if m.get("name") in t.session.CARDS | {"research_scope", "research_status"}
    }


def advertised(row):
    return p.lead(row).get("other_questions")


def metrics(row):
    return {
        **p.metrics(row),
        "other": advertised(row),
        "scope": row["scope"],
        "offered_gaps": row["offered_gaps"],
        "stops": row["stops"],
    }


class Lab(p.Lab):
    async def run(self, name, steps, **options):
        row = await super().run(name, steps, **options)
        row["scope"] = []
        row["stops"] = [
            e["reason"]["kind"] for e in t.events(self.root / name) if e["type"] == "research_stopped"
        ]
        row["offered_gaps"] = []
        for req, s in zip(self.packets, row["surface"], strict=True):
            notes = cards(req)
            if s["child"]:
                check("other_questions" not in json.dumps(req), "cross-task info in child")
                continue
            if offer := notes.get("research_scope"):
                row["scope"].append([offer["max_child_decisions"], offer.get("reserved_parent_decisions")])
            if gaps := notes.get("evidence_pace", {}).get("uncovered_targets"):
                row["offered_gaps"].append(
                    [[t.PATHS.index(r["path"]), r["start_line"], r["end_line"]] for r in gaps]
                )
        return row


def empty_args(req, tool):
    return [
        json.loads(c["function"]["arguments"])
        for m in req["messages"]
        for c in m.get("tool_calls", [])
        if c["function"]["name"] == tool
    ]


async def refused(binary, root, *, before=False):
    lab = Lab(binary, root)

    async def run(label, mode="deliberate", mixed=False):
        def local(_driver, n, body):
            req = json.loads(body)
            check(not ({"read", "shell"} & p.names(req)), "fixture tool was available")
            if n == 1:
                return p.script_response(
                    [
                        p.find(cards(req))
                        if mode == "deliberate"
                        else ("search_grep", {"pattern": SYMBOL, "literal": True})
                    ],
                    n,
                )
            if n == 2:
                return p.script_response(
                    [REJECTED, t.READS[0] if mixed else ("read", {"path": t.PATHS[1]})], n
                )
            if n == 3:
                return p.script_response([GUESSED], n)
            if n == 4:
                return p.script_response(t.READS[1:2] if mixed else t.READS[:2], n)
            return p.script_response([], n, t.current_answer(req))

        row = await lab.run(
            label, [], mode=mode, delegate=local, cap={"max_requests": 5 if mode == "deliberate" else 6}
        )
        check(json.loads(row["answer"]) == t.EXPECTED, "missing numbered evidence")
        row["from_lines"] = True
        row["echo"] = [i for i, req in enumerate(lab.packets, 1) if MARKER in json.dumps(req)]
        row["schemas"] = [
            hashlib.sha256(t.session.encode(v.get("tools", []))).hexdigest() for v in lab.packets
        ]
        hidden = not before and mode == "deliberate"
        check(
            row["echo"] == ([] if hidden else list(range(3, row["parent"] + 1))), "wire argument regression"
        )
        last = lab.packets[-1]
        if hidden:
            check(
                empty_args(last, "shell") == [{}] and empty_args(last, "read") == [{}] * (1 if mixed else 2),
                "damaged refusal pairs",
            )
            check(
                len(
                    [
                        m
                        for m in last["messages"]
                        if m["role"] == "tool" and "Arguments omitted" in m["content"]
                    ]
                )
                == 3 - int(mixed),
                "receipt missing",
            )
        check(empty_args(last, "fs_read") == [v[1] for v in t.READS[:2]], "accepted arguments changed")
        audit = list(t.events(root / label))
        check(
            sum(MARKER in json.dumps(e["call"]["arguments"]) for e in audit if e["type"] == "tool_started")
            == 2,
            "audit rewritten",
        )
        failures = [e["output"] for e in audit if e["type"] == "tool_finished" and not e["output"]["ok"]]
        check(
            len(failures) == 3 - int(mixed)
            and all(
                v["metadata"]["executed"] is False and v["metadata"]["failure_class"] == "surface_unavailable"
                for v in failures
            ),
            "unavailable tool executed",
        )
        check(not row["writes"] and not row["approvals"], "rejection acquired side effects")

    await run("rejected")
    await run("mixed", mixed=True)
    await run("adaptive", mode="adaptive")
    return {k: {**metrics(v), "echo": v["echo"], "schemas": v["schemas"]} for k, v in lab.rows.items()}


async def opening(binary, root):
    lab = Lab(binary, root)

    async def attempt(label, question):
        def local(_driver, n, body):
            req = json.loads(body)
            note = cards(req)
            if n == 1:
                check("read" not in p.names(req), "unexpected name")
                return p.script_response([REJECTED], n)
            check(MARKER not in json.dumps(req), "guess repeated")
            if n == 2:
                return p.script_response(
                    [p.find(note)] if question == t.FOLLOW else [d.command(note), t.READS[1]], n
                )
            if n == 3 and question == t.FOLLOW:
                choices = note["evidence_pace"]
                return p.script_response([(choices["tool"], v) for v in choices["choose"]], n)
            return p.script_response([], n, t.current_answer(req))

        row = await lab.run(
            label,
            [],
            delegate=local,
            question=question,
            cap={"max_requests": 4 if question == t.FOLLOW else 3},
        )
        check(
            json.loads(row["answer"]) == t.EXPECTED and row["tools"][0] == ["read", False], "startup recovery"
        )
        row["from_lines"] = True

    await attempt("symbol", t.FOLLOW)
    await attempt("filename", NAMED)
    return lab.rows


async def duplicate(binary, root, *, before=False):
    lab = Lab(binary, root)

    def child(notes):
        card = notes["research_goal"]
        calls = [(card["read_tool"], row) for row in card["batch_arguments"]]
        check(calls == d.STEPS, "baseline target order changed")
        extra[2] = calls[1:]
        return calls[0]

    extra = {0: TARGETS[1:]}
    row = await lab.run(
        "targets",
        [TARGETS[0], d.request(gaps=True, max_decisions=1)],
        child=True,
        additional=extra,
        child_reads=[child],
        cap={"max_requests": 6},
        derive=True,
    )
    check(
        row["child"] == int(before)
        and row["stops"] == ["target_lines_read" if before else "parent_pages_visible"],
        "unnecessary delegation or missing baseline",
    )
    check(row["direct_reads"] == [[p, 4, 5, False] for p in t.PATHS[:2]], "expected exact direct reads")
    return metrics(row)


async def collection(binary, root):
    lab = Lab(binary, root)

    async def one(
        title, actions, *, child_reads=None, additional=None, question=t.FOLLOW, max_requests=8, **kwargs
    ):
        row = await lab.run(
            title,
            actions,
            question=question,
            child=True,
            child_reads=child_reads,
            additional=additional,
            cap={"max_requests": max_requests},
            **kwargs,
        )
        check(all(reserve in (1, 2) for _, reserve in row["scope"]), "unpriced parent headroom")
        return row

    collect = d.request(gaps=True, max_decisions=1)
    # A smaller same-version window is enough only if it completely covers
    # this exact collection target and both the old ack and preview agree.
    row = await one(
        "one-needed",
        [TARGETS[0], collect],
        child_reads=d.STEPS[1:],
        answer=lambda: p.verified_excerpt_answer(lab),
    )
    check(
        row["child"] == 1
        and json.loads(row["answer"]) == t.EXPECTED
        and t.cards(row, "research_effort")[0]["parent_pages_skipped"] == 1,
        "did not narrow to the missing file",
    )
    row["from_lines"] = True
    check(
        all(t.PATHS[0] not in json.dumps(req) for req in lab.packets if "research_read" in p.names(req)),
        "covered file passed to child",
    )
    left = ("fs_read", {**d.RANGES[0], "end_line": 4})
    right = ("fs_read", {**d.RANGES[0], "start_line": 5})
    row = await one("split", [left, collect], additional={0: [right, TARGETS[1]]}, derive=True)
    check(
        row["child"] == 0 and row["stops"] == ["parent_pages_visible"], "adjacent current pages not combined"
    )
    row = await one(
        "hole",
        [left, collect],
        additional={0: [TARGETS[1]]},
        child_reads=d.STEPS[:1],
        answer=lambda: p.verified_excerpt_answer(lab),
    )
    check(
        row["child"] == 1 and json.loads(row["answer"]) == t.EXPECTED, "partial overlap hid the missing line"
    )
    row["from_lines"] = True
    check(t.cards(row, "research_goal")[0]["batch_arguments"] == [d.STEPS[0][1]], "wrong child scope")
    row = await one(
        "independent",
        [TARGETS[0], d.request("challenge", max_decisions=2)],
        additional={0: TARGETS[1:], 2: d.STEPS[1:]},
        child_reads=d.STEPS[:1],
        child_reply=json.dumps(d.VALID),
    )
    check(
        row["child"] == 2 and len(t.cards(row, "research_goal")[0]["targets"]) == 2,
        "independent scope narrowed",
    )
    row = await one(
        "ordinary",
        [TARGETS[0], ("research_request", {**t.RESEARCH[1], "gaps_only": True})],
        additional={0: TARGETS[1:]},
        child_reads=t.CHILD,
    )
    check(
        row["child"] and not t.cards(row, "research_effort")[0].get("parent_pages_skipped"),
        "partial became a whole file",
    )

    def fill(notes):
        pace = notes["evidence_pace"]
        (target,) = pace["uncovered_targets"]
        return pace["tool"], target

    first = ("research_read", {**d.STEPS[0][1], "line_count": 1})
    row = await one(
        "not-shown",
        [d.request(max_decisions=1), fill],
        additional={1: d.STEPS[1:]},
        child_reads=[first],
        answer=lambda: p.verified_excerpt_answer(lab),
    )
    check(
        row["offered_gaps"] == [[[0, 4, 5]]] and json.loads(row["answer"]) == t.EXPECTED,
        "unseen first line credited",
    )
    row["from_lines"] = True

    def finish(notes):
        (args,) = notes["research_goal"]["batch_arguments"]
        check(args == {"path": t.PATHS[0], "start_line": 5, "line_count": 1}, "child repeated complete lines")
        return notes["research_goal"]["read_tool"], args

    row = await one(
        "partial-child",
        [d.request(max_decisions=2)],
        additional={1: d.STEPS[1:]},
        child_reads=[first, finish],
        answer=lambda: p.verified_excerpt_answer(lab),
    )
    check(
        row["child"] == 2
        and row["stops"] == ["target_lines_read"]
        and json.loads(row["answer"]) == t.EXPECTED,
        "lost partial collection",
    )
    row["from_lines"] = True
    for req in lab.packets:
        if "research_read" in p.names(req):
            check(
                any(
                    m.get("role") == "system" and "No separate report" in m["content"]
                    for m in req["messages"]
                ),
                "contradictory collection policy",
            )

    policy = lab.project / t.PATHS[0]
    policy.write_bytes(
        t.FILES[t.PATHS[0]].replace("class HarborRoute:", "class HarborRoute: # " + "x" * 330).encode()
    )
    targets = [{**d.RANGES[0], "start_line": 3}, d.RANGES[1]]
    child_first = ("research_read", {"path": t.PATHS[0], "start_line": 3, "line_count": 3})
    row = await one(
        "too-long",
        [d.request(max_decisions=1, targets=targets), fill],
        additional={1: d.STEPS[1:]},
        child_reads=[child_first],
        answer=lambda: p.verified_excerpt_answer(lab),
    )
    check(
        t.cards(row, "research_check")[0]["targets"][0][3:] == ["read_no_excerpt", False, None]
        and row["offered_gaps"] == [[[0, 3, 5]]]
        and json.loads(row["answer"]) == t.EXPECTED,
        "hidden excerpt credited",
    )
    row["from_lines"] = True
    return lab.rows


QUESTIONS = [
    "Inspect harbor delivery for `HarborRoute`. Report the ordinary and alert lanes and timeout seconds. Inspect only.",
    "Check harbor delivery via `HarborRoute`. Do alerts stay on the normal lane? Give the timeout in milliseconds. Inspect only.",
    "For harbor delivery using `HarborRoute`, list the lanes of one normal event then two alerts and the sum of their timeout allowances in seconds. Inspect only.",
]
EXPECTED = [
    t.EXPECTED,
    {"same": False, "ms": 47000},
    {"sequence": ["quartz", "cobalt", "cobalt"], "sum": 141},
]


def answer(lab, index):
    values = json.loads(t.current_answer(lab.latest))
    if index == 0:
        return json.dumps(values)
    if index == 1:
        return json.dumps({"same": values["lane"] == values["alert"], "ms": values["timeout"] * 1000})
    return json.dumps(
        {"sequence": [values["lane"], values["alert"], values["alert"]], "sum": values["timeout"] * 3}
    )


async def transfer(binary, adapter, root, case):
    lab = Lab(binary, root)
    owner = None
    last = None
    with t.session.transport(root, dict(t.session.LIMITS, max_requests=96)) as channel:
        writer = await d.seed(lab, channel=channel, session_name="publisher", local_decision_limit=80)

        async def task(index, title, steps, *, start=False, derive=True, **kwargs):
            nonlocal owner, last
            if start and index:
                owner = await focus(
                    adapter,
                    root / last / "profile.json",
                    lab.project,
                    owner,
                    {},
                    channel[-1].token,
                    task_count=index,
                )
            name = f"{index}-{title}"
            row = await lab.run(
                name,
                steps,
                session_name="cycle",
                owner=owner,
                question=QUESTIONS[index],
                steer=bool(start and index),
                channel=channel,
                local_decision_limit=80,
                answer=(lambda: answer(lab, index)) if derive else "No conclusion.",
                **kwargs,
            )
            last = name
            if owner is None:
                owner = row["task"]
            check(row["task"] == owner, "unexpected focus transition")
            if derive:
                check(json.loads(row["answer"]) == EXPECTED[index], "answer not derived from fresh lines")
                row["from_lines"] = True
            return row

        for j in range(2):
            initial = await task(
                j,
                "rate",
                [p.lookup, t.READS[0], d.assess("useful")],
                start=True,
                additional={1: t.READS[1:2]},
            )
            check(
                not advertised(initial) and initial["assessments"] == ["useful"],
                "too early or no explicit rating",
            )
            use_direct = case == "direct" or (case == "mixed" and j == 0)
            pages = [("fs_read", v) for v in t.RANGES] if case == "different" and j == 1 else t.READS[:2]
            for i, guide in enumerate(
                [True] if case in ("usage", "different") else [False, True, True, False]
            ):
                if guide:
                    row = await task(j, "guide-" + str(i), [p.lookup, pages[0]], additional={1: pages[1:]})
                elif use_direct:
                    row = await task(j, "direct-" + str(i), [pages[0]], additional={0: pages[1:]})
                else:
                    row = await task(j, "direct-" + str(i), [p.find, *pages])
                check(not advertised(row), "history counted within one task")
            records = p.checkpoint_rows(root, owner)
            check(len(records) == (1 if case in ("usage", "different") else 4), "uncommitted or lost sample")

        if case == "stale":
            f = lab.project / t.PATHS[0]
            f.write_bytes(f.read_bytes().replace(b"quartz", b"umber"))
            stale = await task(
                2, "stale", [p.lookup], start=True, derive=False, unconfirmed_source=t.PATHS[0]
            )
            check(
                advertised(stale)["lower_work"] == "guide"
                and p.lead(stale)["sources_checked_now"] is False
                and not stale["delivered"]
                and not t.cards(stale, "source_guide"),
                "old experience licensed stale delivery",
            )
            refresh = await lab.run(
                "fresh",
                [p.lookup, *t.READS[:2]],
                channel=channel,
                session_name="cycle",
                owner=owner,
                question=QUESTIONS[2],
                local_decision_limit=80,
                answer=lambda: answer(lab, 2),
            )
            check(
                json.loads(refresh["answer"]) == {"sequence": ["umber", "cobalt", "cobalt"], "sum": 141}
                and not t.cards(refresh, "source_guide"),
                "failed to replace stale evidence",
            )
            refresh["from_lines"] = True
            return lab.rows
        row = await task(2, "offer", [], start=True, derive=False)
        hint = p.lead(row)
        check(
            hint and "route_history" not in hint and "task_preference" not in hint,
            "private rating or unrelated exact comparison crossed tasks",
        )
        if case == "different":
            check(not advertised(row), "different evidence transferred")
        else:
            check(
                advertised(row)
                == {
                    "adopting_tasks": 2,
                    "distinct_questions": 2,
                    "paired_questions": 0 if case == "usage" else 2,
                    "lower_work": None if case == "usage" else case,
                },
                "comparison confused opportunity and saving",
            )
            check(
                hint["sources_checked_now"] is False
                and not any(
                    v in json.dumps(hint) for v in ["quartz", "cobalt", "47000", *t.PATHS, *QUESTIONS[:2]]
                ),
                "history exposed content or promoted freshness",
            )
        if case in ("direct", "guide", "mixed"):
            # The local policy chooses a path to exercise the affordance.
            # This is not evidence that an unscripted model will choose it.
            if advertised(row)["lower_work"] == "guide":
                await task(2, "use", [p.lookup, t.READS[0]], additional={1: t.READS[1:2]})
            else:
                await task(2, "use", [t.READS[0]], additional={0: t.READS[1:2]})
            own = await task(2, "own", [], derive=False)
            check(not advertised(own), "cross-question votes replaced local experience")
        if case == "usage":
            checked = await task(2, "defer", [p.lookup, d.assess("defer")], derive=False)
            check(checked["assessments"] == ["defer"], "deferral failed")
            after = await task(2, "deferred", [], derive=False)
            check(
                not advertised(after) and p.lead(after)["task_preference"] == "defer",
                "historical signal overrode a preference",
            )
        if case == "guide":
            independent = await lab.run("separate", [], question=QUESTIONS[2])
            check(p.lead(independent) and not advertised(independent), "session boundary")
            change = {**t.GUIDE, "expected_revision": 1, "plan": {"kind": "guide", "ranges": d.RANGES}}
            update = await lab.run(
                "updated",
                [
                    *t.READS[:2],
                    ("task_notes", change),
                    ("project_memory", {**t.PUBLISH[1], "expected_revision": 2}),
                ],
                channel=channel,
                session_name="publisher",
                owner=writer["task"],
                local_decision_limit=80,
                publish=True,
            )
            check(update["writes"] and update["tools"][-1][1], "publication update")
            new = await task(2, "new", [p.lookup], derive=False)
            check(
                not advertised(new) and t.cards(new, "source_guide")[0]["revision"] == 2,
                "history crossed revisions",
            )
    return lab.rows


async def closing(binary, root, *, before=False):
    lab = Lab(binary, root)

    async def run(title, batch, *, reject=False, budget=6, derive=False, count=0):
        def local(_driver, n, body):
            req = json.loads(body)
            check(not ({"read", "shell"} & p.names(req)), "test requires absent alias")
            if n == 1:
                return p.script_response([p.LIST], n)
            if n == 2:
                return p.script_response(batch, n)
            if n == 3 and reject:
                check(json.loads(t.current_answer(req)) == t.EXPECTED, "originals absent before refusal")
                return p.script_response([GUESSED], n)
            return p.script_response([], n, t.current_answer(req) if derive else "Inspection recorded.")

        row = await lab.run(title, [], delegate=local, cap={"max_requests": budget}, question=p.QUESTION)
        observed = [
            [i, pace["whole_files_in_last_batch"]]
            for i, req in enumerate(lab.packets, 1)
            if "whole_files_in_last_batch" in (pace := cards(req).get("evidence_pace", {}))
        ]
        expected = [[3, count]] + ([[4, count]] if reject else []) if count and not before else []
        check(observed == expected, "incorrect whole page count " + title)
        row["recent"] = observed
        row["echo"] = [i for i, req in enumerate(lab.packets, 1) if MARKER in json.dumps(req)]
        if reject:
            check(
                row["tools"][-1] == ["shell", False] and row["echo"] == ([4, 5] if before else []),
                "late argument carried into a new request",
            )
        if derive:
            check(json.loads(row["answer"]) == t.EXPECTED, "answer without support")
            row["from_lines"] = True
        check(
            not any(e["type"] == "task_completed" for e in t.events(root / title)), "observation closed task"
        )

    await run("late-refusal", t.READS[:3], reject=True, derive=True, count=3)
    await run("ready", t.READS[:2], derive=True, count=2)
    if not before:
        await run("one", t.READS[:1])
        await run("ample", t.READS[:2], derive=True, budget=8)
        await run("partial", [t.READS[0], TARGETS[1]], derive=True)
        await run("repeated", [t.READS[0], t.READS[0]])
        await run("mixed", [t.READS[0], REJECTED])
        await run("failed", [t.READS[0], d.ROOT])
    return {
        name: {**metrics(row), "recent": row["recent"], "echo": row["echo"]} for name, row in lab.rows.items()
    }


async def late_change(binary, root):
    # A visible-batch count cannot protect a withdrawn source at delivery.
    project = root / "project"
    t.seed(project)
    seen = []
    with t.session.transport(root, dict(t.session.LIMITS, max_requests=4)) as channel:
        _, plans, callbacks, relay = channel

        def observe(phase, index, req):
            seen.append(req)
            if index == 1:
                check(cards(req)["evidence_pace"]["whole_files_in_last_batch"] == 2, "no parent count")
                check(json.loads(t.current_answer(req)) == t.EXPECTED, "missing original")
                (project / t.PATHS[0]).write_bytes(t.FILES[t.PATHS[0]].replace("quartz", "flint").encode())
            plans[phase] = (t.READS[:1], json.dumps(t.EXPECTED))

        callbacks.update(observe=observe, forward=lambda *_: None, additional={0: t.READS[1:2]})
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
            binary,
            root,
            project,
            settings,
            relay.token,
            "late",
            t.FOLLOW,
            lambda name, args: name == "fs.read",
        )
        view = await t.session.inspect(binary, project, settings, "--session=late", "--review", "--jsonl")
        write_json(root / "review.json", view)
    events = list(t.events(root))
    check(
        len(seen) >= 2
        and view["delivery"] == "not_delivered"
        and not view.get("answer")
        and not any(e["type"] in ("task_completed", "assistant_message") for e in events)
        and any(e["type"] == "turn_failed" for e in events)
        and any(e["type"] == "failure" and t.PATHS[0] in e.get("message", "") for e in events),
        "stale response delivered",
    )
    return {"requests": len(seen), "delivery": view["delivery"], "visible_at_change": 2}


async def main(args):
    root = args.output.resolve()
    root.mkdir(parents=True)
    binary = args.binary.resolve(strict=True)
    adapter = args.adapter.resolve(strict=True)
    report = {"binary": digest(binary), "adapter": digest(adapter), "external_model_calls": 0, "groups": {}}
    report["current"] = {
        "refusals": await refused(binary, root / "refusals"),
        "duplicate": await duplicate(binary, root / "duplicate"),
        "closing": await closing(binary, root / "close"),
    }
    if args.base:
        base = args.base.resolve(strict=True)
        report["base"] = digest(base)
        prior = {
            "refusals": await refused(base, root / "old-refusals", before=True),
            "duplicate": await duplicate(base, root / "old-duplicate", before=True),
            "closing": await closing(base, root / "old-close", before=True),
        }
        report["prior"] = prior
        for label, entry in prior["refusals"].items():
            now = report["current"]["refusals"][label]
            check(
                all(now[k] == entry[k] for k in ["parent", "tools", "schemas", "from_lines"]),
                "different fixed actions",
            )
            if label == "adaptive":
                check(now["echo"] == entry["echo"], "older mode changed")
        check(prior["duplicate"]["parent"] == report["current"]["duplicate"]["parent"], "unequal parent cost")
    report["late_change"] = await late_change(binary, root / "late-change")
    for fn in (opening, collection):
        rows = await fn(binary, root / fn.__name__)
        report["groups"][fn.__name__] = {name: metrics(row) for name, row in rows.items()}
        write_json(root / "CONTROL.json", report)
    for case in ("guide", "direct", "mixed", "usage", "different", "stale"):
        rows = await transfer(binary, adapter, root / case, case)
        report["groups"][case] = {name: metrics(row) for name, row in rows.items()}
        write_json(root / "CONTROL.json", report)


if __name__ == "__main__":
    cli = argparse.ArgumentParser(description=__doc__)
    for flag in ("binary", "adapter", "output"):
        cli.add_argument("--" + flag, required=True, type=Path)
    cli.add_argument("--base", type=Path, help="Optional unchanged agent-session at b0bf8c7d")
    asyncio.run(main(cli.parse_args()))
