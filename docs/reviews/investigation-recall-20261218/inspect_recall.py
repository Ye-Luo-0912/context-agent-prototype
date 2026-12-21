"""Independent, offline native transcript and request accounting for this slice."""
import argparse
import json
from pathlib import Path
import re
import sys
import runpy

from live_recall import validate_charge, verify, prior_totals
import case as study
from case import CAP, START, ARMS, MODES, HERE, AUDIT, LEAD, CHANGES, VIEW, IDEA, inspect
from case import old, p, read_ledger

old_audit=runpy.run_path(str(old.PRIOR/"audit.py"))
timeline=old_audit["timeline"]
native_matches=old_audit["native_matches"]
tests=old_audit["tests"]


def checklist(folder, variation="standard", live=False):
    doc=p.load_json(folder/"record.json")
    rows=doc["records"]
    case,mode=folder.name.split("-")
    update=LEAD+CHANGES[case]
    assert len(rows)==13 and doc["limit"]==29
    task=None
    noise_count=0
    inputs=0
    old_appearances=0
    search_chars=0
    trace=list(old.trace(False,variation))
    seen=[]
    for i,row in enumerate(rows):
        path=folder/str(i)
        events,ready=timeline(path)
        if i:
            assert ready["resumed_from_checkpoint"] and ready["snapshot"]["focus_task_id"]==task
        else:
            task=next(e["task_id"] for e in events if e["type"]=="focus_changed")
        assert row["answers"]==[e["content"] for e in events if e["type"]=="assistant_message"]
        assert row["usage"]==[e["usage"] for e in events if e["type"]=="model_used"]
        assert row["calls"]==[e["call"] for e in events if e["type"]=="tool_started"]
        assert (AUDIT in row["hashes"])==(i==12)
        if i<12:
            assert [(c["name"].replace(".","_"),c["arguments"]) for c in row["calls"]]==trace[i][1]
            assert row["answers"]==[trace[i][1][-1][1]["final_answer"]] and all(row["ok"])
        else:
            assert row["hashes"]==old.old.sources(folder/"p")
            assert (folder/"p"/AUDIT).read_text("utf-8").strip()==update
            assert (folder/"p"/old.UPDATE).read_text("utf-8")==old.LOG
        receipts=[e["ack"] for e in events if e["type"]=="context_consumed"]
        main=[]
        for j,info in enumerate(row["requests"]):
            q=p.load_json(path/f"q{j}.json")
            assert info==inspect(q,update)
            assert q["model"]==study.trial.MODEL and q["max_output_tokens"]==512 and q["reasoning"]=={"effort":"low"}
            user="\n".join(m["content"] for m in q["input"] if m.get("role")=="user" and isinstance(m.get("content"),str))
            results="\n".join(m["output"] for m in q["input"] if m.get("type")=="function_call_output")
            if i<12:
                assert update not in user+results
            if 2<=i<12:
                noise_count+=1
                search_chars+=len(results)
                inputs+=results.count(old.TOPICS[i-2]+" checklist ")
                old_appearances+=int(VIEW in user or IDEA in user)
                if variation=="standard":
                    assert not any(s in user+results for s in [VIEW[:70],IDEA[:70],"11:50","12:12","12:13"])
            if info["child"]:
                continue
            ack=receipts[len(main)]
            main.append(info)
            if i!=12:
                continue
            if variation=="standard" and j==0:
                assert q["input"][-1]["content"]==study.QUESTION
                assert all(s not in user+results for s in [VIEW[:70],IDEA[:70],"11:50","12:12","12:13",LEAD])
                assert not info["refs"] and not info["full"] and not info["earlier"]
            if info["full"]:
                assert info["body_id"] in ack["item_ids"] and info["body_id"] not in ack["external_item_ids"]
            for ident in info["refs"]:
                assert ident in ack["external_item_ids"] and ident not in ack["item_ids"]
            assert not any(VIEW in m.get("content","") for m in q["input"] if m.get("role")=="system")
            seen.append({k:info[k] for k in ("preview","full","earlier","earlier_preview","new_fact","old_input",
                                            "history_unverified","fetched","working")} |
                        {"reference":bool(info["refs"]),"lookup_available":"context_manage" in info["tools"]})
        assert len(main)==len(receipts)
    assert noise_count==20 and inputs==400
    if not live and rows[-1]["requests"][-1]["fetched"]:
        call,=[x for x in rows[-1]["calls"] if x["name"]=="context.manage"]
        assert all(rows[-1]["ok"]) and call["arguments"]=={"op":"fetch","item_id":rows[-1]["requests"][1]["refs"][0]}
    return dict(old_body_in_20=old_appearances,intermediate_rows=inputs,search_chars=search_chars,requests=seen)


def local(work,logs,binary,baseline):
    verify(work,binary)
    digests={"candidate":p.digest(binary),"base":p.digest(baseline)}
    rows={}
    for case,mode in ARMS:
        name=case+"-"+mode
        rows[name]=checklist(work/"dry"/name)
    for variation in ("sticky","overlap","zone","switch","mixed"):
        for mode in ("1","investigate","pull"):
            folder=work/"controls"/variation/("keep-"+mode)
            assert p.load_json(folder/"record.json")["binary"]==digests["base" if mode=="1" else "candidate"]
            rows[variation+"-"+mode]=checklist(folder,variation)
    checks=tests(logs/"tests.log")
    assert checks["suites"]==21 and checks["failed"]==0
    assert "Finished" in (logs/"lint.log").read_text("utf-8")
    return dict(rows=rows,tests=checks,binaries=digests)


METRICS=("input","cached","written","output","reasoning","high","milliseconds")


def totals(bills):
    return {"requests":len(bills),**{field:sum(x[field] for x in bills) for field in METRICS}}


def verify_charges(path,start,cap,ids):
    log=read_ledger(path)
    seen={}
    for a,b in zip(log[::2],log[1::2],strict=True):
        assert a["stage"]=="reserved" and b["stage"]=="reported"
        assert (a["wire_sha"],a["index"],a["session"])==(b["wire_sha"],b["index"],b["session"])
        assert (a["session"],a["index"]) not in seen and b["request_hash"] not in ids
        ids.add(b["request_hash"])
        assert start+a["reserve"]<=cap
        assert b["project_match"] and b["models"]==[study.trial.MODEL] and b["tiers"]==["default"]
        assert b["stop"]=="response.completed"
        assert b["usage"]["input_tokens_details"]["cache_write_tokens_details"]["ttl_12h_tokens"]==0
        normal=b["input"]-b["cached"]-b["written"]
        assert normal>=0 and b["high"]==80*normal+100*b["written"]+4*b["cached"]+400*b["output"]
        assert b["low"]==b["high"]<=a["reserve"]
        seen[(b["session"],b["index"])]=(a,b)
        start+=b["high"]
    return start,seen


def investigation(folder,proof):
    row=p.load_json(folder/"record.json")["records"][-1]
    steps=proof["requests"]
    reads=[]
    duplicate=0
    targets=set()
    for call in row["calls"]:
        name=call["name"]
        args=call["arguments"]
        if name in ("search.grep","fs.read","context.manage"):
            reads.append(dict(tool=name,op=args.get("op")))
            key=name,json.dumps(args,sort_keys=True)
            duplicate+=int(key in targets)
            targets.add(key)
    fresh=[j for j,q in enumerate(steps) if q["new_fact"]]
    old=[j for j,q in enumerate(steps) if q["old_input"]]
    # Exact repeats are a lower bound. Also measure how many requests
    # carried the same signed line, regardless of repeat calls.
    return dict(retrieval=reads,identical_repeats=duplicate,
                signed_requests=fresh,old_requests=old,
                full_reply=any(q["full"] for q in steps),
                fetched=any(q["fetched"] for q in steps),
                child_requests=sum(i["child"] for i in row["requests"]),
                reviews=sum(x["event"]["event"]["type"]=="autonomous_execution_reviewed"
                            for x in read_ledger(folder/"12/native.jsonl") if x["kind"]=="event"),
                tools=[x["name"] for x in row["calls"]],
                tool_success=row["ok"])


def score(work,binary,bills,root_for,cap):
    labels=p.load_json(work/"measured/map.json")
    blind={q["id"]:q for q in p.load_json(HERE/"blind.json")}
    marks=p.load_json(HERE/"marks.json")
    assert len(labels)==len(blind)==len(marks)==len(ARMS)
    rows={}
    counted=set()
    for case,mode in ARMS:
        name=case+"-"+mode
        folder=root_for(name)
        doc=p.load_json(folder/"record.json")
        before=p.load_json(work/"dry"/name/"record.json")
        assert doc["binary"]==before["binary"]==binary
        assert doc["limit"]==before["limit"]==29
        for expected,actual in zip(before["records"],doc["records"],strict=True):
            assert expected["hashes"]==actual["hashes"]
        row=doc["records"][-1]
        label,=[k for k,v in labels.items() if v==name]
        assert blind[label]["case"]==case and blind[label]["answers"]==row["answers"]
        proof=checklist(folder,"standard",True)
        facts=investigation(folder,proof)
        assert not facts["child_requests"], "reconcile child receipts separately"
        charges=[]
        for i,u in enumerate(row["usage"]):
            a,b=bills[name,i]
            counted.add((name,i))
            q=p.load_json(folder/"12"/f"q{i}.json")
            native_matches(q,u,b,a)
            charges.append({k:b[k] for k in (*METRICS,"wire_sha")})
        rows[name]=dict(label=label,mode=mode,case=case,grade=marks[label],calls=charges,
                        observations=proof["requests"],**facts)
    assert counted==set(bills)
    modes={}
    for mode in MODES:
        group=[x for x in rows.values() if x["mode"]==mode]
        modes[mode]=dict(all=totals([b for row in group for b in row["calls"]]),
                         first=totals([row["calls"][0] for row in group]))
    cost=sum(x["all"]["high"] for x in modes.values())
    assert START+cost<=cap
    return dict(modes=modes,rows=rows,opening=START,known_new=cost,total_with_reservations=START+cost,cap=cap)
