"""Native, offline comparisons of delivery, guide maintenance and handoff cost.

All projects are generated under the output folder. The responder chooses
the branches under test. No external model, stored user chat or real grant.
"""

import argparse
import asyncio
import hashlib
import json
from pathlib import Path

import agency_loopback as a
import deliberate_loopback as d
import pace_loopback as p
import transfer_loopback as t
from continuation_behavior_trial import check, digest, write_json


def close(lab, *, prompt=False, invalid=False, kind="ready_for_review"):
    def submit(notes):
        req = lab.latest
        ids = [
            m["tool_call_id"]
            for m in req["messages"]
            if m["role"] == "tool" and (m.get("content") or "").startswith("file=")
        ]
        check(len(ids) == 2, "two real read results required")
        args = {
            "base_anchor_revision": 0,
            "execution_disposition": {
                "kind": kind,
                "reason": "The source observations are available.",
                "evidence_call_ids": ids,
            },
            "final_answer": t.current_answer(req),
        }
        if prompt:
            choice = notes["evidence_pace"]["if_supported"]
            check(
                choice["available_read_ids"] == ids and choice["base_anchor_revision"] == 0,
                "wrong completion basis",
            )
            args["base_anchor_revision"] = choice["base_anchor_revision"]
            tool = choice["tool"]
        else:
            tool = "task_manage"
        if invalid:
            args["base_anchor_revision"] += 1
        return tool, args

    return submit


class Lab(a.Lab):
    async def run(self, name, steps, **opts):
        row = await super().run(name, steps, **opts)
        for req in self.packets:
            offered = p.names(req)
            for msg in req["messages"]:
                if msg.get("name") in ("guide_maintenance", "research_effort", "evidence_pace"):
                    check(msg["role"] == "user" and not "research_read" in offered, "wrong advisory role")
                    node = json.loads(msg["content"])
                    if "if_supported" in node:
                        check(node["if_supported"]["tool"] in offered, "closing tool unavailable")
                    if msg["name"] == "guide_maintenance":
                        check(node["read_tool"] in offered, "read tool missing")
        trace = list(t.events(self.root / name))
        row["reviews"] = sum(e["type"] == "autonomous_execution_reviewed" for e in trace)
        row["stop"] = [e["reason"] for e in trace if e["type"] == "autonomous_execution_stopped"]
        row["schemas"] = [
            hashlib.sha256(t.session.encode(q.get("tools", []))).hexdigest() for q in self.packets
        ]
        row["child_meter"] = [v.get("child_tokens") for v in t.cards(row, "research_effort")]
        row["recent"] = [
            v.get("whole_files_in_last_batch") for v in t.cards(row, "evidence_pace") if v.get("if_supported")
        ]
        row["renewals"] = [v["source"] for v in t.cards(row, "lesson_candidate")]
        row["evidence_repeated"] = sum(
            bool(v.get("same_original_read_again")) for v in t.cards(row, "evidence_pace")
        )
        row["coverage_reports"] = len(t.cards(row, "research_coverage"))
        row["maintenance"] = len(t.cards(row, "guide_maintenance"))
        return row


def summarize(row):
    keys = (
        "reviews",
        "stop",
        "recent",
        "renewals",
        "coverage_reports",
        "maintenance",
        "child_meter",
        "evidence_repeated",
    )
    return {
        **a.metrics(row),
        **{k: row[k] for k in keys},
        **({"saved": row["saved"]} if "saved" in row else {}),
    }


async def closing(binary, root, *, before=False):
    lab = Lab(binary, root)
    await d.seed(lab)
    for guided in (False, True):
        for explicit in (False, True):
            label = ("guide-" if guided else "direct-") + ("explicit" if explicit else "text")
            steps = ([p.lookup] if guided else []) + [t.READS[0]]
            if explicit:
                steps.append(close(lab, prompt=not before))
            row = await lab.run(
                label, steps, additional={int(guided): t.READS[1:2]}, cap={"max_requests": 5}, derive=True
            )
            saved = p.checkpoint_rows(root, row["task"])
            check(
                row["reviews"] == int(not explicit) and row["parent"] == 3 + int(guided) - int(explicit),
                "unexpected finish",
            )
            check(row["recent"] == ([] if before else [2]), "unsound ready choice")
            check(
                row["stop"] == ["model_ready_for_review" if explicit else "final_review_limit"], "wrong stop"
            )
            check(len(saved) == int(not before), "lost or duplicate outcome")
            if saved:
                entry = saved[0]
                check(
                    entry["closing"] == {"submitted": explicit, "reviews": int(not explicit)}
                    and entry["tools"] == 2 + int(guided)
                    and entry["batches"] == 1 + int(guided)
                    and entry["decisions"] == row["parent"],
                    "mixed up work and closing",
                )
                row["saved"] = {k: entry[k] for k in ("closing", "tools", "batches", "decisions", "route")}
    r = await lab.run("repeat", [t.READS[0]] * 3)
    check(r["evidence_repeated"] == int(not before), "repeated advice spam")
    single = await lab.run("single", [t.READS[0]])
    check(not single["evidence_repeated"] and not single["recent"], "one page became a closing basis")
    return lab.rows


async def boundaries(binary, root):
    lab = Lab(binary, root)
    await d.seed(lab)
    plus = {0: t.READS[1:2]}
    for name, step in [
        ("old-anchor", close(lab, invalid=True)),
        ("needs-user", close(lab, kind="needs_user_input")),
    ]:
        row = await lab.run(name, [t.READS[0], step], additional=plus, cap={"max_requests": 6}, derive=True)
        check(not p.checkpoint_rows(root, row["task"]), "non-ready report counted")
        if name == "old-anchor":
            check(["task.manage", False] in row["tools"], "stale CAS accepted")
        else:
            check(["task.manage", True] in row["tools"], "input request not delivered")
    for label, steps, opts in [
        ("older", [t.READS[0]], {"additional": plus, "mode": "adaptive"}),
        ("partial", [a.TARGETS[0]], {"additional": {0: a.TARGETS[1:]}}),
        ("unsettled-work", [d.ROOT, t.READS[0]], {"additional": {1: t.READS[1:2]}}),
        ("repeated-partial", [a.TARGETS[0], a.TARGETS[0]], {}),
    ]:
        row = await lab.run(label, steps, cap={"max_requests": 5}, **opts)
        check(not row["recent"] and not row["evidence_repeated"], "improper closing hint " + label)
    return lab.rows


async def renewal(binary, root):
    lab = Lab(binary, root)
    with t.session.transport(root, dict(t.session.LIMITS, max_requests=54)) as ch:
        editor = await d.seed(lab, channel=ch, session_name="editor")
        policy = lab.project / t.PATHS[0]
        old = t.FILES[t.PATHS[0]]
        new = old.replace("quartz", "umber").replace(
            "class HarborRoute:", "# Changed layout\n# new defaults\nclass HarborRoute:"
        )
        policy.write_bytes(new.encode())
        saved = {}

        def fresh_read(notes):
            m = notes["guide_maintenance"]
            check(
                m["changed"] == [t.PATHS[0]]
                and m["status"] == "source_changed"
                and not any(s in json.dumps(m) for s in ("start_line", "end_line", "quartz", "umber")),
                "old guide exposed",
            )
            check({r["path"] for r in m["whole_files"]} == set(t.PATHS[:2]), "wrong recheck scope")
            return m["read_tool"], next(r for r in m["whole_files"] if r["path"] == t.PATHS[0])

        def retain(notes):
            item = notes["lesson_candidate"]
            check(item["source"] == "renewed_guide", "wrong proposal")
            check("quartz" not in json.dumps(item) and "umber" not in json.dumps(item), "answer copied")
            saved["action"] = t.retain("renewed")(notes)
            return saved["action"]

        async def recipient(n, steps, **options):
            return await lab.run(n, steps, additional={1: t.READS[1:2]}, **options)

        ignore = await recipient("skip", [t.SEARCH, fresh_read])
        check(not ignore["writes"] and ignore["renewals"] == ["renewed_guide"], "forced write")
        row = await recipient("retain", [t.SEARCH, fresh_read, retain])
        local = t.local_note(root / "retain")
        check(
            row["writes"] == 1 and not row["approvals"] and not t.cards(row, "source_guide"),
            "public write or stale activation",
        )
        ranges = local["basis"]["plan"]["ranges"]
        check(len(ranges) == 2 and ranges != t.RANGES, "old ranges copied")
        for target in ranges:
            lines = (lab.project / target["path"]).read_text(encoding="utf8").splitlines()
            check(
                any("HarborRoute" in v for v in lines[target["start_line"] - 1 : target["end_line"]]),
                "missing current symbol",
            )
        for e in local["evidence"]:
            w = e["observed_body"]
            check(
                e["tool"] == "fs.read"
                and w["complete"]
                and w["covers_file"]
                and w["revision"] == digest(lab.project / w["path"]),
                "old proof copied",
            )
        reader = await recipient("replay", [t.SEARCH, fresh_read, saved["action"]])
        check(not reader["writes"] and reader["tools"][-1] == ["task.notes", False], "token replay")
        raw = await lab.run("stale", [t.SEARCH], unconfirmed_source=t.PATHS[0])
        check(not raw["delivered"] and raw["maintenance"] == 1, "stale result authorized delivery")
        one = await lab.run("missing-one", [t.SEARCH, t.READS[0]])
        check(one["maintenance"] == 1 and not one["renewals"], "missing original became guide")
        partial = await lab.run(
            "narrow",
            [t.SEARCH, ("fs_read", t.RANGES[0])],
            unconfirmed_source=t.PATHS[0],
            unconfirmed_range=(3, 5),
        )
        check(not partial["delivered"] and not partial["renewals"], "short page replaced full original")
        old_mode = await recipient("adaptive", [t.SEARCH, t.READS[0]], mode="adaptive")
        check(not old_mode["maintenance"] and not old_mode["renewals"], "new behavior on legacy mode")

        def change(notes):
            action = t.retain("raced")(notes)
            policy.write_bytes(("# moving again\n" + new).encode())
            return action

        def restore(_):
            policy.write_bytes(new.encode())
            return t.READS[0]

        raced = await recipient("changed-during-save", [t.SEARCH, fresh_read, change, restore])
        check(not raced["writes"] and ["task.notes", False] in raced["tools"], "changed source accepted")
        revoke = withdraw_between(lab, editor, "routing", ch)
        withdrawn = await recipient("withdrawn", [t.SEARCH, fresh_read, revoke])
        check(
            withdrawn["renewals"] == ["renewed_guide"]
            and not withdrawn["writes"]
            and ["task.notes", False] in withdrawn["tools"],
            "withdrawn key accepted",
        )
        after = await lab.run("gone", [t.SEARCH])
        check(not after.get("hits") and not after["maintenance"], "old guide revived")
    return lab.rows


def withdraw_between(lab, writer, key, channel):
    loop = asyncio.get_running_loop()

    def revoke(notes):
        proposal = t.retain("should-not-exist")(notes)
        # Use the publisher's real session while the independent reader
        # holds a proposal. No checkpoint or project catalog patching.
        result = asyncio.run_coroutine_threadsafe(
            t.session.run(
                lab.binary,
                lab.root / "withdraw",
                lab.project,
                "editor",
                [("project_memory", {"op": "withdraw", "id": key, "expected_revision": 1})],
                owner=writer["task"],
                mode="deliberate",
                question=t.FOLLOW,
                withdraw=True,
                channel=channel,
                early_ranges=True,
            ),
            loop,
        ).result(timeout=50)
        check(result["tools"] == [["project.memory", True]], "publisher could not withdraw")
        return proposal

    return revoke


async def overlaps(binary, root):
    lab = Lab(binary, root)
    with t.session.transport(root) as ch:
        writers = {}
        for line in (3, 5):
            key = "g" + str(line)
            body = {
                **t.GUIDE,
                "id": key,
                "plan": {
                    "kind": "guide",
                    "ranges": [{"path": t.PATHS[0], "start_line": line, "end_line": line}],
                },
            }
            writers[key] = await lab.run(
                "seed-" + key,
                [t.READS[0], ("task_notes", body), ("project_memory", {**t.PUBLISH[1], "id": key})],
                publish=True,
                session_name="editor" if line == 3 else "second",
                channel=ch,
            )
        both = await lab.run("two", [t.SEARCH])
        check(not t.cards(both, "source_guide") and len(both["hits"]) == 2, "ambiguous match")
        hits = json.loads(t.note_output(root / "two")[-1]["model_content"])["matches"]

        def find(key):
            return "project_memory", {
                "op": "search",
                "query": next(h["memory_id"] for h in hits if h["note_id"] == key),
                "limit": 1,
            }

        queries = [find("g3"), find("g5")]
        row = await lab.run("joined", [*queries, d.previous.A, t.retain("new")])
        check(
            row["renewals"] == ["overlapping_guides"]
            and row["writes"] == 1
            and t.cards(row, "source_guide")[-1]["different_locations"] == 1,
            "overlap not presented",
        )
        note = t.local_note(root / "joined")
        check(note["basis"]["plan"]["ranges"] == [t.RANGES[0]] and len(note["evidence"]) == 1, "bad span")
        excluded = await lab.run("one-side", [*queries, d.MARKS[0]])
        check("overlapping_guides" not in excluded["renewals"], "missing location credited")
        same = await lab.run("same", [queries[0], queries[0]])
        check(all("different_locations" not in g for g in t.cards(same, "source_guide")), "self conflict")
        row = await lab.run(
            "withdrawn", [*queries, d.previous.A, withdraw_between(lab, writers["g3"], "g3", ch)]
        )
        check(not row["writes"] and row["tools"][-1] == ["task.notes", False], "withdrawn merge")
    return lab.rows


async def dismissed(binary, root):
    lab = Lab(binary, root)
    await d.seed(lab)
    with t.session.transport(root, dict(t.session.LIMITS, max_requests=60)) as ch:
        owner = None

        async def run(name, steps):
            nonlocal owner
            row = await lab.run(
                name, steps, session_name="reader", owner=owner, channel=ch, local_decision_limit=54
            )
            owner = row["task"]
            return row

        for i in range(2):
            row = await run("put-down-" + str(i), [t.SEARCH, ("fs_read", {**t.RANGES[0], "keep_lines": []})])
            check(
                not t.cards(row, "source_guide")[0]["assessment"].get("review_reason"), "premature judgement"
            )
        invitation = await run("suggest", [t.SEARCH])
        check(
            t.cards(invitation, "source_guide")[0]["assessment"]["review_reason"] == "repeated_dismissal"
            and not invitation["assessments"],
            "forced preference or missing observation",
        )
        explicit = await run("choose", [t.SEARCH, d.assess("retire")])
        check(explicit["assessments"] == ["retire"], "choice not recorded")
        check(not p.lead(await run("retired", [])), "retired version promoted")
        other = await lab.run("other", [t.SEARCH])
        check(
            p.lead(other) and "review_reason" not in t.cards(other, "source_guide")[0]["assessment"],
            "private dismissals crossed sessions",
        )
    return lab.rows


async def handoff(binary, root, *, before=False):
    lab = Lab(binary, root)
    for label in ("batch", "split", "challenge", "partial", "ordinary"):
        challenge = label == "challenge"
        step = (
            t.RESEARCH
            if label == "ordinary"
            else d.request(
                "challenge" if challenge else "collect",
                max_decisions=2 if label in ("split", "challenge") else 1,
            )
        )
        extra = {1: d.STEPS[1:]} if label in ("batch", "challenge") else None
        reads = t.CHILD if label == "ordinary" else d.STEPS if label == "split" else d.STEPS[:1]
        known = label not in ("partial", "ordinary")
        r = await lab.run(
            label,
            [step],
            child=True,
            child_reads=reads,
            additional=extra,
            cap={"max_requests": 8},
            answer=(lambda: p.verified_excerpt_answer(lab))
            if known
            else "Only observed sources were inspected.",
            child_reply=json.dumps(d.VALID if challenge else t.CLAIMS),
        )
        if known:
            check(json.loads(r["answer"]) == t.EXPECTED, "support lost")
            r["from_lines"] = True
        check(r["child"] > 0 and r["child_meter"], "missing handoff")
        count = r["child"]
        expected = (
            None
            if before
            else {"input": 1100 * count, "output": 110 * count, "requests": count, "cached_input": None}
        )
        check(all(v == expected for v in r["child_meter"]), "child usage counted as zero or partial")
        if label in ("batch", "split"):
            check(bool(r["coverage_reports"]) == before, "duplicate whole-file summary")
            check(all(v["all_excerpts"] for v in t.cards(r, "research_check")), "missing complete quotes")
        if label in ("challenge", "partial"):
            check(
                r["coverage_reports"] > 0 and t.cards(r, "research_check"),
                "suppressed independent evidence or gaps",
            )
    return lab.rows


async def history(binary, root):
    lab = Lab(binary, root)
    with t.session.transport(root, dict(t.session.LIMITS, max_requests=48)) as channel:
        row = await lab.run(
            "first",
            [d.request(max_decisions=1)],
            child=True,
            session_name="session",
            child_reads=d.STEPS[:1],
            additional={1: d.STEPS[1:]},
            channel=channel,
            answer=lambda: p.verified_excerpt_answer(lab),
        )
        owner = row["task"]
        check(row["child_meter"][0]["requests"] == 1, "child not recorded")
        row = await lab.run(
            "reopen",
            [],
            owner=owner,
            child=True,
            session_name="session",
            channel=channel,
            answer=lambda: p.verified_excerpt_answer(lab),
        )
        card = t.cards(row, "research_effort")[0]
        check(
            card["child_tokens"] is None
            and card["restored_handoff"]
            and not row["child"]
            and not row["coverage_reports"]
            and json.loads(row["answer"]) == t.EXPECTED,
            "historical tokens relabelled",
        )
        (lab.project / t.PATHS[0]).write_bytes(t.FILES[t.PATHS[0]].replace("quartz", "blue").encode())
        changed = await lab.run(
            "changed", [t.READS[0]], owner=owner, child=True, session_name="session", channel=channel
        )
        check(not changed["child_meter"] and not t.cards(changed, "research_check"), "stale quote recovered")
    return lab.rows


async def measured_cache(binary, root):
    lab = Lab(binary, root)

    def local(_driver, n, body):
        req = json.loads(body)
        if n == 1:
            return p.script_response([d.request(max_decisions=1)], n)
        if n == 2:
            check("research_read" in p.names(req), "missing child")
            payload, status, kind = p.script_response(d.STEPS, n)
            v = json.loads(payload.splitlines()[0][5:])
            v["usage"]["prompt_tokens_details"] = {"cached_tokens": 384}
            return ("data: " + json.dumps(v) + "\n\ndata: [DONE]\n\n").encode(), status, kind
        return p.script_response([], n, p.verified_excerpt_answer(lab))

    r = await lab.run("cached", [], delegate=local, child=True, cap={"max_requests": 5})
    check(r["child"] == 1 and json.loads(r["answer"]) == t.EXPECTED, "cache fixture response")
    check(
        r["child_meter"]
        and all(
            v == {"input": 1100, "output": 110, "requests": 1, "cached_input": 384} for v in r["child_meter"]
        ),
        "cached count incorrect",
    )
    r["from_lines"] = True
    return lab.rows


async def late_change(binary, root):
    project = root / "project"
    t.seed(project)
    seen = []
    with t.session.transport(root, dict(t.session.LIMITS, max_requests=4)) as channel:
        _, plans, callbacks, relay = channel

        def observe(phase, index, req):
            seen.append(req)
            steps = [t.READS[0]]
            if index == 1:
                hint = a.cards(req)["evidence_pace"]["if_supported"]
                steps.append(
                    (
                        hint["tool"],
                        {
                            "base_anchor_revision": hint["base_anchor_revision"],
                            "execution_disposition": {
                                "kind": "ready_for_review",
                                "reason": "Checked the originals.",
                                "evidence_call_ids": hint["available_read_ids"],
                            },
                            "final_answer": t.current_answer(req),
                        },
                    )
                )
                (project / t.PATHS[0]).write_bytes(t.FILES[t.PATHS[0]].replace("quartz", "umber").encode())
            plans[phase] = (steps, json.dumps(t.EXPECTED))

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
            lambda name, args: name in ("fs.read", "task.manage"),
        )
        view = await t.session.inspect(binary, project, settings, "--session=late", "--review", "--jsonl")
        write_json(root / "review.json", view)
    events = list(t.events(root))
    check(
        len(seen) >= 2
        and view["delivery"] == "not_delivered"
        and not view.get("answer")
        and any(e["type"] == "turn_failed" for e in events)
        and any(e["type"] == "tool_started" and e["call"]["name"] == "task.manage" for e in events)
        and not any(e["type"] in ("assistant_message", "task_completed") for e in events),
        "stale reported answer delivered",
    )
    return {"requests": len(seen), "delivery": view["delivery"]}


async def comparable(binary, root):
    lab = Lab(binary, root)
    await d.seed(lab)
    with t.session.transport(root, dict(t.session.LIMITS, max_requests=44)) as channel:
        owner = None
        for n, guide in enumerate([False, True, True, False, None]):
            steps = []
            if guide is not None:
                steps = [p.lookup if guide else p.find, t.READS[0]]
                if guide:
                    steps.append(close(lab))
            row = await lab.run(
                "turn-" + str(n),
                steps,
                owner=owner,
                session_name="history",
                channel=channel,
                additional={1: t.READS[1:2]} if steps else None,
                derive=bool(steps),
                local_decision_limit=36,
            )
            owner = row["task"]
            history = p.lead(row).get("route_history")
            if n < 4:
                check(not history, "early comparison")
        check(
            history
            and history["lower_work"] == "mixed"
            and history["direct"][:3] == [2, 7, 6]
            and history["guide"][:3] == [2, 6, 6]
            and history["closing"] == {"reviews": [1, 0], "submitted": [0, 2]},
            "a closing choice became a navigation advantage",
        )
    return lab.rows


async def main(args):
    binary = args.binary.resolve(strict=True)
    root = args.output.resolve()
    root.mkdir(parents=True)
    report = {"binary": digest(binary), "external_model_calls": 0, "groups": {}}
    for fn in (
        closing,
        handoff,
        boundaries,
        history,
        measured_cache,
        renewal,
        overlaps,
        dismissed,
        comparable,
    ):
        tag = fn.__name__.replace("_", "-")
        rows = await fn(binary, root / tag)
        report["groups"][tag] = {k: summarize(v) for k, v in rows.items()}
        if args.base and fn in (closing, handoff):
            base = args.base.resolve(strict=True)
            report["baseline"] = digest(base)
            old = await fn(base, root / ("before-" + tag), before=True)
            check(old.keys() == rows.keys(), "scope mismatch")
            for name, v in old.items():
                check(
                    all(
                        v[k] == rows[name][k]
                        for k in ["tools", "parent", "child", "schemas", "answer", "stop", "reviews"]
                    ),
                    "unequal actions or answers " + name,
                )
            report.setdefault("before", {})[tag] = {k: summarize(v) for k, v in old.items()}
        write_json(root / "CONTROL.json", report)
    report["late_change"] = await late_change(binary, root / "late-change")
    write_json(root / "CONTROL.json", report)


if __name__ == "__main__":
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("--binary", type=Path, required=True)
    cli.add_argument("--output", type=Path, required=True)
    cli.add_argument("--base", type=Path, help="Optional agent-session at 13023e87")
    asyncio.run(main(cli.parse_args()))
