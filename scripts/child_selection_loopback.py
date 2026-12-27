"""Controlled parent decisions and child-selected short citations. No network model."""

import argparse
import asyncio
import json
from pathlib import Path
from copy import deepcopy

from continuation_behavior_trial import check, digest, write_json
from decision_paths_loopback import j, p, t, d
from independent_comparison_loopback import PRIOR, assert_blind, proposed, report, retained


def ask(prior=PRIOR, **overrides):
    args = dict(question="Independently inspect lane, timeout and alert.", paths=t.PATHS[:2],
                review={"intent": "independent"})
    if prior is not None:
        args["parent_answer"] = proposed(prior)
    return "research_request", {**args, **overrides}


def claims():
    return dict(report(), answers={"alert": ["cobalt", [2]], "timeout": [47, [1]]})


def facts(row):
    return dict(decisions=[row["parent"], row["child"]], reviews=row["reviews"], bytes=row["request_bytes"],
                tools=row["tools"], delivered=row["delivered"],
                quotes=[len(k["targets"]) for k in t.cards(row, "research_check")],
                differences=len(t.cards(row, "research_differences")), followups=len(t.cards(row, "research_reconsider")))


async def exercise(binary, root, before):
    lab = j.Lab(binary, root)
    for key, request, options in [
        ("not-enough", ask(), {"cap": {"max_requests": 4}}),
        ("empty", ask(review=dict(intent="independent", targets=[])), {}),
        ("foreign", ask(paths=[t.PATHS[0], t.PATHS[2]]), {}),
        ("skip-visible", ask(gaps_only=True), {}),
        ("hypothesis", ask(review=dict(intent="independent", hypothesis="parent-private")), {}),
        ("missing-collect", ask(None, review=dict(intent="collect")), {}),
        ("old", ask(), {"mode": "adaptive"}),
    ]:
        row = await lab.run(key, [request], child=True, **options)
        check(not row["child"] and row["tools"] == [["research.request", False]], "unintended scope " + key)
    if before:
        r = await lab.run("unavailable", [ask()], child=True)
        check(not r["child"] and r["tools"] == [["research.request", False]], "baseline supports shorthand")
        return {k: facts(v) for k, v in lab.rows.items()}

    for case in ("duplicate", "overlong", "missing", "extra", "unread", "outside", "unknown-key", "bad-json"):
        data = deepcopy(claims())
        data["claims"][0][-1] = "UNBOUND_EXPLANATION"
        if case == "duplicate":
            data["claims"][1] = data["claims"][0]
        elif case == "overlong":
            data["claims"][0][1:3] = [1, 4]
        elif case == "missing":
            data["claims"].pop()
        elif case == "extra":
            data["claims"].append(data["claims"][0])
        elif case == "outside":
            data["claims"][1][0] = t.PATHS[2]
        elif case == "unknown-key":
            data["verdict"] = "right"
        text = json.dumps(data) if case != "bad-json" else "UNBOUND_EXPLANATION"
        r = await lab.run(case, [ask()], child=True, child_reads=d.STEPS[:1],
                          additional={} if case == "unread" else {1: d.STEPS[1:]},
                          child_reply=text, answer="Cannot confirm all citations.")
        assert_blind(lab.packets)
        check("UNBOUND_EXPLANATION" not in json.dumps(lab.packets), "unbound claim escaped")
        notice = t.one(r, "research_check")
        valid_sibling = {"overlong": 1, "missing": 0, "unread": 0}.get(case)
        if valid_sibling is None:
            check(not notice["targets"], "credited ambiguous selection")
        else:
            (target,) = notice["targets"]
            path = t.PATHS[valid_sibling]
            check(target == [path, 4, 5, "read", False, "\n".join(t.FILES[path].splitlines()[3:5])]
                  and notice["findings"] == [None], "missing or mislabeled verified sibling")
        check(notice["selection"] == "unconfirmed" and not notice["report_complete"]
              and not notice["all_targets_cited"] and not notice["all_excerpts"], "credited " + case)
        check(not any(t.cards(r, name) for name in ("research_differences", "research_reconsider",
                                                    "research_comparison")), "unconfirmed comparison")

    for case, prior in [("bare", None), ("tentative", PRIOR), ("reverse", PRIOR),
                        ("no-open", PRIOR), ("single-wrapper", PRIOR)]:
        # Use actual suggestions when present. Do not rely on parent pages.
        siblings = []

        def choose(notes):
            goal = notes["research_goal"]
            calls = goal["batch_arguments"]
            check(goal["select_lines"] and {x["path"] for x in calls} == set(t.PATHS[:2]), "wrong scope")
            siblings.extend((goal["read_tool"], opt) for opt in calls[1:])
            return goal["read_tool"], calls[0]

        packet = claims()
        if case == "no-open":
            packet.pop("open")
        if case == "single-wrapper":
            packet = {"format": packet}
        if case == "reverse":
            packet["claims"].reverse()
            packet["answers"] = {"alert": ["cobalt", [1]], "timeout": [47, [2]]}
        r = await lab.run(case, [ask(prior)], child=True, child_reads=[choose], additional={1: siblings},
                          child_reply=json.dumps(packet), cap={"max_requests": 5},
                          answer=lambda: p.verified_excerpt_answer(lab))
        assert_blind(lab.packets)
        child = [q for q in lab.packets if t.session.child_packet(q)]
        check(not t.session.child_report(child[0]) and t.session.child_report(child[1]), "last report slot lost")
        pages = [json.loads(m["content"]) for m in child[1]["messages"] if m["role"] == "tool"]
        check(len(pages) == 2 and all(v["numbered_lines"] ==
              [[i, s] for i, s in enumerate(t.FILES[v["path"]].splitlines(), 1)] for v in pages),
              "incomplete or altered child lines")
        check(not r["writes"] and not r["approvals"] and not r["direct_reads"] and r["reviews"] == 1
              and r["parent"] == 3 and r["child"] == 2, "extra action")
        card = t.one(r, "research_check")
        check(card["selection"] == "child" and card["report_complete"] == (case != "no-open") and card["all_excerpts"]
              and json.loads(r["answer"]) == t.EXPECTED, "missing observations")
        if case == "no-open":
            check(card["open"] is None and card["open_status"] == "not_reported", "inferred no open issues")
        if prior:
            (change,) = t.one(r, "research_differences")["disagreements"]
            wanted = [1] if case == "reverse" else [2]
            check(change == ["alert", "quartz", "cobalt", wanted] and
                  t.one(r, "research_reconsider")["disagreements"] == [["alert", "matches_child", wanted]],
                  "wrong field binding or missing review")
        else:
            check(not t.cards(r, "research_comparison"), "invented an earlier answer")
    return {k: facts(v) for k, v in lab.rows.items()}


async def restore(exe, root):
    lab = j.Lab(exe, root)
    with t.session.transport(root, dict(t.session.LIMITS, max_requests=24)) as channel:
        common = dict(channel=channel, child=True, session_name="inspection")
        first = await lab.run("start", [ask(dict(PRIOR, private="DO_NOT_FORWARD"))],
                              child_reads=d.STEPS[:1], additional={1: d.STEPS[1:]},
                              child_reply=json.dumps(claims()), answer=lambda: p.verified_excerpt_answer(lab), **common)
        assert_blind(lab.packets)
        retained(root, first["task"])
        again = await lab.run("resume", [], owner=first["task"], answer=lambda: p.verified_excerpt_answer(lab), **common)
        check(not again["child"] and again["child_meter"] == [None]
              and t.one(again, "research_check")["selection"] == "child"
              and not t.cards(again, "research_comparison") and not t.cards(again, "research_reconsider")
              and "DO_NOT_FORWARD" not in json.dumps(lab.packets) and json.loads(again["answer"]) == t.EXPECTED,
              "replayed charge, private answer or comparison")
        f = lab.project / t.PATHS[0]
        f.write_bytes(f.read_bytes().replace(b"quartz", b"plum"))
        changed = await lab.run("changed", t.READS[:1], owner=first["task"], **common)
        check(not changed["child"] and not t.cards(changed, "research_check"), "revived a stale handoff")
    return {k: facts(v) for k, v in lab.rows.items()}


async def invalid_report_call(exe, folder):
    lab=j.Lab(exe,folder)
    roles=[]
    def reply(_driver,n,body):
        req=json.loads(body)
        roles.append(t.session.child_report(req))
        if n==1:
            return p.script_response([ask(max_decisions=2)],n)
        if n==2:
            return p.script_response([("research_read",dict(path=path,start_line=1)) for path in t.PATHS[:2]],n)
        if n==3:
            return p.script_response([("research_read",dict(path=t.PATHS[0],start_line=2))],n)
        return p.script_response([],n,"No independent findings.")
    r=await lab.run("attempt",[],child=True,child_reads=[],delegate=reply,cap=dict(max_requests=6))
    check(roles == [False, False, True, False, False] and r["stops"] == ["invalid_read_batch"]
          and r["child"] == 2 and r["tools"] == [["research.request", True]] and r["delivered"]
          and not t.cards(r, "research_check"), "report-only operation accepted another read")
    return facts(r)


async def main(args):
    args.output.mkdir(parents=True)
    result = {}
    if args.base:
        result["base"] = dict(sha256=digest(args.base), cases=await exercise(args.base, args.output / "base", True))
    result["binary"] = dict(sha256=digest(args.binary),
                            cases=await exercise(args.binary, args.output / "binary", False),
                            restore=await restore(args.binary, args.output / "restore"))
    result["binary"]["cases"]["unoffered-read"] = await invalid_report_call(args.binary, args.output / "denied")
    write_json(args.output / "CONTROL.json", result)
    print("Verified", {k: len(v["cases"]) + len(v.get("restore", {})) for k, v in result.items()})


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", required=True, type=Path)
    parser.add_argument("--base", type=Path)
    parser.add_argument("--output", required=True, type=Path)
    asyncio.run(main(parser.parse_args()))
