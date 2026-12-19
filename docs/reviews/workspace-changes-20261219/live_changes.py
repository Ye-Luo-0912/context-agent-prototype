"""Only --live generates paid responses. Originals remain in independent fresh directories."""
import argparse
import asyncio
from pathlib import Path
from unittest.mock import patch

from changes import CAP, ORDER, LIMIT, route, p, session
from live_magpie import charges, settle_new
from native_changes import inspect_session, verify

BOUND=LIMIT*len(ORDER)


async def run(args):
    root=args.work.resolve(strict=True)
    binary=args.binary.resolve(strict=True)
    control=verify(root,binary)
    if not args.live:
        print("local control verified",len(control["results"]))
        return
    listing=route.read_model()
    actual=root/"measured"
    actual.mkdir()
    p.write_json(actual/"route.json",listing)
    with patch.object(route,"BUDGET",CAP),patch.object(route,"MAX_CALLS",BOUND):
        relay=route.Pin(actual)
        for kind,mode in ORDER:
            name=kind+"-"+mode
            rows=await session(actual,binary,kind,mode,relay)
            receipts=settle_new(charges(relay.path,name,rows[-1]))
            p.write_json(actual/name/"receipts.json",receipts)
            assert not relay.blocked and relay.used<=CAP
            inspect_session(actual,binary,kind,mode,live=True)
            print("matched",len(receipts),flush=True)


if __name__=="__main__":
    if not __debug__:
        raise RuntimeError("enable assertions")
    cli=argparse.ArgumentParser()
    for field in ("--binary","--work"):
        cli.add_argument(field,type=Path,required=True)
    cli.add_argument("--live",action="store_true")
    asyncio.run(run(cli.parse_args()))
