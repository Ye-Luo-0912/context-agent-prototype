"""Address-only recovery controls, with a new isolated native process per user turn."""
import argparse
import asyncio
from pathlib import Path
from unittest.mock import patch

import suffix_probe as suffix
from reply_cases import HERE, hx, trace, profile, QUERIES, history, p, route, old
from measure_replies import BOUND, LIMIT, charges, settle_new

QUESTIONS={
    "bare":hx.FOLLOW,
    "recall":"HX-731：上次怎么回答的？",
    "different":"HX-731：附件在哪里？",
    "mixed":"HX-731 和 HX-732 怎么样了？",
    "absent":hx.FOLLOW,
    "named":QUERIES["receipt"][0],
}
LIVE=(("bare","lookup"),("recall","tail"),("recall","lookup"))


async def session(root,binary,kind,arm,live=None):
    name=kind+"-"+arm
    folder=root/name
    folder.mkdir()
    project=folder/"p"
    project.mkdir()
    steps=[*trace("bare"),(QUESTIONS[kind],[])]
    total=0
    task=None
    records=[]

    def answer(q):
        nonlocal total
        i=len(requests)
        entry=hx.observe(q,"bare")
        p.write_json(stage/f"q{i}.json",q)
        requests.append(dict(wire=route.digest(route.wire(q)),**entry))
        total+=1
        assert total<=27
        if calls:
            return hx.trial.script(total,[calls[i]])
        if i==0:
            assert not entry["head"] and not entry["serial_any"] and not entry["current"]
            assert bool(entry["refs"])==(arm=="lookup" and kind in ("bare","recall"))
            if entry["refs"]:
                assert len(entry["refs"])==1 and "context_manage" in entry["tools"]
        if live:
            assert (kind,arm) in LIVE and i<hx.STEPS
            with patch.object(route,"BUDGET",LIMIT),patch.object(route,"MAX_CALLS",BOUND):
                return live.forward(name,i,q)
        if i==0 and entry["refs"]:
            return hx.trial.script(total,[("context_manage",dict(op="fetch",item_id=entry["refs"][0]))])
        return hx.trial.script(total,[old.final("Recorded.","Local control.")])

    with hx.diagnose(answer) as (nonce,url):
        for k,(question,calls) in enumerate(steps):
            stage=folder/str(k)
            stage.mkdir()
            if 1<=k<=10:
                topic=old.TOPICS[k-1]
                hx.trial.base.g.notes.place(project,f"checks/{k}.txt","".join(
                    f"{topic} checklist {n:02d} passed. Inspection receipt {k:02d}-{n:02d}. All recorded fields were present.\n"
                    for n in range(40)))
            if not calls and kind!="recall":
                hx.trial.base.g.notes.place(project,hx.SITE,hx.ROWS["bare"]+"\n")
            mode="plain" if k==0 and kind=="absent" else "marked"
            cfg=profile(folder,project,url,mode,27)
            hashes=old.old.sources(project)
            requests=[]
            turn=await p.native_turn(binary,stage,project,cfg,nonce,"exhibit",question,hx.allow,expected_task=task)
            if task:
                assert turn["task_id"]==task and turn["ready"]["resumed_from_checkpoint"]
            task=turn["task_id"]
            row=hx.record(turn,requests)
            row["hashes"]=hashes
            assert hashes==old.old.sources(project)
            records.append(row)
            p.write_json(folder/"record.json",dict(binary=p.digest(binary),stages=records,limit=27))
            if calls:
                assert row["answers"]==[calls[-1][1]["final_answer"]] and all(row["ok"])
                assert all(not info["serial_any"] for info in requests)
            else:
                print(name,len(requests),len(row["answers"]),row["failures"],flush=True)
    return records


def verify(root,binaries):
    results={}
    for arm in binaries:
        for kind in QUESTIONS:
            name=kind+"-"+arm
            folder=root/"address-probe"/name
            rec=p.load_json(folder/"record.json")
            assert rec["binary"]==p.digest(binaries[arm]) and len(rec["stages"])==12
            row=rec["stages"][-1]
            first=row["requests"][0]
            assert row["answers"] and not row["failures"] and not first["head"] and not first["serial_any"]
            assert sum(x.endswith(suffix.TAIL) for x in history(p.load_json(folder/"11/q0.json")))==(10 if kind=="absent" else 11)
            expected=arm=="lookup" and kind in ("bare","recall")
            assert bool(first["refs"])==expected
            if expected:
                assert all(row["ok"]) and row["requests"][1]["fetch_full"] and row["requests"][1]["serial_tool"]
            results[name]=dict(locator=bool(first["refs"]),tool="context_manage" in first["tools"],
                               fetched=row["requests"][-1]["fetch_full"])
    return results


async def main(args):
    root=args.work.resolve(strict=True)
    binaries={k:getattr(args,k).resolve(strict=True)for k in ("lookup","tail")}
    if not args.live:
        local=root/"address-probe"
        local.mkdir()
        for kind in QUESTIONS:
            await asyncio.gather(*(session(local,binaries[a],kind,a) for a in binaries))
        p.write_json(local/"checks.json",verify(root,binaries))
        return
    assert verify(root,binaries)==p.load_json(root/"address-probe/checks.json")
    earlier=p.load_json(HERE/"suffix-measurements.json")
    assert earlier["ledger"]==p.digest(root/"suffix/ledger.jsonl")
    n=earlier["combined"]["requests"]
    assert earlier["maximum_nano"]==LIMIT and n+len(LIVE)*hx.STEPS<=BOUND
    listing=route.read_model()
    actual=root/"address"
    actual.mkdir()
    p.write_json(actual/"route.json",listing)
    relay=route.Pin(actual,earlier["accounted_nano"],n)
    for kind,arm in LIVE:
        name=kind+"-"+arm
        rows=await session(actual,binaries[arm],kind,arm,relay)
        bills=settle_new(charges(relay.path,name,rows[-1]))
        p.write_json(actual/name/"receipts.json",bills)
        print("matched",len(bills),flush=True)


if __name__=="__main__":
    if not __debug__:
        raise RuntimeError("enable assertions")
    cli=argparse.ArgumentParser()
    for k in ("--work","--tail","--lookup"):
        cli.add_argument(k,type=Path,required=True)
    cli.add_argument("--live",action="store_true")
    # Shared fixture for both arms. Keep it alive until both local HTTP
    # servers have stopped, including the second arm's fetch callback.
    with patch.dict(hx.ROWS,{"bare":QUERIES["bare"][1]}):
        asyncio.run(main(cli.parse_args()))
