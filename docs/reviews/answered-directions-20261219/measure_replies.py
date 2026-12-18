"""New explicit Magpie 1214 sessions. No online generation without --live."""
import argparse
import asyncio
from pathlib import Path
from unittest.mock import patch

from reply_cases import ORDER, config, hx, p, route, verify, check_history
from live_magpie import charges, settle_new

LIMIT=200_000_000
BOUND=len(ORDER)*hx.STEPS


def preflight(root,binary):
    controls=verify(root,binary)
    assert p.load_json(root/"controls.json")==controls
    return route.read_model()


async def main(args):
    work=args.work.resolve(strict=True)
    binary=args.binary.resolve(strict=True)
    listing=preflight(work,binary)
    if not args.live:
        print("ready",listing["id"])
        return
    root=work/"measured"
    root.mkdir()
    p.write_json(root/"route.json",listing)
    with patch.object(route,"BUDGET",LIMIT),patch.object(route,"MAX_CALLS",BOUND):
        relay=route.Pin(root)
        for case,mode in ORDER:
            with config(case):
                name=case+"-"+mode
                rows=await hx.experiment(root,binary,case,mode,relay)
                group=charges(relay.path,name,rows[-1])
                receipts=settle_new(group)
                p.write_json(root/name/"receipts.json",receipts)
                assert not relay.blocked and relay.used<=LIMIT
                check_history(root/name,case,mode,binary)
                print("matched",len(receipts),flush=True)


if __name__=="__main__":
    if not __debug__:
        raise RuntimeError("enable assertions")
    cli=argparse.ArgumentParser()
    for k in ("--binary","--work"):
        cli.add_argument(k,type=Path,required=True)
    cli.add_argument("--live",action="store_true")
    asyncio.run(main(cli.parse_args()))
