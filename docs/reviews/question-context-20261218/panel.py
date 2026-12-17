"""No generation by default. Compare three independent arms, reusing the previous cap."""
import argparse
import asyncio
from pathlib import Path
import sys
from questions import HERE, PRIOR, ORDER, MODEL, ASK, p, run
from live_views import confirmed_budget, verify, read_ledger, LIMIT

CARRIED=40_968_072


def session(case,arm):
    return case.lower()+"-"+arm


def check_history(previous):
    occupied=confirmed_budget(previous/"z17")
    ledger=read_ledger(previous/"ve18"/"measured"/"ledger.jsonl")
    old=p.load_json(PRIOR/"live.json")
    before=[(c["wire_sha"],c["high"]) for row in old["rows"] for c in row["calls"]]
    assert len(ledger)==2*len(before)==48
    for a,b,(wire,cost) in zip(ledger[::2],ledger[1::2],before,strict=True):
        assert a["stage"]=="reserved" and b["stage"]=="reported" and b["project_match"]
        assert a["wire_sha"]==b["wire_sha"]==wire and b["low"]==b["high"]==cost
        occupied+=cost
    assert LIMIT==60000000 and occupied==CARRIED==old["total_with_reservations"]
    return occupied


def local_check(root,binary):
    by_case={}
    for case,arm in ORDER:
        folder=root/"panel"/session(case,arm)
        trial=p.load_json(folder/"record.json")
        assert trial["binary"]==p.digest(binary) and trial["arm"]==arm and trial["case"]==case
        assert by_case.setdefault(case,trial["at_start"])==trial["at_start"]
        assert all(row["code"]==0 and all(row["ok"]) and not row["failures"]
                   for row in trial["stages"].values())
        qs=trial["stages"]["later"]["packets"]
        assert qs[0]["remaining"]==len(qs)==4 and qs[0]["view_available"]
        assert qs[0]["old"]==[arm=="citations" or arm=="question" and case=="Mosaic"]*2
        assert not any(qs[0]["full"]) and qs[0]["new"]==(arm=="question")
        assert all(qs[1]["full"]) and qs[1]["new"]
    return by_case


async def main(args):
    root=args.root.resolve(strict=True)
    binary=args.binary.resolve(strict=True)
    occupied=check_history(root.parent)
    origins=local_check(root,binary)
    print("Matched source histories, free room in USD", (LIMIT-occupied)/1e7,flush=True)
    if not args.live:
        return
    from connection import PersistentRelay
    measured=root/"measured"
    measured.mkdir()
    relay=PersistentRelay(args.env_file,measured,occupied)
    try:
        for case,arm in ORDER:
            folder=measured/session(case,arm)
            row=await run(binary,folder,case,arm,relay=relay)
            verify(row,folder)
            assert row["at_start"]==origins[case]
            print("closed",folder.name,flush=True)
    finally:
        relay.close()


if __name__=="__main__":
    if not __debug__:
        raise RuntimeError("enable assertions")
    cli=argparse.ArgumentParser()
    cli.add_argument("--root",type=Path,required=True)
    cli.add_argument("--binary",type=Path,required=True)
    cli.add_argument("--live",action="store_true")
    cli.add_argument("--env-file",type=Path)
    asyncio.run(main(cli.parse_args()))
