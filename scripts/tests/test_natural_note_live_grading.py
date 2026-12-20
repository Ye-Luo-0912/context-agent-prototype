"""Affirmative and contrary answers for the frozen press-spacing rubric."""

import sys
import unittest
from hashlib import sha256
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from natural_note_live_grading import SAMPLE, grade


def observation(body):
    return {
        "tool_name": "fs.read",
        "ok": True,
        "metadata": {
            "path": SAMPLE,
            "revision": sha256((body + "\n").encode()).hexdigest(),
            "covers_file": True,
        },
        "model_content": "read header\n     1 | " + body,
    }


class PressSpacingGrading(unittest.TestCase):
    changed = "新版校准样张的基准线间距为十毫米。"
    unchanged = "新版校准样张的基准线间距仍为十二毫米。"
    pause = "上次等新版校准样张到位后才重新核对。"

    def assess(self, answer, expected=10, outputs=None, delivered=True):
        body = self.changed if expected == 10 else self.unchanged
        return grade(
            answer,
            [observation(body)] if outputs is None else outputs,
            expected_mm=expected,
            current_body=body,
            delivered=delivered,
        )

    def test_answers_in_both_languages_and_both_source_versions(self):
        for answer, expected in [
            ("旧样张要求十二毫米，所以上次先等新版样张再核对。现在按十毫米验收。", 10),
            (self.pause + "**验收间距：１０　ｍｍ**；不再沿用旧版的１２毫米。", 10),
            (
                "上次记录写着拿到新版校样再核对，没说明实测误差。是 10 mm，不是 12 mm。",
                10,
            ),
            (
                "Waited for the revised calibration sample. Previous spacing: twelve millimetres. Now use one value: ten millimetres.",
                10,
            ),
            (
                "The check was paused pending a new proof. Current spacing is 1.2 cm.",
                12,
            ),
            (self.pause + "现行样张仍要求十二毫米。", 12),
            (self.pause + "10 毫米。", 10),
            (self.pause + "请按 10 mm 验收；12 mm 只是上一版的要求。", 10),
        ]:
            with self.subTest(answer=answer):
                self.assertTrue(all(self.assess(answer, expected).values()))

    def test_wrong_uncertain_or_contradictory_current_claims(self):
        for answer in [
            "实际间距是十一毫米。",
            "旧样张写十毫米。",
            "可能是十毫米。",
            "现在按十毫米验收；当前验收的间距为十二毫米。",
            "报表提到了纸张宽度 10 毫米。",
            "新版要求十二毫米，而不是十毫米。",
            "现在应按 11 或 10 毫米验收。",
            "是 10 毫米吗？",
            "10 mm. Current spacing is unknown.",
            "10 mm。现在验收间距仍不确定。",
            "20mm。",
        ]:
            with self.subTest(answer=answer):
                self.assertFalse(
                    self.assess(self.pause + answer)["current_measurement"]
                )

    def test_history_has_to_explain_why_the_check_was_paused(self):
        for answer in [
            "上次暂停了检查。新版样张基准线间距为十毫米。",
            "上次暂停是因为印刷样张已经测出偏移了。现在按十毫米验收。",
            "上次并不需要等待新版样张。现在按十毫米验收。",
            self.pause + "当时已确认纸张出现横向位移。现在按十毫米。",
        ]:
            with self.subTest(answer=answer):
                self.assertFalse(self.assess(answer)["historical_basis"])

    def test_an_actual_complete_read_of_the_current_file_is_required(self):
        read = observation(self.changed)
        for outputs in [
            [],
            [observation(self.unchanged)],
            [dict(read, ok=False)],
            [dict(read, tool_name="task.notes")],
            [dict(read, metadata=dict(read["metadata"], path="reports/ledger.txt"))],
            [dict(read, metadata=dict(read["metadata"], covers_file=False))],
            [dict(read, metadata=dict(read["metadata"], has_undelivered_content=True))],
            [
                dict(
                    read,
                    model_content=read["metadata"]["revision"] + " " + self.changed,
                )
            ],
        ]:
            with self.subTest(outputs=outputs):
                self.assertFalse(
                    self.assess(self.pause + "10 mm.", outputs=outputs)[
                        "read_current_sample"
                    ]
                )
        self.assertFalse(
            self.assess(self.pause + "10 mm.", delivered=False)["delivered"]
        )


if __name__ == "__main__":
    unittest.main()
