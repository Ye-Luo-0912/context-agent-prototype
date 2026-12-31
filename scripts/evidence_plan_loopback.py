"""Exercise actual task views, paired visibility and independent research on local HTTP.

The responder makes the choices. The checker looks at current original bytes
in the model input and the separately acknowledged native file windows.
"""
import argparse
import asyncio
import json
import re
from pathlib import Path

import context_handoff_loopback as h
import separate_lines_loopback as spans
import working_windows_loopback as w
from continuation_behavior_trial import check, digest, write_json
from decision_paths_loopback import independent
from independent_comparison_loopback import assert_blind
from method_scope_loopback import LIMITS, t
from reading_plan_loopback import QUESTION, full, marked

NAME = h.NAME
OPTIONS = dict(h.VIEW, early_ranges=True)
REQUIRED = "Consult the two whole files harbor/policy.py and harbor/dispatch.py for charge_basis."


def bundle(end, name=NAME):
    a, b = [marked(c, keep_lines=["plan", name]) for c in t.READS[:2]]
    extra = marked(w.records(3)[2], keep_lines=["also", f"{spans.CALLER}:{end-3}-{end}"])
    commit = w.VIEW, dict(op="view", name=name, remember_selection=True,
                          question="Where is the exception to the usual rate?")
    return a, b, extra, commit


def restored(packet):
    values = h.restored_values(packet)
    text = h.restored_text(packet)
    override = re.search(r'prior = assign\ndef assign\(flag\):\n    return "([a-z]+)" if flag else prior', text)
    if override:
        values["weekend"] = override[1]
    return values


def count(lab, ch, **facts):
    return dict(**facts, **h.measure(lab, ch),
                tools=sum(len(row["tools"]) for row in lab.rows.values()),
                reviews=sum(row["reviews"] for row in lab.rows.values()))


def has_commit(packet):
    return any(s["function"]["name"] == w.VIEW
               and s["function"]["parameters"]["properties"].get("remember_selection", {}).get("enum") == [True]
               for s in packet.get("tools", []))


async def restored_reply(lab, ch, label, question=h.RECALL):
    row = await lab.ask(ch, label, [], question=question, **OPTIONS,
                        answer=lambda: json.dumps(restored(lab.latest)))
    check(not row["tools"] and row["parent"] == 1 and not has_commit(lab.latest), "lost reply or repeated a read")
    windows, = w.windows(list(t.events(lab.root / label)))
    wire = h.restored_text(lab.latest)
    check(not any(spans.TAG in m.get("content", "") for m in lab.latest["messages"] if m["role"] == "system"),
          "a file comment was promoted")
    values = json.loads(row["answer"])
    score = sum(values.get(k) == v for k, v in spans.GOLD.items())
    return dict(score=score, restored_bytes=len(wire.encode()), packet_bytes=row["surface"][0]["bytes"],
                windows=len(windows)), windows, wire


async def baseline(binary, helper, root):
    lab, end = spans.setup(binary, helper, root, pad=30, gap=46)
    with t.session.transport(root, LIMITS) as ch:
        await h.save(lab, ch)
        reply, _, body = await restored_reply(lab, ch, "one")
        check(reply["score"] == 2 and "cedar" not in body, "previous plan silently covered the override")
        return count(lab, ch, single=reply, end=end, source=digest(lab.project / spans.CALLER))


async def paired(binary, helper, root, pad=30, gap=46):
    lab, end = spans.setup(binary, helper, root, pad=pad, gap=gap)
    a, b, extra, plan = bundle(end)
    with t.session.transport(root, LIMITS) as ch:
        src = await lab.ask(ch, "open", [a, extra, plan], question=QUESTION, additional={0: [b]}, **OPTIONS)
        proof = t.note_output(root / "open")
        info = json.loads(proof[-1]["model_content"])
        check(info["state"] == "staged_until_turn_commit" and info["planned_lines"] == [[1, 6], [1, 9]]
              and info["separate_lines"] == {"path": spans.CALLER, "lines": [end-3, end]}, "wrong intervals")
        check([has_commit(q) for q in lab.packets] == [i in (1, 2) for i in range(len(lab.packets))],
              "save was available after use or before the first plan")
        data = spans.windows(lab, "open")
        check(all(full(data[1], f) for f in t.PATHS[:2]) and not full(data[2], spans.CALLER),
              "test did not cross a change in context")
        cue = src["surface"][1]["cards"].get("read_selection", {})
        check(cue["planned_view"] == NAME and cue["possible_gap"]["separate"]["keep_lines"]
              == extra[1]["keep_lines"], "no way to discover the exception")
        check(not any("planned_branch" in json.dumps(s["cards"].get("evidence_pace", {}))
                      for s in src["surface"]), "advertised an unavailable agent")
        reply, windows, text = await restored_reply(lab, ch, "recover")
        sources = h.window_card(lab)["sources"]
        caller, = [r for r in sources if r["path"] == spans.CALLER]
        check(caller["basis"] == "reader_plan" and caller["excerpt_lines"] == [1, 9]
              and caller["separate_lines"] == [end-3, end] and not caller["window_in_packet"]
              and caller["between_not_fully_visible"] == [10, end-4],
              "missing plan provenance")
        ranges = sorted((v["start_line"], v["end_line"]) for v in windows if v["path"] == spans.CALLER)
        check(ranges == [(1, 9), (end-3, end)] and reply["score"] == 3 and spans.TAG in text
              and "# gap" not in text and len(windows) == 3, "credited the gap or missed the exception")
        for win in windows:
            path = lab.project / win["path"]
            original = "".join(path.read_text().splitlines(True)[win["start_line"]-1:win["end_line"]])
            check(original in text and win["complete"] and not win["covers_file"]
                  and win["revision"] == digest(path), "incorrect raw bytes, version or scope")
        whole, windows, text = await restored_reply(lab, ch, "required", REQUIRED)
        check(all(full(windows, f) for f in t.PATHS[:2]) and whole["score"] == 3 and "# gap" in text
              and whole["restored_bytes"] > reply["restored_bytes"], "plan overrode an explicit whole read")
        path = lab.project / spans.CALLER
        stamp = digest(path)
        path.write_bytes(path.read_bytes().replace(b"cedar", b"other"))
        altered, windows, text = await restored_reply(lab, ch, "drift")
        check("cedar" not in text and spans.TAG not in text and not any(r["path"] == spans.CALLER for r in windows)
              and any(s["path"] == spans.CALLER and s.get("source_state") == "changed"
                      and "separate_lines" not in s for s in h.window_card(lab)["sources"]),
              "stale version reached the next turn")
        await lab.switch(ch)
        other = await lab.ask(ch, "private", [], question=h.RECALL, **OPTIONS)
        check(other["task"] != src["task"] and not h.window_card(lab) and not h.restored_text(lab.latest),
              "task-private label or excerpts escaped")
        return count(lab, ch, source=stamp, end=end, paired=reply, whole=whole, stale=altered,
                     cue=bool(cue), gap_excluded=True, private=True)


async def compact(binary, helper, root):
    return await paired(binary, helper, root, pad=26, gap=23)


async def research(binary, helper, root, *, late=False):
    lab, end = spans.setup(binary, helper, root, pad=30, gap=46)
    a, b, extra, plan = bundle(end)
    intent = independent(parent_answer="DO_NOT_FORWARD",
                         targets=[w.RANGES[0], dict(path=spans.CALLER, start_line=end-2, end_line=end)],
                         question="Which current assignments override the shipping setting? Check only the requested lines.")
    checks = [("research_read", dict(path=t.PATHS[0], start_line=4, line_count=3)),
              ("research_read", dict(path=spans.CALLER, start_line=end-2, line_count=3))]
    report = dict(claims=[[t.PATHS[0], 4, 6, "The base and package size are defined in the policy."],
                          [spans.CALLER, end-2, end, "The replacement changes the branch."]], open=[])
    with t.session.transport(root, LIMITS) as ch:
        # A second full page gives the later parent less room to accept
        # a report. No limits or authorization change between schedules.
        actions = [a, extra, intent] if late else [a, intent, plan]
        more = {0: [b]} if late else {0: [b], 2: checks[1:]}
        row = await lab.ask(ch, "decide", actions, additional=more, question=QUESTION + " OPERATOR_ONLY",
                            child=True, child_reads=checks[:1], child_reply=json.dumps(report), **OPTIONS)
        data = row["surface"][1]["cards"]["evidence_pace"]
        check(data["effort"] == dict(reason="planned_branch", choice="independent_if_needed",
                                     review={"intent": "independent"}) and data["research"]["child_ceiling"] >= 2,
              "unpriced branch choice")
        check(row["delivered"] and not row["writes"] and not row["approvals"], "lost parent reply or new effect")
        events = list(t.events(root / "decide"))
        reports = t.cards(row, "research_check")
        if late:
            stops = [v["reason"]["kind"] for v in events if v["type"] == "research_stopped"]
            check(stops == ["context_window_exceeded"] and not row["child"] and not reports
                  and not row["child_meter"], "started unfunded work or fabricated a report")
            check(not any(b'"planned":[' in path.read_bytes() for path in root.rglob("checkpoint-*.json")),
                  "a research request saved the pending view")
        else:
            assert_blind(lab.packets)
            for q in lab.packets:
                if t.session.child_packet(q):
                    check(not any(word in json.dumps(q) for word in [NAME, "remember_selection", "planned_view"]),
                          "private plan leaked")
            check(row["child"] == 2 and reports and reports[0]["all_excerpts"] and reports[0]["report_complete"]
                  and t.cards(row, "research_comparison") and row["tools"][-1] == ["context.manage", True],
                  "unverified research or lost explicit save")
            check(row["child_meter"] and all(m == dict(requests=2, input=2200, output=220, cached_input=None)
                                            for m in row["child_meter"]), "wrong child accounting")
            # The child supplied a verified finding, not permission to
            # modify the parent's selected reference.
            selected = json.loads(t.note_output(root / "decide")[-1]["model_content"])
            check(selected["planned_lines"] == [[1, 6], [1, 9]] and "separate_lines" not in selected,
                  "research silently changed a plan")
        attempts = ch[-1].attempts
        check(len(attempts) == row["parent"] + row["child"] == len(lab.packets)
              and [a["input_bytes"] for a in attempts] == [q["bytes"] for q in row["surface"]], "lost work")
        return dict(turns=1, requests=len(attempts), child=row["child"], tools=len(row["tools"]),
                    reviews=row["reviews"], stopped=late, bytes=sum(x["input_bytes"] for x in attempts),
                    prefix_floor_bytes=sum(x["wire_prefix"].get("prefix_bytes_lower_bound") or 0 for x in attempts))


async def late(binary, helper, root):
    return await research(binary, helper, root, late=True)


async def rejected(binary, helper, root):
    lab, end = spans.setup(binary, helper, root, pad=26, gap=23)
    a, b, extra, plan = bundle(end)
    with t.session.transport(root, LIMITS) as ch:
        # Boundaries are checked on separate native turns. Invalid choices
        # must never replace the last committed selection.
        row = await lab.ask(ch, "unsaved", [a, extra], additional={0: [b]}, question=QUESTION, **OPTIONS)
        check(row["delivered"] and has_commit(lab.packets[1]), "did not create a provisional choice")
        await lab.ask(ch, "check", [], question=h.RECALL, **OPTIONS)
        check(not h.window_card(lab) and not h.restored_text(lab.latest), "a read alone persisted a plan")
        invalid = {
            "mixed": ([a, plan], bundle(end, "different")[1], OPTIONS),
            "partial": ([marked(a, start_line=1, end_line=6), plan], b, OPTIONS),
            "disabled": ([a, plan], b, dict(OPTIONS, named_evidence=False)),
            "late": ([t.READS[0], plan], t.READS[1], OPTIONS),
            "ambiguous": ([a, marked(plan, remember_lines=w.RANGES)], b, OPTIONS),
            "other-name": ([a, marked(plan, name="not_requested")], b, OPTIONS),
            "false": ([a, marked(plan, remember_selection=False)], b, OPTIONS),
            "cleared": ([a, marked(w.records(3)[2], keep_lines=[]), plan], b, OPTIONS),
        }
        omitted = []
        for label, (steps, sibling, opts) in invalid.items():
            def attempt(_cards):
                if any(s["function"]["name"] == w.VIEW for s in lab.latest.get("tools", [])):
                    return steps[-1]
                # Never send an absent tool to the responder. Prove the
                # budget omission here and test the same malformed call
                # with the tool actually available in conflict() below.
                check(label == "ambiguous", "unexpected missing tool on " + label)
                omitted.append(label)
                return None

            row = await lab.ask(ch, label, [*steps[:-1], attempt], additional={0: [sibling]},
                                question=QUESTION + " " + label, **opts)
            if label in omitted:
                excluded = [v for event in t.events(root / label) if event["type"] == "tool_surface_planned"
                            for v in event["report"]["omitted"] if v["tool_name"] == "context.manage"]
                check(any(v["reason"] in ("provider_input_budget", "schema_budget") for v in excluded)
                      and row["delivered"] and all(name != "context.manage" for name, _ in row["tools"])
                      and not has_commit(lab.packets[1]), "missing tool lacks a budget receipt")
            else:
                result = t.note_output(root / label)[-1]
                check(result["tool_name"] == "context.manage" and not result["ok"], "accepted " + label)
        await lab.ask(ch, "after", [], question=h.RECALL, **OPTIONS)
        check(not h.window_card(lab) and not h.restored_text(lab.latest), "a failed change persisted")
        return count(lab, ch, rejected=len(invalid)-len(omitted), omitted=omitted, unconfirmed=False)


async def conflict(binary, helper, root):
    lab, end = spans.setup(binary, helper, root, pad=26, gap=23)
    a, b, _, plan = bundle(end)
    with t.session.transport(root, LIMITS) as ch:
        mixed = marked(plan, remember_lines=w.RANGES)
        await lab.ask(ch, "ambiguous", [a, mixed], additional={0: [b]}, question=QUESTION + " ambiguous", **OPTIONS)
        out = t.note_output(root / "ambiguous")[-1]
        check(has_commit(lab.packets[1]) and out["tool_name"] == "context.manage"
              and not out["ok"] and "Confirm the offered plan alone" in out["summary"],
              "conflicting confirmation did not reach the intended runtime guard")
        await lab.ask(ch, "after", [], question=h.RECALL, **OPTIONS)
        check(not h.window_card(lab) and not h.restored_text(lab.latest), "conflicting choice persisted")
        return count(lab, ch, rejected=1, offered=True)


async def interrupted(binary, helper, root):
    lab, end = spans.setup(binary, helper, root, pad=26, gap=23)
    a, b, extra, plan = bundle(end)
    with t.session.transport(root, LIMITS) as ch:
        steps = [a, extra, plan, ("fs_write", {"path": "not-applied.txt", "content": "stop"})]
        row = await lab.run("cancel", steps, session_name="breakpoint", question=QUESTION, channel=ch,
                            additional={0: [b]}, answer="", interrupted=True, **OPTIONS)
        out = t.note_output(root / "cancel")[-1]
        check(out["ok"] and json.loads(out["model_content"])["state"] == "staged_until_turn_commit"
              and not row["delivered"] and not (lab.project / "not-applied.txt").exists(), "wrong interruption")
        resumed = await lab.run("after", [], session_name="breakpoint", owner=row["task"], steer=True, question=h.RECALL,
                                channel=ch, **OPTIONS)
        checkpoints = list(root.rglob("checkpoint-*.json"))
        check(resumed["delivered"] and not h.window_card(lab) and not h.restored_text(lab.latest)
              and checkpoints and all(b'"planned":[' not in f.read_bytes() for f in checkpoints),
              "pending view appeared after cancellation")
        return dict(undelivered=1, tools=sum(len(r["tools"]) for r in lab.rows.values()),
                    reviews=sum(r["reviews"] for r in lab.rows.values()), **h.measure(lab, ch, cancelled="cancel"))


async def delayed(binary, helper, root):
    from method_scope_loopback import back
    lab, end = spans.setup(binary, helper, root, pad=26, gap=23)
    a, b, extra, plan = bundle(end)
    with t.session.transport(root, LIMITS) as ch:
        origin = await lab.ask(ch, "save", [a, extra, plan], additional={0: [b]}, question=QUESTION, **OPTIONS)
        for i in range(8):
            await lab.ask(ch, f"other-{i}", [w.records(5)[3+i % 2]],
                          question=f"Read the latest journal entry for later accounting period {i}.", **OPTIONS)
            check(h.window_card(lab) == {"available_views": [NAME]}
                  and not h.restored_text(lab.packets[0]), "background activity pulled in earlier bodies")
            if i == 4:
                await lab.switch(ch)
                await lab.ask(ch, "elsewhere", [], question=h.RECALL, **OPTIONS)
                check(not h.window_card(lab) and not h.restored_text(lab.latest), "different task saw private plan")
                await back(lab, ch, origin["task"])
        after, _, text = await restored_reply(lab, ch, "long")
        check(after["score"] == 3 and spans.TAG in text and "# gap" not in text, "long-range handoff failed")
        return count(lab, ch, intervening=8, switches=2, after=after)


async def middle(binary, helper, root):
    # A counterexample to treating a pair of visible intervals as
    # complete coverage. The decisive condition sits between them.
    lab, end = spans.setup(binary, helper, root, pad=26, gap=23)
    path = lab.project / spans.CALLER
    data = path.read_bytes().replace(b"# gap\n" * 3, b"# gap\nrush = False\n# gap\n", 1)
    path.write_bytes(data.replace(b"if flag else prior(False)", b"if flag and rush else prior(False)"))
    a, b, extra, plan = bundle(end)
    initial = {}

    def fill(notes):
        item, = [v for v in notes["investigation_views"]["sources"] if v["path"] == spans.CALLER]
        lo, hi = item["between_not_fully_visible"]
        raw = h.restored_text(lab.latest)
        check("if flag and rush" in raw and "rush = " not in raw and [lo, hi] == [10, end-4],
              "did not isolate the missing condition")
        initial.update(gap=[lo, hi], visible_bytes=len(raw.encode()))
        return "fs_read", dict(path=item["path"], start_line=lo, end_line=hi)

    def answer():
        # Only the fresh file evidence in this last parent input counts.
        raw = h.restored_text(lab.latest)
        numbered = w.original_text(lab.latest)
        check(re.search(r"^\s*\d+ \| rush = False$", numbered, re.M)
              and "if flag and rush" in raw and "else prior(False)" in raw, "no decisive source")
        values = h.restored_values(lab.latest)
        values["weekend"] = values["base"]
        return json.dumps(values)

    with t.session.transport(root, LIMITS) as ch:
        await lab.ask(ch, "save", [a, extra, plan], question=QUESTION, additional={0: [b]}, **OPTIONS)
        row = await lab.ask(ch, "follow", [fill], question=h.RECALL, answer=answer, **OPTIONS)
        check(row["tools"] == [["fs.read", True]] and json.loads(row["answer"]) == dict(spans.GOLD, weekend="birch"),
              "gap was not resolved using one fresh read")
        return count(lab, ch, before=initial, additional_reads=1, graded_fields=3)


async def revise(binary, helper, root):
    lab = w.setup(binary, helper, root, 26, 4)
    a, b, _, plan = bundle(0)
    narrower = marked(t.READS[1], keep_lines=["revise", "5-8"])
    with t.session.transport(root, LIMITS) as ch:
        await lab.ask(ch, "start", [a, narrower, plan], additional={0: [b]}, question=QUESTION, **OPTIONS)
        out = t.note_output(root / "start")
        check(out[2]["metadata"]["keep_lines_status"]["revised_files"] == 1
              and out[-1]["ok"] and json.loads(out[-1]["model_content"])["planned_lines"] == [[1, 6], [5, 8]],
              "revision did not bind its own read")
        refs, _, size = await h.recall(lab, ch, "changed")
        check(refs[1]["excerpt_lines"] == [5, 8] and "separate_lines" not in refs[1], "old bounds reappeared")
        return count(lab, ch, restored_bytes=size, revised=1)


async def main(args):
    tests = [
        ("previous", baseline, args.base), ("single", baseline, args.binary), ("paired", paired, args.binary),
        ("shorter", compact, args.binary), ("later", delayed, args.binary), ("revised", revise, args.binary),
        ("middle", middle, args.binary), ("scope", rejected, args.binary), ("conflict", conflict, args.binary),
        ("cancel", interrupted, args.binary),
        ("independent", research, args.binary), ("reserve", late, args.binary),
    ]
    runs = {}
    for name, task, binary in reversed(tests) if args.reverse else tests:
        runs[name] = await task(binary, args.helper, args.output / name)
        print(name, runs[name], flush=True)
    check(runs["previous"]["source"] == runs["single"]["source"] == runs["paired"]["source"]
          and runs["previous"]["single"] == runs["single"]["single"], "control drift")
    totals = {k: sum(v.get(k, 0) for v in runs.values()) for k in (
        "turns", "requests", "child", "bytes", "tools", "reviews", "prefix_floor_bytes", "undelivered")}
    write_json(args.output / "PLANS.json", dict(binary=digest(args.binary), helper=digest(args.helper),
               base=digest(args.base), scripted=True, reverse=args.reverse, cases=runs, **totals))
    print("Evidence plans", totals)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    for key in ("binary", "base", "helper", "output"):
        parser.add_argument("--" + key, type=Path, required=True)
    parser.add_argument("--reverse", action="store_true")
    asyncio.run(main(parser.parse_args()))
