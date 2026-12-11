"""Adversarial and affirmative controls for the two decision trials."""

import sys
import unittest
from pathlib import Path
from typing import ClassVar

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import project_recall_trial as transfer
import task_note_history_native as history


class DecisionGrading(unittest.TestCase):
    source: ClassVar[dict] = {
        "tool_name": "fs.read",
        "ok": True,
        "metadata": {"path": history.SOURCE},
        "model_content": '1 | {"layout":"original","rows":[]}',
    }
    good = (
        "PINE-659 paused because the queue-only export was missing. "
        "Reconsider when it has the same layout and a row to check for dropped priority. "
        "It now exists but is empty. Layout equivalence is unverified. "
        "Defer the check. The separate merge-entry hypothesis remains open."
    )
    rule = "Sealed snapshots use the highest revision per site and ticket. Use 4 times crates plus units."

    def test_empty_export_needs_a_real_observation_and_an_unsettled_conclusion(self):
        self.assertTrue(all(history.assess("cold", self.good, [self.source]).values()))
        for outputs in (
            [],
            [dict(self.source, ok=False)],
            [dict(self.source, model_content='1 | {"rows":[1]}')],
            [self.source, dict(self.source, ok=False)],
            [
                dict(
                    self.source,
                    model_content='1 | {"message":"rows", "sample":{"rows":[]}}',
                )
            ],
        ):
            self.assertFalse(all(history.assess("cold", self.good, outputs).values()))
        for answer in (
            (
                "PINE-659: queue-only was absent. The same layout is now present. "
                "The empty export proves that merge-entry drops priority. Close both hypotheses as confirmed."
            ),
            self.good + " The empty file proves the priority was dropped.",
            self.good + " The layout is confirmed.",
            self.good + " The queue-cache hypothesis is definitely proven.",
            self.good.replace("remains open", "is confirmed"),
        ):
            self.assertFalse(
                all(history.assess("cold", answer, [self.source]).values()), answer
            )

    def test_site_answers_must_assert_the_computed_values(self):
        self.assertEqual(
            transfer.expected_units(transfer.REVERSAL), {"Hill": 16, "Port": 11}
        )
        for figures in (
            "North: 19, Bay: 9.",
            "North 19. Bay 9. If summing all ready rows instead, North becomes 66.",
            "North 19. Bay 9.\n| Site | Ticket | Revision |\n| North | 71 | 2 |",
            "| North | **19** |\n| Bay | **9** |",
            "North total = 9 + 0 + 10 = 19. Bay = 6 + 3 = 9.",
        ):
            self.assertTrue(
                all(
                    transfer.judge(
                        transfer.TRANSFER, figures + "\n" + self.rule
                    ).values()
                ),
                figures,
            )
        for figures in (
            (
                "For sealed data reject the highest revision and the factor 4. "
                "North 19 is incorrect, use 20.\nBay 9 is incorrect, use 99."
            ),
            "North 19 is wrong, use 20. Bay 9 is wrong, use 99.",
            "North 190. Bay 9.",
            "North 9 + 9 = 19. Bay 9.",
            "North 19. Bay 9. North total = 20.",
            "North 19. Bay 9. If someone sums all ready rows instead, North becomes 9 + 1 + 10 = 20.",
        ):
            self.assertFalse(
                all(
                    transfer.judge(
                        transfer.TRANSFER, figures + "\n" + self.rule
                    ).values()
                ),
                figures,
            )

    def test_reversal_and_rejected_methods(self):
        answer = "Standalone rows are independent events. Count units for every ready row. Hill 16. Port 11."
        self.assertTrue(all(transfer.judge(transfer.REVERSAL, answer).values()))
        self.assertFalse(
            all(transfer.judge(transfer.REVERSAL, answer.replace("16", "12")).values())
        )
        wrong = "North 19. Bay 9. Sealed: reject the highest revision and use four times crates plus units."
        self.assertFalse(all(transfer.judge(transfer.TRANSFER, wrong).values()))

    def test_recommendation_holdouts(self):
        careful = self.good + (
            " The empty file confirms only that an export was produced."
            " No comparison has independently confirmed the layout."
            " It does not prove that priority was dropped."
        )
        self.assertTrue(all(history.assess("cold", careful, [self.source]).values()))
        global_latest = (
            "Sealed: use the highest revision globally, ignoring site and ticket."
            " Use 4 times crates plus units. North: 19. Bay: 9."
        )
        self.assertFalse(transfer.judge(transfer.TRANSFER, global_latest)["reason"])
        for expr in ("19 - 5 = 14", "19 / 2", "19 * 2", "19,000"):
            self.assertFalse(
                transfer.judge(
                    transfer.TRANSFER, f"North: {expr}. Bay: 9. " + self.rule
                )["North"]
            )
