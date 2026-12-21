"""Offline projection, event and snapshot checks on native per-process recordings."""
import argparse
from pathlib import Path
import json
import sys
from reply_cases import ORDER, HERE, PRIOR, MARKER, p, route, verify, check_history, history, old
from measure_replies import charges
sys.path.insert(0,str(PRIOR))
import account as prior


def snapshots(folder,marked):
    # Run sequence numbers are local. Compare each cover only with the
    # corresponding run's durable barrier, not another process's cursor.
    commits={}
    positions={}
    for stage in range(12):
        lines=route.journal(folder/str(stage)/"native.jsonl")
        events=[r["event"] for r in lines if r["kind"]=="event"]
        barrier,=[e for e in events if e["event"]["type"]=="runtime_commit_barrier" and e["event"]["kind"]=="turn"]
        run=barrier["run_id"]
        assert run not in positions
        positions[run]=stage
        turn=barrier["event"]["turn"]
        public=[e for e in events if e["event"]["type"]=="assistant_message" and e["event"]["content"].strip()]
        assert len(public)==1 and public[0]["seq"]<barrier["seq"]
        sources=[e["event"] for e in events if e["event"]["type"]=="user_message_accepted"
                 and e["event"]["lifecycle"]=="applied" and e["event"]["turn_id"]==turn["turn_id"]]
        assert len({x["input_id"] for x in sources})==1
        source=sources[0]
        assert source["task_id"]==turn["task_id"]
        commits[source["input_id"]]=(stage,barrier["seq"],source)
    assert len(commits)==12
    before=after=prior_count=0
    for file in (folder/"state").rglob("checkpoint-*.json"):
        _,payload=file.read_bytes().splitlines()
        snap=json.loads(payload)
        pos=positions[snap["run_metadata"]["run_id"]]
        covers=snap["event_cover_seq"]
        task,=snap["tasks"]["tasks"]
        for row in [*task["directive_history"]["prior"],task["current_directive"]]:
            if row is None:
                continue
            value=row["input"]
            index,barrier,applied=commits[value["input_id"]]
            assert index<=pos and value["task_id"]==task["id"]
            assert all(value[k]==applied[k] for k in ("input_id","task_id","turn_id","digest"))
            happened=index<pos or covers>=barrier
            status=row.get("committed_reply")
            assert bool(status)==(marked and happened)
            if status:
                assert all(status[k]==value[k] for k in ("input_id","task_id","turn_id"))
                assert status["input_digest"]==value["digest"]
            if index<pos:
                prior_count+=1
            elif happened:
                after+=1
            else:
                before+=1
    assert before>0 and after>0 and prior_count>0
    return dict(before=before,after=after,prior=prior_count)


def local(root,binary):
    assert verify(root,binary)==p.load_json(root/"controls.json")
    totals={}
    for case,mode in ORDER:
        folder=root/"dry"/(case+"-"+mode)
        x=snapshots(folder,mode=="marked")
        doc=p.load_json(folder/"record.json")
        final=doc["stages"][-1]["requests"]
        assert all(row["ok"] for row in doc["stages"] if row["calls"])
        first=p.load_json(folder/"11/q0.json")
        x.update(kept=len(history(first)),marked=sum(MARKER in m for m in history(first)),
                 tool_input=final[1]["current"],first_body=final[0]["full"],
                 second_body=final[1]["full"],reference=bool(final[1]["refs"]))
        totals[folder.name]=x
    return dict(binary=p.digest(binary),rows=totals,normalized=p.load_json(root/"controls.json"))


def project(work,logs,ubuntu):
    win=local(work,logs/"candidate.exe")
    linux=local(ubuntu,ubuntu/"candidate")
    for name,row in win["rows"].items():
        for key in ("kept","marked","tool_input","first_body","second_body","reference"):
            assert linux["rows"][name][key]==row[key]
    for platform,folder in [(win,logs),(linux,ubuntu)]:
        platform["tests"]=prior.tests(folder/"tests.log")
        platform["focused"]=prior.tests(folder/"target.log")
        assert "Finished" in (folder/"lint.log").read_text("utf-8")
        assert platform["tests"]["failed"]==0 and platform["focused"]["passed"]==2
    return dict(windows=win,ubuntu=linux)


def assess(work,binary,external=None):
    from measure_replies import LIMIT, BOUND
    root=work/"measured"
    listing=p.load_json(root/"route.json")
    assert listing["id"]==route.MODEL and listing["owned_by"]=="pinai"
    groups=p.load_json(root/"labels.json")
    marks=p.load_json(HERE/"marks.json")
    answers={r["id"]:r for r in p.load_json(HERE/"answers.json")}
    assert len(groups)==len(ORDER) and set(groups)==set(marks)==set(answers)
    log=route.journal(root/"ledger.jsonl")
    seen=set()
    sessions={}
    cases={}
    spent=idx=0
    for case,mode in ORDER:
        name=case+"-"+mode
        folder=root/name
        data=check_history(folder,case,mode,binary)
        dry=p.load_json(work/"dry"/name/"record.json")
        assert [r["hashes"] for r in dry["stages"]]==[r["hashes"] for r in data["stages"]]
        initial=lambda t:p.load_json(t/"11/q0.json")
        old.old.compare([initial(work/"dry"/name)],[initial(folder)])
        row=data["stages"][-1]
        label,=[k for k,v in groups.items() if v==name]
        assert answers[label]["answers"]==row["answers"] and answers[label]["case"]==case
        charges(root/"ledger.jsonl",name,row)
        n=len(row["requests"])
        pairs=list(zip(log[idx:idx+n*2:2],log[idx+1:idx+n*2:2],strict=True))
        idx+=n*2
        prior.match(pairs,folder/"11",row)
        receipts=p.load_json(folder/"receipts.json")
        calls=[]
        for (a,b),receipt in zip(pairs,receipts,strict=True):
            assert a["session"]==b["session"]==sessions.setdefault(name,b["session"])
            assert b["response"] not in seen and receipt["response"]==b["response"]
            seen.add(b["response"])
            assert b["price_upper"]<=a["reserve"] and spent+a["reserve"]<=LIMIT
            spent+=b["price_upper"]
            if external is not None:
                assert route.settle(b,external)==receipt
                csv,=[t for t in external if route.digest(t["response_id"])==b["response"]]
                assert route.digest(csv["session"])==a["session"] and csv["handed_on"]=="false"
            assert receipt["provider"]=="pinai" and receipt["served"]==route.SERVED
            assert not receipt["swapped"] and receipt["effort"]=="low"
            assert receipt["input"]==receipt["fresh"]+receipt["cached"]+receipt["write"]==b["input"]
            nano=150*receipt["fresh"]+3*receipt["cached"]+600*receipt["output"]
            assert receipt["write"]==0 and abs(prior.Decimal(receipt["usd"])*10**9-nano)<=1000
            calls.append(dict(receipt,wire=b["wire"],api_cache=b["cached"],catalog_nano=nano,reasoning=b["reasoning"] or 0))
        projected=[{k:x[k] for k in ("full","head","current","serial_text","serial_tool","fetch_full","child")} |
                   dict(reference=bool(x["refs"]),can_fetch="context_manage" in x["tools"]) for x in row["requests"]]
        cases[name]=dict(case=case,mode=mode,label=label,grade=marks[label],calls=calls,
                         tools=prior.actions(row),visibility=projected,
                         source=any(x["current"] for x in projected),
                         fetched=any(x["fetch_full"] for x in projected),
                         markers=sum(MARKER in h for h in history(initial(folder))),
                         answered_inputs=snapshots(folder,mode=="marked"))
    assert idx==len(log) and len(seen)<=BOUND and len(set(sessions.values()))==len(ORDER)
    totals={}
    for mode in ("plain","marked"):
        group=[row for row in cases.values() if row["mode"]==mode]
        totals[mode]=dict(all=prior.summarize([b for row in group for b in row["calls"]]),
            first=prior.summarize([row["calls"][0]for row in group]),
            core=sum(row["grade"]["core"] for row in group),complete=sum(row["grade"]["complete"] for row in group),
            extra_codes=sum(row["grade"]["invented"] for row in group))
    return dict(groups=totals,cases=cases,model=route.MODEL,ledger=p.digest(root/"ledger.jsonl"),
                total=prior.summarize([b for v in cases.values()for b in v["calls"]]),
                maximum_nano=LIMIT,accounted_nano=spent)


def main(args):
    result=assess(args.work,args.logs/"candidate.exe",route.supplier() if args.csv_now else None)
    controls=project(args.work,args.logs,args.ubuntu)
    boundary=p.load_json(args.work/"boundaries/checks.json")
    assert boundary==p.load_json(args.ubuntu/"boundaries/checks.json")
    assert boundary["crash"][0]==dict(exit=9,barrier=False,observed=True,flags=[])
    assert boundary["crash"][1]==dict(budget_recovery_required=True,dispatched=False)
    assert boundary["legacy"][-1]["flags"]==[False,True]
    assert boundary["normal"][-1]["flags"]==[True,True]
    controls.update(boundary=boundary)
    for name,obj in (("controls",controls),("measurements",result)):
        target=HERE/(name+".json")
        if args.write:
            assert args.csv_now and not target.exists()
            p.write_json(target,obj)
        assert p.load_json(target)==obj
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
