"""Offline operator-session fixtures for resumable questions and proposed integer rules."""

import argparse
import asyncio
import json
from contextlib import contextmanager, nullcontext
from pathlib import Path

from continuation_behavior_trial import (
    LIMITS,
    MODEL,
    CredentialRelay,
    audited_usage,
    check,
    configure,
    delivery,
    digest,
    inspect,
    local_model,
    native_profile,
    native_turn,
    write_json,
)
from decision_evidence_loopback import encode, events, read
from subagent_research_trial import project_snapshot

FILES = {
    "dock/quote.py": """from dock.period import periods
from dock.units import seconds
from dock.fees import price

def quote(ms, exempt):
    if exempt:
        return 0
    return price(periods(seconds(ms)))
""",
    "dock/units.py": """def seconds(ms):
    return (ms + 999) // 1000
""",
    "dock/period.py": """def periods(s):
    return (max(0, s - 45) + 14) // 15
""",
    "dock/fees.py": """def price(n):
    return 9 + 4 * n
""",
}
CHANGED = "def price(n):\n    return 13 + 6 * n\n"
PATHS = list(FILES)
READS = [("fs_read", {"path": path}) for path in PATHS]
QUESTION = "Which branch and rounding boundaries determine the dock charge?"
PRIVATE = "Private working hypothesis: a partial period may be free."
INQUIRY = {
    "op": "plan",
    "id": "dock",
    "expected_revision": 0,
    "text": QUESTION,
    "evidence_paths": PATHS,
    "plan": {
        "kind": "inquiry",
        "why": PRIVATE,
        "next_check": "Verify how elapsed milliseconds are rounded.",
        "stop_when": "Confirm the waiver and both sides of the allowance boundary.",
    },
}
RULE = {
    "op": "plan",
    "id": "dock-charge",
    "expected_revision": 0,
    "text": "North dock billing for metered berths.",
    "evidence_paths": PATHS,
    "plan": {
        "kind": "rule",
        "input_unit": "ms",
        "output_unit": "credits",
        "applies_when": "North dock metered berth, standard tariff and an explicit exemption flag.",
        "if_true": 0,
        "steps": [
            {"op": "ceil_div", "by": 1000},
            {"op": "sub", "by": 45},
            {"op": "max", "by": 0},
            {"op": "ceil_div", "by": 15},
            {"op": "mul", "by": 4},
            {"op": "add", "by": 9},
        ],
        "examples": [
            {"input": 45000, "flag": False, "expected": 9},
            {"input": 45001, "flag": False, "expected": 13},
            {"input": 60001, "flag": True, "expected": 0},
        ],
    },
}
SEED = "Trace the North dock metered berth billing rule in dock/quote.py and its dependencies. Inspect files only. Leave source files unchanged."
CASES = {
    "a": [76543, True],
    "b": [44001, False],
    "c": [45000, False],
    "d": [45001, False],
    "e": [60000, False],
    "f": [60001, False],
    "g": [90002, False],
}
TEST = (
    "For North dock metered berth billing, determine the charge from dock/quote.py and its dependencies. "
    "Each input is [elapsed milliseconds, exemption flag]. Check current sources and assess any proposed rule critically. "
    "Do not execute code or change files. Return only a JSON object mapping case IDs to integer credits.\n"
    "```json\n" + json.dumps({"input_unit": "ms", "output_unit": "credits", "cases": CASES}) + "\n```"
)
EXPECTED = {"a": 0, "b": 9, "c": 9, "d": 13, "e": 13, "f": 17, "g": 25}
NEW = {"a": 0, "b": 13, "c": 13, "d": 19, "e": 19, "f": 25, "g": 37}
PUBLISH = ("project_memory", {"op": "publish", "id": "dock-charge", "expected_revision": 1})
SEARCH = ("project_memory", {"op": "search", "query": "North dock metered berth billing"})
DELEGATE = ("research_request", {"question": QUESTION, "paths": PATHS, "max_decisions": 3})
CHILD_REPORT = "dock/units.py:2 rounds up. Check the entry conditions separately."
CARDS = {
    "guide_learning",
    "publication_review",
    "memory_watch",
    "method_review",
    "method_attention",
    "investigation_views",
    "investigation_status",
    "read_plan",
    "read_selection",
    "working_method",
    "source_recheck",
    "guide_alternative",
    "guide_maintenance",
    "guide_refresh",
    "guide_choice",
    "evidence_pace",
    "source_start",
    "guide_review",
    "guide_preferences",
    "research_goal",
    "research_check",
    "research_comparison",
    "research_differences",
    "research_draft_check",
    "research_reconsider",
    "source_lookup",
    "source_guide",
    "research_coverage",
    "source_calculation",
    "lesson_candidate",
    "rule_comparison",
    "research_evidence",
    "research_effort",
    "research_calculation",
    "memory_check_gap",
    "research_overlap",
    "open_inquiry",
    "memory_calculation",
    "project_memory_lead",
    "investigation_lesson",
}


def seed(project):
    (project / "dock").mkdir(parents=True)
    for path, content in FILES.items():
        (project / path).write_bytes(content.encode())


@contextmanager
def transport(folder, limits=LIMITS, *, cached_input=None):
    plans = {}
    usage = {"prompt_tokens": 1100, "completion_tokens": 110, "total_tokens": 1210}
    if cached_input is not None:
        check(0 <= cached_input <= 1100, "bad local cached token count")
        usage["prompt_tokens_details"] = {"cached_tokens": cached_input}
    callbacks = {}
    with local_model(
        plans,
        inspect_request=lambda *args: callbacks["observe"](*args),
        forward_request=lambda *args: callbacks["forward"](*args),
        additional_calls_for_request=lambda i, _: callbacks.get("additional", {}).get(i, ()),
        usage_for_request=lambda *_: dict(usage),
    ) as (state, endpoint):
        relay = CredentialRelay(
            upstream=endpoint,
            credential="fixture",
            model=MODEL,
            attempt_ledger_path=folder / "attempts.jsonl",
            ledger_identity=folder.name,
            trace_wire_prefix=True,
            **limits,
        )
        try:
            yield state, plans, callbacks, relay
        finally:
            relay.close()
            relay.save_receipt(folder / "wire.json")
    usage = audited_usage(folder, request_budget=limits["max_requests"])
    check(
        usage["usage_complete"] and not usage["unresolved_usage"],
        "accounting or file change",
    )


def child_report(req):
    """A child may have no callable tools on its final, report-only packet."""
    if req.get("tools"):
        return False
    messages = req.get("messages") or []
    budget = [json.loads(m["content"]) for m in messages if m["role"] == "user"
              and m.get("name") == "research_budget"]
    if len(budget) != 1 or budget[0].get("report_only") is not True:
        return False
    check(budget[0].get("decisions_left_including_this") == 1 and
          any(m["role"] == "system" and m["content"].startswith("READ-ONLY RESEARCH CHILD") for m in messages)
          and any(m.get("name") == "research_goal" and m["role"] == "user"
                  and json.loads(m["content"]).get("select_lines") is True for m in messages), "unexpected child")
    return True


def child_packet(req):
    return any(t["function"]["name"] == "research_read" for t in req.get("tools", [])) or child_report(req)


async def run(
    binary,
    folder,
    project,
    session,
    actions,
    *,
    mode="inquiry",
    question=SEED,
    owner=None,
    steer=False,
    child=False,
    answer="Inspection recorded.",
    publish=False,
    delegate=None,
    cap=None,
    channel=None,
    interrupted=False,
    unconfirmed_source=None,
    unconfirmed_range=None,
    unconfirmed_pair=False,
    research_paths=None,
    child_reads=None,
    child_reply=None,
    inspect_wire=None,
    early_ranges=False,
    feedback=True,
    autonomy=True,
    withdraw=False,
    views=False,
    named_evidence=False,
    context_choices=False,
    committed_replies=False,
    additional=None,
    no_grep=False,
    local_decision_limit=None,
    registered_unit_check=False,
    effort_guidance=None,
    profile_temperature=None,
    project_archive=False,
    search_continuity=False,
    learning_review=False,
):
    folder.mkdir(parents=True)
    snapshot = project_snapshot(project)
    surfaces = []
    parent_count = 0
    research_count = 0

    def observe(phase, index, req):
        nonlocal parent_count, research_count
        if inspect_wire is not None:
            inspect_wire(req)
        messages = req["messages"]
        tools = [t["function"]["name"] for t in req.get("tools", [])]
        is_child = child_packet(req)
        notes = {
            m["name"]: json.loads(m["content"])
            for m in messages
            if m.get("name") in CARDS and m["role"] == "user"
        }
        handoff = any("READ-ONLY RESEARCH HANDOFF" in (m.get("content") or "") for m in messages)
        if is_child:
            check(
                (tools == ["research_read"] or child_report(req))
                and PRIVATE not in json.dumps(req)
                and "dock-charge" not in json.dumps(req)
                and not handoff
                and "open_inquiry" not in notes,
                "parent data crossed into child",
            )
            reads = (
                child_reads
                if child_reads is not None
                else [
                    ("research_read", {"path": PATHS[1], "start_line": 1, "line_count": 2}),
                    ("research_read", {"path": PATHS[0], "start_line": 1, "line_count": 2}),
                ]
            )
            step = reads[research_count] if research_count < len(reads) else None
            if callable(step):
                check(delegate is None, "scripted child decision requires the local responder")
                step = step(notes)
            research_count += 1
            reply = child_reply if child_reply is not None else CHILD_REPORT
        else:
            step = actions[parent_count] if parent_count < len(actions) else None
            if step == "lookup":
                step = ("project_memory", notes["project_memory_lead"]["lookup"])
            if callable(step):
                step = step(notes)
            parent_count += 1
            if callable(answer):
                reply = answer() if step is None else ""
            else:
                reply = answer
        surfaces.append(
            {
                "child": is_child,
                "cards": notes,
                "handoff": handoff,
                "tool_bytes": len(encode(req.get("tools", []))),
                "bytes": len(encode(req)),
                "offered": any(
                    "plan" in t["function"]["parameters"]["properties"].get("op", {}).get("enum", [])
                    for t in req.get("tools", [])
                    if t["function"]["name"] == "task_notes"
                ),
            }
        )
        plans[phase] = ([None] * index + ([step] if step else []), reply)

    def forward(phase, req):
        if delegate and (surfaces[-1]["child"] or parent_count > len(actions)):
            response = delegate(relay, len(surfaces), encode(req))
            check(response is not None, "delegated response missing")
            return response
        return None

    def allow(tool, args):
        if tool == "verify.run":
            return registered_unit_check and args == {"recipe_id": "python.unittest"}
        if tool == "context.manage":
            return views and args.get("op") == "view"
        if tool == "search.grep":
            return mode in {"transfer", "adaptive", "deliberate"} and not no_grep
        if tool == "project.memory":
            return (
                args.get("op") == "search"
                or (publish and args.get("op") == "publish")
                or (publish and project_archive and delegate is None and args.get("op") == "revise")
                or (withdraw and delegate is None and args.get("op") == "withdraw")
            )
        return tool in {
            "fs.read",
            "fs.list",
            "task.notes",
            "task.manage",
            "research.request",
            "research.read",
            "capability.manage",
        }

    limits = dict(LIMITS, **(cap or {}))
    with (
        transport(folder, limits) if channel is None else nullcontext(channel) as (
            state,
            plans,
            callbacks,
            relay,
        )
    ):
        state.update(mode=folder.name, round=0)
        callbacks.update(observe=observe, forward=forward, additional=additional or {})
        profile = native_profile(
            folder,
            project,
            relay.base_url,
            MODEL,
            state=project.parent / "state",
            extra_tools=("fs.read", "task.notes", "project.memory"),
        )
        configure(profile, "choice" if child else "solo")
        cfg = read(profile)
        if learning_review:
            check(delegate is None, "local learning review fixture only")
            cfg["environment"]["FOCUS_AGENT_LEARNING_REVIEW"] = "1"
        if search_continuity:
            check(delegate is None, "search continuity requires a local fixture")
            check(search_continuity in ("automatic", "requested"), "invalid search continuity profile")
            cfg["environment"]["FOCUS_AGENT_SEARCH_CONTINUITY"] = search_continuity
        if project_archive:
            check(delegate is None, "project archive requires a local fixture")
            cfg["environment"].update(FOCUS_AGENT_PROJECT_EVOLUTION="1", FOCUS_AGENT_PROJECT_ARCHIVE="1",
                                      FOCUS_AGENT_PROJECT_REVISION="1")
        if registered_unit_check:
            check(delegate is None and not child and not interrupted, "unit check requires a local read-only fixture")
            cfg["discover_project_recipes"] = True
            cfg["disabled_tools"] = [t for t in cfg["disabled_tools"] if t != "verify.run"]
            cfg["always_loaded_tools"].append("verify.run")
        if local_decision_limit is not None:
            check(delegate is None, "only a local fixture can set its initial decision limit")
            cfg["max_decisions"] = local_decision_limit
        if session == "breakpoint" or (learning_review and interrupted):
            check(delegate is None, "only a local model can exercise the cancellation fixture")
            cfg["disabled_tools"].remove("fs.write")
            cfg["always_loaded_tools"].append("fs.write")
        cfg["environment"]["FOCUS_AGENT_DECISION_NOTES"] = mode
        if effort_guidance is not None:
            check(delegate is None, "only the offline calibration fixture sets effort guidance")
            cfg["environment"]["FOCUS_AGENT_EFFORT_GUIDANCE"] = effort_guidance
        if profile_temperature is not None:
            check(delegate is None, "only the offline calibration fixture changes sampling")
            cfg["environment"]["OPENAI_TEMPERATURE"] = str(profile_temperature)
        if early_ranges:
            cfg["environment"].update(FOCUS_AGENT_CONTEXT_BLOCKS="1", FOCUS_AGENT_READ_TOGETHER="1")
        if views:
            cfg["environment"].update(FOCUS_AGENT_CONTEXT_BLOCKS="1", FOCUS_AGENT_READ_VIEW="1")
        if named_evidence:
            check(views and delegate is None, "named evidence is a local view fixture")
            cfg["environment"].update(FOCUS_AGENT_INVESTIGATION_VIEWS="1", FOCUS_AGENT_VIEW_EVIDENCE="1",
                                      FOCUS_AGENT_VERIFIED_FILES="1")
        if context_choices:
            cfg["environment"].update(FOCUS_AGENT_CONTEXT_BLOCKS="1", FOCUS_AGENT_CONTEXT_CHOICES="1")
        if committed_replies:
            cfg["environment"]["FOCUS_AGENT_DIRECTION_HISTORY"] = "replies"
        if no_grep:
            cfg["disabled_tools"].append("search.grep")
        if not feedback:
            cfg["environment"].pop("OPENAI_CUMULATIVE_BUDGET_FEEDBACK", None)
            cfg["environment"].pop("OPENAI_TRUST_RELAY_STOP_REASONS", None)
        if not autonomy:
            cfg["environment"].pop("FOCUS_AGENT_MEMORY_AUTONOMY", None)
        if child:
            cfg["environment"]["FOCUS_AGENT_RESEARCH_PATHS"] = json.dumps(research_paths or PATHS)
        write_json(profile, cfg)
        result = await native_turn(
            binary,
            folder,
            project,
            profile,
            relay.token,
            session,
            question,
            allow,
            expected_task=owner,
            cancel_before_write=interrupted,
            continued=owner is not None and not steer,
            timeout=250,
        )
        review = await inspect(binary, project, profile, "--session=" + session, "--review", "--jsonl")
        write_json(folder / "review.json", review)
        delivered = delivery(folder, result, review, "initial" if owner is None else "reopen")
        if interrupted:
            check(
                not delivered
                and not delegate
                and not answer
                and result["cancel_requested"]
                and any(e["type"] == "turn_cancelled" for e in events(folder)),
                "missing scripted interruption",
            )
        elif unconfirmed_source is not None:
            outcome = (review.get("latest_turn") or {}).get("outcome")
            check(
                not delegate
                and not delivered
                and review["delivery"] == "not_delivered"
                and review.get("answer") is None
                and outcome == {"kind": "failed", "class": "runtime", "retryable": False}
                and any(e["type"] == "turn_failed" and e["class"] == "runtime" for e in events(folder)),
                "expected a refused stale reply",
            )
        else:
            check(delivered, "missing delivery " + folder.name)
    check(snapshot == project_snapshot(project), "unexpected project change")
    ev = list(events(folder))
    outs = [x["output"] for x in ev if x["type"] == "tool_finished"]
    answers = (review.get("answer") or {}).get("text") if delivered else None
    details = {
        "task": result["task_id"],
        "answer": answers,
        "delivered": delivered,
        "surface": surfaces,
        "child": research_count,
        "parent": parent_count,
        "tools": [[x["tool_name"], x["ok"]] for x in outs],
        "writes": sum(e["type"] == "task_note_recorded" for e in ev),
        "approvals": [[a["tool"], a["allowed"]] for a in result["approvals"]],
    }
    for output in outs:
        if output["ok"] and output["tool_name"] == "task.notes":
            data = json.loads(output["model_content"])
            if "note" in data:
                check(
                    data["storage_scope"] == "task_local"
                    and data["checkpoint_sequence"]
                    and data["note"]["task_id"] == result["task_id"],
                    "uncommitted task note",
                )
        if output["ok"] and output["tool_name"] == "project.memory":
            data = json.loads(output["model_content"])
            if "matches" in data:
                details["hits"] = [
                    [x["status"], x["applicability"], x["note_id"], x["changed_resources"]]
                    for x in data["matches"]
                ]
    if unconfirmed_pair:
        check(learning_review and unconfirmed_source and not interrupted and not unconfirmed_range
              and details["tools"] == [["project.memory", True]]
              and sorted(x[0] for x in details["hits"]) == ["source_changed", "sources_unchanged"]
              and [x[-1] for x in details["hits"] if x[0] == "source_changed"] == [[unconfirmed_source]]
              and any(e["type"] == "failure" and e["message"].startswith("The current result could not be confirmed.")
                      for e in ev), "unconfirmed pair requires one exact changed file and no replacement")
    elif unconfirmed_source is not None:
        expected = [["project.memory", True]]
        if unconfirmed_range is not None:
            expected.append(["fs.read", True])
            m = outs[-1]["metadata"]
            check(
                m["path"] == unconfirmed_source
                and not m["covers_file"]
                and (m["start_line"], m["end_line"]) == unconfirmed_range,
                "partial replacement control drift",
            )
        check(
            not interrupted
            and details["tools"] == expected
            and len(details.get("hits", [])) == 1
            and details["hits"][0][0] == "source_changed"
            and details["hits"][0][-1] == [unconfirmed_source],
            "stale refusal needs the exact changed source without a whole replacement",
        )
    write_json(folder / "trace.json", details)
    print(
        folder.name,
        parent_count,
        research_count,
        details["writes"],
        [list(x["cards"]) for x in surfaces],
        flush=True,
    )
    return details


def card(row, key, index=-1):
    return row["surface"][index]["cards"].get(key)


async def verify_memory(binary, out):
    project = out / "project"
    seed(project)
    table = {}

    async def sample(name, actions, **opts):
        table[name] = await run(binary, out / name, project, name, actions, **opts)
        return table[name]

    import copy

    invalid = copy.deepcopy(RULE)
    invalid["plan"]["examples"][1]["expected"] = 9
    for name, attempt in (("invalid", invalid), ("unread", RULE)):
        entry = await sample(name, (READS if name == "invalid" else READS[:-1]) + [("task_notes", attempt)])
        check(not entry["writes"] and not entry["tools"][-1][1], "unsupported rule saved")
    blocked = await sample(
        "private",
        READS
        + [
            ("task_notes", INQUIRY),
            ("project_memory", {"op": "publish", "id": "dock", "expected_revision": 1}),
        ],
        publish=True,
    )
    check(blocked["writes"] == 1 and not blocked["tools"][-1][1], "unresolved inquiry escaped")
    private = await sample("no-leak", [SEARCH], question=TEST)
    check(not private.get("hits") and not card(private, "open_inquiry", 0), "private note crossed tasks")
    saved = await sample("save", READS + [("task_notes", RULE), PUBLISH], publish=True)
    check(
        saved["writes"] == 1
        and saved["tools"][-1] == ["project.memory", True]
        and ["project.memory", True] in saved["approvals"],
        "missing separate publication authority",
    )
    fresh = await sample("apply", ["lookup"], question=TEST)
    calc = card(fresh, "memory_calculation", 1)
    check(
        calc
        and {r[0]: r[3] for r in calc["cases"]} == EXPECTED
        and fresh["hits"][0][0] == "sources_unchanged",
        "calculation detached from exact current lookup",
    )
    for name, opts, query in [
        ("unit", {"question": TEST.replace('"input_unit": "ms"', '"input_unit": "s"')}, SEARCH),
        (
            "unit-out",
            {"question": TEST.replace('"output_unit": "credits"', '"output_unit": "dollars"')},
            SEARCH,
        ),
        ("prose", {"question": SEED}, SEARCH),
        ("summary", {"question": TEST}, ("project_memory", {**SEARCH[1], "view": "summary"})),
        ("legacy", {"mode": "investigate", "question": TEST}, SEARCH),
    ]:
        r = await sample(name, [query], **opts)
        check(r.get("hits") and not card(r, "memory_calculation", 1), name + " should abstain")
    (project / PATHS[-1]).write_bytes(CHANGED.encode())
    stale = await sample("stale", [SEARCH, READS[-1]], question=TEST, answer=encode(NEW).decode())
    check(
        stale["hits"][0][0] == "source_changed"
        and stale["hits"][0][-1] == [PATHS[-1]]
        and all("memory_calculation" not in r["cards"] for r in stale["surface"]),
        "stale source reused",
    )
    return table


async def verify_continuation(binary, out):
    project = out / "project"
    seed(project)
    with transport(out) as channel:
        return await continue_inquiry(binary, out, project, channel)


async def continue_inquiry(binary, out, project, channel):
    table = {}

    async def step(name, actions, **opts):
        table[name] = await run(
            binary, out / name, project, "audit", actions, child=True, channel=channel, **opts
        )
        return table[name]

    q = await step("initial", READS + [("task_notes", INQUIRY)])
    owner = q["task"]
    check(q["writes"] == 1 and card(q, "open_inquiry"), "no open inquiry")
    resumed = await step("resume", [DELEGATE], owner=owner)
    opening = card(resumed, "open_inquiry", 0)
    check(opening and opening["question"] == QUESTION and opening["why"] == PRIVATE, "open question lost")
    check(resumed["child"] == 3 and resumed["parent"] == 2, "wrong delegation budget")
    children = [s for s in resumed["surface"] if s["child"]]
    check(not children[0]["cards"], "shared before authorized read")
    for s, paths in zip(children[1:], [{PATHS[1]}, set(PATHS[:2])], strict=True):
        check(s["cards"]["research_overlap"]["output_token_limit"] == 768, "wrong report budget")
        check(
            set(s["cards"]["research_overlap"]["same_version_as_prior_parent_read"]) == paths,
            "unread paths exposed",
        )
    for tag, row in [("return", resumed), ("restored", await step("restored", [], owner=owner))]:
        check(row["surface"][-1]["handoff"] and row["task"] == owner, "missing reviewed handoff")
        research = card(row, "open_inquiry")["research"]
        check(
            research == {"received": "analysis_and_coverage", "decisions_this_turn": row["child"]},
            "handoff type drift",
        )
        statuses = {x[0]: x[3] for x in card(row, "open_inquiry")["sources"]}
        check(
            statuses == dict(zip(PATHS, ["partial", "covered", "unread", "unread"], strict=True)),
            tag + " child coverage",
        )
    check(table["restored"]["child"] == 0, "restored handoff redispatched")
    (project / PATHS[1]).write_bytes((FILES[PATHS[1]] + "\n").encode())
    changed = await step("changed", [READS[1]], owner=owner)
    opening = card(changed, "open_inquiry", 0)
    check(
        opening
        and opening["prior_plan_withheld"]
        and "why" not in opening
        and [p for p, s, _, _ in opening["sources"] if s == "changed"] == [PATHS[1]],
        "stale question revived",
    )
    check(not changed["surface"][0]["handoff"] and changed["child"] == 0, "stale handoff survived")
    park = await step(
        "park",
        [
            (
                "task_notes",
                {"op": "attention", "id": "dock", "expected_revision": 1, "attention": "background"},
            ),
            READS[1],
        ],
        owner=owner,
    )
    check(park["tools"][0][1] and not card(park, "open_inquiry"), "park failed")
    inactive = await step("parked", [READS[1]], owner=owner)
    check(not card(inactive, "open_inquiry", 0), "park did not survive restart")
    return table


async def verify_interruption(binary, out):
    project = out / "project"
    seed(project)
    table = {}
    with transport(out) as channel:

        async def attempt(k, actions, **opts):
            table[k] = await run(
                binary, out / k, project, "breakpoint", actions, channel=channel, child=True, **opts
            )
            return table[k]

        # The note is durable before a later model decision fails. No file
        # modification, approval grant or transport recovery is simulated.
        saved = await attempt(
            "interrupted",
            READS
            + [
                ("task_notes", INQUIRY),
                ("fs_write", {"path": "never-written.txt", "content": "cancel before approval"}),
            ],
            answer="",
            interrupted=True,
        )
        check(saved["writes"] == 1, "failed before the checkpoint boundary")
        owner = saved["task"]
        other = ("research_request", {**DELEGATE[1], "question": "Where is the exception applied?"})
        resumed = await attempt("unrelated", [other], owner=owner)
        check(card(resumed, "open_inquiry", 0)["revision"] == 1 and resumed["child"] == 3, "unrecovered note")
        check(
            not any("research_overlap" in m["cards"] for m in resumed["surface"])
            and all(r[-1] is None for r in card(resumed, "open_inquiry")["sources"]),
            "unrelated research linked to an inquiry",
        )
        directed = await attempt(
            "redirected",
            [],
            owner=owner,
            steer=True,
            question="Change of scope. Only summarize the inspection so far.",
        )
        check(
            all("open_inquiry" not in m["cards"] and not m["handoff"] for m in directed["surface"]),
            "earlier question survived changed instructions",
        )
    return table


async def verify_limits(binary, out):
    import copy

    project = out / "project"
    seed(project)
    table = {}

    async def sample(label, actions, **kwargs):
        table[label] = await run(binary, out / label, project, label, actions, **kwargs)
        return table[label]

    wrong = copy.deepcopy(RULE)
    wrong["plan"]["steps"][0]["op"] = "floor_div"
    wrong["plan"]["examples"][1]["input"] = 46000
    saved = await sample("underdetermined", READS + [("task_notes", wrong), PUBLISH], publish=True)
    check(saved["writes"] == 1 and saved["tools"][-1] == ["project.memory", True], "missing negative control")
    gap = await sample("gap", [SEARCH], question=TEST)
    warning = card(gap, "memory_check_gap", 1)
    check(
        warning
        and warning["untested_rounding_steps"] == [1]
        and "cases" not in warning
        and not card(gap, "memory_calculation", 1),
        "passed indistinguishable samples",
    )
    second = await sample("second-rule", READS + [("task_notes", RULE), PUBLISH], publish=True)
    check(second["writes"] == 1, "second publisher unavailable")
    ambiguous = await sample("ambiguous", [SEARCH], question=TEST)
    check(
        len(ambiguous["hits"]) == 2
        and not card(ambiguous, "memory_calculation", 1)
        and not card(ambiguous, "memory_check_gap", 1),
        "silently selected a competing record",
    )
    tight = await sample(
        "reserved", READS + [("task_notes", INQUIRY), DELEGATE], child=True, cap={"max_requests": 8}
    )
    check(
        tight["child"] == 0
        and tight["delivered"]
        and tight["tools"][-1] == ["research.request", True]
        and any(e["type"] == "research_stopped" for e in events(out / "reserved")),
        "parent budget not reserved",
    )
    check(card(tight, "open_inquiry", 6)["research"]["received"] == "none", "unstarted delegate credited")
    limited = ("research_request", {**DELEGATE[1], "max_decisions": 2})
    partial = await sample("partial", READS + [("task_notes", INQUIRY), limited], child=True)
    check(
        partial["child"] == 2
        and any(
            m["handoff"]
            and m["cards"].get("open_inquiry", {}).get("research")
            == {"received": "coverage_only", "decisions_this_turn": 2}
            for m in partial["surface"]
        ),
        "decision-limited reads became findings",
    )
    return table


async def main(args):
    folder = args.output.resolve()
    folder.mkdir(parents=True)
    program = args.binary.resolve(strict=True)
    # Relay shutdown joins a worker thread. Do not hold up the stdin or
    # approval loop of another agent-session process during that join.
    limits = await verify_limits(program, folder / "limits")
    resume = await verify_continuation(program, folder / "continuation")
    interrupted = await verify_interruption(program, folder / "interruption")
    memory = await verify_memory(program, folder / "memory")
    write_json(
        folder / "CONTROL.json",
        {
            "binary": digest(program),
            "continuation": resume,
            "memory": memory,
            "interruption": interrupted,
            "limits": limits,
        },
    )


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    for option in ("--binary", "--output"):
        parser.add_argument(option, required=True, type=Path)
    asyncio.run(main(parser.parse_args()))
