"""Scripted context decisions on the native session, no external inference.

Check actual materialized inputs and context acknowledgments, not just tool
arguments. The local relay supplies explicit, synthetic usage to test routing
of cache information. A common prefix does not measure supplier cache hits.
"""
import argparse
import asyncio
import json
import re
from pathlib import Path

import working_windows_loopback as w
from continuation_behavior_trial import check, digest, write_json
from method_scope_loopback import EXPECTED, LIMITS, t
from reading_plan_loopback import QUESTION, full, marked


def measure(lab, channel, *, cancelled=None):
    attempts = channel[-1].attempts
    packets = [q for v in lab.rows.values() for q in v["surface"]]
    check([q["bytes"] for q in packets] == [a["input_bytes"] for a in attempts], "unmatched requests")
    check(all(v["delivered"] == (name != cancelled) and not v["approvals"] and not v["writes"] and not v["child"]
              for name, v in lab.rows.items()), "unintended authority or result")
    return dict(turns=len(lab.rows), requests=len(attempts), bytes=sum(q["bytes"] for q in packets),
                prefix_floor_bytes=sum(a["wire_prefix"].get("prefix_bytes_lower_bound") or 0 for a in attempts))


def current_values(packet):
    values = w.observed(packet)
    override = re.search(r'def assign\(flag\):\s+\d+ \| +return "([a-z]+)" if flag else prior',
                         w.original_text(packet))
    if override:
        values["weekend"] = override[1]
    return values


async def override(binary, helper, root, arm="widen", *, pad=11, cached=620, changed=True):
    lab = w.setup(binary, helper, root, pad, 3)
    if changed:
        source = lab.project / t.PATHS[1]
        spacer = b"# gap\n"*65 if arm in {"oversize", "revisit"} else b""
        source.write_bytes(source.read_bytes() + spacer + b'prior = assign\ndef assign(flag):\n'
                           b'    return "cedar" if flag else prior(False)\n')
    a, b = [marked(v, keep_lines=["quoted"]) for v in t.READS[:2]]
    plan = {}

    def choose(notes):
        raw = w.original_text(lab.latest)
        check('return "juniper" if weekend' in raw and ('return "cedar" if flag' in raw) == changed,
              "missing initial originals")
        receipt = notes["read_selection"]
        gap = receipt.get("possible_gap")
        check(bool(gap) == (changed and arm != "previous"), "false or absent gap")
        call = w.records(3)[2]
        if gap:
            plan.update(gap)
            check("assign" not in json.dumps(gap) and "cedar" not in json.dumps(gap),
                  "copied source text")
            if cached is not None:
                check(gap["previous_parent_input"] == {"total": 1100, "cached": cached},
                      "cache fact was synthesized or misattributed")
            else:
                check("previous_parent_input" not in gap, "absent cache usage became a measurement")
            if arm in {"oversize", "revisit"}:
                check(gap.get("wider_ranges_do_not_fit") and "on_next_read" not in gap,
                      "offered partial or over-budget ranges")
            if arm == "widen":
                check(gap["excerpt_bytes"][1] > gap["excerpt_bytes"][0], "invalid size")
                return marked(call, **gap["on_next_read"])
        return call

    with t.session.transport(root, LIMITS, cached_input=cached) as ch:
        def revisit(_):
            (slot, _, hi), = plan["file_index_and_span"]
            return "fs_read", dict(path=t.PATHS[slot], start_line=hi-2, end_line=hi)
        steps = [a, choose] + ([revisit] if arm == "revisit" else [])
        row = await lab.ask(ch, "read", steps, additional={0: [b]}, early_ranges=True,
                            views=True, context_choices=True, effort_guidance="adaptive",
                            question=QUESTION, answer=lambda: json.dumps(current_values(lab.latest)))
        visible = w.windows(list(t.events(root / "read")))
        check(all(full(visible[1], path) for path in t.PATHS[:2])
              and full(visible[2], w.journal(2)), "dropped current evidence")
        for packet in lab.packets:
            for msg in packet["messages"]:
                if msg.get("name") == "read_selection":
                    check(msg["role"] == "user" and len(msg["content"].encode()) <= 768,
                          "unbounded selection receipt")
        gold = dict(EXPECTED, weekend="cedar") if changed else EXPECTED
        response = json.loads(row["answer"])
        score = sum(response[k] == v for k, v in gold.items())
        check(score == 3-int(changed and arm not in {"widen", "revisit"}), f"unexpected excerpt score {score}")
        return dict(score=score, suggestion=plan, **measure(lab, ch))


NAME = "charge_basis"
VIEW = dict(views=True, named_evidence=True, context_choices=True, effort_guidance="adaptive")
RECALL = "For charge_basis, which values are in the planned lines? State any gaps."


def plan(ranges=w.RANGES, name=NAME, **opts):
    return w.VIEW, dict(op="view", name=name, question="Which branch changes the shipping amount?",
                        remember_lines=ranges, **opts)


def window_card(lab):
    return lab.rows[next(reversed(lab.rows))]["surface"][0]["cards"].get("investigation_views", {})


async def save(lab, ch, label="select", *, request=None, accepted=True, enabled=True, partial=False):
    a, b = t.READS[:2]
    if partial:
        a = marked(a, start_line=3, end_line=6)
    opts = dict(VIEW, named_evidence=enabled)
    row = await lab.ask(ch, label, [a, request or plan()], additional={0: [b]},
                        question=QUESTION + " Investigation step " + label + ".", **opts)
    props, = [j["function"]["parameters"]["properties"] for j in lab.packets[1]["tools"]
              if j["function"]["name"] == w.VIEW]
    check(("remember_lines" in props) == enabled, "schema changed outside opt-in")
    output = t.note_output(lab.root / label)[-1]
    check(output["tool_name"] == "context.manage" and output["ok"] == accepted, "unexpected plan admission")
    if accepted:
        data = json.loads(output["model_content"])
        check(data["state"] == "staged_until_turn_commit" and data["name"] == NAME
              and data["planned_lines"] == [[4, 6], [5, 8]], "plan was not staged")
        check(all(full(w.windows(list(t.events(lab.root / label)))[1], path) for path in t.PATHS[:2]),
              "partial initial body")
    return row


def restored_text(packet):
    return "\n".join(m["content"] for m in packet["messages"]
                     if m["role"] == "user" and (m.get("content") or "").startswith(
                         ("RESTORED TURN BODIES ", "CURRENT WORKSPACE FILES ")))


def restored_values(packet):
    # Only the materialized, verified restoration rows. Ignore previous
    # assistant turns, the advisory question, view metadata and all refs.
    raw = restored_text(packet)
    check(raw, "no retained body")
    base = re.search(r'^\s*base = "([a-z]+)"$', raw, re.M)
    weekend = re.search(r'^\s*return "([a-z]+)" if weekend else BreakwaterCost\.base$', raw, re.M)
    crates = re.search(r"^\s*crates = (\d+)$", raw, re.M)
    price = re.search(r"^\s*price = (\d+)$", raw, re.M)
    multiply = "return BreakwaterCost.crates * BreakwaterCost.price" in raw
    return dict(base=base[1] if base else None, weekend=weekend[1] if weekend else None,
                total=int(crates[1])*int(price[1]) if crates and price and multiply else None)


async def recall(lab, ch, label, question=RECALL, expected=EXPECTED):
    row = await lab.ask(ch, label, [], question=question, **VIEW,
                        answer=lambda: json.dumps(restored_values(lab.latest)))
    check(not row["tools"] and row["parent"] == 1 and json.loads(row["answer"]) == expected,
          "answer not grounded in restored excerpts")
    card = window_card(lab)
    check(card["related_view"] == NAME and card["available_views"] == [NAME], "wrong task view")
    used, = w.windows(list(t.events(lab.root / label)))
    return card["sources"], used, len(restored_text(lab.packets[0]).encode())


async def cold(binary, helper, root):
    lab = w.setup(binary, helper, root, 32, 4)
    with t.session.transport(root, LIMITS) as ch:
        owner = await save(lab, ch)
        refs, restored, size = await recall(lab, ch, "cold")
        wire = w.original_text(lab.packets[0])
        for path, expected in zip(t.PATHS[:2], [[4, 6], [5, 8]], strict=True):
            src, = [v for v in refs if v["path"] == path]
            window, = [v for v in restored if v["path"] == path]
            source = lab.project / path
            check(src["basis"] == "reader_plan" and src["version_confirmed"] and not src["window_in_packet"]
                  and src["excerpt_lines"] == [window["start_line"], window["end_line"]] == expected
                  and window["complete"] and not window["covers_file"] and window["revision"] == digest(source),
                  "selection became whole-file evidence or a citation")
            check("".join(source.read_text().splitlines(True)[expected[0]-1:expected[1]]) in wire
                  and "# label" not in wire, "restored text mismatch")
        idle = await lab.ask(ch, "irrelevant", [], question="A separate administrative request.", **VIEW)
        check(not restored_text(lab.packets[0]) and window_card(lab) == {"available_views": [NAME]}
              and idle["task"] == owner["task"], "an unrelated question activated old evidence")
        required = "Consult the two whole files harbor/policy.py and harbor/dispatch.py for charge_basis."
        _, windows, whole = await recall(lab, ch, "required", required)
        check(all(full(windows, f) for f in t.PATHS[:2]) and whole > size and "# label" in restored_text(lab.latest),
              "plan shortened explicitly requested evidence")
        source = lab.project / t.PATHS[1]
        source.write_bytes(source.read_bytes().replace(b"juniper", b"larch"))
        changed, remaining, _ = await recall(lab, ch, "changed", expected=dict(base=EXPECTED["base"],
                                                                              weekend=None, total=None))
        check(any(v["path"] == t.PATHS[1] and not v["version_confirmed"] and v["source_state"] == "changed"
                  and "excerpt_lines" not in v for v in changed)
              and not any(v["path"] == t.PATHS[1] for v in remaining)
              and 'return "juniper"' not in restored_text(lab.latest), "outdated material restored")
        await lab.switch(ch)
        other = await lab.ask(ch, "different-task", [], question=RECALL, **VIEW)
        check(other["task"] != owner["task"] and not window_card(lab) and not restored_text(lab.latest),
              "named plan crossed tasks")
        return dict(excerpt_bytes=size, whole_bytes=whole, fields=3, changed_fields_still_verified=1,
                    explicit_full_preserved=True, isolated=True, **measure(lab, ch))


async def boundaries(binary, helper, root):
    first, second = w.RANGES
    tests = {
        "mixed": dict(request=plan(focus=[t.PATHS[0]])),
        "empty": dict(request=plan([])),
        "duplicate": dict(request=plan([first, first])),
        "oversize": dict(request=plan([first, dict(second, end_line=16)])),
        "off-page": dict(request=plan([first, dict(second, start_line=72, end_line=74)])),
        "unknown": dict(request=plan([first, dict(second, path=w.journal(2))])),
        "partial": dict(partial=True),
        "not-offered": dict(enabled=False),
        "outside-packet": {},
    }
    measurements = []
    errors = {}
    # A full history can displace a source and hide which check failed.
    # Isolate every negative control and inspect the received packet first.
    for label, options in tests.items():
        lab = w.setup(binary, helper, root / label, 55 if label == "outside-packet" else 32, 3)
        with t.session.transport(lab.root, LIMITS) as ch:
            await save(lab, ch, label, accepted=False, **options)
            received = w.windows(list(t.events(lab.root / label)))[1]
            pages = sum(full(received, path) for path in t.PATHS[:2])
            check(pages == (1 if label in ("outside-packet", "partial") else 2), "wrong rejection context")
            error = t.note_output(lab.root / label)[-1]["model_content"]
            expected = {"empty": "schema", "mixed": "separate offered", "duplicate": "one positive",
                        "oversize": "1-9 lines", "off-page": "within a single", "unknown": "within a single",
                        "partial": "whole originals", "not-offered": "separate offered",
                        "outside-packet": "whole originals"}
            check(expected[label] in error, "wrong rejection reason " + label + " " + error[:145])
            errors[label] = dict(whole_pages=pages, refusal=expected[label])
            measurements.append(measure(lab, ch))

    lab = w.setup(binary, helper, root / "preserve", 32, 3)
    with t.session.transport(lab.root, LIMITS) as ch:
        await save(lab, ch)
        await save(lab, ch, "invalid", accepted=False, **tests["mixed"])
        refs, _, _ = await recall(lab, ch, "preserved")
        check([v.get("excerpt_lines") for v in refs] == [[4, 6], [5, 8]], "failed replacement changed plan")
        blank = await lab.ask(ch, "clear-plan", [t.READS[0], (w.VIEW, dict(op="view", name=NAME,
                              focus=t.PATHS[:1]))], question=QUESTION, **VIEW)
        check(["context.manage", True] in blank["tools"], "failed to explicitly replace task view")
        await lab.ask(ch, "reset", [], question=RECALL, **VIEW)
        check(not restored_text(lab.latest) and "related_view" not in window_card(lab),
              "old lines resurrected on a plain named view")
        measurements.append(measure(lab, ch))

    lab = w.setup(binary, helper, root / "identity", 32, 3)
    with t.session.transport(lab.root, LIMITS) as ch:
        # Reissuing an identical directive retires its previous input ID.
        # A saved view must never follow text that happens to be the same.
        await save(lab, ch, "temporary")
        await lab.ask(ch, "supersede", [], question=QUESTION + " Investigation step temporary.", **VIEW)
        await lab.ask(ch, "retired", [], question=RECALL, **VIEW)
        check(not window_card(lab) and not restored_text(lab.latest), "retired input retained a view")
        measurements.append(measure(lab, ch))
    total = {k: sum(m[k] for m in measurements) for k in measurements[0]}
    return dict(refused=errors, older_view_preserved=True, replaced=True, retired=True, **total)


async def interrupted(binary, helper, root):
    lab = w.setup(binary, helper, root, 32, 3)
    with t.session.transport(root, LIMITS) as ch:
        # A separate write request gives a deterministic pre-commit
        # interruption point. The driver cancels before approval.
        steps = [t.READS[0], plan(), ("fs_write", {"path": "not-applied.txt", "content": "stop"})]
        row = await lab.run("canceled", steps, session_name="breakpoint", question=QUESTION, channel=ch,
                            additional={0: [t.READS[1]]}, answer="", interrupted=True, **VIEW)
        last = t.note_output(root / "canceled")[-1]
        check(last["ok"] and json.loads(last["model_content"])["state"] == "staged_until_turn_commit"
              and not row["delivered"] and not (lab.project / "not-applied.txt").exists(),
              "did not stop between staging and commit")
        resumed = await lab.run("follow", [], session_name="breakpoint", owner=row["task"],
                                steer=True, question=RECALL, channel=ch, **VIEW)
        check(resumed["delivered"] and not window_card(lab) and not restored_text(lab.latest),
              "cancelled view entered another request")
        checkpoints = list(root.rglob("checkpoint-*.json"))
        check(checkpoints and all(b'"planned":[' not in f.read_bytes() for f in checkpoints),
              "interrupted plan survived in a checkpoint")
        return dict(undelivered=1, cancelled_before_commit=True, restored=False,
                    **measure(lab, ch, cancelled="canceled"))


async def pressure(binary, helper, root, pad):
    lab = w.setup(binary, helper, root, pad, 3)
    source = lab.project / t.PATHS[1]
    source.write_bytes(source.read_bytes() + b'prior = assign\ndef assign(flag):\n'
                       b'    return "cedar" if flag else prior(False)\n')
    a, b = [marked(v, keep_lines=["quoted"]) for v in t.READS[:2]]
    with t.session.transport(root, LIMITS) as ch:
        row = await lab.ask(ch, "tight", [a, w.records(3)[2]], additional={0: [b]}, early_ranges=True,
                            views=True, context_choices=True, effort_guidance="adaptive", question=QUESTION)
        selected = row["surface"][1]["cards"].get("read_selection", {})
        visible = w.windows(list(t.events(root / "tight")))[1]
        pages = sum(full(visible, path) for path in t.PATHS[:2])
        if pages < 2:
            check(not selected.get("possible_gap") and not selected.get("call_name_outside")
                  and selected.get("unconfirmed_or_outside") == 2-pages,
                  "missing pages generated an expansion")
        if selected:
            check(selected["visible_now"] == pages, "compact signal lost actual coverage")
        return dict(whole_pages=pages, compact=bool(selected.get("call_name_outside")),
                    received=bool(selected), **measure(lab, ch))


async def main(args):
    tests = {
        "previous": (11, 620, True),
        "ignore": (11, 620, True),
        "widen": (11, 620, True),
        "normal": (11, None, False),
        "unknown-cache": (19, None, True),
        "zero-cache": (19, 0, True),
        "oversize": (11, None, True),
        "revisit": (11, None, True),
    }
    runs = {}
    for label in reversed(tests) if args.reverse else tests:
        pad, cached, changed = tests[label]
        version = args.base if label == "previous" else args.binary
        arm = "widen" if label in ("zero-cache", "unknown-cache") else label
        runs[label] = await override(version, args.helper, args.output / label, arm, pad=pad,
                                     cached=cached, changed=changed)
    check(runs["previous"]["requests"] == runs["ignore"]["requests"] == runs["widen"]["requests"],
          "changed decision count")
    check(runs["revisit"]["requests"] == runs["oversize"]["requests"] + 1,
          "missing price of the reread")
    for n in [40, 41, 42, 55]:
        runs[f"tight-{n}"] = await pressure(args.binary, args.helper, args.output / ("tight-" + str(n)), n)
    check(runs["tight-55"]["whole_pages"] < 2, "partial delivery control not exercised")
    check(any(v["compact"] and v["whole_pages"] == 2 for k, v in runs.items() if k.startswith("tight-")),
          "no budgeted short warning")
    check(any(not v["received"] and v["whole_pages"] == 2 for k, v in runs.items() if k.startswith("tight-")),
          "no example of prioritizing originals over optional guidance")
    runs["interrupted"] = await interrupted(args.binary, args.helper, args.output / "interrupted")
    runs["cold"] = await cold(args.binary, args.helper, args.output / "cold")
    runs["boundaries"] = await boundaries(args.binary, args.helper, args.output / "boundaries")
    totals = {k: sum(item[k] for item in runs.values()) for k in ("turns", "requests", "bytes")}
    totals["undelivered"] = sum(item.get("undelivered", 0) for item in runs.values())
    write_json(args.output / "HANDOFF.json", dict(binary=digest(args.binary), helper=digest(args.helper),
               base=digest(args.base), reverse=args.reverse, scripted=True, cases=runs, **totals))
    print("Context handoff", totals)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    for key in ("binary", "base", "helper", "output"):
        parser.add_argument("--" + key, type=Path, required=True)
    parser.add_argument("--reverse", action="store_true")
    asyncio.run(main(parser.parse_args()))
