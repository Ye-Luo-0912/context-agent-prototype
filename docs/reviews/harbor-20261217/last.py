"""A separate invocation for the untouched view arm. Never replay the interrupted POST."""
import argparse
import asyncio
import json
from pathlib import Path

from harbor import ProjectRelay, account, digest, read_ledger, price, run, validate_closed


def interrupted(parent):
    folder = parent / "harbor"
    journal = folder / "ledger.jsonl"
    assert digest(journal.read_bytes()) == "a331dccd3563b859094d35db1e7835f06dfb52f8333d28bb05c8d67aaf741c12"
    events = [r["event"]["event"] for r in map(json.loads, (folder/"harbor-base/native.jsonl").read_bytes().splitlines())
              if r["kind"] == "event"]
    assert any(e["type"] == "turn_failed" and e["class"] == "provider_transport" for e in events)
    used = [e["usage"] for e in events if e["type"] == "model_used"]
    rows = read_ledger(journal)
    assert len(rows) == 8 and len(used) == 4
    cost = 0
    for i, (a,b,native) in enumerate(zip(rows[::2], rows[1::2], used, strict=True)):
        assert a["session"] == b["session"] == "harbor-base"
        assert a["wire_sha"] == b["wire_sha"] and a["index"] == b["index"] == i
        if i == 3:
            assert b["stage"] == "unknown" and a["reserve"] == 3198300
            assert native["attempt_accounting"]["fully_reported"] == 0
            assert native["input_tokens"] is None and native["output_tokens"] is None
            cost += a["reserve"]
        else:
            assert b["stage"] == "reported" and b["project_match"] and b["tiers"] == ["default"]
            assert b["models"] == ["gpt-6.3-astra"] and b["high"] == price(b["usage"])["high"]
            assert (native["input_tokens"], native["output_tokens"], native["cached_input_tokens"]) == (
                b["input"], b["output"], b["cached"])
            cost += b["high"]
    assert cost == 3938148
    return cost


async def main(args):
    parent = args.prior.resolve(strict=True)
    binary = args.binary.resolve(strict=True)
    spent, seen = account(parent, binary)
    spent += interrupted(parent)
    seen.update(("harbor-base", i) for i in range(4))
    assert len(seen) == 20 and spent == 26508048
    assert not (parent / "harbor" / "harbor-view").exists()
    if not args.live:
        print("Checked 20 prior decisions and all reservations. No forwarding.")
        return
    root = parent/"harbor-last"
    root.mkdir()
    relay = ProjectRelay(args.env_file, root, spent, seen)
    folder = root / "harbor-view"
    row = await run(binary, folder, "harbor", True, relay)
    validate_closed(folder, row, read_ledger(relay.journal))


if __name__ == "__main__":
    if not __debug__:
        raise RuntimeError("enable assertions")
    cli = argparse.ArgumentParser()
    cli.add_argument("--binary", type=Path, required=True)
    cli.add_argument("--prior", type=Path, required=True)
    cli.add_argument("--env-file", type=Path)
    cli.add_argument("--live", action="store_true")
    asyncio.run(main(cli.parse_args()))
