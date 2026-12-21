"""Verify the later projection separately without mixing it into the earlier blinded sample."""
import argparse
from decimal import Decimal
import json
from pathlib import Path

import inspect_replies as audit
import suffix_probe as tail
from measure_replies import charges, LIMIT, BOUND
from reply_cases import route, p, history, HERE, old

prior=audit.prior


def controls(root,logs,binary):
    aligned=tail.compare(root,binary)
    assert aligned==p.load_json(root/"controls.json")==p.load_json(root/"suffix-local/matches.json")
    shots={c:audit.snapshots(root/"suffix-local"/(c+"-marked"),True) for c in tail.CASES}
    assert all(v['before']>0 and v['after']>0 for v in shots.values())
    assert "Finished" in (logs/"tail-lint.log").read_text("utf-8")
    checks=prior.tests(logs/"tail-tests.log")
    focused=prior.tests(logs/"tail-focus.log")
    assert checks["suites"]==9 and not checks["failed"] and focused["passed"]==3
    fence=p.load_json(root/"suffix-boundaries/checks.json")
    assert fence==p.load_json(root/"boundaries/checks.json")
    return dict(normalized=aligned,checkpoints=shots,boundary=fence,tests=checks,
                focused=focused,binary=p.digest(binary))


def measure(work,binary,provider):
    first=p.load_json(HERE/"measurements.json")
    cumulative,issued=tail.previous(work)
    seen={b["response"] for row in first["cases"].values() for b in row["calls"]}
    assert issued==len(seen)
    sessions=set()
    root=work/"suffix"
    source=root/"ledger.jsonl"
    log=route.journal(source)
    assert len(log)%2==0 and len(log)//2+issued<=BOUND
    assert p.load_json(root/"route.json")==p.load_json(work/"measured/route.json")
    marks=p.load_json(HERE/"suffix-marks.json")
    deck={s["case"]:s for s in p.load_json(HERE/"suffix-answers.json")}
    details={}
    index=0
    for case in tail.CASES:
        name=case+"-marked"
        folder=root/name
        ds=tail.check(folder,case,binary)
        dry=work/"suffix-local"/name
        assert [x["hashes"] for x in ds["stages"]]==[x["hashes"]for x in p.load_json(dry/"record.json")["stages"]]
        old.old.compare([p.load_json(dry/"11/q0.json")],[p.load_json(folder/"11/q0.json")])
        row=ds["stages"][-1]
        assert row["answers"]==deck[case]["answers"]
        charges(source,name,row)
        n=len(row["requests"])
        pairs=list(zip(log[index:index+2*n:2],log[index+1:index+2*n:2],strict=True))
        index+=2*n
        prior.match(pairs,folder/"11",row)
        receipts=p.load_json(folder/"receipts.json")
        calls=[]
        for (a,b),receipt in zip(pairs,receipts,strict=True):
            assert a["session"]==b["session"]==pairs[0][0]["session"]
            sessions.add(a["session"])
            assert b["response"] not in seen and b["response"]==receipt["response"]
            seen.add(b["response"])
            assert cumulative+a["reserve"]<=LIMIT and b["price_upper"]<=a["reserve"]
            cumulative+=b["price_upper"]
            if provider is not None:
                assert route.settle(b,provider)==receipt
                gateway,=[r for r in provider if route.digest(r["response_id"])==b["response"]]
                assert route.digest(gateway["session"])==b["session"] and gateway["handed_on"]=="false"
            assert receipt["served"]==route.SERVED and receipt["provider"]==route.PROVIDER
            assert receipt["effort"]=="low" and not receipt["swapped"]
            assert b["input"]==receipt["fresh"]+receipt["cached"]+receipt["write"]
            assert b["cached"] is None or receipt["cached"]==b["cached"]
            nano=150*receipt["fresh"]+3*receipt["cached"]+600*receipt["output"]
            assert not receipt["write"] and abs(Decimal(receipt["usd"])*10**9-nano)<=1000
            calls.append(dict(receipt,wire=b["wire"],api_cache=b["cached"],catalog_nano=nano,reasoning=b["reasoning"] or 0))
        assert sum(tail.TAIL in m for m in history(p.load_json(folder/"11/q0.json")))==11
        vis=[{k:x[k] for k in ("full","head","current","serial_text","serial_tool","fetch_full","child")}|
             dict(reference=bool(x["refs"])) for x in row["requests"]]
        details[case]=dict(grade=marks[case],calls=calls,tools=prior.actions(row),visible=vis,
                           checkpoints=audit.snapshots(folder,True))
    assert index==len(log) and len(sessions)==len(details)==len(marks)==len(tail.CASES)
    extra=[b for row in details.values() for b in row["calls"]]
    return dict(cases=details,own=prior.summarize(extra),
                cold=prior.summarize([t["calls"][0]for t in details.values()]),
                combined=prior.summarize(extra+[b for row in first["cases"].values()for b in row["calls"]]),
                maximum_nano=LIMIT,accounted_nano=cumulative,ledger=p.digest(source))


def main(args):
    results=measure(args.work,args.logs/"tail.exe",route.supplier() if args.csv_now else None)
    local=dict(windows=controls(args.work,args.logs,args.logs/"tail.exe"),
               ubuntu=controls(args.ubuntu,args.ubuntu,args.ubuntu/"tail"))
    for name,obj in [("suffix-controls",local),("suffix-measurements",results)]:
        dest=HERE/(name+".json")
        if args.write:
            assert args.csv_now and not dest.exists()
            p.write_json(dest,obj)
        assert p.load_json(dest)==obj
        print(name,"verified")


if __name__=="__main__":
    if not __debug__:
        raise RuntimeError("enable assertions")
    cli=argparse.ArgumentParser()
    for flag in ("--work","--logs","--ubuntu"):
        cli.add_argument(flag,type=Path,required=True)
    cli.add_argument("--csv-now",action="store_true")
    cli.add_argument("--write",action="store_true")
    main(cli.parse_args())
