"""Blind handoffs with deterministic responders. No provider credentials.

The parent responder derives its final fields from numbered originals and
ignores opinions. A scripted correction checks the evidence path, not the
judgment of a live model. Run selection_transfer_loopback.py separately.
"""

import argparse
import asyncio
import json
from pathlib import Path

from continuation_behavior_trial import check, digest, write_json
from decision_paths_loopback import d, independent, j, mark, p, summary, t

PRIOR = dict(t.EXPECTED, alert="quartz")
WRONG = "The dispatcher always sends alerts to the default lane."
GAP = "The dispatcher path has not been checked."
MISSING = "UNSUPPORTED_OUT_OF_SCOPE_CLAIM"


def proposed(value=PRIOR):
    return json.dumps(value, separators=(",", ":"))


def compare(value=PRIOR):
    return independent(parent_answer=proposed(value))


def assert_blind(packets):
    child = [q for q in packets if t.session.child_packet(q)]
    check(len(child) == 2, "expected an independent read and report")
    for req in child:
        check("parent_answer" not in json.dumps(req), "forwarded candidate field")
        check("research_comparison" not in json.dumps(req), "forwarded parent analysis")
        check(not any(x in json.dumps(req) for x in ["OPERATOR_ONLY", "DO_NOT_FORWARD"]),
              "private marker crossed into the child")


def retained(folder, owner):
    found = []
    for f in t.checkpoint_state(folder).rglob("checkpoint-*.json"):
        raw = f.read_bytes()
        if b'"research_handoff"' not in raw:
            continue
        for task in json.loads(raw.split(b"\n", 1)[1])["tasks"]["tasks"]:
            handoff = task["resume"].get("research_handoff")
            if task["id"] == owner and handoff:
                found.append(handoff)
    check(found and all("parent_answer" not in json.dumps(h) and "DO_NOT_FORWARD" not in json.dumps(h)
                        for h in found), "retained a candidate in the child handoff")


def report(wrong=False, missing=False, outside=False):
    claims = [list(c) for c in d.VALID["claims"]]
    if wrong:
        claims[-1][-1] = WRONG
    if missing:
        claims = claims[:1]
    if outside:
        claims.append([t.PATHS[2], 1, 1, MISSING])
    return {"claims": claims, "open": [GAP] if missing else []}


def comparison(lab, before):
    found = []
    for i, packet in enumerate(lab.packets):
        msgs = packet["messages"]
        for m in msgs:
            if m.get("name") != "research_comparison":
                continue
            check(m["role"] == "user" and "research_read" not in p.names(packet), "wrong boundary")
            check(any(item.get("name") == "research_check" for item in msgs), "comparison without excerpts")
            check(len(m["content"].encode()) < 512, "unbounded comparison")
            calls = [c for msg in msgs for c in msg.get("tool_calls", [])
                     if c["function"]["name"] == "research_request"]
            check(len(calls) == 1 and "parent_answer" in json.loads(calls[0]["function"]["arguments"]),
                  "comparison without its actual visible proposal")
            found.append([i + 1, json.loads(m["content"])["quoted_lines_visible_before"]])
    check(len(found) == 1 and found[0][1] == before, "comparison repeated or wrong visibility")
    return found[0]


async def exercise(binary, root):
    lab = j.Lab(binary, root)
    results = {}

    def fill(notes):
        gap = notes.get("evidence_pace", {}).get("uncovered_targets")
        check(gap == [d.RANGES[1]], "missing target was not isolated")
        return notes["evidence_pace"]["tool"], gap[0]

    async def control(name, prior, draft, expected, partial=False, **overrides):
        call = independent() if draft is None else compare(draft)
        actions = [*prior[:1], call]
        add = {0: prior[1:]} if len(prior) > 1 else {}
        if partial:
            actions.append(fill)
        else:
            add[len(actions)] = d.STEPS[1:]
        row = await lab.run(
            name, actions, child=True, child_reads=d.STEPS[:1], additional=add,
            child_reply=json.dumps(report(missing=partial, **overrides)),
            question=t.FOLLOW + " OPERATOR_ONLY", answer=lambda: p.verified_excerpt_answer(lab),
        )
        mark(row)
        check(not row["writes"] and not row["approvals"], "opinion turned into an effect")
        assert_blind(lab.packets)
        check(not any(MISSING in json.dumps(q) for q in lab.packets), "unbound claim reached a parent")
        check(all(v == {"requests": 2, "input": 2200, "output": 220, "cached_input": None}
                  for v in row["child_meter"]) and row["child_meter"], "lost settled child usage")
        card = t.one(row, "research_check")
        if partial:
            check(card["open"] == [GAP] and not card["all_excerpts"] and not card["report_complete"],
                  "incomplete handoff counted as complete")
            check(row["tools"][-1] == ["fs.read", True], "gap not rechecked")
        if overrides.get("wrong"):
            check(WRONG in card["findings"] and card["all_targets_cited"], "missing contrary opinion")
        if draft is None:
            check(not lab.messages("research_comparison"), "comparison without explicit choice")
        results[name] = {
            **summary(row),
            "comparison": None if draft is None else comparison(lab, expected),
            "tentative": draft, "answer_from_lines": json.loads(row["answer"]),
            "complete_quotes": card["all_excerpts"], "target_citations": card["all_targets_cited"],
            "open_questions": len(card["open"] or []), "parent_reads": row["direct_reads"],
        }

    await control("no-candidate", [], None, None)
    await control("blind", [], PRIOR, [False, False])
    await control("change", t.READS[:1], PRIOR, [True, False])
    await control("keep", t.READS[:2], t.EXPECTED, [True, True], wrong=True)
    await control("wrong-and-new", t.READS[:1], PRIOR, [True, False], wrong=True)
    await control("ignore-unsupported", [], PRIOR, [False, False], outside=True)
    await control("fill-gap", t.READS[:1], PRIOR, [True, None], partial=True)
    await control("disjoint", [("fs_read", {"path": t.PATHS[0], "start_line": 1, "end_line": 2})],
                  PRIOR, [False, False])

    for label, request, mode in [
        ("ordinary", ("research_request", dict(t.RESEARCH[1], parent_answer="unavailable")), "deliberate"),
        ("collect", d.request("collect", parent_answer="unavailable"), "deliberate"),
        ("challenge", d.request("challenge", parent_answer="unavailable"), "deliberate"),
        ("blank", independent(parent_answer=" "), "deliberate"),
        ("multiline", independent(parent_answer="first\nsecond"), "deliberate"),
        ("long", independent(parent_answer="x" * 193), "deliberate"),
        ("old-mode", compare(), "adaptive"),
    ]:
        r = await lab.run(label, [request], child=True, mode=mode)
        check(not r["child"] and not lab.messages("research_comparison")
              and r["tools"] == [["research.request", False]], "unavailable comparison accepted")
        results[label] = summary(r)
    return results


async def restore(binary, root):
    lab = j.Lab(binary, root)
    with t.session.transport(root, dict(t.session.LIMITS, max_requests=32)) as channel:
        common = dict(child=True, session_name="parent", channel=channel)
        answer = lambda: p.verified_excerpt_answer(lab)
        first = await lab.run(
            "ask", [independent(parent_answer="DO_NOT_FORWARD")], child_reads=d.STEPS[:1],
            additional={1: d.STEPS[1:]}, child_reply=json.dumps(report()), answer=answer, **common,
        )
        assert_blind(lab.packets)
        comparison(lab, [False, False])
        retained(root, first["task"])
        mark(first)
        again = await lab.run("again", [], owner=first["task"], answer=answer, **common)
        mark(again)
        check(not again["child"] and again["child_meter"] == [None], "repeated child work on restart")
        check(not lab.messages("research_comparison") and "DO_NOT_FORWARD" not in json.dumps(lab.packets),
              "cold handoff revived a private proposal")
        (lab.project / t.PATHS[0]).write_bytes(t.FILES[t.PATHS[0]].replace("quartz", "jade").encode())
        stale = await lab.run("stale", t.READS[:1], owner=first["task"], **common)
        check(not t.cards(stale, "research_check") and not lab.messages("research_comparison"),
              "restored stale findings")
    return {k: summary(v) for k, v in lab.rows.items()}


async def main(args):
    args.output.mkdir(parents=True)
    cases = {
        "comparison": await exercise(args.binary, args.output / "comparison"),
        "restore": await restore(args.binary, args.output / "restore"),
    }
    write_json(args.output / "CONTROL.json", {"binary": {"sha256": digest(args.binary), "cases": cases}})
    print("Verified", {k: len(v) for k, v in cases.items()})


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, required=True)
    parser.add_argument("--output", type=Path, required=True)
    asyncio.run(main(parser.parse_args()))
