"""One new user-visible fact. No changes to the underlying case, judge or inference budget."""
import argparse
import asyncio
from pathlib import Path
from unittest.mock import patch

import route
import packing_cases as experiment
from live_magpie import charges, previous, settle_new
from packing_cases import ORDER, ROWS, MODES, p


NEW="HX-731：现场的新单在 dispatch/current.txt。现在怎么答复？"


def admitted(work,binary):
    spent=previous(work,binary)
    ledger=work/"measured/ledger.jsonl"
    count=1
    seen=set()
    for case,arm in ORDER:
        name=case+"-"+arm
        folder=ledger.parent/name
        doc=p.load_json(folder/"record.json")
        assert doc["binary"]==p.digest(binary) and len(doc["stages"])==12
        group=charges(ledger,name,doc["stages"][-1])
        for row,e in zip(group,p.load_json(folder/"receipts.json"),strict=True):
            assert row["response"]==e["response"] and e["served"]==route.SERVED and e["provider"]==route.PROVIDER
            assert row["response"] not in seen
            seen.add(row["response"])
            spent+=row["price_upper"]
            count+=1
    assert len(route.journal(ledger))==2*len(seen) and count<route.MAX_CALLS and spent<route.BUDGET
    return spent,count


async def run(args):
    work=args.work.resolve(strict=True)
    binary=args.binary.resolve(strict=True)
    experiment.verify(work/"dry",binary)
    dry=work/"arrive-local"
    with patch.object(experiment,"FOLLOW",NEW):
        if not args.live:
            dry.mkdir()
            for case in ROWS:
                await asyncio.gather(*(experiment.experiment(dry,binary,case,arm) for arm in MODES))
            experiment.verify(dry,binary)
            return
        experiment.verify(dry,binary)
        spent,count=admitted(work,binary)
        listing=route.read_model()
        target=work/"arrive"
        target.mkdir()
        p.write_json(target/"route.json",listing)
        relay=route.Pin(target,spent,count)
        for case,arm in ORDER:
            name=case+"-"+arm
            rows=await experiment.experiment(target,binary,case,arm,relay)
            receipts=settle_new(charges(relay.path,name,rows[-1]))
            p.write_json(target/name/"receipts.json",receipts)
            assert not relay.blocked and relay.used<=route.BUDGET
            print("matched",len(receipts),flush=True)


if __name__=="__main__":
    if not __debug__:
        raise RuntimeError("enable assertions")
    cli=argparse.ArgumentParser()
    for arg in ("--binary","--work"):
        cli.add_argument(arg,type=Path,required=True)
    cli.add_argument("--live",action="store_true")
    asyncio.run(run(cli.parse_args()))
