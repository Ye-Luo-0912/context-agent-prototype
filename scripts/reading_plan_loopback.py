"""Local comparison of optional line planning, exact evidence and background references.

Use the real tool surface, selection receipts and acknowledged file windows.
Answers are derived from the last priced packet alone. Missing fields stay
missing. No network inference or cache-hit inference from common bytes.
"""

import argparse
import asyncio
import json
from pathlib import Path

import working_windows_loopback as w
from continuation_behavior_trial import check, digest, write_json
from method_scope_loopback import EXPECTED, p, prompt, t

QUESTION = prompt("Read the journal slots and report the implementation and the current manifest.")
SIZES = [(18, 6), (22, 6), (30, 7), (36, 5), (40, 4)]
# Sensitivity controls. None of these schedules is chosen by the runtime.
EARLY = ("quoted", "last-visible", "first-visible", "alternate", "first-two", "no-background")
ARMS = ["previous", "off", "ignore", "lines", "background", *EARLY]


def disposable(arm, i, count):
    return {"quoted": True, "last-visible": i < count-1, "first-visible": i > 2,
            "alternate": i % 2 == 0, "first-two": i < 4, "no-background": False}[arm]


def full(windows, file):
    return any(q["complete"] and q["covers_file"] and q["path"] == file and q.get("revision")
               for q in windows)


def selected(windows):
    return sum(w.covered(windows, dict(path=span["path"], lines=[span["start_line"], span["end_line"]]))
               for span in w.RANGES)


def fields(lab):
    return json.dumps(w.observed(lab.latest))


def marked(call, **extra):
    return call[0], dict(call[1], **extra)


def plan_args(data):
    return data["on_next_read"]["keep_lines"]


async def roll(binary, helper, root, pad, n, arm):
    lab = w.setup(binary, helper, root, pad, n)
    reads = w.records(n)
    first, second = reads[:2]
    enabled = arm not in ("previous", "off")
    if arm in EARLY:
        first = marked(first, keep_lines=["quoted"])
        second = marked(second, keep_lines=["quoted"])
    applied = []

    def follow(i):
        def read(notes):
            call = reads[i]
            if arm in ("previous", "off"):
                # Same pre-existing optional preferences, no new feature.
                if i == 2:
                    call = marked(call, keep_lines=[t.PATHS[0]+":1-6", t.PATHS[1]+":1-10"])
                return marked(call, context="background")
            if i == 2 and (choice := notes.get("read_plan")):
                check(choice["tool"] == "fs_read" and choice["tool"] in p.names(lab.latest)
                      and choice["full_body_bytes"] - choice["excerpt_body_bytes"] >= 1536
                      and choice["literal_names"] == 4, "invented scope or body size")
                check(plan_args(choice) == [t.PATHS[0]+":1-6", t.PATHS[1]+":1-10"],
                      "incomplete literal coverage")
                if arm in ("lines", "background"):
                    applied.append(choice)
                    call = marked(call, **choice["on_next_read"])
            if arm in EARLY and disposable(arm, i, n):
                call = marked(call, context="background")
            if applied and arm == "background":
                call = marked(call, **applied[0]["if_disposable_after_read"])
            return call
        return read

    row = await lab.run("roll", [first] + [follow(i) for i in range(2, n)], additional={0:[second]},
                        early_ranges=True, views=True, context_choices=True, question=QUESTION,
                        answer=lambda: fields(lab), cap=dict(max_requests=16),
                        effort_guidance="adaptive" if enabled else None)
    folder = root / "roll"
    events = list(t.events(folder))
    shown = w.windows(events)
    check(len(shown) == len(lab.packets) == row["parent"] == n+1 and row["child"] == 0
          and row["delivered"] and not row["approvals"] and not row["writes"], "unexpected side effect or step")
    # A preference on a new page may change a later packet only.
    all_inputs = all(full(shown[1], path) for path in t.PATHS[:2])
    for i in range(2, n):
        check(full(shown[i], w.journal(i)) and f"slot = {i*704}" in w.original_text(lab.packets[i]),
              "current original suppressed")
    plans = []
    for i, (packet, surface) in enumerate(zip(lab.packets, row["surface"], strict=True)):
        for msg in packet["messages"]:
            if msg.get("name") == "read_plan":
                check(enabled and i == 1 and all_inputs and msg["role"] == "user"
                      and len(msg["content"].encode()) <= 640, "preview not bound to the first full batch")
                plans.append(surface["cards"]["read_plan"])
        receipt = surface["cards"].get("read_selection")
        if enabled and receipt and receipt["applied"]:
            check(receipt["visible_now"] == selected(shown[i]) and receipt["selected_files"] == 2
                  and receipt["unconfirmed_or_outside"] == 2-receipt["visible_now"], "selection misreported coverage")
    check(len(plans) <= 1, "repeated advice")
    if arm in EARLY:
        check(not plans and all_inputs, "whole initial reads lost")
        seen = [v["output"] for v in events if v["type"] == "tool_finished"]
        check(seen[0]["metadata"]["keep_lines_status"]["pending_batch"]
              and seen[1]["metadata"]["keep_lines_status"]["selection"] == "quoted_mentions",
              "unconfirmed quoted choice")
    final = json.loads(row["answer"])
    check(final == w.observed(lab.packets[-1]), "answer used a hidden working copy")
    supported = sum(value == EXPECTED[key] for key, value in final.items())
    return dict(files=n, pad=pad, offered=bool(plans), accepted=bool(applied), all_inputs=all_inputs,
                final_fields=supported, complete=supported == len(EXPECTED),
                final_ranges=selected(shown[-1]), penultimate_ranges=selected(shown[-2]),
                final_journals=sum(full(shown[-1], w.journal(i)) for i in range(2, n)),
                **w.measure(folder, row["parent"]))


def bindings(events):
    return [ev["output"] for ev in events
            if ev["type"] == "tool_finished" and ev["output"]["tool_name"] == "fs.read"]


async def safeguards(binary, helper, root):
    lab = w.setup(binary, helper, root, 4, 5)
    reads = w.records(5)
    a, b = [marked(v, keep_lines=["quoted"]) for v in reads[:2]]
    temporary = marked(reads[2], context="background")
    results = {}

    async def execute(label, steps, *, q=QUESTION, extra=None, active=True):
        row = await lab.run(label, steps, additional=extra or {0:[b]}, question=q,
                            early_ranges=True, views=True, context_choices=True,
                            effort_guidance="adaptive" if active else None,
                            cap=dict(max_requests=16), answer="Inspection finished.")
        events = list(t.events(root / label))
        windows = w.windows(events)
        check(len(windows) == len(lab.packets) and row["delivered"] and not row["approvals"]
              and not row["writes"] and not row["child"], "unsettled read")
        present = [full(v, w.journal(2)) for v in windows]
        results[label] = dict(journal_visible=present, selected_ranges=[selected(v) for v in windows],
                              **w.measure(root / label, row["parent"]))
        return windows, present, bindings(events)

    for name, second, question, enabled in [
        ("missing", b, QUESTION + ' Include "absent_field".', True),
        ("mixed", marked(reads[1], keep_lines=["this"]), QUESTION, True),
        ("disabled", b, QUESTION, False),
        ("partial", marked(b, start_line=3, end_line=6), QUESTION, True),
        ("no-literals", b, "Inspect both current source files.", True),
    ]:
        _, _, evidence = await execute(name, [a, reads[2]], extra={0:[second]}, q=question, active=enabled)
        check(not any(v["metadata"].get("read_range_view") for v in evidence),
              "invalid partial batch installed a selection " + name)

    frames, current, evidence = await execute("reset", [a, temporary, reads[3], w.view(ranges=[])])
    check(evidence[1]["metadata"]["keep_lines_status"]["selection"] == "quoted_mentions"
          and current[2] and not current[3] and current[4]
          and selected(frames[3]) == len(w.RANGES)
          and "slot = 1408" in w.original_text(lab.packets[2])
          and "slot = 1408" not in w.original_text(lab.packets[3])
          and "slot = 1408" in w.original_text(lab.packets[4]), "preference was destructive or premature")
    _, fresh, _ = await execute("reread", [a, temporary, reads[3], reads[2], reads[4]])
    check(fresh[2] and not fresh[3] and fresh[4] and fresh[5], "a new read inherited an old demotion")
    _, named, _ = await execute("required", [a, temporary, reads[3]],
                                q=QUESTION + " Preserve the full read of " + w.journal(2) + ".")
    check(named[2] and named[3], "a named source was hidden")
    _, focused, _ = await execute("focus", [a, marked(reads[2], context="focus"), reads[3]])
    check(focused[2] and focused[3], "a focus request became a reference")
    _, no_view, _ = await execute("without-view", [reads[0], temporary, reads[3]], extra={0:[reads[1]]})
    check(no_view[2] and no_view[3], "without selected ranges this projection should not activate")
    return results


async def direct_view(binary, helper, root):
    lab = w.setup(binary, helper, root, 18, 4)
    reads = w.records(4)
    plan = {}

    def choose(notes):
        plan.update(notes["read_plan"])
        check(plan["tool"] == w.VIEW and "on_next_read" not in plan and plan["arguments"]["op"] == "view"
              and plan["tool_rounds_before_reply_at_most"] >= 2, "unsupported context action")
        return plan["tool"], plan["arguments"]

    row = await lab.run("direct", [reads[0], choose, reads[2], reads[3]], additional={0:[reads[1]]},
                        early_ranges=False, views=True, context_choices=True, question=QUESTION, effort_guidance="adaptive",
                        answer=lambda: fields(lab), cap=dict(max_requests=16))
    check(row["delivered"] and ["context.manage", True] in row["tools"] and not row["approvals"]
          and not row["writes"] and not row["child"], "standalone selection requires its own decision")
    return dict(full_body_bytes=plan["full_body_bytes"], excerpt_bytes=plan["excerpt_body_bytes"],
                field_count=sum(EXPECTED[k] == v for k, v in json.loads(row["answer"]).items()),
                **w.measure(lab.root / "direct", row["parent"]))


async def exception(binary, helper, root):
    """A caller overrides the decision without repeating the quoted fields."""
    import re
    results = {}
    for widened in (False, True):
        name = "wider" if widened else "literal"
        lab = w.setup(binary, helper, root / name, 11, 3)
        source = lab.project / t.PATHS[1]
        source.write_bytes(source.read_bytes() + b'prior = assign\ndef assign(flag):\n'
                           b'    return "cedar" if flag else prior(False)\n')
        a, b = [marked(v, keep_lines=["quoted"]) for v in t.READS[:2]]

        def continue_read(_):
            original = w.original_text(lab.latest)
            check('return "cedar" if flag' in original and 'return "juniper" if weekend' in original,
                  "paired readers did not both see the actual override")
            step = w.records(3)[2]
            if widened:
                end = int(re.search(r'\n *(\d+) \| +return "cedar" if flag', original)[1])
                return marked(step, keep_lines=[t.PATHS[0]+":1-6", t.PATHS[1]+f":1-{end}"])
            return step

        def answer():
            values = w.observed(lab.latest)
            override = re.search(r'def assign\(flag\):\s+\d+ \| +return "([a-z]+)" if flag else prior',
                                 w.original_text(lab.latest))
            if override:
                values["weekend"] = override[1]
            return json.dumps(values)

        row = await lab.run("compare", [a, continue_read], additional={0:[b]},
                            early_ranges=True, views=True, context_choices=True, effort_guidance="adaptive",
                            question=QUESTION, answer=answer, cap=dict(max_requests=16))
        answer_now = json.loads(row["answer"])
        gold = dict(EXPECTED, weekend="cedar")
        score = sum(answer_now[k] == v for k, v in gold.items())
        check(score == 2+int(widened) and row["delivered"] and not row["approvals"] and not row["writes"]
              and not row["child"], "counterexample lost or revision did not reach the final packet")
        results[name] = dict(score=score, **w.measure(lab.root / "compare", row["parent"]))
    check(results["literal"]["requests"] == results["wider"]["requests"], "extra decision")
    return results


def totals(rows):
    return dict(complete=sum(r["complete"] for r in rows), fields=sum(r["final_fields"] for r in rows),
                offered=sum(r["offered"] for r in rows),
                requests=sum(r["requests"] for r in rows), bytes=sum(r["bytes"] for r in rows),
                closing_bytes=sum(r["closing_bytes"] for r in rows),
                schema_changes=sum(r["tool_changes"] for r in rows),
                shared_prefix_floor=sum((v or 0) for r in rows for v in r["shared_prefix_lower_bounds"]))


async def main(args):
    args.output.mkdir(parents=True, exist_ok=False)
    matrix = {}
    for arm in (reversed(ARMS) if args.reverse else ARMS):
        rows = []
        for pad, count in (reversed(SIZES) if args.reverse else SIZES):
            folder = args.output / arm / f"run-{pad}"
            rows.append(await roll(args.base if arm == "previous" else args.binary, args.helper,
                                   folder, pad, count, arm))
        rows.sort(key=lambda x: x["pad"])
        matrix[arm] = dict(rows=rows, total=totals(rows))
    check(matrix["previous"] == matrix["off"], "old preferences changed while switched off")
    check(matrix["background"]["total"]["complete"] > matrix["lines"]["total"]["complete"],
          "selective backgrounding did not preserve any additional complete packet")
    check(matrix["quoted"]["total"]["complete"] > matrix["background"]["total"]["complete"],
          "the initial selection did not recover any constrained case")
    check(matrix["last-visible"]["total"]["fields"] == matrix["quoted"]["total"]["fields"]
          and matrix["last-visible"]["total"]["shared_prefix_floor"] > matrix["quoted"]["total"]["shared_prefix_floor"]
          and matrix["last-visible"]["total"]["bytes"] > matrix["quoted"]["total"]["bytes"],
          "lost the countervailing cost of keeping the last page")
    check(len({a["total"]["requests"] for a in matrix.values()}) == 1, "unequal decision opportunities")
    guard = await safeguards(args.binary, args.helper, args.output / "guards")
    direct = await direct_view(args.binary, args.helper, args.output / "standalone")
    revised = await exception(args.binary, args.helper, args.output / "exception")
    all_runs = [item for v in matrix.values() for item in v["rows"]] + list(guard.values()) + [direct] + list(revised.values())
    write_json(args.output / "PLANS.json", dict(binary=digest(args.binary), helper=digest(args.helper),
               base=digest(args.base), reverse=args.reverse, scripted=True, arms=matrix, boundaries=guard,
               standalone=direct, revised=revised, turns=len(all_runs),
               requests=sum(item["requests"] for item in all_runs)))
    print("Final fields and local bytes", {k: (x["total"]["fields"], x["total"]["bytes"])
                                            for k, x in matrix.items()})


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    for k in ("binary", "base", "helper", "output"):
        parser.add_argument("--" + k, type=Path, required=True)
    parser.add_argument("--reverse", action="store_true")
    asyncio.run(main(parser.parse_args()))
