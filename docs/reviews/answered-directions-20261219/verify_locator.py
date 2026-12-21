"""Offline check of the address experiment, including exact native receipts and prior exposure."""
import argparse
from decimal import Decimal
from pathlib import Path
import json

from locator import LIVE, QUESTIONS, verify
from measure_replies import LIMIT,BOUND,charges
from reply_cases import HERE,hx,p,route,history,QUERIES
from suffix_probe import TAIL
from inspect_replies import snapshots,prior
from check_experience import events as recorded_events,tool_rows


def check_session(folder,binary,kind):
    record=p.load_json(folder/"record.json")
    assert record["binary"]==p.digest(binary) and record["limit"]==27
    rows=record["stages"]
    assert len(rows)==12
    assert rows[0]["answers"]==[hx.ORIGINAL]
    assert all(not req["serial_any"] for row in rows[:-1] for req in row["requests"])
    assert all(hx.SITE not in row["hashes"] for row in rows[:-1])
    last=rows[-1]
    assert (hx.SITE in last["hashes"])==(kind!="recall")
    assert last["hashes"]==hx.old.old.sources(folder/"p")
    assert all(hx.SERIAL not in (folder/"p"/f).read_text("utf8") for f in last["hashes"])
    _,task=recorded_events(folder/"0",None)
    events,_=recorded_events(folder/"11",task)
    hdr=[e for e in events if e["type"]=="context_consumed"]
    assert len(hdr)==len(last["usage"])
    assert [e["context"] for e in events if e["type"]=="model_dispatch_recorded_v1"]==[e["ack"] for e in hdr]
    assert last["answers"]==[x["content"] for x in events if x["type"]=="assistant_message"]
    initial=last["requests"][0]
    assert not initial["serial_any"] and not initial["head"] and not initial["notice"]
    q0=p.load_json(folder/"11/q0.json")
    assert q0["input"][-1]["content"]==QUESTIONS[kind]
    assert len(history(q0))==11 and all(x.endswith(TAIL)for x in history(q0))
    for ref in initial["refs"]:
        assert ref in hdr[0]["ack"]["external_item_ids"] and ref not in hdr[0]["ack"]["item_ids"]
    verified_fetch=False
    for j,info in enumerate(last["requests"]):
        q=p.load_json(folder/"11"/f"q{j}.json")
        assert info["wire"]==route.digest(route.wire(q))
        for name,args,text in tool_rows(q):
            if name=="context_manage" and args.get("op")=="fetch" and hx.ORIGINAL in text:
                verified_fetch |= args.get("item_id","").split("/")[-1] in initial["refs"]
    return dict(address=bool(initial["refs"]),fetch_available="context_manage" in initial["tools"],
                offered_id_fetched=verified_fetch,site_read=any(x["current"]for x in last["requests"]),
                checked=snapshots(folder,True),tools=prior.actions(last))


def local(work,logs,windows):
    paths={k:logs/(k+".exe" if windows else k) for k in ("lookup","tail")}
    result=verify(work,paths)
    assert result==p.load_json(work/"address-probe/checks.json")
    assert "Finished" in (logs/"lookup-lint.log").read_text("utf8")
    return dict(cases=result,focus=prior.tests(logs/"lookup-focus.log"),
                tests=prior.tests(logs/"lookup-tests.log"),binary=p.digest(paths["lookup"]))


def live(work,logs,external):
    previous=p.load_json(HERE/"suffix-measurements.json")
    assert previous["ledger"]==p.digest(work/"suffix/ledger.jsonl")
    spent=previous["accounted_nano"]
    first=p.load_json(HERE/"measurements.json")
    all_bills=[b for group in (first,previous) for row in group["cases"].values() for b in row["calls"]]
    ids={v["response"] for v in all_bills}
    assert len(ids)==len(all_bills)==previous["combined"]["requests"]==36
    root=work/"address"
    assert p.load_json(root/"route.json")["id"]==route.MODEL
    ledger=route.journal(root/"ledger.jsonl")
    cases={}
    pos=0
    sessions=set()
    for kind,arm in LIVE:
        name=kind+"-"+arm
        folder=root/name
        sample=check_session(folder,logs/(arm+".exe"),kind)
        assert sample["address"]==(arm=="lookup")
        rows=p.load_json(folder/"record.json")["stages"]
        before=p.load_json(work/"address-probe"/name/"record.json")["stages"]
        assert [r["hashes"]for r in rows]==[r["hashes"]for r in before]
        hx.old.old.compare([p.load_json(folder/"11/q0.json")],[p.load_json(work/"address-probe"/name/"11/q0.json")])
        row=rows[-1]
        charges(root/"ledger.jsonl",name,row)
        n=len(row["requests"])
        pairs=list(zip(ledger[pos:pos+2*n:2],ledger[pos+1:pos+2*n:2],strict=True))
        pos+=2*n
        prior.match(pairs,folder/"11",row)
        calls=[]
        for (a,b),bill in zip(pairs,p.load_json(folder/"receipts.json"),strict=True):
            assert spent+a["reserve"]<=LIMIT and b["price_upper"]<=a["reserve"]
            spent+=b["price_upper"]
            assert b["response"]==bill["response"] and b["response"] not in ids
            ids.add(b["response"])
            sessions.add(b["session"])
            assert a["session"]==b["session"]==pairs[0][0]["session"]
            assert bill["effort"]=="low" and not bill["swapped"] and bill["served"]==route.SERVED
            if external is not None:
                assert route.settle(b,external)==bill
                magpie,=[e for e in external if route.digest(e["response_id"])==b["response"]]
                assert route.digest(magpie["session"])==b["session"] and magpie["handed_on"]=="false"
            nano=150*bill["fresh"]+3*bill["cached"]+600*bill["output"]
            assert not bill["write"] and abs(Decimal(bill["usd"])*10**9-nano)<=1000
            calls.append(dict(bill,wire=b["wire"],api_cache=b["cached"],catalog_nano=nano,reasoning=b["reasoning"]or 0))
        cases[name]=dict(sample,calls=calls,answers=row["answers"])
    assert pos==len(ledger) and len(sessions)==3 and len(ids)<=BOUND
    new=[b for row in cases.values()for b in row["calls"]]
    return dict(cases=cases,ledger=p.digest(root/"ledger.jsonl"),own=prior.summarize(new),
                combined=prior.summarize(all_bills+new),accounted_nano=spent,maximum_nano=LIMIT)


if __name__=="__main__":
    if not __debug__:
        raise RuntimeError("enable assertions")
    parser=argparse.ArgumentParser()
    for field in ("--work","--logs","--ubuntu"):
        parser.add_argument(field,type=Path,required=True)
    parser.add_argument("--write",action="store_true")
    parser.add_argument("--csv-now",action="store_true")
    args=parser.parse_args()
    win=local(args.work,args.logs,True)
    linux=local(args.ubuntu,args.ubuntu,False)
    assert win["cases"]==linux["cases"] and not win["tests"]["failed"] and not linux["tests"]["failed"]
    data=dict(windows=win,ubuntu=linux,measured=live(args.work,args.logs,route.supplier() if args.csv_now else None))
    dest=HERE/"locator-results.json"
    if args.write:
        assert args.csv_now and not dest.exists()
        p.write_json(dest,data)
    assert p.load_json(dest)==data
    print("lookup verified")
