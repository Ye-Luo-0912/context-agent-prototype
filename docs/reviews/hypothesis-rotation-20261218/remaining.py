"""One-time boundary after an unanswered POST. Run local controls unless --live is supplied."""
import argparse
import asyncio
from pathlib import Path
from unittest.mock import patch

import rotation as rot
from rotation import p, read_ledger

CAP = 80_000_000
TIME = ("First worker start 12:14 on a worker clock running 20 minutes "
        "fast. Acceptance and completion use the reference clock.")
REMAINING = (("change", "candidate"), ("keep", "candidate"), ("keep", "base"),
             ("unknown", "base"), ("unknown", "candidate"), ("clock", "candidate"), ("clock", "base"))
UNKNOWN_SHA = "e094fad9baa9f23340db8aa23cbe9137d6f1e32443ee7e480c0ed0e4f9e167a1"


def boundary(root):
    rot.settled(root)
    failed = root / "measured"
    log = failed / "ledger.jsonl"
    assert p.digest(log) == UNKNOWN_SHA
    a, b = read_ledger(log)
    assert a["stage"] == "reserved" and b["stage"] == "unknown" and b["kind"] == "RemoteDisconnected"
    assert a["wire_sha"] == b["wire_sha"] and a["reserve"] == 2_405_400
    assert a["session"] == b["session"] == "change-base" and a["index"] == b["index"] == 0
    assert all(f"{case}-{arm}" != a["session"] for case, arm in REMAINING)
    record = p.load_json(failed / "change-base/record.json")
    row = record["records"][-1]
    assert len(row["requests"]) == 1 and not row["answer"] and row["failures"] == ["provider_transport"]
    u, = row["usage"]
    assert u["attempts"] == 1 and u["retries"] == 0 and u["input_tokens"] is None
    assert u["output_tokens"] is None and u["cached_input_tokens"] is None
    return rot.USED + a["reserve"]


class Fresh:
    """Verify the channel *after* local history, before reservation and before every POST."""
    def __init__(self, root, env_file, used):
        self.root = root
        self.settings = env_file
        self.used = used
        self.journal = root / "ledger.jsonl"
        self.journal.touch(exist_ok=False)
        self.seen = {("change-base", 0)}
        self.project = None

    def request(self, name, index, q, token):
        import connection
        from transport import VerifiedConnection

        key = (name, index)
        assert key not in self.seen and index < rot.STEPS
        assert any(f"{case}-{arm}" == name for case, arm in REMAINING)
        check = self.root / ("channel-" + name + "-" + str(index))
        check.mkdir()
        with patch.object(connection, "Connection", VerifiedConnection):
            relay = connection.PersistentRelay(self.settings, check, self.used)
        try:
            project = relay.headers["OpenAI-Project"]
            if self.project is None:
                self.project = project
            assert self.project == project
            relay.journal = self.journal
            relay.seen.update(self.seen)
            self.seen.add(key)
            raw = relay.request(name, index, q, token)
            assert not relay.blocked and relay.used <= CAP
            self.used = relay.used
            return raw
        finally:
            relay.close()


async def main(args):
    root = args.work.resolve(strict=True)
    binaries = {key: getattr(args, key).resolve(strict=True) for key in ("base", "candidate")}
    rot.verify(root/"dry", binaries)
    clock = root / "clock-pair"
    if not args.live:
        clock.mkdir()
        with patch.dict(rot.CHANGES, clock=TIME):
            await asyncio.gather(*(rot.run(clock, arm, binary, "clock") for arm, binary in binaries.items()))
        with patch.object(rot, "CHANGES", {"clock": TIME}):
            rot.verify(clock, binaries)
        return
    with patch.object(rot, "CHANGES", {"clock": TIME}):
        rot.verify(clock, binaries)
    used = boundary(root)
    actual = root / "remaining"
    actual.mkdir()
    relay = Fresh(actual, args.env_file, used)
    with patch.object(rot, "CEILING", CAP), patch.dict(rot.CHANGES, clock=TIME):
        for case, arm in REMAINING:
            await rot.run(actual, arm, binaries[arm], case, relay)


if __name__ == "__main__":
    if not __debug__:
        raise RuntimeError("enable assertions")
    cli = argparse.ArgumentParser()
    for flag in ("--base", "--candidate", "--work"):
        cli.add_argument(flag, type=Path, required=True)
    cli.add_argument("--live", action="store_true")
    cli.add_argument("--env-file", type=Path)
    asyncio.run(main(cli.parse_args()))
