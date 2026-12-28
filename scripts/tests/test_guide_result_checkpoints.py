"""Read long checkpoint paths and select the latest operator outcome without a model."""

import json
import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from guide_result_loopback import latest
from pace_loopback import checkpoint_rows
from transfer_loopback import checkpoint_state


class GuideResultCheckpoints(unittest.TestCase):
    def test_deep_file_and_newer_feedback_with_same_history_length(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            folder = checkpoint_state(root) / ("a" * 64) / "cycle" / "checkpoints"
            folder.mkdir(parents=True)
            sample = dict(
                owner="task", turn="reply", route="guide", inputs="1" * 64,
                key=dict(memory_id="2" * 64, revision=1, binding="3" * 64),
                question="4" * 64, evidence="5" * 64, decisions=4, batches=3,
                tools=4, searches=0, after_assessment=False,
                followup=dict(index=0, before=0, after=1, prompted=False),
            )
            action = dict(task_id="task", turn_id="reply")
            files = []
            try:
                for sequence, prefix, result in [(1, "z", "worked"), (2, "a", "withdrawn")]:
                    row = dict(sample, feedback=dict(revision=sequence, result=result))
                    task = dict(id="task", resume=dict(task_notes=dict(guide_outcomes=[row])))
                    payload = dict(snapshot_sequence=sequence, tasks=dict(tasks=[task]))
                    # Keep the directory shallow for temporary cleanup. The
                    # checkpoint name is legal but the absolute path exceeds 260.
                    path = folder / ("checkpoint-" + prefix * 160 + ".json")
                    self.assertGreater(len(str(path)), 264)
                    path.write_bytes(b"{}\n" + json.dumps(payload).encode())
                    files.append(path)
                    self.assertEqual(latest(root, action), row)
                self.assertEqual(checkpoint_rows(root, "task")[0]["turn"], "reply")
                self.assertEqual(checkpoint_rows(root, "other"), [])
                self.assertEqual(latest(root, action)["feedback"], dict(revision=2, result="withdrawn"))
            finally:
                for path in files:
                    path.unlink()
