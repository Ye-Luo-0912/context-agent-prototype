"""Offline audit of the cold packets, original replies, role boundaries and metering."""
import argparse
import json
from pathlib import Path
from alternatives import HERE, MODEL, p, ORDER, LABELS, CURRENT, EXTRA, PATHS, MISSING, identity, claims
from measure_hypotheses import CARRIED, verify, read_ledger, carried, metered
from metered import LIMIT

def events(path):
    return [r["event"]["event"]for r in read_ledger(path) if r["kind"]=="event"]


def inspect_notes(file):
    raw=p.load_json(file)["input"]
    return next(json.loads(m["content"]) for m in raw if m.get("role")=="user" and m.get("content","").startswith("{")
                and '"task_notes":[' in m["content"])


def check(folder):
    recorded=p.load_json(folder/"record.json")
    seed=next(e["task_id"] for e in events(folder/"seed/native.jsonl") if e["type"]=="focus_changed")
    for stage in recorded["stages"]:
        if stage=="seed":
            continue
        ready=next(e for e in read_ledger(folder/stage/"native.jsonl") if e["kind"]=="session_ready")
        assert ready["resumed_from_checkpoint"] and ready["snapshot"]["focus_task_id"]==seed
    qs=p.load_json(folder/"packets.json")
    before=qs["cold"][0]
    assert not before["transfer"] and not before["current"] and not before["child"]
    assert "review_counterexample" in before["tools"]
    expected=recorded["enabled"] and recorded["mode"]!="mismatch"
    assert before["labels"]==[True,expected,expected,expected]
    assert set(before["ids"])==(set(LABELS) if expected else {"dock"})
    assert all(i["notes_bytes"]<=4096 and len(i["ids"])<=4 for rows in qs.values() for i in rows)
    first=inspect_notes(folder/"cold/q0.json")
    assert first["note_text_is_model_claim"]
    assert len(first["task_notes"])+first["omitted"]==7
    for note in first["task_notes"]:
        index=LABELS.index(note["id"])
        assert note["claim"]==claims(recorded["case"])[index] and note["revision"]==1
        assert note["sources"][0]["path"]==(*PATHS,MISSING)[index]
    return recorded,qs


def review(folder,items,case,mode):
    assert [i["child"] for i in items]==[False,True,True,False]
    assert not items[1]["transfer"] and items[2]["transfer"]
    assert all(not any(row["labels"]) and not row["tools"] for row in items[1:3])
    for j in (1,2):
        q=p.load_json(folder/f"cold/q{j}.json")
        assert q["max_output_tokens"]==512
        assert [m["role"] for m in q["input"]]==["system","user"]
        packet=json.loads(q["input"][1]["content"])
        assert {v["path"] for v in packet["sources"]}==({CURRENT} if j==1 else {CURRENT,EXTRA})
    outcome=p.load_json(folder/"cold/q3.json")["input"]
    notes=[m["content"] for m in outcome if m.get("role")=="user" and isinstance(m.get("content"),str)]
    report=next((n for n in notes if n.startswith("INDEPENDENT COUNTEREXAMPLE REVIEW")),None)
    if mode=="late_child":
        assert not report and any("Counterexample review withheld" in n for n in notes)
        return "withheld"
    data=json.loads(report.split("\n",1)[1])
    text=data["report"]
    assert "Still unverified" in text
    if mode=="forged":
        assert "No such statement" not in text and "Verified excerpts: []" in text
        assert "Candidate counterexample" not in text
        return "unsupported quote rejected"
    assert p.digest(folder/"project"/EXTRA) in text
    assert (folder/"project"/EXTRA).read_text(encoding="utf8").strip() in text
    assert ("Candidate counterexample" in text)==(case=="reverse")
    return text


def local(root):
    rows=[]
    for group in ("panel1","controls1"):
        for path in sorted((root/group).glob("*/record.json")):
            folder=path.parent
            data,qs=check(folder)
            mode=data["mode"]
            cold=data["stages"]["cold"]
            first=qs["cold"][0]
            denied=mode in ("changed","returned","late")
            assert bool(cold["answers"])!=denied and bool(cold["failures"])==denied
            assert all(ok for tool,ok in cold["tools"])
            row=dict(scenario=folder.name,selected=first["ids"],status=first["statuses"],
                     changed=first["changed"],notes_bytes=first["notes_bytes"],delivered=not denied)
            if mode in ("changed","fresh","returned"):
                changed=MISSING if mode=="returned" else PATHS[1]
                assert first["changed"]==[changed]
            if mode=="late":
                assert not first["changed"] and qs["cold"][-1]["changed"]==[PATHS[1]]
            if mode=="roll":
                q=p.load_json(folder/"seed"/f"q{len(qs['seed'])-1}.json")
                assert "TURN CHECKPOINT" in json.dumps(q) and all(qs["seed"][-1]["labels"])
            if mode=="revise":
                new=inspect_notes(folder/"again/q0.json")["task_notes"]
                updated=next(n for n in new if n["id"]=="dock")
                assert updated["kind"]=="finding" and updated["revision"]==2
                assert updated["superseded_hypothesis_revision"]==1
                assert sum(n["id"]=="dock" for n in new)==1
                row["updated"]=updated
            if mode in ("forged","late_child","review"):
                assert cold["tools"]==[["review.counterexample",True]]*2
                row["child"]=review(folder,qs["cold"],data["case"],mode)
            if mode=="regular":
                assert qs["cold"][1]["transfer"] and qs["cold"][1]["current"]
            rows.append(row)
    assert len(rows)==19
    return rows


def prior_live(root):
    location=root/"measured"
    mapping=p.load_json(location/"blind.json")
    marked=p.load_json(HERE/"marks.json")
    shuffled={x["id"]:x for x in p.load_json(HERE/"blind.json")}
    journal=read_ledger(location/"ledger.jsonl")
    assert len(journal)==18 and len({e["request_hash"]for e in journal[1::2]})==9
    assert metered.digest((location/"ledger.jsonl").read_bytes())=="5cabf252eb536202f62f51ab4fc37d66615eeff631d8454a3f6f6034750a429b"
    total=carried(root.parent)
    for a,b in zip(journal[::2],journal[1::2],strict=True):
        assert a["stage"]=="reserved" and b["stage"]=="reported" and a["wire_sha"]==b["wire_sha"]
        assert total+a["reserve"]<=LIMIT
        total+=b["high"]
    rows=[]
    for case,flag in ORDER:
        name=identity(case,flag)
        folder=location/name
        if not folder.exists():
            continue
        data,packets=check(folder)
        answer=data["stages"]["cold"]
        mask=mapping[name]
        assert shuffled[mask]["answer"]==answer["answers"] and shuffled[mask]["case"]==case
        assert data["at_start"]==p.load_json(root/"panel1"/name/"record.json")["at_start"]
        native=events(folder/"cold/native.jsonl")
        count=0
        actions=[]
        for e in native:
            if e["type"]=="model_started":
                count+=1
            if e["type"]=="tool_started":
                call=e["call"]
                actions.append(dict(request=count,name=call["name"],args={k:v for k,v in call["arguments"].items()
                              if k in ("id","op","path","pattern","path_pattern","query","start_line","end_line")}))
        stopped=name=="reverse-base"
        if stopped:
            receipts=[b for b in journal if b["stage"]=="reported" and b["session"]==name]
            assert len(receipts)==1 and len(answer["used"])==2
            u=answer["used"][0]
            assert u["input_tokens"]==receipts[0]["input"] and u["output_tokens"]==receipts[0]["output"]
            assert u["cached_input_tokens"]==receipts[0]["cached"] and u["attempt_accounting"]["fully_reported"]==1
            assert answer["failures"]==["provider_transport"] and not answer["answers"]
            request=p.load_json(folder/"cold/q1.json")
            need=(len(metered.encode(request,MODEL,"0"*32))+8192)*100+metered.MAX_OUT*400
            assert need==5060800 and total+need>LIMIT
        else:
            receipts=verify(folder)
        calls=[]
        for i,b in enumerate(receipts):
            q=packets["cold"][i]
            assert b["high"]==metered.price(b["usage"])["high"] and b["project_match"]
            calls.append({k:b[k] for k in ("input","cached","written","output","high","wire_sha","milliseconds")}
                         |{k:q[k]for k in ("ids","current","transfer","child","review","notes_bytes")})
        rows.append(dict(name=name,blind=mask,pass_answer=marked[mask]["pass_answer"],calls=calls,
                         actions=actions,tool_results=answer["tools"],budget_stop=stopped))
    return dict(rows=rows,prior=CARRIED,added=total-CARRIED,occupied=total,unsent_reserve=need)


if __name__=="__main__":
    if not __debug__:
        raise RuntimeError("enable assertions")
    cli=argparse.ArgumentParser()
    cli.add_argument("--root",type=Path,required=True)
    cli.add_argument("--mode",choices=("local","real"),required=True)
    args=cli.parse_args()
    if args.mode=="local":
        print("offline controls",len(local(args.root)))
    else:
        result=prior_live(args.root)
        f=HERE/"live.json"
        if f.exists():
            assert result==p.load_json(f)
        else:
            p.write_json(f,result)
        print("settled",result["added"]/1e7)
