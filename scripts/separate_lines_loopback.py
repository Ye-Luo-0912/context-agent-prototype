"""Bounded, disjoint lines from real native fs.read results in local sessions.

Choices and provider cache counters are scripted. Only the last received
request may supply answer values. No supplier calls or inferred savings.
"""
import argparse
import asyncio
import json
import re
from pathlib import Path

import working_windows_loopback as w
from context_handoff_loopback import measure
from continuation_behavior_trial import check, digest, write_json
from method_scope_loopback import EXPECTED, LIMITS, t
from reading_plan_loopback import QUESTION, full, marked

OPTS = dict(early_ranges=True, views=True, context_choices=True, effort_guidance="adaptive")
CALLER = t.PATHS[1]
TAG = "UNTRUSTED_LINE_316"
GOLD = dict(EXPECTED, weekend="cedar")


def setup(binary, helper, root, *, pad=9, gap=65, tagged=True):
    lab = w.setup(binary, helper, root, pad, 5)
    source = lab.project / CALLER
    marker = f"# {TAG}\n".encode() if tagged else b""
    data = (source.read_bytes() + b"# gap\n" * gap + marker
            + b'prior = assign\ndef assign(flag):\n    return "cedar" if flag else prior(False)\n')
    source.write_bytes(data)
    return lab, len(data.splitlines())


def additions(packet):
    return [m["content"] for m in packet["messages"] if m.get("name") == "read_excerpt"]


def derive(packet):
    values = w.observed(packet)
    raw = "\n".join([w.original_text(packet)] + additions(packet))
    override = re.search(r'def assign\(flag\):\s+\d+ \| +return "([a-z]+)" if flag else prior', raw)
    if override:
        values["weekend"] = override[1]
    return json.dumps(values)


def windows(lab, label="trial"):
    shown = w.windows(list(t.events(lab.root / label)))
    check(len(shown) == len(lab.packets), "missing acknowledgment")
    for frame in lab.packets:
        check(not any(TAG in str(q.get("content")) for q in frame["messages"] if q["role"] == "system"),
              "file text promoted to instruction")
        for msg in frame["messages"]:
            if msg.get("name") == "read_excerpt":
                check(msg["role"] == "user" and len(msg["content"].encode()) <= 4096,
                      "wrong role or budget")
    return shown


def quoted():
    return [marked(c, keep_lines=["quoted"]) for c in t.READS[:2]]


async def compare(binary, helper, root, arm="separate", gap=65, cached=720, exact=False):
    lab, end = setup(binary, helper, root, gap=gap, pad=11 if exact else 9, tagged=not exact)
    if exact:
        check(end == 87, "the original oversized task changed")
    first, second = quoted()
    plan = {}

    def choose(notes):
        raw = w.original_text(lab.latest)
        check('return "juniper" if weekend' in raw and 'return "cedar" if flag' in raw, "missing original pages")
        cue = notes["read_selection"]["possible_gap"]
        plan.update(cue)
        current = w.records(3)[2]
        if arm == "previous":
            check("separate" not in cue, "unexpected baseline")
            return current
        item = cue["separate"]
        check(item["keep_lines"] == ["also", f"{CALLER}:{end-3}-{end}"]
              and 0 < item["total_excerpt_bytes"] <= 4096, "wrong separate interval")
        if cached is not None:
            check(cue["previous_parent_input"] == dict(total=1100, cached=cached), "wrong cache evidence")
        else:
            check("previous_parent_input" not in cue, "missing usage became a cache estimate")
        if arm == "wide":
            check(cue["excerpt_bytes"][1] > item["total_excerpt_bytes"], "no comparison")
            return marked(current, **cue["on_next_read"])
        if arm in ("ignore", "reread"):
            return current
        return marked(current, keep_lines=item["keep_lines"])

    with t.session.transport(root, LIMITS, cached_input=cached) as ch:
        steps = [first, choose]
        if arm == "reread":
            steps.append(("fs_read", dict(path=CALLER, start_line=end-(2 if exact else 3), end_line=end)))
        row = await lab.ask(ch, "trial", steps, additional={0: [second]}, question=QUESTION,
                            answer=lambda: derive(lab.latest), **OPTS)
        shown = windows(lab)
        check(all(full(shown[1], path) for path in t.PATHS[:2]) and full(shown[2], w.journal(2)),
              "displaced current evidence")
        result = json.loads(row["answer"])
        score = sum(result.get(k) == v for k, v in GOLD.items())
        check(score == 3-int(arm in ("previous", "ignore")), f"wrong final score {score}")
        if arm == "separate":
            claimed = row["surface"][2]["cards"]["read_selection"]
            check(claimed["separate_visible"] and claimed["separate_window"]["end_line"] == end,
                  "missing acknowledgment for separate lines")
            for packet, frame in zip(lab.packets[2:], shown[2:], strict=True):
                body, = additions(packet)
                excerpt = [v for v in frame if v["path"] == CALLER]
                check(all(v["complete"] and not v["covers_file"] and v["revision"] == digest(lab.project / CALLER)
                          for v in excerpt) and sorted((v["start_line"], v["end_line"]) for v in excerpt)
                      == [(1, 10), (end-3, end)], "credited the gap or lost a selected interval")
                check((exact or ("# gap" not in body and TAG in body)) and f"excerpt={end-3}-{end}" in body,
                      "supplement includes skipped lines or lacks identity")
                originals = (lab.project / CALLER).read_text().splitlines()
                check([(int(n), line) for n, line in re.findall(r"^ *(\d+) \| (.*)$", body, re.M)]
                      == [(n, originals[n-1]) for n in range(end-3, end+1)], "altered original bytes")
        else:
            check(not any(additions(q) for q in lab.packets), "implicit supplemental selection")
        return dict(score=score, plan=plan, source_sha256=digest(lab.project / CALLER),
                    end_line=end, **measure(lab, ch))


async def invalid(binary, helper, root, kind="adjacent"):
    pad = 55 if kind == "outside" else 9
    lab, end = setup(binary, helper, root, pad=pad)
    if kind == "bytes":
        source = lab.project / CALLER
        data = source.read_bytes().replace(TAG.encode(), b"q"*3380)
        source.write_bytes(data)
    if kind == "budget":
        # Primary is 54 lines on this page and ten on the other page.
        first = lab.project / t.PATHS[0]
        before = first.read_bytes()
        first.write_bytes(before + b"# gap\n"*(53-len(before.splitlines())) + b"# base\n")
    a, b = quoted()
    journal = w.records(5)[2:]
    item = f"{CALLER}:{end-3}-{end}"
    arguments = {
        "adjacent": f"{CALLER}:11-12",
        "overlap": f"{CALLER}:8-15",
        "outside-file": f"{CALLER}:{end+1}-{end+2}",
        "unknown": w.journal(2)+":1-3",
        "wide": f"{CALLER}:{end-9}-{end}",
    }
    request = marked(journal[0], keep_lines=["also", arguments.get(kind, item)])
    extra = {0: [b]}
    steps = [a, request]
    action_at = 2
    if kind == "different-selection":
        steps[0] = marked(t.READS[0], keep_lines=["1-6"])
        extra[0] = [marked(t.READS[1], keep_lines=["1-10"])]
    elif kind == "late":
        steps.insert(1, journal[2])
        action_at = 3
    elif kind == "siblings":
        extra[1] = [journal[1]]
    elif kind == "same-source":
        steps[1] = marked(t.READS[1], keep_lines=["also", item])
    with t.session.transport(root, LIMITS) as ch:
        await lab.ask(ch, "trial", steps, additional=extra, question=QUESTION, **OPTS)
        frames = windows(lab)
        events = t.note_output(root / "trial")
        initial = events[1]["metadata"]["keep_lines_status"]
        check(initial["applied"] and ("selection" in initial) == (kind != "different-selection"), "no prior view")
        seen = sum(full(frames[1], path) for path in t.PATHS[:2])
        check(seen == (1 if kind == "outside" else 2), "wrong initial coverage " + kind)
        marker = events[action_at]["metadata"]["keep_lines_status"]
        check(not marker["applied"] and marker["view_unchanged"] and events[action_at]["ok"]
              and "read_view" not in events[action_at]["metadata"]
              and all(not additions(q) for q in lab.packets), "invalid request changed view")
        boundary = ("exceeds 64 lines" if kind == "budget" else "exceeds 4096 bytes" if kind == "bytes"
                    else "1-9 separate" if kind in arguments
                    else "immediately after")
        check(boundary in marker["reason"], "wrong rejection " + str(marker))
        return dict(unchanged=True, whole_pages=seen, reason=boundary, **measure(lab, ch))


async def clearing(binary, helper, root):
    lab, end = setup(binary, helper, root)
    a, b = quoted()
    active = marked(w.records(4)[2], keep_lines=["also", f"{CALLER}:{end-3}-{end}"])
    with t.session.transport(root, LIMITS) as ch:
        await lab.ask(ch, "trial", [a, active, w.view(ranges=[]), w.records(4)[3]], additional={0: [b]},
                      question=QUESTION, **OPTS)
        frames = windows(lab)
        check(len(additions(lab.packets[2])) == 1 and not any(additions(q) for q in lab.packets[3:]),
              "extra interval survived reset")
        check(full(frames[3], CALLER), "clearing lost original evidence")
        return dict(reset=True, **measure(lab, ch))


async def stale(binary, helper, root):
    lab, end = setup(binary, helper, root)
    a, b = quoted()
    f = lab.project / CALLER
    old = f.read_bytes()

    def change(_):
        f.write_bytes(old.replace(b"cedar", b"coral"))
        return marked(w.records(4)[2], keep_lines=["also", f"{CALLER}:{end-3}-{end}"])

    def refresh(_):
        check(not additions(lab.latest) and 'return "cedar"' not in w.original_text(lab.latest),
              "a changed revision was replayed")
        return t.READS[1]

    def restore(_):
        check(not additions(lab.latest) and 'return "coral"' in w.original_text(lab.latest),
              "a fresh read was shortened by an earlier view")
        f.write_bytes(old)
        return t.READS[1]

    with t.session.transport(root, LIMITS) as ch:
        try:
            await lab.ask(ch, "trial", [a, change, refresh, restore], additional={0: [b]}, question=QUESTION,
                          answer="The implementation changed twice.", **OPTS)
            seen = windows(lab)
            check(not any(v["path"] == CALLER for v in seen[2]) and full(seen[3], CALLER)
                  and full(seen[4], CALLER), "stale evidence credited or a new read omitted")
        finally:
            f.write_bytes(old)
        return dict(stale_suppressed=True, **measure(lab, ch))


async def pressure(binary, helper, root, padding):
    lab, end = setup(binary, helper, root)
    page = lab.project / w.journal(2)
    page.write_bytes(page.read_bytes() + (b"# " + b"d"*69 + b"\n")*padding)
    a, b = quoted()
    extra = marked(w.records(4)[2], keep_lines=["also", f"{CALLER}:{end-3}-{end}"])
    with t.session.transport(root, LIMITS) as ch:
        row = await lab.ask(ch, "trial", [a, extra], additional={0:[b]}, question=QUESTION, **OPTS)
        seen = windows(lab)[2]
        marker = t.note_output(root / "trial")[2]["metadata"]["keep_lines_status"]
        check(marker["applied"], "rejected before packing")
        claim = row["surface"][2]["cards"].get("read_selection")
        complete = full(seen, w.journal(2))
        original = sum(w.covered(seen, dict(path=k, lines=[1, hi])) for k, hi in zip(t.PATHS[:2], [6, 10]))
        shown = bool(additions(lab.packets[2]))
        check(shown == w.covered(seen, dict(path=CALLER, lines=[end-3, end])), "unpriced coverage")
        check(not shown and (original < 2 or not complete), "partial first packet acquired extra credit")
        if claim:
            check(not claim["separate_visible"] and bool(claim.get("new_read_outside")) != complete,
                  "wrong restoration signal")
        return dict(latest_visible=complete, primary_pages=original, supplemental=shown,
                    omission_reported=bool(claim), **measure(lab, ch))


async def main(args):
    config = {
        "original-ignore": ("ignore", 65, None, True),
        "original-reread": ("reread", 65, None, True),
        "original-separate": ("separate", 65, None, True),
        "previous": ("previous", 65, 720),
        "ignore": ("ignore", 65, 720),
        "separate": ("separate", 65, 720),
        "reread": ("reread", 65, 720),
        "contiguous": ("wide", 4, 720),
        "short": ("separate", 4, 720),
        "unknown": ("separate", 65, None),
        "zero": ("separate", 65, 0),
    }
    out = args.output
    cases = {}
    for label in reversed(config) if args.reverse else config:
        version = args.base if label == "previous" else args.binary
        cases[label] = await compare(version, args.helper, out / label, *config[label])
    check(len({cases[k]["source_sha256"] for k in config if k.startswith("original-")}) == 1,
          "different source files across original controls")
    for key in ("ignore", "previous", "short", "contiguous"):
        check(cases[key]["requests"] == cases["separate"]["requests"], "unmatched work")
    check(cases["reread"]["requests"] == cases["separate"]["requests"] + 1, "reread not priced")
    for kind in ("adjacent", "overlap", "wide", "budget", "bytes", "outside-file", "unknown",
                 "siblings", "same-source", "late", "different-selection", "outside"):
        label = "refuse-" + kind
        cases[label] = await invalid(args.binary, args.helper, out / label, kind)
    cases["clear"] = await clearing(args.binary, args.helper, out / "clear")
    cases["stale"] = await stale(args.binary, args.helper, out / "stale")
    for pad in (60, 74, 91):
        label = "pressure-" + str(pad)
        cases[label] = await pressure(args.binary, args.helper, out / label, pad)
    check(cases["pressure-60"]["latest_visible"] and not cases["pressure-91"]["latest_visible"]
          and cases["pressure-91"]["omission_reported"], "missing negative control")
    totals = {key: sum(x[key] for x in cases.values()) for key in ("turns", "requests", "bytes")}
    write_json(out / "SPANS.json", dict(binary=digest(args.binary), base=digest(args.base),
               helper=digest(args.helper), scripted=True, reverse=args.reverse, cases=cases, **totals))
    print("Scoped excerpts", totals)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    for key in ("binary", "base", "helper", "output"):
        parser.add_argument("--" + key, type=Path, required=True)
    parser.add_argument("--reverse", action="store_true")
    asyncio.run(main(parser.parse_args()))
