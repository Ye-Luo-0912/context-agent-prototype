"""Only the six arms with no previous generation. Never POST the old change case."""
import argparse
import asyncio
from contextlib import contextmanager
from pathlib import Path
from unittest.mock import patch
import remaining as ext
import rotation as rot

CASES = tuple(job for job in ext.REMAINING if job[0] != "change")
PREFIX = "fa2eaa44bccd5b55621756bc210519f231d3c6e0e8963c56b6e6289832c284f2"
inspect_old = rot.inspect_packet
loopback_old = rot.trial.loopback


def billed(root):
    used = ext.boundary(root)
    first = root / "remaining"
    ledger = first / "ledger.jsonl"
    assert rot.p.digest(ledger) == PREFIX
    a, b = rot.read_ledger(ledger)
    assert a["stage"] == "reserved" and b["stage"] == "reported"
    assert a["session"] == b["session"] == "change-candidate" and a["wire_sha"] == b["wire_sha"]
    assert b["project_match"] and b["models"] == [rot.trial.MODEL]
    assert b["high"] == b["low"] == rot.metered.price(b["usage"])["high"] == 400540
    row = rot.p.load_json(first/"change-candidate/record.json")["records"][-1]
    sent, stopped = row["usage"]
    assert sent["input_tokens"] == b["input"] and sent["output_tokens"] == b["output"]
    assert not row["answer"] and stopped["input_tokens"] is None and stopped["output_tokens"] is None
    assert row["failures"] == ["provider_transport"]
    assert len(list(first.glob("channel-*"))) == 1 and len(row["requests"]) == 1
    assert not (first/"change-candidate/12/q1.json").exists()
    return used + b["high"]


def observe(packet):
    # Only text-bearing user packets describe historical context. Keep
    # opaque reasoning and multipart content completely out of this metric.
    view = [m for m in packet["input"] if m.get("role") == "user" and isinstance(m.get("content"), str)]
    info = inspect_old({**packet, "input": view})
    info["bytes"] = len(rot.json.dumps(packet, ensure_ascii=False).encode())
    info["non_text_fields"] = sum(not isinstance(m.get("content", ""), str) for m in packet["input"])
    return info


@contextmanager
def diagnose(handle):
    def capture(q):
        try:
            return handle(q)
        except Exception as ex:
            import traceback
            print("stopped", type(ex).__name__, [(Path(t.filename).name,t.lineno)
                                                for t in traceback.extract_tb(ex.__traceback__)], flush=True)
            raise
    with loopback_old(capture) as value:
        yield value


async def finish(args):
    root = args.work.resolve(strict=True)
    binaries = {k: getattr(args, k).resolve(strict=True) for k in ("base", "candidate")}
    rot.verify(root/"dry", binaries)
    with patch.object(rot, "CHANGES", {"clock": ext.TIME}):
        rot.verify(root/"clock-pair", binaries)
    used = billed(root)
    assert used == 68_254_028 and len(CASES) == 6
    if not args.live:
        return
    actual = root/"pairs"
    actual.mkdir()
    relay = ext.Fresh(actual, args.env_file, used)
    relay.seen.update(("change-candidate", i) for i in range(rot.STEPS))
    with (patch.object(rot, "CEILING", ext.CAP), patch.dict(rot.CHANGES, clock=ext.TIME),
          patch.object(rot, "inspect_packet", observe), patch.object(rot.trial, "loopback", diagnose)):
        for case, arm in CASES:
            assert case in ("keep", "unknown", "clock")
            await rot.run(actual, arm, binaries[arm], case, relay)


if __name__ == "__main__":
    if not __debug__:
        raise RuntimeError("enable assertions")
    cli = argparse.ArgumentParser()
    for flag in ("--base", "--candidate", "--work"):
        cli.add_argument(flag, type=Path, required=True)
    cli.add_argument("--live", action="store_true")
    cli.add_argument("--env-file", type=Path)
    asyncio.run(finish(cli.parse_args()))
