"""Consumed evidence and parent/child decisions in real named sessions. Local responders."""

import argparse
import asyncio
import json
from pathlib import Path

from child_selection_loopback import ask, claims
from context_choices_loopback import seed, evidence
from continuation_behavior_trial import check, digest, write_json
from decision_paths_loopback import j, t, p
from independent_comparison_loopback import assert_blind, retained
from selection_outcomes import summarize
from selection_transfer_loopback import marked


def inspect_pace(packets):
    for i, req in enumerate(packets):
        for msg in req["messages"]:
            if msg.get("name") == "evidence_pace":
                check(msg["role"] == "user" and len(msg["content"].encode()) <= 768, "wrong layer or size")
                yield i, json.loads(msg["content"])


def counts(row):
    return dict(parent=row["parent"], child=row["child"], reviews=row["reviews"],
                writes=row["writes"], bytes=row["request_bytes"], reads=len(row["direct_reads"]),
                tools=sum(s["tool_bytes"] for s in row["surface"]))


async def narrow(binary, root, baseline):
    lab = j.Lab(binary, root, seed)
    a, b, c, side = t.READS
    initial = marked(0, "3-4")
    nearby = ("fs_read", t.RANGES[0])
    sequence = [initial, b, a, nearby, side]
    results = {}
    for label, actions, cap, options in [
        ("focus", sequence, 8, {}),
        ("two", [initial, c], 5, {"additional": {0: [marked(1, "4-5")]}}),
        ("quoted", [initial, b], 5, {"question": t.FOLLOW}),
        ("partial-word", [initial, b], 5, {"question": 'Inspect `HarborRoute` for "time".'}),
        ("two-fields", [initial, b], 5, {"question": t.FOLLOW + ' Check "source" too.'}),
        ("once", sequence + [c], 8, {}),
        ("older-mode", sequence, 8, {"mode": "adaptive"}),
        ("already-present", sequence[:4], 7, {}),
        ("never-whole", [("fs_read", dict(t.RANGES[0], keep_lines=["3-4"])), c], 5, {}),
        ("explicit-path", sequence, 8, {"question": t.FOLLOW + " Inspect harbor/policy.py."}),
        ("hole", [initial, ("fs_read", dict(path=t.PATHS[0], start_line=9, end_line=10))], 5, {}),
        ("unsettled", sequence, 8, {"feedback": False}),
        ("deduplicated", sequence, 7, {}),
    ]:
        if label == "deduplicated":
            path = lab.project / t.PATHS[0]
            path.write_bytes(path.read_bytes().replace(b'lane = "quartz"', b'lane = "longer_region_name"'))
        row = await lab.run(label, actions, cap=dict(max_requests=cap), **options)
        trace = list(t.events(root / label))
        receipts = [e["ack"]["file_body_windows"] for e in trace if e["type"] == "context_consumed"]
        check(len(receipts) == row["parent"] == len(lab.packets)
              and not summarize(trace)["unconsumed_dispatches"], "unconfirmed parent input")
        notices = [(i, data) for i, data in inspect_pace(lab.packets) if "narrowed" in data]
        if label == "deduplicated":
            check(row["range_references"] and len([w for w in receipts[5] if w["path"] == t.PATHS[0]]) == 1,
                  "missing shortened reference control")
        early = label in ("two", "quoted", "partial-word", "two-fields")
        expected = (early or label in ("focus", "once", "deduplicated")) and not baseline
        check(len(notices) == int(expected), "unexpected transition " + label)
        if expected:
            i, event = notices[0]
            check(event["basis"] == "provider" and i == (2 if early else 5), "wrong timing")
            if label in ("quoted", "two", "two-fields"):
                end = 6 if label == "two-fields" else 5
                quoted = "\n".join(t.FILES[t.PATHS[0]].splitlines()[4:end])
                check(event["nearby"] == [dict(path=t.PATHS[0], start_line=5, end_line=end)]
                      and event["tool"] in p.names(lab.packets[i])
                      and event.get("untrusted_source_lines") == [[t.PATHS[0], 5, end, quoted]]
                      and "47" not in json.dumps({k: v for k, v in event.items() if k != "untrusted_source_lines"}),
                      "missing or unbound excerpt")
                check(not any(w["path"] == t.PATHS[0] and w.get("end_line", 0) >= 5 for w in receipts[i]),
                      "a quotation became a new read")
            else:
                check("nearby" not in event, "invented nearby position")
            items = event["narrowed"]
            check(len(items) == (2 if label == "two" else 1), "lost an eligible page")
            for item in items:
                path = item["path"]
                original = next(w for w in receipts[i-1] if w["covers_file"] and w["path"] == path)
                check(original["end_line"] == item["earlier_whole_lines"], "wrong extent")
                pages = [w for w in receipts[i] if w["path"] == path]
                check(pages and all(w["revision"] == original["revision"] and not w["covers_file"] for w in pages)
                      and [min(w["start_line"] for w in pages), max(w["end_line"] for w in pages)] == item["visible"],
                      "unconfirmed line attribution")
        results[label] = dict(counts(row), narrowed=[item["narrowed"] for _, item in notices],
                              nearby=[v["nearby"] for _, v in notices if "nearby" in v],
                              coverage=[evidence(q) for q in lab.packets])
    return results


def indexed():
    data = claims()
    # The actual read calls are in reverse order relative to research_goal.paths.
    for row in data["claims"]:
        row[0] = sorted(t.PATHS[:2]).index(row[0]) + 1
    return data


async def excerpts(binary, root, baseline):
    lab = j.Lab(binary, root)
    results = {}
    for key in ("numbers", "paths", "duplicate", "mixed", "zero", "high", "wrapper", "long", "unread"):
        data = claims() if key == "paths" else indexed()
        if key == "duplicate":
            data["claims"][1][0] = data["claims"][0][0]
        elif key == "mixed":
            data["claims"][0][0] = t.PATHS[0]
        elif key == "zero":
            data["claims"][0][0] = 0
        elif key == "high":
            data["claims"][0][0] = 3
        elif key == "long":
            data["claims"][0][1] = 1
        elif key == "wrapper":
            data = {"format": data}
        valid = key == "paths" or (key in ("numbers", "wrapper") and not baseline)
        if not valid:
            data.get("format", data)["claims"][0][3] = "UNCONFIRMED_CHILD_SENTINEL"
        row = await lab.run(key, [ask(max_decisions=2)], child=True,
                            child_reads=t.CHILD[:1], additional={} if key == "unread" else {1: t.CHILD[1:2]},
                            child_reply=json.dumps(data),
                            answer=(lambda: p.verified_excerpt_answer(lab)) if valid else "Missing report.",
                            cap=dict(max_requests=5))
        assert_blind(lab.packets)
        first, last = [s["cards"]["research_goal"] for s in row["surface"] if "research_goal" in s["cards"]]
        check("file_numbers" not in first and ("file_numbers" in last) == (not baseline and key != "unread")
              and last["paths"] == sorted(t.PATHS[:2]), "file positions available without a final full read")
        if "file_numbers" in last:
            pages = [json.loads(m["content"]) for m in lab.packets[2]["messages"] if m["role"] == "tool"]
            check(last["file_numbers"] == [1, 2] and len(pages) == 2 and all(
                page["max_quote_lines"] == 3 and page["file_number"] == last["paths"].index(page["path"]) + 1
                for page in pages), "child file number is tied to the wrong path")
        card = t.one(row, "research_check")
        check(card["all_targets_cited"] == valid and card["report_complete"] == valid
              and row["child"] == 2 and row["parent"] == 3 and not row["writes"], "wrong report " + key)
        check("UNCONFIRMED_CHILD_SENTINEL" not in json.dumps(lab.packets), "invalid opinion escaped")
        if valid:
            check(json.loads(row["answer"]) == t.EXPECTED
                  and card["targets"][0][:3] == [t.PATHS[0], 4, 5]
                  and card["targets"][1][:3] == [t.PATHS[1], 4, 5]
                  and t.one(row, "research_reconsider")["disagreements"] == [["alert", "matches_child", [2]]],
                  "wrong numbering or field comparison")
        else:
            check(not t.cards(row, "research_comparison"), "unconfirmed proposal reused")
        results[key] = dict(counts(row), checked=len(card["targets"]), cited=card["all_targets_cited"])
    return results


async def reserve(binary, root, baseline):
    lab = j.Lab(binary, root)
    results = {}
    for key in ("refusal", "spare", "unknown", "missing", "wrong", "one", "held", "both"):
        pre = [t.READS[0]] if key == "held" else []
        checked = claims()
        if key == "one":
            checked["claims"].pop()
        elif key == "wrong":
            checked["claims"][1][0] = t.PATHS[2]
        else:
            checked["claims"].clear()
        calls = {
            "one": t.READS[1:2], "both": t.READS[:2], "held": t.READS[1:2],
            "missing": t.READS[:1], "wrong": t.READS[:2],
        }.get(key, [("missing_read", {"path": "guess.py"})])
        can_read = key in {"one", "both", "held", "wrong"}

        def respond(_driver, n, body):
            if n <= len(pre):
                return p.script_response(pre, n)
            i = n - len(pre)
            if i == 1:
                return p.script_response([ask(max_decisions=2)], n)
            if i == 2:
                return p.script_response(t.CHILD, n)
            if i == 3:
                return p.script_response([], n, json.dumps(checked))
            if i == 4:
                return p.script_response(calls, n)
            text = p.verified_excerpt_answer(lab) if can_read else "Independent citations are incomplete."
            return p.script_response([], n, text)

        unknown = key == "unknown"
        extra = key == "spare" or unknown
        row = await lab.run(key, [], child=True, child_reads=[], delegate=respond, feedback=not unknown,
                            cap={"max_requests": 8 if unknown else 5 + len(pre) + int(extra)})
        at = 3 + len(pre)
        notices = [(i, v) for i, v in inspect_pace(lab.packets) if "independent_findings" in v]
        check(len(notices) == (0 if baseline else 1 + int(extra)), "incorrect number of fallback notices")
        want = t.PATHS[1:2] if key in ("held", "one") else t.PATHS[:2]
        for i, v in notices:
            check(i in (at, at + int(extra)) and v["independent_findings"] is False
                  and v["tool"] in p.names(lab.packets[i]) and v["choose"] == [{"path": x} for x in want]
                  and v["basis"] == ("task" if unknown else "provider"), "invented file, coverage or limit")
        check(not any(t.cards(row, m) for m in ("research_comparison", "research_reconsider"))
              and not t.one(row, "research_check")["report_complete"], "invented comparison")
        offered = [len(p.names(q)) for q in lab.packets[at:]]
        check(offered[0] and bool(offered[-1]) == (baseline or unknown)
              and (not extra or offered[1]), "final tool budget or premature suppression " + key)
        check(row["parent"] == 3 + len(pre) + int(extra) and row["child"] == 2
              and row["reviews"] == int(extra) and not row["writes"] and not row["approvals"]
              and row["delivered"], "wrong actions or missing reply")
        events = (json.loads(r) for r in (root / key / "native.jsonl").read_bytes().splitlines())
        (last,) = [e for e in events if e.get("kind") == "goal_result"]
        check(not last["completed"] and last["delivered"], "ordinary reply closed the durable task")
        if can_read:
            check(json.loads(row["answer"]) == t.EXPECTED, "bad current evidence")
        results[key] = dict(counts(row), offered=offered, missing=[v["choose"] for _, v in notices],
                            originals_sufficient=can_read)
    return results


async def restore(exe, root):
    lab = j.Lab(exe, root)
    with t.session.transport(root, dict(t.session.LIMITS, max_requests=24)) as ch:
        options = dict(channel=ch, child=True, session_name="inspection")
        result = await lab.run("start", [ask(max_decisions=2)], child_reads=t.CHILD[:1],
                               additional={1: t.CHILD[1:]}, child_reply=json.dumps(indexed()),
                               answer=lambda: p.verified_excerpt_answer(lab), **options)
        retained(root, result["task"])
        resumed = await lab.run("resume", [], owner=result["task"],
                                answer=lambda: p.verified_excerpt_answer(lab), **options)
        card = t.one(resumed, "research_check")
        check(not resumed["child"] and resumed["child_meter"] == [None] and not t.cards(resumed, "research_comparison")
              and card["selection"] == "child" and card["report_complete"]
              and json.loads(resumed["answer"]) == t.EXPECTED, "restored numbered citations under wrong scope")
        f = lab.project / t.PATHS[0]
        f.write_bytes(f.read_bytes().replace(b"quartz", b"plum"))
        changed = await lab.run("changed", t.READS[:1], owner=result["task"], **options)
        check(not changed["child"] and not t.cards(changed, "research_check"), "stale restore")
    return {key: counts(r) for key, r in lab.rows.items()}


async def report_budget(exe, root):
    def dense(project):
        t.seed(project)
        for name in t.PATHS[:2]:
            f = project / name
            f.write_bytes(f.read_bytes() + b"# demo\n" * 64)

    lab = j.Lab(exe, root, dense)
    calls = [(k, dict(v, line_count=100)) for k, v in t.CHILD]
    results = {}
    # These caps apply to this fixture's local relay with fixed synthetic
    # usage. Check what reached the wire, never infer admission from the cap.
    for key, cap, numeric in [("room", 57500, True), ("paths", 56500, False),
                              ("not-offered", 56500, True), ("reserved", 55500, False)]:
        valid = key in ("room", "paths")
        row = await lab.run(key, [ask(max_decisions=2)], child=True, child_reads=calls[:1],
                            additional={1: calls[1:]}, child_reply=json.dumps(indexed() if numeric else claims()),
                            answer=(lambda: p.verified_excerpt_answer(lab)) if valid else "No complete findings.",
                            cap=dict(max_requests=5, max_input_tokens_total=cap))
        reports = [req for req in lab.packets if t.session.child_report(req)]
        check(len(reports) == int(key != "reserved") and row["child"] == 1 + len(reports)
              and row["parent"] == 3 and row["delivered"], "lost parent slot or overspent " + key)
        if reports:
            (req,) = reports
            pages = [json.loads(m["content"]) for m in req["messages"] if m["role"] == "tool"]
            (goal,) = [json.loads(m["content"]) for m in req["messages"] if m.get("name") == "research_goal"]
            check(len(pages) == 2 and ("file_numbers" in goal) == (key == "room")
                  and all(("file_number" in page) == ("numbered_lines" in page) == (key == "room")
                          for page in pages), "legend and pages priced separately")
        if valid:
            check(t.one(row, "research_check")["report_complete"] and json.loads(row["answer"]) == t.EXPECTED,
                  "ordinary citation failed when number legend omitted")
        else:
            check(not t.cards(row, "research_comparison")
                  and not any(c["targets"] for c in t.cards(row, "research_check")), "unoffered number accepted")
        results[key] = dict(counts(row), cap=cap, numbered=key == "room", cited=valid)
    return results


async def main(args):
    args.output.mkdir(parents=True)
    result = {}
    for label, exe in (("base", args.base), ("binary", args.binary)):
        if not exe:
            continue
        cases = {}
        result[label] = dict(sha256=digest(exe), cases=cases)
        for group in (narrow, excerpts, reserve):
            cases[group.__name__] = await group(exe, args.output / label / group.__name__, label == "base")
        if label == "binary":
            cases["restore"] = await restore(exe, args.output / label / "restore")
            cases["budget"] = await report_budget(exe, args.output / label / "budget")
    write_json(args.output / "CONTROL.json", result)
    print("Verified", {k: sum(map(len, v["cases"].values())) for k, v in result.items()})


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", required=True, type=Path)
    parser.add_argument("--base", type=Path)
    parser.add_argument("--output", required=True, type=Path)
    asyncio.run(main(parser.parse_args()))
