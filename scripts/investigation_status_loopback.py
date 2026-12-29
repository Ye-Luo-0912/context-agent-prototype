"""Parent decision points in real interrupted, resumed and delegated local sessions."""
import argparse
import asyncio
import hashlib
import json
import re
from pathlib import Path

import independent_comparison_loopback as child
import method_scope_loopback as s
from continuation_behavior_trial import check, digest, write_json
from guide_result_loopback import VERIFY, seed_test
from method_scope_loopback import Cycle, LIMITS, p, t

STATUS = "investigation_status"


def states(lab, row):
    sequence = []
    for q, surface in zip(lab.packets, row["surface"], strict=True):
        messages = [m for m in q["messages"] if m.get("name") == STATUS]
        if not messages:
            continue
        item, = messages
        check(not t.session.child_packet(q) and item["role"] == "user"
              and len(item["content"].encode()) <= 640, "bad advisory boundary")
        data = json.loads(item["content"])
        check(data == surface["cards"][STATUS] and "PRIVATE_HINT" not in item["content"]
              and not any(k in data for k in ["task_id", "permission", "completed", "claim", "input"]),
              "unbounded state or authority")
        sequence.append(data)
    return sequence


async def resume(binary, helper, root):
    lab = Cycle(binary, root, helper, s.seed)
    role = {}
    with t.session.transport(root, LIMITS) as ch:
        task = None
        for label in ["first", "unchanged", "changed", "current"]:
            if label == "changed":
                f = lab.project / t.PATHS[0]
                f.write_bytes(f.read_bytes().replace(b"birch", b"cedar"))
            def choose(notes):
                if label != "changed":
                    return t.READS[0]
                hint = notes[STATUS]
                option = hint["if_relevant"]
                check(hint["choice"] == "recheck_version" and hint["changed_without_full_body"] == 1
                      and option["tool"] in p.names(lab.latest)
                      and option["choose"] == [t.READS[0][1]], "hash-only refresh hid a change")
                return option["tool"], option["choose"][0]

            row = await lab.run(label, [choose], additional={0: [t.READS[1]]},
                                channel=ch, session_name="restart", owner=task, committed_replies=True,
                                question=s.prompt("Check the invoice with the active assignment."),
                                answer=lambda: s.from_originals(lab))
            observed = json.loads(row["answer"])
            expected = dict(s.EXPECTED, base="cedar" if label in ("changed", "current") else "birch")
            check(observed == expected and row["delivered"] and not row["approvals"], "stale answer")
            visible = states(lab, row)
            if task:
                check(row["task"] == task and [d["phase"] for d in visible] == ["resume", "recheck"]
                      and visible[0]["prior_reply"] == "committed" and visible[1]["file_reads"]["whole"] == 2
                      and "changed_without_full_body" not in visible[1]
                      and visible[1]["choice"] == "answer_or_check", "stale direction or recheck")
                if label != "changed":
                    check("if_relevant" not in visible[0], "prompted an extra read of unchanged files")
            else:
                check(not visible, "an empty fresh task paid for a status card")
                task = row["task"]
            role[label] = dict(value=observed["base"], phases=[d["phase"] for d in visible],
                               advice=[d["choice"] for d in visible],
                               visible=[d["file_reads"]["whole"] for d in visible])
    return dict(turns=len(lab.rows), changes=role)


async def plans(binary, helper, root):
    lab = Cycle(binary, root, helper, s.seed)
    with t.session.transport(root, LIMITS) as ch:
        common = dict(channel=ch, session_name="reassess", committed_replies=True)
        progress = ("task_manage", dict(base_anchor_revision=0, open_loops=["Confirm the special assignment."],
                                        next_action="Check the override. PRIVATE_HINT"))
        a = await lab.run("plan", [t.READS[0], progress], question=s.prompt("Check in stages."), **common)
        check(a["tools"][-1] == ["task.manage", True], "missing current anchor")
        check(states(lab, a)[-1]["choice"] == "open_work", "draft review lost an open item")
        b = await lab.run("resume", [], owner=a["task"], **common)
        first, = states(lab, b)
        check(first["phase"] == "resume" and first["open_loops"] == 1
              and first["choice"] == "open_work", "plan was treated as proof")
        c = await lab.run("changed", [], owner=a["task"], steer=True,
                          question=s.prompt("Only explain the invoice. Do not investigate assignments."), **common)
        fresh, = states(lab, c)
        check(fresh["choice"] == "reassess_next" and fresh["phase"] == "start"
              and fresh["next_action_needs_review"] and "prior_reply" not in fresh
              and not b["tools"] and not c["tools"] and b["delivered"] and c["delivered"],
              "a stale next action blocked or replaced the current request")
    return dict(turns=3, open_at_review=True, stale_after_steering=True, added_calls=0)


async def budget(binary, helper, root):
    lab = Cycle(binary, root, helper, s.seed)
    with t.session.transport(root, dict(LIMITS, max_requests=4)) as ch:
        common = dict(channel=ch, session_name="last")
        a = await lab.run("prior", [t.READS[0]], question=s.prompt("Locate the invoice basis."), **common)
        check(len(ch[-1].attempts) == 3, "different setup cost")
        b = await lab.run("only-reply", [], owner=a["task"], answer="Only the prior inspection is available.",
                          **common)
        cue, = states(lab, b)
        check(cue["phase"] == "resume" and cue["budget_basis"] == "provider"
              and cue["choice"] == "preserve_reply" and cue["tool_rounds_before_reply_at_most"] == 0
              and "prior_reply" not in cue and "if_relevant" not in cue
              and b["delivered"] and len(ch[-1].attempts) == 4 and not b["tools"], "spent the final request")
    return dict(turns=len(lab.rows), final_calls=1, no_implied_completion=True)


async def failed_check(binary, helper, root):
    lab = Cycle(binary, root, helper, lambda project: seed_test(project, "fail"))
    with t.session.transport(root, LIMITS) as ch:
        common = dict(channel=ch, session_name="failed", registered_unit_check=True)
        initial = await lab.run("test", [t.READS[0], VERIFY], additional={0: [t.READS[1]]},
                                question=t.FOLLOW + " Test the behavior with python.unittest.", **common)
        check(initial["tools"][-1] == ["verify.run", False] and initial["approvals"] == [["verify.run", True]],
              "expected an actual failed approved test")
        repeat = await lab.run("continue", [], owner=initial["task"],
                               answer="The earlier check failed. This response does not verify a fix.", **common)
        cue = states(lab, repeat)[0]
        check(cue["verification_due"] and cue["choice"] == "verify_gap"
              and not repeat["tools"] and not repeat["approvals"] and repeat["delivered"],
              "failure waived or automatically repeated")
    return dict(turns=len(lab.rows), test_runs=1, replayed=0)


def depot(project):
    t.seed(project)
    for name in t.PATHS[:2]:
        f = project / name
        f.write_bytes(f.read_bytes().replace(b"quartz", b"alder").replace(b"cobalt", b"spruce")
                      .replace(b"47", b"52"))


async def handoff(binary, helper, root):
    lab = Cycle(binary, root, helper, depot)
    actual = dict(lane="alder", alert="spruce", timeout=52)
    result = {}
    with t.session.transport(root, LIMITS) as ch:
        for name in ["sound", "misleading", "unresolved", "already-visible"]:
            short = name in ("unresolved", "already-visible")
            both = name != "unresolved"
            actions = [t.READS[0], child.compare(actual)]
            extra = {0: [t.READS[1]]} if both else {}
            if not short:
                extra[2] = child.d.STEPS[1:]
            if not both:
                def fill(notes):
                    hint = notes[STATUS]
                    gap, = notes["evidence_pace"]["uncovered_targets"]
                    check(hint["child_gap"] and hint["uncovered_ranges"] == 1
                          and gap == child.d.RANGES[1], "uncovered target was lost")
                    return notes["evidence_pace"]["tool"], gap
                actions.append(fill)
            row = await lab.run(name, actions, channel=ch, child=True,
                                child_reads=child.d.STEPS[:1], additional=extra, question=t.FOLLOW + " OPERATOR_ONLY",
                                child_reply=json.dumps(child.report(missing=short, wrong=name == "misleading")),
                                answer=lambda: p.verified_excerpt_answer(lab))
            child.assert_blind(lab.packets)
            cues = states(lab, row)
            first = next(v for v in cues if v["phase"] == "handoff")
            check(first["visible_child_excerpts"] == 2-int(short)
                  and (first["child_report"] == "incomplete") == short
                  and (first["choice"] == "child_gap") == short
                  and bool(first.get("uncovered_ranges")) == (not both)
                  and row["child"] == 2 and not row["approvals"]
                  and json.loads(row["answer"]) == actual, "visible opinions became evidence")
            if name == "misleading":
                check(child.WRONG in t.one(row, "research_check")["findings"], "absent contrary opinion")
            result[name] = dict(excerpts=first["visible_child_excerpts"], status=first["child_report"],
                                uncovered=first.get("uncovered_ranges", 0), parent_calls=row["parent"],
                                child_calls=row["child"], parent_reread=not both)
    return dict(turns=len(lab.rows), reviews=result)


def from_verified_resume(packet):
    # The retained file is rendered without tool numbering. Bind the exact
    # bytes and line count to its own version. Never use the old policy from
    # selected history, the draft or the expected answer.
    policy, = [m["content"] for m in packet["messages"] if m["role"] == "tool"
               and (m.get("content") or "").startswith("file=" + json.dumps(t.PATHS[0]))]
    rows = re.findall(r"^ *(\d+) \| (.*)$", policy, re.M)
    check([int(i) for i, _ in rows] == list(range(1, 7)), "incomplete new policy")
    lines = [v for _, v in rows]
    revision = hashlib.sha256(("\n".join(lines)+"\n").encode()).hexdigest()
    check("revision=" + revision in policy.splitlines()[0], "policy reconstruction drift")
    restored, = [m["content"] for m in packet["messages"] if m["role"] == "user"
                 and (m.get("content") or "").startswith("RESTORED TURN BODIES ")
                 and t.PATHS[1] + "@" in m["content"]]
    items = restored.splitlines()
    index, = [i for i, value in enumerate(items) if value.startswith(t.PATHS[1] + "@")]
    scope = json.loads(items[index].split(" ", 1)[1])
    body = items[index+1:index+9]
    check(scope["complete"] and scope["covers_file"] and scope["path"] == t.PATHS[1]
          and scope["start_line"] == 1 and scope["end_line"] == 8
          and hashlib.sha256(("\n".join(body)+"\n").encode()).hexdigest() == scope["revision"],
          "unconfirmed restored dispatch")
    check(body[7].strip() == "return BreakwaterCost.crates * BreakwaterCost.price", "missing formula")
    override = re.fullmatch(r'return "([a-z]+)" if weekend else BreakwaterCost\.base', body[4].strip())
    check(override, "missing branch")
    return json.dumps(dict(base=json.loads(lines[3].split(" = ")[1]), weekend=override[1],
                           total=int(lines[4].split(" = ")[1])*int(lines[5].split(" = ")[1])))


async def interrupted(binary, helper, root):
    lab = Cycle(binary, root, helper, s.seed)
    with t.session.transport(root, LIMITS) as ch:
        common = dict(session_name="breakpoint", channel=ch, committed_replies=True)
        plan = ("task_manage", dict(base_anchor_revision=0, next_action="Check weekend assignment.",
                                    open_loops=["Check the current invoice."]))
        cancelled = await lab.run("paused", [t.READS[0], plan, ("fs_write", dict(
            path="never-written.txt", content="cancel before approval"))], additional={0: [t.READS[1]]},
            question=s.prompt("Check the active dispatch and prepare notes."), answer="", interrupted=True, **common)
        check(not cancelled["delivered"] and not cancelled["approvals"]
              and cancelled["tools"] == [["fs.read", True], ["fs.read", True], ["task.manage", True]],
              "cancellation did not precede approval")
        source = lab.project / t.PATHS[0]
        prior = source.read_bytes()
        source.write_bytes(prior.replace(b"birch", b"cedar"))
        old_hash = hashlib.sha256(prior).hexdigest()

        def choose(notes):
            state = notes[STATUS]
            changed = state["if_relevant"]
            check("prior_reply" not in state and state["phase"] == "resume" and state["open_loops"] == 1
                  and state["changed_without_full_body"] == 1 and changed["choose"] == [t.READS[0][1]],
                  "wrong interruption identity or choice")
            return changed["tool"], changed["choose"][0]

        current = await lab.run("recovered", [choose], owner=cancelled["task"],
                                answer=lambda: from_verified_resume(lab.latest), **common)
        cues = states(lab, current)
        check([c["phase"] for c in cues] == ["resume", "recheck", "review"]
              and cues[0]["file_reads"]["whole"] == 1 and cues[-1]["file_reads"]["whole"] == 2
              and current["task"] == cancelled["task"] and current["delivered"]
              and not current["approvals"] and current["tools"] == [["fs.read", True]]
              and not (lab.project / "never-written.txt").exists()
              and json.loads(current["answer"]) == dict(s.EXPECTED, base="cedar"), "incomplete recovery")
        users = [m.get("content") or "" for m in lab.packets[0]["messages"] if m["role"] == "user"]
        old, = [v for v in users if v.startswith("SELECTED WORKING CONTEXT") and 'base = "birch"' in v]
        ref = re.search(r"context_id=(\S+) \| path="+re.escape(t.PATHS[0]+"@"+old_hash), old)
        check(ref and any(v.startswith("WORKING SET STATE") and any(
            "context_id="+ref[1]+" " in x and "workspace_identity=older_version" in x
            and "reread_before_current_use=true" in x for x in v.splitlines()) for v in users),
            "earlier observation lacked its dynamic version warning")
    return dict(turns=len(lab.rows), cancelled=1, writes=0, new_reads=1,
                exact_restored=1, verified_fields=3, old_marked=True)


TESTS = [resume, plans, budget, failed_check, handoff, interrupted]


async def main(args):
    args.output.mkdir(parents=True)
    cases = {}
    for exercise in TESTS:
        label = exercise.__name__.replace("_", "-")
        cases[label] = await exercise(args.binary, args.helper, args.output / label)
    summary = s.account(args.output, cases)
    summary.update(binary=digest(args.binary), helper=digest(args.helper))
    write_json(args.output / "CONTROL.json", summary)
    print("Checked", summary["turns"], "native turns with", summary["requests"], "scripted requests")


if __name__ == "__main__":
    cli = argparse.ArgumentParser(description=__doc__)
    for key in ("binary", "helper", "output"):
        cli.add_argument("--" + key, type=Path, required=True)
    asyncio.run(main(cli.parse_args()))
