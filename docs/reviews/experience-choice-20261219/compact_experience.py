"""Small independent description comparison, with the original provider budget."""
import argparse
import asyncio
from copy import deepcopy
from pathlib import Path
from unittest.mock import patch

import route
import packing_cases as study
from arrival import NEW, admitted
from live_magpie import charges, settle_new
from packing_cases import old,p

CASES=(("reuse","pull"),("revoke","pull"),("independent","pull"),("reuse","ref"))


def normalize(packet,updated):
    req=deepcopy(packet)
    for tool in req["tools"]:
        if tool["name"]=="context_manage":
            brief=tool.pop("description")
            assert ("fetch reads a body" in brief)==updated
            assert ("inspect shows metadata" in brief)==updated
            schema=tool["parameters"]
            assert ("EXTERNAL CONTEXT" in schema.pop("description"))==updated
            schema["properties"]["item_id"].pop("description")
    return req


def verify(work,binary):
    checks={}
    for case,arm in CASES:
        name=case+"-"+arm
        before=work/"arrive-local"/name
        after=work/"compact-local"/name
        a,b=[p.load_json(t/"record.json") for t in (before,after)]
        assert a["binary"]!=b["binary"]==p.digest(binary) and a["limit"]==b["limit"]
        assert all(x["hashes"]==y["hashes"] for x,y in zip(a["stages"],b["stages"],strict=True))
        row=b["stages"][-1]
        assert all(row["ok"]) and len(row["answers"])==1
        assert row["requests"][-1]["fetch_full"] and not row["requests"][1]["serial_any"]
        pair=[[normalize(p.load_json(root/"11"/f"q{j}.json"),updated) for j in range(2)]
              for root,updated in ((before,False),(after,True))]
        checks[name]=old.old.compare(*pair)
    return checks


def balance(work,base):
    spent,count=admitted(work,base)
    src=work/"arrive"
    start=count
    for case,arm in study.ORDER:
        name=case+"-"+arm
        doc=p.load_json(src/name/"record.json")
        assert doc["binary"]==p.digest(base) and len(doc["stages"])==12
        current=charges(src/"ledger.jsonl",name,doc["stages"][-1])
        for rec,row in zip(current,p.load_json(src/name/"receipts.json"),strict=True):
            assert rec["response"]==row["response"] and not row["swapped"] and row["served"]==route.SERVED
            spent+=rec["price_upper"]
            count+=1
    assert count-start==len(route.journal(src/"ledger.jsonl"))//2
    assert spent<route.BUDGET and count+len(CASES)*study.STEPS<=route.MAX_CALLS
    return spent,count


async def main(args):
    work=args.work.resolve(strict=True)
    binary=args.binary.resolve(strict=True)
    with patch.object(study,"FOLLOW",NEW):
        if not args.live:
            folder=work/"compact-local"
            folder.mkdir()
            await asyncio.gather(*(study.experiment(folder,binary,c,a) for c,a in CASES))
            p.write_json(folder/"comparisons.json",verify(work,binary))
            return
        assert verify(work,binary)==p.load_json(work/"compact-local/comparisons.json")
        spent,count=balance(work,args.base.resolve(strict=True))
        listing=route.read_model()
        folder=work/"compact"
        folder.mkdir()
        p.write_json(folder/"route.json",listing)
        relay=route.Pin(folder,spent,count)
        for case,arm in CASES:
            name=case+"-"+arm
            stages=await study.experiment(folder,binary,case,arm,relay)
            receipts=settle_new(charges(relay.path,name,stages[-1]))
            p.write_json(folder/name/"receipts.json",receipts)
            assert not relay.blocked and relay.used<=route.BUDGET
            print("matched",len(receipts),flush=True)


if __name__=="__main__":
    if not __debug__:
        raise RuntimeError("enable assertions")
    cli=argparse.ArgumentParser()
    for arg in ("--work","--binary","--base"):
        cli.add_argument(arg,type=Path,required=True)
    cli.add_argument("--live",action="store_true")
    asyncio.run(main(cli.parse_args()))
