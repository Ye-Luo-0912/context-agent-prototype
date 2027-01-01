"""Native deliberate-mode controls for tool names, evidence pacing and guide outcomes.

Uses only the local responder. Its deterministic choices and synthetic usage
do not estimate model quality, provider cache hits or billing.
"""

import argparse
import asyncio
import json
from pathlib import Path

import deliberate_loopback as d
import transfer_loopback as t
from continuation_behavior_trial import check, digest, write_json
from verification_cycle_loopback import focus

QUESTION = "Read delivery policy and dispatch under `harbor/`. Inspect only."
LIST = "fs_list", {"path": "harbor"}


def names(req):
    return {x["function"]["name"] for x in req.get("tools", [])}


def lead(row):
    return row["surface"][0]["cards"].get("project_memory_lead", {})


def lookup(notes):
    hint = notes["project_memory_lead"]
    return hint["lookup_tool"], hint["lookup"]


def find(notes):
    hint = notes.get("source_lookup") or notes["project_memory_lead"]
    return hint.get("search_tool") or hint["tool"], hint["find_source"]


def metrics(row):
    return {
        **d.metrics(row),
        "tools": row["tools"],
        "pace": row["pace"],
        "lead": lead(row).get("route_history"),
        "opinion": lead(row).get("task_preference"),
        "from_lines": row["from_lines"],
    }


class Lab(d.Lab):
    async def run(self, name, steps, **options):
        row = await super().run(name, steps, **options)
        row["from_lines"] = options.get("derive", False)
        row["pace"] = []
        for i, (req, s) in enumerate(zip(self.packets, row["surface"], strict=True)):
            offered = names(req)
            for msg in req["messages"]:
                kind = msg.get("name")
                if kind == "evidence_pace":
                    check(msg["role"] == "user" and not s["child"] and offered, "misplaced pace")
                    check(len(msg["content"].encode()) <= 768, "oversized pacing")
                    pace = json.loads(msg["content"])
                    row["pace"].append(
                        [
                            i + 1,
                            pace["basis"],
                            pace["tool_rounds_before_reply_at_most"],
                            len(pace.get("choose", [])),
                            len(guards := pace.get("uncovered_targets", [])),
                        ]
                    )
                    check(all(x["start_line"] <= x["end_line"] for x in guards), "bad gap")
                if options.get("mode", "deliberate") != "deliberate" or kind not in {
                    "research_scope",
                    "research_goal",
                    "guide_review",
                    "source_start",
                    "source_guide",
                    "project_memory_lead",
                    "source_lookup",
                    "evidence_pace",
                }:
                    continue
                card = json.loads(msg["content"])
                check(msg["role"] == "user", "promoted advice")
                for obj in (card, card.get("assessment", {}), card.get("research", {})):
                    for key in ("tool", "search_tool", "lookup_tool", "read_tool"):
                        if key in obj:
                            check(obj[key] in offered, f"unavailable {kind}.{key} in {name}")
        check(not any(e["type"] == "task_completed" for e in t.events(self.root / name)), "reply closed task")
        return row


async def opening(binary, root):
    lab = Lab(binary, root)
    for title, first, limit in [("direct", [], 3), ("retry", [d.ROOT], 4)]:
        additional = []
        extra = {len(first) + 1: additional}

        def pick(notes, rest=additional):
            card = notes["evidence_pace"]
            check(card["tool_rounds_before_reply_at_most"] == 1, "missing last read")
            args = {v["path"]: v for v in card["choose"]}
            check(set(args) == set(t.PATHS), "unlisted path")
            calls = [(card["tool"], args[p]) for p in t.PATHS[:2]]
            rest.extend(calls[1:])
            return calls[0]

        row = await lab.run(
            title,
            [*first, d.command, pick],
            question=QUESTION,
            additional=extra,
            cap={"max_requests": limit},
            derive=True,
        )
        check(row["parent"] == limit and not names(lab.latest), "read-only reply not preserved")
        check(row["tools"][-3:] == [["fs.list", True], ["fs.read", True], ["fs.read", True]], "batch lost")
        check([s[2] for s in row["pace"]] == [2, 1], "incorrect headroom")
    batch = {1: t.READS[1:2]}
    await lab.run("search", [find, t.READS[0]], additional=batch, derive=True, cap={"max_requests": 3})
    await lab.run(
        "known",
        [d.command],
        question="Check `harbor/policy.py` and the dispatch code. Inspect only.",
        additional={0: t.READS[1:2]},
        cap={"max_requests": 2},
        derive=True,
    )
    local = await lab.run("local", [d.command], question=QUESTION, feedback=False, local_decision_limit=4)
    check(local["pace"] == [[2, "task", 2, 4, 0]], "wrong local ceiling")
    partial = await lab.run("partial", [("fs_list", {"path": "harbor", "limit": 1})], question=QUESTION)
    check(not partial["pace"], "partial list")
    for mode in ["transfer", "adaptive"]:
        row = await lab.run(mode, [t.READS[0]], question=QUESTION, mode=mode, cap={"max_requests": 4})
        check(not row["pace"] and not t.cards(row, "source_start"), "legacy activation")
    idle = await lab.run("disabled", [t.READS[0]], question=QUESTION, autonomy=False, cap={"max_requests": 4})
    check(not idle["pace"], "disabled pacing")
    row = await lab.run("unrelated", [t.READS[0]], question="Read delivery policy.")
    check(not row["pace"], "inferred directory")
    path = lab.project / "harbor"
    (path / "extra.py").write_bytes(b"retry = 3\n")
    row = await lab.run("crowded", [d.command], question=QUESTION)
    check(not row["pace"], "oversized directory")
    (path / "extra.py").rename(path / ".private")
    (path / "archive.py").rename(lab.project / "old.py")
    row = await lab.run("hidden", [d.command], question=QUESTION)
    check(all(".private" not in json.dumps(v) for v in t.cards(row, "evidence_pace")), "hidden suggestion")
    (path / ".private").rename(path / "ignore-me!.txt")
    row = await lab.run("unsafe", [d.command], question=QUESTION)
    check(not row["pace"], "punctuation in route")
    return lab.rows


async def before_after(binary, root):
    # Identical actions. Even when a hint disagrees with the schema, choose
    # the tool from the schema, so both arms can answer from the same lines.
    lab = d.previous.Lab(binary, root)
    row = await lab.run(
        "listing",
        [d.ROOT, LIST, t.READS[0]],
        mode="deliberate",
        question=QUESTION,
        cap={"max_requests": 4},
        additional={2: t.READS[1:2]},
        derive=True,
    )
    names_ok = [
        s["cards"]["source_start"]["tool"] in names(p)
        for s, p in zip(row["surface"], lab.packets, strict=True)
        if "source_start" in s["cards"]
    ]
    return {
        "callable": names_ok,
        "parent": row["parent"],
        "bytes": row["request_bytes"],
        "steps": row["tools"],
        "answers": json.loads(row["answer"]),
        "pace": len(t.cards(row, "evidence_pace")),
        "tool_bytes": [s["tool_bytes"] for s in row["surface"]],
    }


def checkpoint_rows(root, owner):
    groups = []
    for path in t.checkpoint_state(root).rglob("checkpoint-*.json"):
        body = path.read_bytes()
        if b'"guide_outcomes"' not in body:
            continue
        payload = json.loads(body.split(b"\n", 1)[1])
        for task in payload["tasks"]["tasks"]:
            if task["id"] != owner:
                continue
            rows = task["resume"].get("task_notes", {}).get("guide_outcomes", [])
            spare = sum("proposal" not in row and (
                row.get("method", {}).get("control", {}).get("state") == "shelved"
                or (row.get("method_decision", {}).get("disposition") == "retired"
                    and "correction" in row["method_decision"]["basis"])) for row in rows)
            check(len(rows) <= 8 + min(2, spare) and len({r["turn"] for r in rows}) == len(rows),
                  "bad outcome ring")
            for r in rows:
                check(
                    r["owner"] == owner
                    and set(r) - {"closing", "extension", "suggestion", "inputs", "strategy", "feedback", "followup",
                                  "check", "proposal", "trials", "grounding", "method", "method_use", "method_decision"}
                    == {
                        "owner",
                        "turn",
                        "key",
                        "question",
                        "evidence",
                        "route",
                        "decisions",
                        "batches",
                        "tools",
                        "searches",
                        "after_assessment",
                    },
                    "checkpoint stored extra detail",
                )
                if "grounding" in r:
                    g = r["grounding"]
                    if "split" in g:
                        split = g["split"]
                        if "search_subject" in split:
                            check(g["together"] and r["searches"] == 1 and r["batches"] == 2
                                  and len(split["scan"]) == 64 and int(split["scan"], 16) > 0
                                  and r["tools"] == g["files"] + 1 and int(split["search_subject"], 16) > 0
                                  and any(t["digest"] == split["search_subject"]
                                          and t["occurrences_in_files"] == g["files"] for t in g["terms"]),
                                  "unbound search before supplied file reads")
                        else:
                            check("scan" not in split and not g["together"] and r["searches"] == 0
                                  and 2 <= r["batches"] <= r["tools"] == g["files"], "unbound split reads")
                        check(set(split) - {"dismissed", "search_subject", "scan"} == {"profile"} and len(split["profile"]) == 64
                              and int(split["profile"], 16) > 0 and r["route"] == "direct"
                              and ("dismissed" not in split or len(split["dismissed"]) == 36)
                              and "strategy" not in r and "check" not in r and "shelf" not in g,
                              "unbound split read")
                    if "shelf" in g:
                        check(len(g["shelf"]) == 64 and int(g["shelf"], 16) > 0
                              and not any(k in r for k in ["method_use", "check", "trials"]), "bad shelf stamp")
                    check(set(g) - {"split", "shelf"} == {"files", "together", "terms"} and 2 <= g["files"] <= 4
                          and 0 < len(g["terms"]) <= 8 and type(g["together"]) is bool
                          and all(set(t) == {"digest", "occurrences_in_files", "traced"}
                                  and len(t["digest"]) == 64 and type(t["traced"]) is bool
                                  and 0 < t["occurrences_in_files"] <= g["files"] for t in g["terms"]),
                          "unbounded method evidence")
                if "method_decision" in r:
                    decision = r["method_decision"]
                    check(set(decision) == {"basis", "basis_turn", "id", "disposition"}
                          and decision["basis_turn"] == r["turn"] and "method" not in r
                          and "grounding" in r and (decision["disposition"] == "retired"
                          or decision["disposition"] in [{"skipped": v} for v in
                                  ("one_off", "uncertain", "costly", "already_covered")]), "invalid local decision")
                if "method_use" in r:
                    use = r["method_use"]
                    if "read_first" in use:
                        pair = use["read_first"]
                        check(set(pair) == {"question", "reports", "evidence"}
                              and pair["question"] == r["question"] and all(len(v) == 64 for v in pair.values())
                              and use["check"] == "trace_uses" and len(use["ids"]) == 1, "unscoped comparison")
                    if "scope" in use:
                        check(len(use["scope"]) == 64 and "when_quoted" not in use, "invalid field scope")
                    if "policy_since" in use:
                        check(0 < use["policy_since"] and "scope" in use and use["check"] == "trace_uses"
                              and len(use["ids"]) == 1, "unbound opt-in")
                    if "related" in use:
                        rel = use["related"]
                        if "generalized" in rel:
                            group = rel["generalized"]
                            check(set(group) == {"id", "unless"} and "purpose" in use
                                  and group["id"] not in use["ids"] and group["unless"] in
                                  {"caller_override", "different_conditions", "verification_required"},
                                  "invalid synthesized strategy")
                        check(set(rel) - {"generalized"} == {"question", "evidence", "basis", "stage"}
                              and rel["question"] == r["question"] and "policy_since" in use and "read_first" not in use
                              and rel["stage"] in ("candidate", "supported") and len(use["ids"]) == 1
                              and use["check"] == "trace_uses"
                              and all(len(rel[k]) == 64 for k in ("question", "evidence", "basis")), "bad transfer receipt")
                    if "purpose" in use:
                        check("scope" in use and use["purpose"] in
                              {"definition", "behavior", "callers", "exception", "verification"}, "bad purpose")
                    if "fit" in use:
                        check("purpose" in use and use["fit"] in
                              {"apply", "different", "trace_callers", "check_exception", "verify", "unsure"}
                              and r["grounding"]["together"] and any(k["digest"] == use["focus"]
                              for k in r["grounding"]["terms"]), "ungrounded fit judgment")
                    if "forecast" in use:
                        prediction = use["forecast"]
                        check(set(prediction) == {"expected", "profile"}
                              and len(prediction["profile"]) == 64
                              and prediction["expected"] in {"originals", "check", "independent"}
                              and r["route"] == "direct" and "purpose" in use
                              and (use.get("fit") == "apply" or "expanded" in use)
                              and len(use["ids"]) == 1, "unbound read forecast")
                    if "after_read" in use:
                        check(use["fit"] == "apply" and use["after_read"] in {"trace_callers", "check_exception"}
                              and use["check"] == "trace_uses" and r["searches"] == 1 and r["batches"] == 2
                              and any(k["traced"] and k["digest"] == use["focus"] for k in r["grounding"]["terms"]),
                              "unconfirmed change after read")
                    if "expanded" in use:
                        extra = use["expanded"]
                        check(set(extra) == {"inputs", "evidence", "exception"}
                              and extra["exception"] in ("trace_callers", "check_exception")
                              and "fit" not in use and "after_read" not in use and "purpose" in use
                              and len(use["ids"]) == 1 and r["searches"] == 1 and r["batches"] == 3
                              and not r["grounding"]["together"] and r["grounding"]["files"] in (3, 4)
                              and r["tools"] == r["grounding"]["files"] + 1
                              and all(len(extra[k]) == 64 and extra[k] != r[k] for k in ("inputs", "evidence"))
                              and any(x["traced"] and x["digest"] == use["focus"]
                                      and x["occurrences_in_files"] >= 3 for x in r["grounding"]["terms"]),
                              "unconfirmed source expansion")
                    check(set(use) - {"after", "when_quoted", "read_first", "scope", "related", "policy_since",
                                      "purpose", "fit", "after_read", "expanded", "forecast"} == {"ids", "focus", "check"}
                          and len(use["focus"]) == 64
                          and ("when_quoted" not in use or len(use["when_quoted"]) == 64)
                          and ("after" not in use or len(use["after"]) == 64)
                          and 0 < len(set(use["ids"])) == len(use["ids"]) <= 8, "bad method exposure")
                if "method" in r:
                    entry = r["method"]
                    if "control" in entry:
                        control = entry["control"]
                        check(set(control) - {"replaces"} == {"method_id", "id", "state", "revision"}
                              and control["method_id"] == entry["stamp"]["edit"]["id"]
                              and control["id"] != control["method_id"]
                              and ("replaces" in control) == (control["revision"] > 1), "invalid method control")
                    check(("cases" in entry["claim"]) == ("case_plan" in entry["stamp"]) == ("bindings" in entry),
                          "missing case identity")
                    if "bindings" in entry:
                        check(1 <= len(entry["bindings"]) == len(entry["claim"]["cases"]) <= 3
                              and len(entry["stamp"]["case_plan"]) == 64
                              and all(set(b) - {"policy_since", "control"} == {"scope", "born", "revision"} and len(b["scope"]) == 64
                                      for b in entry["bindings"]), "invalid bindings")
                        for binding in entry["bindings"]:
                            if "control" not in binding:
                                continue
                            case = binding["control"]
                            check(set(case) - {"replaces"} == {"id", "method_id", "case_scope", "revision", "state"}
                                  and case["case_scope"] == binding["scope"] and case["method_id"] == binding["born"]
                                  and case["id"] != case["method_id"] and case["revision"] > 0
                                  and case["state"] == ("paused" if case["revision"] % 2 else "active")
                                  and ("replaces" in case) == (case["revision"] > 1), "invalid case control")
                    if "reviewed" in entry:
                        ack = entry["reviewed"]
                        check(set(ack) - {"replaces", "review_after"} == {"id", "method_id", "revision", "basis"}
                              and ack["method_id"] == entry["stamp"]["edit"]["id"]
                              and ack["id"] != ack["method_id"] and len(ack["basis"]) == 64
                              and ack["revision"] >= 1 and ("replaces" in ack) == (ack["revision"] > 1),
                              "bad method review")
                    if "watched" in entry or "review_after" in entry.get("reviewed", {}):
                        boundary = entry["watched"]
                        check(entry["reviewed"]["review_after"] in (2, 4) and 0 < len(boundary) <= 32
                              and sorted(set(boundary)) == boundary and all(len(x) == 64 for x in boundary),
                              "unbound review window")
                    if "prior_actions" in entry:
                        check(type(entry["prior_actions"]) is int and entry["prior_actions"] > 0,
                              "invalid earlier maintenance count")
                    if "strategy" in entry:
                        plan = entry["strategy"]
                        ref = plan["edit"]
                        check(set(plan) - {"claim"} == {"edit"}
                              and set(ref) - {"replaces", "unless"} == {"id", "method_id", "revision", "basis"}
                              and ref["method_id"] == entry["stamp"]["edit"]["id"]
                              and ref["revision"] > 0 and ("replaces" in ref) == (ref["revision"] > 1)
                              and ("claim" in plan) == ("unless" in ref) == (ref["revision"] % 2 == 1)
                              and ref["id"] != ref["method_id"] and len(ref["basis"]) == 64, "invalid strategy edit")
                        if "claim" in plan:
                            claim = plan["claim"]
                            check(set(claim) == {"principle", "counterexample", "unless"}
                                  and claim["unless"] == ref["unless"]
                                  and all(0 < len(claim[k].encode()) <= 256 for k in ("principle", "counterexample")),
                                  "unbound strategy")
                    check(set(entry) - {"bindings", "control", "reviewed", "watched", "prior_actions", "strategy"}
                          == {"claim", "stamp"} and "grounding" in r
                          and set(entry["claim"]) - {"when_quoted", "cases"} == {"focus", "check", "principle", "counterexample"}
                          and ("when_quoted" in entry["claim"]) == ("when_quoted" in entry["stamp"])
                          and ("when_quoted" not in entry["stamp"] or len(entry["stamp"]["when_quoted"]) == 64)
                          and entry["stamp"]["edit"]["basis_turn"] == r["turn"]
                          and entry["stamp"]["check"] == entry["claim"]["check"], "unbound private method")
                    # Only the two explicit, private claims may contain text.
                    redacted = {k: v for k, v in entry.items() if k != "claim"}
                    if "strategy" in redacted:
                        redacted["strategy"] = {"edit": redacted["strategy"]["edit"]}
                    r = dict(r, method=redacted)
                if "proposal" in r:
                    proposal = r["proposal"]
                    edit = proposal["edit"]
                    check(set(proposal) == {"action", "edit"} and edit["basis_turn"] == r["turn"]
                          and set(edit) - {"replaces"} == {"id", "revision", "basis_turn"}
                          and (edit["revision"] > 1) == ("replaces" in edit)
                          and proposal["action"] in ("test_direct_same", "test_direct_related",
                                                    "test_guide_same", "test_guide_related", "test_batch_related",
                                                    "test_named_first")
                          and (proposal["action"] != "test_named_first"
                               or set(r["grounding"]["split"]) == {"profile", "search_subject", "scan"})
                          and (proposal["action"] != "test_batch_related"
                               or set(r["grounding"]["split"]) == {"profile"}),
                          "unbound prediction")
                if "trials" in r:
                    ids = r["trials"]
                    check(0 < len(ids) <= 8 and len(ids) == len(set(ids))
                          and r["strategy"] in ("test_direct", "test_guide"), "unbound exposure")
                if "extension" in r or "followup" in r:
                    check(not ("extension" in r and "followup" in r), "ambiguous expansion")
                    ext = r.get("extension") or r["followup"]
                    check(r["route"] == "guide" and set(ext) == {"index", "before", "after", "prompted"}
                          and type(ext["prompted"]) is bool
                          and all(type(ext[k]) is int and ext[k] >= 0 for k in ("index", "before", "after"))
                          and ext["index"] < 4 and 1 <= ext["before"] + ext["after"] <= 2,
                          "invalid relative expansion")
                if "suggestion" in r:
                    use = r["suggestion"]
                    opt = use["offered"]
                    check(r["route"] == "guide" and set(use) == {"choice", "offered"}
                          and set(opt) == {"index", "before", "after", "prompted"}
                          and opt["prompted"] is False and opt["index"] in range(4)
                          and all(type(opt[k]) is int and opt[k] >= 0 for k in ("index", "before", "after"))
                          and 1 <= opt["before"] + opt["after"] <= 2 and use["choice"] in ("suggested", "original", "other")
                          and (use["choice"] == "suggested") == (r.get("extension") == dict(opt, prompted=True)),
                          "bad delivered range choice")
                if "closing" in r:
                    entry = r["closing"]
                    check(
                        set(entry) == {"reviews", "submitted"}
                        and type(entry["submitted"]) is bool
                        and r["decisions"] == r["batches"] + 1 + entry["reviews"],
                        "bad closing counts",
                    )
                check(
                    set(r["key"]) == {"memory_id", "revision", "binding"}
                    and not any(
                        s in json.dumps(r)
                        for s in ["harbor/", "HarborRoute", "quartz", "Inspection recorded."]
                    ),
                    "retained raw private data",
                )
            groups.append(rows)
    return max(groups, key=len, default=[])


async def cohort(binary, root, expected, adapter=None):
    lab = Lab(binary, root)
    owner = None
    with t.session.transport(root, dict(t.session.LIMITS, max_requests=96)) as channel:
        writer = await d.seed(lab, channel=channel, session_name="publisher", local_decision_limit=80)

        async def visit(name, steps, **opts):
            nonlocal owner
            row = await lab.run(
                name,
                steps,
                channel=channel,
                session_name="cycle",
                owner=owner,
                local_decision_limit=80,
                **opts,
            )
            if owner is None:
                owner = row["task"]
            check(owner == row["task"], "task changed")
            return row

        async def follow(name, verdict=None):
            steps = [lookup, t.READS[0]]
            if verdict:
                steps.append(d.assess(verdict))
            return await visit(name, steps, derive=True, additional={1: t.READS[1:2]})

        async def direct(name):
            if expected == "guide":
                return await visit(name, [find, *t.READS[:2]], derive=True)
            prefix = [] if expected == "direct" else [find]
            return await visit(
                name, [*prefix, t.READS[0]], derive=True, additional={len(prefix): t.READS[1:2]}
            )

        # Paying for the rating changes the task preference. It cannot
        # itself count as a later success.
        await follow("helpful", "useful")
        check(not checkpoint_rows(root, owner), "rating counted as delivery comparison")
        order = [direct, follow, follow, direct]
        for i, f in enumerate(order):
            row = await f("repeat-" + str(i))
            check("route_history" not in lead(row), "one-sided suggestion")
        records = checkpoint_rows(root, owner)
        check(len(records) == 4 and all(v["after_assessment"] for v in records), "missing settled routes")
        check(len({(r["question"], r["evidence"]) for r in records}) == 1, "unequal support")
        row = await visit("observe", [])
        hint = lead(row)
        pair = hint["route_history"]
        check(
            pair["lower_work"] == expected
            and hint["sources_checked_now"] is False
            and hint["task_preference"] == "useful",
            "history erased preference or asserted freshness",
        )
        check(
            pair["guide"] == [2, 6, 6, 0, 2]
            and pair["direct"]
            == {"direct": [2, 4, 4, 0, 2], "guide": [2, 8, 6, 2, 2], "mixed": [2, 6, 6, 2, 2]}[expected],
            "unmatched work totals",
        )
        if expected == "direct":
            other = await visit(
                "other-question", [], steer=True, question=t.FOLLOW + " Include delivery details."
            )
            check(lead(other) and not lead(other).get("route_history"), "different question inherited costs")
        if expected == "guide":
            await follow("defer", "defer")
            deferred = lead(await visit("deferred", []))
            check(
                deferred["task_preference"] == "defer"
                and deferred["route_history"]["lower_work"] == "guide"
                and "Prefer direct" in deferred["optional"],
                "comparison overrode a deferral",
            )
            await follow("retire", "retire")
            check(not lead(await visit("retired", [])), "comparison revived retirement")
        if expected == "direct" and adapter:
            owner = await focus(
                adapter, root / "other-question" / "profile.json", lab.project, owner, {}, channel[-1].token
            )
            shared = lead(await visit("focus", [], steer=True))
            check(
                "task_preference" not in shared
                and shared["route_history"]["lower_work"] == "direct"
                and all(shared["route_history"][k][-1] == 0 for k in ["guide", "direct"]),
                "private verdict crossed tasks",
            )
            change = {**t.GUIDE, "expected_revision": 1, "plan": {"kind": "guide", "ranges": d.RANGES}}
            edit = await lab.run(
                "publish-update",
                [
                    *t.READS[:2],
                    ("task_notes", change),
                    ("project_memory", {**t.PUBLISH[1], "expected_revision": 2}),
                ],
                channel=channel,
                session_name="publisher",
                owner=writer["task"],
                publish=True,
                local_decision_limit=80,
            )
            check(edit["writes"] == 1 and edit["tools"][-1][1], "new publication failed")
            fresh = await visit("new-version", [lookup])
            check(
                t.cards(fresh, "source_guide")[0]["revision"] == 2 and "route_history" not in lead(fresh),
                "cost inherited from old revision",
            )
        if expected == "mixed":
            # No credit for an unanswered query, a failed path or a lookup
            # followed by reads that leave a required range missing.
            await visit("preview", [lookup])
            await visit("failed", [d.ROOT, *t.READS[:2]], derive=True)
            await visit("incomplete", [lookup, t.READS[0]])
            await visit("duplicate-lookup", [lookup, t.SEARCH, *t.READS[:2]], derive=True)
            check(len(checkpoint_rows(root, owner)) == 4, "unusable route counted")
            cancelled = await lab.run(
                "cancel",
                [
                    lookup,
                    *t.READS[:2],
                    ("fs_write", {"path": "never-written.txt", "content": "cancel before approval"}),
                ],
                session_name="breakpoint",
                channel=channel,
                interrupted=True,
                answer="",
            )
            check(
                not cancelled["delivered"]
                and lead(cancelled)
                and not checkpoint_rows(root, cancelled["task"]),
                "cancellation counted as delivery",
            )
            for i in range(5):
                await direct("roll-" + str(i))
            check(len(checkpoint_rows(root, owner)) == 8, "history failed to rotate")
        isolated = lead(await lab.run("separate", []))
        check(
            isolated and "route_history" not in isolated and "task_preference" not in isolated,
            "private outcomes escaped session",
        )
    return lab.rows


def verified_excerpt_answer(lab):
    # Only validated target excerpts and numbered parent reads can supply
    # values. Ignore the model report and previous dialogue.
    req = lab.latest
    items = [
        m for m in req["messages"] if m["role"] == "tool" and (m.get("content") or "").startswith("file=")
    ]
    checklists = [json.loads(m["content"]) for m in req["messages"] if m.get("name") == "research_check"]
    if checklists:
        for path, start, end, status, _, quote in checklists[0]["targets"]:
            if status == "read" and quote:
                check(len(quote.splitlines()) == end - start + 1, "bad excerpt")
                content = (
                    "file="
                    + json.dumps(path)
                    + "\n"
                    + "\n".join(f"{i} | {s}" for i, s in enumerate(quote.splitlines(), start))
                )
                items.append({"role": "tool", "content": content})
    return t.current_answer({"messages": items})


async def handoffs(binary, root):
    lab = Lab(binary, root)
    for title, expected, already in [
        ("batch", None, None),
        ("miss", (4, 5), None),
        ("line", (4, 4), 5),
        ("prior", None, 0),
        ("denied", None, None),
    ]:
        prior = (
            []
            if already is None
            else [("fs_read", {"path": t.PATHS[1], "start_line": already or 4, "end_line": 5})]
        )
        additional = []
        extra = {len(prior) + 1: additional}

        def child(notes, rest=additional, title=title):
            goal = notes["research_goal"]
            calls = [(goal["read_tool"], a) for a in goal["batch_arguments"]]
            check(calls == d.STEPS and "targets" not in goal, "child batch disagrees with request")
            if title == "batch":
                rest.append(calls[1])
            if title == "denied":
                rest.append(("research_read", {"path": t.PATHS[2], "start_line": 1, "line_count": 2}))
            return calls[0]

        def fill(notes, expected=expected):
            pace = notes["evidence_pace"]
            start, end = expected
            (target,) = pace["uncovered_targets"]
            check(
                target == {"path": t.PATHS[1], "start_line": start, "end_line": end}, "parent gap too broad"
            )
            return pace["tool"], target

        actions = [*prior, d.request(max_decisions=1)]
        if expected:
            actions.append(fill)
        denied = title == "denied"
        row = await lab.run(
            title,
            actions,
            child=True,
            child_reads=[child],
            additional=extra,
            cap={"max_requests": len(actions) + 3 + int(denied)},
            answer="Evidence incomplete." if denied else lambda: verified_excerpt_answer(lab),
        )
        gaps = [p["uncovered_targets"] for p in t.cards(row, "evidence_pace") if "uncovered_targets" in p]
        check(len(gaps) == int(bool(expected)) and row["child"] == 1, "unexpected read or repeated gap")
        if denied:
            check(
                t.cards(row, "research_coverage")[0]["failed_reads"] == 1, "denied read treated as successful"
            )
        else:
            check(json.loads(row["answer"]) == t.EXPECTED, "incomplete delivery")
            row["from_lines"] = True
    few = await lab.run("collect-only", [t.READS[0]], child=True, cap={"max_requests": 5})
    (p,) = t.cards(few, "evidence_pace")
    check(
        p["research"]["child_ceiling"] == 1
        and p["research"]["collect_only"]
        and "challenge" not in p["guidance"],
        "impossible challenge",
    )
    row = await lab.run(
        "solo", [t.READS[0]], child=True, cap={"max_requests": 3}, additional={0: t.READS[1:2]}, derive=True
    )
    check(not row["child"] and not row["scopes"], "delegation displaced reply")
    return lab.rows


def script_response(calls, n, text=None):
    # This responder can deliberately propose a name absent from the
    # schema. All attempts still go through native dispatch and Core.
    delta = (
        {"content": text}
        if not calls
        else {
            "tool_calls": [
                {
                    "index": i,
                    "id": f"probe-{n}-{i}",
                    "type": "function",
                    "function": {"name": name, "arguments": json.dumps(args)},
                }
                for i, (name, args) in enumerate(calls)
            ]
        }
    )
    data = {
        "choices": [{"index": 0, "delta": delta, "finish_reason": "tool_calls" if calls else "stop"}],
        "usage": {"prompt_tokens": 1100, "completion_tokens": 110, "total_tokens": 1210},
    }
    return ("data: " + json.dumps(data) + "\n\ndata: [DONE]\n\n").encode(), 200, "text/event-stream"


async def rejected(lab, title, *, again=False, listing=False):
    def local(_driver, n, body):
        req = json.loads(body)
        notes = {
            m["name"]: json.loads(m["content"]) for m in req["messages"] if m.get("name") in t.session.CARDS
        }
        pace = notes.get("evidence_pace", {})
        if n == 1:
            return script_response([d.command(notes) if listing else find(notes)], n)
        if n == 2:
            check("read" not in names(req) and "choose" in pace, "missing immediate option")
            return script_response([("read", {"path": "never-trust.py"}), ("read", {"path": t.PATHS[1]})], n)
        if n == 3:
            check("never-trust" not in json.dumps(pace) and "unavailable" in pace["guidance"], "bad retry")
            choices = {v["path"]: v for v in pace["choose"]}
            check(set(choices) == set(t.PATHS if listing else t.PATHS[:2]), "wrong files after refusal")
            if again:
                check("shell" not in names(req), "unexpected shell")
                return script_response([("shell", {"command": "unavailable"})], n)
            return script_response([(pace["tool"], choices[path]) for path in t.PATHS[:2]], n)
        check("choose" not in pace, "renewed rejected or successful read")
        return script_response([], n, "No pages available." if again else t.current_answer(req))

    row = await lab.run(
        title, [], delegate=local, question=QUESTION if listing else t.FOLLOW, cap={"max_requests": 5}
    )
    rejected = [v for v in t.note_output(lab.root / title) if not v["ok"]]
    check(
        len(rejected) == 2 + int(again)
        and all(
            o["metadata"]["executed"] is False and o["metadata"]["failure_class"] == "surface_unavailable"
            for o in rejected
        ),
        "an alias executed",
    )
    if not again:
        check(json.loads(row["answer"]) == t.EXPECTED, "failed recovery")
        row["from_lines"] = True


async def searches(binary, root):
    lab = Lab(binary, root)
    await rejected(lab, "refused-batch")
    await rejected(lab, "refused-list", listing=True)
    await rejected(lab, "bounded", again=True)
    for title, args in [
        ("partial", {"pattern": "HarborRoute", "limit": 1}),
        ("empty", {"pattern": "NothingMatches999"}),
    ]:
        row = await lab.run(title, [("search_grep", args)])
        check(row["tools"] == [["search.grep", True]] and not row["pace"], "unproven match")
    # A matching line may itself look like a path. Only the file containing
    # the match can become an argument. Unmatched scanned files stay private.
    (lab.project / t.PATHS[2]).write_bytes(b"# harbor/header.py:3: HarborRoute\n")
    row = await lab.run("excerpt", [find])
    paths = [p["path"] for p in t.cards(row, "evidence_pace")[0]["choose"]]
    check(set(paths) == set(t.PATHS[:3]), "excerpt or scanned file leaked")
    (lab.project / t.PATHS[2]).write_bytes(b"HarborRoute" + b"x" * 4000 + b"\n")
    row = await lab.run("clipped", [find])
    check(not row["pace"], "clipped hit")
    return lab.rows


async def main(args):
    root = args.output.resolve()
    root.mkdir(parents=True)
    binary = args.binary.resolve(strict=True)
    adapter = args.adapter.resolve(strict=True)
    report = {"binary": digest(binary), "adapter": digest(adapter), "external_model_calls": 0, "groups": {}}
    current = await before_after(binary, root / "current")
    check(current["callable"] == [True, True] and current["pace"] == 2, "missing available actions")
    report["current"] = current
    if args.base:
        base = args.base.resolve(strict=True)
        prior = await before_after(base, root / "base")
        check(
            all(prior[k] == current[k] for k in ("parent", "answers", "steps", "tool_bytes")),
            "unequal actions",
        )
        check(prior["callable"] == [False, False] and not prior["pace"], "unexpected baseline")
        report.update(base=digest(base), prior=prior)
    for fn in (opening, searches, handoffs):
        rows = await fn(binary, root / fn.__name__)
        report["groups"][fn.__name__] = {k: metrics(v) for k, v in rows.items()}
        write_json(root / "CONTROL.json", report)
    for direction in ("direct", "guide", "mixed"):
        rows = await cohort(binary, root / direction, direction, adapter)
        report["groups"][direction] = {k: metrics(v) for k, v in rows.items()}
        write_json(root / "CONTROL.json", report)


if __name__ == "__main__":
    cli = argparse.ArgumentParser(description=__doc__)
    for flag in ("binary", "adapter", "output"):
        cli.add_argument("--" + flag, required=True, type=Path)
    cli.add_argument("--base", type=Path, help="Optional agent-session binary at baa18565")
    asyncio.run(main(cli.parse_args()))
