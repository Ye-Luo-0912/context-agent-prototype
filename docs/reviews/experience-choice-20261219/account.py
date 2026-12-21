"""Join final native requests to PinAI receipts. Only --csv-now reads the local Magpie usage DB."""
import argparse
from decimal import Decimal
from pathlib import Path
import json
import re
import sys
from collections import Counter

from check_experience import raw_case, source_receipt, local, p, HERE, NEW, FOLLOW, ORDER
from compact_experience import CASES, normalize, verify as verify_description
from live_magpie import charges
from packing_cases import old, SERIAL, ORIGINAL, ROWS
import route
sys.path.insert(0,str(HERE.parent/"view-evidence-20261218"))
from local_summary import tests


def match(log,root,row,origin=False):
    main=[]
    for i,info in enumerate(row["requests"]):
        a,b=log[i]
        assert a["wire"]==b["wire"]==info["wire"]
        assert a["state"]=="reserved" and b["state"]=="reported"
        q=p.load_json(root/f"q{i}.json")
        wire=route.wire(q)
        assert route.digest(wire)==a["wire"] and len(wire)==a["size"]
        assert (len(wire)+8192)*route.PRICE[0]+route.OUT*route.PRICE[2]==a["reserve"]
        assert b['stop']=="response.completed" and b["model"] in (route.MODEL,route.SERVED)
        assert b["usage"]["total_tokens"]==b["input"]+b["output"]
        if origin or not info["child"]:
            main.append(b)
    for n,b in zip(row["usage"],main,strict=True):
        assert n["attempts"]==n["attempt_accounting"]["fully_reported"]==1 and not n["retries"]
        assert (n["input_tokens"],n["cached_input_tokens"],n["output_tokens"])==(b["input"],b["cached"],b["output"])


def summarize(calls):
    total={key:sum(x[key] for x in calls) for key in ("fresh","cached","write","input","output","reasoning","latency_ms")}
    total["requests"]=len(calls)
    total["missing_cache_details"]=sum(x["api_cache"] is None for x in calls)
    total["usd"]=str(sum(Decimal(x["usd"]) for x in calls))
    total["catalog_nano"]=sum(x["catalog_nano"] for x in calls)
    total["hit_ratio"]=round(total["cached"]/total["input"],6) if total["input"] else None
    return total


def actions(row):
    result=[]
    seen=set()
    lookup_id=set()
    for info in row["requests"]:
        lookup_id.update(info["refs"])
    for action,success in zip(row["calls"],row["ok"],strict=True):
        name=action['name']
        args=action["arguments"]
        key=(name,json.dumps(args,sort_keys=True))
        entry=dict(tool=name,ok=success)
        if name=="context.manage":
            entry["op"]=args.get("op")
            entry["offered_id"]=args.get("item_id","").split("/")[-1] in lookup_id
        if name in ("fs.read","search.grep","context.manage"):
            entry["repeat"]=key in seen
            seen.add(key)
        result.append(entry)
    return result


def groups(rows):
    return {arm:summarize([b for row in rows if row["arm"]==arm for b in row["calls"]]) |
            {"first":summarize([row["calls"][0] for row in rows if row["arm"]==arm])}
            for arm in sorted(set(q["arm"] for q in rows))}


def settle(work,base,revision,external=None):
    price=0
    seen=set()
    sessions={}
    data={}
    all_calls=[]
    for section,order,binary,question in [
        ("origin", [("author","")],base,None),("measured", ORDER,base,FOLLOW),
        ("arrive",ORDER,base,NEW),("compact",CASES,revision,NEW)]:
        root=work/section
        origin=section=="origin"
        listing=p.load_json(root/"route.json")
        assert listing["id"]==route.MODEL
        file=root/"ledger.jsonl"
        log=route.journal(file)
        if not origin:
            prefix="" if section=="measured" else section+"-"
            labels=p.load_json(root/"labels.json")
            deck={s["id"]:s for s in p.load_json(HERE/(prefix+"answers.json"))}
            grades=p.load_json(HERE/(prefix+"marks.json"))
            assert set(labels)==set(deck)==set(grades) and len(deck)==len(order)
        current=[]
        cursor=0
        for case,arm in order:
            name=case if origin else case+"-"+arm
            folder=root if origin else root/name
            doc=p.load_json(folder/"record.json")
            assert doc["binary"]==p.digest(binary)
            if origin:
                row=source_receipt(folder)
                receipts=[p.load_json(HERE/"origin.json")["receipt"]]
            else:
                row=doc["stages"][-1]
                charges(file,name,row)
                receipts=p.load_json(folder/"receipts.json")
            n=len(row["requests"])
            assert n==len(receipts)
            pairs=list(zip(log[cursor:cursor+2*n:2],log[cursor+1:cursor+2*n:2],strict=True))
            cursor+=2*n
            match(pairs, folder/("first" if origin else "11"),row,origin)
            calls=[]
            for i,((a,b),receipt) in enumerate(zip(pairs,receipts,strict=True)):
                assert a["index"]==b["index"]==i and a["name"]==b["name"]==name
                assert a["session"]==b["session"]==sessions.setdefault((section,name),a["session"])
                assert b["response"] not in seen and receipt["response"]==b["response"]
                seen.add(b["response"])
                assert price+a["reserve"]<=route.BUDGET and b["price_upper"]<=a["reserve"]
                price+=b["price_upper"]
                if external is not None:
                    assert route.settle(b,external)==receipt
                    unique,=[e for e in external if route.digest(e['response_id'])==b["response"]]
                    assert route.digest(unique["session"])==a["session"] and unique["handed_on"]=="false"
                assert not receipt["swapped"] and receipt["effort"]=="low"
                assert receipt["served"]==route.SERVED and receipt["provider"]==route.PROVIDER
                assert receipt["input"]==receipt["fresh"]+receipt["cached"]+receipt["write"]==b["input"]
                assert receipt["output"]==b["output"]
                assert b["cached"] is None or receipt["cached"]==b["cached"]
                nano=receipt["fresh"]*150+receipt["cached"]*3+receipt["output"]*600
                assert not receipt["write"] and abs(Decimal(receipt["usd"])*10**9-nano)<=1000
                calls.append(dict(receipt,wire=a["wire"],api_cache=b["cached"],catalog_nano=nano,reasoning=b["reasoning"] or 0))
            all_calls.extend(calls)
            if origin:
                current.append(dict(case=case,arm="origin",calls=calls))
            else:
                label,=[k for k,v in labels.items() if v==name]
                assert deck[label]["case"]==case and deck[label]["answers"]==row["answers"]
                proof=raw_case(folder,question,True)
                current.append(dict(case=case,arm=arm,label=label,grade=grades[label],tools=actions(row),
                                    calls=calls,review_requests=sum(x["child"] for x in row["requests"]),**proof))
        assert cursor==len(log)
        billed=[c for v in current for c in v["calls"]]
        data[section]=dict(rows=current,by_arm=groups(current),total=summarize(billed),journal=p.digest(file))
    assert len(seen)==len(all_calls)<=route.MAX_CALLS and len(set(sessions.values()))==len(sessions)
    return dict(total=summarize(all_calls),sessions=len(sessions),admission_nano=price,cap_nano=route.BUDGET,sections=data)



def controls(work,logs,base,revision):
    original_hash,rows=local(work,base)
    matched=verify_description(work,revision)
    for c,a in CASES:
        name=c+"-"+a
        fixed=raw_case(work/"compact-local"/name,NEW,False)
        assert fixed==rows["arrive-local"][name]
    regression=tests(logs/"tests.log")
    focused=tests(logs/"green.log")
    assert regression["suites"]==8 and not regression["failed"]
    assert focused["passed"]==11 and not focused["failed"]
    assert "Finished" in (logs/"lint.log").read_text("utf8")
    assert "fetch missing" in (logs/"red.log").read_text("utf8")
    return dict(original=original_hash,updated=p.digest(revision),matching=matched,
                cases=rows,tests=regression,focused=focused)


def totals_by_case(data):
    original=data["sections"]["arrive"]["rows"]
    compact=data["sections"]["compact"]["rows"]
    matched=[x for x in original if (x["case"],x["arm"]) in CASES]
    assert len(matched)==len(compact)==4
    totals={}
    for k,rows in (("before",matched),("after",compact)):
        totals[k]=summarize([bill for x in rows for bill in x["calls"]])
        totals[k]["core"]=sum(x["grade"]["core"] for x in rows)
        totals[k]["actions"]=dict(Counter(a.get("op",a["tool"])for x in rows for a in x["tools"]))
    return totals


def main(args):
    root=args.work
    result=settle(root,args.base,args.logs/"candidate.exe",route.supplier() if args.csv_now else None)
    result["description_comparison"]=totals_by_case(result)
    for section in ("measured","arrive","compact"):
        rows=result["sections"][section]["rows"]
        identities=set()
        for row in rows:
            folder=root/section/(row["case"]+"-"+row["arm"])
            raw=p.load_json(folder/"11/q0.json")
            ids=old.old.compare([raw],[raw])
            identities.add(ids)
        assert len(identities)==1
        result["sections"][section]["normalized_first"]=identities.pop()
    win=controls(root,args.logs,args.base,args.logs/"candidate.exe")
    linux=controls(args.ubuntu,args.ubuntu,args.ubuntu/"base",args.ubuntu/"candidate")
    assert win["cases"]==linux.pop("cases")
    for key,value in (("measurements",result),("controls",dict(windows=win,ubuntu=linux,identical_projection=True))):
        target=HERE/(key+".json")
        if args.write:
            assert args.csv_now and not target.exists()
            p.write_json(target,value)
        assert p.load_json(target)==json.loads(json.dumps(value))
        print(key,"verified")


if __name__=="__main__":
    if not __debug__:
        raise RuntimeError("enable assertions")
    cli=argparse.ArgumentParser()
    for flag in ("--work","--logs","--ubuntu","--base"):
        cli.add_argument(flag,type=Path,required=True)
    cli.add_argument("--write",action="store_true")
    cli.add_argument("--csv-now",action="store_true")
    main(cli.parse_args())
