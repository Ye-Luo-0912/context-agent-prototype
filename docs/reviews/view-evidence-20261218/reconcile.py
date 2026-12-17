"""Reproduce the observed Maple tool sequence and counterexamples without any external calls."""
import argparse
import asyncio
from pathlib import Path
from unittest.mock import patch

import view_pairs as test
from view_pairs import HERE, p

MODES=("same","full","narrow","elsewhere","other_change","late","no_read","superset")


async def probe(binary,root,mode):
    row=next(r for r in p.load_json(HERE/"live.json")["rows"] if r["session"]=="maple-fold")
    doc=next(d for d in p.load_json(HERE/"masked.json") if d["id"]==row["blind"])
    search,write,read,check=row["tools"]
    assert [s["tool"] for s in row["tools"]]==["search.grep","fs.write","fs.read","fs.read"]
    assert [s["decision"] for s in row["tools"]]==[1,2,3,3]
    original=test.plan
    replace=test.replace_venue
    send=test.script

    def replay(*args):
        plans=original(*args)
        reads=[("fs_read",read["args"])]
        source=check["args"].copy()
        if mode=="full":
            source={"path":source["path"]}
        if mode in ("narrow","elsewhere","superset"):
            start,end={"narrow":(58,58),"elsewhere":(20,22),"superset":(55,60)}[mode]
            source.update(start_line=start,end_line=end)
        if mode!="no_read":
            reads.append(("fs_read",source))
        plans["later"]=[[("search_grep",search["args"])],
                        [("fs_write",dict(write["args"],content=doc["body"]))],reads,[]]
        return plans

    invoked=False

    def change(*args):
        nonlocal invoked
        old=replace(*args)
        invoked=True
        if mode=="other_change":
            venue=args[0]/test.TARGETS[1]
            lines=venue.read_text("utf8").splitlines()
            lines[72]="A separate exception now limits capacity to 360."
            venue.write_bytes(("\n".join(lines)+"\n").encode())
        return old

    def during(i,calls):
        if invoked and mode=="late" and i==3:
            (root/"project"/test.TARGETS[1]).write_bytes(b"New restriction after the read.\n")
        return send(i,calls)

    with patch.object(test,"plan",replay),patch.object(test,"replace_venue",change),patch.object(test,"script",during):
        result=await test.run(binary,root,"Maple",True,mode="maple_"+mode)
    last=result["stages"]["later"]
    assert last["file_sha"]==doc["sha"] and all(last["ok"]) and len(last["packets"])==4
    assert last["packets"][0]["directory"]["sources"][1]["source_state"]=="changed"
    assert last["packets"][1]["new"]
    if mode!="other_change":
        assert row["at_start"]==result["at_start"]
    return {"mode":mode,"delivered":bool(last["answers"]),"failures":last["failures"],
            "actions":last["tools"],"receipt":last["file_sha"]}


async def main(args):
    binary=args.binary.resolve(strict=True)
    root=args.work.resolve()
    root.mkdir()
    doc=dict(binary=p.digest(binary),cases=[])
    for mode in (("same",) if args.before else MODES):
        row=await probe(binary,root/mode,mode)
        doc["cases"].append(row)
        p.write_json(root/"summary.json",doc)
        expected=not args.before and mode in ("same","full","superset")
        assert row["delivered"]==expected and row["failures"]==([] if expected else ["run_budget"])


if __name__=="__main__":
    if not __debug__:
        raise RuntimeError("enable assertions")
    parser=argparse.ArgumentParser()
    parser.add_argument("--binary",type=Path,required=True)
    parser.add_argument("--work",type=Path,required=True)
    parser.add_argument("--before",action="store_true")
    asyncio.run(main(parser.parse_args()))
