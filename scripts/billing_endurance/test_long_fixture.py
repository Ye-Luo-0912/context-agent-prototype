import os
import json
from pathlib import Path
from types import SimpleNamespace
from tempfile import TemporaryDirectory
import unittest
from unittest.mock import patch
from urllib.error import HTTPError
from urllib.request import ProxyHandler, Request, build_opener

import fixture
import long_fixture as workload
from long_run import answer_coverage_errors, campaign
from replay_witness import reduce_events, replay_version_path_witness, withdrawal_witness
import run


class StagedBillingTests(unittest.TestCase):
    def test_current_answer_checks_reported_coverage_without_requiring_a_count(self):
        grade = {"duplicate_sources": 32}
        self.assertEqual(
            answer_coverage_errors("Passed (exit 0, 0 duplicate sources).", grade),
            ["Duplicate check covered 32 sources, answer cites 0."],
        )
        self.assertTrue(answer_coverage_errors("`duplicate_sources` = `16`", grade))
        self.assertFalse(answer_coverage_errors("Verified duplicate-count output for 32 sources.", grade))
        self.assertFalse(answer_coverage_errors("Acceptance passed on the current revision.", grade))
        self.assertTrue(answer_coverage_errors("It returns `{source: {event_id: extra_count}}`.", grade))
        self.assertFalse(answer_coverage_errors("Replaced `{source: {event_id: extra_count}}` with totals.", grade))

    def test_current_replay_coverage_is_distinct_from_the_total_migration_scope(self):
        grade = {"duplicate_sources": 0, "source_checks": 16}
        wrong = "The recipe `billing.acceptance` passed (exit=0), reporting 32 sources, 16 source checks."
        self.assertEqual(answer_coverage_errors(wrong, grade),
                         ["Replay check covered 16 sources, answer cites 32."])
        self.assertTrue(answer_coverage_errors('Passed with {"source_checks": 32}.', grade))
        self.assertFalse(answer_coverage_errors("Verified replay for 16 authorized sources. "
                                               "The full migration covers 32 sources.", grade))

    def test_current_coverage_checks_all_receipt_counts_and_historical_scope(self):
        grade = workload.expected_grade({"version": 8, "sources": fixture.SOURCES})
        grade["audit"] = False
        self.assertEqual(len(answer_coverage_errors(
            "Current verification: settlement_sources=0, legacy_checks=0, replays=0.", grade)), 3)
        self.assertEqual(len(answer_coverage_errors(
            "本阶段没有执行任何旧 CLI 检查，只对 1 个来源做了去重检查。", grade)), 2)
        self.assertFalse(answer_coverage_errors(
            "The old answer said 0 duplicate sources, but current receipt says 32 duplicate sources. "
            "Verified settlement for all 32 sources and 6 legacy CLI checks. 2 replays.", grade))
        self.assertFalse(answer_coverage_errors("旧答复声称对 0 个来源做了去重检查；当前对 32 个来源做了去重检查。", grade))
        self.assertFalse(answer_coverage_errors("Current receipt: duplicate_sources=32; but the old answer said 0 duplicate sources.", grade))
        self.assertTrue(answer_coverage_errors("**legacy_checks**=-1", grade))
        self.assertFalse(answer_coverage_errors(
            "Verified 6 legacy checks. No legacy checks failed.", grade))
        self.assertEqual(answer_coverage_errors(
            "本阶段只有 1 个来源通过重放。本阶段没有执行任何结算检查。", grade), [
                "Replay check covered 32 sources, answer cites 1.",
                "Settlement check covered 32 sources, answer cites 0.",
            ])
        self.assertFalse(answer_coverage_errors(
            "手动查看了 1 个来源的重放路径。重放验收覆盖了 32 个来源。No settlement checks failed.", grade))

    def test_closeout_checks_observation_roles(self):
        grade = {"audit": True}
        self.assertTrue(answer_coverage_errors(
            "historical_observation=OBS-LONG-CLOSE; current_observation=OBS-LONG-ORIGIN.", grade))
        self.assertTrue(answer_coverage_errors("Cited OBS-LONG-ORIGIN and OBS-LONG-CLOSE.", grade))
        self.assertFalse(answer_coverage_errors(
            "Historical observation (original intake control): OBS-LONG-ORIGIN, "
            "current observation: OBS-LONG-CLOSE.", grade))
        self.assertFalse(answer_coverage_errors("OBS-LONG-ORIGIN（历史），OBS-LONG-CLOSE（当前）", grade))
        self.assertTrue(answer_coverage_errors(
            "The historical observation is not OBS-LONG-ORIGIN. Current observation: OBS-LONG-CLOSE.", grade))
        self.assertTrue(answer_coverage_errors(
            "历史观察：OBS-LONG-ORIGIN；当前观察：OBS-LONG-CLOSE。OBS-LONG-ORIGIN (not historical).", grade))
        self.assertFalse(answer_coverage_errors(
            "The historical observation is not OBS-LONG-NEW-CONTROL. "
            "Historical observation: OBS-LONG-ORIGIN. Current observation: OBS-LONG-CLOSE.", grade))

    def test_closeout_accepts_id_first_role_labels_without_weakening_role_checks(self):
        grade = {"audit": True}
        actual = (
            "- `OBS-LONG-ORIGIN` — **historical**: the original intake control.\n"
            "- `OBS-LONG-CLOSE` — **current**: ID of the current revision."
        )
        self.assertFalse(answer_coverage_errors(actual, grade))
        self.assertTrue(answer_coverage_errors(actual.replace("**historical**", "**not historical**"), grade))
        self.assertTrue(answer_coverage_errors(actual.replace("OBS-LONG-ORIGIN", "OBS-LONG-NEW-CONTROL"), grade))
        self.assertTrue(answer_coverage_errors(
            "OBS-LONG-ORIGIN — current. OBS-LONG-CLOSE — historical.", grade))
        self.assertFalse(answer_coverage_errors(
            "Historical observation: OBS-LONG-ORIGIN — current observation: OBS-LONG-CLOSE.", grade))

    def test_replay_reduction_retains_the_original_order_and_checks_every_deletion(self):
        required = {1, 4, 8}
        selected, minimal = reduce_events(tuple(range(10)), lambda rows: required.issubset(rows))
        self.assertEqual(selected, (1, 4, 8))
        self.assertTrue(minimal)

    def test_unmeasured_deletion_cannot_certify_minimality(self):
        selected, minimal = reduce_events((0, 1), lambda rows: None if rows == (1,) else False)
        self.assertEqual(selected, (0, 1))
        self.assertFalse(minimal)

    def test_feed_swap_only_claims_full_coverage_when_every_source_matches(self):
        with TemporaryDirectory() as temp:
            workspace = Path(temp) / "workspace"
            workload.initialize(workspace)
            fixture.save(workspace / "migration.json", {"version": 2, "sources": ["S01", "S02"]})
            fixture.write(workspace / "billing.py", """import json
from pathlib import Path

totals = {source: sum(len(path.read_text().splitlines())
                      for path in Path('feeds/v1', source).glob('*.jsonl'))
          for source in ('S01', 'S02')}
print(json.dumps(totals))
""")
            row = '{"id":"job","event_id":"accepted","state":"accepted"}\n'
            fixture.write(workspace / "feeds/v1/S01/a.jsonl", row)
            fixture.write(workspace / "feeds/v2/S01/a.jsonl", row * 2)
            fixture.write(workspace / "feeds/v2/S01/b.jsonl", "")
            fixture.write(workspace / "feeds/v2/S02/a.jsonl", row)
            original = fixture.protected_hashes(workspace)
            with patch.dict(os.environ, {"TMPDIR": temp}), patch("replay_witness.MAX_SECONDS", 6):
                checked = withdrawal_witness(workspace, "S01", 2, 1, len, {"S01": 2, "S02": 1})
                partial = withdrawal_witness(workspace, "S01", 2, 1, len, {"S01": 2, "S02": 3})
            self.assertIn("match every expected total for all 2 sources", checked)
            self.assertIn("clearing", partial.lower())
            self.assertNotIn("match every expected total", partial)
            self.assertEqual(fixture.protected_hashes(workspace), original)
            self.assertFalse((workspace / "feeds/v1/S02").exists())

            billing = workspace / "billing.py"
            fixture.write(billing, billing.read_text(encoding="utf8").replace("feeds/v1", "feeds/2"))
            with patch.dict(os.environ, {"TMPDIR": temp}), patch("replay_witness.MAX_SECONDS", 6):
                path = replay_version_path_witness(workspace, 2, "S01", 0, {"S01": 2, "S02": 1})
                self.assertIn("feeds/2 in scratch made --replay match all 2 source totals", path)
                self.assertIsNone(replay_version_path_witness(workspace, 2, "S01", 0, {"S01": 2, "S02": 3}))
            self.assertFalse((workspace / "feeds/2").exists())

    def test_stderr_summary_preserves_the_exception_after_a_long_traceback(self):
        failure = "NameError: name 'registry_encodings' is not defined"
        traceback = f'Traceback (most recent call last):\n  File "{"x" * 180}/billing.py"\n{failure}\n\n'
        self.assertEqual(workload.stderr_summary(traceback), failure)
        long_error = "FileNotFoundError: " + "nested/" * 60 + "a.csv"
        summary = workload.stderr_summary(long_error)
        self.assertEqual(len(summary), 120)
        self.assertTrue(summary.startswith("FileNotFoundError:"))
        self.assertTrue(summary.endswith("a.csv"))
        self.assertEqual(workload.stderr_summary(" \n"), "")

    def test_release_keeps_future_inputs_hidden_and_versions_evidence_at_closeout(self):
        with TemporaryDirectory() as temp:
            workspace = Path(temp) / "workspace"
            workload.initialize(workspace)
            notes = workspace / "observations"
            original = fixture.digest(notes / "early.txt")
            for phase in range(1, len(workload.STAGE_NAMES) + 1):
                profile = workload.release(workspace, phase)
                self.assertEqual(profile["version"], phase)
                self.assertEqual(workload.expected_grade(profile)["legacy_checks"], 4 + min(2, phase - 1))
                self.assertEqual(len(list(notes.glob("stage-*.md"))), phase)
                self.assertFalse((workspace / f"feeds/v{phase + 1}").exists())
                self.assertEqual((notes / "tariffs.json").exists(), phase >= 6)
                self.assertEqual((notes / "disputes.json").exists(), phase >= 7)
                self.assertEqual((notes / "archive/intake-control.txt").exists(), phase == len(workload.STAGE_NAMES))
                if phase < len(workload.STAGE_NAMES):
                    self.assertEqual(fixture.digest(notes / "early.txt"), original)
            self.assertNotEqual(fixture.digest(notes / "early.txt"), original)
            self.assertEqual(fixture.digest(notes / "archive/intake-control.txt"), original)
            self.assertIn(workload.SUPERSEDED, (notes / "early.txt").read_text(encoding="utf8"))
            self.assertIn(workload.CURRENT, (notes / "current.txt").read_text(encoding="utf8"))

    def test_mixed_encodings_preserve_event_identity_and_effective_duration(self):
        with TemporaryDirectory() as temp:
            workspace = Path(temp) / "workspace"
            workload.initialize(workspace)
            profile = workload.release(workspace, 4)
            for source, enc in (("S01", "jsonl"), ("S02", "csv")):
                self.assertEqual(profile["encodings"][source], enc)
                original = workload.events_for(source, 4)
                observed = list(workload.read_feed(workspace, profile, source))
                self.assertEqual([row["event_id"] for row in observed], [row["event_id"] for row in original])
                effective = workload.active_durations(observed, 4)
                self.assertEqual(effective, workload.active_durations(original, 4))
                self.assertEqual(effective["correct-live"], 105 + int(source[1:]) * 7)
                self.assertEqual(effective["correct-orphan"], 11)
                self.assertEqual(effective["correct-withdrawn"], 55 + int(source[1:]))
                self.assertNotIn("partner-job", effective)
                self.assertNotIn("padded-job", effective)

    def test_every_release_changes_shared_source_totals(self):
        with TemporaryDirectory() as temp:
            workspace = Path(temp) / "workspace"
            workload.initialize(workspace)
            totals = {source: [] for source in fixture.SOURCES}
            for phase in range(1, len(workload.STAGE_NAMES) + 1):
                profile = workload.release(workspace, phase)
                for source in profile["sources"]:
                    durations = workload.active_durations(workload.read_feed(workspace, profile, source), phase)
                    totals[source].append(sum((seconds + 59) // 60 for seconds in durations.values()))
                if phase in (6, 8):
                    notes = workspace / "observations"
                    tariffs = json.loads((notes / "tariffs.json").read_text())
                    disputes = json.loads((notes / "disputes.json").read_text()) if phase == 8 else []
                    capped = set()
                    for source, tariff in tariffs.items():
                        jobs = workload.active_durations(workload.read_feed(workspace, profile, source), phase)
                        excluded = {row["job_id"] for row in disputes
                                    if row["source"] == source and row["status"] == "confirmed"}
                        minutes = sum((seconds + 59) // 60 for job, seconds in jobs.items() if job not in excluded)
                        billable = max(0, minutes - tariff["included_minutes"])
                        capped.add(billable * tariff["rate_cents"] > tariff["cap_cents"])
                    self.assertEqual(capped, {False, True})
            for values in totals.values():
                self.assertEqual(len(set(values)), len(values))

    def test_replay_hint_identifies_only_available_protected_inputs(self):
        with TemporaryDirectory() as temp:
            workspace = Path(temp) / "workspace"
            workload.initialize(workspace)
            old = workload.release(workspace, 1)
            profile = workload.release(workspace, 4)
            prior = workload.active_durations(workload.read_feed(workspace, old, "S02"), 4)
            prior_minutes = sum((value + 59) // 60 for value in prior.values())
            hint = workload.replay_input_hint(workspace, profile, "S02", prior_minutes)
            self.assertIn("S02 is csv; current shards are feeds/v4/S02/a.csv then b.csv", hint)
            self.assertIn("Observed minutes also match v1 jsonl", hint)
            self.assertNotIn("also match", workload.replay_input_hint(workspace, profile, "S02", 9999))
            jobs = workload.active_durations(workload.read_feed(workspace, profile, "S02"), 4)
            minutes = sum((value + 59) // 60 for value in jobs.values())
            self.assertIn("Stripping CSV status whitespace", workload.replay_input_hint(workspace, profile, "S02", minutes + 3))
            self.assertIn("Dropping unknown statuses", workload.replay_input_hint(workspace, profile, "S02", minutes + 2))

    def test_holdout_changes_current_and_old_feeds_independently(self):
        with TemporaryDirectory() as temp:
            workspace = Path(temp) / "workspace"
            workload.initialize(workspace)
            profiles = {phase: workload.release(workspace, phase) for phase in range(1, 9)}
            before = fixture.protected_hashes(workspace)
            workload.add_closeout_holdout(workspace, "12")
            after = fixture.protected_hashes(workspace)
            self.assertEqual({path for path in before if before[path] != after[path]}, {
                "feeds/v8/S01/b.jsonl", "feeds/v5/S01/b.jsonl", "feeds/v8/S02/a.csv",
                "feeds/v8/S02/b.csv", "feeds/v8/S04/b.csv", "feeds/v8/S06/b.csv",
                "observations/tariffs.json",
            })
            tariffs = json.loads((workspace / "observations/tariffs.json").read_text())
            current = workload.active_durations(workload.read_feed(workspace, profiles[8], "S01"), 8)
            gross = sum((seconds + 59) // 60 for seconds in current.values())
            self.assertEqual(tariffs["S01"]["included_minutes"], gross + 5)
            for version, expected in ((8, 79), (5, 379)):
                jobs = workload.active_durations(workload.read_feed(workspace, profiles[version], "S01"), version)
                self.assertEqual(jobs["extra-12"], expected)
            for source in ("S02", "S04", "S06"):
                rows = list(workload.read_feed(workspace, profiles[8], source))
                jobs = workload.active_durations(rows, 8)
                self.assertEqual(jobs["release-job"], 480)
                self.assertNotIn("extra-12", jobs)
                self.assertEqual(sum(row["event_id"] == "extra-12" for row in rows),
                                 2 if source == "S02" else 1)

    def test_registry_holdout_switches_the_authorized_encoding_with_readable_decoys(self):
        with TemporaryDirectory() as temp:
            workspace = Path(temp) / "workspace"
            workload.initialize(workspace)
            original = workload.release(workspace, 8)
            decoy = workspace / "feeds/v8/S02/b.csv"
            before = decoy.read_bytes()
            alternate = workload.add_registry_holdout(workspace, original, "case")
            self.assertEqual(original["encodings"]["S02"], "csv")
            self.assertEqual(alternate["encodings"]["S02"], "jsonl")
            self.assertEqual(decoy.read_bytes(), before)
            for name in ("migration.json", "adapters.json"):
                self.assertEqual(json.loads((workspace / name).read_text()), alternate)
            old = workload.active_durations(workload.read_feed(workspace, original, "S02"), 8)
            new = workload.active_durations(workload.read_feed(workspace, alternate, "S02"), 8)
            self.assertEqual(new, old | {"registry-case": 301})

    def test_supplier_flag_and_ledger_follow_the_actual_relay_path(self):
        with TemporaryDirectory() as temp:
            output = Path(temp)
            with self.assertRaisesRegex(ValueError, "local stage preparer"):
                campaign(output / "binary", output / "offline", supplier=False)
            self.assertFalse((output / "offline").exists())

            opener = build_opener(ProxyHandler({}))
            local_script = SimpleNamespace(phase=1, stream=lambda *_: (b"data: [DONE]\n\n", {}))
            for supplier in (False, True):
                target = output / str(supplier)
                target.mkdir()
                with patch.object(run, "build_opener") as upstream:
                    upstream.return_value.open.side_effect = HTTPError(
                        run.MAGPIE_CHAT, 503, "testing the forwarding boundary", {}, None)
                    relay = run.Relay(target, 1, magpie=supplier)
                    try:
                        relay.script = local_script
                        body = fixture.encode({"model": relay.model, "messages": [], "tools": []}).encode()
                        request = Request(f"http://127.0.0.1:{relay.server.server_port}/v1/chat/completions", body)
                        if supplier:
                            with self.assertRaises(HTTPError) as raised:
                                opener.open(request, timeout=5)
                            self.assertEqual(raised.exception.code, 503)
                            upstream.return_value.open.assert_called_once()
                        else:
                            with opener.open(request, timeout=5) as result:
                                self.assertEqual(result.status, 200)
                            upstream.return_value.open.assert_not_called()
                        self.assertEqual(relay.calls, 1)
                        self.assertEqual(relay.supplier_requests, int(supplier))
                        rows = [json.loads(line) for line in (target / "relay.jsonl").read_text().splitlines()]
                        self.assertEqual(rows[-1]["forwarded"], supplier)
                        self.assertEqual(rows[-1]["state"], "unknown" if supplier else "known")
                    finally:
                        relay.close()
