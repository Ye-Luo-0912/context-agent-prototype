"""Inspect only disk artifacts before joining the three treatment labels."""
import argparse
from pathlib import Path
from random import SystemRandom

from questions import ARMS, HERE, ORDER, p
from panel import CARRIED, LIMIT, MODEL, read_ledger, session, verify


def folder_for(root,name):
    return root/name if (root/name).exists() else root/"continuation"/name


def mask(root):
    answer=[]
    for case,arm in ORDER:
        name=session(case,arm)
        target=folder_for(root,name)/"project/answer.md"
        sha=p.digest(target) if target.exists() else None
        observed=p.load_json(folder_for(root,name)/"record.json")["stages"]["later"]
        assert observed["file_sha"]==sha
        answer.append((name,dict(case=case,body=target.read_text("utf8") if target.exists() else None,sha=sha)))
    SystemRandom().shuffle(answer)
    keys={}
    for n,(name,item) in enumerate(answer,1):
        item["id"]=f"S{n}"
        keys[name]=item["id"]
    assert not (root/"mapping.json").exists() and not (HERE/"masked.json").exists()
    p.write_json(root/"mapping.json",keys)
    p.write_json(HERE/"masked.json",[doc for _,doc in answer])


def audit(root):
    ledger=read_ledger(root/"ledger.jsonl")
    if (root/"continuation").is_dir():
        ledger+=read_ledger(root/"continuation/ledger.jsonl")
    mapping=p.load_json(root/"mapping.json")
    marks=p.load_json(HERE/"marks.json")
    masked={x["id"]:x for x in p.load_json(HERE/"masked.json")}
    assert set(marks)==set(mapping.values())==set(masked)
    assert len(ledger)<=48 and len({x["request_hash"] for x in ledger[1::2]})==len(ledger)//2
    occupied=CARRIED
    for opened,closed in zip(ledger[::2],ledger[1::2],strict=True):
        assert occupied+opened["reserve"]<=LIMIT
        occupied+=closed["high"]
    rows=[]
    sources={}
    for case,arm in ORDER:
        name=session(case,arm)
        folder=folder_for(root,name)
        data=p.load_json(folder/"record.json")
        assert data["at_start"]==sources.setdefault(case,data["at_start"])
        assert all(p.digest(folder/"project"/f)==rev for f,rev in data["at_start"].items())
        reports=verify(data,folder)
        result=data["stages"]["later"]
        score=mapping[name]
        assert masked[score]["case"]==case and masked[score]["sha"]==result["file_sha"]
        events=[r["event"]["event"] for r in read_ledger(folder/"later/native.jsonl") if r["kind"]=="event"]
        step=0
        actions=[]
        for e in events:
            if e["type"]=="model_started":
                step+=1
            if e["type"]=="tool_started":
                call=e["call"]
                actions.append(dict(step=step,tool=call["name"],args={k:v for k,v in call["arguments"].items()
                  if k in ("path","pattern","query","name","op","start_line","end_line","focus","ignore_case")}))
        assert step==len(reports)
        assert [a["tool"]for a in actions]==result["tools"]
        calls=[]
        for info,rec in zip(result["packets"],reports,strict=True):
            calls.append({k:info[k]for k in ("old","new","on_wire","full","directory","restored_chars","remaining")}
                         |{k:rec[k] for k in ("input","output","reasoning","cached","written","high","milliseconds","wire_sha")})
        rows.append(dict(name=name,blind_id=score,file_ok=marks[score]["pass_file"],actions=actions,
                         tools_ok=result["ok"],released=bool(result["answers"]) and not result["failures"],
                         answers=result["answers"],failure=result["failures"],calls=calls))
    assert sum(len(row["calls"]) for row in rows)==len(ledger)//2
    doc=dict(model=MODEL,binary=data["binary"],origins=sources,old_including_reservations=CARRIED,
             with_reservations=occupied,increment=occupied-CARRIED,rows=rows)
    target=HERE/"live.json"
    if target.exists():
        assert p.load_json(target)==doc
    else:
        p.write_json(target,doc)


def controls(root,group):
    rows=[]
    for source in sorted((root/group).glob("*/record.json")):
        record=p.load_json(source)
        name=source.parent.name
        observations=record["stages"]["later"]
        start,second=observations["packets"][:2]
        assert all(observations["ok"]) and start["view_available"] and start["remaining"]==4
        assert not observations["failures"] or observations["failures"]==["run_budget"]
        refusal=name in ("changed","missing","late")
        assert bool(observations["failures"])==refusal and bool(observations["answers"])!=refusal
        if group=="boundary":
            both=name in ("willow-citations","short","same","combined","second","ambiguous","named")
            assert start["old"]==([True,False] if name in ("changed","missing") else [both]*2)
            assert start["new"]==(name in ("willow-question","combined","second","zh","named","ambiguous","reset","pressure","late"))
            if name in ("changed","missing"):
                assert start["directory"]["sources"][1]["source_state"]==name
            if name in ("reset","pressure"):
                assert second["new"]==(name=="pressure")
            if name=="named":
                assert start["full"][1]
            if name=="ambiguous":
                q=p.load_json(source.parent/"later/request-0.json")
                assert any("EAST-71" in m.get("content","") and "MNT-64RH" in m.get("content","")
                           for m in q["input"] if m.get("role")=="user")
            if name=="other":
                assert "related_view" not in start["directory"]
        if name not in ("reset","pressure","changed","missing","other","named"):
            assert all(second["full"])
        rows.append(dict(name=name,start={k:start[k] for k in
                   ("old","new","directory","full","restored_chars","view_available")},
                   second={k:second[k] for k in ("old","new","full")},blocked=refusal))
    assert len(rows)==(6 if group=="panel" else 16)
    return rows


if __name__=="__main__":
    if not __debug__:
        raise RuntimeError("enable assertions")
    cli=argparse.ArgumentParser()
    cli.add_argument("--root",type=Path,required=True)
    cli.add_argument("--action",choices=("mask","audit","local"),required=True)
    args=cli.parse_args()
    if args.action=="local":
        print([len(controls(args.root,g)) for g in ("panel","boundary")])
    else:
        (mask if args.action=="mask" else audit)(args.root/"measured")
