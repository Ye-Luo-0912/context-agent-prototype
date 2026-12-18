"""Same status text after the user body. Only compare copies, never rewrite live requests."""
import argparse
import asyncio
from copy import deepcopy
from pathlib import Path
from unittest.mock import patch

import reply_cases as base
from reply_cases import p, hx, old, route, config, trace, HERE, QUERIES, history
from measure_replies import LIMIT, BOUND, charges, settle_new

TAIL="\n[assistant replied]"
CASES=("receipt","standing","reuse","redo","bare")


def check(folder,case,binary):
    doc=p.load_json(folder/"record.json")
    assert doc["binary"]==p.digest(binary) and doc["limit"]==27
    assert len(doc["stages"])==12
    previous=[]
    task=None
    for k,(text,calls) in enumerate([*trace(case),(QUERIES[case][0],[])]):
        row=doc["stages"][k]
        stage=folder/str(k)
        events=route.journal(stage/"native.jsonl")
        ready,=[r for r in events if r["kind"]=="session_ready"]
        ev=[e["event"]["event"] for e in events if e["kind"]=="event"]
        if not k:
            task=next(e["task_id"] for e in ev if e["type"]=="focus_changed")
        else:
            assert ready["resumed_from_checkpoint"] and ready["snapshot"]["focus_task_id"]==task
        assert [e["content"] for e in ev if e["type"]=="assistant_message"]==row["answers"]
        if calls:
            assert row["answers"]==[calls[-1][1]["final_answer"]]
            assert [(c["name"].replace(".","_"),c["arguments"])for c in row["calls"]]==calls
        for i,entry in enumerate(row["requests"]):
            q=p.load_json(stage/f"q{i}.json")
            assert route.digest(route.wire(q))==entry["wire"]
            if not entry["child"]:
                assert history(q)==previous
                assert all(TAIL not in m.get("content","") for m in q["input"] if m.get("role")=="system")
            if k<11 or i==0:
                assert not entry["serial_any"] and not entry["head"]
            if not i:
                assert q["input"][-1]["content"]==text
        if calls:
            barrier,=[e for e in ev if e["type"]=="runtime_commit_barrier" and e["kind"]=="turn"]
            source,=[e for e in ev if e["type"]=="user_message_accepted" and e["lifecycle"]=="applied"
                     and e["turn_id"]==barrier["turn"]["turn_id"]]
            assert source["task_id"]==barrier["turn"]["task_id"]==task
            previous.append(f"[user input {source['input_id']}]\n{text}"+TAIL)
    return doc


def compare(root,binary):
    comparisons={}
    for case in CASES:
        folder=root/"suffix-local"/(case+"-marked")
        rec=check(folder,case,binary)
        assert all(not r["failures"] and all(r["ok"]) for r in rec["stages"])
        before=root/"dry"/(case+"-plain")
        assert [v["hashes"]for v in rec["stages"]]==[v["hashes"]for v in p.load_json(before/"record.json")["stages"]]
        pairs=[]
        for loc in (before,folder):
            arr=[]
            for n in range(2):
                packet=deepcopy(p.load_json(loc/"11"/f"q{n}.json"))
                if loc==folder:
                    for m in packet["input"]:
                        if m.get("role")=="user" and m["content"].startswith("[user input "):
                            assert m["content"].endswith(TAIL)
                            m["content"]=m["content"].removesuffix(TAIL)
                arr.append(packet)
            pairs.append(arr)
        comparisons[case]=old.old.compare(*pairs)
    return comparisons


def previous(work):
    frozen=p.load_json(HERE/"measurements.json")
    path=work/"measured/ledger.jsonl"
    assert p.digest(path)==frozen["ledger"] and frozen["maximum_nano"]==LIMIT
    log=route.journal(path)
    assert len(log)==2*frozen["total"]["requests"] and len(log)//2+hx.STEPS*len(CASES)<=BOUND
    assert sum(e["price_upper"] for e in log[1::2])==frozen["accounted_nano"]
    return frozen["accounted_nano"],len(log)//2


async def main(args):
    root=args.work.resolve(strict=True)
    binary=args.binary.resolve(strict=True)
    if not args.live:
        local=root/"suffix-local"
        local.mkdir()
        for case in CASES:
            with config(case):
                await hx.experiment(local,binary,case,"marked")
        p.write_json(local/"matches.json",compare(root,binary))
        return
    assert compare(root,binary)==p.load_json(root/"suffix-local/matches.json")
    used,n=previous(root)
    listing=route.read_model()
    live=root/"suffix"
    live.mkdir()
    p.write_json(live/"route.json",listing)
    with patch.object(route,"BUDGET",LIMIT),patch.object(route,"MAX_CALLS",BOUND):
        relay=route.Pin(live,used,n)
        for case in CASES:
            with config(case):
                name=case+"-marked"
                rows=await hx.experiment(live,binary,case,"marked",relay)
                receipts=settle_new(charges(relay.path,name,rows[-1]))
                p.write_json(live/name/"receipts.json",receipts)
                check(live/name,case,binary)
                assert not relay.blocked and relay.used<=LIMIT
                print("matched",len(receipts),flush=True)


if __name__=="__main__":
    if not __debug__:
        raise RuntimeError("enable assertions")
    cli=argparse.ArgumentParser()
    for flag in ("--work","--binary"):
        cli.add_argument(flag,type=Path,required=True)
    cli.add_argument("--live",action="store_true")
    asyncio.run(main(cli.parse_args()))
