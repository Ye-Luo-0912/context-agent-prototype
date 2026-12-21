"""Finish only the unforwarded decision(s) in keep-reference. No live traffic by default."""
import argparse
import asyncio
from pathlib import Path
from unittest.mock import patch

import case
import live_recall
import stopped
from case import p

CAP=82_500_000
NORMALIZED=(
    "206a03625e9d2afbd8c9ee67e917c1c483c9de566c54a127440176da6f81099e",
    "44c720a17327272de84a178449d71ae569e88146d7a1f44d6bcea812226b2971",
)


class FinalDecision:
    def __init__(self,work,folder,settings):
        used,self.original,self.response=stopped.audit(work)
        self.rebuilt=[]
        self.folder=folder
        self.count=0
        self.relay=None
        if settings:
            self.relay=live_recall.VerifiedCalls(folder,settings)
            self.relay.used=used
            self.relay.sent.add((stopped.NAME,0))

    def request(self,name,index,q,key):
        assert name==stopped.NAME and self.count==index and index<case.STEPS
        self.count+=1
        if index<2:
            self.rebuilt.append(q)
            digest=case.old.old.compare(self.original[:index+1],self.rebuilt)
            assert digest==NORMALIZED[index]
            if index==0:
                return self.response
            p.write_json(self.folder/"boundary.json",dict(normalized=digest,local=[0],first_forward=index))
        if not self.relay:
            return case.trial.script(27,[case.old.final("Recorded.","Current evidence inspected.")])
        return self.relay.request(name,index,q,key)


async def main(args):
    work=args.work.resolve(strict=True)
    binary=args.candidate.resolve(strict=True)
    live_recall.verify(work,binary)
    assert p.digest(binary)==p.load_json(work/"measured"/stopped.NAME/"record.json")["binary"]
    assert p.digest(binary)=="b4962272aceaac03717f7e6a03158182a10862498952443be3711d9acbd32661"
    if args.live:
        assert args.env_file and p.load_json(work/"last-local/boundary.json")["normalized"]==NORMALIZED[1]
    root=work/("last" if args.live else "last-local")
    root.mkdir()
    boundary=FinalDecision(work,root,args.env_file if args.live else None)
    with patch.object(case,"CAP",CAP),patch.object(live_recall,"CAP",CAP):
        rows=await case.run(root,binary,"keep","reference",boundary)
    assert not rows[-1]["failures"] and len(rows[-1]["answers"])==1
    if args.live:
        charges=case.read_ledger(root/"ledger.jsonl")
        assert len(charges)==2*(len(rows[-1]["usage"])-1)
        assert all(e["session"]==stopped.NAME and 1<=e["index"]<case.STEPS for e in charges)


if __name__=="__main__":
    if not __debug__:
        raise RuntimeError("enable assertions")
    cli=argparse.ArgumentParser()
    cli.add_argument("--candidate",type=Path,required=True)
    cli.add_argument("--work",type=Path,required=True)
    cli.add_argument("--live",action="store_true")
    cli.add_argument("--env-file",type=Path)
    asyncio.run(main(cli.parse_args()))
