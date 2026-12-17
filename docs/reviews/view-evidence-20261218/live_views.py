"""Single bounded grant-funded comparison. --live is never implied by local validation."""
import argparse
import asyncio
import json
from pathlib import Path

from view_pairs import HERE, ORDER, MODEL, p, run
from metered import LIMIT, REJECTED, digest, price
from finish_pairs import read_ledger

PREVIOUS = 29_633_580


def confirmed_budget(cache):
    archive = p.load_json(HERE.parent/"investigation-views-20261217"/"accounting.json")
    pair = p.load_json(HERE.parent/"harbor-20261217"/"cold.json")
    hashes = [d["ledger_sha256"] for d in archive]+[d["ledger_sha"] for d in pair["rows"]]
    total = 0
    for sub, expected in zip(("live","pairs","real","suffix","harbor","harbor-last"),hashes,strict=True):
        file = cache/sub/"ledger.jsonl"
        assert digest(file.read_bytes()) == expected
        log = read_ledger(file)
        for a,b in zip(log[::2],log[1::2],strict=True):
            assert a["stage"]=="reserved" and a["wire_sha"]==b["wire_sha"]
            if b["stage"]=="reported":
                assert b["project_match"] and price(b["usage"])["high"]==b["high"]
                total+=b["high"]
            else:
                assert b["stage"] in ("unknown","http_error")
                total+=a["reserve"]
    assert total==PREVIOUS==pair["total_with_reservations"] and REJECTED==7_987_200
    assert LIMIT==60_000_000
    return total


def session(case,enabled):
    return case.lower()+("-fold" if enabled else "-base")


def verify(row, folder):
    stage = "decision" if row["case"]=="Juniper" else "later"
    result=row["stages"][stage]
    native=[e["event"]["event"] for e in read_ledger(folder/stage/"native.jsonl") if e["kind"]=="event"]
    ready=next(e for e in read_ledger(folder/stage/"native.jsonl") if e["kind"]=="session_ready")
    assert ready["resumed_from_checkpoint"] and result["resumed"]
    log=[x for x in read_ledger(folder.parent/"ledger.jsonl") if x["session"]==folder.name]
    assert len(log)==2*len(result["used"])==2*len(result["packets"]) and 0<len(log)<=8
    for i,(a,b,u) in enumerate(zip(log[::2],log[1::2],result["used"],strict=True)):
        assert a["stage"]=="reserved" and b["stage"]=="reported"
        assert a["index"]==b["index"]==i and a["wire_sha"]==b["wire_sha"]
        assert b["models"]==[MODEL] and b["tiers"]==["default"] and b["project_match"]
        assert price(b["usage"])["high"]==b["high"]<=a["reserve"] and b["low"]==b["high"]
        assert u["attempts"]==1 and u["retries"]==0 and u["attempt_accounting"]["fully_reported"]==1
        assert (u["input_tokens"],u["cached_input_tokens"],u["output_tokens"])==(b["input"],b["cached"],b["output"])
    if result["failures"]:
        assert result["failures"]==["run_budget"] and any(e["type"]=="turn_failed" and e["class"]=="run_budget" for e in native)
    else:
        assert result["code"]==0 and any(e["type"]=="turn_completed" for e in native)
    return log[1::2]


async def main(args):
    binary=args.binary.resolve(strict=True)
    used=confirmed_budget(args.previous)
    for case,enabled in ORDER:
        local=p.load_json(args.rehearsal/session(case,enabled)/"record.json")
        assert local["binary"]==p.digest(binary) and local["case"]==case and local["enabled"]==enabled
        assert all(st["code"]==0 and all(st["ok"]) for st in local["stages"].values())
        last=list(local["stages"].values())[-1]
        assert last["packets"][0]["remaining"]==len(last["packets"])==4
    if not args.live:
        print("Six local starts verified. Previous usage and reservations",used/1e7)
        return
    from connection import PersistentRelay
    previous=args.rehearsal.parent/"live"
    if previous.exists():
        assert not (previous/"ledger.jsonl").exists()
        assert all(f.stat().st_size==0 for f in previous.rglob("ledger.jsonl"))
    root=args.rehearsal.parent/"measured"
    root.mkdir()
    relay=PersistentRelay(args.env_file,root,used)
    try:
        for case,enabled in ORDER:
            folder=root/session(case,enabled)
            record=await run(binary,folder,case,enabled,relay=relay)
            verify(record,folder)
            assert record["at_start"]==p.load_json(args.rehearsal/folder.name/"record.json")["at_start"]
            print("closed",folder.name,flush=True)
    finally:
        relay.close()


if __name__=="__main__":
    if not __debug__:
        raise RuntimeError("enable assertions")
    cli=argparse.ArgumentParser()
    cli.add_argument("--binary",type=Path,required=True)
    cli.add_argument("--previous",type=Path,required=True)
    cli.add_argument("--rehearsal",type=Path,required=True)
    cli.add_argument("--env-file",type=Path)
    cli.add_argument("--live",action="store_true")
    asyncio.run(main(cli.parse_args()))
