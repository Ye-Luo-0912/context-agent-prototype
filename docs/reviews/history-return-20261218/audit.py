"""Offline reconciliation of native turns, presentation, answers, usage and call identity."""
import argparse
import json
from pathlib import Path
import sys
from unittest.mock import patch

from meter_window import CASE, ADD, FIRST, occupied
from open_case import HERE, ARMS, OUTPUT, ASK, CAP, DECISIONS, metered, old, trial, p, read_ledger
from check_replay import collect

sys.path.insert(0,str(HERE.parent/"view-evidence-20261218"))
from local_summary import tests

METRICS=("input","cached","written","output","reasoning","high","milliseconds")


def amounts(rows):
    return {k:sum(x[k] for x in rows) for k in METRICS}


def timeline(stage):
    rows=read_ledger(stage/"native.jsonl")
    events=[r["event"]["event"] for r in rows if r["kind"]=="event"]
    ready=next(r for r in rows if r["kind"]=="session_ready")
    assert any(e["type"]=="turn_completed" for e in events)
    assert not any(e["type"]=="turn_failed" for e in events)
    assert [e["context"] for e in events if e["type"]=="model_dispatch_recorded_v1"]==[
        e["ack"] for e in events if e["type"]=="context_consumed"]
    return events,ready


def check_resume(first,second):
    seed,_=timeline(first)
    _,ready=timeline(second)
    focus=next(e["task_id"] for e in seed if e["type"]=="focus_changed")
    assert ready["resumed_from_checkpoint"] and ready["snapshot"]["focus_task_id"]==focus


def native_matches(request,native,rec,reservation):
    limit=request["max_output_tokens"]
    assert limit in (512,OUTPUT)
    with patch.object(metered,"MAX_OUT",limit):
        size=len(metered.encode(request,trial.MODEL,"0"*32))
    assert reservation["reserve"]==(size+8192)*100+400*limit
    assert rec["output"]<=limit and rec["input"]<=16384-limit
    assert native["attempts"]==1 and native["retries"]==0
    assert native["attempt_accounting"]["fully_reported"]==1
    for k,t in (("input_tokens","input"),("output_tokens","output"),("cached_input_tokens","cached"),
                ("cache_write_input_tokens","written")):
        assert native[k]==rec[t]


def reconcile(root):
    total=CAP
    ids=set()
    journals={}
    for case in ("measured","isolated"):
        journal=read_ledger(root/case/"ledger.jsonl")
        assert len(journal)<= (28 if case=="measured" else 4)
        for a,b in zip(journal[::2],journal[1::2],strict=True):
            assert a["stage"]=="reserved" and b["stage"]=="reported"
            assert (a["session"],a["index"],a["wire_sha"])==(b["session"],b["index"],b["wire_sha"])
            assert b["models"]==[trial.MODEL] and b["tiers"]==["default"] and b["project_match"]
            assert b["stop"]=="response.completed"
            assert b["request_hash"] not in ids
            ids.add(b["request_hash"])
            assert total+a["reserve"]<=old.CEILING
            misses=b["input"]-b["cached"]-b["written"]
            assert misses>=0 and b["usage"]["input_tokens_details"]["cache_write_tokens_details"]["ttl_12h_tokens"]==0
            exact=80*misses+4*b["cached"]+100*b["written"]+400*b["output"]
            assert a["reserve"]>=b["high"]==b["low"]==exact==metered.price(b["usage"])["high"]
            total+=exact
        journals[case]=journal
        if case=="measured":
            assert total==occupied(root)
    assert total<=old.CEILING
    return journals,total


def score(root,name):
    label="" if name=="measured" else "isolated-"
    raw=p.load_json(HERE/(label+"blind.json"))
    marks=p.load_json(HERE/(label+"marks.json"))
    keys=p.load_json(root/name/"map.json")
    assert set(marks)=={x["id"] for x in raw}==set(keys.values())
    return {a:(next(item for item in raw if item["id"]==n),marks[n]) for a,n in keys.items()}


def validate(root,logs):
    journals,spent=reconcile(root)
    results={"previous_with_reservations":CAP,"total_with_reservations":spent,"ceiling":old.CEILING}
    for test in ("measured","isolated"):
        masked=score(root,test)
        source={}
        rows=[]
        for arm in ARMS:
            folder=root/test/arm
            record=p.load_json(folder/"record.json")
            assert p.digest(logs/(arm+".exe"))==record["binary"]
            answer,mark=masked[arm]
            stages=record["stages"]
            calls=[]
            actions=[]
            profile=p.load_json(folder/"profile.json")
            settings={k:v for k,v in profile.items() if k not in ("workspace","state_dir","environment")}
            settings["environment"]={k:v for k,v in profile["environment"].items() if k!="OPENAI_BASE_URL"}
            assert source.setdefault("settings",settings)==settings
            if test=="measured":
                check_resume(folder/"0",folder/"1")
                assert len(stages)==2
                history=stages[0]["answers"][0]
                old_in_cold=False
                for i,s in enumerate(stages):
                    assert source.setdefault(i,s["files"])==s["files"]
                    assert not s["failures"] and s["answers"]==answer["answers"][i]
                    events,_=timeline(folder/str(i))
                    assert [e["content"] for e in events if e["type"]=="assistant_message"]==s["answers"]
                    n=0
                    for e in events:
                        if e["type"]=="model_started":
                            n+=1
                        elif e["type"]=="tool_started":
                            c=e["call"]
                            actions.append(dict(stage=i,request=n,name=c["name"],
                                 args={k:v for k,v in c["arguments"].items() if k in ("path","pattern","op","kind","query")}))
                    assert n==len(s["used"])==len(s["packets"])
                    for j,(packet,u) in enumerate(zip(s["packets"],s["used"],strict=True)):
                        req=p.load_json(folder/str(i)/f"q{j}.json")
                        if j==0:
                            assert ASK[i] in json.dumps(req["input"]) and not packet["new"]
                            if i:
                                old_in_cold=any(history in m.get("content","") for m in req["input"] if m.get("role")=="user")
                        if not i:
                            assert not packet["new"]
                        key=f"{arm}-{i}-{j//4}"
                        a,b=[v for v in journals[test] if v["session"]==key and v["index"]==j%4]
                        native_matches(req,u,b,a)
                        calls.append(dict(stage=i,**packet,**{k:b[k] for k in (*METRICS,"wire_sha")}))
                assert len(calls)<=DECISIONS and old_in_cold and calls[-1]["updated_line"]
                assert all("task_notes" in c["tools"] and "review_counterexample" in c["tools"] for c in calls)
                assert all(not c["child"] for c in calls)
                assert all(c["name"] not in ("task.notes","review.counterexample") for c in actions)
                assert all(s["tool_ok"] and all(s["tool_ok"]) for s in stages)
                rows.append(dict(arm=arm,blind=answer["id"],grade=mark,calls=calls,actions=actions,
                                 prior_answer_at_resume=old_in_cold,total=amounts(calls)))
            else:
                check_resume(folder/"setup",folder/"resume")
                assert record["inputs"]==source.setdefault("files",record["inputs"])==old.sources(folder/"project")
                events,_=timeline(folder/"resume")
                assert [e["content"] for e in events if e["type"]=="assistant_message"]==answer["answer"]
                assert stages["resume"]["tools"]==["fs.read"]*3+["task.notes"]
                assert all(stages["resume"]["ok"]) and len(stages["resume"]["packets"])==2
                packet=stages["resume"]["packets"][-1]
                req=p.load_json(folder/"resume/q1.json")
                assert all(packet["facts"]) and not req["tools"]
                text="\n".join((t.get("output") or t.get("content") or "") for t in req["input"])
                assert all(k in text for k in (*CASE.values(),ADD))
                assert packet["full"]==[f"audit/ledger-{n}.txt" for n in range(3 if arm=="base" else 1)]
                ack=next(e["ack"] for e in reversed(events) if e["type"]=="context_consumed")
                assert any(w["path"]==FIRST and w["complete"] and w["covers_file"] for w in ack["file_body_windows"])
                a,b=[v for v in journals[test] if v["session"]==arm]
                native_matches(req,stages["resume"]["used"][-1],b,a)
                rows.append(dict(arm=arm,blind=answer["id"],grade=mark,full=packet["full"],
                                 wire_sha=b["wire_sha"],total=amounts([b])))
        results[test]=rows
        results[test+"_sha256"]=p.digest(root/test/"ledger.jsonl")
    assert 2*sum(len(v["calls"]) for v in results["measured"])==len(journals["measured"])
    assert len(journals["isolated"])==4
    return results


def local(root,logs,ubuntu):
    sys.path.insert(0,str(HERE.parent/"hypothesis-context-20261218"))
    import audit_hypotheses
    import compatibility
    windows=collect(root)
    linux=collect(ubuntu)
    doc={}
    for tree,log,name,results in [(root,logs,"windows",windows),(ubuntu,ubuntu,"ubuntu",linux)]:
        exe=".exe" if name=="windows" else ""
        binaries={v:p.digest(log/(arm+exe)) for v,arm in (("before","base"),("after","candidate"))}
        assert all(x["binary"]==binaries[x["version"]] for x in results)
        assert "Finished" in (log/"lint.log").read_text()
        checks=tests(log/"tests.log")
        assert checks["suites"]==20 and checks["failed"]==0
        assert "rotation alone brought back the old body" in (log/"repro.log").read_text()
        assert audit_hypotheses.local(tree)==p.load_json(HERE.parent/"hypothesis-context-20261218/local.json")["common"]
        assert compatibility.assess.controls(tree,"boundary")==p.load_json(
            HERE.parent/"question-context-20261218/local.json")["common"]["boundary"]
        assert p.load_json(tree/"maple/summary.json")["cases"]==p.load_json(
            HERE.parent/"view-evidence-20261218/revision.json")["after"]
        for suite in ("controls1","panel1","boundary"):
            assert all(p.load_json(f)["binary"]==binaries["after"] for f in (tree/suite).glob("*/record.json"))
        assert p.load_json(tree/"maple/summary.json")["binary"]==binaries["after"]
        doc[name]=dict(checks=checks,focused=tests(log/"focused.log"),binaries=binaries,
                       packet_bytes=[[s.pop("input_json_bytes")for s in x["requests"]]for x in results])
        for x in results:
            del x["binary"]
        for arm in ARMS:
            for mode in ("late","group","groupwide"):
                record=p.load_json(tree/mode/arm/"record.json")
                state=record["stages"]["resume"]
                final=state["packets"][-1]
                if mode=="late":
                    assert state["failures"]==["run_budget"] and not state["answers"]
                else:
                    assert len(final["full"])==(3 if mode=="group" else 8)
                    assert not state["failures"]
            assert all(s["answers"] and not s["failures"] for s in p.load_json(tree/"dry"/arm/"record.json")["stages"])
    assert windows==linux
    doc["common"]=windows
    return doc


if __name__=="__main__":
    if not __debug__:
        raise RuntimeError("enable assertions")
    cli=argparse.ArgumentParser()
    cli.add_argument("--work",type=Path,required=True)
    cli.add_argument("--logs",type=Path,required=True)
    cli.add_argument("--ubuntu",type=Path,required=True)
    args=cli.parse_args()
    for name,doc in (("measurements",validate(args.work,args.logs)),("controls",local(args.work,args.logs,args.ubuntu))):
        path=HERE/(name+".json")
        if path.exists():
            assert p.load_json(path)==doc
        else:
            p.write_json(path,doc)
        print(name,"verified")
