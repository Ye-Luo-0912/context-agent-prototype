"""Real traffic is opt-in. One fresh group, never resume used inference slots."""
import argparse
import asyncio
from pathlib import Path
from time import sleep

import route
from packing_cases import experiment, verify, ORDER, ORIGIN, p, STEPS


def previous(root,binary):
    origin=root/"origin"
    assert ORIGIN["ledger"]==p.digest(origin/"ledger.jsonl")
    assert p.load_json(origin/"record.json")["binary"]==p.digest(binary)
    a,b=route.journal(origin/"ledger.jsonl")
    assert a["state"]=="reserved" and a["wire"]==b["wire"]==ORIGIN["wire"]
    assert b["state"]=="reported" and b["price_upper"]<=a["reserve"]
    assert ORIGIN["receipt"]==route.settle(b,route.supplier())
    return b["price_upper"]


def charges(path,name,stage):
    data=[e for e in route.journal(path) if e["name"]==name]
    assert len(data)==2*len(stage["requests"]) and data
    main=[]
    for i,(a,b,info) in enumerate(zip(data[::2],data[1::2],stage["requests"],strict=True)):
        assert a["index"]==b["index"]==i and a["state"]=="reserved" and b["state"]=="reported"
        assert a["wire"]==b["wire"]==info["wire"]
        if not info["child"]:
            main.append(b)
    for u,b in zip(stage["usage"],main,strict=True):
        assert u["attempts"]==1 and u["retries"]==0 and u["attempt_accounting"]["fully_reported"]==1
        assert (u["input_tokens"],u["output_tokens"],u["cached_input_tokens"])==(b["input"],b["output"],b["cached"])
    return data[1::2]


def settle_new(packets):
    # Only retry the local CSV read if a row has not yet been indexed.
    for i in range(3):
        rows=route.supplier()
        try:
            receipts=[route.settle(x,rows) for x in packets]
            break
        except ValueError:
            if i==2:
                raise
            sleep(2)
    assert all(r["effort"]=="low" for r in receipts)
    return receipts


async def run(args):
    binary=args.binary.resolve(strict=True)
    root=args.work.resolve(strict=True)
    verify(root/"dry",binary)
    listing=route.read_model()
    spent=previous(root,binary)
    if not args.live:
        print("ready",listing["id"],spent,flush=True)
        return
    actual=root/"measured"
    actual.mkdir()
    p.write_json(actual/"route.json",listing)
    relay=route.Pin(actual,spent,1)
    for case,arm in ORDER:
        name=case+"-"+arm
        rows=await experiment(actual,binary,case,arm,relay)
        packets=charges(relay.path,name,rows[-1])
        receipts=settle_new(packets)
        p.write_json(actual/name/"receipts.json",receipts)
        assert not relay.blocked and relay.used<=route.BUDGET
        print("matched",len(receipts),flush=True)


if __name__=="__main__":
    if not __debug__:
        raise RuntimeError("enable assertions")
    cli=argparse.ArgumentParser()
    for flag in ("--work","--binary"):
        cli.add_argument(flag,type=Path,required=True)
    cli.add_argument("--live",action="store_true")
    asyncio.run(run(cli.parse_args()))
