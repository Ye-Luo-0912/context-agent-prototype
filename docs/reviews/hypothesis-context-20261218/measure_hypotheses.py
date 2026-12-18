"""Verify earlier reservations and both cold checkpoints. No generation without --live."""
import argparse
import asyncio
import json
from pathlib import Path
import sys
from unittest.mock import patch

from alternatives import HERE, ORDER, MODEL, identity, p, run
sys.path.insert(0,str(HERE.parent/"question-context-20261218"))
import panel
import metered
from live_views import read_ledger

CARRIED=49_647_784


def carried(cache):
    used=panel.check_history(cache)
    root=cache/"qc18"/"measured"
    history=read_ledger(root/"ledger.jsonl")+read_ledger(root/"continuation/ledger.jsonl")
    total=p.load_json(HERE.parent/"question-context-20261218"/"live.json")
    before=[c for z in total["rows"] for c in z["calls"]]
    assert len(before)==22
    for a,b,c in zip(history[::2],history[1::2],before,strict=True):
        assert a["wire_sha"]==b["wire_sha"]==c["wire_sha"]
        assert b["stage"]=="reported" and b["high"]==c["high"]==metered.price(b["usage"])["high"]
        used+=b["high"]
    assert used==total["with_reservations"]==CARRIED and metered.LIMIT==60_000_000
    return used


def local(root,binary):
    sources={}
    for case,flag in ORDER:
        folder=root/"panel1"/identity(case,flag)
        record=p.load_json(folder/"record.json")
        packets=p.load_json(folder/"packets.json")
        assert record["binary"]==p.digest(binary)
        assert record["at_start"]==sources.setdefault(case,record["at_start"])
        assert record["stages"]["cold"]["resumed"] and not record["stages"]["cold"]["failures"]
        assert packets["cold"][0]["remaining"]==3 and not packets["cold"][0]["current"]
        assert packets["cold"][0]["labels"]==[True,flag,flag,flag]
    return sources


def verify(folder):
    info=p.load_json(folder/"record.json")
    events=read_ledger(folder/"cold/native.jsonl")
    seed=next(e["event"]["event"]["task_id"] for e in read_ledger(folder/"seed/native.jsonl")
              if e["kind"]=="event" and e["event"]["event"]["type"]=="focus_changed")
    ready=next(e for e in events if e["kind"]=="session_ready")
    assert ready["resumed_from_checkpoint"] and ready["snapshot"]["focus_task_id"]==seed
    row=info["stages"]["cold"]
    seq=[z for z in read_ledger(folder.parent/"ledger.jsonl") if z["session"]==folder.name]
    assert 0<len(seq)==2*len(row["used"])<=6
    for i,(a,b,u) in enumerate(zip(seq[::2],seq[1::2],row["used"],strict=True)):
        assert a["index"]==b["index"]==i and a["wire_sha"]==b["wire_sha"]
        assert a["stage"]=="reserved" and b["stage"]=="reported"
        assert b["models"]==[MODEL] and b["tiers"]==["default"] and b["project_match"]
        assert a["reserve"]>=b["high"]==b["low"]==metered.price(b["usage"])["high"]
        assert (u["input_tokens"],u["cached_input_tokens"],u["output_tokens"])==(b["input"],b["cached"],b["output"])
        assert (u["attempts"],u["retries"],u["attempt_accounting"]["fully_reported"])==(1,0,1)
    if row["failures"]:
        assert set(row["failures"]).issubset({"run_budget","runtime"})
    return seq[1::2]


async def main(args):
    binary=args.binary.resolve(strict=True)
    root=args.work.resolve(strict=True)
    used=carried(root.parent)
    seeds=local(root,binary)
    print("Remaining USD", (metered.LIMIT-used)/1e7,flush=True)
    if not args.live:
        return
    from connection import PersistentRelay

    class Bounded(PersistentRelay):
        def request(self,session,index,q,token):
            assert session in {identity(*key) for key in ORDER} and 0<=index<3 and len(self.seen)<18
            limit=q["max_output_tokens"]
            assert limit in (512,2048)
            # The optional scoped review has a smaller native output cap.
            # The loopback driver is serial, with one HTTP request in flight.
            with patch.object(metered,"MAX_OUT",limit):
                wire=json.loads(metered.encode(q,MODEL,token))
                assert wire["input"]==q["input"] and wire["tools"]==metered.wire_tools(q["tools"])
                assert wire["max_output_tokens"]==limit
                return super().request(session,index,q,token)

    live=root/"measured"
    live.mkdir()
    relay=Bounded(args.env_file,live,used)
    try:
        for case,flag in ORDER:
            folder=live/identity(case,flag)
            record=await run(binary,folder,case,flag,relay=relay)
            assert seeds[case]==record["at_start"]
            verify(folder)
            print("closed",folder.name,flush=True)
    finally:
        relay.close()


if __name__=="__main__":
    if not __debug__:
        raise RuntimeError("enable assertions")
    cli=argparse.ArgumentParser()
    cli.add_argument("--binary",type=Path,required=True)
    cli.add_argument("--work",type=Path,required=True)
    cli.add_argument("--live",action="store_true")
    cli.add_argument("--env-file",type=Path)
    asyncio.run(main(cli.parse_args()))
