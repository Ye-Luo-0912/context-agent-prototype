"""No generation by default. Compare three independent arms, reusing the previous cap."""
import argparse
import asyncio
from pathlib import Path
from hashlib import sha256
from questions import HERE, PRIOR, ORDER, MODEL, ASK, p, run
from live_views import confirmed_budget, verify as verify_usage, read_ledger, LIMIT

CARRIED=40_968_072


def verify(row, folder):
    # Do not infer a resume from the folder name. Bind the terminal command
    # to the focus task in the first process and the native checkpoint.
    seed=next(e["event"]["event"]["task_id"] for e in read_ledger(folder/"prepare/native.jsonl")
              if e["kind"]=="event" and e["event"]["event"]["type"]=="focus_changed")
    for stage in ("decision","later"):
        ready=next(e for e in read_ledger(folder/stage/"native.jsonl") if e["kind"]=="session_ready")
        assert ready["resumed_from_checkpoint"] and ready["snapshot"]["focus_task_id"]==seed
    result={**row["stages"]["later"], "resumed":ready["resumed_from_checkpoint"]}
    return verify_usage({**row,"stages":{"later":result}},folder)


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
    measured=root/"measured"
    jobs=ORDER
    seen=set()
    if args.tail:
        ledger=measured/"ledger.jsonl"
        folder=measured/"quarry-names"
        rec=folder/"record.json"
        assert sha256(ledger.read_bytes()).hexdigest()=="6d03c10567e01fcf0ce376ff815947345459a548524653eddc3adffcf5abc829"
        assert sha256(rec.read_bytes()).hexdigest()=="c25946186b03a81e9217fe05fce864bf7d8fb1fc138e82d9ecb1a79ff577c71b"
        first=p.load_json(rec)
        assert first["at_start"]==origins["Quarry"] and first["binary"]==p.digest(binary)
        reports=verify(first,folder)
        assert len(reports)==4 and len(read_ledger(ledger))==8
        occupied+=sum(t["high"] for t in reports)
        seen.update((t["session"],t["index"]) for t in reports)
        assert len(seen)==4
        jobs=ORDER[1:]
        assert all(not (measured/session(case,arm)).exists() for case,arm in jobs)
        measured=measured/"continuation"
        print("Verified first four receipts. Remaining arms",len(jobs))
    if not args.live:
        return
    from connection import PersistentRelay
    measured.mkdir()
    relay=PersistentRelay(args.env_file,measured,occupied)
    relay.seen.update(seen)
    try:
        for case,arm in jobs:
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
    cli.add_argument("--tail",action="store_true")
    cli.add_argument("--env-file",type=Path)
    asyncio.run(main(cli.parse_args()))
