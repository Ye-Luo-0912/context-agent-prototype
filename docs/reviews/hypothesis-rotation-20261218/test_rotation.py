"""Offline regressions for the local observer and the paid boundary."""
import copy
import unittest
from unittest.mock import patch

import pairs
from rotation import VIEW, inspect_packet


class RotationTest(unittest.TestCase):
    def test_multipart_review_is_not_new_task_history(self):
        packet = dict(tools=[], input=[
            dict(role="user",content="Earlier assessment?"),
            dict(type="message",role="assistant",content=[dict(type="output_text",text=VIEW)]),
        ])
        original = copy.deepcopy(packet)
        with self.assertRaises(TypeError):
            inspect_packet(packet)
        result = pairs.observe(packet)
        self.assertEqual(result["non_text_fields"], 1)
        self.assertFalse(result["view"])
        self.assertEqual(packet,original)

    def test_only_untouched_pairs_can_run(self):
        self.assertCountEqual(pairs.CASES, [(case, arm) for case in ("keep","unknown","clock")
                                            for arm in ("base","candidate")])

    def test_unknown_cannot_be_resubmitted(self):
        import tempfile
        from pathlib import Path
        with tempfile.TemporaryDirectory() as directory:
            relay = pairs.ext.Fresh(Path(directory), None, 0)
            with patch("connection.PersistentRelay", side_effect=AssertionError("connection attempted")) as connect:
                with self.assertRaises(AssertionError):
                    relay.request("change-base", 0, {}, "")
                connect.assert_not_called()


if __name__ == "__main__":
    unittest.main()
