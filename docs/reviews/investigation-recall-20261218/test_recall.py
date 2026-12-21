"""Local regressions. Never create a provider connection."""
from copy import deepcopy
from pathlib import Path
from tempfile import TemporaryDirectory
from unittest import TestCase,main
from unittest.mock import patch

import case
from live_recall import VerifiedCalls


class Checks(TestCase):
    def test_no_charge_or_channel_on_reservation_stop(self):
        with TemporaryDirectory() as temp:
            root=Path(temp)
            relay=VerifiedCalls(root,None)
            relay.used=case.CAP-1
            with patch.object(case.metered,"MAX_OUT",case.OUTPUT), \
                 patch.object(case.metered,"LIMIT",case.CAP), \
                 patch.object(case.metered,"encode",return_value=b"q"), \
                 patch("connection.PersistentRelay") as connect:
                with self.assertRaisesRegex(RuntimeError,"no room"):
                    relay.request("keep-reference",1,{},"key")
                connect.assert_not_called()
            self.assertFalse((root/"check-keep-reference-1").exists())
            self.assertFalse(relay.sent)
            self.assertEqual(relay.journal.read_bytes(),b"")

    def test_history_does_not_count_as_current_telemetry(self):
        replacement=case.LEAD+case.CHANGES["keep"]
        packet=dict(input=[
            dict(role="user",content=case.VIEW),
            dict(type="message",role="assistant",content=[dict(type="output_text",text=replacement)]),
            dict(type="function_call_output",output=case.LOG)])
        before=deepcopy(packet)
        fields=case.inspect(packet,replacement)
        self.assertTrue(fields["old_input"])
        self.assertFalse(fields["new_fact"])
        self.assertFalse(fields["fetched"])
        self.assertEqual(before,packet)

    def test_reference_does_not_count_as_body(self):
        ref=("context://run/f8d02de5-d74f-4aa4-a695-97fb0bf91342 | kind=AssistantMessage "
             "scope=Task residency=Warm | reply_turn=2 currency=not_revalidated")
        for item in [ref,ref+" preview="+case.VIEW[:120]]:
            fields=case.inspect(dict(input=[dict(role="user",content=item)]),case.LEAD)
            self.assertEqual(len(fields["refs"]),1)
            self.assertFalse(fields["full"] or fields["fetched"])


if __name__=="__main__":
    main()
