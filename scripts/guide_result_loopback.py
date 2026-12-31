"""Exercise outcome-based memory through named sessions and real local receipts.

All model decisions and operator inputs are scripted. Only the Python test
processes are real verification executions. Nothing is sent to a provider.
"""

import argparse
import asyncio
import json
from pathlib import Path

from continuation_behavior_trial import check, digest, write_json
from decision_paths_loopback import d, independent, j, p, t
from guide_stewardship_loopback import LIST, LIMITS, card, check_change, command, focus, publish, released
from independent_comparison_loopback import assert_blind, report as opinion
from product_trial import clean_env


FIRST = dict(t.RANGES[0], end_line=4)
EXTRA = dict(t.RANGES[0], start_line=5)
SECOND = ("fs_read", t.RANGES[1])
VERIFY = ("verify_run", {"recipe_id": "python.unittest"})


def read_turn(folder):
    return json.loads((folder / "review.json").read_bytes())["latest_turn"]["turn_id"]


def query(row):
    return dict(op="guide_results", task_id=row["task"])


def report(row, revision, result):
    return dict(op="report_guide_result", task_id=row["task"], turn_id=row["turn"],
                expected_revision=revision, result=result)


def latest(folder, action):
    snapshots = [json.loads(f.read_bytes().split(b"\n", 1)[1])
                 for f in t.checkpoint_state(folder).glob("*/cycle/checkpoints/checkpoint-*.json")]
    tasks = max(snapshots, key=lambda x: x["snapshot_sequence"])["tasks"]["tasks"]
    (task,) = [t for t in tasks if t["id"] == action["task_id"]]
    notes = task["resume"]["task_notes"]
    (sample,) = [r for kind in ("guide_outcomes", "guide_reviews") for r in notes.get(kind, [])
                 if r["turn"] == action["turn_id"]]
    return sample


async def operator(lab, ch, actions, accepted):
    """Use the normal idle control lane in a freshly restored process."""
    ledger = lab.root / "attempts.jsonl"
    before = digest(ledger)
    child = await asyncio.create_subprocess_exec(
        str(lab.binary), f"--settings={lab.profile}", "--session=cycle", "--jsonl",
        cwd=lab.project, env={**clean_env(), "OPENAI_API_KEY": ch[-1].token},
        stdin=asyncio.subprocess.PIPE, stdout=asyncio.subprocess.PIPE, stderr=asyncio.subprocess.PIPE,
        limit=4 * 1024 * 1024,
    )
    events = []

    async def receive(kind):
        while line := await child.stdout.readline():
            record = json.loads(line)
            if record["kind"] == "event":
                events.append(record["event"]["event"])
            if record["kind"] == kind:
                return record
        raise RuntimeError("operator session closed before " + kind)

    values, written = [], []
    try:
        ready = await asyncio.wait_for(receive("session_ready"), 30)
        check(ready["resumed_from_checkpoint"], "missing named checkpoint")
        for i, (action, ok) in enumerate(zip(actions, accepted, strict=True)):
            payload = dict(id=f"control-{i}", command=action)
            child.stdin.write((json.dumps(payload) + "\n").encode())
            await child.stdin.drain()
            reply = await asyncio.wait_for(receive("reply"), 45)
            check(reply["id"] == payload["id"] and reply["ok"] == ok, f"wrong operator result at {i}")
            value = reply.get("value")
            values.append(value)
            if action["op"] == "report_guide_result" and ok:
                # Event forwarding is asynchronous. Inspect the durable bytes at the
                # reply boundary, then correlate the event stream after it drains.
                revision = action["expected_revision"] + 1
                event = dict(type="guide_reply_reported", feedback_revision=revision,
                             **{key: action[key] for key in ("result", "task_id", "turn_id")})
                feedback = dict(revision=revision, result=action["result"])
                if action.get("reason") is not None:
                    event["reason"] = feedback["reason"] = action["reason"]
                written.append(event)
                check(all(value[k] == v for k, v in event.items() if k != "type")
                      and value["persistence"] == "checkpoint" and not value["task_completed"]
                      and not value["publication_changed"]
                      and latest(lab.root, action)["feedback"] == feedback,
                      "unsettled report")
        child.stdin.close()
        end = await asyncio.wait_for(receive("session_end"), 45)
        check(end["checkpoint_ok"] and end["shutdown_ok"], "operator session did not settle")
        check(await asyncio.wait_for(child.wait(), 30) == 0, "control process failed")
    finally:
        if child.returncode is None:
            child.kill()
            await child.wait()
    check([e for e in events if e["type"] == "guide_reply_reported"] == written
          and sum(e["type"] == "checkpoint_durable" for e in events) >= len(written),
          "operator outcomes disagreed with durable events")
    check(before == digest(ledger) and not any(e["type"] in (
        "tool_finished", "task_completed", "task_note_recorded", "approval_requested"
    ) for e in events), "report triggered work or authorization")
    return values


class Cycle(j.Lab):
    def __init__(self, exe, folder, helper, seed=t.seed):
        super().__init__(exe, folder, seed)
        self.owner = None
        self.tasks = 1
        self.binary_helper = helper

    async def switch(self, ch):
        self.owner = await focus(self.binary_helper, self.profile, self.project, self.owner, {},
                                 ch[-1].token, task_count=self.tasks)
        self.tasks += 1

    async def ask(self, ch, label, steps, *, extra="", question=None, **opts):
        expected = self.owner
        note_writes = opts.pop("note_writes", 0)
        row = await self.run(label, steps, owner=expected, steer=bool(expected), channel=ch,
                             question=question or (t.FOLLOW + " " + extra), session_name="cycle",
                             local_decision_limit=48, **opts)
        self.owner = row["task"]
        self.profile = self.root / label / "profile.json"
        row["turn"] = read_turn(self.root / label)
        check(not expected or expected == self.owner, "wrong task restored")
        check(row["writes"] == note_writes and all(a[0] != "project.memory" for a in row["approvals"]),
              "unexpected note or publication")
        for req in self.packets:
            hint = card(req, "project_memory_lead")
            if hint:
                check(len(t.session.encode(hint)) <= 768, "oversized route advice")
                check(all(name in p.names(req) for name in (hint.get("lookup_tool"), hint.get("search_tool"))
                          if name is not None), "missing original navigation option")
            for item in req.get("tools", []):
                check("report_guide_result" not in json.dumps(item), "the model can grade itself")
        return row

    def sample(self, row):
        (sample,) = [r for r in p.checkpoint_rows(self.root, row["task"]) if r["turn"] == row["turn"]]
        check(len(sample["inputs"]) == 64, "unbound inputs")
        return sample


def combine(notes):
    alternative = notes["guide_alternative"]
    check(alternative["read"] == t.RANGES[0] and alternative["matching_tasks"] == 2
          and alternative["separate_followups"] == 2, "combined range lacked independent support")
    return alternative["tool"], alternative["read"]


def correction(notes):
    assessment = notes["guide_review"]["assessment"]
    check(assessment["review_reason"] == "reported_correction" and assessment["all_visible"],
          "no way to reassess a reported problem")
    return assessment["tool"], dict(op="assess_guide", candidate=assessment["candidate"], verdict="defer")


def change_route(notes):
    hint = notes["project_memory_lead"]["reported_results"]
    check(hint["strategy"] == "recheck_guide" and hint["guide_tasks"] == [0, 1],
          "operator correction did not reach another task")
    return "fs_read", t.RANGES[0]


async def adaptation(exe, helper, folder):
    lab = Cycle(exe, folder, helper)
    with t.session.transport(folder, LIMITS) as ch:
        await publish(lab, ch)
        for i, label in enumerate(["first", "second"]):
            row = await lab.ask(ch, label, [p.lookup, ("fs_read", FIRST), ("fs_read", EXTRA)],
                                additional={1: [SECOND]}, derive=True,
                                extra=["Confirm the policy default.", "Check the dispatch path."][i])
            sample = lab.sample(row)
            check(sample["followup"] == dict(index=0, before=0, after=1, prompted=False)
                  and "feedback" not in sample and "extension" not in sample and sample["batches"] == 3
                  and not t.cards(row, "guide_alternative"), "wrong follow-up observation")
            await lab.switch(ch)

        # Deliberately script a bad answer even though both sources reached the model.
        bad = await lab.ask(ch, "combined", [p.lookup, combine], additional={1: [SECOND]},
                            extra="Check the present timeout.", answer=json.dumps(dict(t.EXPECTED, timeout=5)))
        used = lab.sample(bad)
        check(json.loads(bad["answer"]) != t.EXPECTED and used["batches"] == 2
              and used["suggestion"]["choice"] == "suggested" and used["extension"]["prompted"]
              and "feedback" not in used, "using the cheaper read silently graded a reply")
        await lab.switch(ch)
        rate = report(bad, 0, "needs_correction")
        values = await operator(lab, ch, [
            query(bad), dict(rate, task_id=row["task"]), dict(rate, turn_id=row["turn"]),
            report(bad, 0, "withdrawn"), rate, rate, report(bad, 1, "needs_correction"),
        ], [True, False, False, False, True, False, False])
        (raw,) = values[0]["replies"]
        check(raw["feedback_revision"] == 0 and raw["result"] is None and raw["used_guide"]
              and not raw["read_followup"] and raw["check_passed"] is None, "unexpected initial grade")
        (cold,) = await operator(lab, ch, [query(bad)], [True])
        check(cold["replies"] == [dict(raw, result="needs_correction", feedback_revision=1)],
              "lost report on a suspended task")

        fixed = await lab.ask(ch, "direct", [change_route], additional={0: [SECOND]}, derive=True,
                              extra="Find both current lane names.")
        actual = lab.sample(fixed)
        check(actual["strategy"] == "recheck_guide" and actual["route"] == "direct"
              and actual["inputs"] == used["inputs"] and actual["batches"] == 1
              and "feedback" not in actual, "shown strategy was mistaken for a change in quality")
        await operator(lab, ch, [report(fixed, 0, "worked")], [True])
        await lab.switch(ch)
        review = await lab.ask(ch, "review", [p.lookup, ("fs_read", t.RANGES[0]), correction],
                               additional={1: [SECOND]}, derive=True, extra="Revisit both paths.")
        results = p.lead(review)["reported_results"]
        check(results["reported_after_following"] == [1, 0] and results["direct_tasks"] == [1, 0]
              and results["guide_tasks"] == [0, 1] and not t.cards(review, "guide_alternative")
              and any(e["type"] == "guide_assessed" and e["verdict"] == "defer"
                      for e in t.events(folder / "review")), "report did not reach optional management")
        deferred = await lab.ask(ch, "deferred", [], extra="Check your preference.")
        check(p.lead(deferred).get("task_preference") == "defer" and "reported_results" not in p.lead(deferred),
              "overrode a local decision")
        await operator(lab, ch, [report(bad, 1, "withdrawn"), report(bad, 1, "worked")], [True, False])
        await lab.switch(ch)
        again = await lab.ask(ch, "withdrawn", [p.lookup, combine], additional={1: [SECOND]},
                              extra="Recheck after review.", derive=True)
        check(not p.lead(again).get("reported_results") and lab.sample(again)["batches"] == 2,
              "withdrawing a report lost the original independent evidence")
        await lab.switch(ch)

        def revise(notes):
            proposal = notes["lesson_candidate"]
            plan = proposal["proposal"]["plan"]
            check(proposal["source"] == "observed_extension" and plan == dict(kind="guide", ranges=t.RANGES),
                  "later reads did not reach the editable proposal")
            edited = [dict(plan["ranges"][0], start_line=2), t.RANGES[1]]
            return proposal["retain_tool"], dict(proposal["retain"], plan=dict(kind="guide", ranges=edited))

        edited = await lab.ask(ch, "revise", [p.lookup, t.READS[0], revise], additional={1: [t.READS[1]]},
                               extra="Check both originals for a private revision.", note_writes=1)
        saved = t.local_note(folder / "revise")
        check(saved["task_id"] == edited["task"] and saved["basis"]["plan"]["ranges"][0]["start_line"] == 2
              and all(e["turn_id"] == edited["turn"] and e["observed_body"]["covers_file"]
                      for e in saved["evidence"]), "missing local source evidence")
        intact = await lab.run("intact", [p.lookup], channel=ch)
        check(t.one(intact, "source_guide")["not_in_request"][0] == FIRST, "shared pointer edited before approval")
        await released(lab, edited["task"], ch, saved)
    return dict(count=len(lab.rows), batches=[3, 3, 2, 1], corrected=True, published_and_reread=True,
                reports_after_following=results["reported_after_following"], review="defer", withdrawn=True)


async def isolation(exe, helper, folder):
    """The parent can see feedback without priming an independent reader."""
    lab = Cycle(exe, folder, helper)
    with t.session.transport(folder, LIMITS) as ch:
        await publish(lab, ch)
        previous = await lab.ask(ch, "previous", [p.lookup, ("fs_read", FIRST), ("fs_read", EXTRA)],
                                 additional={1: [SECOND]}, child=True, extra="PRIVATE_PREVIOUS_ONLY",
                                 answer=json.dumps(dict(t.EXPECTED, timeout=5)))
        await operator(lab, ch, [report(previous, 0, "needs_correction")], [True])
        await lab.switch(ch)
        row = await lab.ask(ch, "review", [independent()], child=True, child_reads=d.STEPS[:1],
                            additional={1: d.STEPS[1:]}, child_reply=json.dumps(opinion()),
                            extra="OPERATOR_ONLY", answer=lambda: p.verified_excerpt_answer(lab))
        hint = p.lead(row)
        check(hint["reported_results"]["strategy"] == "recheck_guide", "parent did not receive correction")
        assert_blind(lab.packets)
        forbidden = ["PRIVATE_PREVIOUS_ONLY", "reported_results", "guide_learning", "prior_check",
                     "recheck_guide", "needs_correction", hint["lookup"]["query"], previous["turn"], previous["task"]]
        children = [q for q in lab.packets if t.session.child_packet(q)]
        for packet in children:
            check(not any(marker in json.dumps(packet) for marker in forbidden), "private history reached child")
        check(json.loads(row["answer"]) == t.EXPECTED and not row["approvals"] and not row["writes"],
              "parent did not use the returned excerpts")
        check(row["child_meter"] and all(m["requests"] == len(children) for m in row["child_meter"]),
              "independent reader's requests were not accounted for")
    return dict(count=len(lab.rows), child_requests=len(children), hidden_history=True, answer_fields=len(t.EXPECTED))


async def controls(exe, helper, folder):
    lab = Cycle(exe, folder, helper)
    with t.session.transport(folder, LIMITS) as ch:
        await publish(lab, ch)
        row = await lab.ask(ch, "use", [p.lookup, ("fs_read", FIRST), ("fs_read", EXTRA)],
                            additional={1: [SECOND]}, derive=True)
        await operator(lab, ch, [report(row, 0, "worked"), report(row, 1, "needs_correction")], [True, True])
        for action, expected in [("pause", [0, 0, 1, 0, 0]), ("resume", None), ("local", [0, 1, 0, 0, 0]),
                                 ("forget", [0, 1, 0, 0, 0])]:
            await lab.ask(ch, action, [LIST, command(action)], question="Review only my own navigation history.")
            check_change(folder / action, action)
            offer = card(lab.packets[1], "guide_learning")
            visible = offer.get("local_results", {}).get("rows")
            check(visible == ([expected] if expected else None), "wrong private results or paused leak")
            if action == "pause":
                listed, *_ = await operator(lab, ch, [query(row), report(row, 2, "worked"),
                                                       report(row, 2, "withdrawn")], [True, False, True])
                (view,) = listed["replies"]
                check(view["read_followup"] and view["result"] == "needs_correction" and view["learning_paused"],
                      "report did not bind the paused follow-up")
            elif action == "resume":
                await operator(lab, ch, [report(row, 3, "worked")], [True])
        listed, _ = await operator(lab, ch, [query(row), report(row, 4, "withdrawn")], [True, False])
        check(not listed["replies"], "forgotten reports stayed writable")
        await lab.switch(ch)
        fresh = await lab.ask(ch, "fresh", [p.lookup, ("fs_read", t.RANGES[0])], additional={1: [SECOND]},
                              derive=True, extra="Check this now.")
        check(not p.lead(fresh).get("reported_results") and not t.cards(fresh, "guide_alternative"),
              "forgotten samples were used")
    return dict(count=len(lab.rows), amended=True, hidden=True, forgotten=True)


async def positive(exe, helper, folder):
    lab = Cycle(exe, folder, helper)
    with t.session.transport(folder, LIMITS) as ch:
        await publish(lab, ch)
        for label, extra in [("one", "Give the policy values."), ("two", "Identify the alert override.")]:
            row = await lab.ask(ch, label, [p.lookup, ("fs_read", t.RANGES[0])], additional={1: [SECOND]},
                                extra=extra, derive=True)
            check("reported_results" not in p.lead(row), "single vote changed the recommendation")
            await operator(lab, ch, [report(row, 0, "worked")], [True])
            await lab.switch(ch)
        use = await lab.ask(ch, "use", [p.lookup, ("fs_read", t.RANGES[0])], additional={1: [SECOND]},
                            extra="Check normal and emergency paths.", derive=True)
        check(p.lead(use)["reported_results"]["guide_tasks"] == [2, 0]
              and lab.sample(use)["strategy"] == "try_guide", "independent positives were ignored")
        await operator(lab, ch, [report(use, 0, "worked"), report(row, 1, "withdrawn")], [True, True])
        await lab.switch(ch)
        no_echo = await lab.ask(ch, "one-independent", [], extra="Re-evaluate with a single independent report.")
        check("reported_results" not in p.lead(no_echo), "the suggestion trained itself")
        await operator(lab, ch, [report(row, 2, "worked")], [True])
        await lab.switch(ch)
        path = lab.project / t.PATHS[0]
        path.write_bytes(path.read_bytes() + b"\n# changed after publication\n")
        changed = await lab.ask(ch, "changed", [], extra="Check after a source change.")
        check("reported_results" not in p.lead(changed), "ratings followed a changed file")
    return dict(count=len(lab.rows), independent=2, self_reinforcement=False, stale=False)


def seed_test(project, mode):
    t.seed(project)
    body = (
        "import unittest\nfrom harbor.policy import HarborRoute\n"
        "class Current(unittest.TestCase):\n"
        "    def test_delivery(self):\n"
        f"        self.assertEqual(HarborRoute.timeout, {49 if mode == 'fail' else 47})\n"
    )
    if mode == "skip":
        body += "    @unittest.skip('absent fixture')\n    def test_unavailable(self):\n        pass\n"
    (project / "test_current.py").write_bytes(body.encode())


async def verified(exe, helper, folder, mode):
    lab = Cycle(exe, folder, helper, lambda project: seed_test(project, mode))
    passed = mode != "fail"
    exits = []
    named = "Check the registered python.unittest suite on these sources."
    with t.session.transport(folder, LIMITS) as ch:
        await publish(lab, ch)
        for i, label in enumerate(["first", "recheck"] if mode == "fail" else ["first"]):
            row = await lab.ask(ch, label, [p.lookup, t.READS[0], VERIFY], additional={1: [t.READS[1]]},
                                extra=named, registered_unit_check=True)
            check(row["approvals"] == [["verify.run", True]] and row["tools"][-1] == ["verify.run", passed],
                  "not a separately approved local test")
            (event,) = [e for e in t.events(folder / label)
                        if e["type"] == "tool_finished" and e["output"]["tool_name"] == "verify.run"]
            facts = event["facts"]["facts"]
            counts = event["output"]["metadata"]["runner_evidence"]["reported_counts"]
            code = facts["process_outcome"]["exit_code"]
            exits.append(code)
            check(counts["executed"] == 1 and counts["skipped"] == int(mode == "skip")
                  and code == int(not passed), "unexpected local test execution")
            (listing,) = await operator(lab, ch, [query(row)], [True])
            if mode == "skip":
                check(not listing["replies"] and not p.checkpoint_rows(folder, row["task"]),
                      "partial suite supplied a result")
            else:
                sample = lab.sample(row)
                (display,) = listing["replies"]
                observed = sample["check"]
                check("feedback" not in sample and display["check_passed"] == observed["passed"] == passed
                      and display["result"] is None and set(observed) == {"source", "recipe", "passed"}
                      and observed["source"] == facts["verification_source_digest"]
                      and len(observed["recipe"]) == 64 and sample.get("strategy") == ("recheck_test" if i else None),
                      "check was lost or promoted into a grade")
            if i:
                prior = p.lead(row)["prior_check"]
                check(prior["failed"] == 1 and prior["strategy"] == "recheck_test", "matching failure missing")
            else:
                check("prior_check" not in p.lead(row), "invented prior evidence")
            await lab.switch(ch)

        def inspect_failure(notes):
            prior = notes["project_memory_lead"]["prior_check"]
            check(prior["strategy"] == "inspect_failure", "repeated failure did not change strategy")
            return "fs_read", {"path": "test_current.py"}

        for label in ["same", "unnamed", "mutated"]:
            if label == "mutated":
                path = lab.project / "test_current.py"
                path.write_bytes(path.read_bytes() + b"\n# revised after this check\n")
            inspect = label == "same" and not passed
            row = await lab.ask(ch, label, [inspect_failure] if inspect else [],
                                extra=named if label != "unnamed" else "Inspect the project.",
                                additional={0: [t.READS[0]]} if inspect else {}, registered_unit_check=True)
            hint = p.lead(row)
            check(hint.get("lookup") and not row["approvals"] and all(t == ["fs.read", True] for t in row["tools"])
                  and "reported_results" not in hint, "lost lookup, self-grading or automatic test run")
            if inspect:
                check(hint["prior_check"] == dict(recipe="python.unittest", passed=0, failed=2,
                                                  rechecked_passed=0, rechecked_failed=1, historical_only=True,
                                                  strategy="inspect_failure")
                      and [r[0] for r in row["direct_reads"]] == ["test_current.py", t.PATHS[0]]
                      and lab.sample(row)["strategy"] == "inspect_failure",
                      "incorrect failure or recheck attribution")
            else:
                check("prior_check" not in hint, "treated unrelated history as current")
            if label != "mutated":
                await lab.switch(ch)
    return dict(count=len(lab.rows), exits=exits, skipped=mode == "skip", changed_input_suppressed=True)


async def window_controls(exe, helper, folder):
    lab = Cycle(exe, folder, helper)
    with t.session.transport(folder, LIMITS) as ch:
        await publish(lab, ch)
        for label, initial, later in [
            ("same-batch", [SECOND, ("fs_read", EXTRA)], []),
            ("hole", [SECOND], [("fs_read", dict(EXTRA, start_line=6, end_line=6))]),
            ("whole", [SECOND], [t.READS[0]]),
            ("repeat", [SECOND, ("fs_read", FIRST)], [("fs_read", EXTRA)]),
        ]:
            row = await lab.ask(ch, label, [p.lookup, ("fs_read", FIRST), *later],
                                additional={1: initial}, extra=f"Inspect the {label} example.")
            check(len(row["direct_reads"]) == 1 + len(initial) + len(later), "control did not read its pages")
            check(not t.cards(row, "guide_alternative") and all("followup" not in item and "extension" not in item
                  for item in p.checkpoint_rows(folder, row["task"])), "ambiguous window became support")
            await lab.switch(ch)
        final = await lab.ask(ch, "final", [p.lookup], extra="Is another read indicated?")
        check(not t.cards(final, "guide_alternative"), "unsupported read was suggested")
    return dict(count=len(lab.rows), ambiguous=4)


async def upgrade(exe, base, folder):
    lab = Cycle(base, folder, None)
    with t.session.transport(folder, LIMITS) as ch:
        await publish(lab, ch)
        old = await lab.ask(ch, "legacy", [p.lookup, ("fs_read", t.RANGES[0])],
                            additional={1: [SECOND]}, derive=True)
        lab.binary = exe
        listing, _ = await operator(lab, ch, [query(old), report(old, 0, "worked")], [True, False])
        check(not listing["replies"], "a legacy sample without the version set became ratable")
        fresh = await lab.ask(ch, "supported", [p.lookup, ("fs_read", t.RANGES[0])],
                              additional={1: [SECOND]}, derive=True)
        check(p.lead(fresh)["past_use"]["lookups"] == 1, "lost existing statistics")
        cfg = json.loads(lab.profile.read_bytes())
        del cfg["environment"]["FOCUS_AGENT_DECISION_NOTES"]
        normal = lab.profile
        lab.profile = folder / "disabled.json"
        write_json(lab.profile, cfg)
        await operator(lab, ch, [query(fresh), report(fresh, 0, "worked")], [False, False])
        lab.profile = normal
        await operator(lab, ch, [report(fresh, 0, "worked")], [True])
        try:
            await t.session.inspect(base, lab.project, normal, "--session=cycle", "--review", "--jsonl")
        except RuntimeError as err:
            check("inputs" in str(err), "unexpected reason for old reader rejection")
        else:
            raise RuntimeError("old reader silently discarded new data")
        (listing,) = await operator(lab, ch, [query(fresh)], [True])
        check(len(listing["replies"]) == 1 and listing["replies"][0]["feedback_revision"] == 1,
              "disabled session or obsolete reader damaged the data")
    return dict(count=len(lab.rows), unbound_legacy_refused=True, off=True, downgrade_refused=True)


async def main(args):
    args.output.mkdir(parents=True)
    cases = {}
    summary = dict(binary=digest(args.binary), helper=digest(args.helper), cases=cases)
    for name, run in (("adaptation", adaptation), ("controls", controls), ("positive", positive),
                      ("windows", window_controls), ("isolation", isolation)):
        cases[name] = await run(args.binary, args.helper, args.output / name)
    for mode in ("pass", "fail", "skip"):
        cases[mode] = await verified(args.binary, args.helper, args.output / mode, mode)
    if args.base:
        summary["base"] = digest(args.base)
        cases["upgrade"] = await upgrade(args.binary, args.base, args.output / "upgrade")
    summary["count"] = sum(case["count"] for case in cases.values())
    write_json(args.output / "CONTROL.json", summary)
    print("Verified", summary["count"], "local model turns plus idle controls")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, required=True)
    parser.add_argument("--helper", type=Path, required=True)
    parser.add_argument("--base", type=Path, help="pre-result agent-session for migration checks")
    parser.add_argument("--output", type=Path, required=True)
    asyncio.run(main(parser.parse_args()))
