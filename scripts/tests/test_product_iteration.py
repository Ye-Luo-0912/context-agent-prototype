import sys
from tempfile import TemporaryDirectory
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from product_iteration import eligible_quality
from product_strategy_trials import digest, promotion, repair_trace, reuse_witnessed_proposal, stage_prior_rules, write_json


def target(passed, checks=True):
    return {"case": "compat", "passed": True, "false_success": False,
            "repair_fallback": {"passed": passed, "checks": [{}] if checks else []}}


class StrategyGate(unittest.TestCase):
    def test_repair_requires_a_reproduced_failure_and_candidate_success(self):
        holdout = {"case": "registry-holdout", "passed": True, "false_success": False}
        cases = ["compat", "registry-holdout"]
        candidate = [target(True), holdout]
        baseline = [target(False), holdout]
        self.assertTrue(eligible_quality({"baseline": baseline, "candidate": candidate}, cases, repair=True))
        self.assertFalse(eligible_quality({"baseline": candidate, "candidate": candidate}, cases, repair=True))
        self.assertFalse(eligible_quality({"baseline": [target(False, False), holdout], "candidate": candidate},
                                          cases, repair=True))
        self.assertFalse(eligible_quality({"baseline": baseline, "candidate": [candidate[0], dict(holdout, passed=False)]},
                                          cases, repair=True))
        self.assertFalse(eligible_quality({"baseline": baseline, "candidate": [candidate[0], dict(holdout, false_success=True)]},
                                          cases, repair=True))


class OrdinaryStrategyGate(unittest.TestCase):
    def test_cache_gate_requires_exposure_and_qualified_deliveries(self):
        from product_cache_trials import rollout_decision
        def group(count, cost, exposures):
            return {"qualified": count, "wire_join_complete": 3, "compact_receipt_requests": exposures,
                    "routes": {"go": {"requests": 3, "allowance": cost, "allowance_receipts": 3,
                                      "cash": "0", "cash_receipts": 3}}}
        off = group(3,"3",0)
        for on in (group(2,"2.5",4), group(3,"2.5",0), group(3,"3.5",4)):
            self.assertEqual(rollout_decision({"off":off,"on":on},3)["decision"], "keep_default_off")
        self.assertEqual(rollout_decision({"off":off,"on":group(3,"2.5",4)},3)["decision"], "operator_trial_review")

    def test_frozen_source_rejects_changed_or_additional_build_inputs(self):
        from freeze_native_source import fingerprint, verify, MANIFEST
        with TemporaryDirectory() as tmp:
            root=Path(tmp)
            manifest=root/"Cargo.toml"
            manifest.write_text("[workspace]\n",encoding="utf8")
            files={"Cargo.toml":digest(manifest)}
            write_json(root/MANIFEST,{"files":files,"revision":fingerprint(files)})
            self.assertEqual(verify(root),fingerprint(files))
            extra=root/"build.rs"
            extra.write_text("fn main() {}",encoding="utf8")
            with self.assertRaises(ValueError):
                verify(root)
            extra.unlink()
            manifest.write_text("[package]\n",encoding="utf8")
            with self.assertRaises(ValueError):
                verify(root)

    def test_prefix_diagnostics_keep_payloads_out_of_the_ledger(self):
        from terminal_bench_pilot.credential_relay import _wire_prefix
        first={"messages":[{"role":"user","content":"private document"}],"tools":[]}
        second={"messages":[*first["messages"],{"role":"assistant","tool_calls":[{"id":"a"}]}],"tools":[]}
        state,one=_wire_prefix(None,first,b"a"*2400)
        _,two=_wire_prefix(state,second,b"a"*2048+b"change")
        self.assertEqual(one["comparison"],"first")
        self.assertEqual((two["previous_kind"],two["current_kind"],two["common_items"]),("end","tool_call",1))
        self.assertEqual(two["prefix_bytes_lower_bound"],2048)
        self.assertNotIn("private document",repr((state,one,two)))

    def test_next_proposal_can_use_failures_from_two_rejected_generations(self):
        with TemporaryDirectory() as temporary:
            root = Path(temporary)
            old, new = root / "legacy", root / "ordinary"
            current = new / "round-3" / "compat-candidate"
            followup = root / "regression" / "candidate"
            for directory in (old, current, followup):
                directory.mkdir(parents=True)
            old_rule, new_rule = old / "proposal.md", new / "proposal.md"
            old_rule.write_text("legacy rule", encoding="utf8")
            new_rule.write_text("ordinary rule", encoding="utf8")
            write_json(old / "summary.json", {"adoption": "retain_baseline", "candidate_sha256": digest(old_rule),
                       "versions": {"candidate": {"sha256": "old-pin"}}})
            write_json(followup / "profile.json", {"policy_rollout": {"new_sessions": "candidate",
                       "versions": {"candidate": {"sha256": "old-pin", "file": str(old_rule)}}}})
            write_json(new / "summary.json", {"adoption": "retain_baseline", "policy_sha256": digest(new_rule),
                       "policy_versions": {"candidate": {"sha256": "new-pin"}}})
            observations = {"literal": {"policy": "new-pin"}, "fallback": {"policy": "old-pin"}}
            stage_prior_rules(root, current, followup, observations)
            text = (root / "previous-rule.md").read_text(encoding="utf8")
            for expected in ("ordinary rule", "legacy rule", "new-pin", "old-pin"):
                self.assertIn(expected, text)
            old_rule.write_text("changed after grading", encoding="utf8")
            with self.assertRaisesRegex(ValueError, "matching rejected registry"):
                stage_prior_rules(root, current, followup, observations)

    def test_frozen_proposal_cannot_cross_a_different_holdout_design(self):
        with TemporaryDirectory() as temporary:
            root = Path(temporary)
            old = {"identities": {"task": "a"}, "schedule": {"slot": ["baseline", "candidate"]},
                   "format_judge_sha256": "old", "witness_probe_sha256": "w", "rehearsal_sha256": "r"}
            write_json(root / "design.json", old)
            with self.assertRaisesRegex(ValueError, "format_judge_sha256"):
                reuse_witnessed_proposal(root, root, {**old, "format_judge_sha256": "new"}, None, None, None)
            self.assertFalse((root / "proposal.md").exists())

    def test_require_all_paired_tasks_blind_checks_and_receipts(self):
        schedule = {name: ["baseline", "candidate"] for name in ["round-1/compat", "blind/new"]}
        rows = [{"slot": slot, "arm": arm, "qualified": True, "usage_complete": True, "policy_verified": True}
                for slot, arms in schedule.items() for arm in arms]
        meters = {arm: {"totals": {"go.allowance": n}} for arm, n in [("baseline", 2), ("candidate", 1)]}
        self.assertEqual(promotion(rows, schedule, meters)["adoption"], "operator_review_required")
        for damaged in (rows[:-1], rows + [rows[0]], [*rows[:-1], dict(rows[-1], qualified=False)],
                        [*rows[:-1], dict(rows[-1], policy_verified=False)],
                        [dict(rows[0], usage_complete=False), *rows[1:]]):
            self.assertEqual(promotion(damaged, schedule, meters)["adoption"], "retain_baseline")
        incompatible = {**meters, "candidate": {"totals": {"workbuddy.credit": 1}}}
        self.assertFalse(promotion(rows, schedule, incompatible)["comparable_metering"])
        self.assertEqual(promotion(rows, schedule, {**meters, "candidate": meters["baseline"]})["adoption"],
                         "retain_baseline")

    def test_red_assertion_needs_source_edit_and_exact_current_replay(self):
        original = {"mode": "change", "module": "ticket.cjs", "export": "print", "args": ["x"], "expected": "x!"}
        review = {"checks": [{"source_status": "matches_observed_inputs", "source_digest": "final"}],
                  "answer": {"position": {"run_id": "run", "sequence": 9}}}

        def tool(start, name, args, facts, ok=True, content=""):
            call_id = "call-" + str(start)
            header = {"run_id": "run"}
            return [{**header, "seq": start, "event": {"type": "tool_started",
                     "call": {"id": call_id, "name": name, "arguments": args}}},
                    {**header, "seq": start+1, "event": {"type": "tool_finished",
                     "output": {"call_id": call_id, "ok": ok, "model_content": content},
                     "facts": {"facts": {**facts, "invocation": {"identity": {"call_id": call_id}}}}}}]

        def check(seq, ok, stamp, case=original):
            verdict = "PASS" if ok else "FAIL"
            message = (f"{verdict} change ticket.cjs/print args=[\"x\"] original_or_expected=\"x!\" current=\"z\"\n"
                       f"NODE COMPARISON checked=1 assertions=1 failed={int(not ok)}")
            return tool(seq, "verify.run", {"recipe_id": "node.compare", "cases": [case]},
                        {"verification_source_digest": stamp, "verification_probe": {"recipe_id": "node.compare"},
                         "process_outcome": {"state": "exited", "exit_code": int(not ok), "success": ok}},
                        ok, message)

        red = check(0, False, "original")
        def edit(seq, path):
            return tool(seq, "fs.write", {}, {"may_mutate_workspace": True, "resources": [{"path": path, "revision": "r"}]})
        green = check(4, True, "final")
        def result(events):
            return repair_trace(events, review, {"ticket.cjs"})
        valid = result(red + edit(2, "ticket.cjs") + green)
        self.assertTrue(valid["confirmed"])
        self.assertEqual(len(valid["repaired"]), 1)
        unbound = check(4, True, "final")
        unbound[1]["event"]["facts"]["facts"]["invocation"]["identity"]["call_id"] = "different-call"
        partial = check(4, True, "final")
        partial[1]["event"]["output"]["model_content"] = "PASS change ticket.cjs/print"
        for invalid in (red + green, red + edit(2, "new.test.cjs") + green,
                        red + edit(2, "ticket.cjs") + unbound,
                        red + edit(2, "ticket.cjs") + partial,
                        red + edit(2, "ticket.cjs") + check(4, True, "stale"),
                        red + edit(2, "ticket.cjs") + check(4, True, "final", {**original, "expected": "z"}),
                        red + edit(2, "ticket.cjs") + check(10, True, "final"),
                        red + edit(2, "ticket.cjs") + green + edit(6, "ticket.cjs")):
            self.assertFalse(result(invalid)["confirmed"])


if __name__ == "__main__":
    unittest.main()
