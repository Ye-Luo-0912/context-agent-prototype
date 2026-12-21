"""Run against native transcripts and the original Magpie CSV, never perform inference."""
import argparse
import csv
from decimal import Decimal
import json
from pathlib import Path
import re
from collections import Counter

import route
from arrival import NEW
from packing_cases import (HERE, ORDER, ORIGIN, GOAL, ORIGINAL, SERIAL, FOLLOW, ROWS,
                           SITE, MODES, STEPS, old, p, trace, observe, verify)


def events(stage,task):
    t=route.journal(stage/"native.jsonl")
    ready,=[x for x in t if x["kind"]=="session_ready"]
    if task:
        assert ready["resumed_from_checkpoint"] and ready["snapshot"]["focus_task_id"]==task
    ev=[x["event"]["event"] for x in t if x["kind"]=="event"]
    if not task:
        task=next(e["task_id"] for e in ev if e["type"]=="focus_changed")
    return ev,task


def source_receipt(folder):
    data=p.load_json(folder/"record.json")["result"]
    assert data["answers"]==[ORIGINAL] and data["calls"][0]["arguments"]==ORIGIN["action"]
    ev,_=events(folder/"first",None)
    assert [e["content"] for e in ev if e["type"]=="assistant_message"]==[ORIGINAL]
    q=p.load_json(folder/"first/q0.json")
    assert q["input"][-1]["content"]==GOAL and SERIAL not in json.dumps(q,ensure_ascii=False)
    assert route.digest(route.wire(q))==ORIGIN["wire"]
    assert len(data["requests"])==len(data["usage"])==1 and not data["failures"]
    assert [z["name"] for z in data["calls"]]==["task.manage"]
    return data


def projected(requests,info):
    allowed=tuple("full head serial_text serial_tool current fetch_full".split())
    row={k:info[k] for k in allowed}
    row.update(ref=bool(info["refs"]),can_fetch="context_manage" in info["tools"],
               can_review="review_counterexample" in info["tools"])
    requests.append(row)


def tool_rows(q):
    calls={}
    for m in q["input"]:
        if m.get("type")=="function_call":
            calls[m["call_id"]]=m
        elif m.get("type")=="function_call_output":
            call=calls[m["call_id"]]
            yield call["name"],json.loads(call["arguments"]),m["output"]


def raw_case(folder,question,live):
    doc=p.load_json(folder/"record.json")
    rows=doc["stages"]
    case,mode=folder.name.split("-")
    assert len(rows)==12 and doc["limit"]==21+STEPS
    earlier=list(trace())
    task=None
    noise=0
    count=0
    present=0
    projected_rows=[]
    paths=[]
    from_context=False
    from_prior=False
    fetched_id=False
    author_in_body=False
    lookup_ids=set()
    for i,row in enumerate(rows):
        sub=folder/str(i)
        ev,task=events(sub,task)
        main=[e for e in ev if e["type"]=="model_dispatch_recorded_v1"]
        ack=[e["ack"] for e in ev if e["type"]=="context_consumed"]
        assert [e["context"] for e in main[:len(ack)]]==ack
        assert row["usage"]==[e["usage"] for e in ev if e["type"]=="model_used"]
        assert row["answers"]==[e["content"] for e in ev if e["type"]=="assistant_message"]
        assert row["calls"]==[e["call"] for e in ev if e["type"]=="tool_started"]
        assert (SITE in row["hashes"])==(i==11)
        if i<11:
            assert row["answers"]==[earlier[i][1][-1][1]["final_answer"]]
            assert [(c["name"].replace(".","_"),c["arguments"]) for c in row["calls"]]==earlier[i][1]
        else:
            assert row["hashes"]==old.old.sources(folder/"p")
            assert all(SERIAL not in (folder/"p"/f).read_text("utf8") for f in row["hashes"])
            assert (folder/"p"/SITE).read_text("utf8").strip()==ROWS[case]
        jmain=0
        for j,info in enumerate(row["requests"]):
            q=p.load_json(sub/f"q{j}.json")
            assert info==dict(wire=route.digest(route.wire(q)),**observe(q,case))
            if i==0:
                assert SERIAL not in json.dumps(q,ensure_ascii=False)
            elif i<11:
                noise+=1
                assert not info["serial_any"] and not info["head"] and not info["full"]
                count+=sum(out.count(old.TOPICS[i-1]+" checklist ") for _,_,out in tool_rows(q))
            if info["child"]:
                continue
            if i==11:
                if not j:
                    assert q["input"][-1]["content"]==question
                    assert not info["serial_any"] and not info["current"] and not info["notice"]
                    assert not info["head"] and not info["refs"]
                if info["full"]:
                    assert info["body_id"] in ack[jmain]["item_ids"] and info["body_id"] not in ack[jmain]["external_item_ids"]
                    author_in_body=True
                for ref in info["refs"]:
                    assert ref in ack[jmain]["external_item_ids"] and ref not in ack[jmain]["item_ids"]
                for tool,args,text in tool_rows(q):
                    if tool in ("fs_read","search_grep") and ROWS[case] in text:
                        present+=1
                        paths.append(tool)
                    if tool=="context_manage" and SERIAL in text:
                        from_context=True
                        if args.get("op")=="fetch":
                            fetched_id |= (args.get("item_id","").split("/")[-1] in lookup_ids and ORIGINAL in text)
                if not info["serial_any"]:
                    lookup_ids.update(info["refs"])
                if info["serial_any"] and (info["full"] or info["serial_tool"]):
                    from_prior=True
                projected(projected_rows,info)
            jmain+=1
        assert jmain==len(main)==len(row["usage"])
        if not row["failures"]:
            assert jmain==len(ack)
    assert noise==20 and count==400
    if not live:
        assert projected_rows[1]["current"]
        if mode in ("ref","pull"):
            assert fetched_id and from_context and not author_in_body
        elif mode=="full":
            assert author_in_body and not from_context
    return dict(noise=noise,checks=count,requests=projected_rows,
                current_seen=present>0,prior_body=author_in_body,serial_from_context=from_context,
                historical_text_visible=from_prior,matched_fetch=fetched_id,
                deliveries=len(rows[-1]["answers"]),failures=rows[-1]["failures"])


def local(work,binary):
    digest=p.digest(binary)
    result={}
    for section,question in (("dry",FOLLOW),("arrive-local",NEW)):
        verify(work/section,binary)
        result[section]={}
        for case,mode in ORDER:
            name=case+"-"+mode
            result[section][name]=raw_case(work/section/name,question,False)
    return digest,result
